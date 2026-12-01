//! Per-request hosted models ("bring your own API").
//!
//! A caller may name an OpenAI-compatible endpoint, key and model for one
//! request. The gateway then dials a host chosen by an untrusted party, so
//! this module is the SSRF boundary: https only, no credentials in the URL,
//! no private, loopback or link-local address (checked on the literal host
//! and again on every resolved address), and no redirects. The key lives only
//! in memory for the request and never reaches logs or errors.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{Client, Url};

use crate::adapters::outgoing::provider::openai_compat::{
    JsonMode, OpenAiCompatConfig, OpenAiCompatProvider,
};
use crate::domain::model::{AnalyzeRequest, RemoteModel};
use crate::domain::ports::{ProviderError, ProviderOutput, VisionProvider};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_URL_CHARS: usize = 300;
const MAX_MODEL_CHARS: usize = 120;
const MAX_KEY_CHARS: usize = 400;

/// Whether `ip` is a routable public address.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..=127).contains(&b)) // CGNAT 100.64.0.0/10
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 198 && (18..=19).contains(&b)) // benchmarking
        || a >= 240)
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(mapped) = ip.to_ipv4_mapped() {
        return is_public_v4(mapped);
    }
    // IPv4-compatible (::a.b.c.d) embeds an IPv4 target too.
    let seg = ip.segments();
    if seg[..6].iter().all(|part| *part == 0) {
        return is_public_v4(Ipv4Addr::new(
            (seg[6] >> 8) as u8,
            seg[6] as u8,
            (seg[7] >> 8) as u8,
            seg[7] as u8,
        ));
    }
    let first = ip.segments()[0];
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (first & 0xfe00) == 0xfc00 // unique local
        || (first & 0xffc0) == 0xfe80 // link local
        || (first == 0x2001 && ip.segments()[1] == 0x0db8) // documentation
        || (first == 0x0064 && ip.segments()[1] == 0xff9b) // NAT64 embeds an IPv4 target
        || first == 0x2002 // 6to4 embeds an IPv4 target
        || (first & 0xffc0) == 0xfec0 // deprecated site-local
        || (first == 0x2001 && ip.segments()[1] == 0)) // Teredo
}

/// Reasons a caller-supplied endpoint is refused. Codes only; no echo of the URL.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RemoteRejected {
    #[error("model endpoint must be a valid https URL")]
    BadUrl,
    #[error("model endpoint host is not allowed")]
    ForbiddenHost,
    #[error("model name or API key is missing or too long")]
    BadModel,
}

/// Validate a caller-supplied endpoint before anything is dialled.
pub fn validate_remote(remote: &RemoteModel) -> Result<Url, RemoteRejected> {
    if remote.model.trim().is_empty()
        || remote.model.chars().count() > MAX_MODEL_CHARS
        || remote
            .api_key
            .as_ref()
            .is_some_and(|key| key.chars().count() > MAX_KEY_CHARS || key.contains(['\n', '\r']))
    {
        return Err(RemoteRejected::BadModel);
    }
    if remote.base_url.chars().count() > MAX_URL_CHARS {
        return Err(RemoteRejected::BadUrl);
    }
    let url = Url::parse(remote.base_url.trim()).map_err(|_| RemoteRejected::BadUrl)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(RemoteRejected::BadUrl);
    }
    if url.port().is_some_and(|port| port != 443) {
        return Err(RemoteRejected::ForbiddenHost);
    }
    let host = url.host_str().ok_or(RemoteRejected::BadUrl)?;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    // `Url` already normalises odd numeric forms (0x7f.1, 2130706433) to dotted quads.
    if let Ok(ip) = bare.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err(RemoteRejected::ForbiddenHost);
        }
    } else {
        let domain = bare.trim_end_matches('.').to_ascii_lowercase();
        let internal = domain == "localhost"
            || !domain.contains('.')
            || [
                ".localhost",
                ".local",
                ".internal",
                ".lan",
                ".home",
                ".corp",
            ]
            .iter()
            .any(|suffix| domain.ends_with(suffix));
        if internal {
            return Err(RemoteRejected::ForbiddenHost);
        }
    }
    Ok(url)
}

/// Resolves names but only ever returns public addresses, so a hostname that
/// points (or is re-pointed) at an internal address cannot be reached.
#[derive(Debug, Default)]
pub struct PublicOnlyResolver;

impl Resolve for PublicOnlyResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|addr| is_public_ip(addr.ip()))
                .collect();
            if addrs.is_empty() {
                return Err("host resolves to no public address".into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

/// Runs one request against a caller-chosen hosted model.
#[derive(Debug, Clone)]
pub struct RemoteDialer {
    client: Client,
}

impl Default for RemoteDialer {
    fn default() -> Self {
        Self::new()
    }
}

impl RemoteDialer {
    pub fn new() -> Self {
        let client = Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            // A proxy from the environment would be dialled instead of the target,
            // bypassing the address check below.
            .no_proxy()
            .dns_resolver(Arc::new(PublicOnlyResolver))
            .build()
            .expect("failed to build the remote-model HTTP client");
        Self { client }
    }

    pub async fn analyze(
        &self,
        remote: &RemoteModel,
        request: AnalyzeRequest,
    ) -> Result<ProviderOutput, ProviderError> {
        let url =
            validate_remote(remote).map_err(|error| ProviderError::Config(error.to_string()))?;
        let base_url = url.as_str().trim_end_matches('/').to_owned();
        let explicit_mode = match remote.json_mode.as_deref() {
            Some(value) => Some(JsonMode::parse(value).ok_or_else(|| {
                ProviderError::Config("unknown json_mode for the model endpoint".to_owned())
            })?),
            None => None,
        };
        // Hosts disagree on `response_format` and on the token-limit field.
        // Unset knobs try the strictest common shape first and fall back once
        // when the host answers 4xx, so an unknown endpoint usually just works.
        let mut attempts: Vec<(JsonMode, &str)> = Vec::new();
        match (explicit_mode, remote.max_tokens_field.as_deref()) {
            (Some(mode), Some(field)) => attempts.push((mode, field)),
            (Some(mode), None) => {
                attempts.push((mode, "max_tokens"));
                attempts.push((mode, "max_completion_tokens"));
            }
            (None, Some(field)) => {
                attempts.push((JsonMode::JsonSchema { strict: false }, field));
                attempts.push((JsonMode::Off, field));
            }
            (None, None) => {
                attempts.push((JsonMode::JsonSchema { strict: false }, "max_tokens"));
                attempts.push((JsonMode::Off, "max_completion_tokens"));
            }
        }
        let mut last = None;
        for (mode, field) in attempts {
            let mut config = OpenAiCompatConfig::new(base_url.clone(), remote.model.clone());
            config.api_key.clone_from(&remote.api_key);
            config.json_mode = mode;
            config.max_tokens_field = field.to_owned();
            // Reasoning models reject a temperature; omitting it is universal.
            config.temperature = None;
            config.max_retries = 1;
            let provider = OpenAiCompatProvider::new(config, self.client.clone());
            match provider.analyze(request.clone()).await {
                Ok(output) => return Ok(output),
                Err(error @ ProviderError::Request(_)) => last = Some(error),
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| ProviderError::Internal("no attempt made".to_owned())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(url: &str) -> RemoteModel {
        RemoteModel {
            base_url: url.to_owned(),
            model: "m".to_owned(),
            api_key: Some("sk-secret".to_owned()),
            json_mode: None,
            max_tokens_field: None,
        }
    }

    #[test]
    fn public_https_endpoints_pass() {
        for url in [
            "https://api.openai.com/v1",
            "https://api.vilao.ai/v1/",
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "https://8.8.8.8/v1",
            "https://example.com:443/v1",
        ] {
            assert!(validate_remote(&remote(url)).is_ok(), "{url}");
        }
    }

    #[test]
    fn internal_or_unsafe_endpoints_are_refused() {
        for url in [
            "http://api.openai.com/v1",
            "https://localhost/v1",
            "https://127.0.0.1/v1",
            "https://10.0.0.5/v1",
            "https://169.254.169.254/latest",
            "https://192.168.1.1/v1",
            "https://100.64.0.1/v1",
            "https://[::1]/v1",
            "https://[fe80::1]/v1",
            "https://[fd00::1]/v1",
            "https://[::ffff:10.0.0.1]/v1",
            "https://intranet/v1",
            "https://printer.local/v1",
            "https://metadata.google.internal/v1",
            "https://user:pw@api.openai.com/v1",
            "https://api.openai.com:8443/v1",
            "https://api.openai.com/v1?x=1",
            "not a url",
            "",
        ] {
            assert!(validate_remote(&remote(url)).is_err(), "{url}");
        }
    }

    #[test]
    fn model_and_key_are_bounded() {
        let mut bad = remote("https://api.openai.com/v1");
        bad.model = String::new();
        assert_eq!(validate_remote(&bad), Err(RemoteRejected::BadModel));
        let mut bad = remote("https://api.openai.com/v1");
        bad.api_key = Some("a\nb".to_owned());
        assert_eq!(validate_remote(&bad), Err(RemoteRejected::BadModel));
    }

    #[test]
    fn debug_never_prints_the_key() {
        let text = format!("{:?}", remote("https://api.openai.com/v1"));
        assert!(!text.contains("sk-secret"), "{text}");
    }

    #[test]
    fn address_classes() {
        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
        assert!(!is_public_ip("172.16.0.1".parse().unwrap()));
        assert!(!is_public_ip("0.0.0.0".parse().unwrap()));
        assert!(is_public_ip("2606:4700::1111".parse().unwrap()));
        assert!(!is_public_ip("64:ff9b::a00:1".parse().unwrap()));
        assert!(!is_public_ip("2002:a00:1::1".parse().unwrap()));
        assert!(!is_public_ip("::10.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("fec0::1".parse().unwrap()));
        assert!(!is_public_ip("2001:0:4136:e378::1".parse().unwrap()));
    }
}

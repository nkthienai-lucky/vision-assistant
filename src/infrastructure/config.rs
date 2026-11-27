const DEFAULT_PORT: u16 = 8080;
const DEFAULT_OLLAMA_BASE_URL: &str = "http://localhost:11434";
const DEFAULT_MODAL_BASE_URL: &str = "http://localhost:8000";
const DEFAULT_LOG_LEVEL: &str = "info";
pub const DEFAULT_BIND_HOST: &str = "127.0.0.1";

fn env_flag(name: &str) -> bool {
    std::env::var(name).ok().is_some_and(|value| {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub port: u16,
    /// Loopback unless `ALLOW_NON_LOOPBACK_BIND=1` is explicitly set. The
    /// gateway has no user auth, so exposing it requires an auth token.
    pub bind_host: String,
    pub auth_token: Option<String>,
    pub ollama_base_url: String,
    pub modal_base_url: String,
    pub log_level: String,
    /// Dev-only bypass of GPU VRAM preflight. Never enable in production.
    pub dev_gpu_preflight_fail_open: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            bind_host: DEFAULT_BIND_HOST.to_owned(),
            auth_token: None,
            ollama_base_url: DEFAULT_OLLAMA_BASE_URL.to_owned(),
            modal_base_url: DEFAULT_MODAL_BASE_URL.to_owned(),
            log_level: DEFAULT_LOG_LEVEL.to_owned(),
            dev_gpu_preflight_fail_open: false,
        }
    }
}

impl Config {
    pub fn from_env() -> Self {
        let defaults = Self::default();
        let allow_non_loopback = env_flag("ALLOW_NON_LOOPBACK_BIND");
        let bind_host = if allow_non_loopback {
            // Explicit override; refused at startup if it is not loopback and
            // no token has been configured.
            std::env::var("BIND_HOST").unwrap_or(defaults.bind_host)
        } else {
            defaults.bind_host
        };
        let auth_token = std::env::var("GATEWAY_AUTH_TOKEN")
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        Self {
            port: std::env::var("PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(defaults.port),
            bind_host,
            auth_token,
            ollama_base_url: std::env::var("OLLAMA_BASE_URL")
                .ok()
                .unwrap_or(defaults.ollama_base_url),
            modal_base_url: std::env::var("MODAL_BASE_URL")
                .ok()
                .unwrap_or(defaults.modal_base_url),
            log_level: std::env::var("LOG_LEVEL")
                .ok()
                .unwrap_or(defaults.log_level),
            dev_gpu_preflight_fail_open: env_flag("DEV_GPU_PREFLIGHT_FAIL_OPEN"),
        }
    }

    /// True for loopback bind addresses (IPv4/IPv6 and `localhost`).
    pub fn binds_loopback(&self) -> bool {
        let host = self
            .bind_host
            .trim()
            .trim_matches(['[', ']'])
            .to_ascii_lowercase();
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }

    /// A non-loopback bind is refused unless an auth token is present.
    pub fn exposure_error(&self) -> Option<&'static str> {
        if !self.binds_loopback() && self.auth_token.is_none() {
            Some(
                "GATEWAY_AUTH_TOKEN is required when ALLOW_NON_LOOPBACK_BIND=1 and BIND_HOST is not loopback",
            )
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bind_is_loopback_without_token() {
        let config = Config::default();
        assert_eq!(config.bind_host, DEFAULT_BIND_HOST);
        assert!(config.binds_loopback());
        assert!(config.auth_token.is_none());
        assert_eq!(config.exposure_error(), None);
    }

    #[test]
    fn loopback_binds_need_no_token() {
        for host in ["localhost", "127.0.0.1", "127.0.0.2", "::1", "[::1]"] {
            let config = Config {
                bind_host: host.to_owned(),
                ..Config::default()
            };
            assert!(config.binds_loopback(), "{host} must be loopback");
            assert_eq!(config.exposure_error(), None);
        }
    }

    #[test]
    fn non_loopback_bind_requires_auth_token() {
        let config = Config {
            bind_host: "0.0.0.0".to_owned(),
            ..Config::default()
        };
        assert!(!config.binds_loopback());
        assert!(config.exposure_error().is_some());

        let with_token = Config {
            auth_token: Some("secret".to_owned()),
            ..config
        };
        assert_eq!(with_token.exposure_error(), None);
    }

    #[test]
    fn env_opt_in_controls_bind_host() {
        let config = Config::from_env();
        assert!(config.binds_loopback());
        assert_eq!(config.bind_host, DEFAULT_BIND_HOST);
    }
}

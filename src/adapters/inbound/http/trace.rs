//! Trace identifier propagation for inbound HTTP.
//!
//! A caller may supply `x-trace-id`; it is echoed on the response and made
//! available to handlers through request extensions. Values that are not a
//! short ASCII identifier are replaced with a generated UUID so a header can
//! never smuggle paths, control characters or unbounded text into logs.

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;

pub const TRACE_HEADER: &str = "x-trace-id";
const MAX_TRACE_ID_LEN: usize = 128;

/// Accept only a plain identifier; everything else is treated as absent.
pub fn sanitize_trace_id(candidate: &str) -> Option<String> {
    let candidate = candidate.trim();
    let valid = !candidate.is_empty()
        && candidate.len() <= MAX_TRACE_ID_LEN
        && candidate.is_ascii()
        && candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        && candidate
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric());
    valid.then(|| candidate.to_owned())
}

pub fn resolve_trace_id(candidate: Option<&str>) -> String {
    candidate
        .and_then(sanitize_trace_id)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

/// Echo a validated trace id on every response, generating one when needed.
pub async fn trace_layer(mut request: Request, next: Next) -> Response {
    let trace_id = resolve_trace_id(
        request
            .headers()
            .get(TRACE_HEADER)
            .and_then(|value| value.to_str().ok()),
    );
    if let Ok(value) = HeaderValue::from_str(&trace_id) {
        request.headers_mut().insert(TRACE_HEADER, value);
    }
    request.extensions_mut().insert(TraceId(trace_id.clone()));

    let mut response = next.run(request).await;
    if let Ok(value) = HeaderValue::from_str(&trace_id) {
        response.headers_mut().insert(TRACE_HEADER, value);
    }
    response
}

#[derive(Debug, Clone)]
pub struct TraceId(pub String);

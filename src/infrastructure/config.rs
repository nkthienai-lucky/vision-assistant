const DEFAULT_PORT: u16 = 8080;
const DEFAULT_OLLAMA_BASE_URL: &str = "http://localhost:11434";
const DEFAULT_MODAL_BASE_URL: &str = "http://localhost:8000";
const DEFAULT_LOG_LEVEL: &str = "info";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub port: u16,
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
        Self {
            port: std::env::var("PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(defaults.port),
            ollama_base_url: std::env::var("OLLAMA_BASE_URL")
                .ok()
                .unwrap_or(defaults.ollama_base_url),
            modal_base_url: std::env::var("MODAL_BASE_URL")
                .ok()
                .unwrap_or(defaults.modal_base_url),
            log_level: std::env::var("LOG_LEVEL")
                .ok()
                .unwrap_or(defaults.log_level),
            dev_gpu_preflight_fail_open: std::env::var("DEV_GPU_PREFLIGHT_FAIL_OPEN")
                .ok()
                .is_some_and(|value| {
                    matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes"
                    )
                }),
        }
    }
}

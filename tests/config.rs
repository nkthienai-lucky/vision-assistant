use vision_assistant::infrastructure::config::Config;

#[test]
fn config_reads_optional_environment_overrides() {
    let previous_port = std::env::var("PORT").ok();
    let previous_ollama = std::env::var("OLLAMA_BASE_URL").ok();
    let previous_modal = std::env::var("MODAL_BASE_URL").ok();
    let previous_log = std::env::var("LOG_LEVEL").ok();
    let previous_fail_open = std::env::var("DEV_GPU_PREFLIGHT_FAIL_OPEN").ok();

    // This test binary has no other tests, so there is no concurrent env access here.
    unsafe {
        std::env::set_var("PORT", "9999");
        std::env::set_var("OLLAMA_BASE_URL", "http://ollama.test:11434");
        std::env::set_var("MODAL_BASE_URL", "http://modal.test:8000");
        std::env::set_var("LOG_LEVEL", "debug");
        std::env::set_var("DEV_GPU_PREFLIGHT_FAIL_OPEN", "true");
    }

    let config = Config::from_env();
    assert_eq!(config.port, 9999);
    assert_eq!(config.ollama_base_url, "http://ollama.test:11434");
    assert_eq!(config.modal_base_url, "http://modal.test:8000");
    assert_eq!(config.log_level, "debug");
    assert!(config.dev_gpu_preflight_fail_open);

    restore("PORT", previous_port);
    restore("OLLAMA_BASE_URL", previous_ollama);
    restore("MODAL_BASE_URL", previous_modal);
    restore("LOG_LEVEL", previous_log);
    restore("DEV_GPU_PREFLIGHT_FAIL_OPEN", previous_fail_open);
}

#[test]
fn gpu_preflight_fail_open_is_off_by_default() {
    assert!(!Config::default().dev_gpu_preflight_fail_open);
}

fn restore(key: &str, previous: Option<String>) {
    unsafe {
        match previous {
            Some(value) => std::env::set_var(key, value),
            None => std::env::remove_var(key),
        }
    }
}

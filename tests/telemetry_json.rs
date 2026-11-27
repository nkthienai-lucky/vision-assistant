use vision_assistant::adapters::outgoing::telemetry::init_logging;

#[test]
fn json_logging_installs_once_and_refuses_a_second_subscriber() {
    assert!(init_logging("info").is_ok());
    assert!(init_logging("info").is_err());
}

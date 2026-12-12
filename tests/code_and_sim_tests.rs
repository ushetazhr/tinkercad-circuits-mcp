use tk_mcp::mcp::params::{CircuitCodeAndSimArgs, CodeSimAction};

#[test]
fn code_and_sim_args_accept_direct_code_and_start_action() {
    let args: CircuitCodeAndSimArgs = serde_json::from_value(serde_json::json!({
        "action": "start",
        "code": "void setup(){} void loop(){}"
    })).unwrap();
    assert_eq!(args.action, CodeSimAction::Start);
    assert_eq!(args.code.as_deref(), Some("void setup(){} void loop(){}"));
}

#[test]
fn code_and_sim_defaults_to_status_and_rejects_unknown_action() {
    let args: CircuitCodeAndSimArgs = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(args.action, CodeSimAction::Status);
    let rejected = serde_json::from_value::<CircuitCodeAndSimArgs>(serde_json::json!({"action":"compile"}));
    assert!(rejected.is_err(), "unknown action must be rejected, not silently ignored");
}

#[test]
fn serial_write_leaves_input_validation_to_the_session_layer() {
    let args: CircuitCodeAndSimArgs =
        serde_json::from_value(serde_json::json!({"action": "serial_write"})).unwrap();
    assert_eq!(args.action, CodeSimAction::SerialWrite);
    assert!(args.input.is_none());
}

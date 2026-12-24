use signxline_connect::ConnectConfig;

#[test]
fn defaults() {
    let config: ConnectConfig = serde_json::from_str("{}").unwrap();
    assert_eq!(config, ConnectConfig::default());
    assert!(!config.allow_private_targets);
    assert_eq!(config.max_payload_bytes, 25 * 1024 * 1024);
    assert_eq!(config.timeout_secs, 30);
    assert_eq!(config.workers, 8);
    assert_eq!(config.retention_days, 30);
}

#[test]
fn an_unknown_setting_is_refused() {
    let read = serde_json::from_str::<ConnectConfig>(r#"{"allow_private_target": true}"#);
    assert!(read.is_err());
}

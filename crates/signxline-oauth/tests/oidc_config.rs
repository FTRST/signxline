use signxline_core::Secret;
use signxline_oauth::oidc::OidcConfig;

#[test]
fn issuer_and_credentials() {
    let url = "https://auth.test".parse().unwrap();
    let mut c = OidcConfig {
        name: "Example".into(),
        client_id: "client".into(),
        client_secret: Some(Secret("do-not-print".into())),
        ..Default::default()
    };
    let err = |c: &OidcConfig| c.check(false, Some(&url)).unwrap_err().to_string();
    for bad in [
        "http://localhost",
        "https://u@id.test",
        "https://@id.test",
        "https://id.test/?",
        "https://id.test/#x",
        "file:///x",
        "https:bad",
        "https://id.test/\n",
    ] {
        c.issuer = bad.into();
        assert!(err(&c).contains("issuer"));
    }
    c.issuer = "http://id.test".into();
    assert!(c.check(true, Some(&url)).is_err());
    c.issuer = "http://[::1]:1234".into();
    assert!(c.check(true, Some(&url)).unwrap().password_login());
    c.issuer = "https://id.test".into();
    c.name = "x".repeat(61);
    assert!(err(&c).contains("name"));
    c.name = "é".repeat(60);
    c.client_secret = None;
    assert!(err(&c).contains("client_secret"));
    let file = tempfile::NamedTempFile::new().unwrap();
    c.client_secret_file = Some(file.path().into());
    assert!(err(&c).contains("client_secret"));
    std::fs::write(file.path(), "do-not-print\n").unwrap();
    assert!(!format!("{:?}", c.check(false, Some(&url)).unwrap()).contains("do-not-print"));
    c.client_secret = Some(Secret("second".into()));
    assert!(err(&c).contains("client_secret"));
    c.client_secret_file = None;
    c.ca_file = Some(file.path().into());
    assert!(err(&c).contains("ca_file"));
    std::fs::write(
        file.path(),
        "-----BEGIN CERTIFICATE-----\nYWJj\n-----END CERTIFICATE-----\n",
    )
    .unwrap();
    assert!(err(&c).contains("ca_file"));
    drop(file);
    assert!(err(&c).contains("ca_file"));
}

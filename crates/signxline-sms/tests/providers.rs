use serde_json::{Value, json};
use signxline_sms::{Notice, Number, Outcome, Refusal, SmsConfig, texter, words};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use uuid::Uuid;

fn config(value: Value) -> SmsConfig {
    serde_json::from_value(value).unwrap()
}

fn number() -> Number {
    Number::parse("+1", "(415) 555-0100").unwrap()
}

#[test]
fn numbers_people_paste() {
    assert_eq!(number().e164(), "+14155550100");
    assert_eq!(number().masked(), "••••00");
    assert_eq!(number(), Number::parse("1", "415.555.0100").unwrap());
    assert!(!format!("{:?}", number()).contains("415"));
}

#[test]
fn numbers_that_cannot_exist() {
    for (c, n) in [
        ("", "4155550100"),
        ("14", "155550100"),
        ("1", "+4155550100"),
        ("1", "4155550100x"),
        ("1", "123"),
        ("999", "123456789"),
    ] {
        assert!(Number::parse(c, n).is_err())
    }
}

#[test]
fn config_problems() {
    for v in [
        json!({"driver":"http","url":"http://example.org","secret":"s"}),
        json!({"driver":"http","url":"https://example.org"}),
        json!({"driver":"http","url":"https://example.org","secret":"s","secret_file":"file"}),
        json!({"driver":"twilio","account_sid":"ACtest","auth_token":"s","messaging_service":"MGtest","calls":true}),
    ] {
        assert!(texter(&config(v), false).is_err())
    }
}

#[test]
fn name_with_line_breaks() {
    let name = words::sender(&format!("A\r\nhttps://a.b\u{2028}{}", "é".repeat(45)));
    assert_eq!(name.chars().count(), 40);
    assert!(!name.contains(['\r', '\n', '.', ':', '\u{2028}']));
    assert_eq!(words::twiml("012345").matches("0 1 2 3 4 5").count(), 2);
    assert!(words::twiml("<&").contains("&lt; &amp;"));
}

#[tokio::test]
async fn files() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sms");
    let cfg = config(json!({"driver":"log","dir":dir,"calls":true}));
    let driver = texter(&cfg, false).unwrap();
    assert!(driver.calls());
    assert_eq!(
        driver.call(Uuid::nil(), &number(), "012345").await,
        Outcome::Taken
    );
    let path = std::fs::read_dir(&dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let v: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(v["code"], "012345");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(texter(&cfg, false).is_err());
        assert_eq!(
            driver.text(Uuid::nil(), &number(), "hello", None).await,
            Outcome::Busy
        );
    }
}

async fn post(status: u16, reply: &str) -> Outcome {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let cfg = config(
        json!({"driver":"http","url":format!("http://{}/send",listener.local_addr().unwrap()),"secret":"private"}),
    );
    let driver = texter(&cfg, false).unwrap();
    let server = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut bytes = Vec::new();
        while !bytes.ends_with(b"}") {
            assert_ne!(socket.read_buf(&mut bytes).await.unwrap(), 0);
        }
        let request = String::from_utf8(bytes).unwrap();
        let (headers, body) = request.split_once("\r\n\r\n").unwrap();
        assert!(headers.contains("authorization: Bearer private"));
        assert!(headers.contains(&format!("idempotency-key: {}", Uuid::nil())));
        assert_eq!(
            serde_json::from_str::<Value>(body).unwrap(),
            json!({"id":Uuid::nil(),"kind":"text","to":number().e164(),"body":"hello"})
        );
        if status != 0 {
            let response = format!(
                "HTTP/1.1 {status} Test\r\nLocation: /again\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    };
    let to = number();
    tokio::join!(server, driver.text(Uuid::nil(), &to, "hello", None)).1
}

#[tokio::test]
async fn outcomes() {
    for (status, want) in [
        (202, Outcome::Taken),
        (429, Outcome::Busy),
        (503, Outcome::Busy),
        (500, Outcome::InDoubt),
        (302, Outcome::InDoubt),
        (0, Outcome::InDoubt),
    ] {
        assert_eq!(post(status, "").await, want);
    }
    assert_eq!(
        post(400, r#"{"reason":"opted_out","code":"bad-1"}"#).await,
        Outcome::Refused {
            why: Refusal::OptedOut,
            code: Some("bad1".into())
        }
    );
}

#[tokio::test]
async fn nothing_in_the_log() {
    use std::sync::Arc;
    let file = tempfile::NamedTempFile::new().unwrap();
    let logs = Arc::new(file.reopen().unwrap());
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(logs.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::trace!("capture started");
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(json!({"driver":"log","dir":dir.path().join("sms"),"calls":true}));
    let log = texter(&cfg, false).unwrap();
    let adapter = config(
        json!({"driver":"http","url":"http://127.0.0.1:0","secret":"testsecret","calls":true}),
    );
    let http = texter(&adapter, false).unwrap();
    for (driver, want) in [(log, Outcome::Taken), (http, Outcome::Busy)] {
        let to = number();
        let text = driver.text(Uuid::nil(), &to, "private body", None).await;
        let call = driver.call(Uuid::nil(), &to, "092384").await;
        tracing::debug!(?adapter, ?to, ?text, ?call);
        assert_eq!(text, want);
        assert_eq!(call, want);
    }
    let bytes = std::fs::read(file.path()).unwrap();
    let captured = std::str::from_utf8(&bytes).unwrap();
    assert!(captured.contains("capture started"));
    for value in ["4155550100", "092384", "private body", "testsecret"] {
        assert!(!captured.contains(value))
    }
}

#[test]
fn words_for_recipients() {
    let link = "https://sign.example.org/open";
    for notice in [
        words::invitation,
        words::reminder,
        words::warning,
        words::completed,
    ] {
        let text = notice("North\nWind", link);
        assert!(text.contains("North Wind") && text.ends_with(link));
    }
    for notice in [words::void, words::decline] {
        assert!(notice("North\nWind").contains("North Wind"));
    }
    assert!(words::code("012345").contains("012345"));
}

#[tokio::test]
async fn calls_are_optional() {
    let cfg = config(
        json!({"driver":"twilio","account_sid":"ACtest","auth_token":"private","messaging_service":"MGtest"}),
    );
    let driver = texter(&cfg, false).unwrap();
    assert!(!driver.calls());
    assert_eq!(
        driver.call(Uuid::nil(), &number(), "123456").await,
        Outcome::Refused {
            why: Refusal::Other,
            code: None
        }
    );
    let dev = config(json!({"driver":"http","url":"http://adapter.test","secret":"key"}));
    assert!(texter(&dev, true).is_ok());
    assert!(texter(&dev, false).is_err());
}

fn templates() -> Value {
    let sid = |n: u32| format!("HX{n:032x}");
    json!({"invitation":sid(1),"reminder":sid(2),"warning":sid(3),"completed":sid(4),"voided":sid(5),"declined":sid(6)})
}

#[test]
fn whatsapp_config() {
    let with = |whatsapp: Value| {
        serde_json::from_value::<SmsConfig>(
            json!({"driver":"twilio","account_sid":"ACtest","auth_token":"s","from":"+14155550100","whatsapp":whatsapp}),
        )
        .ok()
        .and_then(|cfg| texter(&cfg, false).ok())
    };
    assert!(
        with(json!({"from":"+14155550100","templates":templates()}))
            .unwrap()
            .has_whatsapp()
    );
    assert!(!with(Value::Null).unwrap().has_whatsapp());
    let mut missing = templates();
    missing.as_object_mut().unwrap().remove("declined");
    let mut short = templates();
    short["reminder"] = json!("HX1");
    for bad in [
        json!({"templates":templates()}),
        json!({"from":"whatsapp:+14155550100","templates":templates()}),
        json!({"from":"+14155550100"}),
        json!({"from":"+14155550100","templates":missing}),
        json!({"from":"+14155550100","templates":short}),
    ] {
        assert!(with(bad.clone()).is_none(), "{bad}");
    }
}

/// An adapter gets the template's name, its values and the whole text.
#[tokio::test]
async fn whatsapp_for_adapters() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("sms");
    for on in [false, true] {
        let cfg = config(json!({"driver":"log","dir":dir,"whatsapp":on}));
        let driver = texter(&cfg, false).unwrap();
        assert_eq!(driver.has_whatsapp(), on);
        let link = "https://sign.example.org/signing/s/abc";
        let notice = Notice::Reminder(link);
        let outcome = driver
            .whatsapp(Uuid::nil(), &number(), "North\nWind", &notice, None)
            .await;
        if !on {
            assert!(matches!(outcome, Outcome::Refused { .. }));
            continue;
        }
        assert_eq!(outcome, Outcome::Taken);
        let file = std::fs::read_dir(&dir).unwrap().next().unwrap().unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(file.path()).unwrap()).unwrap();
        assert_eq!(
            v,
            json!({"id":Uuid::nil(),"to":"+14155550100","kind":"whatsapp","template":"reminder",
                "name":"North Wind","link":link,"body":words::reminder("North Wind", link)})
        );
    }
}

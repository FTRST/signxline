use super::*;
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Server {
    calls: usize,
    plaintext: Option<String>,
    context: Value,
    errors: Vec<u16>,
    wrong_after_encrypt: bool,
}

impl Server {
    fn answer(&mut self, headers: HeaderMap, uri: Uri, body: Value) -> Response {
        self.calls += 1;
        let aws = uri.path() == "/";
        let (encrypt, context, plain, cipher) = if aws {
            assert_eq!(headers["content-type"], "application/x-amz-json-1.1");
            let auth = headers["authorization"].to_str().unwrap();
            assert!(auth.starts_with("AWS4-HMAC-SHA256 Credential=test/"));
            assert!(auth.contains("/eu-central-1/kms/aws4_request"));
            assert!(auth.contains("Signature="));
            assert_eq!(headers["x-amz-security-token"], "session");
            assert_eq!(body["KeyId"], "example");
            let encrypt = match headers["x-amz-target"].to_str().unwrap() {
                "TrentService.Encrypt" => true,
                "TrentService.Decrypt" => false,
                _ => panic!(),
            };
            (
                encrypt,
                body["EncryptionContext"].clone(),
                "Plaintext",
                "CiphertextBlob",
            )
        } else {
            assert_eq!(headers["content-type"], "application/json");
            assert_eq!(headers["x-vault-token"], "secret-token");
            assert_eq!(headers["x-vault-namespace"], "team");
            let encrypt = match uri.path() {
                "/v1/transit/encrypt/example" => true,
                "/v1/transit/decrypt/example" => false,
                _ => panic!(),
            };
            let context = STANDARD
                .decode(body["associated_data"].as_str().unwrap())
                .unwrap();
            (
                encrypt,
                serde_json::from_slice(&context).unwrap(),
                "plaintext",
                "ciphertext",
            )
        };
        assert_eq!(body.as_object().unwrap().len(), if aws { 3 } else { 2 });
        assert_eq!(context["purpose"], "signxline-master-key");
        if let Some(code) = self.errors.pop() {
            if code == 200 {
                return "x".repeat(70000).into_response();
            }
            return (StatusCode::from_u16(code).unwrap(), "private answer").into_response();
        }
        let wrapped = if aws {
            STANDARD.encode("wrapped")
        } else {
            "vault:v1:wrapped".to_owned()
        };
        let (field, value) = if encrypt {
            let text = body[plain].as_str().unwrap();
            let key = MasterKey::from_base64(text).unwrap();
            assert_eq!(context["master_key_id"], key.id());
            self.context = context;
            self.plaintext = Some(if self.wrong_after_encrypt {
                MasterKey::generate().to_base64()
            } else {
                text.to_owned()
            });
            (cipher, wrapped)
        } else {
            if context != self.context || body[cipher] != wrapped {
                return (StatusCode::BAD_REQUEST, "private answer").into_response();
            }
            (plain, self.plaintext.clone().unwrap())
        };
        Json(if aws {
            json!({(field):value,"KeyId":"example"})
        } else {
            json!({"data":{(field):value}})
        })
        .into_response()
    }
}

pub(super) async fn send(router: Router, request: reqwest::Request) -> reqwest::Response {
    use tower::ServiceExt;
    let request: Request<reqwest::Body> = request.try_into().unwrap();
    let response = router
        .oneshot(request.map(axum::body::Body::new))
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    axum::http::Response::from_parts(parts, bytes).into()
}

fn setup(dir: &Path, aws: bool) -> (CryptoConfig, Arc<Mutex<Server>>) {
    let state = Arc::new(Mutex::new(Server::default()));
    let server = state.clone();
    let router = Router::new().fallback(post(
        move |headers: HeaderMap, uri: Uri, bytes: axum::body::Bytes| async move {
            let body = serde_json::from_slice(&bytes).unwrap();
            server.lock().unwrap().answer(headers, uri, body)
        },
    ));

    let token = dir.join("token");
    std::fs::write(&token, "secret-token\n").unwrap();
    let provider = if aws {
        json!({"aws":{"key_id":"example","region":"eu-central-1","endpoint":"http://127.0.0.1"}})
    } else {
        json!({"vault":{"key":"example","url":"http://127.0.0.1","token_file":token,"namespace":"team"}})
    };
    let mut crypto: CryptoConfig = serde_json::from_value(json!({"kms":provider})).unwrap();
    crypto.kms.as_mut().unwrap().test_server = Some(router);
    (crypto, state)
}

#[tokio::test]
async fn both_protocols_and_database_check() {
    check_databases(false).await;
}

#[path = "pg.rs"]
mod pg;

#[tokio::test]
async fn postgres_database_check() {
    check_databases(true).await;
}

async fn check_databases(postgres: bool) {
    use crate::{Boot, BootError, bootstrap, config::Config};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    for aws in [false, true] {
        let schema = if postgres {
            let Some(schema) = pg::PgSchema::new().await else {
                return;
            };
            Some(schema)
        } else {
            None
        };
        let dir = tempfile::tempdir().unwrap();
        let (mut crypto, state) = setup(dir.path(), aws);
        let path = dir.path().join("master");
        let key = MasterKey::generate();
        let id = key.id();
        let plain = key.to_base64();
        wrap(&crypto, key, &path).await.unwrap();
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let original = std::fs::read_to_string(&path).unwrap();
        assert!(!original.contains(&plain));
        assert!(wrap(&crypto, MasterKey::generate(), &path).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        crypto.wrapped_master_key_file = Some(path.clone());
        assert_eq!(load(&crypto).await.unwrap().id(), id);
        rewrap(&crypto).await.unwrap();
        assert_eq!(state.lock().unwrap().calls, 6);
        let mut config = Config::default();
        config.store.url = match &schema {
            Some(pg) => pg.url(),
            None => format!("sqlite://{}?mode=rwc", dir.path().join("db").display()),
        };
        config.blobs = signxline_store::BlobConfig::Disk {
            path: dir.path().join("blobs"),
        };
        config.crypto.master_key = Some(signxline_core::Secret(plain));
        bootstrap(config.clone(), Boot::Migrate).await.unwrap();
        config.crypto = crypto.clone();
        bootstrap(config.clone(), Boot::Use).await.unwrap();
        let other = dir.path().join("other");
        wrap(&crypto, MasterKey::generate(), &other).await.unwrap();
        config.crypto.wrapped_master_key_file = Some(other);
        assert!(matches!(
            bootstrap(config, Boot::Use).await.err(),
            Some(BootError::MasterKeyMismatch { .. })
        ));
        if let Some(pg) = schema {
            pg.drop().await;
        }
    }
}

#[tokio::test]
async fn refuses_changes_and_keeps_the_old_file() {
    for aws in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut crypto, state) = setup(dir.path(), aws);
        let path = dir.path().join("master");
        wrap(&crypto, MasterKey::generate(), &path).await.unwrap();
        crypto.wrapped_master_key_file = Some(path.clone());
        let original = std::fs::read(&path).unwrap();
        for (field, value) in [
            ("version", json!(2)),
            ("key", json!("other")),
            ("kms", json!("other")),
            ("master_key_id", json!("0123456789abcdef")),
            ("wrapped", json!("YQ==")),
        ] {
            let mut file: Value = serde_json::from_slice(&original).unwrap();
            file[field] = value;
            std::fs::write(&path, file.to_string()).unwrap();
            assert!(load(&crypto).await.is_err());
        }
        std::fs::write(&path, &original).unwrap();
        state.lock().unwrap().wrong_after_encrypt = true;
        assert!(rewrap(&crypto).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(
            wrap(&crypto, MasterKey::generate(), &dir.path().join("new"))
                .await
                .is_err()
        );
        assert!(!dir.path().join("new").exists());
        state.lock().unwrap().plaintext = Some(MasterKey::generate().to_base64());
        assert!(rewrap(&crypto).await.is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
}

#[tokio::test(start_paused = true)]
async fn retries_only_transient_failures() {
    for aws in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (crypto, state) = setup(dir.path(), aws);
        let path = dir.path().join("master");
        for code in [400, 403, 307, 200, 503] {
            let count = if code == 503 { 3 } else { 1 };
            state.lock().unwrap().errors = vec![code; count];
            let before = state.lock().unwrap().calls;
            let err = wrap(&crypto, MasterKey::generate(), &path)
                .await
                .unwrap_err();
            assert!(
                err.contains("encrypt") && err.contains(&code.to_string()),
                "{err}"
            );
            assert!(!err.contains("secret-token") && !err.contains("private answer"));
            assert_eq!(state.lock().unwrap().calls - before, count);
            assert!(!path.exists());
        }
        state.lock().unwrap().errors = vec![500, 429];
        wrap(&crypto, MasterKey::generate(), &path).await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn outage_stops_startup_before_opening_the_store() {
    use crate::{Boot, bootstrap, config::Config};
    for aws in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (mut crypto, state) = setup(dir.path(), aws);
        let file = dir.path().join("master");
        wrap(&crypto, MasterKey::generate(), &file).await.unwrap();
        crypto.wrapped_master_key_file = Some(file);
        let db = dir.path().join("db");
        let mut config = Config {
            crypto,
            ..Config::default()
        };
        config.store.url = format!("sqlite://{}?mode=rwc", db.display());
        state.lock().unwrap().errors = vec![503; 3];
        let error = bootstrap(config, Boot::Migrate)
            .await
            .err()
            .unwrap()
            .to_string();
        let provider = if aws { "aws" } else { "vault" };
        assert!(error.contains(&format!("{provider} decrypt: HTTP 503")));
        assert!(!error.contains("private answer"));
        assert_eq!(state.lock().unwrap().calls, 5);
        assert!(!db.exists());
    }
}

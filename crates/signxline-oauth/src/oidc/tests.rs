use super::{testing::*, *};
use crate::FixedClock;
use serde_json::json;
use std::sync::Arc;
use time::{Duration, OffsetDateTime};

fn setup() -> (Provider, Client, Arc<FixedClock>) {
    let p = Provider::default();
    let clock = Arc::new(FixedClock::new(OffsetDateTime::UNIX_EPOCH));
    let c = p.client(clock.clone(), ClientAuth::Basic);
    (p, c, clock)
}
async fn check(c: &Client) -> Result<Claims, OidcError> {
    let t = c.exchange("code", "proof").await?;
    c.claims(
        &t,
        &Expect {
            nonce: "nonce",
            signed_in_after: Some(OffsetDateTime::UNIX_EPOCH),
        },
    )
    .await
}
#[tokio::test]
async fn signed_cases() {
    let (p, c, _) = setup();
    let accepted = check(&c).await.unwrap();
    assert_eq!(accepted.subject, "user");
    assert!(accepted.email_verified);
    for (field, bad, good) in [
        ("iss", json!("https://provider"), json!(ISSUER)),
        ("sub", json!(""), json!("x")),
        ("sub", json!("x".repeat(256)), json!("界".repeat(255))),
        ("aud", json!(["other"]), json!([ID])),
        ("azp", json!("other"), json!(ID)),
        ("nonce", json!("wrong"), json!("nonce")),
        ("exp", json!(-61), json!(-59)),
        ("iat", json!(61), json!(60)),
        ("nbf", json!(61), json!(60)),
        ("nbf", json!("0"), json!(0)),
        ("auth_time", json!(-61), json!(-60)),
    ] {
        p.edit(|s| s.claims[field] = bad);
        assert!(check(&c).await.is_err(), "{field}");
        p.edit(|s| s.claims[field] = good);
        check(&c).await.unwrap();
    }
    p.edit(|s| s.claims["aud"] = json!([ID, "other"]));
    assert!(matches!(
        check(&c).await,
        Err(OidcError::IdToken("audience"))
    ));
    p.edit(|s| {
        s.claims["aud"] = json!(ID);
        s.claims.as_object_mut().unwrap().remove("azp");
    });
    check(&c).await.unwrap();
    for field in ["auth_time", "exp", "iat", "nonce", "sub", "iss", "aud"] {
        let old = p.edit(|s| s.claims.as_object_mut().unwrap().remove(field).unwrap());
        assert!(check(&c).await.is_err(), "{field}");
        p.edit(|s| s.claims[field] = old);
    }
    for h in [
        json!({"alg":"none"}),
        json!({"alg":"HS256"}),
        json!({"alg":"RS256"}),
        json!({"alg":"ES256","crit":["x"]}),
    ] {
        p.edit(|s| s.header = h);
        assert!(check(&c).await.is_err());
    }
    p.edit(|s| s.header = json!({"alg":"ES256"}));
    check(&c).await.unwrap();
    for raw in ["\"sub\":\"user\"", "\"ignored\":1,\"ignored\":2"] {
        p.edit(|s| s.extra = raw.into());
        assert!(check(&c).await.is_err());
    }
    p.edit(|s| {
        s.extra.clear();
        s.corrupt = true
    });
    assert!(check(&c).await.is_err());
    p.edit(|s| {
        s.corrupt = false;
        s.claims["pad"] = json!("a".repeat(16384))
    });
    assert!(check(&c).await.is_err());
}
#[tokio::test]
async fn sets() {
    for mode in 0..6 {
        let (p, c, _) = setup();
        p.edit(|s| {
            let mut k = s.keys[0].clone();
            match mode {
                0 => s.keys = json!([k, k]),
                1 | 2 => {
                    k["kid"] = json!("b");
                    s.keys = json!([s.keys[0], k]);
                    if mode == 1 {
                        s.header.as_object_mut().unwrap().remove("kid");
                    }
                }
                3 => s.keys[0]["use"] = json!("enc"),
                4 => s.keys[0]["alg"] = json!("HS256"),
                _ => s.rsa(),
            }
        });
        assert_eq!(check(&c).await.is_ok(), matches!(mode, 2 | 5), "{mode}");
    }
    for (size, first, ok) in [
        (256, 127, false),
        (256, 128, true),
        (1024, 255, true),
        (1025, 1, false),
    ] {
        let mut n = vec![1; size];
        n[0] = first;
        assert_eq!(jwks::rsa_size(&n), ok);
    }
}
#[tokio::test(start_paused = true)]
async fn answers() {
    for endpoint in 0..3 {
        for fault in [
            Fault::Redirect,
            Fault::Oversize,
            Fault::Hang,
            Fault::Malformed,
            Fault::Failure,
        ] {
            let (p, c, _) = setup();
            p.edit(|s| s.fault[endpoint] = fault);
            assert!(check(&c).await.is_err());
            assert_eq!(p.counts()[endpoint], 1);
        }
    }
    for field in [
        "issuer",
        "authorization_endpoint",
        "token_endpoint",
        "jwks_uri",
    ] {
        let (p, c, _) = setup();
        p.edit(|s| {
            s.metadata[field] = json!(if field == "issuer" {
                "https://provider"
            } else {
                "http://private"
            })
        });
        assert!(matches!(c.metadata().await, Err(OidcError::Metadata)));
    }
    assert!(client::endpoint("http://127.0.0.1", true).is_ok());
    assert!(client::endpoint("http://127.0.0.1", false).is_err());
    assert!(client::endpoint("http://private", true).is_err());
}
#[tokio::test]
async fn rotation() {
    let (p, c, clock) = setup();
    p.edit(|s| s.claims["exp"] = json!(7200));
    check(&c).await.unwrap();
    p.edit(|s| s.header["kid"] = json!("new"));
    for _ in 0..2 {
        assert!(check(&c).await.is_err());
    }
    assert_eq!(p.counts(), [1, 3, 2]);
    p.edit(|s| s.keys[0]["kid"] = json!("new"));
    clock.advance(Duration::seconds(59));
    assert!(check(&c).await.is_err());
    clock.advance(Duration::SECOND);
    check(&c).await.unwrap();
    assert_eq!(p.counts(), [1, 5, 3]);
    clock.advance(Duration::HOUR);
    check(&c).await.unwrap();
    assert_eq!(p.counts(), [2, 6, 4]);
}
#[tokio::test]
async fn shared() {
    for fail in [true, false] {
        let (p, c, clock) = setup();
        let gate = Arc::new(tokio::sync::Notify::new());
        p.edit(|s| {
            s.gate = Some(gate.clone());
            if fail {
                s.fault[0] = Fault::Failure;
            }
        });
        let mut pending = Vec::new();
        for _ in 0..11 {
            let mut f = Box::pin(c.metadata());
            std::future::poll_fn(|cx| {
                assert!(f.as_mut().poll(cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            pending.push(f);
        }
        drop(pending.remove(0));
        gate.notify_one();
        for f in pending {
            assert_eq!(f.await.is_err(), fail);
        }
        p.edit(|s| {
            s.gate = None;
            s.fault[0] = Fault::Good;
        });
        clock.advance(Duration::seconds(4));
        assert_eq!(c.metadata().await.is_err(), fail);
        assert_eq!(p.counts()[0], 1);
        clock.advance(Duration::SECOND);
        c.metadata().await.unwrap();
        assert_eq!(p.counts()[0], if fail { 2 } else { 1 });
    }
}
#[tokio::test]
async fn forms() {
    use base64::{Engine, engine::general_purpose::STANDARD};
    for auth in [ClientAuth::Basic, ClientAuth::Post] {
        let p = Provider::default();
        let c = p.client(Arc::new(FixedClock::new(OffsetDateTime::UNIX_EPOCH)), auth);
        let url = c
            .authorize_url(&Ask {
                nonce: "nonce",
                state: "state",
                challenge: "challenge",
                prompt_login: true,
            })
            .await
            .unwrap();
        let q = url
            .query_pairs()
            .collect::<std::collections::HashMap<_, _>>();
        for (k, v) in [
            ("scope", "openid email"),
            ("response_type", "code"),
            ("code_challenge_method", "S256"),
            ("code_challenge", "challenge"),
            ("prompt", "login"),
            ("max_age", "0"),
            ("nonce", "nonce"),
            ("state", "state"),
            ("client_id", ID),
        ] {
            assert!(q[k] == v);
        }
        check(&c).await.unwrap();
        p.edit(|s| {
            let r = &s.requests[1];
            let form = url::form_urlencoded::parse(r.body().unwrap().as_bytes().unwrap())
                .collect::<std::collections::HashMap<_, _>>();
            assert!(
                form["code"] == "code"
                    && form["code_verifier"] == "proof"
                    && !form.contains_key("scope")
            );
            if auth == ClientAuth::Basic {
                assert!(
                    r.headers()["authorization"]
                        == format!("Basic {}", STANDARD.encode("id%3A+%2B:s%3A%26+%25"))
                );
                assert!(!form.contains_key("client_secret"));
            } else {
                assert!(
                    form["client_id"] == ID
                        && form["client_secret"] == "s:& %"
                        && !r.headers().contains_key("authorization")
                );
            }
        });
    }
}

#[test]
fn transport_policy() {
    // reqwest exposes configured proxies and the redirect policy on the
    // builder. Use only synthetic settings, never dump a request or credentials.
    let builder =
        reqwest::Client::builder().proxy(reqwest::Proxy::all("http://proxy.invalid").unwrap());
    assert!(format!("{builder:?}").contains("proxies"));
    let builder = client::direct(builder);
    let settings = format!("{builder:?}");
    assert!(!settings.contains("proxies"));
    assert!(settings.contains("Policy(None)"));
}

#[tokio::test(start_paused = true)]
async fn callback_budget() {
    use tokio::time::{Duration, Instant};
    for (delay, remaining, ok) in [(6, 20, true), (7, 60, false), (5, 8, false)] {
        let (p, c, _) = setup();
        p.edit(|s| s.delay = Duration::from_secs(delay));
        let expect = Expect {
            nonce: "nonce",
            signed_in_after: None,
        };
        let result = c.redeem(
            Instant::now() + Duration::from_secs(remaining),
            "code",
            "proof",
            &expect,
        );
        fn send<T: Send>(_: &T) {}
        send(&result);
        match result.await {
            Ok(_) => assert!(ok),
            Err(e) => {
                assert!(!ok);
                assert_eq!(e, OidcError::Late);
            }
        }
    }
}
#[tokio::test]
async fn token_response_and_header() {
    let (p, c, _) = setup();
    for v in [
        json!({"error":"private"}),
        json!({"id_token":null}),
        json!({"id_token":"bad"}),
    ] {
        p.edit(|s| s.token_response = Some(v));
        assert!(check(&c).await.is_err());
    }
    let good = p.edit(|s| {
        s.token_response = None;
        s.token()
    });
    for (field, bad) in [
        ("access_token", None),
        ("access_token", Some(json!(""))),
        ("token_type", None),
        ("token_type", Some(json!("mac"))),
        ("error", Some(json!("private"))),
    ] {
        let mut v = good.clone();
        match bad {
            Some(bad) => v[field] = bad,
            None => drop(v.as_object_mut().unwrap().remove(field)),
        }
        p.edit(|s| s.token_response = Some(v));
        assert_eq!(check(&c).await.err(), Some(OidcError::Token), "{field}");
    }
    p.edit(|s| {
        s.token_response = None;
        s.header_extra = r#""\u0061lg":"ES256""#.into();
    });
    assert!(matches!(check(&c).await, Err(OidcError::IdToken("json"))));
    p.edit(|s| {
        s.header_extra.clear();
        s.claims["email_verified"] = json!("true");
        s.metadata["authorization_response_iss_parameter_supported"] = json!(true);
    });
    assert!(!check(&c).await.unwrap().email_verified);
}
#[tokio::test]
async fn cold_unknown() {
    let (p, c, clock) = setup();
    p.edit(|s| s.header["kid"] = json!("missing"));
    for _ in 0..2 {
        assert!(check(&c).await.is_err());
    }
    assert_eq!(p.counts(), [1, 2, 1]);
    clock.advance(Duration::MINUTE);
    assert!(check(&c).await.is_err());
    assert_eq!(p.counts(), [1, 3, 2]);
}
#[tokio::test]
async fn simultaneous_callbacks() {
    for fail in [false, true] {
        let (p, c, clock) = setup();
        c.metadata().await.unwrap();
        if fail {
            p.edit(|s| s.fault[2] = Fault::Failure);
        }
        let mut callers = Vec::new();
        for _ in 0..10 {
            let mut f = Box::pin(check(&c));
            std::future::poll_fn(|cx| {
                assert!(f.as_mut().poll(cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            callers.push(f);
        }
        for f in callers {
            assert_eq!(f.await.is_err(), fail);
        }
        assert_eq!(p.counts(), [1, 10, 1]);
        p.edit(|s| s.fault[2] = Fault::Good);
        clock.advance(Duration::seconds(4));
        assert_eq!(check(&c).await.is_err(), fail);
        clock.advance(Duration::SECOND);
        check(&c).await.unwrap();
        assert_eq!(p.counts(), [1, 12, if fail { 2 } else { 1 }]);
    }
}
#[tokio::test]
async fn body_without_length() {
    for n in [262144, 262145] {
        let body = reqwest::Body::from(vec![0; n]);
        let response: reqwest::Response = axum::http::Response::new(body).into();
        assert!(!response.headers().contains_key("content-length"));
        assert_eq!(
            client::bounded(response, OidcError::Token).await.is_ok(),
            n == 262144
        );
    }
}

#[tokio::test(start_paused = true)]
async fn expired_callback_does_not_spend_code() {
    let (p, c, _) = setup();
    c.metadata().await.unwrap();
    let result = c
        .redeem(
            tokio::time::Instant::now(),
            "code",
            "proof",
            &Expect {
                nonce: "nonce",
                signed_in_after: None,
            },
        )
        .await;
    assert!(matches!(result, Err(OidcError::Late)));
    assert_eq!(p.counts(), [1, 0, 0]);
}
#[test]
fn additional_ca_and_redaction() {
    let cfg = OidcConfig {
        name: "private".into(),
        issuer: ISSUER.into(),
        client_id: ID.into(),
        client_secret: Some(signxline_core::Secret("secret".into())),
        ca_file: Some(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../signxline-seal/tests/fixtures/openssl-root.pem"),
        ),
        ..Default::default()
    };
    let checked = cfg
        .check(false, Some(&"https://app.example/".parse().unwrap()))
        .unwrap();
    assert!(!checked.ca.is_empty());
    let debug = format!("{cfg:?} {checked:?}");
    for private in [ISSUER, ID, "secret", "private", "app.example"] {
        assert!(!debug.contains(private));
    }
    Client::new(
        Arc::new(checked),
        Arc::new(FixedClock::new(OffsetDateTime::UNIX_EPOCH)),
    )
    .unwrap();
}
#[tokio::test]
async fn token_limit() {
    let (p, c, _) = setup();
    // Adjust a signed claim to reach the exact compact serialization limit.
    let len = c.exchange("code", "proof").await.unwrap().id_token.len();
    let pad = (16384 - len) * 3 / 4 - 9;
    for n in pad.saturating_sub(3)..=pad + 3 {
        p.edit(|s| s.claims["pad"] = json!("a".repeat(n)));
        let t = c.exchange("code", "proof").await.unwrap();
        if t.id_token.len() == 16384 {
            check(&c).await.unwrap();
            p.edit(|s| s.claims["pad"] = json!("a".repeat(n + 1)));
            assert!(matches!(check(&c).await, Err(OidcError::IdToken("size"))));
            return;
        }
    }
    panic!("missing boundary case");
}
#[tokio::test]
async fn issuer_promise_and_normal_login() {
    let (p, c, _) = setup();
    p.edit(|s| {
        s.metadata["authorization_response_iss_parameter_supported"] = json!(true);
        s.claims.as_object_mut().unwrap().remove("auth_time");
    });
    assert!(c.metadata().await.unwrap().iss_required);
    let url = c
        .authorize_url(&Ask {
            state: "state",
            nonce: "nonce",
            challenge: "challenge",
            prompt_login: false,
        })
        .await
        .unwrap();
    assert!(
        !url.query_pairs()
            .any(|(k, _)| k == "prompt" || k == "max_age")
    );
    let tokens = c.exchange("code", "proof").await.unwrap();
    c.claims(
        &tokens,
        &Expect {
            nonce: "nonce",
            signed_in_after: None,
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn stops_at_first_excess_chunk() {
    let lengths = [128 * 1024, 128 * 1024, 1].into_iter();
    let result = client::read_chunks(
        lengths,
        async |lengths: &mut std::array::IntoIter<usize, 3>| {
            let n = lengths.next().expect("read beyond the limit");
            Ok(Some(axum::body::Bytes::from(vec![0; n])))
        },
        OidcError::Keys,
    )
    .await;
    assert!(matches!(result, Err(OidcError::Keys)));
}
/// The time that the exchange takes counts against the token.
#[tokio::test]
async fn expired_meanwhile() {
    let (_, c, clock) = setup();
    let tokens = c.exchange("code", "proof").await.unwrap();
    let expect = Expect {
        nonce: "nonce",
        signed_in_after: None,
    };
    clock.advance(Duration::seconds(659));
    c.claims(&tokens, &expect).await.unwrap();
    clock.advance(Duration::SECOND);
    assert!(matches!(
        c.claims(&tokens, &expect).await,
        Err(OidcError::IdToken("time"))
    ));
}

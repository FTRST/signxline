//! In-memory provider for route and client tests. Enable oidc-testing in
//! dev-dependencies and set claims from the authorization URL before callback.
use super::*;
use crate::Clock;
use aws_lc_rs::{
    rand::SystemRandom,
    rsa::KeySize,
    signature::{
        ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, RSA_PKCS1_SHA256, RsaKeyPair,
    },
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
pub const ISSUER: &str = "https://provider/";
pub const ID: &str = "id: +";
#[derive(Clone, Copy)]
pub enum Fault {
    Good,
    Failure,
    Redirect,
    Hang,
    Oversize,
    Malformed,
}
pub struct Settings {
    pub metadata: Value,
    pub header: Value,
    pub claims: Value,
    pub keys: Value,
    pub extra: String,
    pub header_extra: String,
    pub delay: std::time::Duration,
    pub corrupt: bool,
    /// Discovery, exchange, JWKS, in that order.
    pub fault: [Fault; 3],
    pub token_started: Option<Arc<Notify>>,
    pub gate: Option<Arc<Notify>>,
    pub token_response: Option<Value>,
    pub requests: Vec<reqwest::Request>,
    counts: [usize; 3],
    ec: EcdsaKeyPair,
    rsa: Option<RsaKeyPair>,
}
impl Settings {
    pub fn rsa(&mut self) {
        let key = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        // Generated 2048-bit PKCS#1 public key with exponent 65537.
        let der = key.public_key().as_ref();
        assert!(
            der.len() == 270
                && der.starts_with(&[0x30, 0x82, 1, 10, 2, 0x82, 1, 1, 0])
                && der.ends_with(&[2, 3, 1, 0, 1])
        );
        self.keys = json!([{"kty":"RSA","kid":"a","n":B64.encode(&der[9..265]),"e":"AQAB"}]);
        self.header["alg"] = json!("RS256");
        self.rsa = Some(key);
    }
    pub(super) fn token(&self) -> Value {
        if let Some(v) = &self.token_response {
            return v.clone();
        }
        let mut body = self.claims.to_string();
        if !self.extra.is_empty() {
            body.insert_str(1, &format!("{},", self.extra));
        }
        let mut head = self.header.to_string();
        if !self.header_extra.is_empty() {
            head.insert_str(1, &format!("{},", self.header_extra));
        }
        let msg = format!("{}.{}", B64.encode(head), B64.encode(body));
        let rng = SystemRandom::new();
        let mut sig = if let Some(key) = &self.rsa {
            let mut out = vec![0; 256];
            key.sign(&RSA_PKCS1_SHA256, &rng, msg.as_bytes(), &mut out)
                .unwrap();
            out
        } else {
            self.ec
                .sign(&rng, msg.as_bytes())
                .unwrap()
                .as_ref()
                .to_vec()
        };
        if self.corrupt {
            sig[0] ^= 1;
        }
        json!({"access_token":"discard","token_type":"Bearer","id_token":format!("{msg}.{}",B64.encode(sig))})
    }
}
#[derive(Clone)]
pub struct Provider(Arc<Mutex<Settings>>);
impl Default for Provider {
    fn default() -> Self {
        let ec = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let point = ec.public_key().as_ref();
        Self(Arc::new(Mutex::new(Settings {
            metadata: json!({"issuer":ISSUER,"authorization_endpoint":"https://provider/auth","token_endpoint":"https://provider/token","jwks_uri":"https://provider/keys"}),
            header: json!({"alg":"ES256","kid":"a"}),
            claims: json!({"iss":ISSUER,"aud":ID,"sub":"user","exp":600,"iat":0,"auth_time":0,"nonce":"nonce","email":"user@example.org","email_verified":true}),
            keys: json!([{"kid":"a","kty":"EC","crv":"P-256","x":B64.encode(&point[1..33]),"y":B64.encode(&point[33..])}]),
            extra: String::new(),
            header_extra: String::new(),
            delay: std::time::Duration::ZERO,
            corrupt: false,
            fault: [Fault::Good; 3],
            token_started: None,
            gate: None,
            counts: [0; 3],
            requests: vec![],
            ec,
            rsa: None,
            token_response: None,
        })))
    }
}
impl Provider {
    pub fn edit<T>(&self, f: impl FnOnce(&mut Settings) -> T) -> T {
        f(&mut self.0.lock().unwrap())
    }
    pub fn counts(&self) -> [usize; 3] {
        self.edit(|s| s.counts)
    }
    pub fn attach(&self, mut c: Client) -> Client {
        c.provider = Some(self.clone());
        c
    }
    pub fn client(&self, clock: Arc<dyn Clock>, auth: ClientAuth) -> Client {
        let cfg = OidcConfig {
            name: "Provider".into(),
            issuer: ISSUER.into(),
            client_id: ID.into(),
            client_secret: Some(signxline_core::Secret("s:& %".into())),
            client_auth: auth,
            ..Default::default()
        }
        .check(false, Some(&"https://app/".parse().unwrap()))
        .unwrap();
        self.attach(Client::new(Arc::new(cfg), clock).unwrap())
    }
    pub(super) async fn respond(&self, r: reqwest::Request) -> reqwest::Response {
        let i = match r.url().path() {
            "/.well-known/openid-configuration" => 0,
            "/token" => 1,
            "/keys" => 2,
            _ => panic!("unexpected route"),
        };
        let (delay, gate, fault, answer) = self.edit(|s| {
            s.counts[i] += 1;
            if i == 1
                && let Some(n) = &s.token_started
            {
                n.notify_one();
            }
            s.requests.push(r);
            (
                s.delay,
                s.gate.clone(),
                s.fault[i],
                match i {
                    0 => s.metadata.clone(),
                    1 => s.token(),
                    _ => json!({"keys":s.keys}),
                },
            )
        });
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        if let Some(g) = gate {
            g.notified().await;
        }
        let mut response = axum::http::Response::builder();
        let mut body = answer.to_string();
        match fault {
            Fault::Good => {}
            Fault::Failure => response = response.status(500),
            Fault::Redirect => {
                response = response
                    .status(302)
                    .header("location", "https://provider/other")
            }
            Fault::Hang => std::future::pending::<()>().await,
            Fault::Oversize => body.push_str(&" ".repeat(256 * 1024)),
            Fault::Malformed => body.clear(),
        }
        response.body(reqwest::Body::from(body)).unwrap().into()
    }
}

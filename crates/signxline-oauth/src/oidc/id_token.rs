use super::{Client, OidcError, OidcError::IdToken, Tokens};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::Deserializer;
use serde::de::{Error, MapAccess, Visitor};
use serde_json::{Map, Value};
use time::OffsetDateTime;

pub struct Expect<'a> {
    pub nonce: &'a str,
    pub signed_in_after: Option<OffsetDateTime>,
}
pub struct Claims {
    pub subject: String,
    pub email: Option<String>,
    pub email_verified: bool,
}

// Reject duplicate names including escaped aliases and unknown extensions.
// No nested object is ever interpreted as a header or claim.
struct Unique;
impl<'de> Visitor<'de> for Unique {
    type Value = Value;
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Value, A::Error> {
        let mut out = Map::new();
        while let Some((name, value)) = input.next_entry()? {
            if out.insert(name, value).is_some() {
                return Err(A::Error::custom("duplicate"));
            }
        }
        Ok(Value::Object(out))
    }
}
fn object(segment: &str) -> Result<Value, OidcError> {
    let bytes = B64.decode(segment).map_err(|_| IdToken("encoding"))?;
    let mut de = serde_json::Deserializer::from_slice(&bytes);
    let v = (&mut de)
        .deserialize_map(Unique)
        .map_err(|_| IdToken("json"))?;
    de.end().map_err(|_| IdToken("json"))?;
    Ok(v)
}
impl Client {
    pub async fn claims(&self, tokens: &Tokens, expect: &Expect<'_>) -> Result<Claims, OidcError> {
        let token = &tokens.id_token;
        if token.len() > 16384 {
            return Err(IdToken("size"));
        }
        let (msg, sig) = token.rsplit_once('.').ok_or(IdToken("format"))?;
        let (head, body) = msg.split_once('.').ok_or(IdToken("format"))?;
        let h = object(head)?;
        let alg = h["alg"].as_str().ok_or(IdToken("algorithm"))?;
        if !matches!(alg, "RS256" | "ES256") || h.get("crit").is_some() {
            return Err(IdToken("header"));
        }
        let kid = h
            .get("kid")
            .map(|k| k.as_str().ok_or(IdToken("key")))
            .transpose()?;
        let sig = B64.decode(sig).map_err(|_| IdToken("encoding"))?;
        self.keys(kid)
            .await?
            .select(kid)
            .ok_or(IdToken("key"))?
            .verify(alg, msg.as_bytes(), &sig)?;
        let c = object(body)?;
        if c["iss"] != self.config.issuer {
            return Err(IdToken("issuer"));
        }
        let id = self.config.client_id.as_str();
        // No other audience is trusted.
        let ours = match &c["aud"] {
            Value::String(a) => a == id,
            Value::Array(a) => !a.is_empty() && a.iter().all(|v| v == id),
            _ => false,
        };
        if !ours {
            return Err(IdToken("audience"));
        }
        if c.get("azp").is_some_and(|azp| azp != id) {
            return Err(IdToken("party"));
        }
        // Read after the exchange and the keys, which take time.
        let now = self.clock.now().unix_timestamp();
        if c["exp"].as_i64().is_none_or(|exp| exp <= now - 60)
            || c["iat"].as_i64().is_none_or(|iat| iat > now + 60)
            || c.get("nbf")
                .is_some_and(|nbf| nbf.as_i64().is_none_or(|nbf| nbf > now + 60))
        {
            return Err(IdToken("time"));
        }
        if let Some(after) = expect.signed_in_after
            && c["auth_time"]
                .as_i64()
                .is_none_or(|t| t < after.unix_timestamp() - 60 || t > now + 60)
        {
            return Err(IdToken("freshness"));
        }
        let nonce = c["nonce"].as_str().ok_or(IdToken("nonce"))?;
        verify_slices_are_equal(nonce.as_bytes(), expect.nonce.as_bytes())
            .map_err(|_| IdToken("nonce"))?;
        let subject = c["sub"]
            .as_str()
            .filter(|s| (1..=255).contains(&s.chars().count()))
            .ok_or(IdToken("subject"))?;
        Ok(Claims {
            subject: subject.into(),
            email: c["email"].as_str().map(str::to_owned),
            email_verified: c["email_verified"] == true,
        })
    }
}

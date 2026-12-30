use super::OidcError;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED, RSA_PKCS1_2048_8192_SHA256, RsaPublicKeyComponents, UnparsedPublicKey,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde_json::Value;

pub(super) struct Keys(Vec<(Option<String>, Key)>);
pub(super) enum Key {
    Rsa(Vec<u8>, Vec<u8>),
    Ec(Vec<u8>),
}

pub(super) fn rsa_size(n: &[u8]) -> bool {
    matches!(n.len(), 256..=1024) && n[0] != 0 && (n.len() > 256 || n[0] >= 128)
}
impl Key {
    fn parse(v: &Value) -> Option<Self> {
        if v.get("use").is_some_and(|u| u != "sig") {
            return None;
        }
        let bytes = |name: &str| B64.decode(v[name].as_str()?).ok();
        let (alg, key) = match v["kty"].as_str()? {
            "RSA" => {
                let n = bytes("n")?;
                let e = bytes("e")?;
                if !rsa_size(&n) || e.is_empty() || e[0] == 0 {
                    return None;
                }
                ("RS256", Self::Rsa(n, e))
            }
            "EC" if v["crv"] == "P-256" => {
                let x = bytes("x")?;
                let y = bytes("y")?;
                if x.len() != 32 || y.len() != 32 {
                    return None;
                }
                ("ES256", Self::Ec([&[4][..], &x, &y].concat()))
            }
            _ => return None,
        };
        v.get("alg").is_none_or(|a| a == alg).then_some(key)
    }
    pub(super) fn verify(&self, alg: &str, msg: &[u8], sig: &[u8]) -> Result<(), OidcError> {
        match self {
            Self::Rsa(n, e) if alg == "RS256" => {
                RsaPublicKeyComponents { n, e }.verify(&RSA_PKCS1_2048_8192_SHA256, msg, sig)
            }
            Self::Ec(point) if alg == "ES256" => {
                UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point).verify(msg, sig)
            }
            _ => return Err(OidcError::IdToken("algorithm")),
        }
        .map_err(|_| OidcError::IdToken("signature"))
    }
}
impl Keys {
    pub(super) fn parse(body: &[u8]) -> Result<Self, OidcError> {
        let v: Value = serde_json::from_slice(body).map_err(|_| OidcError::Keys)?;
        let mut keys = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for item in v["keys"].as_array().ok_or(OidcError::Keys)? {
            if let Some(key) = Key::parse(item) {
                let id = match item.get("kid") {
                    Some(v) => {
                        let id = v.as_str().ok_or(OidcError::Keys)?;
                        if !ids.insert(id) {
                            return Err(OidcError::Keys);
                        }
                        Some(id.to_owned())
                    }
                    None => None,
                };
                keys.push((id, key));
            }
        }
        if keys.is_empty() {
            return Err(OidcError::Keys);
        }
        Ok(Self(keys))
    }
    pub(super) fn select(&self, kid: Option<&str>) -> Option<&Key> {
        match kid {
            Some(id) => self
                .0
                .iter()
                .find(|(k, _)| k.as_deref() == Some(id))
                .map(|(_, k)| k),
            None if self.0.len() == 1 => Some(&self.0[0].1),
            None => None,
        }
    }
}

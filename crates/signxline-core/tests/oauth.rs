use std::collections::BTreeSet;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use signxline_core::IntegrationKeyId;
use signxline_core::oauth::{
    Scope, ScopeError, parse_scopes, pkce_s256_matches, redirect_uri_registered,
};

/// The S256 challenge of `verifier`, computed here so a test can make the
/// hash match while the verifier itself breaks a rule.
fn s256(verifier: &str) -> String {
    let digest = Sha256::digest(verifier.as_bytes());
    URL_SAFE_NO_PAD.encode(&digest[..])
}

#[test]
fn pkce_rfc7636_appendix_b() {
    let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
    assert_eq!(s256(verifier), challenge);
    assert!(pkce_s256_matches(challenge, verifier));

    // One character of the verifier changed.
    let other_verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXj";
    assert!(!pkce_s256_matches(challenge, other_verifier));
    // One character of the challenge changed.
    let other_challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cN";
    assert!(!pkce_s256_matches(other_challenge, verifier));

    // Too short, too long, or a character outside RFC 7636 §4.1: refused,
    // also with the challenge that matches.
    let short = &verifier[..42];
    assert!(!pkce_s256_matches(challenge, short));
    assert!(!pkce_s256_matches(&s256(short), short));
    let long = "a".repeat(129);
    assert!(!pkce_s256_matches(&s256(&long), &long));
    let plus = format!("+{}", &verifier[1..]);
    assert!(!pkce_s256_matches(&s256(&plus), &plus));

    // The bounds are inclusive.
    let min = "a".repeat(43);
    assert!(pkce_s256_matches(&s256(&min), &min));
    let max = "-._~".repeat(32);
    assert_eq!(max.len(), 128);
    assert!(pkce_s256_matches(&s256(&max), &max));
}

#[test]
fn scopes_parse() {
    let s = parse_scopes("signature impersonation").unwrap();
    assert_eq!(
        s.recognised,
        BTreeSet::from([Scope::Signature, Scope::Impersonation])
    );
    assert!(s.unrecognised.is_empty());

    let s = parse_scopes("signature  foo extended foo").unwrap();
    assert_eq!(
        s.recognised,
        BTreeSet::from([Scope::Signature, Scope::Extended])
    );
    assert_eq!(s.unrecognised, ["foo"]);

    let s = parse_scopes(" signature signature ").unwrap();
    assert_eq!(s.recognised, BTreeSet::from([Scope::Signature]));
    assert!(s.unrecognised.is_empty());

    let s = parse_scopes("Signature").unwrap();
    assert!(s.recognised.is_empty());
    assert_eq!(s.unrecognised, ["Signature"]);

    let s = parse_scopes("b a b").unwrap();
    assert_eq!(s.unrecognised, ["b", "a"]);

    assert_eq!(parse_scopes(""), Err(ScopeError::Empty));
    assert_eq!(parse_scopes("   "), Err(ScopeError::Empty));

    for bad in ["signature\u{1}", "sig\tnature", "a\"b", "a\\b", "é"] {
        assert_eq!(
            parse_scopes(bad),
            Err(ScopeError::InvalidCharacter),
            "{bad:?}"
        );
    }

    assert_eq!(Scope::Signature.as_str(), "signature");
    assert_eq!(Scope::Impersonation.as_str(), "impersonation");
    assert_eq!(Scope::Extended.as_str(), "extended");
}

#[test]
fn redirect_uri_exact_only() {
    let cb = "https://app.example/cb";
    let registered = [cb.to_owned()];
    assert!(redirect_uri_registered(&registered, cb));
    for other in [
        "https://app.example/cb/",
        "https://APP.example/cb",
        "https://app.example/cb?x=1",
        "https://app.example/c",
        "https://app.example/cb#f",
    ] {
        assert!(!redirect_uri_registered(&registered, other), "{other}");
    }
    assert!(!redirect_uri_registered(&[], cb));
}

#[test]
fn loopback_redirect_uri_any_port() {
    // RFC 8252 §7.3 (D-0460): only the port of a loopback address may differ.
    for (registered, given) in [
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:50123/callback",
        ),
        ("http://127.0.0.1/callback", "http://127.0.0.1:1/callback"),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1/callback",
        ),
        ("http://[::1]:47811/callback", "http://[::1]:65535/callback"),
        ("http://127.0.0.1:8080", "http://127.0.0.1:9090"),
        ("http://127.0.0.1:8080?a=1", "http://127.0.0.1:9090?a=1"),
    ] {
        assert!(
            redirect_uri_registered(&[registered.to_owned()], given),
            "{registered} should take {given}"
        );
    }
    for (registered, given) in [
        // Path, query, host or scheme differ.
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:50123/callback/",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:50123/other",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:50123/callback?x=1",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://[::1]:47811/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "https://127.0.0.1:50123/callback",
        ),
        (
            "https://127.0.0.1:47811/callback",
            "https://127.0.0.1:50123/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "HTTP://127.0.0.1:50123/callback",
        ),
        // localhost stays exact (RFC 8252 §8.3).
        (
            "http://localhost:47811/callback",
            "http://localhost:50123/callback",
        ),
        // Not a loopback address, or not a valid port.
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1.evil.example/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1@evil.example/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:0/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:080/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:65536/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:1x/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:50123#/callback",
        ),
        (
            "http://127.0.0.1:47811/callback",
            "http://127.0.0.1:50123/callback#f",
        ),
        ("http://127.0.0.1.evil.example/cb", "http://127.0.0.1:1/cb"),
        // A registered address that only starts like a loopback one gets no
        // port rule either.
        (
            "http://127.0.0.1.evil.example/cb",
            "http://127.0.0.1:1.evil.example/cb",
        ),
        (
            "http://127.0.0.1@evil.example/cb",
            "http://127.0.0.1:1@evil.example/cb",
        ),
    ] {
        assert!(
            !redirect_uri_registered(&[registered.to_owned()], given),
            "{registered} should refuse {given}"
        );
    }
}

#[test]
fn integration_key_id_roundtrip() {
    let id: IntegrationKeyId = "9F3C2A10-0000-4000-8000-00000000000A".parse().unwrap();
    assert_eq!(id.to_string(), "9f3c2a10-0000-4000-8000-00000000000a");
    let json = serde_json::to_string(&id).unwrap();
    assert_eq!(json, "\"9f3c2a10-0000-4000-8000-00000000000a\"");
    let back: IntegrationKeyId = serde_json::from_str(&json).unwrap();
    assert_eq!(back, id);
}

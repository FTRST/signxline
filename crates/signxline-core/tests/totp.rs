use signxline_core::totp::{
    MIN_SECRET_LEN, base32_encode, totp_code, totp_matching_step, totp_step,
};
use time::OffsetDateTime;

const SECRET: &[u8] = b"12345678901234567890";

fn at(unix: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(unix).unwrap()
}

/// The six-digit code of `step`, as a user types it.
fn code_text(step: u64) -> String {
    let code = totp_code(SECRET, step);
    format!("{code:06}")
}

#[test]
fn totp_rfc6238_sha1_vectors() {
    // RFC 6238 appendix B (SHA-1): the last six digits of the published
    // eight-digit values.
    let vectors: [(i64, u32, &str); 6] = [
        (59, 287082, "287082"),
        (1111111109, 81804, "081804"),
        (1111111111, 50471, "050471"),
        (1234567890, 5924, "005924"),
        (2000000000, 279037, "279037"),
        (20000000000, 353130, "353130"),
    ];
    for (unix, code, text) in vectors {
        let step = totp_step(at(unix));
        assert_eq!(totp_code(SECRET, step), code, "t = {unix}");
        assert_eq!(code_text(step), text, "t = {unix}");
    }
    let now = at(1111111109);
    assert_eq!(
        totp_matching_step(SECRET, "081804", now),
        Some(totp_step(now))
    );
}

#[test]
fn totp_step_is_thirty_seconds_and_zero_before_1970() {
    assert_eq!(totp_step(at(0)), 0);
    assert_eq!(totp_step(at(29)), 0);
    assert_eq!(totp_step(at(30)), 1);
    assert_eq!(totp_step(at(-1)), 0);
    assert_eq!(totp_step(at(-100_000)), 0);
}

#[test]
fn totp_accepts_one_step_of_drift() {
    let now = at(1111111109);
    let step = totp_step(now);
    let codes = [step - 2, step - 1, step, step + 1, step + 2].map(code_text);
    // The test means something only if the five codes differ.
    for (i, a) in codes.iter().enumerate() {
        for b in &codes[i + 1..] {
            assert_ne!(a, b, "pick another time: two codes collide");
        }
    }

    assert_eq!(totp_matching_step(SECRET, &codes[1], now), Some(step - 1));
    assert_eq!(totp_matching_step(SECRET, &codes[2], now), Some(step));
    assert_eq!(totp_matching_step(SECRET, &codes[3], now), Some(step + 1));
    assert_eq!(totp_matching_step(SECRET, &codes[0], now), None);
    assert_eq!(totp_matching_step(SECRET, &codes[4], now), None);
}

#[test]
fn totp_matching_step_at_step_zero() {
    let now = at(0);
    assert_eq!(totp_matching_step(SECRET, &code_text(0), now), Some(0));
    assert_eq!(totp_matching_step(SECRET, &code_text(1), now), Some(1));
}

/// The full-width form (U+FF10 to U+FF19) of an ASCII digit.
fn to_full_width(digit: char) -> char {
    char::from_u32(0xFF10 + digit.to_digit(10).unwrap()).unwrap()
}

#[test]
fn totp_code_must_be_six_digits() {
    let now = at(1111111109);
    let good = code_text(totp_step(now));
    assert_eq!(good, "081804");
    assert!(totp_matching_step(SECRET, &good, now).is_some());

    let mut letter = good.clone().into_bytes();
    letter[2] = b'a';
    let letter = String::from_utf8(letter).unwrap();
    let full_width: String = good.chars().map(to_full_width).collect();
    let built = [
        good[..5].to_owned(),
        format!("{good}0"),
        letter,
        format!(" {good}"),
        format!("{good} "),
        full_width,
    ];
    for code in &built {
        assert_eq!(totp_matching_step(SECRET, code, now), None, "{code:?}");
    }
    for code in ["12345", "1234567", "12a456", " 123456", "１２３４５６", ""] {
        assert_eq!(totp_matching_step(SECRET, code, now), None, "{code:?}");
    }
}

#[test]
fn base32_rfc4648_vectors() {
    let vectors = [
        ("", ""),
        ("f", "MY"),
        ("fo", "MZXQ"),
        ("foo", "MZXW6"),
        ("foob", "MZXW6YQ"),
        ("fooba", "MZXW6YTB"),
        ("foobar", "MZXW6YTBOI"),
    ];
    for (input, encoded) in vectors {
        assert_eq!(base32_encode(input.as_bytes()), encoded, "{input:?}");
    }
    assert_eq!(base32_encode(SECRET), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
}

#[test]
fn totp_secret_under_128_bits_never_matches() {
    let now = at(1111111109);
    let step = totp_step(now);
    for len in [0, 1, MIN_SECRET_LEN - 1] {
        let short = &SECRET[..len];
        let code = format!("{:06}", totp_code(short, step));
        assert_eq!(totp_matching_step(short, &code, now), None, "len {len}");
    }
    let shortest = &SECRET[..MIN_SECRET_LEN];
    let code = format!("{:06}", totp_code(shortest, step));
    assert_eq!(totp_matching_step(shortest, &code, now), Some(step));
}

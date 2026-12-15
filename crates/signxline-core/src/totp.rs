//! TOTP (RFC 6238): HMAC-SHA1, 30-second steps, 6 digits; and RFC 4648
//! base32 for `otpauth://` URIs. No I/O.

use aws_lc_rs::constant_time::verify_slices_are_equal;
use aws_lc_rs::hmac;
use time::OffsetDateTime;

/// The length of a time step in seconds (RFC 6238 §4.1, the default X).
const STEP_SECONDS: u64 = 30;

/// The number of digits in a code.
const DIGITS: usize = 6;

/// The code for `step` (RFC 4226 §5.3 dynamic truncation, 6 digits).
pub fn totp_code(secret: &[u8], step: u64) -> u32 {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let mac = tag.as_ref();
    // A SHA-1 tag is 20 bytes and the offset at most 15, so the four
    // bytes at `offset` are always inside it.
    let offset = usize::from(mac[mac.len() - 1] & 0x0f);
    let mut word = [0u8; 4];
    word.copy_from_slice(&mac[offset..offset + 4]);
    (u32::from_be_bytes(word) & 0x7fff_ffff) % 1_000_000
}

/// The time step of `now`; a time before 1970 gives step 0.
pub fn totp_step(now: OffsetDateTime) -> u64 {
    u64::try_from(now.unix_timestamp()).map_or(0, |t| t / STEP_SECONDS)
}

/// The shortest secret accepted: 128 bits (RFC 4226 §4, R6).
pub const MIN_SECRET_LEN: usize = 16;

/// The step, of now−1, now and now+1 in that order, whose code is `code`.
/// `code` must be exactly six ASCII digits and `secret` at least
/// `MIN_SECRET_LEN` bytes, else nothing matches; each candidate is compared
/// in constant time.
pub fn totp_matching_step(secret: &[u8], code: &str, now: OffsetDateTime) -> Option<u64> {
    let code = code.as_bytes();
    if secret.len() < MIN_SECRET_LEN || code.len() != DIGITS || !code.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let step = totp_step(now);
    [step.checked_sub(1), Some(step), step.checked_add(1)]
        .into_iter()
        .flatten()
        .find(|&candidate| {
            let expected = format!("{:06}", totp_code(secret, candidate));
            verify_slices_are_equal(expected.as_bytes(), code).is_ok()
        })
}

/// The RFC 4648 §6 alphabet.
const BASE32_ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// RFC 4648 base32, upper case, without padding.
pub fn base32_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let mut buffer: u32 = 0;
    let mut bits: u32 = 0;
    for &b in bytes {
        buffer = (buffer << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(base32_char(buffer >> bits));
        }
        // Keep only the bits not yet written.
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(base32_char(buffer << (5 - bits)));
    }
    out
}

/// The alphabet character for the low five bits of `value`.
fn base32_char(value: u32) -> char {
    // The mask keeps the index below 32, inside the alphabet.
    char::from(BASE32_ALPHABET[(value & 0x1f) as usize])
}

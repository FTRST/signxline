//! Checking a signer's access code, and the proof that it was checked.

use argon2::{Argon2, PasswordVerifier};

use crate::Secret;

/// Whether `password` matches the PHC string `hash`. A malformed hash
/// matches nothing. Slow on purpose: async callers run it on the blocking
/// pool, never while a store transaction is open.
pub fn verify_password(hash: &Secret, password: &str) -> bool {
    Argon2::default()
        .verify_password(password.as_bytes(), hash.expose())
        .is_ok()
}

/// What became of comparing a code with a hash. Only [`check_code`] makes one,
/// so whoever takes it needn't believe its caller that a code was right.
#[derive(Debug)]
pub struct CodeCheck {
    right: bool,
    hash: Secret,
}

/// Compares `code`, as the signer typed it, with `hash`. As slow as
/// [`verify_password`].
///
/// Codes are not case-sensitive (D-0152). One from before that was so is
/// stored as it was typed.
pub fn check_code(hash: &Secret, code: &Secret) -> CodeCheck {
    let (typed, lower) = (code.expose(), code.expose().to_lowercase());
    let right = verify_password(hash, typed) || lower != typed && verify_password(hash, &lower);
    CodeCheck {
        right,
        hash: hash.clone(),
    }
}

impl CodeCheck {
    pub fn is_right(&self) -> bool {
        self.right
    }

    /// Whether the code was compared with this hash.
    pub fn is_against(&self, hash: &str) -> bool {
        self.hash.expose() == hash
    }
}

/// Which codes a sender may choose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeFormat {
    /// The fewest characters.
    pub min: u32,
    pub letter: bool,
    /// One of 0–9.
    pub digit: bool,
    /// Neither a letter, a digit nor white space.
    pub special: bool,
}

impl CodeFormat {
    /// The most characters, as the contract documents it.
    const MAX: usize = 50;

    /// `<`, `>`, `&` and `#` are never allowed.
    pub fn accepts(&self, code: &Secret) -> bool {
        let code = code.expose();
        let has = |test: fn(char) -> bool| code.chars().any(test);
        let special = |c: char| !(c.is_alphabetic() || c.is_ascii_digit() || c.is_whitespace());
        !code.contains(['<', '>', '&', '#'])
            && (self.min as usize..=Self::MAX).contains(&code.chars().count())
            && (!self.letter || has(char::is_alphabetic))
            && (!self.digit || has(|c| c.is_ascii_digit()))
            && (!self.special || has(special))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_format_rules() {
        let any = CodeFormat {
            min: 0,
            letter: false,
            digit: false,
            special: false,
        };
        let letter = CodeFormat {
            letter: true,
            ..any
        };
        let digit = CodeFormat { digit: true, ..any };
        let special = CodeFormat {
            special: true,
            ..any
        };
        let min = CodeFormat { min: 3, ..any };
        for (format, code, accepted) in [
            (any, "", true),
            (any, "a b", true),
            (any, "a<", false),
            (any, ">a", false),
            (any, "a&b", false),
            (any, "#", false),
            (min, "ab", false),
            (min, "abc", true),
            // Characters, not bytes.
            (min, "äö", false),
            (any, &"ä".repeat(50), true),
            (any, &"ä".repeat(51), false),
            (letter, "12-", false),
            (letter, "1ä", true),
            (digit, "abc", false),
            // Not 0–9.
            (digit, "a٣", false),
            (digit, "a3", true),
            (special, "a1 \t", false),
            (special, "a1!", true),
        ] {
            let code = Secret(code.to_owned());
            assert_eq!(
                format.accepts(&code),
                accepted,
                "{format:?} {}",
                code.expose()
            );
        }
    }
}

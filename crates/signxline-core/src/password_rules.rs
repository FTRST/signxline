//! What a new password has to have.

use crate::Secret;

/// The rules of one account. The default is the contract's `basic`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PasswordRules {
    /// The fewest characters.
    pub min: u32,
    pub upper: bool,
    pub lower: bool,
    /// One of 0–9.
    pub digit: bool,
    /// Neither a letter, a digit nor white space.
    pub special: bool,
    pub digit_or_special: bool,
}

/// The rule that a password breaks. It says nothing about the password.
#[derive(thiserror::Error, Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrokenRule {
    #[error("it needs at least {0} characters")]
    TooShort(u32),
    #[error("it needs an upper case letter")]
    NoUpper,
    #[error("it needs a lower case letter")]
    NoLower,
    #[error("it needs a digit")]
    NoDigit,
    #[error("it needs a special character")]
    NoSpecial,
    #[error("it needs a digit or a special character")]
    NoDigitOrSpecial,
    #[error("it can't have <, > or a space")]
    Forbidden,
}

impl PasswordRules {
    pub const BASIC: Self = Self {
        min: 6,
        upper: false,
        lower: false,
        digit: false,
        special: false,
        digit_or_special: false,
    };
    pub const MEDIUM: Self = Self {
        min: 7,
        upper: true,
        lower: true,
        digit_or_special: true,
        ..Self::BASIC
    };
    pub const STRONG: Self = Self {
        min: 9,
        upper: true,
        lower: true,
        digit: true,
        special: true,
        digit_or_special: false,
    };

    /// The first rule that `password` breaks is the error.
    pub fn check(&self, password: &Secret) -> Result<(), BrokenRule> {
        let password = password.expose();
        let has = |test: fn(char) -> bool| password.chars().any(test);
        let digit = has(|c| c.is_ascii_digit());
        let special = has(|c| !(c.is_alphabetic() || c.is_ascii_digit() || c.is_whitespace()));
        let need = |rule: bool, met: bool, broken| {
            if rule && !met { Err(broken) } else { Ok(()) }
        };
        let long_enough = password.chars().count() >= self.min as usize;
        need(true, long_enough, BrokenRule::TooShort(self.min))?;
        need(self.upper, has(char::is_uppercase), BrokenRule::NoUpper)?;
        need(self.lower, has(char::is_lowercase), BrokenRule::NoLower)?;
        need(self.digit, digit, BrokenRule::NoDigit)?;
        // The contract says this only at these two rules.
        let clean = !password.contains(['<', '>', ' ']);
        need(
            self.special || self.digit_or_special,
            clean,
            BrokenRule::Forbidden,
        )?;
        need(self.special, special, BrokenRule::NoSpecial)?;
        need(
            self.digit_or_special,
            digit || special,
            BrokenRule::NoDigitOrSpecial,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(rules: PasswordRules, password: &str) -> Result<(), BrokenRule> {
        rules.check(&Secret(password.to_owned()))
    }

    #[test]
    fn the_named_types() {
        use BrokenRule::*;
        let (basic, medium, strong) = (
            PasswordRules::BASIC,
            PasswordRules::MEDIUM,
            PasswordRules::STRONG,
        );
        for (rules, password, expected) in [
            (basic, "12345", Err(TooShort(6))),
            (basic, "123456", Ok(())),
            (basic, "a phrase with spaces", Ok(())),
            (medium, "Abcde1", Err(TooShort(7))),
            (medium, "abcdef1", Err(NoUpper)),
            (medium, "ABCDEF1", Err(NoLower)),
            (medium, "Abcdefg", Err(NoDigitOrSpecial)),
            (medium, "Abcdef1", Ok(())),
            (medium, "Abcdef!", Ok(())),
            (strong, "Abcdef1!", Err(TooShort(9))),
            (strong, "Abcdefgh!", Err(NoDigit)),
            (strong, "Abcdefgh1", Err(NoSpecial)),
            (strong, "Abcdefg1!", Ok(())),
        ] {
            assert_eq!(check(rules, password), expected, "{password}");
        }
    }

    #[test]
    fn each_rule() {
        use BrokenRule::*;
        let basic = PasswordRules::BASIC;
        let upper = PasswordRules {
            upper: true,
            ..basic
        };
        let lower = PasswordRules {
            lower: true,
            ..basic
        };
        let digit = PasswordRules {
            digit: true,
            ..basic
        };
        let special = PasswordRules {
            special: true,
            ..basic
        };
        let either = PasswordRules {
            digit_or_special: true,
            ..basic
        };
        for (rules, good, bad, broken) in [
            (upper, "aaaaaA", "aaaaaa", NoUpper),
            (lower, "AAAAAa", "AAAAAA", NoLower),
            (digit, "aaaa 1", "aaaaaa", NoDigit),
            (special, "aaaaa-", "aaaaa1", NoSpecial),
            (either, "aaaaa1", "aaaaaa", NoDigitOrSpecial),
            (special, "aaaaa!", "aaa a!", Forbidden),
            (special, "aaaaa!", "aaa<a!", Forbidden),
            (either, "aaaaa!", "aaa>a1", Forbidden),
        ] {
            assert_eq!(check(rules, good), Ok(()), "{good}");
            assert_eq!(check(rules, bad), Err(broken), "{bad}");
        }
    }

    /// Characters are counted, not bytes. A letter is one in any script.
    #[test]
    fn characters_outside_ascii() {
        assert_eq!(
            check(PasswordRules::BASIC, "äääää"),
            Err(BrokenRule::TooShort(6))
        );
        assert_eq!(check(PasswordRules::BASIC, "ääääää"), Ok(()));
        assert_eq!(check(PasswordRules::MEDIUM, "Äääääß€"), Ok(()));
        // An Arabic digit is none of 0–9, and nothing special either.
        let strong = check(PasswordRules::STRONG, "Äääääää٣!");
        assert_eq!(strong, Err(BrokenRule::NoDigit));
    }
}

use std::fmt;

use crate::{
    IdentityError, KnownWords,
    guessable::{Weakness, weakness},
};

/// A new password as somebody typed it, of an allowed length: 15 to 128
/// characters, counted as Unicode code points. Nobody knows yet whether it
/// is easy to guess: [`NewPassword::judge`] says so, and only then is it a
/// [`Password`]. There are no rules about character classes: composition
/// rules mostly make passwords predictable (NIST SP 800-63B). Passwords are
/// never trimmed.
///
/// Only new passwords are checked. Signing in accepts whatever was set
/// before, so tightening the rules locks nobody out.
///
/// `Debug` never shows the password.
#[derive(Clone, PartialEq, Eq)]
pub struct NewPassword(String);

impl NewPassword {
    /// What NIST SP 800-63B-4 asks of a password that nothing else, such as
    /// a second factor, protects.
    pub const MIN_CHARS: usize = 15;
    pub const MAX_CHARS: usize = 128;

    pub fn parse(raw: &str) -> Result<Self, IdentityError> {
        if (Self::MIN_CHARS..=Self::MAX_CHARS).contains(&raw.chars().count()) {
            Ok(Self(raw.to_owned()))
        } else {
            Err(IdentityError::WeakPassword(Weakness::Length))
        }
    }

    /// Refuses the password if it is easy to guess for somebody who knows
    /// `known` (ADR 0229). It takes a processor up to a few milliseconds, so
    /// a flow that anyone can call counts the attempt first.
    pub fn judge(self, known: &KnownWords) -> Result<Password, IdentityError> {
        match weakness(&self.0, known) {
            None => Ok(Password(self.0)),
            Some(weakness) => Err(IdentityError::WeakPassword(weakness)),
        }
    }
}

impl fmt::Debug for NewPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewPassword(<redacted>)")
    }
}

/// A password that may be hashed: a new one that is hard to guess, or one
/// that already opens an account.
///
/// `Debug` never shows the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    /// A password that was set before, and has just opened its account, to
    /// hash again. No rule is asked: it is the user's, whatever the rules
    /// have become since.
    pub fn already_set(typed: &str) -> Self {
        Self(typed.to_owned())
    }

    /// The password itself, for the hasher.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// A password hash in PHC string format (`$argon2id$v=19$m=...`). A
/// [`PasswordHasher`](crate::PasswordHasher) makes and reads it; the domain
/// never looks inside. `Debug` does not show it.
#[derive(Clone, PartialEq, Eq)]
pub struct PasswordHash(String);

impl PasswordHash {
    pub fn from_phc(phc: impl Into<String>) -> Self {
        Self(phc.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for PasswordHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PasswordHash(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_password_has_15_to_128_characters() {
        let shortest = "é".repeat(15);
        assert!(
            NewPassword::parse(&shortest).is_ok(),
            "characters, not bytes"
        );
        assert!(NewPassword::parse(&"x".repeat(128)).is_ok());

        for refused in ["", "short", &"x".repeat(14), &"x".repeat(129)] {
            assert_eq!(
                NewPassword::parse(refused),
                Err(IdentityError::WeakPassword(Weakness::Length))
            );
        }
    }

    #[test]
    fn only_a_password_that_is_hard_to_guess_may_be_hashed() {
        let known = KnownWords::default().with(["bento"]);
        let judge = |typed| NewPassword::parse(typed).unwrap().judge(&known);

        let kept = judge("correct horse battery staple").unwrap();
        assert_eq!(kept.expose(), "correct horse battery staple");
        assert_eq!(
            judge("bento-bento-bento-bento"),
            Err(IdentityError::WeakPassword(Weakness::Known))
        );
    }

    /// It opened its account just now, so it must go on doing so.
    #[test]
    fn a_password_set_before_is_kept_whatever_the_rules_are() {
        assert_eq!(Password::already_set("short").expose(), "short");
    }

    #[test]
    fn debug_never_shows_secrets() {
        let new = NewPassword::parse("correct horse battery staple").unwrap();
        let password = Password::already_set("correct horse battery staple");
        let hash = PasswordHash::from_phc("$argon2id$secret");

        assert_eq!(format!("{new:?}"), "NewPassword(<redacted>)");
        assert_eq!(format!("{password:?}"), "Password(<redacted>)");
        assert!(!format!("{hash:?}").contains("secret"));
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            #[test]
            fn a_new_password_is_any_15_to_128_characters_kept_as_typed(
                raw in prop::collection::vec(prop_oneof![any::<char>(), Just(' ')], 0..=140)
                    .prop_map(String::from_iter),
            ) {
                let allowed = (NewPassword::MIN_CHARS..=NewPassword::MAX_CHARS)
                    .contains(&raw.chars().count());

                match NewPassword::parse(&raw) {
                    Ok(new) => {
                        prop_assert!(allowed);
                        // Nothing that anyone types makes the judge fail.
                        if let Ok(password) = new.judge(&KnownWords::default()) {
                            prop_assert_eq!(password.expose(), raw.as_str());
                        }
                    }
                    Err(err) => {
                        prop_assert!(!allowed);
                        prop_assert_eq!(err, IdentityError::WeakPassword(Weakness::Length));
                    }
                }
            }
        }
    }
}

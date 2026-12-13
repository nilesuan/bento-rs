use std::fmt;

use crate::IdentityError;

/// A new password that meets the policy: 12 to 128 characters, counted as
/// Unicode code points. There are no rules about character classes: length
/// makes a password strong, and composition rules mostly make passwords
/// predictable (NIST SP 800-63B). Passwords are never trimmed.
///
/// Only new passwords are checked against the policy. Signing in accepts
/// whatever was set before, so tightening the policy locks nobody out.
///
/// `Debug` never shows the password.
#[derive(Clone, PartialEq, Eq)]
pub struct Password(String);

impl Password {
    pub const MIN_CHARS: usize = 12;
    pub const MAX_CHARS: usize = 128;

    pub fn parse(raw: &str) -> Result<Self, IdentityError> {
        if (Self::MIN_CHARS..=Self::MAX_CHARS).contains(&raw.chars().count()) {
            Ok(Self(raw.to_owned()))
        } else {
            Err(IdentityError::WeakPassword)
        }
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
    fn passwords_need_12_to_128_characters() {
        assert!(Password::parse("correct horse").is_ok());
        assert!(
            Password::parse(&"é".repeat(12)).is_ok(),
            "characters, not bytes"
        );
        assert!(Password::parse(&"x".repeat(128)).is_ok());

        for weak in ["", "short", "elevenchars", &"x".repeat(129)] {
            assert_eq!(Password::parse(weak), Err(IdentityError::WeakPassword));
        }
    }

    #[test]
    fn debug_never_shows_secrets() {
        let password = Password::parse("correct horse battery").unwrap();
        let hash = PasswordHash::from_phc("$argon2id$secret");

        assert!(!format!("{password:?}{hash:?}").contains("horse"));
        assert!(!format!("{hash:?}").contains("secret"));
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;

        proptest! {
            #[test]
            fn a_password_is_any_12_to_128_characters_kept_as_typed(
                raw in prop::collection::vec(prop_oneof![any::<char>(), Just(' ')], 0..=140)
                    .prop_map(String::from_iter),
            ) {
                let long_enough = (Password::MIN_CHARS..=Password::MAX_CHARS)
                    .contains(&raw.chars().count());

                match Password::parse(&raw) {
                    Ok(password) => {
                        prop_assert!(long_enough);
                        prop_assert_eq!(password.expose(), raw.as_str());
                        prop_assert_eq!(format!("{password:?}"), "Password(<redacted>)");
                    }
                    Err(err) => {
                        prop_assert!(!long_enough);
                        prop_assert_eq!(err, IdentityError::WeakPassword);
                    }
                }
            }
        }
    }
}

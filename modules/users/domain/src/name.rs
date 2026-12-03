use crate::UserError;

/// A display name: trimmed, 1 to [`UserName::MAX_CHARS`] characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserName(String);

impl UserName {
    pub const MAX_CHARS: usize = 100;

    pub fn parse(raw: &str) -> Result<Self, UserError> {
        let name = raw.trim();
        if (1..=Self::MAX_CHARS).contains(&name.chars().count()) {
            Ok(Self(name.to_owned()))
        } else {
            Err(UserError::InvalidName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_the_name() {
        assert_eq!(UserName::parse("  Ada  ").unwrap().as_str(), "Ada");
    }

    #[test]
    fn rejects_empty_and_overlong_names() {
        assert_eq!(UserName::parse("   "), Err(UserError::InvalidName));
        let long = "x".repeat(UserName::MAX_CHARS + 1);
        assert_eq!(UserName::parse(&long), Err(UserError::InvalidName));
    }
}

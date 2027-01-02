//! The settings that a project's own code reads, apart from those that
//! [`Config`](crate::config::Config) holds.

use std::{collections::BTreeMap, env, fmt, str::FromStr, sync::Arc};

use thiserror::Error;

/// What tells the value of a variable, if it is set.
type Lookup = dyn Fn(&str) -> Result<Option<String>, NotUtf8> + Send + Sync;

/// A variable holds bytes that are not UTF-8. It is set, so it never counts
/// as unset: a setting that somebody gave would do nothing, and nothing would
/// say so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("it is not UTF-8")]
pub(crate) struct NotUtf8;

/// The value of the variable `name` of the process's own environment, if it
/// is set.
pub(crate) fn of_process(name: &str) -> Result<Option<String>, NotUtf8> {
    match env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => Err(NotUtf8),
    }
}

/// Where a project's own code reads its settings: the process's environment,
/// or the variables that a test gives.
#[derive(Clone)]
pub struct Environment(Arc<Lookup>);

impl Environment {
    /// The process's own, with what its `.env` file set.
    pub fn process() -> Self {
        Self(Arc::new(of_process))
    }

    /// One that holds `variables` and nothing else, for tests.
    pub fn of<Name: Into<String>, Value: Into<String>>(
        variables: impl IntoIterator<Item = (Name, Value)>,
    ) -> Self {
        let variables: BTreeMap<String, String> = variables
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
        Self(Arc::new(move |name| Ok(variables.get(name).cloned())))
    }

    /// The settings whose names start with `prefix` and an underscore: those
    /// of `ORDERS` are `ORDERS_PAGE_SIZE` and the like.
    pub fn settings(&self, prefix: &str) -> ProjectSettings {
        ProjectSettings {
            environment: self.clone(),
            prefix: prefix.to_owned(),
        }
    }
}

/// One where nothing is set.
impl Default for Environment {
    fn default() -> Self {
        Self::of([] as [(String, String); 0])
    }
}

/// The settings of a project's own that share a prefix, each read by the
/// rest of its name ([`Environment::settings`]):
///
/// ```
/// # use platform::environment::Environment;
/// # let environment = Environment::of([("ORDERS_API_KEY", "a key")]);
/// let settings = environment.settings("ORDERS");
/// let api_key: String = settings.required("API_KEY")?; // ORDERS_API_KEY
/// let page_size = settings.or("PAGE_SIZE", 20)?; // ORDERS_PAGE_SIZE, or 20
/// # assert_eq!((api_key.as_str(), page_size), ("a key", 20));
/// # Ok::<(), platform::environment::SettingError>(())
/// ```
///
/// A variable that is blank counts as unset, as with most of the server's
/// own: a line without a value in an `.env` file sets one. A value that
/// does not parse, or is not UTF-8, is an error, never the default.
#[derive(Clone)]
pub struct ProjectSettings {
    environment: Environment,
    prefix: String,
}

impl ProjectSettings {
    /// The setting `name`, which has to be set.
    pub fn required<T>(&self, name: &str) -> Result<T, SettingError>
    where
        T: FromStr<Err: fmt::Display>,
    {
        self.optional(name)?
            .ok_or_else(|| SettingError::Missing(self.variable(name)))
    }

    /// The setting `name`, if it is set.
    pub fn optional<T>(&self, name: &str) -> Result<Option<T>, SettingError>
    where
        T: FromStr<Err: fmt::Display>,
    {
        let variable = self.variable(name);
        let invalid = |reason| SettingError::Invalid {
            name: variable.clone(),
            reason,
        };
        let value = (self.environment.0)(&variable).map_err(|err| invalid(err.to_string()))?;
        let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
            return Ok(None);
        };
        match value.parse() {
            Ok(parsed) => Ok(Some(parsed)),
            Err(err) => Err(invalid(T::Err::to_string(&err))),
        }
    }

    /// The setting `name`, or `default` where it is not set.
    pub fn or<T>(&self, name: &str, default: T) -> Result<T, SettingError>
    where
        T: FromStr<Err: fmt::Display>,
    {
        Ok(self.optional(name)?.unwrap_or(default))
    }

    fn variable(&self, name: &str) -> String {
        format!("{}_{name}", self.prefix)
    }
}

/// A setting of the project's that is missing or wrong. It names the
/// variable, and leaves out its value, which may be a secret. The reason is
/// the error of the type that the value is read as, so where that type is
/// the project's own, its error must not repeat the value either.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SettingError {
    #[error("missing required environment variable {0}")]
    Missing(String),
    #[error("invalid value for {name} (not shown, as it may hold a secret): {reason}")]
    Invalid { name: String, reason: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orders(variables: &[(&str, &str)]) -> ProjectSettings {
        Environment::of(variables.iter().copied()).settings("ORDERS")
    }

    #[test]
    fn a_setting_is_read_by_its_whole_name_and_as_the_type_asked_for() {
        let settings = orders(&[
            ("ORDERS_PAGE_SIZE", "50"),
            ("ORDERS_API_KEY", "hunter2"),
            ("PAGE_SIZE", "7"),
            ("RETURNS_PAGE_SIZE", "8"),
        ]);

        assert_eq!(settings.or("PAGE_SIZE", 20), Ok(50));
        assert_eq!(settings.required("API_KEY"), Ok("hunter2".to_owned()));
        assert_eq!(settings.optional("PAGE_SIZE"), Ok(Some(50_u8)));
        assert_eq!(settings.optional::<u8>("RETRIES"), Ok(None));
        assert_eq!(settings.or("RETRIES", 3), Ok(3));
    }

    #[test]
    fn a_blank_setting_is_not_set() {
        let settings = orders(&[("ORDERS_API_KEY", ""), ("ORDERS_PAGE_SIZE", "  ")]);

        assert_eq!(settings.or("PAGE_SIZE", 20), Ok(20));
        assert_eq!(settings.optional::<String>("API_KEY"), Ok(None));
        assert_eq!(
            settings.required::<String>("API_KEY"),
            Err(SettingError::Missing("ORDERS_API_KEY".to_owned()))
        );
    }

    #[test]
    fn a_wrong_setting_is_an_error_that_names_it_without_its_value() {
        let settings = orders(&[("ORDERS_PAGE_SIZE", "hunter2")]);

        for wrong in [
            settings.or("PAGE_SIZE", 20).map(Some),
            settings.required("PAGE_SIZE").map(Some),
            settings.optional("PAGE_SIZE"),
        ] {
            let said = wrong.expect_err("not a number").to_string();
            assert_eq!(
                said,
                "invalid value for ORDERS_PAGE_SIZE (not shown, as it may hold a secret): \
                 invalid digit found in string"
            );
        }
    }

    /// Nor does it count as unset, which would be the default.
    #[test]
    fn a_setting_that_is_not_utf_8_is_an_error_that_names_it() {
        let environment = Environment(Arc::new(|_| Err(NotUtf8)));
        let settings = environment.settings("ORDERS");

        for unreadable in [
            settings.or("PAGE_SIZE", 20).map(Some),
            settings.required("PAGE_SIZE").map(Some),
            settings.optional("PAGE_SIZE"),
        ] {
            let said = unreadable.expect_err("no text").to_string();
            assert_eq!(
                said,
                "invalid value for ORDERS_PAGE_SIZE (not shown, as it may hold a secret): it is \
                 not UTF-8"
            );
        }
    }

    #[test]
    fn nothing_is_set_where_no_variable_is_given() {
        let settings = Environment::default().settings("PATH");

        assert_eq!(settings.optional::<String>("X"), Ok(None));
        assert_eq!((Environment::default().0)("PATH"), Ok(None));
        assert!(matches!((Environment::process().0)("PATH"), Ok(Some(_))));
    }
}

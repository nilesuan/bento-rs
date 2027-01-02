//! Where settings are read from, and how a project's own code reads those
//! that [`Config`](crate::config::Config) does not hold.

use std::{
    cell::OnceCell,
    collections::BTreeMap,
    env::{self, VarError},
    fmt,
    str::FromStr,
    sync::Arc,
};

use thiserror::Error;

/// What tells the value of a variable, if it is set. It fails where that
/// value is not text.
type Lookup = dyn Fn(&str) -> Result<Option<String>, SettingError> + Send + Sync;

/// Where settings are read from: the process's environment, or the variables
/// that a test gives.
#[derive(Clone)]
pub struct Environment(Arc<Lookup>);

impl Environment {
    /// The process's own, with what its `.env` file set.
    pub fn process() -> Self {
        Self(Arc::new(|name| match env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(VarError::NotPresent) => Ok(None),
            // Without the value, which the error holds.
            Err(VarError::NotUnicode(_)) => Err(SettingError::Invalid {
                name: name.to_owned(),
                reason: "it is not UTF-8".to_owned(),
            }),
        }))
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

    /// What `read` makes of the variables that it looks up here, as
    /// [`Config::from_lookup`](crate::config::Config::from_lookup) does.
    ///
    /// Its lookup cannot fail, so it says of one whose value is not UTF-8
    /// that it is not set. This then fails for it, whatever `read` made of
    /// that: nothing else would say that the value does not count.
    pub fn read<T, E: From<SettingError>>(
        &self,
        read: impl FnOnce(&dyn Fn(&str) -> Option<String>) -> Result<T, E>,
    ) -> Result<T, E> {
        let first_wrong = OnceCell::new();
        let result = read(&|name| {
            (self.0)(name).unwrap_or_else(|wrong| {
                let _ = first_wrong.set(wrong);
                None
            })
        });
        // Before an error of `read`, which may only be that it is not set.
        match first_wrong.into_inner() {
            Some(wrong) => Err(wrong.into()),
            None => result,
        }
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
        let value = (self.environment.0)(&variable)?;
        let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
            return Ok(None);
        };
        match value.parse() {
            Ok(parsed) => Ok(Some(parsed)),
            Err(err) => Err(SettingError::Invalid {
                name: variable,
                reason: T::Err::to_string(&err),
            }),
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

/// A setting that is missing or wrong: one of the project's, or any whose
/// value is not UTF-8. It names the variable, and leaves out its value, which
/// may be a secret. The reason is the error of the type that the value is
/// read as, so where that type is the project's own, its error must not
/// repeat the value either.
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

    #[test]
    fn nothing_is_set_where_no_variable_is_given() {
        let settings = Environment::default().settings("PATH");

        assert_eq!(settings.optional::<String>("X"), Ok(None));
        assert_eq!((Environment::default().0)("PATH"), Ok(None));
        assert!(matches!((Environment::process().0)("PATH"), Ok(Some(_))));
    }

    /// As [`Environment::process`] does for a value that is not UTF-8, which
    /// no test can give the process that it runs in.
    fn not_text(name: &str) -> SettingError {
        SettingError::Invalid {
            name: name.to_owned(),
            reason: "it is not UTF-8".to_owned(),
        }
    }

    /// One where the value of each variable whose name starts with `ORDERS`
    /// is not text, and no other is set.
    fn orders_not_text() -> Environment {
        Environment(Arc::new(|name| match name.starts_with("ORDERS") {
            true => Err(not_text(name)),
            false => Ok(None),
        }))
    }

    #[test]
    fn a_setting_that_is_not_text_is_an_error_and_never_the_default() {
        let settings = orders_not_text().settings("ORDERS");

        for wrong in [
            settings.or("PAGE_SIZE", 20).map(Some),
            settings.required("PAGE_SIZE").map(Some),
            settings.optional("PAGE_SIZE"),
        ] {
            assert_eq!(wrong, Err(not_text("ORDERS_PAGE_SIZE")));
        }
    }

    #[test]
    fn what_reads_through_a_lookup_fails_for_the_first_value_that_is_not_text() {
        let environment = orders_not_text();
        let missing = |name: &str| SettingError::Missing(name.to_owned());
        let required =
            |name: &str| environment.read(|lookup| lookup(name).ok_or_else(|| missing(name)));

        // In place of the error that there is no such setting.
        let wrong = required("ORDERS_API_KEY");
        assert_eq!(wrong, Err(not_text("ORDERS_API_KEY")));
        // And where the rest was read without it.
        let wrong: Result<_, SettingError> = environment
            .read(|lookup| Ok(["USERS_API_KEY", "ORDERS_API_KEY", "ORDERS_PAGE_SIZE"].map(lookup)));
        assert_eq!(wrong, Err(not_text("ORDERS_API_KEY")));

        // What it does not look up stops nothing.
        assert_eq!(required("USERS_API_KEY"), Err(missing("USERS_API_KEY")));
        let text = Environment::of([("USERS_API_KEY", "a key")]);
        let read: Result<_, SettingError> = text.read(|lookup| Ok(lookup("USERS_API_KEY")));
        assert_eq!(read, Ok(Some("a key".to_owned())));
    }
}

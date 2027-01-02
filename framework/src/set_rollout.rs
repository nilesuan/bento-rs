//! What the `set-rollout` command does: it sets who a feature is on for,
//! through the use case that the API gives admins, called as the system, so
//! that an operator or a script needs no token, and no instance that serves
//! (ADR 0128).

use std::time::Duration;

use anyhow::{Context, anyhow, bail};
use features_api::{FeatureDto, RolloutRequest};
use features_application::FeaturesUseCases;
use kernel::{Actor, AppError};

use crate::time_limit::within;

/// A feature, by name, and who it is to be on for.
#[derive(Debug, Clone)]
pub struct SetRollout {
    feature: String,
    rollout: RolloutRequest,
}

impl SetRollout {
    /// How to call it, where the program was started as `program`.
    pub fn usage(program: &str) -> String {
        format!(
            "usage: {program} set-rollout <feature> '<rollout>', where the rollout is the JSON \
             that PUT /api/v1/features/{{name}} takes, such as '{{\"percent\": 10}}', or \
             '{{}}' to turn the feature off"
        )
    }

    /// Reads what follows `set-rollout` on `program`'s command line. The
    /// rollout is the API's own body, so that both refuse the same mistakes:
    /// a misspelt field would otherwise turn the feature off. So would an
    /// empty argument, as an unset variable leaves in a script, but it is no
    /// JSON.
    pub fn from_args(
        program: &str,
        args: impl IntoIterator<Item = String>,
    ) -> anyhow::Result<Self> {
        let mut args = args.into_iter();
        let (Some(feature), Some(rollout), None) = (args.next(), args.next(), args.next()) else {
            bail!(Self::usage(program));
        };
        let rollout = web::from_json(&rollout)
            .map_err(|err| anyhow!(mistake(&err)))
            .with_context(|| Self::usage(program))?;
        Ok(Self { feature, rollout })
    }

    /// Sets it, as the system, and returns what to print: the feature as the
    /// API answers the same change, with the version that a next change may
    /// name. It takes no longer than `limit`, as a request takes no longer
    /// than `APP_REQUEST_TIMEOUT_SECS`, and fails with the same code: another
    /// session may keep the rollout's row locked.
    pub async fn run(
        &self,
        features: &FeaturesUseCases,
        limit: Duration,
    ) -> Result<String, AppError> {
        let rollout = self.rollout.clone().try_into()?;
        let system = Actor::system();
        let set = features
            .update_feature
            .execute(&system, &self.feature, rollout);
        let feature = FeatureDto::from(within(limit, set).await?);
        let feature = serde_json::to_string_pretty(&feature).map_err(AppError::internal)?;
        Ok(format!("{feature}\n"))
    }
}

/// What is wrong with a rollout, and where, but not the value that is wrong:
/// it may be someone's address, and a platform may keep what a command prints.
fn mistake(err: &serde_json::Error) -> String {
    let said = err.to_string();
    // As in `invalid type: string "ada@example.com", expected a sequence`.
    match said.rsplit_once(", expected ") {
        Some((_, expected)) => format!("expected {expected}"),
        None => said,
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Author, ChangeFilter, PageRequest};
    use serde_json::{Value, json};
    use uuid::Uuid;

    use super::*;
    use crate::{
        InMemory, Modules,
        testing::{Books, RESERVE, program},
    };

    async fn modules() -> Modules {
        let program = program().module(Books).build();
        let modules = program.in_memory(InMemory::default()).await;
        modules.expect("the modules start")
    }

    fn read(args: &[&str]) -> anyhow::Result<SetRollout> {
        SetRollout::from_args("my-api", args.iter().map(|arg| (*arg).to_owned()))
    }

    /// What `set-rollout <feature> <rollout>` prints on `modules`.
    async fn set(modules: &Modules, feature: &str, rollout: Value) -> Result<Value, AppError> {
        let printed = read(&[feature, &rollout.to_string()])
            .expect("a call that it knows")
            .run(&modules.features, Duration::from_secs(30))
            .await?;
        Ok(serde_json::from_str(&printed).expect("it prints JSON"))
    }

    /// Whether `books:Reserve` is on for a user, for someone who is not
    /// signed in, and for the system.
    async fn is_on(modules: &Modules) -> [bool; 3] {
        let mut answers = [false; 3];
        let callers = [
            Actor::user(Uuid::now_v7()),
            Actor::anonymous(),
            Actor::system(),
        ];
        for (answer, caller) in answers.iter_mut().zip(&callers) {
            *answer = modules.features.flags.is_on(caller, RESERVE).await;
        }
        answers
    }

    /// The records of the rollouts that were set: by whom, what and on what.
    async fn records(modules: &Modules) -> Vec<(Author, String, String)> {
        modules
            .features
            .change_records()
            .list_changes(
                &ChangeFilter::default(),
                &PageRequest::first(10).expect("a page"),
            )
            .await
            .expect("the records")
            .into_items()
            .into_iter()
            .map(|change| (change.by, change.action, change.resource))
            .collect()
    }

    #[tokio::test]
    async fn it_turns_a_feature_on_and_off_for_every_caller_as_the_system() {
        let modules = modules().await;
        assert_eq!(is_on(&modules).await, [false; 3], "off until it is set");

        let on = set(&modules, "books:Reserve", json!({ "everyone": true }))
            .await
            .expect("on");
        assert_eq!(is_on(&modules).await, [true; 3]);
        assert_eq!(on["name"], "books:Reserve");
        assert_eq!(
            on["rollout"],
            json!({ "everyone": true, "percent": 0, "users": [] })
        );
        assert_eq!(on["updatedBy"], Value::Null, "no user set it");
        assert!(on["version"].is_string(), "{on}");

        let off = set(&modules, "books:Reserve", json!({}))
            .await
            .expect("off");
        assert_eq!(is_on(&modules).await, [false; 3]);
        assert_eq!(
            off["rollout"],
            json!({ "everyone": false, "percent": 0, "users": [] })
        );
        let by_the_system = (
            Author::System,
            "features:UpdateFeature".to_owned(),
            "urn:bento::features:feature/books:Reserve".to_owned(),
        );
        assert_eq!(
            records(&modules).await,
            [by_the_system.clone(), by_the_system]
        );
    }

    #[tokio::test]
    async fn what_the_api_would_refuse_is_neither_saved_nor_recorded() {
        let modules = modules().await;
        let crowd: Vec<_> = (0..1_001).map(|_| Uuid::now_v7()).collect();

        for (feature, rollout, code) in [
            (
                "books:Refunds",
                json!({ "everyone": true }),
                "features.unknown_feature",
            ),
            (
                "books:Reserve",
                json!({ "percent": 101 }),
                "features.invalid_percent",
            ),
            (
                "books:Reserve",
                json!({ "users": crowd }),
                "features.too_many_users",
            ),
            (
                "books:Reserve",
                json!({ "everyone": true, "expectedVersion": "yesterday" }),
                "features.invalid_version",
            ),
        ] {
            let refused = set(&modules, feature, rollout).await.expect_err(code);
            assert_eq!(refused.code(), code);
        }

        let listed = modules
            .features
            .list_features
            .execute(&Actor::system())
            .await
            .expect("the features");
        assert!(listed.iter().all(|feature| feature.updated_at.is_none()));
        assert_eq!(records(&modules).await, []);
        assert_eq!(is_on(&modules).await, [false; 3]);
    }

    #[test]
    fn a_call_that_is_not_whole_or_says_more_is_refused_with_the_usage() {
        for args in [
            &[][..],
            &["books:Reserve"],
            &["books:Reserve", ""],
            &["books:Reserve", "10"],
            &["books:Reserve", "null"],
            // What serde would take for a struct with these four fields.
            &["books:Reserve", "[true, 0, [], null]"],
            &["books:Reserve", r#"{"everybody": true}"#],
            &["books:Reserve", r#"{"users": ["ada@example.com"]}"#],
            &["books:Reserve", "{}", "{}"],
            // As a shell splits a rollout that has no quotes around it.
            &["books:Reserve", "{percent:", "10}"],
        ] {
            let refused = read(args).expect_err("not a call");
            assert_eq!(refused.to_string(), SetRollout::usage("my-api"), "{args:?}");
        }
    }

    #[test]
    fn what_is_wrong_with_a_rollout_comes_below_the_usage_without_what_was_typed() {
        for (rollout, wrong) in [
            (
                r#"{"everybody": true}"#,
                "expected one of `everyone`, `percent`, `users`, `expectedVersion` at line 1",
            ),
            (
                r#"{"users": "ada@example.com"}"#,
                "expected a sequence at line 1",
            ),
            (r#"{"users": ["ada@example.com"]}"#, "UUID parsing failed"),
            (
                r#"{"percent": "ada@example.com, expected ten"}"#,
                "expected u8",
            ),
            (r#"{"ada@example.com": true}"#, "expected one of `everyone`"),
            (r#""ada@example.com""#, "expected struct RolloutRequest"),
            (r#"[["ada@example.com"]]"#, "expected struct RolloutRequest"),
            ("{", "EOF while parsing an object at line 1"),
        ] {
            let refused = read(&["books:Reserve", rollout]).expect_err(rollout);
            let printed = format!("{refused:?}");
            assert!(
                printed.starts_with(&SetRollout::usage("my-api")),
                "{printed}"
            );
            assert!(printed.contains(wrong), "{rollout}: {printed}");
            assert!(!printed.contains("example"), "{rollout}: {printed}");
        }
    }
}

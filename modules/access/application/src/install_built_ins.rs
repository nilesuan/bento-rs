use std::sync::Arc;

use access_domain::{
    Catalog, Policy, PolicyDocument, PolicyName, PolicyRepository, Role, RoleName, RoleRepository,
    authorization::{self, BUILT_IN_ROLES},
};
use kernel::{AppError, BuiltInPolicy, Clock};

/// Installs the roles and policies that ship with the code, and keeps the
/// stored ones in step with it. `server` runs it at startup, before it
/// serves anything; running it again changes nothing.
///
/// - Built-in roles are created when missing. A role that is no longer
///   built in is kept as an ordinary role, since users may hold it.
/// - Built-in policies are created when missing and attached to their
///   `attach_to` roles then. A policy that exists already is attached only
///   to those of its roles that this run created, such as a role new in this
///   release, so a policy an admin detached from an older role stays
///   detached. A policy whose description or document changed in the
///   code is updated. One that is no longer in the code is detached from
///   every role, group and principal, and deleted.
/// - A role or a policy that an admin made under a built-in name stops the
///   install: taking it over could silently widen what its holders may do.
#[derive(Clone)]
pub struct InstallBuiltIns {
    catalog: Arc<Catalog>,
    policies: Arc<dyn PolicyRepository>,
    roles: Arc<dyn RoleRepository>,
    clock: Arc<dyn Clock>,
}

/// What [`InstallBuiltIns`] changed, by resource name
/// (`urn:bento::access:role/support`, `urn:bento::access:policy/AdministratorAccess`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InstalledBuiltIns {
    pub created: Vec<String>,
    pub updated: Vec<String>,
    /// Policies that left the code, deleted, and roles that left it, kept
    /// as ordinary roles.
    pub removed: Vec<String>,
}

impl InstalledBuiltIns {
    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.created.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }
}

impl InstallBuiltIns {
    pub fn new(
        catalog: Arc<Catalog>,
        policies: Arc<dyn PolicyRepository>,
        roles: Arc<dyn RoleRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            catalog,
            policies,
            roles,
            clock,
        }
    }

    pub async fn execute(&self) -> Result<InstalledBuiltIns, AppError> {
        let mut report = InstalledBuiltIns::default();
        let new_roles = self.install_roles(&mut report).await?;
        self.install_policies(&mut report, &new_roles).await?;
        Ok(report)
    }

    /// Returns the roles it created.
    async fn install_roles(
        &self,
        report: &mut InstalledBuiltIns,
    ) -> Result<Vec<RoleName>, AppError> {
        let stored = self.roles.list().await?;
        let mut created = Vec::new();
        for built_in in BUILT_IN_ROLES {
            let name = RoleName::parse(built_in.name)
                .map_err(|err| broken(format!("the built-in role {:?}: {err}", built_in.name)))?;
            match stored.iter().find(|role| role.name() == &name) {
                None => {
                    self.roles
                        .save(&Role::built_in(name.clone(), built_in.description))
                        .await?;
                    report.created.push(authorization::role(name.as_str()));
                    created.push(name);
                }
                Some(role) if !role.is_built_in() => return Err(taken("role", name.as_str())),
                Some(role) => {
                    let mut role = role.clone();
                    if role.sync_built_in(Some(built_in.description)) {
                        self.roles.save(&role).await?;
                        report.updated.push(authorization::role(name.as_str()));
                    }
                }
            }
        }
        let retired = stored.into_iter().filter(|role| {
            role.is_built_in()
                && !BUILT_IN_ROLES
                    .iter()
                    .any(|built_in| built_in.name == role.name().as_str())
        });
        for mut role in retired {
            role.sync_built_in(None);
            self.roles.save(&role).await?;
            report
                .removed
                .push(authorization::role(role.name().as_str()));
        }
        Ok(created)
    }

    async fn install_policies(
        &self,
        report: &mut InstalledBuiltIns,
        new_roles: &[RoleName],
    ) -> Result<(), AppError> {
        let now = self.clock.now();
        let mut shipped = Vec::new();
        for built_in in self.catalog.built_in_policies() {
            let Parsed {
                name,
                document,
                attach_to,
            } = self.parse(built_in)?;
            shipped.push(name.clone());
            match self.policies.find(&name).await? {
                None => {
                    let policy =
                        Policy::built_in(name.clone(), built_in.description, document, now)
                            .map_err(|err| broken(format!("the built-in policy {name}: {err}")))?;
                    self.policies.install(&policy, &attach_to).await?;
                    report.created.push(authorization::policy(name.as_str()));
                }
                Some(policy) if !policy.is_built_in() => {
                    return Err(taken("policy", name.as_str()));
                }
                Some(mut policy) => {
                    if policy.sync_built_in(built_in.description, document, now) {
                        self.policies.save(&policy).await?;
                        report.updated.push(authorization::policy(name.as_str()));
                    }
                    // A role new in this release, such as `service`, gets
                    // the policies that existed before it.
                    for role in attach_to.iter().filter(|role| new_roles.contains(role)) {
                        self.roles.attach(role, &name, now).await?;
                    }
                }
            }
        }
        let retired: Vec<PolicyName> = self
            .policies
            .list()
            .await?
            .into_iter()
            .filter(|policy| policy.is_built_in() && !shipped.contains(policy.name()))
            .map(|policy| policy.name().clone())
            .collect();
        if retired.is_empty() {
            return Ok(());
        }
        for name in retired {
            self.policies.retire(&name).await?;
            report.removed.push(authorization::policy(name.as_str()));
        }
        Ok(())
    }

    /// A built-in policy that does not parse, names something that does not
    /// exist, or attaches to a role that is not built in is a bug in the
    /// code: the server refuses to start.
    fn parse(&self, built_in: &BuiltInPolicy) -> Result<Parsed, AppError> {
        let name = PolicyName::parse(built_in.name)
            .map_err(|err| broken(format!("the built-in policy {:?}: {err}", built_in.name)))?;
        let document = PolicyDocument::parse(built_in.document)
            .and_then(|document| self.catalog.validate(&document).map(|()| document))
            .map_err(|err| broken(format!("the built-in policy {name}: {err}")))?;
        let attach_to = built_in
            .attach_to
            .iter()
            .map(|role| built_in_role(&name, role))
            .collect::<Result<_, _>>()?;
        Ok(Parsed {
            name,
            document,
            attach_to,
        })
    }
}

struct Parsed {
    name: PolicyName,
    document: PolicyDocument,
    attach_to: Vec<RoleName>,
}

/// A role that a built-in policy attaches to. It must be built in too, so
/// that what the code grants does not depend on what admins created.
fn built_in_role(policy: &PolicyName, role: &str) -> Result<RoleName, AppError> {
    if !BUILT_IN_ROLES.iter().any(|built_in| built_in.name == role) {
        return Err(broken(format!(
            "the built-in policy {policy} attaches to {role:?}, which is not a built-in role"
        )));
    }
    RoleName::parse(role).map_err(|err| broken(format!("the built-in role {role:?}: {err}")))
}

fn broken(reason: String) -> AppError {
    AppError::internal(reason)
}

fn taken(kind: &str, name: &str) -> AppError {
    AppError::internal(format!(
        "a {kind} named {name} was made through the API, and the code now ships a built-in \
         {kind} with that name. Rename or delete the stored {kind}, then start the server again"
    ))
}

#[cfg(test)]
mod tests {
    use kernel::{Action, ModuleAccess, SystemClock};
    use serde_json::json;

    use super::*;
    use crate::testing::{Harness, catalog_with};

    #[tokio::test]
    async fn installs_once_and_attaches_only_when_it_creates() {
        let harness = Harness::new().await;
        assert_eq!(harness.policies_of("admin").await, ["AdministratorAccess"]);
        assert_eq!(
            harness.policies_of("authenticated").await,
            ["AccessSelfService"]
        );
        assert!(harness.policies_of("anonymous").await.is_empty());
        assert!(harness.roles().await.iter().all(Role::is_built_in));

        harness
            .use_cases
            .detach_role_policy
            .execute(&kernel::Actor::system(), "admin", "AdministratorAccess")
            .await
            .unwrap();
        let again = harness.use_cases.install_built_ins.execute().await.unwrap();

        assert!(again.is_empty(), "{again:?}");
        assert!(harness.policies_of("admin").await.is_empty());
    }

    #[tokio::test]
    async fn follows_the_code_as_it_changes() {
        const V1: ModuleAccess = ModuleAccess {
            module: "reports",
            actions: &[Action::new("reports:Read"), Action::new("reports:Write")],
            resource_types: &["report"],
            condition_keys: &[],
            policies: &[
                BuiltInPolicy {
                    name: "ReportsRead",
                    description: "v1",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
                    attach_to: &["support"],
                },
                BuiltInPolicy {
                    name: "ReportsWrite",
                    description: "v1",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Write", "Resource": "*" } }"#,
                    attach_to: &["admin"],
                },
            ],
        };
        const V2_POLICIES: &[BuiltInPolicy] = &[BuiltInPolicy {
            name: "ReportsRead",
            description: "v2",
            document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:*", "Resource": "*" } }"#,
            attach_to: &["support"],
        }];
        let harness = Harness::new().await;
        let install = |module: ModuleAccess| {
            InstallBuiltIns::new(
                Arc::new(catalog_with(module)),
                Arc::new(harness.store.clone()),
                Arc::new(harness.store.clone()),
                Arc::new(SystemClock),
            )
        };

        let first = install(V1).execute().await.unwrap();
        assert_eq!(
            first.created,
            [
                "urn:bento::access:policy/ReportsRead",
                "urn:bento::access:policy/ReportsWrite"
            ]
        );
        let second = install(ModuleAccess {
            policies: V2_POLICIES,
            ..V1
        })
        .execute()
        .await
        .unwrap();

        assert_eq!(second.updated, ["urn:bento::access:policy/ReportsRead"]);
        assert_eq!(second.removed, ["urn:bento::access:policy/ReportsWrite"]);
        assert_eq!(harness.policies_of("admin").await, ["AdministratorAccess"]);
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
        let read = harness.get_policy("ReportsRead").await;
        assert_eq!(read.description, "v2");
        assert_eq!(read.document["Statement"][0]["Action"], json!("reports:*"));
    }

    /// A database that held a built-in policy before the code added one of
    /// its roles: the new role gets the policy, as on a new database.
    #[tokio::test]
    async fn a_new_role_gets_the_policies_that_were_there_before_it() {
        const REPORTS: ModuleAccess = ModuleAccess {
            module: "reports",
            actions: &[Action::new("reports:Read")],
            resource_types: &["report"],
            condition_keys: &[],
            policies: &[BuiltInPolicy {
                name: "ReportsRead",
                description: "",
                document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
                attach_to: &["support", "admin"],
            }],
        };
        let harness = Harness::new().await;
        let install = InstallBuiltIns::new(
            Arc::new(catalog_with(REPORTS)),
            Arc::new(harness.store.clone()),
            Arc::new(harness.store.clone()),
            Arc::new(SystemClock),
        );
        install.execute().await.unwrap();
        let support = RoleName::parse("support").unwrap();
        // As if `support` were new in this release.
        RoleRepository::delete(&harness.store, &support)
            .await
            .unwrap();
        harness
            .use_cases
            .detach_role_policy
            .execute(&kernel::Actor::system(), "admin", "ReportsRead")
            .await
            .unwrap();

        let report = install.execute().await.unwrap();

        assert_eq!(report.created, ["urn:bento::access:role/support"]);
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
        assert_eq!(
            harness.policies_of("admin").await,
            ["AdministratorAccess"],
            "an older role keeps what an admin detached"
        );
    }

    #[tokio::test]
    async fn refuses_to_take_over_what_an_admin_made() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "ReportsRead",
                json!({ "Statement": { "Effect": "Allow", "Action": "access:ListRoles", "Resource": "*" } }),
            )
            .await;
        const REPORTS: ModuleAccess = ModuleAccess {
            module: "reports",
            actions: &[Action::new("reports:Read")],
            resource_types: &[],
            condition_keys: &[],
            policies: &[BuiltInPolicy {
                name: "ReportsRead",
                description: "",
                document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
                attach_to: &[],
            }],
        };

        let err = InstallBuiltIns::new(
            Arc::new(catalog_with(REPORTS)),
            Arc::new(harness.store.clone()),
            Arc::new(harness.store.clone()),
            Arc::new(SystemClock),
        )
        .execute()
        .await
        .unwrap_err();

        assert!(format!("{err:?}").contains("Rename or delete"), "{err:?}");
    }

    #[tokio::test]
    async fn refuses_built_in_policies_with_mistakes() {
        const fn broken_policy(
            document: &'static str,
            attach_to: &'static [&'static str],
        ) -> BuiltInPolicy {
            BuiltInPolicy {
                name: "Broken",
                description: "",
                document,
                attach_to,
            }
        }
        const TYPO: &[BuiltInPolicy] = &[broken_policy(
            r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Raed", "Resource": "*" } }"#,
            &[],
        )];
        const INCOMPLETE: &[BuiltInPolicy] = &[broken_policy(
            r#"{ "Statement": { "Effect": "Allow" } }"#,
            &[],
        )];
        const STRAY_ROLE: &[BuiltInPolicy] = &[broken_policy(
            r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
            &["auditor"],
        )];

        const READ: &[Action] = &[Action::new("reports:Read")];

        for (policies, mistake) in [
            (TYPO, "matches no action"),
            (INCOMPLETE, "needs Action"),
            (STRAY_ROLE, "not a built-in role"),
        ] {
            let harness = Harness::new().await;
            let module = ModuleAccess {
                module: "reports",
                actions: READ,
                resource_types: &[],
                condition_keys: &[],
                policies,
            };

            let err = InstallBuiltIns::new(
                Arc::new(catalog_with(module)),
                Arc::new(harness.store.clone()),
                Arc::new(harness.store.clone()),
                Arc::new(SystemClock),
            )
            .execute()
            .await
            .unwrap_err();

            assert!(format!("{err:?}").contains(mistake), "{mistake}: {err:?}");
        }
    }
}

use std::sync::Arc;

use access_domain::{
    Catalog, Policy, PolicyDocument, PolicyName, PolicyRepository, Role, RoleName, RoleRepository,
    authorization::{self, BUILT_IN_ROLES, DELETE_POLICY, PUT_POLICY, PUT_ROLE, RETIRED_ROLES},
};
use chrono::{DateTime, Utc};
use kernel::{Action, Actor, AppError, BuiltInPolicy, Change, Clock};

/// Installs the roles and policies that ship with the code, and keeps the
/// stored ones in step with it. `server` runs it at startup, before it
/// serves anything; running it again changes nothing.
///
/// - Built-in roles are created when missing, together with the built-in
///   policies that already exist and attach to them, such as for a role new
///   in this release. A role in [`RETIRED_ROLES`] is kept as an ordinary
///   role, since users may hold it.
/// - Built-in policies are created when missing and attached to their
///   `attach_to` roles then, so a policy an admin detached from a role stays
///   detached. A policy whose description or document changed in the code
///   is updated. One the catalog retires is detached from every role, group
///   and principal, and deleted.
/// - A built-in role or policy that this code neither ships nor retires is
///   left as it is, and reported: a newer release made it, and an older
///   build, during a rollout or after a rollback, must not undo it.
/// - A role or a policy that an admin made under a built-in name stops the
///   install: taking it over could silently widen what its holders may do.
///
/// Each change is recorded as the system's (ADR 0041): `access:PutRole` for
/// a role created or brought in step, `access:PutPolicy` for a policy, with
/// the attachments it ships with, and `access:DeletePolicy` for one retired.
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
    /// Policies that the code retires, deleted, and roles that it retires,
    /// kept as ordinary roles.
    pub removed: Vec<String>,
    /// Built-in roles and policies that this code neither ships nor retires,
    /// left as they are: a newer release made them.
    pub unknown: Vec<String>,
    /// Policies that admins wrote and that the catalog no longer accepts,
    /// such as one naming an action a release renamed: statements that may
    /// never apply. Left as they are, for an admin to fix.
    pub stale: Vec<String>,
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
        let shipped = self
            .catalog
            .built_in_policies()
            .map(|built_in| self.parse(built_in))
            .collect::<Result<Vec<_>, _>>()?;
        self.install_roles(&mut report, &shipped).await?;
        self.install_policies(&mut report, &shipped).await?;
        Ok(report)
    }

    async fn install_roles(
        &self,
        report: &mut InstalledBuiltIns,
        shipped: &[Parsed],
    ) -> Result<(), AppError> {
        let stored = self.roles.list().await?;
        let stored_policies = self.policies.list().await?;
        let now = self.clock.now();
        for built_in in BUILT_IN_ROLES {
            let name = RoleName::parse(built_in.name)
                .map_err(|err| broken(format!("the built-in role {:?}: {err}", built_in.name)))?;
            match stored.iter().find(|role| role.name() == &name) {
                None => {
                    // The built-in policies that exist already and attach
                    // to it, in the same transaction: a role new in this
                    // release is never left without them.
                    let attach: Vec<PolicyName> = shipped
                        .iter()
                        .filter(|policy| policy.attach_to.contains(&name))
                        .filter(|policy| {
                            stored_policies
                                .iter()
                                .any(|stored| stored.is_built_in() && stored.name() == &policy.name)
                        })
                        .map(|policy| policy.name.clone())
                        .collect();
                    let resource = authorization::role(name.as_str());
                    let change = recorded(PUT_ROLE, &resource, now);
                    self.roles
                        .install(
                            &Role::built_in(name.clone(), built_in.description),
                            &attach,
                            &change,
                        )
                        .await?;
                    change.trace();
                    report.created.push(resource);
                }
                Some(role) if !role.is_built_in() => return Err(taken("role", name.as_str())),
                Some(role) => {
                    let mut role = role.clone();
                    if role.sync_built_in(Some(built_in.description)) {
                        let resource = authorization::role(name.as_str());
                        let change = recorded(PUT_ROLE, &resource, now);
                        self.roles.save(&role, &change).await?;
                        change.trace();
                        report.updated.push(resource);
                    }
                }
            }
        }
        let others = stored.into_iter().filter(|role| {
            role.is_built_in()
                && !BUILT_IN_ROLES
                    .iter()
                    .any(|built_in| built_in.name == role.name().as_str())
        });
        for mut role in others {
            let name = authorization::role(role.name().as_str());
            if RETIRED_ROLES.contains(&role.name().as_str()) {
                role.sync_built_in(None);
                let change = recorded(PUT_ROLE, &name, now);
                self.roles.save(&role, &change).await?;
                change.trace();
                report.removed.push(name);
            } else {
                report.unknown.push(name);
            }
        }
        Ok(())
    }

    async fn install_policies(
        &self,
        report: &mut InstalledBuiltIns,
        shipped: &[Parsed],
    ) -> Result<(), AppError> {
        let now = self.clock.now();
        for Parsed {
            name,
            description,
            document,
            attach_to,
        } in shipped
        {
            match self.policies.find(name).await? {
                None => {
                    let policy = Policy::built_in(name.clone(), description, document.clone(), now)
                        .map_err(|err| broken(format!("the built-in policy {name}: {err}")))?;
                    let resource = authorization::policy(name.as_str());
                    let change = recorded(PUT_POLICY, &resource, now);
                    self.policies.install(&policy, attach_to, &change).await?;
                    change.trace();
                    report.created.push(resource);
                }
                Some(policy) if !policy.is_built_in() => {
                    return Err(taken("policy", name.as_str()));
                }
                Some(mut policy) => {
                    if policy.sync_built_in(description, document.clone(), now) {
                        let resource = authorization::policy(name.as_str());
                        let change = recorded(PUT_POLICY, &resource, now);
                        self.policies.save(&policy, &change).await?;
                        change.trace();
                        report.updated.push(resource);
                    }
                }
            }
        }
        for policy in self.policies.list().await? {
            let name = policy.name();
            if !policy.is_built_in() {
                // Written when the catalog accepted it: one that it no
                // longer accepts may hold a statement that never applies.
                if self.catalog.validate(policy.document()).is_err() {
                    report.stale.push(authorization::policy(name.as_str()));
                }
            } else if shipped.iter().any(|shipped| &shipped.name == name) {
                // Installed above.
            } else if self.catalog.retired_policies().contains(&name.as_str()) {
                let resource = authorization::policy(name.as_str());
                let change = recorded(DELETE_POLICY, &resource, now);
                if self.policies.retire(name, &change).await? {
                    change.trace();
                }
                report.removed.push(resource);
            } else {
                report.unknown.push(authorization::policy(name.as_str()));
            }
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
            description: built_in.description,
            document,
            attach_to,
        })
    }
}

struct Parsed {
    name: PolicyName,
    description: &'static str,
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

/// The record of a change that the install makes, as the system.
fn recorded(action: Action, resource: &str, at: DateTime<Utc>) -> Change {
    Change::new(&Actor::system(), action, resource, at)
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
    use crate::testing::{Harness, by_system, catalog_with};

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
        let install = |catalog: Catalog| {
            InstallBuiltIns::new(
                Arc::new(catalog),
                Arc::new(harness.store.clone()),
                Arc::new(harness.store.clone()),
                Arc::new(SystemClock),
            )
        };
        let v2 = ModuleAccess {
            policies: V2_POLICIES,
            ..V1
        };

        let first = install(catalog_with(V1)).execute().await.unwrap();
        assert_eq!(
            first.created,
            [
                "urn:bento::access:policy/ReportsRead",
                "urn:bento::access:policy/ReportsWrite"
            ]
        );
        // Dropped without being retired: left alone, as an older build
        // leaves what a newer one made.
        let unnamed = install(catalog_with(v2)).execute().await.unwrap();
        assert_eq!(unnamed.unknown, ["urn:bento::access:policy/ReportsWrite"]);
        assert!(unnamed.removed.is_empty());
        let second = install(catalog_with(v2).retiring(&["ReportsWrite"]).unwrap())
            .execute()
            .await
            .unwrap();

        assert_eq!(unnamed.updated, ["urn:bento::access:policy/ReportsRead"]);
        assert!(second.updated.is_empty());
        assert_eq!(second.removed, ["urn:bento::access:policy/ReportsWrite"]);
        assert!(second.unknown.is_empty());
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
        RoleRepository::delete(&harness.store, &support, &by_system())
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

    /// An older build that starts after a newer one, during a rollout or
    /// after a rollback, leaves the newer built-ins as they are.
    #[tokio::test]
    async fn an_older_build_leaves_what_a_newer_one_installed() {
        const NEWER: ModuleAccess = ModuleAccess {
            module: "reports",
            actions: &[Action::new("reports:Read")],
            resource_types: &["report"],
            condition_keys: &[],
            policies: &[BuiltInPolicy {
                name: "ReportsRead",
                description: "",
                document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
                attach_to: &["support"],
            }],
        };
        let harness = Harness::new().await;
        InstallBuiltIns::new(
            Arc::new(catalog_with(NEWER)),
            Arc::new(harness.store.clone()),
            Arc::new(harness.store.clone()),
            Arc::new(SystemClock),
        )
        .execute()
        .await
        .unwrap();
        let auditor = Role::built_in(RoleName::parse("auditor").unwrap(), "A newer role.");
        RoleRepository::save(&harness.store, &auditor, &by_system())
            .await
            .unwrap();

        let older = harness.use_cases.install_built_ins.execute().await.unwrap();

        assert!(older.removed.is_empty(), "{older:?}");
        assert_eq!(
            older.unknown,
            [
                "urn:bento::access:role/auditor",
                "urn:bento::access:policy/ReportsRead"
            ]
        );
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
        let roles = harness.roles().await;
        let stored = roles
            .iter()
            .find(|role| role.name() == auditor.name())
            .unwrap();
        assert!(stored.is_built_in(), "still built in, for the newer build");
    }

    /// A policy an admin wrote when the catalog accepted it, which a later
    /// release no longer does: reported, and left for an admin to fix.
    #[tokio::test]
    async fn reports_stored_policies_the_catalog_no_longer_accepts() {
        const V1: ModuleAccess = ModuleAccess {
            module: "reports",
            actions: &[Action::new("reports:Read")],
            resource_types: &["report"],
            condition_keys: &[],
            policies: &[],
        };
        let harness = Harness::new().await;
        let deny = Policy::create(
            PolicyName::parse("NoReports").unwrap(),
            "",
            PolicyDocument::from_value(&json!({
                "Statement": { "Effect": "Deny", "Action": "reports:Read", "Resource": "*" }
            }))
            .unwrap(),
            SystemClock.now(),
        )
        .unwrap();
        catalog_with(V1).validate(deny.document()).unwrap();
        PolicyRepository::save(&harness.store, &deny, &by_system())
            .await
            .unwrap();

        // A release without `reports:Read`, the catalog the harness uses.
        let report = harness.use_cases.install_built_ins.execute().await.unwrap();

        assert_eq!(report.stale, ["urn:bento::access:policy/NoReports"]);
        assert!(harness.get_policy("NoReports").await.document.is_object());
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

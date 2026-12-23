use std::sync::Arc;

use access_domain::{
    AccessError, Catalog, Policy, PolicyDocument, PolicyName, PolicyRepository, Role, RoleName,
    RoleRepository, Synced,
    authorization::{self, BUILT_IN_ROLES, DELETE_POLICY, PUT_POLICY, PUT_ROLE, RETIRED_ROLES},
};
use kernel::{Action, Actor, AppError, BuiltInPolicy, Change, Clock, Timestamp};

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
/// - Each records the revision of the built-ins that last wrote it
///   ([`Catalog::revision`]). One that a later revision wrote, or a role
///   that a later revision retired, is left as it is too, and reported: an
///   older build does not put its own version back. A policy that a later
///   revision retired is the exception: retiring deleted it, so it is
///   created again, as a missing one is, until that revision retires it
///   again at its next start. What this revision ships, an older one
///   wrote, is stamped with this revision.
/// - A role or a policy that an admin made under a built-in name stops the
///   install: taking it over could silently widen what its holders may do.
///
/// Servers that start at the same moment run it at once, and none stops
/// because another came first (ADR 0122). A write of what another server
/// wrote since this one read it is refused, and this one then reads that role
/// or policy again and decides again.
///
/// Each change is recorded as the system's (ADR 0041): `access:PutRole` for
/// a role created, brought in step, or stamped with this revision,
/// `access:PutPolicy` for a policy, with the attachments it ships with, and
/// `access:DeletePolicy` for one retired. It records nothing for what it
/// leaves as a later revision wrote it.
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
    /// Roles and policies that this code ships or retires, left as a later
    /// revision of the built-ins wrote them: a newer release runs, or ran.
    pub newer: Vec<String>,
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

    /// Reports what syncing `urn` did: what it says changed under
    /// `changes`, and what a later revision wrote under `newer`.
    fn record(&mut self, synced: Synced, urn: String, changes: Changes) {
        match synced {
            Synced::Changed => match changes {
                Changes::Updated => self.updated.push(urn),
                Changes::Removed => self.removed.push(urn),
            },
            Synced::Newer => self.newer.push(urn),
            Synced::Unchanged | Synced::Stamped => {}
        }
    }
}

/// Where [`InstalledBuiltIns::record`] reports a change.
#[derive(Debug, Clone, Copy)]
enum Changes {
    Updated,
    Removed,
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
        for built_in in BUILT_IN_ROLES {
            let name = RoleName::parse(built_in.name)
                .map_err(|err| broken(format!("the built-in role {:?}: {err}", built_in.name)))?;
            let urn = authorization::role(name.as_str());
            let install = || self.install_role(&name, built_in.description, shipped);
            match settle(&urn, install).await? {
                Installed::Created => report.created.push(urn),
                Installed::Synced(synced) => report.record(synced, urn, Changes::Updated),
            }
        }
        for role in self.roles.list().await? {
            let name = role.name();
            let shipped = BUILT_IN_ROLES
                .iter()
                .any(|built_in| built_in.name == name.as_str());
            if shipped || !role.is_built_in() {
                continue;
            }
            let urn = authorization::role(name.as_str());
            if RETIRED_ROLES.contains(&name.as_str()) {
                let synced = settle(&urn, || self.retire_role(name)).await?;
                report.record(synced, urn, Changes::Removed);
            } else {
                report.unknown.push(urn);
            }
        }
        Ok(())
    }

    /// Reads a role that ships, then creates it, brings it in step, or
    /// leaves it.
    async fn install_role(
        &self,
        name: &RoleName,
        description: &str,
        shipped: &[Parsed],
    ) -> Result<Installed, AppError> {
        let revision = self.catalog.revision();
        let change = recorded(
            PUT_ROLE,
            &authorization::role(name.as_str()),
            self.clock.now(),
        );
        match self.roles.find(name).await? {
            None => {
                // The built-in policies that exist already and attach to
                // it, in the same transaction: a role new in this release
                // is never left without them.
                let stored = self.policies.list().await?;
                let attach: Vec<PolicyName> = shipped
                    .iter()
                    .filter(|policy| policy.attach_to.contains(name))
                    .filter(|policy| {
                        stored
                            .iter()
                            .any(|stored| stored.is_built_in() && stored.name() == &policy.name)
                    })
                    .map(|policy| policy.name.clone())
                    .collect();
                let role = Role::built_in(name.clone(), description, revision);
                self.roles.install(&role, &attach, &change).await?;
                change.trace();
                Ok(Installed::Created)
            }
            // A later revision retired it, and kept it as an ordinary role,
            // which this older one leaves as it is.
            Some(role)
                if !role.is_built_in()
                    && role
                        .built_in_revision()
                        .is_some_and(|written| written > revision) =>
            {
                Ok(Installed::Synced(Synced::Newer))
            }
            Some(role) if !role.is_built_in() => Err(taken("role", name.as_str())),
            Some(mut role) => {
                let synced = role.sync_built_in(Some(description), revision);
                if synced.needs_saving() {
                    self.roles.save(&role, &change).await?;
                    change.trace();
                }
                Ok(Installed::Synced(synced))
            }
        }
    }

    /// Reads a role that the code retires, then makes it an ordinary role,
    /// unless another server already has.
    async fn retire_role(&self, name: &RoleName) -> Result<Synced, AppError> {
        let Some(mut role) = self.roles.find(name).await?.filter(Role::is_built_in) else {
            return Ok(Synced::Unchanged);
        };
        let synced = role.sync_built_in(None, self.catalog.revision());
        if synced.needs_saving() {
            let change = recorded(
                PUT_ROLE,
                &authorization::role(name.as_str()),
                self.clock.now(),
            );
            self.roles.save(&role, &change).await?;
            change.trace();
        }
        Ok(synced)
    }

    async fn install_policies(
        &self,
        report: &mut InstalledBuiltIns,
        shipped: &[Parsed],
    ) -> Result<(), AppError> {
        for policy in shipped {
            let urn = authorization::policy(policy.name.as_str());
            match settle(&urn, || self.install_policy(policy)).await? {
                Installed::Created => report.created.push(urn),
                Installed::Synced(synced) => report.record(synced, urn, Changes::Updated),
            }
        }
        for policy in self.policies.list().await? {
            let name = policy.name();
            let urn = authorization::policy(name.as_str());
            if !policy.is_built_in() {
                // Written when the catalog accepted it: one that it no
                // longer accepts may hold a statement that never applies.
                if self.catalog.validate(policy.document()).is_err() {
                    report.stale.push(urn);
                }
            } else if shipped.iter().any(|shipped| &shipped.name == name) {
                // Installed above.
            } else if policy
                .built_in_revision()
                .is_some_and(|written| written > self.catalog.revision())
            {
                // A later revision wrote it: never this one's to remove.
                if self.catalog.retired_policies().contains(&name.as_str()) {
                    report.newer.push(urn);
                } else {
                    report.unknown.push(urn);
                }
            } else if self.catalog.retired_policies().contains(&name.as_str()) {
                let change = recorded(DELETE_POLICY, &urn, self.clock.now());
                if self.policies.retire(name, &change).await? {
                    change.trace();
                }
                report.removed.push(urn);
            } else {
                report.unknown.push(urn);
            }
        }
        Ok(())
    }

    /// Reads a policy that ships, then creates it, brings it in step, or
    /// leaves it.
    async fn install_policy(&self, shipped: &Parsed) -> Result<Installed, AppError> {
        let name = &shipped.name;
        let now = self.clock.now();
        let revision = self.catalog.revision();
        let change = recorded(PUT_POLICY, &authorization::policy(name.as_str()), now);
        match self.policies.find(name).await? {
            None => {
                let policy = Policy::built_in(
                    name.clone(),
                    shipped.description,
                    shipped.document.clone(),
                    revision,
                    now,
                )
                .map_err(|err| broken(format!("the built-in policy {name}: {err}")))?;
                self.policies
                    .install(&policy, &shipped.attach_to, &change)
                    .await?;
                change.trace();
                Ok(Installed::Created)
            }
            Some(policy) if !policy.is_built_in() => Err(taken("policy", name.as_str())),
            Some(mut policy) => {
                let synced = policy.sync_built_in(
                    shipped.description,
                    shipped.document.clone(),
                    revision,
                    now,
                );
                if synced.needs_saving() {
                    self.policies.save(&policy, &change).await?;
                    change.trace();
                }
                Ok(Installed::Synced(synced))
            }
        }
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

/// What a start did with a role or a policy that ships.
enum Installed {
    Created,
    Synced(Synced),
}

/// How many times a start decides on one role or policy, each time from a
/// new read, before it gives up. Another server that writes it in between
/// takes one: servers of one release need two at most, and each more release
/// that starts at the same moment may take one more.
const TRIES: u32 = 5;

/// Runs `attempt`, which reads the role or policy `urn` and writes what it
/// decides, again for as long as another server writes it between the two.
async fn settle<T, F>(urn: &str, attempt: impl Fn() -> F) -> Result<T, AppError>
where
    F: Future<Output = Result<T, AppError>>,
{
    for _ in 0..TRIES {
        match attempt().await {
            Err(err) if AccessError::is_changed_concurrently(&err) => {}
            settled => return settled,
        }
    }
    Err(broken(format!(
        "{urn} was taken each of the {TRIES} times that the server tried to write it: other \
         servers write it, or a row with another name holds its id, which comes from its name. \
         Start the server again, and if it stops here again, give that row its name back"
    )))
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
fn recorded(action: Action, resource: &str, at: Timestamp) -> Change {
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
    use std::{
        pin::Pin,
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use access_domain::ChangeLog;
    use access_infrastructure::InMemoryAccessStore;
    use async_trait::async_trait;
    use kernel::{
        Action, Author, ChangeFilter, FixedClock, ModuleAccess, PageRequest, SystemClock,
    };
    use serde_json::json;
    use tokio::sync::oneshot;
    use uuid::Uuid;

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
        let auditor = Role::built_in(RoleName::parse("auditor").unwrap(), "A newer role.", 1);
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

    const REPORTS_V1: ModuleAccess = ModuleAccess {
        module: "reports",
        actions: &[Action::new("reports:Read"), Action::new("reports:Write")],
        resource_types: &["report"],
        condition_keys: &[],
        policies: &[BuiltInPolicy {
            name: "ReportsRead",
            description: "v1",
            document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
            attach_to: &["support"],
        }],
    };
    const REPORTS_V2: ModuleAccess = ModuleAccess {
        policies: &[BuiltInPolicy {
            name: "ReportsRead",
            description: "v2",
            document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:*", "Resource": "*" } }"#,
            attach_to: &["support"],
        }],
        ..REPORTS_V1
    };

    /// The install of a build whose built-ins are `catalog`.
    fn install(harness: &Harness, catalog: Catalog) -> InstallBuiltIns {
        InstallBuiltIns::new(
            Arc::new(catalog),
            Arc::new(harness.store.clone()),
            Arc::new(harness.store.clone()),
            Arc::new(SystemClock),
        )
    }

    /// Every change recorded, the newest first.
    async fn records(store: &InMemoryAccessStore) -> Vec<Change> {
        ChangeLog::list(
            store,
            &ChangeFilter::default(),
            PageRequest::first(100).unwrap(),
        )
        .await
        .unwrap()
        .into_items()
    }

    /// A rollback, or an older instance that starts during a rollout: the
    /// older build leaves the newer document as it is, and the newer one
    /// finds it as it left it.
    #[tokio::test]
    async fn an_older_catalog_leaves_a_built_in_that_a_newer_one_wrote() {
        let harness = Harness::new().await;
        let older = || install(&harness, catalog_with(REPORTS_V1).at_revision(1));
        let newer = || install(&harness, catalog_with(REPORTS_V2).at_revision(2));
        older().execute().await.unwrap();
        let upgrade = newer().execute().await.unwrap();
        assert_eq!(upgrade.updated, ["urn:bento::access:policy/ReportsRead"]);
        let recorded = records(&harness.store).await;

        let rollback = older().execute().await.unwrap();

        assert!(rollback.is_empty(), "{rollback:?}");
        assert_eq!(records(&harness.store).await, recorded, "it wrote nothing");
        assert!(
            rollback
                .newer
                .contains(&"urn:bento::access:policy/ReportsRead".to_owned()),
            "{rollback:?}"
        );
        let read = harness.get_policy("ReportsRead").await;
        assert_eq!(read.description, "v2");
        assert_eq!(read.document["Statement"][0]["Action"], json!("reports:*"));
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
        let again = newer().execute().await.unwrap();
        assert!(again.is_empty() && again.newer.is_empty(), "{again:?}");
    }

    /// A newer build retired a policy that the older one ships, and deleted
    /// it, with the attachment an admin made: nothing is left to record the
    /// later revision on. The older build creates it again on its own roles
    /// only, until the newer one starts again and retires it again.
    #[tokio::test]
    async fn a_rollback_recreates_a_deleted_policy_with_its_default_roles() {
        let harness = Harness::new().await;
        let older = || install(&harness, catalog_with(REPORTS_V1).at_revision(1));
        let newer = || {
            install(
                &harness,
                catalog_with(ModuleAccess {
                    policies: &[],
                    ..REPORTS_V1
                })
                .retiring(&["ReportsRead"])
                .unwrap()
                .at_revision(2),
            )
        };
        let policy = "urn:bento::access:policy/ReportsRead";
        older().execute().await.unwrap();
        harness
            .use_cases
            .attach_role_policy
            .execute(&kernel::Actor::system(), "admin", "ReportsRead")
            .await
            .unwrap();
        assert_eq!(newer().execute().await.unwrap().removed, [policy]);
        assert!(harness.policies_of("support").await.is_empty());

        assert_eq!(older().execute().await.unwrap().created, [policy]);
        let recreated = &records(&harness.store).await[0];
        assert_eq!(
            (
                recreated.by,
                recreated.action.as_str(),
                recreated.resource.as_str()
            ),
            (Author::System, "access:PutPolicy", policy),
            "the recreation is recorded"
        );
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
        assert_eq!(harness.policies_of("admin").await, ["AdministratorAccess"]);
        assert_eq!(newer().execute().await.unwrap().removed, [policy]);
        assert!(harness.policies_of("support").await.is_empty());
    }

    /// A newer build that ships a built-in as an older one did still records
    /// that it wrote it, so that the older one, started again, leaves it.
    #[tokio::test]
    async fn a_newer_catalog_records_its_revision_on_what_it_did_not_change() {
        let harness = Harness::new().await;
        install(&harness, catalog_with(REPORTS_V1).at_revision(1))
            .execute()
            .await
            .unwrap();
        let before = records(&harness.store).await.len();

        let unchanged = install(&harness, catalog_with(REPORTS_V1).at_revision(2))
            .execute()
            .await
            .unwrap();

        assert!(unchanged.is_empty(), "{unchanged:?}");
        // A stamp is a write, recorded as the install's others are.
        let recorded = records(&harness.store).await;
        let stamps = &recorded[..recorded.len() - before];
        assert!(
            stamps
                .iter()
                .any(|change| change.action == "access:PutPolicy"
                    && change.resource == "urn:bento::access:policy/ReportsRead"),
            "{stamps:?}"
        );
        assert!(
            stamps.iter().all(|change| change.by == Author::System
                && ["access:PutRole", "access:PutPolicy"].contains(&change.action.as_str())),
            "{stamps:?}"
        );
        let stored =
            PolicyRepository::find(&harness.store, &PolicyName::parse("ReportsRead").unwrap())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(stored.built_in_revision(), Some(2));
        let admin = RoleRepository::find(&harness.store, &RoleName::parse("admin").unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(admin.built_in_revision(), Some(2));
        let older = install(&harness, catalog_with(REPORTS_V1).at_revision(1))
            .execute()
            .await
            .unwrap();
        assert!(
            older
                .newer
                .contains(&"urn:bento::access:role/admin".to_owned()),
            "{older:?}"
        );
    }

    /// A newer build retired a role, and kept it as an ordinary role, under
    /// a name that the older build ships: the older one starts, and leaves
    /// it as it is, rather than refusing a role it takes for an admin's.
    #[tokio::test]
    async fn an_older_catalog_starts_after_a_newer_one_retired_a_role_it_ships() {
        let harness = Harness::new().await;
        let support = RoleName::parse("support").unwrap();
        let mut retired = RoleRepository::find(&harness.store, &support)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(retired.sync_built_in(None, 5), Synced::Changed);
        RoleRepository::save(&harness.store, &retired, &by_system())
            .await
            .unwrap();

        let older = harness.use_cases.install_built_ins.execute().await.unwrap();

        assert_eq!(older.newer, ["urn:bento::access:role/support"]);
        let roles = harness.roles().await;
        let stored = roles.iter().find(|role| role.name() == &support).unwrap();
        assert!(
            !stored.is_built_in(),
            "still the newer build's ordinary role"
        );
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

    /// The store of a server that starts, where something happens at one
    /// moment of the start: right after its read number `moment`, from 0, and
    /// so before it writes what it decides on that read.
    struct Interrupted {
        store: InMemoryAccessStore,
        moment: usize,
        reads: AtomicUsize,
        meanwhile: Mutex<Option<Meanwhile>>,
    }

    type Meanwhile = Pin<Box<dyn Future<Output = ()> + Send>>;

    impl Interrupted {
        async fn after<T>(&self, read: impl Future<Output = T>) -> T {
            let found = read.await;
            if self.reads.fetch_add(1, Ordering::SeqCst) == self.moment {
                let meanwhile = self
                    .meanwhile
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(meanwhile) = meanwhile {
                    meanwhile.await;
                }
            }
            found
        }
    }

    #[async_trait]
    impl PolicyRepository for Interrupted {
        async fn list(&self) -> Result<Vec<Policy>, AppError> {
            self.after(PolicyRepository::list(&self.store)).await
        }

        async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
            self.after(PolicyRepository::find(&self.store, name)).await
        }

        async fn save(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
            PolicyRepository::save(&self.store, policy, change).await
        }

        async fn install(
            &self,
            policy: &Policy,
            roles: &[RoleName],
            change: &Change,
        ) -> Result<(), AppError> {
            PolicyRepository::install(&self.store, policy, roles, change).await
        }

        async fn delete(&self, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start retires policies")
        }

        async fn retire(&self, name: &PolicyName, change: &Change) -> Result<bool, AppError> {
            self.store.retire(name, change).await
        }

        async fn policies_of(&self, _: Uuid) -> Result<Vec<Policy>, AppError> {
            unreachable!("a start knows no principal")
        }

        async fn attach_to(&self, _: Uuid, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start knows no principal")
        }

        async fn detach_from(&self, _: Uuid, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start knows no principal")
        }
    }

    #[async_trait]
    impl RoleRepository for Interrupted {
        async fn list(&self) -> Result<Vec<Role>, AppError> {
            self.after(RoleRepository::list(&self.store)).await
        }

        async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
            self.after(RoleRepository::find(&self.store, name)).await
        }

        async fn save(&self, role: &Role, change: &Change) -> Result<(), AppError> {
            RoleRepository::save(&self.store, role, change).await
        }

        async fn install(
            &self,
            role: &Role,
            policies: &[PolicyName],
            change: &Change,
        ) -> Result<(), AppError> {
            RoleRepository::install(&self.store, role, policies, change).await
        }

        async fn delete(&self, _: &RoleName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start deletes no role")
        }

        async fn attach(&self, _: &RoleName, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start attaches a policy only as it creates it or the role")
        }

        async fn detach(&self, _: &RoleName, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start detaches nothing")
        }

        async fn roles_of(&self, _: Uuid) -> Result<Vec<Role>, AppError> {
            unreachable!("a start knows no principal")
        }

        async fn assign(&self, _: Uuid, _: &RoleName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start knows no principal")
        }

        async fn revoke(&self, _: Uuid, _: &RoleName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start knows no principal")
        }
    }

    /// The start of a server whose built-ins are `catalog`, on `store`. Every
    /// start has the same time, so that what two of them store compares.
    fn start<S>(store: Arc<S>, catalog: Catalog) -> InstallBuiltIns
    where
        S: PolicyRepository + RoleRepository + 'static,
    {
        let now = Timestamp::parse_from_rfc3339("2026-12-23T07:00:00Z").unwrap();
        InstallBuiltIns::new(
            Arc::new(catalog),
            store.clone(),
            store,
            Arc::new(FixedClock(now)),
        )
    }

    /// A store that a server whose built-ins are `catalog` has served.
    async fn served_by(catalog: Catalog) -> InMemoryAccessStore {
        let store = InMemoryAccessStore::default();
        start(Arc::new(store.clone()), catalog)
            .execute()
            .await
            .unwrap();
        store
    }

    /// As [`start`], with `meanwhile` right after its read number `moment`.
    fn interrupted_start(
        store: &InMemoryAccessStore,
        catalog: Catalog,
        moment: usize,
        meanwhile: impl Future<Output = ()> + Send + 'static,
    ) -> InstallBuiltIns {
        let store = Interrupted {
            store: store.clone(),
            moment,
            reads: AtomicUsize::new(0),
            meanwhile: Mutex::new(Some(Box::pin(meanwhile))),
        };
        start(Arc::new(store), catalog)
    }

    /// Starts a server of each release on `store`: the second starts, and
    /// gets to its end, right after the first one's read number `moment`.
    /// What each did, or none when the first reads fewer times.
    async fn start_at_once(
        store: &InMemoryAccessStore,
        [first, second]: [Catalog; 2],
        moment: usize,
    ) -> Option<[InstalledBuiltIns; 2]> {
        let second = start(Arc::new(store.clone()), second);
        let (tell, told) = oneshot::channel();
        let first = interrupted_start(store, first, moment, async move {
            let did = second.execute().await.expect("the second server starts");
            tell.send(did).expect("the test listens");
        });
        let did = first.execute().await.expect("the first server starts");
        drop(first);
        Some([did, told.await.ok()?])
    }

    /// Every role, with its policies, and every policy.
    async fn stored(store: &InMemoryAccessStore) -> (Vec<Role>, Vec<Policy>) {
        (
            RoleRepository::list(store).await.unwrap(),
            PolicyRepository::list(store).await.unwrap(),
        )
    }

    /// The policies attached to a role, by name.
    async fn attached_to(store: &InMemoryAccessStore, role: &str) -> Vec<String> {
        let role = RoleRepository::find(store, &RoleName::parse(role).unwrap())
            .await
            .unwrap()
            .unwrap();
        role.policies().iter().map(ToString::to_string).collect()
    }

    /// Starts two servers of a release at once on what `prepared` makes, once
    /// for each moment of the first one's start: whichever writes a built-in
    /// first creates it, the other finds it and goes on, and what they leave
    /// is what one server alone does, each creation recorded once.
    async fn check_that_two_leave_what_one_does(
        prepared: impl AsyncFn() -> InMemoryAccessStore,
        release: fn() -> Catalog,
    ) {
        let before = records(&prepared().await).await.len();
        let recorded = async |store: &InMemoryAccessStore, of: &[String]| {
            let all = records(store).await;
            let since = all.len() - before;
            let mut recorded: Vec<_> = all
                .into_iter()
                .take(since)
                .filter(|change| of.contains(&change.resource))
                .map(|change| (change.action.to_string(), change.resource))
                .collect();
            recorded.sort();
            recorded
        };
        let alone = prepared().await;
        let created = start(Arc::new(alone.clone()), release())
            .execute()
            .await
            .unwrap()
            .created;
        assert_eq!(recorded(&alone, &created).await.len(), created.len());

        let mut moments = 0;
        loop {
            let store = prepared().await;
            let releases = [release(), release()];
            let Some([first, second]) = start_at_once(&store, releases, moments).await else {
                break;
            };
            assert_eq!(stored(&store).await, stored(&alone).await, "{moments}");
            assert_eq!(
                recorded(&store, &created).await,
                recorded(&alone, &created).await,
                "{moments}"
            );
            assert_eq!(
                first.created.len() + second.created.len(),
                created.len(),
                "{moments}: {first:?} {second:?}"
            );
            moments += 1;
        }
        assert!(
            moments > created.len(),
            "a read, at least, before each creation"
        );
    }

    /// The replicas of a first deployment.
    #[tokio::test]
    async fn servers_that_start_at_once_create_each_built_in_once() {
        check_that_two_leave_what_one_does(async || InMemoryAccessStore::default(), newer).await;
    }

    /// An upgrade to a release that adds a role and a policy, and changes
    /// another policy, which ships with that role too.
    #[tokio::test]
    async fn servers_that_upgrade_at_once_create_each_new_built_in_once() {
        let served_by_an_earlier_release = async || {
            let store = served_by(catalog_with(REPORTS_V1).at_revision(1)).await;
            // As if `support` were new in the later release.
            let support = RoleName::parse("support").unwrap();
            RoleRepository::delete(&store, &support, &by_system())
                .await
                .unwrap();
            store
        };

        check_that_two_leave_what_one_does(&served_by_an_earlier_release, newer).await;

        let upgraded = served_by_an_earlier_release().await;
        start_at_once(&upgraded, [newer(), newer()], 0)
            .await
            .expect("it reads a role");
        assert_eq!(
            attached_to(&upgraded, "support").await,
            ["ReportsRead", "ReportsWrite"]
        );
    }

    /// Two releases: the later one attaches `ReportsRead` to `admin` too, and
    /// `ReportsWrite` no longer.
    fn older() -> Catalog {
        const OLDER: ModuleAccess = ModuleAccess {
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
                    attach_to: &["support", "admin"],
                },
            ],
            ..REPORTS_V1
        };
        catalog_with(OLDER).at_revision(1)
    }

    fn newer() -> Catalog {
        const NEWER: ModuleAccess = ModuleAccess {
            policies: &[
                BuiltInPolicy {
                    name: "ReportsRead",
                    description: "v2",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:*", "Resource": "*" } }"#,
                    attach_to: &["support", "admin"],
                },
                BuiltInPolicy {
                    name: "ReportsWrite",
                    description: "v2",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Write", "Resource": "*" } }"#,
                    attach_to: &["support"],
                },
            ],
            ..REPORTS_V1
        };
        catalog_with(NEWER).at_revision(2)
    }

    /// A rollout that starts servers of two releases at once, on a new
    /// database and on one that a release before both has served: both start,
    /// and what the later one ships stays, wherever in its start either was.
    #[tokio::test]
    async fn servers_of_two_releases_that_start_at_once_end_with_what_the_later_one_ships() {
        // Not what is attached, which depends on which one created what.
        let unattached = |roles: Vec<Role>| -> Vec<Role> {
            roles
                .into_iter()
                .map(|role| {
                    Role::restore(
                        role.id(),
                        role.name().clone(),
                        role.description().to_owned(),
                        role.is_built_in(),
                        role.built_in_revision(),
                        Vec::new(),
                    )
                })
                .collect()
        };
        for served in [false, true] {
            let prepared = async || {
                if served {
                    served_by(catalog_with(REPORTS_V1).at_revision(0)).await
                } else {
                    InMemoryAccessStore::default()
                }
            };
            let in_turn = prepared().await;
            for release in [older(), newer()] {
                start(Arc::new(in_turn.clone()), release)
                    .execute()
                    .await
                    .unwrap();
            }
            let (roles, policies) = stored(&in_turn).await;
            let expected = (unattached(roles), policies);

            for releases in [|| [older(), newer()], || [newer(), older()]] {
                let mut moments = 0;
                loop {
                    let store = prepared().await;
                    let started = start_at_once(&store, releases(), moments).await;
                    let Some(reports) = started else {
                        break;
                    };
                    let (roles, policies) = stored(&store).await;
                    assert_eq!(
                        (unattached(roles), policies),
                        expected,
                        "{moments}: {reports:?}"
                    );
                    moments += 1;
                }
                assert!(moments > expected.0.len() + expected.1.len());
            }
        }
    }

    /// Another server creates a policy, and an admin takes it from a role
    /// before this one gets to it: this one gives it back to no role, not even
    /// to one that it created.
    #[tokio::test]
    async fn a_policy_that_an_admin_detaches_while_it_starts_stays_detached() {
        for releases in [|| [newer(), newer()], || [newer(), older()]] {
            let mut moments = 0;
            loop {
                let store = InMemoryAccessStore::default();
                let [release, others] = releases();
                let other = start(Arc::new(store.clone()), others);
                let theirs = store.clone();
                let (tell, told) = oneshot::channel();
                let server = interrupted_start(&store, release, moments, async move {
                    other.execute().await.expect("the other server starts");
                    let role = RoleName::parse("admin").unwrap();
                    let policy = PolicyName::parse("AdministratorAccess").unwrap();
                    let detached = theirs.detach(&role, &policy, &by_system()).await;
                    tell.send(detached.unwrap()).expect("the test listens");
                });

                server.execute().await.expect("this server starts");

                drop(server);
                let Ok(detached) = told.await else {
                    break;
                };
                assert!(detached, "{moments}: the other server had attached it");
                let left = attached_to(&store, "admin").await;
                assert!(
                    !left.contains(&"AdministratorAccess".to_owned()),
                    "{moments}: {left:?}"
                );
                moments += 1;
            }
            assert!(moments > BUILT_IN_ROLES.len());
        }
    }

    /// An admin's role or policy under a built-in name is refused, as when it
    /// was there before the start, and never overwritten.
    #[tokio::test]
    async fn refuses_to_take_over_what_an_admin_makes_while_it_starts() {
        let role = Role::create(RoleName::parse("support").unwrap(), "Ours.").unwrap();
        let policy = Policy::create(
            PolicyName::parse("ReportsRead").unwrap(),
            "Ours.",
            PolicyDocument::from_value(&json!({
                "Statement": { "Effect": "Allow", "Action": "access:ListRoles", "Resource": "*" }
            }))
            .unwrap(),
            SystemClock.now(),
        )
        .unwrap();
        for makes_role in [true, false] {
            let (mut moments, mut refused) = (0, 0);
            loop {
                let store = InMemoryAccessStore::default();
                let (role, policy, theirs) = (role.clone(), policy.clone(), store.clone());
                let (tell, told) = oneshot::channel();
                let server = interrupted_start(&store, older(), moments, async move {
                    let made = if makes_role {
                        RoleRepository::save(&theirs, &role, &by_system()).await
                    } else {
                        PolicyRepository::save(&theirs, &policy, &by_system()).await
                    };
                    tell.send(made.is_ok()).expect("the test listens");
                });

                let started = server.execute().await;

                drop(server);
                let Ok(made) = told.await else {
                    break;
                };
                match started {
                    Ok(_) => assert!(!made, "{moments}: it started over the admin's"),
                    Err(err) => {
                        assert!(made, "{moments}: {err:?}");
                        assert!(format!("{err:?}").contains("Rename or delete"), "{err:?}");
                        refused += 1;
                    }
                }
                let (roles, policies) = stored(&store).await;
                let ours = roles.iter().any(|role| role.description() == "Ours.")
                    || policies
                        .iter()
                        .any(|policy| policy.description() == "Ours.");
                assert_eq!(ours, made, "{moments}: the admin's stays as it was made");
                moments += 1;
            }
            assert!(
                (1..moments).contains(&refused),
                "some in time, and some too late: {refused} of {moments}"
            );
        }
    }

    /// Only SQL can bring this about, and no read would ever find it: the
    /// start ends, and says what holds it up.
    #[tokio::test]
    async fn gives_up_on_a_built_in_whose_id_another_name_holds() {
        let renamed_role = InMemoryAccessStore::default();
        let support = Role::built_in(RoleName::parse("support").unwrap(), "", 1);
        let helpdesk = Role::restore(
            support.id(),
            RoleName::parse("helpdesk").unwrap(),
            String::new(),
            true,
            Some(1),
            Vec::new(),
        );
        RoleRepository::save(&renamed_role, &helpdesk, &by_system())
            .await
            .unwrap();
        let renamed_policy = served_by(older()).await;
        let name = PolicyName::parse("ReportsRead").unwrap();
        let read = PolicyRepository::find(&renamed_policy, &name)
            .await
            .unwrap()
            .unwrap();
        renamed_policy.retire(&name, &by_system()).await.unwrap();
        let read = Policy::restore(
            read.id(),
            PolicyName::parse("ReadsReports").unwrap(),
            read.description().to_owned(),
            read.document().clone(),
            true,
            Some(1),
            read.created_at(),
            read.updated_at(),
        );
        PolicyRepository::save(&renamed_policy, &read, &by_system())
            .await
            .unwrap();

        for (store, urn) in [
            (renamed_role, "urn:bento::access:role/support"),
            (renamed_policy, "urn:bento::access:policy/ReportsRead"),
        ] {
            let err = start(Arc::new(store), older()).execute().await.unwrap_err();
            let said = format!("{err:?}");
            assert!(said.contains(urn), "{said}");
            assert!(
                said.contains("a row with another name holds its id"),
                "{said}"
            );
        }
    }

    /// Two later releases, of which the last ships the role again.
    #[tokio::test]
    async fn a_role_that_a_later_revision_writes_while_it_is_retired_stays_as_that_wrote_it() {
        let store = InMemoryAccessStore::default();
        let name = RoleName::parse("auditor").unwrap();
        let auditor = |revision| Role::built_in(name.clone(), "Reads everything.", revision);
        RoleRepository::save(&store, &auditor(1), &by_system())
            .await
            .unwrap();
        let (theirs, again) = (store.clone(), auditor(3));
        let retires = interrupted_start(&store, newer(), 0, async move {
            RoleRepository::save(&theirs, &again, &by_system())
                .await
                .unwrap();
        });

        let synced = settle("auditor", || retires.retire_role(&name)).await;

        assert_eq!(synced.unwrap(), Synced::Newer);
        let stored = RoleRepository::find(&store, &name).await.unwrap();
        assert_eq!(stored, Some(auditor(3)));
    }
}

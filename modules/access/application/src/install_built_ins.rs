use std::sync::Arc;

use access_domain::{
    AccessError, Catalog, Policy, PolicyDocument, PolicyName, PolicyRepository, Role, RoleName,
    RoleRepository, Synced,
    authorization::{
        self, BUILT_IN_ROLES, DELETE_POLICY, MODULE_ACCESS, PUT_POLICY, PUT_ROLE, RETIRED_ROLES,
    },
};
use kernel::{Action, Actor, AppError, BuiltInPolicy, Change, Clock, ModuleAccess, Timestamp};

/// Installs the roles and policies that ship with the code, and keeps the
/// stored ones in step with it. `framework` runs it at startup, before it
/// serves anything; running it again changes nothing.
///
/// - Built-in roles are created when missing, together with the built-in
///   policies that already exist and attach to them, such as for a role new
///   in this release. A role in [`RETIRED_ROLES`] is kept as an ordinary
///   role, since users may hold it.
/// - Built-in policies are created when missing and attached to their
///   `attach_to` roles then, so a policy an admin detached from a role stays
///   detached. A policy whose description or document changed in the code
///   is updated. One the catalog retires ([`Catalog::retires`]) is detached
///   from every role, group and principal, and deleted.
/// - Those of a module that this process runs without
///   ([`Catalog::installs`]) are neither created nor updated: a process that
///   runs it does that. They are checked all the same, and a role created
///   here gets those that are stored, since no start attaches a policy to a
///   role once both are there.
/// - A built-in role or policy that this code neither ships nor retires is
///   left as it is, and reported: a newer release made it, and an older
///   build, during a rollout or after a rollback, must not undo it.
/// - Each records the revision that last wrote it: a policy its module's
///   ([`ModuleAccess::revision`](kernel::ModuleAccess::revision)), a role
///   the access module's. One that a later revision wrote, or a role that a
///   later revision retired, is left as it is too, and reported: an older
///   build does not put its own version back. A policy that a later revision
///   retired is the exception: retiring deleted it, so it is created again,
///   as a missing one is, until that revision retires it again at its next
///   start. What this revision ships, an older one wrote, is stamped with
///   this revision.
/// - A role or a policy that an admin made under a built-in name stops the
///   install: taking it over could silently widen what its holders may do.
///
/// Servers that start at the same moment run it at once, and none stops
/// because another came first (ADR 0122). Each write holds only while what
/// was read does: one creates only what is missing, brings in step only what
/// is still built in, and deletes only that. When it is refused, the start
/// reads that role or policy again and decides again, so that it undoes
/// neither what another server did nor what an admin did since.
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
    /// [`RETIRED_ROLES`], but in a test.
    retired_roles: &'static [&'static str],
    /// The revision of [`BUILT_IN_ROLES`], [`MODULE_ACCESS`]'s, but in a
    /// test.
    roles_revision: u32,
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
    /// revision of their module's wrote them: a newer release runs, or ran.
    pub newer: Vec<String>,
    /// Policies that admins wrote and that the catalog no longer accepts,
    /// such as one naming an action a release renamed: statements that may
    /// never apply. Left as they are, for an admin to fix.
    pub stale: Vec<String>,
    /// Roles that this start created, each with a policy that ships with it
    /// and that it lacks: a server of an older release, which does not attach
    /// the policy to that role, started at the same moment and created it in
    /// between. Left as they are, for an admin to attach. A policy that a
    /// later release wrote or retired since is not among them: that one may
    /// have taken it from the role.
    pub unattached: Vec<(RoleName, PolicyName)>,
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
            retired_roles: RETIRED_ROLES,
            roles_revision: MODULE_ACCESS.revision,
        }
    }

    pub async fn execute(&self) -> Result<InstalledBuiltIns, AppError> {
        let mut report = InstalledBuiltIns::default();
        let shipped = self
            .catalog
            .modules()
            .iter()
            .flat_map(|module| {
                let parse = |built_in| self.parse(built_in, module);
                module.policies.iter().map(parse)
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.install_roles(&mut report, &shipped).await?;
        self.install_policies(&mut report, &shipped).await?;
        if !report.created.is_empty() {
            self.find_unattached(&mut report, &shipped).await?;
        }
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
            if self.retired_roles.contains(&name.as_str()) {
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
        let revision = self.roles_revision;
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
                    self.roles.sync(&role, &change).await?;
                    change.trace();
                }
                Ok(Installed::Synced(synced))
            }
        }
    }

    /// Reads a role that the code retires, then makes it an ordinary role,
    /// unless another server already has: it is an admin's to change then.
    async fn retire_role(&self, name: &RoleName) -> Result<Synced, AppError> {
        let Some(mut role) = self.roles.find(name).await?.filter(Role::is_built_in) else {
            return Ok(Synced::Unchanged);
        };
        let synced = role.sync_built_in(None, self.roles_revision);
        if synced.needs_saving() {
            let change = recorded(
                PUT_ROLE,
                &authorization::role(name.as_str()),
                self.clock.now(),
            );
            self.roles.sync(&role, &change).await?;
            change.trace();
        }
        Ok(synced)
    }

    async fn install_policies(
        &self,
        report: &mut InstalledBuiltIns,
        shipped: &[Parsed],
    ) -> Result<(), AppError> {
        for policy in shipped.iter().filter(|policy| policy.is_installed) {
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
                // Installed above, or by a process that runs its module.
            } else if let Some(revision) = self.catalog.retires(name.as_str()) {
                let written = policy.built_in_revision();
                if written.is_some_and(|written| written > revision) {
                    // A later revision ships it again: never this one's to
                    // remove.
                    report.newer.push(urn);
                } else {
                    let change = recorded(DELETE_POLICY, &urn, self.clock.now());
                    if self.policies.retire(name, revision, &change).await? {
                        change.trace();
                        report.removed.push(urn);
                    }
                }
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
        let revision = shipped.revision;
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
                    self.policies.sync(&policy, &change).await?;
                    change.trace();
                }
                Ok(Installed::Synced(synced))
            }
        }
    }

    /// Reports what the roles that this start created lack, of the policies
    /// that are stored as this build ships them: a later one that wrote or
    /// retired a policy may have taken it from the role. It attaches
    /// nothing: a policy that an admin has detached since looks the same as
    /// one that another server created without the role (ADR 0122).
    async fn find_unattached(
        &self,
        report: &mut InstalledBuiltIns,
        shipped: &[Parsed],
    ) -> Result<(), AppError> {
        let roles = self.roles.list().await?;
        let stored = self.policies.list().await?;
        let as_it_ships = |shipped: &Parsed| {
            stored.iter().any(|policy| {
                policy.name() == &shipped.name
                    && policy.built_in_revision() == Some(shipped.revision)
            })
        };
        for role in roles {
            let name = role.name();
            if !report.created.contains(&authorization::role(name.as_str())) {
                continue;
            }
            let lacks = shipped
                .iter()
                .filter(|policy| policy.attach_to.contains(name))
                .filter(|policy| !role.policies().contains(&policy.name))
                .filter(|policy| as_it_ships(policy))
                .map(|policy| (name.clone(), policy.name.clone()));
            report.unattached.extend(lacks);
        }
        Ok(())
    }

    /// A built-in policy that does not parse, names something that does not
    /// exist, or attaches to a role that is not built in is a bug in the
    /// code: the server refuses to start.
    fn parse(&self, built_in: &BuiltInPolicy, module: &ModuleAccess) -> Result<Parsed, AppError> {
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
            revision: module.revision,
            is_installed: self.catalog.installs(module.module),
        })
    }
}

/// A policy that ships.
struct Parsed {
    name: PolicyName,
    description: &'static str,
    document: PolicyDocument,
    attach_to: Vec<RoleName>,
    /// Of its module's that it belongs to.
    revision: u32,
    /// Whether this process installs it: whether it runs its module.
    is_installed: bool,
}

/// What a start did with a role or a policy that ships.
enum Installed {
    Created,
    Synced(Synced),
}

/// How many times a start decides on one role or policy, each time from a
/// new read, before it gives up. However many servers start, three do: one
/// creates it first, then one of a later release brings it in step, and what
/// that wrote is left. A later release that retires the policy in between
/// takes two more.
const TRIES: u32 = 5;

/// Runs `attempt`, which reads the role or policy `urn` and writes what it
/// decides, again for as long as another writer comes between the two.
async fn settle<T, F>(urn: &str, attempt: impl Fn() -> F) -> Result<T, AppError>
where
    F: Future<Output = Result<T, AppError>>,
{
    for _ in 0..TRIES {
        match attempt().await {
            Err(err) if AccessError::another_came_first(&err) => {}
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
        collections::BTreeMap,
        pin::Pin,
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use access_domain::ChangeLog;
    use access_infrastructure::InMemoryAccessStore;
    use async_trait::async_trait;
    use kernel::{Action, Author, ChangeFilter, FixedClock, PageRequest, SystemClock};
    use serde_json::json;
    use tokio::sync::oneshot;
    use uuid::Uuid;

    use super::*;
    use crate::testing::{Harness, by_system, catalog_with, modules_with};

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
            revision: 1,
            retired_policies: &[],
        };
        const V2: ModuleAccess = ModuleAccess {
            policies: &[BuiltInPolicy {
                name: "ReportsRead",
                description: "v2",
                document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:*", "Resource": "*" } }"#,
                attach_to: &["support"],
            }],
            revision: 2,
            ..V1
        };
        const V3: ModuleAccess = ModuleAccess {
            revision: 3,
            retired_policies: &["ReportsWrite"],
            ..V2
        };
        let harness = Harness::new().await;
        let install = |reports| {
            InstallBuiltIns::new(
                Arc::new(catalog_with(reports)),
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
        // Dropped without being retired: left alone, as an older build
        // leaves what a newer one made.
        let unnamed = install(V2).execute().await.unwrap();
        assert_eq!(unnamed.unknown, ["urn:bento::access:policy/ReportsWrite"]);
        assert!(unnamed.removed.is_empty());
        let second = install(V3).execute().await.unwrap();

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
            revision: 1,
            retired_policies: &[],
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
            revision: 1,
            retired_policies: &[],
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
        revision: 1,
        retired_policies: &[],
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

    /// What a release ships: its modules', and its roles, which are the
    /// access module's.
    struct Release {
        catalog: Catalog,
        roles_revision: u32,
    }

    /// A release with `reports` beside the other modules, each of which is
    /// at `revision` of its built-ins.
    fn release(revision: u32, reports: ModuleAccess) -> Release {
        let modules = modules_with(reports).map(|module| ModuleAccess { revision, ..module });
        Release {
            catalog: Catalog::new(modules).expect("a valid catalog"),
            roles_revision: revision,
        }
    }

    /// The install of a build that ships `release`.
    fn install(harness: &Harness, release: Release) -> InstallBuiltIns {
        InstallBuiltIns {
            roles_revision: release.roles_revision,
            ..InstallBuiltIns::new(
                Arc::new(release.catalog),
                Arc::new(harness.store.clone()),
                Arc::new(harness.store.clone()),
                Arc::new(SystemClock),
            )
        }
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
        let older = || install(&harness, release(1, REPORTS_V1));
        let newer = || install(&harness, release(2, REPORTS_V2));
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

    /// The install of a process that runs without the reports module.
    fn without_reports(harness: &Harness, reports: ModuleAccess) -> InstallBuiltIns {
        let release = release(1, reports);
        let catalog = release.catalog.without_installing(["reports"]);
        install(harness, Release { catalog, ..release })
    }

    /// One process may run a module that another, of the same deployment,
    /// does not.
    #[tokio::test]
    async fn a_process_without_a_module_leaves_its_policies_to_one_that_has_it() {
        let harness = Harness::new().await;
        let without = || without_reports(&harness, REPORTS_V2);
        let policy = "urn:bento::access:policy/ReportsRead";

        let nowhere = without().execute().await.unwrap();
        assert!(nowhere.is_empty(), "{nowhere:?}");
        let with = install(&harness, release(1, REPORTS_V1));
        assert_eq!(with.execute().await.unwrap().created, [policy]);
        let left = without().execute().await.unwrap();

        assert!(left.is_empty(), "{left:?}");
        assert!(left.unknown.is_empty(), "it is the module's: {left:?}");
        assert_eq!(harness.get_policy("ReportsRead").await.description, "v1");
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
    }

    /// No start attaches a policy to a role once both are there, so the one
    /// that creates the role has to.
    #[tokio::test]
    async fn a_role_that_a_process_without_a_module_creates_gets_the_modules_policies() {
        let harness = Harness::new().await;
        let with = || install(&harness, release(1, REPORTS_V1));
        with().execute().await.unwrap();
        let support = RoleName::parse("support").unwrap();
        // As if `support` were new in this release.
        RoleRepository::delete(&harness.store, &support, &by_system())
            .await
            .unwrap();

        let created = without_reports(&harness, REPORTS_V1).execute().await;

        let created = created.unwrap();
        assert_eq!(created.created, ["urn:bento::access:role/support"]);
        assert!(created.unattached.is_empty(), "{created:?}");
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
        assert!(with().execute().await.unwrap().is_empty());
    }

    /// Otherwise the server would not start until the other module is on.
    #[tokio::test]
    async fn a_policy_that_ships_may_name_what_is_of_a_module_that_runs_elsewhere() {
        const DESK: ModuleAccess = ModuleAccess {
            module: "desk",
            actions: &[],
            resource_types: &[],
            condition_keys: &[],
            policies: &[BuiltInPolicy {
                name: "DeskReadsOrders",
                description: "",
                document: r#"{ "Statement": {
                    "Effect": "Allow",
                    "Action": "orders:GetOrder",
                    "Resource": "urn:bento::orders:order/*"
                } }"#,
                attach_to: &["support"],
            }],
            revision: 1,
            retired_policies: &[],
        };
        let harness = Harness::new().await;
        let release = release(1, DESK);
        let catalog = release.catalog.without_installing(["orders"]);

        let start = install(&harness, Release { catalog, ..release });
        let report = start.execute().await.unwrap();

        assert_eq!(report.created, ["urn:bento::access:policy/DeskReadsOrders"]);
        assert!(report.stale.is_empty(), "{report:?}");
    }

    /// Admins say who has a default: an upgrade that changes the policy's
    /// document leaves it detached where an admin detached it, and attached
    /// where an admin attached it. One that is new in the release is
    /// attached as it ships.
    #[tokio::test]
    async fn an_upgrade_leaves_a_default_where_admins_put_it() {
        const V2: ModuleAccess = ModuleAccess {
            policies: &[
                BuiltInPolicy {
                    name: "ReportsRead",
                    description: "v2",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:*", "Resource": "*" } }"#,
                    attach_to: &["support"],
                },
                BuiltInPolicy {
                    name: "ReportsWrite",
                    description: "New in v2",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Write", "Resource": "*" } }"#,
                    attach_to: &["support"],
                },
            ],
            ..REPORTS_V1
        };
        let harness = Harness::new().await;
        let (admin, access) = (Actor::system(), &harness.use_cases);
        let first = install(&harness, release(1, REPORTS_V1));
        first.execute().await.unwrap();
        let detach = &access.detach_role_policy;
        detach
            .execute(&admin, "support", "ReportsRead")
            .await
            .unwrap();
        access.put_group.execute(&admin, "staff", "").await.unwrap();
        let attach = &access.attach_group_policy;
        attach
            .execute(&admin, "staff", "ReportsRead")
            .await
            .unwrap();

        let upgrade = install(&harness, release(2, V2)).execute().await.unwrap();

        assert_eq!(upgrade.updated, ["urn:bento::access:policy/ReportsRead"]);
        assert_eq!(upgrade.created, ["urn:bento::access:policy/ReportsWrite"]);
        assert_eq!(harness.policies_of("support").await, ["ReportsWrite"]);
        let groups = access.list_groups.execute(&admin).await.unwrap();
        assert_eq!(groups[0].policies, ["ReportsRead"]);
        assert_eq!(harness.get_policy("ReportsRead").await.description, "v2");
    }

    /// A newer build retired a policy that the older one ships, and deleted
    /// it, with the attachment an admin made: nothing is left to record the
    /// later revision on. The older build creates it again on its own roles
    /// only, until the newer one starts again and retires it again.
    #[tokio::test]
    async fn a_rollback_recreates_a_deleted_policy_with_its_default_roles() {
        let harness = Harness::new().await;
        let older = || install(&harness, release(1, REPORTS_V1));
        let newer = || install(&harness, retiring());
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

    /// A build removes a policy that it retires when its own revision wrote
    /// it or an earlier one did. One that a later revision ships again stays,
    /// and the build says so.
    #[tokio::test]
    async fn a_policy_that_is_shipped_again_outlives_the_build_that_retired_it() {
        let policy = "urn:bento::access:policy/ReportsRead";
        for (written_at, removed) in [(1, true), (2, true), (3, false)] {
            let harness = Harness::new().await;
            install(&harness, release(written_at, REPORTS_V1))
                .execute()
                .await
                .unwrap();

            let did = install(&harness, retiring()).execute().await.unwrap();

            let left = harness.policies_of("support").await;
            assert_eq!(did.removed.contains(&policy.to_owned()), removed, "{did:?}");
            assert_eq!(did.newer.contains(&policy.to_owned()), !removed, "{did:?}");
            assert_eq!(left.is_empty(), removed, "at {written_at}: {left:?}");
        }
    }

    /// A newer build that ships a built-in as an older one did still records
    /// that it wrote it, so that the older one, started again, leaves it.
    #[tokio::test]
    async fn a_newer_catalog_records_its_revision_on_what_it_did_not_change() {
        let harness = Harness::new().await;
        install(&harness, release(1, REPORTS_V1))
            .execute()
            .await
            .unwrap();
        let before = records(&harness.store).await.len();

        let unchanged = install(&harness, release(2, REPORTS_V1))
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
        let older = install(&harness, release(1, REPORTS_V1))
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

    /// Each module's built-ins change with its own number: a build that has a
    /// newer `reports` and an older access module than another updates the one
    /// module's policy, and leaves the other's policies, and the roles.
    #[tokio::test]
    async fn each_module_is_as_new_as_its_own_revision() {
        let harness = Harness::new().await;
        install(&harness, release(2, REPORTS_V1))
            .execute()
            .await
            .unwrap();
        let mixed = Release {
            catalog: catalog_with(ModuleAccess {
                revision: 3,
                ..REPORTS_V2
            }),
            roles_revision: MODULE_ACCESS.revision,
        };

        let did = install(&harness, mixed).execute().await.unwrap();

        assert_eq!(did.updated, ["urn:bento::access:policy/ReportsRead"]);
        assert_eq!(harness.get_policy("ReportsRead").await.description, "v2");
        let mut newer = did.newer;
        newer.sort();
        let mut shipped: Vec<String> = BUILT_IN_ROLES
            .iter()
            .map(|role| authorization::role(role.name))
            .chain(
                MODULE_ACCESS
                    .policies
                    .iter()
                    .map(|policy| authorization::policy(policy.name)),
            )
            .collect();
        shipped.sort();
        assert_eq!(newer, shipped);
    }

    /// A project takes a module out, and lists its policies for the program:
    /// no code knows that module's revisions any more, so they go whichever
    /// it had come to.
    #[tokio::test]
    async fn the_policies_of_a_module_that_is_gone_go_at_any_revision() {
        let harness = Harness::new().await;
        install(&harness, release(7, REPORTS_V1))
            .execute()
            .await
            .unwrap();
        let without = Catalog::new(modules_with(REPORTS_V1).into_iter().take(3))
            .and_then(|catalog| catalog.retiring(&["ReportsRead"]))
            .unwrap();
        let gone = Release {
            catalog: without,
            roles_revision: 7,
        };

        let did = install(&harness, gone).execute().await.unwrap();

        assert_eq!(did.removed, ["urn:bento::access:policy/ReportsRead"]);
        assert!(harness.policies_of("support").await.is_empty());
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
            revision: 1,
            retired_policies: &[],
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
            revision: 1,
            retired_policies: &[],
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
                revision: 1,
                retired_policies: &[],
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

    /// The store of a server that starts, where something happens at some
    /// moments of the start: right after its read of that number, from 0, and
    /// so before it writes what it decides on that read.
    struct Interrupted {
        store: InMemoryAccessStore,
        reads: AtomicUsize,
        meanwhile: Mutex<BTreeMap<usize, Meanwhile>>,
    }

    type Meanwhile = Pin<Box<dyn Future<Output = ()> + Send>>;

    impl Interrupted {
        async fn after<T>(&self, read: impl Future<Output = T>) -> T {
            let found = read.await;
            let moment = self.reads.fetch_add(1, Ordering::SeqCst);
            let meanwhile = self
                .meanwhile
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&moment);
            if let Some(meanwhile) = meanwhile {
                meanwhile.await;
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

        async fn save(&self, _: &Policy, _: &Change) -> Result<(), AppError> {
            unreachable!("a start creates a policy or brings it in step, and knows which")
        }

        async fn install(
            &self,
            policy: &Policy,
            roles: &[RoleName],
            change: &Change,
        ) -> Result<(), AppError> {
            PolicyRepository::install(&self.store, policy, roles, change).await
        }

        async fn sync(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
            PolicyRepository::sync(&self.store, policy, change).await
        }

        async fn delete(&self, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a start retires policies")
        }

        async fn retire(
            &self,
            name: &PolicyName,
            revision: u32,
            change: &Change,
        ) -> Result<bool, AppError> {
            self.store.retire(name, revision, change).await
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

        async fn save(&self, _: &Role, _: &Change) -> Result<(), AppError> {
            unreachable!("a start creates a role or brings it in step, and knows which")
        }

        async fn install(
            &self,
            role: &Role,
            policies: &[PolicyName],
            change: &Change,
        ) -> Result<(), AppError> {
            RoleRepository::install(&self.store, role, policies, change).await
        }

        async fn sync(&self, role: &Role, change: &Change) -> Result<(), AppError> {
            RoleRepository::sync(&self.store, role, change).await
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

    /// The start of a server of `release`, on `store`. Every start has the
    /// same time, so that what two of them store compares.
    fn start<S>(store: Arc<S>, release: Release) -> InstallBuiltIns
    where
        S: PolicyRepository + RoleRepository + 'static,
    {
        let now = Timestamp::parse_from_rfc3339("2026-12-23T07:00:00Z").unwrap();
        InstallBuiltIns {
            roles_revision: release.roles_revision,
            ..InstallBuiltIns::new(
                Arc::new(release.catalog),
                store.clone(),
                store,
                Arc::new(FixedClock(now)),
            )
        }
    }

    /// As [`start`], with each of `meanwhile` right after the read of its
    /// number.
    fn interrupted_start<const N: usize>(
        store: &InMemoryAccessStore,
        release: Release,
        meanwhile: [(usize, Meanwhile); N],
    ) -> InstallBuiltIns {
        let store = Interrupted {
            store: store.clone(),
            reads: AtomicUsize::new(0),
            meanwhile: Mutex::new(meanwhile.into()),
        };
        start(Arc::new(store), release)
    }

    /// Runs `round` once for each moment of a start, until it gives nothing,
    /// since the start reads fewer times. What the rounds gave.
    async fn at_each_moment<T>(round: impl AsyncFn(usize) -> Option<T>) -> Vec<T> {
        let mut given = Vec::new();
        while let Some(gives) = round(given.len()).await {
            given.push(gives);
        }
        given
    }

    /// Starts `server`, which calls `meanwhile` at one of its moments. What
    /// the start did, and what `meanwhile` gave: none when the start reads
    /// fewer times.
    async fn run<T: Send + 'static>(
        server: impl FnOnce(Meanwhile) -> InstallBuiltIns,
        meanwhile: impl Future<Output = T> + Send + 'static,
    ) -> Option<(Result<InstalledBuiltIns, AppError>, T)> {
        let (tell, told) = oneshot::channel();
        let server = server(Box::pin(async move {
            let gives = meanwhile.await;
            assert!(tell.send(gives).is_ok(), "the test listens");
        }));
        let did = server.execute().await;
        drop(server);
        Some((did, told.await.ok()?))
    }

    /// A store that a server of `release` has served.
    async fn served_by(release: Release) -> InMemoryAccessStore {
        let store = InMemoryAccessStore::default();
        start(Arc::new(store.clone()), release)
            .execute()
            .await
            .unwrap();
        store
    }

    /// Starts a server of each release on `store`: the second starts, and
    /// gets to its end, right after the first one's read number `moment`.
    /// What each did, or none when the first reads fewer times.
    async fn start_at_once(
        store: &InMemoryAccessStore,
        [first, second]: [Release; 2],
        moment: usize,
    ) -> Option<[InstalledBuiltIns; 2]> {
        let second = start(Arc::new(store.clone()), second);
        let (first, second) = run(
            |meanwhile| interrupted_start(store, first, [(moment, meanwhile)]),
            async move { second.execute().await.expect("the second server starts") },
        )
        .await?;
        Some([first.expect("the first server starts"), second])
    }

    /// Every role, with its policies, and every policy.
    async fn stored(store: &InMemoryAccessStore) -> (Vec<Role>, Vec<Policy>) {
        (
            RoleRepository::list(store).await.unwrap(),
            PolicyRepository::list(store).await.unwrap(),
        )
    }

    /// Every role, without its policies, and every policy: for what is
    /// attached depends on which server created what.
    async fn stored_unattached(store: &InMemoryAccessStore) -> (Vec<Role>, Vec<Policy>) {
        let (roles, policies) = stored(store).await;
        let unattached = |role: Role| {
            Role::restore(
                role.id(),
                role.name().clone(),
                role.description().to_owned(),
                role.is_built_in(),
                role.built_in_revision(),
                Vec::new(),
            )
        };
        (roles.into_iter().map(unattached).collect(), policies)
    }

    async fn role(store: &InMemoryAccessStore, name: &str) -> Option<Role> {
        RoleRepository::find(store, &RoleName::parse(name).unwrap())
            .await
            .unwrap()
    }

    async fn policy(store: &InMemoryAccessStore, name: &str) -> Option<Policy> {
        PolicyRepository::find(store, &PolicyName::parse(name).unwrap())
            .await
            .unwrap()
    }

    /// The policies attached to a role, by name.
    async fn attached_to(store: &InMemoryAccessStore, name: &str) -> Vec<String> {
        let role = role(store, name).await.expect("the role");
        role.policies().iter().map(ToString::to_string).collect()
    }

    /// A policy that an admin makes under a name that ships, or that shipped.
    fn an_admins_policy(name: &str) -> Policy {
        Policy::create(
            PolicyName::parse(name).unwrap(),
            "Ours.",
            PolicyDocument::from_value(&json!({
                "Statement": { "Effect": "Allow", "Action": "access:ListRoles", "Resource": "*" }
            }))
            .unwrap(),
            SystemClock.now(),
        )
        .unwrap()
    }

    fn an_admins_role(name: &str) -> Role {
        Role::create(RoleName::parse(name).unwrap(), "Ours.").unwrap()
    }

    /// Starts two servers of a release at once on what `prepared` makes, once
    /// for each moment of the first one's start: whichever writes a built-in
    /// first creates it, the other finds it and goes on, and what they leave
    /// is what one server alone does, each creation recorded once.
    async fn check_that_two_leave_what_one_does(
        prepared: impl AsyncFn() -> InMemoryAccessStore,
        release: fn() -> Release,
    ) {
        // What was recorded on the resources `of` since `before`.
        let recorded = async |store: &InMemoryAccessStore, before: &[Change], of: &[String]| {
            let mut recorded: Vec<_> = records(store)
                .await
                .into_iter()
                .filter(|change| !before.contains(change) && of.contains(&change.resource))
                .map(|change| (change.action.to_string(), change.resource))
                .collect();
            recorded.sort();
            recorded
        };
        let alone = prepared().await;
        let before = records(&alone).await;
        let created = start(Arc::new(alone.clone()), release())
            .execute()
            .await
            .unwrap()
            .created;
        let expected = recorded(&alone, &before, &created).await;
        assert_eq!(expected.len(), created.len());

        let rounds = at_each_moment(async |moment| {
            let store = prepared().await;
            let before = records(&store).await;
            let [first, second] = start_at_once(&store, [release(), release()], moment).await?;
            assert_eq!(stored(&store).await, stored(&alone).await, "{moment}");
            assert_eq!(
                recorded(&store, &before, &created).await,
                expected,
                "{moment}"
            );
            assert_eq!(
                first.created.len() + second.created.len(),
                created.len(),
                "{moment}: {first:?} {second:?}"
            );
            assert_eq!([first.unattached, second.unattached], [[], []], "{moment}");
            Some(())
        })
        .await;
        assert!(
            rounds.len() > created.len(),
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
            let store = served_by(release(1, REPORTS_V1)).await;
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
    fn older() -> Release {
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
        release(1, OLDER)
    }

    fn newer() -> Release {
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
        release(2, NEWER)
    }

    /// A release before both.
    fn oldest() -> Release {
        release(0, REPORTS_V1)
    }

    /// What is stored once a server of each release has started in turn.
    async fn stored_in_turn(
        store: InMemoryAccessStore,
        releases: impl IntoIterator<Item = Release>,
    ) -> (Vec<Role>, Vec<Policy>) {
        for release in releases {
            start(Arc::new(store.clone()), release)
                .execute()
                .await
                .unwrap();
        }
        stored_unattached(&store).await
    }

    /// A rollout that starts servers of two releases at once, on a new
    /// database and on one that a release before both has served: both start,
    /// and what the later one ships stays, wherever in its start either was.
    #[tokio::test]
    async fn servers_of_two_releases_that_start_at_once_end_with_what_the_later_one_ships() {
        for served in [false, true] {
            let prepared = async || {
                if served {
                    served_by(oldest()).await
                } else {
                    InMemoryAccessStore::default()
                }
            };
            let expected = stored_in_turn(prepared().await, [older(), newer()]).await;
            for releases in [|| [older(), newer()], || [newer(), older()]] {
                let rounds = at_each_moment(async |moment| {
                    let store = prepared().await;
                    let reports = start_at_once(&store, releases(), moment).await?;
                    let left = stored_unattached(&store).await;
                    assert_eq!(left, expected, "{moment}: {reports:?}");
                    Some(())
                })
                .await;
                assert!(rounds.len() > expected.0.len() + expected.1.len());
            }
        }
    }

    /// The most that other servers can do to one that starts: a server of an
    /// earlier release creates what it is about to create, and then one of a
    /// later release brings that in step before it does.
    #[tokio::test]
    async fn a_server_that_two_other_releases_outrun_starts() {
        let releases = [oldest(), older(), newer()];
        let expected = stored_in_turn(InMemoryAccessStore::default(), releases).await;
        let rounds = at_each_moment(async |moment| {
            let store = InMemoryAccessStore::default();
            let [earlier, later] =
                [oldest(), newer()].map(|release| start(Arc::new(store.clone()), release));
            let earlier: Meanwhile = Box::pin(async move {
                earlier.execute().await.expect("the earlier release starts");
            });
            let (did, ()) = run(
                |later| {
                    interrupted_start(&store, older(), [(moment, earlier), (moment + 1, later)])
                },
                async move {
                    later.execute().await.expect("the later release starts");
                },
            )
            .await?;
            let did = did.expect("it starts");
            assert_eq!(
                stored_unattached(&store).await,
                expected,
                "{moment}: {did:?}"
            );
            Some(())
        })
        .await;
        assert!(rounds.len() > expected.0.len() + expected.1.len());
    }

    /// The later release ships `ReportsRead` with `admin`, and the older one
    /// does not. When the later one created the role, and the older one the
    /// policy, nothing attaches it, and the later one says so.
    #[tokio::test]
    async fn says_which_policy_a_role_that_it_created_lacks() {
        let lacks = at_each_moment(async |moment| {
            let store = InMemoryAccessStore::default();
            let [did, _] = start_at_once(&store, [newer(), older()], moment).await?;
            let created = did
                .created
                .contains(&"urn:bento::access:role/admin".to_owned());
            let attached = attached_to(&store, "admin").await;
            let lacks = created && !attached.contains(&"ReportsRead".to_owned());
            let said: Vec<_> = did
                .unattached
                .iter()
                .map(|(role, policy)| (role.as_str(), policy.as_str()))
                .collect();
            let expected: &[_] = if lacks {
                &[("admin", "ReportsRead")]
            } else {
                &[]
            };
            assert_eq!(said, expected, "{moment}: {did:?}");
            Some(lacks)
        })
        .await;
        assert!(lacks.contains(&true) && lacks.contains(&false), "{lacks:?}");
    }

    /// The older release ships `ReportsWrite` with `admin`, and the later one
    /// has taken it away. When the older one created the role, and the later
    /// one the policy, the role is as the later one has it, and the older one
    /// tells no one to attach it.
    #[tokio::test]
    async fn says_nothing_of_a_policy_that_a_later_release_took_from_a_role() {
        let lacks = at_each_moment(async |moment| {
            let store = InMemoryAccessStore::default();
            let [did, _] = start_at_once(&store, [older(), newer()], moment).await?;
            assert_eq!(did.unattached, [], "{moment}: {did:?}");
            let created = did
                .created
                .contains(&"urn:bento::access:role/admin".to_owned());
            let attached = attached_to(&store, "admin").await;
            Some(created && !attached.contains(&"ReportsWrite".to_owned()))
        })
        .await;
        assert!(lacks.contains(&true) && lacks.contains(&false), "{lacks:?}");
    }

    /// Another server creates a policy, and an admin takes it from a role
    /// before this one gets to it: this one gives it back to no role, not even
    /// to one that it created.
    #[tokio::test]
    async fn a_policy_that_an_admin_detaches_while_it_starts_stays_detached() {
        for releases in [|| [newer(), newer()], || [newer(), older()]] {
            let rounds = at_each_moment(async |moment| {
                let store = InMemoryAccessStore::default();
                let [release, others] = releases();
                let other = start(Arc::new(store.clone()), others);
                let theirs = store.clone();
                let (did, detached) = run(
                    |meanwhile| interrupted_start(&store, release, [(moment, meanwhile)]),
                    async move {
                        other.execute().await.expect("the other server starts");
                        let role = RoleName::parse("admin").unwrap();
                        let policy = PolicyName::parse("AdministratorAccess").unwrap();
                        theirs.detach(&role, &policy, &by_system()).await.unwrap()
                    },
                )
                .await?;
                did.expect("this server starts");
                assert!(detached, "{moment}: the other server had attached it");
                let left = attached_to(&store, "admin").await;
                assert!(
                    !left.contains(&"AdministratorAccess".to_owned()),
                    "{moment}: {left:?}"
                );
                Some(())
            })
            .await;
            assert!(rounds.len() > BUILT_IN_ROLES.len());
        }
    }

    /// An admin's role or policy under a built-in name is refused, as when it
    /// was there before the start, and never overwritten.
    #[tokio::test]
    async fn refuses_to_take_over_what_an_admin_makes_while_it_starts() {
        for makes_role in [true, false] {
            let refused = at_each_moment(async |moment| {
                let store = InMemoryAccessStore::default();
                let theirs = store.clone();
                let (started, made) = run(
                    |meanwhile| interrupted_start(&store, older(), [(moment, meanwhile)]),
                    async move {
                        let made = if makes_role {
                            let role = an_admins_role("support");
                            RoleRepository::save(&theirs, &role, &by_system()).await
                        } else {
                            let policy = an_admins_policy("ReportsRead");
                            PolicyRepository::save(&theirs, &policy, &by_system()).await
                        };
                        made.is_ok()
                    },
                )
                .await?;
                match started {
                    Ok(_) => assert!(!made, "{moment}: it started over the admin's"),
                    Err(err) => {
                        assert!(made, "{moment}: {err:?}");
                        assert!(format!("{err:?}").contains("Rename or delete"), "{err:?}");
                    }
                }
                let (roles, policies) = stored(&store).await;
                let ours = roles.iter().any(|role| role.description() == "Ours.")
                    || policies
                        .iter()
                        .any(|policy| policy.description() == "Ours.");
                assert_eq!(ours, made, "{moment}: the admin's stays as it was made");
                Some(made)
            })
            .await;
            assert!(
                refused.contains(&true) && refused.contains(&false),
                "some in time, and some too late: {refused:?}"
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
        let read = policy(&renamed_policy, "ReportsRead").await.unwrap();
        let retired = renamed_policy.retire(read.name(), 1, &by_system()).await;
        assert!(retired.unwrap());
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

    /// As [`interrupted_start`], of a server whose release retires the role
    /// `auditor` and the policy `ReportsRead`.
    fn retiring_start<const N: usize>(
        store: &InMemoryAccessStore,
        meanwhile: [(usize, Meanwhile); N],
    ) -> InstallBuiltIns {
        InstallBuiltIns {
            retired_roles: &["auditor"],
            ..interrupted_start(store, retiring(), meanwhile)
        }
    }

    fn retiring() -> Release {
        const WITHOUT: ModuleAccess = ModuleAccess {
            policies: &[],
            retired_policies: &["ReportsRead"],
            ..REPORTS_V1
        };
        release(2, WITHOUT)
    }

    /// A store that a release which ships both has served.
    async fn served_before_retiring() -> InMemoryAccessStore {
        let store = served_by(release(1, REPORTS_V1)).await;
        RoleRepository::install(&store, &auditor(1), &[], &by_system())
            .await
            .unwrap();
        store
    }

    fn auditor(revision: u32) -> Role {
        let name = RoleName::parse("auditor").unwrap();
        Role::built_in(name, "Reads everything.", revision)
    }

    /// What an admin does with a role that a release has retired.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Act {
        Describes,
        Deletes,
        Replaces,
    }

    /// An admin changes the role `auditor`, which is an ordinary one by now,
    /// and makes a policy named `ReportsRead`, which is gone by now.
    async fn an_admin_takes_over(store: &InMemoryAccessStore, act: Act) {
        let mut auditor = role(store, "auditor").await.expect("kept as retired");
        let saved = match act {
            Act::Describes => {
                auditor.describe("Ours.").expect("an ordinary role");
                RoleRepository::save(store, &auditor, &by_system()).await
            }
            Act::Deletes | Act::Replaces => {
                RoleRepository::delete(store, auditor.name(), &by_system())
                    .await
                    .unwrap();
                if act == Act::Replaces {
                    let ours = an_admins_role("auditor");
                    RoleRepository::save(store, &ours, &by_system()).await
                } else {
                    Ok(())
                }
            }
        };
        saved.unwrap();
        let ours = an_admins_policy("ReportsRead");
        PolicyRepository::save(store, &ours, &by_system())
            .await
            .unwrap();
        let support = RoleName::parse("support").unwrap();
        store
            .attach(&support, ours.name(), &by_system())
            .await
            .unwrap();
    }

    /// Another server retires a role and a policy first, and an admin then
    /// changes, deletes or replaces that role, and makes a policy of that
    /// name. A start that read them before undoes none of it, and does not
    /// stop.
    #[tokio::test]
    async fn what_an_admin_makes_of_a_retired_name_while_it_starts_stays() {
        for act in [Act::Describes, Act::Deletes, Act::Replaces] {
            let rounds = at_each_moment(async |moment| {
                let store = served_before_retiring().await;
                let other = retiring_start(&store, []);
                let theirs = store.clone();
                let (did, (others_did, made)) = run(
                    |meanwhile| retiring_start(&store, [(moment, meanwhile)]),
                    async move {
                        let did = other.execute().await.expect("the other server starts");
                        an_admin_takes_over(&theirs, act).await;
                        (did, stored(&theirs).await)
                    },
                )
                .await?;
                let did = did.expect("it starts");
                assert_eq!(stored(&store).await, made, "{act:?} {moment}: {did:?}");
                let mut removed = [did.removed, others_did.removed].concat();
                removed.sort();
                assert_eq!(
                    removed,
                    [
                        "urn:bento::access:policy/ReportsRead",
                        "urn:bento::access:role/auditor"
                    ],
                    "{act:?} {moment}: one of the two removed each"
                );
                Some(())
            })
            .await;
            assert!(rounds.len() > BUILT_IN_ROLES.len());
        }
    }

    /// Two releases after the one that shipped them, of which the last ships
    /// the policy and the role again: retiring them takes away neither.
    #[tokio::test]
    async fn what_a_later_release_ships_again_while_it_is_retired_stays() {
        let again = at_each_moment(async |moment| {
            let store = served_before_retiring().await;
            let theirs = store.clone();
            let last = start(Arc::new(store.clone()), release(3, REPORTS_V2));
            let (did, again) = run(
                |meanwhile| retiring_start(&store, [(moment, meanwhile)]),
                async move {
                    last.execute().await.expect("the last release starts");
                    RoleRepository::sync(&theirs, &auditor(3), &by_system())
                        .await
                        .is_ok()
                },
            )
            .await?;
            let did = did.expect("it starts");
            let read = policy(&store, "ReportsRead").await.expect("shipped again");
            assert_eq!(read.built_in_revision(), Some(3), "{moment}: {did:?}");
            assert_eq!(attached_to(&store, "support").await, ["ReportsRead"]);
            let role = role(&store, "auditor").await.expect("kept");
            // Too late, once this start had made it an ordinary role.
            assert_eq!(role.is_built_in(), again, "{moment}: {did:?}");
            assert_eq!(role == auditor(3), again, "{moment}: {did:?}");
            Some(again)
        })
        .await;
        assert!(again.contains(&true) && again.contains(&false), "{again:?}");
    }

    /// A later release retires a policy while an older one starts, on a
    /// database where it has to bring the policy in step, and on one where it
    /// has to create a role with it. The older one starts, and where it brings
    /// the policy back, as ADR 0040 has it, its role has it too.
    #[tokio::test]
    async fn an_older_release_starts_while_a_later_one_retires_its_policy() {
        for has_role in [true, false] {
            let back = at_each_moment(async |moment| {
                let store = served_by(oldest()).await;
                if !has_role {
                    let support = RoleName::parse("support").unwrap();
                    RoleRepository::delete(&store, &support, &by_system())
                        .await
                        .unwrap();
                }
                let theirs = store.clone();
                let (did, retired) = run(
                    |meanwhile| interrupted_start(&store, older(), [(moment, meanwhile)]),
                    async move {
                        let read = PolicyName::parse("ReportsRead").unwrap();
                        theirs.retire(&read, 2, &by_system()).await.unwrap()
                    },
                )
                .await?;
                let did = did.expect("it starts");
                assert!(retired, "{moment}: it was there");
                assert_eq!(did.unattached, [], "{moment}: nothing to attach");
                let back = policy(&store, "ReportsRead").await.is_some();
                let attached = attached_to(&store, "support").await;
                assert_eq!(
                    attached.contains(&"ReportsRead".to_owned()),
                    back,
                    "{moment}: {did:?}"
                );
                Some(back)
            })
            .await;
            assert!(back.contains(&true) && back.contains(&false), "{back:?}");
        }
    }

    /// The most tries that a policy takes when a later release retires it
    /// once: an earlier release creates it, the later one deletes it, the
    /// earlier one creates it again, and one that ships it again brings it in
    /// step, each right before this start writes what it has decided.
    #[tokio::test]
    async fn a_server_starts_though_its_policy_is_retired_and_made_again_meanwhile() {
        let rounds = at_each_moment(async |moment| {
            let store = InMemoryAccessStore::default();
            let theirs = Arc::new(store.clone());
            let [creates, retires, creates_again, ships_again] = [
                start(theirs.clone(), oldest()),
                retiring_start(&store, []),
                start(theirs.clone(), oldest()),
                start(theirs, release(3, REPORTS_V2)),
            ]
            .map(|other| async move {
                other.execute().await.expect("the other server starts");
            });
            let (did, ()) = run(
                |ships_again| {
                    let meanwhile: [(usize, Meanwhile); 4] = [
                        (moment, Box::pin(creates)),
                        (moment + 1, Box::pin(retires)),
                        (moment + 2, Box::pin(creates_again)),
                        (moment + 3, ships_again),
                    ];
                    interrupted_start(&store, older(), meanwhile)
                },
                ships_again,
            )
            .await?;
            did.expect("it starts");
            let read = policy(&store, "ReportsRead").await.expect("shipped again");
            assert_eq!(read.built_in_revision(), Some(3), "{moment}");
            Some(())
        })
        .await;
        assert!(rounds.len() > BUILT_IN_ROLES.len());
    }
}

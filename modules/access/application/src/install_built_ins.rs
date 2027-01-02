use std::{error::Error, sync::Arc};

use access_domain::{
    AccessError, Catalog, ChangeLog, DoesNotCount, Policy, PolicyDocument, PolicyName,
    PolicyRepository, Role, RoleName, RoleRepository, Synced,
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
///   retired is the exception: retiring deleted it, so it is written again, as
///   one that is gone is, until that revision retires it again at its next
///   start. What this revision ships, an older one wrote, is stamped with
///   this revision.
/// - A role or a policy that an admin made under a name that a later release
///   ships stops the install: taking it over could silently widen what its
///   holders may do.
/// - A role or a policy that does not count, since somebody changed it in the
///   database (ADR 0182), stops nothing. It gives its holders nothing, and
///   refuses their requests; a server that did not start would refuse
///   everyone's, and `bento`, which repairs it, starts as a server does. An
///   error in the log names the row. The code knows all that a built-in
///   policy says, so that one is written again. It does not know which
///   policies admins gave a role, so a role is left as it is.
/// - A built-in's id comes from its name. Another row that has the name, which
///   somebody gave it in the database, is left as it is, whether it counts or
///   not, and an error in the log says so: whoever has that one would get what
///   the built-in gives.
/// - One that is missing is new only if no start ever made it, as the records
///   say ([`ChangeLog::was_ever_installed`]). Else it is gone, and what admins
///   had made of it with it: a policy is written again and attached to nothing,
///   and a role is not made again. With what it ships with, it would give its
///   holders back what an admin took from it, and allow what one denied.
///   Whether a later release retired it, or somebody deleted it from the
///   database, makes no difference: only a record would tell, and whoever
///   writes to the database can add one. An error in the log names it. An
///   operator makes such a role again with [`put_back`](Self::put_back), and
///   attaches such a policy again, or puts back the rows that attached it.
/// - One that is there, and that no record says a start made, is written once
///   more, for the record: it is from before there were records (ADR 0041),
///   or those have it under another name, since the project has changed how
///   its resources' names begin. Without one it would be taken for new, once
///   somebody deleted it. It says what it did, and what admins attached and
///   detached stays.
/// - A policy that is made goes to those of its `attach_to` roles that are
///   there. An error in the log names the others.
///
/// Servers that start at the same moment run it at once, and none stops
/// because another came first (ADR 0122). Each write holds only while what
/// was read does: one creates only what is missing, brings in step only what
/// is still built in, and deletes only that. When it is refused, the start
/// reads that role or policy again and decides again, so that it undoes
/// neither what another server did nor what an admin did since.
///
/// Each change is recorded as the system's (ADR 0041): `access:PutRole` for
/// a role created, brought in step, stamped with this revision, or written
/// for the record, `access:PutPolicy` for a policy, with the attachments it
/// ships with, and `access:DeletePolicy` for one retired. It records nothing
/// for what it leaves as a later revision wrote it.
#[derive(Clone)]
pub struct InstallBuiltIns {
    catalog: Arc<Catalog>,
    policies: Arc<dyn PolicyRepository>,
    roles: Arc<dyn RoleRepository>,
    changes: Arc<dyn ChangeLog>,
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
    /// between, or the policy was gone, and this start wrote it again. Left as
    /// they are, for an admin to attach. A policy that a later release wrote or
    /// retired since is not among them: that one may have taken it from the
    /// role.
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
        changes: Arc<dyn ChangeLog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            catalog,
            policies,
            roles,
            changes,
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

    /// Makes the built-in role `role` again, which somebody deleted from the
    /// database, with `policy` and no other: what admins had made of it, no
    /// start can know. An operator decides on it, with the command
    /// `attach-policy`, and the record names the policy, as a start's does
    /// not. Whoever had the role is still refused, until their list is put
    /// right: what said so went with the role. Those who have it without
    /// being given it go on. Returns whether it did: not when the role is
    /// there, nor when the code ships none of that name.
    pub async fn put_back(&self, role: &str, policy: &str) -> Result<bool, AppError> {
        let role = RoleName::parse(role)?;
        let policy = PolicyName::parse(policy)?;
        let mut shipped = BUILT_IN_ROLES.iter();
        let Some(built_in) = shipped.find(|built_in| built_in.name == role.as_str()) else {
            return Ok(false);
        };
        if self.roles.find(&role).await?.is_some() {
            return Ok(false);
        }
        let urn = authorization::role(role.as_str());
        let change = recorded(PUT_ROLE, &urn, self.clock.now())
            .related(authorization::policy(policy.as_str()));
        let role = Role::built_in(role, built_in.description, self.roles_revision);
        self.roles.install(&role, &[policy], &change).await?;
        change.trace();
        Ok(true)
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
            match unless_it_does_not_count(&urn, settle(&urn, install).await)? {
                Some(Installed::Created) => report.created.push(urn),
                Some(Installed::Synced(synced)) => report.record(synced, urn, Changes::Updated),
                Some(Installed::Left) | None => {}
            }
        }
        for role in self.roles.list_what_counts().await? {
            let name = role.name();
            let shipped = BUILT_IN_ROLES
                .iter()
                .any(|built_in| built_in.name == name.as_str());
            if shipped || !role.is_built_in() {
                continue;
            }
            let urn = authorization::role(name.as_str());
            if self.retired_roles.contains(&name.as_str()) {
                let retired = settle(&urn, || self.retire_role(name)).await;
                if let Some(synced) = unless_it_does_not_count(&urn, retired)? {
                    report.record(synced, urn, Changes::Removed);
                }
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
        let urn = authorization::role(name.as_str());
        let change = recorded(PUT_ROLE, &urn, self.clock.now());
        match self.roles.find(name).await? {
            None if self.is_gone(&urn, self.roles.find(name)).await? => {
                tracing::error!(
                    role = %urn,
                    "a built-in role that Bento had made is gone: somebody deleted it from the \
                     database, unless a later release had retired it, and an admin then deleted \
                     it. It is not made again, since nobody can tell which policies admins had \
                     given it, and the requests of whoever has it are refused. Restore it with its \
                     rows from a backup, or make it again with the one policy that the command \
                     `attach-policy <role> <policy>` names"
                );
                Ok(Installed::Left)
            }
            None => {
                // The built-in policies that exist already and attach to
                // it, in the same transaction: a role new in this release
                // is never left without them.
                let stored = self.policies.list_what_counts().await?;
                let attach: Vec<PolicyName> = shipped
                    .iter()
                    .filter(|policy| policy.attach_to.contains(name))
                    .filter(|policy| {
                        stored.iter().any(|stored| {
                            let is_its = stored.name() == &policy.name && stored.has_built_in_id();
                            stored.is_built_in() && is_its
                        })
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
            Some(role) if !role.has_built_in_id() => Ok(leave_another_row(&urn)),
            Some(mut role) => {
                let synced = role.sync_built_in(Some(description), revision);
                if synced.needs_saving() || self.lacks_its_record(synced, &urn).await? {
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
        let urn = authorization::role(name.as_str());
        if !role.has_built_in_id() {
            leave_another_row(&urn);
            return Ok(Synced::Unchanged);
        }
        let synced = role.sync_built_in(None, self.roles_revision);
        if synced.needs_saving() {
            let change = recorded(PUT_ROLE, &urn, self.clock.now());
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
            let installed = match settle(&urn, || self.install_policy(policy)).await {
                Err(err) if DoesNotCount::caused(&err) => self.rewrite_policy(policy, err).await,
                installed => installed,
            };
            match unless_it_does_not_count(&urn, installed)? {
                Some(Installed::Created) => report.created.push(urn),
                Some(Installed::Synced(synced)) => report.record(synced, urn, Changes::Updated),
                Some(Installed::Left) | None => {}
            }
        }
        for policy in self.policies.list_what_counts().await? {
            let name = policy.name();
            let urn = authorization::policy(name.as_str());
            if !policy.is_built_in() {
                // Written when the catalog accepted it: one that it no
                // longer accepts may hold a statement that never applies.
                if self.catalog.validate_for(policy.document(), None).is_err() {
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
                } else if !policy.has_built_in_id() {
                    leave_another_row(&urn);
                } else {
                    let change = recorded(DELETE_POLICY, &urn, self.clock.now());
                    let retired = self.policies.retire(name, revision, &change).await;
                    if unless_it_does_not_count(&urn, retired)? == Some(true) {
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
        let urn = authorization::policy(name.as_str());
        let now = self.clock.now();
        let revision = shipped.revision;
        let change = recorded(PUT_POLICY, &urn, now);
        match self.policies.find(name).await? {
            None if self.is_gone(&urn, self.policies.find(name)).await? => {
                let policy = shipped.policy(now)?;
                self.policies.install(&policy, &[], &change).await?;
                change.trace();
                tracing::error!(
                    policy = %urn,
                    "a built-in policy that Bento had made was gone: a later release may have \
                     retired it, or somebody deleted it from the database. It is written again as \
                     it ships, and attached to nothing, since nobody can tell who had it. After a \
                     later release, attach it with the command `attach-policy <role> <policy>`, to \
                     each role that is to have it. If somebody deleted it, whoever had it is \
                     refused until the rows that attached it are put back, as from a backup"
                );
                Ok(Installed::Created)
            }
            None => {
                let policy = shipped.policy(now)?;
                let (there, gone) = self.roles_for(shipped).await?;
                self.policies.install(&policy, &there, &change).await?;
                change.trace();
                for role in gone {
                    tracing::error!(
                        policy = %urn,
                        role = %authorization::role(role.as_str()),
                        "a new built-in policy was not attached to a role that it ships for: the \
                         role is gone. Once it is back, attach the policy with the command \
                         `attach-policy <role> <policy>`"
                    );
                }
                Ok(Installed::Created)
            }
            Some(policy) if !policy.is_built_in() => Err(taken("policy", name.as_str())),
            Some(policy) if !policy.has_built_in_id() => Ok(leave_another_row(&urn)),
            Some(mut policy) => {
                let synced = policy.sync_built_in(
                    shipped.description,
                    shipped.document.clone(),
                    revision,
                    now,
                );
                if synced.needs_saving() || self.lacks_its_record(synced, &urn).await? {
                    self.policies.sync(&policy, &change).await?;
                    change.trace();
                }
                Ok(Installed::Synced(synced))
            }
        }
    }

    /// Whether the role or policy `urn`, which this start has just looked for
    /// and not found, is gone: whether a start had made it. Else it is new.
    ///
    /// Another server may have made it since that look, so once the records
    /// say that one did, `find` looks again. What is still not there was made
    /// before, and deleted: a record of it never goes away.
    async fn is_gone<T>(
        &self,
        urn: &str,
        find: impl Future<Output = Result<Option<T>, AppError>>,
    ) -> Result<bool, AppError> {
        if !self.changes.was_ever_installed(urn).await? {
            return Ok(false);
        }
        if find.await?.is_some() {
            return Err(AccessError::ChangedConcurrently.into());
        }
        Ok(true)
    }

    /// Whether the role or policy `urn`, which is as this revision ships it,
    /// is to be written once more, only for the record: nothing says that a
    /// start made it. Servers that start at the same moment may each write it
    /// (ADR 0122), and none does after that.
    async fn lacks_its_record(&self, synced: Synced, urn: &str) -> Result<bool, AppError> {
        Ok(synced == Synced::Unchanged && !self.changes.was_ever_installed(urn).await?)
    }

    /// The roles that a policy ships for: those that are there, and those that
    /// are gone.
    async fn roles_for(
        &self,
        shipped: &Parsed,
    ) -> Result<(Vec<RoleName>, Vec<RoleName>), AppError> {
        let (mut there, mut gone) = (Vec::new(), Vec::new());
        for role in &shipped.attach_to {
            let found = self.roles.find(role).await?;
            let names = if found.is_some() {
                &mut there
            } else {
                &mut gone
            };
            names.push(role.clone());
        }
        Ok((there, gone))
    }

    /// Writes a policy that ships over what is stored in its place and, as
    /// `err` says, does not count: nobody signed that, and the code says all
    /// that the policy holds. The roles, groups and principals that have it
    /// keep it: they are signed on their own.
    async fn rewrite_policy(&self, shipped: &Parsed, err: AppError) -> Result<Installed, AppError> {
        let urn = authorization::policy(shipped.name.as_str());
        let now = self.clock.now();
        let change = recorded(PUT_POLICY, &urn, now);
        match self.policies.sync(&shipped.policy(now)?, &change).await {
            Ok(()) => {
                change.trace();
                tracing::error!(
                    error = &err as &dyn Error,
                    policy = %urn,
                    "a built-in policy did not count, and was written again as it ships: somebody \
                     else had changed it in the database"
                );
                Ok(Installed::Synced(Synced::Changed))
            }
            Err(refused) if AccessError::name_is_taken(&refused) => {
                tracing::error!(
                    error = &err as &dyn Error,
                    policy = %urn,
                    "a built-in policy does not count, and cannot be written again: another row \
                     has its name, which somebody gave it in the database. Give each row its own \
                     name back, with the SQL that {} has: each counts again then, if nothing else \
                     was changed in it. Whoever holds either is refused until then",
                    kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
                );
                Ok(Installed::Left)
            }
            // There is no such row: it is gone by now, or it is a role that the
            // policy attaches to that does not count.
            Err(refused)
                if AccessError::another_came_first(&refused) || DoesNotCount::caused(&refused) =>
            {
                Err(err)
            }
            Err(failed) => Err(failed),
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
        let roles = self.roles.list_what_counts().await?;
        let stored = self.policies.list_what_counts().await?;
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

impl Parsed {
    /// The policy, as it is when `now` is the time of its creation.
    fn policy(&self, now: Timestamp) -> Result<Policy, AppError> {
        let Self { name, .. } = self;
        Policy::built_in(
            name.clone(),
            self.description,
            self.document.clone(),
            self.revision,
            now,
        )
        .map_err(|err| broken(format!("the built-in policy {name}: {err}")))
    }
}

/// What a start did with a role or a policy that ships.
enum Installed {
    Created,
    Synced(Synced),
    /// Nothing, and the log says why: a start had made the role, and it is
    /// gone, or another row has the name.
    Left,
}

/// Leaves the row that has the name of the built-in role or policy `urn`, and
/// not its id, as it is. That counts while `APP_ENCRYPTION` is `both`: written
/// as the built-in, it would give whoever has it what the built-in gives.
fn leave_another_row(urn: &str) -> Installed {
    tracing::error!(
        built_in = urn,
        "another row has the name of a built-in role or policy, which somebody gave it in the \
         database, and is left as it is. Give each row its own name back, with the SQL in {}",
        kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
    );
    Installed::Left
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

/// What was done with the role or policy `urn`; nothing, with an error in the
/// log, where it does not count, or what goes with it does not.
fn unless_it_does_not_count<T>(
    urn: &str,
    done: Result<T, AppError>,
) -> Result<Option<T>, AppError> {
    match done {
        Err(err) if DoesNotCount::caused(&err) => {
            tracing::error!(
                error = &err as &dyn Error,
                built_in = urn,
                "a built-in role or policy is not in step with the code, since a row does not count: \
                 somebody else changed it in the database. Whoever holds what it says is refused \
                 until it is put right"
            );
            Ok(None)
        }
        done => done.map(Some),
    }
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
         {kind} with that name. Use the API of the release before, on an instance that still runs \
         or that you start again: make a {kind} with another name for whoever has this one, and \
         delete this one. Then start the server again. Do not delete it with SQL: whoever has it \
         would be refused"
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        collections::{BTreeMap, BTreeSet},
        pin::Pin,
        sync::{
            Mutex, PoisonError,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use access_domain::authorization::DELETE_ROLE;
    use access_infrastructure::InMemoryAccessStore;
    use async_trait::async_trait;
    use kernel::{
        Action, Author, ChangeFilter, FixedClock, Page, PageRequest, ResourceType, SystemClock,
        testing::TracedErrors,
    };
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
            resource_types: &[ResourceType::new("report")],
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
            resource_types: &[ResourceType::new("report")],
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
        let store = from_before_support(&served_by(release(1, REPORTS)).await).await;
        let admin = RoleName::parse("admin").unwrap();
        let read = PolicyName::parse("ReportsRead").unwrap();
        assert!(store.detach(&admin, &read, &by_system()).await.unwrap());

        let report = start(Arc::new(store.clone()), release(1, REPORTS));
        let report = report.execute().await.unwrap();

        assert_eq!(report.created, ["urn:bento::access:role/support"]);
        assert_eq!(attached_to(&store, "support").await, ["ReportsRead"]);
        assert_eq!(
            attached_to(&store, "admin").await,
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
            resource_types: &[ResourceType::new("report")],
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
        resource_types: &[ResourceType::new("report")],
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

    /// A release, in a process that runs without the reports module.
    fn without_reports(reports: ModuleAccess) -> Release {
        let release = release(1, reports);
        let catalog = release.catalog.without_installing(["reports"]);
        Release { catalog, ..release }
    }

    /// One process may run a module that another, of the same deployment,
    /// does not.
    #[tokio::test]
    async fn a_process_without_a_module_leaves_its_policies_to_one_that_has_it() {
        let harness = Harness::new().await;
        let without = || install(&harness, without_reports(REPORTS_V2));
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
        let store = from_before_support(&served_by(release(1, REPORTS_V1)).await).await;
        let start = |release| start(Arc::new(store.clone()), release);

        let created = start(without_reports(REPORTS_V1)).execute().await;

        let created = created.unwrap();
        assert_eq!(created.created, ["urn:bento::access:role/support"]);
        assert!(created.unattached.is_empty(), "{created:?}");
        assert_eq!(attached_to(&store, "support").await, ["ReportsRead"]);
        let with = start(release(1, REPORTS_V1)).execute().await;
        assert!(with.unwrap().is_empty());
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
    /// it, with its attachments: nothing is left to record the later revision
    /// on. The older build writes it again, and leaves it to an operator to
    /// attach, until the newer one starts again and retires it again.
    #[tokio::test]
    async fn a_rollback_writes_a_retired_policy_again_and_attaches_it_to_nothing() {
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

        let traced = TracedErrors::start();
        assert_eq!(older().execute().await.unwrap().created, [policy]);
        assert_eq!(logged_as_gone(&traced), [policy]);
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
        assert!(harness.policies_of("support").await.is_empty());
        assert_eq!(harness.policies_of("admin").await, ["AdministratorAccess"]);
        // What an operator attaches stays while the older build runs.
        harness
            .use_cases
            .attach_role_policy
            .execute(&kernel::Actor::system(), "support", "ReportsRead")
            .await
            .unwrap();
        assert!(older().execute().await.unwrap().is_empty());
        assert_eq!(harness.policies_of("support").await, ["ReportsRead"]);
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
            resource_types: &[ResourceType::new("report")],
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

    /// The start stopped at what an admin made under a built-in name, and says
    /// how to go on.
    fn assert_says_what_to_do(stopped: &AppError) {
        let said = format!("{stopped:?}");
        assert!(
            said.contains("was made through the API")
                && said.contains("Use the API of the release before"),
            "{said}"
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
            revision: 1,
            retired_policies: &[],
        };

        let err = InstallBuiltIns::new(
            Arc::new(catalog_with(REPORTS)),
            Arc::new(harness.store.clone()),
            Arc::new(harness.store.clone()),
            Arc::new(harness.store.clone()),
            Arc::new(SystemClock),
        )
        .execute()
        .await
        .unwrap_err();

        assert_says_what_to_do(&err);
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
    #[derive(Default)]
    struct Interrupted {
        store: InMemoryAccessStore,
        reads: AtomicUsize,
        meanwhile: Mutex<BTreeMap<usize, Meanwhile>>,
        /// The names of the roles and policies that do not count, as after
        /// somebody else changed their rows.
        forged: Mutex<BTreeSet<&'static str>>,
        /// The name that somebody else gave to another policy's row.
        taken: Option<&'static str>,
        /// Whether reading a policy fails for another reason.
        fails: bool,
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

        fn is_forged(&self, name: &str) -> bool {
            let forged = self.forged.lock();
            forged
                .unwrap_or_else(PoisonError::into_inner)
                .contains(name)
        }

        /// As an adapter fails for a row that does not count.
        fn counts(&self, name: &str) -> Result<(), AppError> {
            if self.is_forged(name) {
                return Err(DoesNotCount::new(format!("the row of {name}")).into());
            }
            Ok(())
        }
    }

    #[async_trait]
    impl PolicyRepository for Interrupted {
        async fn list(&self) -> Result<Vec<Policy>, AppError> {
            unreachable!("a start goes on without what does not count")
        }

        async fn list_what_counts(&self) -> Result<Vec<Policy>, AppError> {
            let found = self.after(PolicyRepository::list(&self.store)).await?;
            let counts = |policy: &Policy| !self.is_forged(policy.name().as_str());
            Ok(found.into_iter().filter(counts).collect())
        }

        async fn find(&self, name: &PolicyName) -> Result<Option<Policy>, AppError> {
            if self.fails {
                return Err(AppError::internal("the database does not answer"));
            }
            self.counts(name.as_str())?;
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
            for role in roles {
                self.counts(role.as_str())?;
            }
            PolicyRepository::install(&self.store, policy, roles, change).await
        }

        async fn sync(&self, policy: &Policy, change: &Change) -> Result<(), AppError> {
            if self.taken == Some(policy.name().as_str()) {
                return Err(AccessError::NameTaken.into());
            }
            if !self.is_forged(policy.name().as_str()) {
                return PolicyRepository::sync(&self.store, policy, change).await;
            }
            PolicyRepository::save(&self.store, policy, change).await?;
            let mut forged = self.forged.lock().unwrap_or_else(PoisonError::into_inner);
            forged.remove(policy.name().as_str());
            Ok(())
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
            self.counts(name.as_str())?;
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
    impl ChangeLog for Interrupted {
        async fn list(&self, _: &ChangeFilter, _: PageRequest) -> Result<Page<Change>, AppError> {
            unreachable!("a start asks only whether one before it made something")
        }

        async fn was_ever_installed(&self, resource: &str) -> Result<bool, AppError> {
            self.after(self.store.was_ever_installed(resource)).await
        }
    }

    #[async_trait]
    impl RoleRepository for Interrupted {
        async fn list(&self) -> Result<Vec<Role>, AppError> {
            unreachable!("a start goes on without what does not count")
        }

        async fn list_what_counts(&self) -> Result<Vec<Role>, AppError> {
            let found = self.after(RoleRepository::list(&self.store)).await?;
            let counts = |role: &Role| !self.is_forged(role.name().as_str());
            Ok(found.into_iter().filter(counts).collect())
        }

        async fn find(&self, name: &RoleName) -> Result<Option<Role>, AppError> {
            self.counts(name.as_str())?;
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
            for policy in policies {
                self.counts(policy.as_str())?;
            }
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
        S: PolicyRepository + RoleRepository + ChangeLog + 'static,
    {
        InstallBuiltIns {
            roles_revision: release.roles_revision,
            ..InstallBuiltIns::new(
                Arc::new(release.catalog),
                store.clone(),
                store.clone(),
                store,
                Arc::new(FixedClock(start_time())),
            )
        }
    }

    /// The time of every [`start`].
    fn start_time() -> Timestamp {
        Timestamp::parse_from_rfc3339("2026-12-23T07:00:00Z").unwrap()
    }

    /// What `store` would hold had no release that served it had the role
    /// `support`: no such role, and no record of one. So it is new to the next
    /// start.
    async fn from_before_support(store: &InMemoryAccessStore) -> InMemoryAccessStore {
        let before = InMemoryAccessStore::default();
        let (mut roles, policies) = stored(store).await;
        roles.retain(|role| role.name().as_str() != "support");
        for role in &roles {
            let urn = authorization::role(role.name().as_str());
            let made = recorded(PUT_ROLE, &urn, start_time());
            RoleRepository::install(&before, role, &[], &made)
                .await
                .unwrap();
        }
        for policy in &policies {
            let urn = authorization::policy(policy.name().as_str());
            let made = recorded(PUT_POLICY, &urn, start_time());
            let has_it = |role: &&Role| role.policies().contains(policy.name());
            let holders = roles.iter().filter(has_it);
            let holders: Vec<RoleName> = holders.map(|role| role.name().clone()).collect();
            PolicyRepository::install(&before, policy, &holders, &made)
                .await
                .unwrap();
        }
        before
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
            meanwhile: Mutex::new(meanwhile.into()),
            ..Interrupted::default()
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

    /// The built-ins that the log says something is wrong with.
    fn logged(traced: &TracedErrors) -> Vec<String> {
        let urn = |event: kernel::testing::ErrorEvent| {
            assert!(
                event.errors["error"]
                    .iter()
                    .any(|why| why.contains("row of"))
            );
            let mut fields = event.fields;
            fields
                .remove("built_in")
                .or_else(|| fields.remove("policy"))
                .expect("which one")
        };
        traced.events().into_iter().map(urn).collect()
    }

    /// Somebody changed a policy and a role with SQL, so neither counts. The
    /// policy is written again as it ships, and the role left as it is; all
    /// else is as at any start.
    #[tokio::test]
    async fn a_start_goes_on_where_a_row_does_not_count() {
        const ALSO_AUDIT: ModuleAccess = ModuleAccess {
            policies: &[
                REPORTS_V2.policies[0],
                BuiltInPolicy {
                    name: "ReportsAudit",
                    description: "",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
                    attach_to: &["admin"],
                },
                BuiltInPolicy {
                    name: "ReportsSupport",
                    description: "",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Read", "Resource": "*" } }"#,
                    attach_to: &["support"],
                },
            ],
            ..REPORTS_V2
        };
        let store = served_by(release(1, REPORTS_V1)).await;
        let forged = Arc::new(Interrupted {
            store: store.clone(),
            forged: Mutex::new(BTreeSet::from(["ReportsRead", "support"])),
            ..Interrupted::default()
        });
        let before = records(&store).await.len();

        let traced = TracedErrors::start();
        let report = start(forged.clone(), release(2, ALSO_AUDIT));
        let report = report.execute().await.expect("the server starts");

        let read = policy(&store, "ReportsRead").await.expect("the policy");
        assert_eq!(read.description(), REPORTS_V2.policies[0].description);
        assert!(
            report
                .updated
                .contains(&"urn:bento::access:policy/ReportsRead".to_owned())
        );
        assert_eq!(report.created, ["urn:bento::access:policy/ReportsAudit"]);
        assert!(
            !report
                .updated
                .contains(&"urn:bento::access:role/support".to_owned())
        );
        assert_eq!(
            logged(&traced),
            [
                "urn:bento::access:role/support",
                "urn:bento::access:policy/ReportsRead",
                "urn:bento::access:policy/ReportsSupport",
            ]
        );
        let recorded = records(&store).await;
        let rewritten = recorded[..recorded.len() - before]
            .iter()
            .filter(|change| change.resource == "urn:bento::access:policy/ReportsRead");
        assert_eq!(rewritten.count(), 1);

        // Once the role is put right, the next start does the rest.
        forged.forged.lock().unwrap().clear();
        let report = start(forged, release(2, ALSO_AUDIT));
        let report = report.execute().await.expect("the server starts");
        assert_eq!(report.created, ["urn:bento::access:policy/ReportsSupport"]);
        let attached = attached_to(&store, "support").await;
        assert!(
            attached.contains(&"ReportsSupport".to_owned()),
            "{attached:?}"
        );
    }

    /// Somebody gave a built-in policy's name to another row, so neither
    /// counts, and nothing can be written there. The start says so, once, and
    /// goes on with all else.
    #[tokio::test]
    async fn a_start_goes_on_where_another_row_has_a_built_in_policys_name() {
        let store = served_by(release(1, REPORTS_V1)).await;
        let read = policy(&store, "ReportsRead").await;
        let forged = Arc::new(Interrupted {
            store: store.clone(),
            forged: Mutex::new(BTreeSet::from(["ReportsRead"])),
            taken: Some("ReportsRead"),
            ..Interrupted::default()
        });
        let before = records(&store).await.len();

        let traced = TracedErrors::start();
        let report = start(forged, release(2, REPORTS_V2));
        let report = report.execute().await.expect("the server starts");

        let urn = "urn:bento::access:policy/ReportsRead".to_owned();
        assert_eq!(policy(&store, "ReportsRead").await, read, "left as it is");
        let changed = [&report.created, &report.updated, &report.removed];
        assert!(!changed.into_iter().flatten().any(|of| *of == urn));
        let recorded = records(&store).await;
        let new = &recorded[..recorded.len() - before];
        assert!(!new.iter().any(|change| change.resource == urn), "{new:?}");
        let events = traced.events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert!(events[0].message.contains("another row has its name"));
        assert_eq!(logged(&traced), [urn]);
    }

    /// While every row counts, a start finds a built-in by its name, and only
    /// the row whose id comes from that name is the built-in: whoever has
    /// another one gets nothing by the start.
    #[tokio::test]
    async fn a_start_leaves_another_row_that_has_the_name_of_a_built_in() {
        let store = InMemoryAccessStore::default();
        let at = SystemClock.now();
        let document = PolicyDocument::parse(REPORTS_V1.policies[0].document).unwrap();
        for name in ["ReportsRead", "ReportsAudit"] {
            let another = Policy::restore(
                access_domain::PolicyId::generate(),
                PolicyName::parse(name).unwrap(),
                "of others".to_owned(),
                document.clone(),
                true,
                None,
                at,
                at,
            );
            PolicyRepository::install(&store, &another, &[], &by_system())
                .await
                .unwrap();
        }
        for name in ["support", "auditor"] {
            let another = Role::restore(
                access_domain::RoleId::generate(),
                RoleName::parse(name).unwrap(),
                "of others".to_owned(),
                true,
                None,
                Vec::new(),
            );
            RoleRepository::install(&store, &another, &[], &by_system())
                .await
                .unwrap();
        }
        let stored = || async {
            let mut policies = PolicyRepository::list(&store).await.unwrap();
            policies.retain(|policy| policy.description() == "of others");
            let mut roles = RoleRepository::list(&store).await.unwrap();
            roles.retain(|role| role.description() == "of others");
            (policies, roles)
        };
        let before = stored().await;
        assert_eq!((before.0.len(), before.1.len()), (2, 2));

        let traced = TracedErrors::start();
        let mut ships = release(1, REPORTS_V1);
        ships.catalog = ships.catalog.retiring(&["ReportsAudit"]).unwrap();
        let mut start = start(Arc::new(store.clone()), ships);
        start.retired_roles = &["auditor"];
        let report = start.execute().await.expect("the server starts");

        assert_eq!(stored().await, before, "{report:?}");
        let logged = traced.events().into_iter().map(|mut event| {
            assert!(event.message.contains("runbook"), "{event:?}");
            event.fields.remove("built_in").expect("which one")
        });
        let logged: Vec<String> = logged.collect();
        assert_eq!(
            logged,
            [
                "urn:bento::access:role/support",
                "urn:bento::access:role/auditor",
                "urn:bento::access:policy/ReportsRead",
                "urn:bento::access:policy/ReportsAudit",
            ]
        );
    }

    /// Every change recorded on `resource`, the newest first.
    async fn recorded_on(store: &InMemoryAccessStore, resource: &str) -> Vec<Change> {
        let mut recorded = records(store).await;
        recorded.retain(|change| change.resource == resource);
        recorded
    }

    /// Which roles and policies the log says are gone, each with the role that
    /// a policy was to be attached to.
    fn logged_as_gone(traced: &TracedErrors) -> Vec<String> {
        let told = |event: kernel::testing::ErrorEvent| {
            let says_what_to_do = ["attach-policy", "put back"];
            let says_what_to_do = says_what_to_do.map(|what| event.message.contains(what));
            assert!(says_what_to_do.contains(&true), "{event:?}");
            let named = ["policy", "role"].map(|field| event.fields.get(field).cloned());
            named.into_iter().flatten().collect::<Vec<_>>().join(" ")
        };
        traced.events().into_iter().map(told).collect()
    }

    /// Whoever can change the database deletes a role, and Bento records
    /// nothing of it. A start that made it again, as it ships, would give its
    /// holders back what an admin had taken from it, and allow what one had
    /// denied.
    #[tokio::test]
    async fn a_role_that_somebody_deleted_is_not_made_again() {
        let store = served_by(release(1, REPORTS_V1)).await;
        let support = RoleName::parse("support").unwrap();
        RoleRepository::delete(&store, &support, &by_system())
            .await
            .unwrap();
        let urn = "urn:bento::access:role/support";
        for author in [
            None,
            Some(Actor::system()),
            Some(Actor::user(Uuid::now_v7())),
        ] {
            // Nor does it help whoever adds a record that says Bento did it, or
            // that an admin did.
            if let Some(author) = &author {
                let forged = Change::new(author, DELETE_ROLE, urn, SystemClock.now());
                adds(&store, &forged).await;
            }
            let before = recorded_on(&store, urn).await;

            let traced = TracedErrors::start();
            for release in [release(1, REPORTS_V1), release(2, REPORTS_V1)] {
                let report = start(Arc::new(store.clone()), release).execute().await;
                let report = report.expect("the server starts");
                assert_eq!(report.created, [""; 0]);
            }

            assert!(role(&store, "support").await.is_none(), "{author:?}");
            assert_eq!(logged_as_gone(&traced), [urn, urn], "{author:?}");
            assert_eq!(recorded_on(&store, urn).await, before);
        }
    }

    /// Adds a record of `change`, which nobody made: whoever writes to the
    /// database can.
    async fn adds(store: &InMemoryAccessStore, change: &Change) {
        let made_up = RoleName::parse("madeup").unwrap();
        let role = Role::create(made_up.clone(), "").unwrap();
        RoleRepository::save(store, &role, &by_system())
            .await
            .unwrap();
        RoleRepository::delete(store, &made_up, change)
            .await
            .unwrap();
    }

    /// An admin had a role of the name that a release ships, and has deleted
    /// it: what the release brings is as new as any other.
    #[tokio::test]
    async fn a_name_that_only_an_admin_used_is_new_to_a_release_that_ships_it() {
        let store = from_before_support(&served_by(release(1, REPORTS_V1)).await).await;
        let (support, urn) = (an_admins_role("support"), "urn:bento::access:role/support");
        let admin = Actor::user(Uuid::now_v7());
        let by_admin = |action| Change::new(&admin, action, urn, SystemClock.now());
        RoleRepository::save(&store, &support, &by_admin(PUT_ROLE))
            .await
            .unwrap();
        RoleRepository::delete(&store, support.name(), &by_admin(DELETE_ROLE))
            .await
            .unwrap();

        let traced = TracedErrors::start();
        let report = start(Arc::new(store.clone()), release(1, REPORTS_V1));
        let report = report.execute().await.expect("the server starts");

        assert_eq!(report.created, [urn]);
        assert_eq!(attached_to(&store, "support").await, ["ReportsRead"]);
        assert_eq!(traced.events().len(), 0);
    }

    /// The operator says what the role holds, and nobody else does.
    #[tokio::test]
    async fn an_operator_puts_back_a_role_with_one_policy() {
        let store = served_by(release(1, REPORTS_V1)).await;
        let start = || start(Arc::new(store.clone()), release(1, REPORTS_V1));
        let is_put_back = async |role: &str, policy: &str| start().put_back(role, policy).await;
        assert!(
            !is_put_back("support", "ReportsRead").await.unwrap(),
            "it is there"
        );
        let support = RoleName::parse("support").unwrap();
        RoleRepository::delete(&store, &support, &by_system())
            .await
            .unwrap();
        assert!(
            !is_put_back("wizard", "ReportsRead").await.unwrap(),
            "it is not built in"
        );
        let unknown = is_put_back("support", "Missing").await.unwrap_err();
        assert_eq!(unknown.code(), "access.unknown_policy");

        assert!(
            is_put_back("support", "AccessReadOnlyAccess")
                .await
                .unwrap()
        );

        let support = role(&store, "support").await.expect("the role");
        assert!(support.is_built_in());
        assert_eq!(
            attached_to(&store, "support").await,
            ["AccessReadOnlyAccess"]
        );
        let last = recorded_on(&store, "urn:bento::access:role/support").await;
        assert_eq!(
            (
                last[0].by,
                last[0].action.as_str(),
                last[0].related.as_deref()
            ),
            (
                Author::System,
                "access:PutRole",
                Some("urn:bento::access:policy/AccessReadOnlyAccess")
            )
        );
        let traced = TracedErrors::start();
        let next = start().execute().await.expect("the server starts");
        assert!(next.is_empty(), "{next:?}");
        assert_eq!(traced.events().len(), 0);
        assert_eq!(
            attached_to(&store, "support").await,
            ["AccessReadOnlyAccess"]
        );
    }

    /// As for a role, but the code knows all that a policy says. It does not
    /// know who had it.
    #[tokio::test]
    async fn a_policy_that_somebody_deleted_comes_back_attached_to_nothing() {
        let urn = "urn:bento::access:policy/ReportsRead";
        let forged = recorded(DELETE_POLICY, urn, SystemClock.now());
        for record in [by_system(), forged] {
            let store = served_by(release(1, REPORTS_V1)).await;
            assert_eq!(attached_to(&store, "support").await, ["ReportsRead"]);
            let read = PolicyName::parse("ReportsRead").unwrap();
            assert!(store.retire(&read, 1, &record).await.unwrap());

            let traced = TracedErrors::start();
            let report = start(Arc::new(store.clone()), release(1, REPORTS_V1));
            let report = report.execute().await.expect("the server starts");

            assert_eq!(report.created, [urn]);
            assert_eq!(logged_as_gone(&traced), [urn], "{record:?}");
            assert!(policy(&store, "ReportsRead").await.is_some());
            assert_eq!(attached_to(&store, "support").await, [""; 0], "{record:?}");
            let actions = recorded_on(&store, urn).await;
            let puts = actions
                .iter()
                .filter(|change| change.action == "access:PutPolicy");
            assert_eq!(puts.count(), 2, "it was made, and written again");
        }
    }

    /// A role is deleted, or has another name, when a release ships a new
    /// policy for it: the policy goes to the other role, and the log says
    /// what is left to do.
    #[tokio::test]
    async fn a_start_goes_on_without_a_role_that_a_policy_ships_for() {
        const FOR_TWO: ModuleAccess = ModuleAccess {
            policies: &[
                REPORTS_V1.policies[0],
                BuiltInPolicy {
                    name: "ReportsWrite",
                    description: "",
                    document: r#"{ "Statement": { "Effect": "Allow", "Action": "reports:Write", "Resource": "*" } }"#,
                    attach_to: &["support", "admin"],
                },
            ],
            ..REPORTS_V1
        };
        for renamed in [false, true] {
            let store = served_by(release(1, REPORTS_V1)).await;
            let support = role(&store, "support").await.expect("the role");
            RoleRepository::delete(&store, support.name(), &by_system())
                .await
                .unwrap();
            if renamed {
                let aside = Role::restore(
                    support.id(),
                    RoleName::parse("aside").unwrap(),
                    String::new(),
                    true,
                    Some(1),
                    Vec::new(),
                );
                RoleRepository::save(&store, &aside, &by_system())
                    .await
                    .unwrap();
            }

            let traced = TracedErrors::start();
            let report = start(Arc::new(store.clone()), release(1, FOR_TWO));
            let report = report.execute().await.expect("the server starts");

            assert_eq!(report.created, ["urn:bento::access:policy/ReportsWrite"]);
            let admins = attached_to(&store, "admin").await;
            assert!(admins.contains(&"ReportsWrite".to_owned()), "{admins:?}");
            assert_eq!(
                logged_as_gone(&traced),
                [
                    "urn:bento::access:role/support",
                    "urn:bento::access:policy/ReportsWrite urn:bento::access:role/support"
                ]
            );
        }
    }

    /// What a release from before records were kept made (ADR 0041), nothing
    /// says that Bento put there. The first start of this one says so of each,
    /// as it writes its revision on it.
    #[tokio::test]
    async fn an_upgrade_records_what_was_there_before_records_were() {
        let store = InMemoryAccessStore::default();
        let name = RoleName::parse("support").unwrap();
        let made = Role::built_in(name.clone(), "", 1);
        let before = Role::restore(made.id(), name, String::new(), true, None, Vec::new());
        RoleRepository::save(&store, &before, &by_system())
            .await
            .unwrap();
        let made = policy(&served_by(release(1, REPORTS_V1)).await, "ReportsRead").await;
        let made = made.expect("the policy");
        let before = Policy::restore(
            made.id(),
            made.name().clone(),
            made.description().to_owned(),
            made.document().clone(),
            true,
            None,
            made.created_at(),
            made.updated_at(),
        );
        PolicyRepository::save(&store, &before, &by_system())
            .await
            .unwrap();
        let urns = [
            "urn:bento::access:role/support",
            "urn:bento::access:policy/ReportsRead",
        ];
        for urn in urns {
            assert!(!store.was_ever_installed(urn).await.unwrap(), "{urn}");
        }

        let report = start(Arc::new(store.clone()), release(1, REPORTS_V1));
        report.execute().await.expect("the server starts");

        for urn in urns {
            assert!(store.was_ever_installed(urn).await.unwrap(), "{urn}");
        }
        assert_eq!(attached_to(&store, "support").await, [""; 0]);
    }

    /// What `served_by(release(1, REPORTS_V1))` holds, once an admin has
    /// detached the policies from the roles. `record` gives the only records
    /// there are, none of which says that a start made one of them under its
    /// present name.
    async fn recorded_otherwise(record: impl Fn(Action, &str) -> Change) -> InMemoryAccessStore {
        let (roles, policies) = stored(&served_by(release(1, REPORTS_V1)).await).await;
        let store = InMemoryAccessStore::default();
        for policy in &policies {
            let change = record(PUT_POLICY, &authorization::policy(policy.name().as_str()));
            let saved = PolicyRepository::save(&store, policy, &change).await;
            saved.unwrap();
        }
        for role in &roles {
            let change = record(PUT_ROLE, &authorization::role(role.name().as_str()));
            RoleRepository::save(&store, role, &change).await.unwrap();
        }
        store
    }

    /// How many of `changes` say that a start made, or wrote, each of the role
    /// `support` and the policy `ReportsRead`.
    fn made_by_a_start(changes: &[Change]) -> [usize; 2] {
        [
            (PUT_ROLE, "urn:bento::access:role/support"),
            (PUT_POLICY, "urn:bento::access:policy/ReportsRead"),
        ]
        .map(|(action, urn)| {
            let says_so = |change: &&Change| {
                change.by == Author::System
                    && change.action == action.name()
                    && change.resource == urn
            };
            changes.iter().filter(says_so).count()
        })
    }

    /// No built-in has changed since the release before, and nothing says that
    /// Bento made any: there were no records yet, or the project's resources
    /// had other names. A start records each once, and changes nothing. So
    /// what somebody deletes then is gone, and not new.
    #[tokio::test]
    async fn a_start_records_what_no_record_says_that_one_made() {
        let under_an_older_name = |action: Action, urn: &str| {
            let older = urn.replace("urn:bento:", "urn:my-api:");
            recorded(action, &older, start_time())
        };
        let serve = async |store: &InMemoryAccessStore| {
            let report = start(Arc::new(store.clone()), release(1, REPORTS_V1));
            report.execute().await.expect("the server starts")
        };
        for store in [
            recorded_otherwise(|_, _| by_system()).await,
            recorded_otherwise(under_an_older_name).await,
        ] {
            let before = stored(&store).await;
            assert_eq!(made_by_a_start(&records(&store).await), [0, 0]);

            for _ in 0..2 {
                assert_eq!(serve(&store).await, InstalledBuiltIns::default());
                assert_eq!(stored(&store).await, before);
                let recorded = records(&store).await;
                assert_eq!(made_by_a_start(&recorded), [1, 1], "{recorded:?}");
            }

            let (policy, role) = (
                PolicyName::parse("ReportsRead").unwrap(),
                RoleName::parse("support").unwrap(),
            );
            let deleted = PolicyRepository::delete(&store, &policy, &by_system()).await;
            deleted.unwrap();
            let after = serve(&store).await;
            assert_eq!(after.created, ["urn:bento::access:policy/ReportsRead"]);
            assert_eq!(attached_to(&store, "support").await, [""; 0]);
            let deleted = RoleRepository::delete(&store, &role, &by_system()).await;
            deleted.unwrap();
            assert!(serve(&store).await.is_empty(), "a role is not made again");
        }
    }

    /// Servers that start at once may each find no record, and write one:
    /// they go on, nothing that an admin detached comes back, and no later
    /// start writes another.
    #[tokio::test]
    async fn servers_that_start_at_once_record_what_no_record_names() {
        let rounds = at_each_moment(async |moment| {
            let store = recorded_otherwise(|_, _| by_system()).await;
            let before = stored(&store).await;
            let release = || release(1, REPORTS_V1);
            let reports = start_at_once(&store, [release(), release()], moment).await?;
            assert!(reports.iter().all(InstalledBuiltIns::is_empty), "{moment}");
            assert_eq!(stored(&store).await, before, "{moment}");
            let recorded = records(&store).await;
            for made in made_by_a_start(&recorded) {
                assert!((1..=2).contains(&made), "{moment}: {recorded:?}");
            }
            let later = start(Arc::new(store.clone()), release()).execute().await;
            later.expect("the server starts");
            assert_eq!(records(&store).await, recorded, "{moment}");
            Some(())
        })
        .await;
        assert!(rounds.len() > BUILT_IN_ROLES.len(), "a read of each");
    }

    /// A policy that left the code goes once somebody has put it right.
    #[tokio::test]
    async fn a_policy_that_does_not_count_is_not_retired() {
        const RETIRED: ModuleAccess = ModuleAccess {
            policies: &[],
            retired_policies: &["ReportsRead"],
            ..REPORTS_V2
        };
        let store = served_by(release(1, REPORTS_V1)).await;
        let forged = Arc::new(Interrupted {
            store: store.clone(),
            forged: Mutex::new(BTreeSet::from(["ReportsRead"])),
            ..Interrupted::default()
        });

        let first = start(forged.clone(), release(2, RETIRED));
        let first = first.execute().await.expect("the server starts");
        assert!(first.removed.is_empty());
        assert!(policy(&store, "ReportsRead").await.is_some());

        forged.forged.lock().unwrap().clear();
        let second = start(forged, release(2, RETIRED));
        let second = second.execute().await.expect("the server starts");
        assert_eq!(second.removed, ["urn:bento::access:policy/ReportsRead"]);
    }

    /// Only a row that does not count is gone on from.
    #[tokio::test]
    async fn a_store_that_fails_stops_the_start() {
        let store = Interrupted {
            fails: true,
            ..Interrupted::default()
        };
        let failed = start(Arc::new(store), release(1, REPORTS_V1))
            .execute()
            .await;
        let failed = failed.expect_err("no policy can be read");
        assert!(
            format!("{failed:?}").contains("does not answer"),
            "{failed:?}"
        );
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
        let served_by_an_earlier_release =
            async || from_before_support(&served_by(release(1, REPORTS_V1)).await).await;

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
                        assert_says_what_to_do(&err);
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
    /// has to create a role with it. The older one starts, and where it writes
    /// the policy again, it attaches it to nothing, and says so of the role that it
    /// created.
    #[tokio::test]
    async fn an_older_release_starts_while_a_later_one_retires_its_policy() {
        for has_role in [true, false] {
            let back = at_each_moment(async |moment| {
                let mut store = served_by(oldest()).await;
                if !has_role {
                    store = from_before_support(&store).await;
                }
                let theirs = store.clone();
                let (did, retired) = run(
                    |meanwhile| interrupted_start(&store, older(), [(moment, meanwhile)]),
                    async move {
                        let read = PolicyName::parse("ReportsRead").unwrap();
                        let urn = authorization::policy("ReportsRead");
                        let change = recorded(DELETE_POLICY, &urn, start_time());
                        theirs.retire(&read, 2, &change).await.unwrap()
                    },
                )
                .await?;
                let did = did.expect("it starts");
                assert!(retired, "{moment}: it was there");
                let back = policy(&store, "ReportsRead").await.is_some();
                let attached = attached_to(&store, "support").await;
                assert!(
                    !attached.contains(&"ReportsRead".to_owned()),
                    "{moment}: {did:?}"
                );
                let said = did.unattached.iter().map(|(_, policy)| policy.as_str());
                let lacks: &[_] = if back && !has_role {
                    &["ReportsRead"]
                } else {
                    &[]
                };
                assert_eq!(said.collect::<Vec<_>>(), lacks, "{moment}: {did:?}");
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

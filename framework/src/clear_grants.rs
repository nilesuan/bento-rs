//! What the `clear-grants` command does (ADR 0182): it empties what a user or
//! a service account, a role or a group holds whose row does not count, so
//! that it counts again. It takes what the log and `keys check` print of such
//! a row, its table and its id.
//!
//! It builds the one use case that it needs, and wires no module, as `keys`
//! does: the row may be why something else would not start.

use std::{fmt::Write as _, time::Duration};

use access_application::ClearedGrants;
use access_domain::{EmptyHolder, GrantKind, GroupId, HolderId, RoleId, TakenAway};
use anyhow::{Context, bail};
use kernel::{AppError, TenantId};
use platform::tenants::working_for;
use uuid::Uuid;

use crate::time_limit::within;

const PRINCIPALS: &str = "access.principals";
const ROLES: &str = "access.roles";
const GROUPS: &str = "access.groups";
const POLICIES: &str = "access.policies";

/// The row that does not count, and whose lists are to be emptied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClearGrants {
    holder: HolderId,
}

impl ClearGrants {
    /// How to call it, where the program was started as `program`.
    pub fn usage(program: &str) -> String {
        format!(
            "usage: {program} clear-grants <table> <id>, where the table is {PRINCIPALS}, {ROLES} \
             or {GROUPS}, and both are as the log and `{program} keys check` name the row that \
             does not count"
        )
    }

    /// Reads what follows `clear-grants` on `program`'s command line. The
    /// error does not quote an id that is none, which a log may keep: it could
    /// be a token, given by mistake.
    pub fn from_args(
        program: &str,
        args: impl IntoIterator<Item = String>,
    ) -> anyhow::Result<Self> {
        let mut args = args.into_iter();
        let (Some(table), Some(id), None) = (args.next(), args.next(), args.next()) else {
            bail!(Self::usage(program));
        };
        if table == POLICIES {
            bail!(
                "a policy holds nothing that could be taken away: what it says is what does not \
                 count. A built-in one is written again as it ships by the next start of a \
                 server, or of a command such as `{program} admins`. Where that stops, because a \
                 row is not signed, or leaves it, because another row has its name, and for any \
                 other policy, {} has the SQL",
                kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
            );
        }
        let id = Uuid::parse_str(&id)
            .ok()
            .context("the second argument is not the id of a row")
            .with_context(|| Self::usage(program))?;
        let holder = match table.as_str() {
            PRINCIPALS => HolderId::Principal(id),
            ROLES => HolderId::Role(RoleId::from_uuid(id)),
            GROUPS => HolderId::Group(GroupId::from_uuid(id)),
            _ => bail!(Self::usage(program)),
        };
        Ok(Self { holder })
    }

    /// Does it, and returns what to print: all that was taken away, and what
    /// is to be done next, for a `program` whose code ships the policies
    /// `ships_with` with a role. It takes no longer than `limit`.
    pub async fn run(
        &self,
        clear: &access_application::ClearGrants,
        ships_with: impl Fn(&str) -> Vec<&'static str>,
        program: &str,
        limit: Duration,
    ) -> Result<String, AppError> {
        // The row says whose it is, so nobody has to name the tenant.
        let (tenant, cleared) = within(limit, async {
            let tenant = clear.tenant_of(self.holder).await?;
            let cleared = working_for(tenant, clear.execute(self.holder)).await?;
            Ok((tenant, cleared))
        })
        .await?;
        Ok(said(self.holder, tenant, &cleared, ships_with, program))
    }
}

/// What the operator reads. A name is quoted, with whatever does not print
/// spelt out: whoever broke the row may have chosen it.
fn said(
    row: HolderId,
    tenant: Option<TenantId>,
    cleared: &ClearedGrants,
    ships_with: impl Fn(&str) -> Vec<&'static str>,
    program: &str,
) -> String {
    let ClearedGrants {
        holder,
        taken_away,
        held_by,
    } = cleared;
    let (table, id) = match row {
        HolderId::Principal(id) => (PRINCIPALS, id),
        HolderId::Role(id) => (ROLES, id.as_uuid()),
        HolderId::Group(id) => (GROUPS, id.as_uuid()),
    };
    let mut said = String::new();
    // Writing to a string cannot fail.
    if let Some(tenant) = tenant {
        let _ = writeln!(said, "{table} {id}: the row is the tenant {tenant}'s");
    }
    for TakenAway { kind, id: of, name } in taken_away {
        let kind = match kind {
            GrantKind::Role => "role",
            GrantKind::Group => "group",
            GrantKind::Policy => "policy",
        };
        let _ = writeln!(said, "{table} {id}: taken away: the {kind} {name:?} ({of})");
    }
    if taken_away.is_empty() {
        let _ = writeln!(said, "{table} {id}: nothing to take away");
    }
    let _ = match holder {
        EmptyHolder::Principal { who: Some(who), .. } => writeln!(
            said,
            "{table} {id}: counts again, and has nothing, so nothing is denied to it either. What \
             the server gave and took, GET /api/v1/access/changes?principal={who} says. Give back \
             what belongs there over the API, what denies something first"
        ),
        EmptyHolder::Principal { who: None, .. } => writeln!(
            said,
            "{table} {id}: counts again, and has nothing. Nothing says whose it is, so somebody \
             else added it, and nothing has to be given back"
        ),
        EmptyHolder::Role(role) if role.is_built_in() => {
            let role = role.name();
            let _ = writeln!(
                said,
                "{table} {id}: counts again, as the built-in role {role}, and has no policy, so \
                 it denies nothing either. No start attaches those that ship with it again. This \
                 does, for each that belongs there:"
            );
            let there = tenant.map(|tenant| format!(" --tenant {tenant}"));
            let there = there.unwrap_or_default();
            for policy in ships_with(role.as_str()) {
                let _ = writeln!(said, "  {program} attach-policy{there} {role} {policy}");
            }
            Ok(())
        }
        EmptyHolder::Role(role) => of_the_databases_own(
            &mut said,
            &format!("{table} {id}"),
            &format!("role {:?}", role.name().as_str()),
            role.description(),
        ),
        EmptyHolder::Group(group) => of_the_databases_own(
            &mut said,
            &format!("{table} {id}"),
            &format!("group {:?}", group.name().as_str()),
            group.description(),
        ),
    };
    if *held_by > 0 {
        let _ = writeln!(
            said,
            "{table} {id}: how many have it, and keep it: {held_by}"
        );
    }
    said
}

/// What is said of a role or a group whose name only its row knows.
fn of_the_databases_own(
    said: &mut String,
    row: &str,
    named: &str,
    description: &str,
) -> std::fmt::Result {
    writeln!(
        said,
        "{row}: counts again, as the {named}, with the description {description:?}, and has \
         nothing, so it denies nothing either"
    )?;
    writeln!(
        said,
        "{row}: its name and its description are what the database says. See that they are its \
         own before you give it anything, since whoever has it gets that. If nobody can tell, \
         delete it over the API, which takes it from everyone, and make it anew"
    )
}

#[cfg(test)]
mod tests {
    use access_domain::{BrokenHolder, Role, RoleName};

    use super::*;

    const ID: &str = "0192f0c1-2d3e-7a4b-8c5d-6e7f80910a1b";

    fn read(args: &[&str]) -> anyhow::Result<ClearGrants> {
        ClearGrants::from_args("my-api", args.iter().map(|arg| (*arg).to_owned()))
    }

    /// What is printed once `holder`'s row, which said `row`, is emptied of
    /// `taken_away`.
    fn printed(row: BrokenHolder, taken_away: &[(GrantKind, &str)], held_by: u64) -> String {
        printed_of(None, row, taken_away, held_by)
    }

    /// The same of a row of `tenant`'s.
    fn printed_of(
        tenant: Option<TenantId>,
        row: BrokenHolder,
        taken_away: &[(GrantKind, &str)],
        held_by: u64,
    ) -> String {
        let of = Uuid::nil();
        let taken_away = taken_away.iter().map(|(kind, name)| TakenAway {
            kind: *kind,
            id: of,
            name: (*name).to_owned(),
        });
        let holder = row.emptied().expect("it can be emptied");
        let cleared = ClearedGrants {
            holder: holder.clone(),
            taken_away: taken_away.collect(),
            held_by,
        };
        let ships_with = |role: &str| match role {
            "admin" => vec!["AdministratorAccess"],
            _ => Vec::new(),
        };
        said(holder.id(), tenant, &cleared, ships_with, "my-api")
    }

    fn of(row: Uuid, who: Option<Uuid>) -> BrokenHolder {
        BrokenHolder::Principal { row, who }
    }

    #[test]
    fn reads_the_row_as_the_log_names_it() {
        let id = Uuid::parse_str(ID).expect("an id");
        for (table, holder) in [
            ("access.principals", HolderId::Principal(id)),
            ("access.roles", HolderId::Role(RoleId::from_uuid(id))),
            ("access.groups", HolderId::Group(GroupId::from_uuid(id))),
        ] {
            let read = read(&[table, ID]).expect("a call that it knows");
            assert_eq!(read, ClearGrants { holder }, "{table}");
        }
    }

    #[test]
    fn refuses_what_it_does_not_know_and_says_how_to_call_it() {
        for args in [
            &[][..],
            &["access.principals"],
            &["access.principals", ID, "--force"],
            &["principals", ID],
            &["identity.sessions", ID],
            &[ID, "access.principals"],
        ] {
            let refused = format!("{:#}", read(args).expect_err("it is refused"));
            assert!(
                refused.starts_with("usage: my-api clear-grants <table> <id>"),
                "{refused}"
            );
        }
        // In parts, so that a scan for secrets does not take it for one.
        let token = ["eyJhbGciOiJIUzI1NiJ9", "e30", "c2VjcmV0"].join(".");
        let refused = read(&["access.principals", &token]).expect_err("not an id");
        assert!(!format!("{refused:?}").contains(&token), "{refused:?}");
    }

    /// It holds nothing, so emptying it would put nothing right. What does
    /// is no start, where a policy without a signature stops every one.
    #[test]
    fn says_what_to_do_about_a_policy() {
        let refused = read(&["access.policies", ID]).expect_err("a policy");
        let refused = refused.to_string();
        assert!(refused.contains("such as `my-api admins`"), "{refused}");
        let (_, sql) = refused.split_once("Where that stops").expect("what then");
        assert!(sql.contains("another row has its name"), "{refused}");
        let runbook =
            kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection");
        assert!(sql.contains(runbook), "{refused}");
    }

    #[test]
    fn says_what_a_principal_had_and_where_to_read_what_belongs_there() {
        let id = Uuid::parse_str(ID).expect("an id");
        let had = [(GrantKind::Role, "admin"), (GrantKind::Policy, "Mine")];
        let printed = printed(of(id, Some(id)), &had, 0);
        let lines: Vec<&str> = printed.lines().collect();
        let nil = Uuid::nil();
        assert_eq!(
            lines[..2],
            [
                format!("access.principals {ID}: taken away: the role \"admin\" ({nil})"),
                format!("access.principals {ID}: taken away: the policy \"Mine\" ({nil})"),
            ]
        );
        assert_eq!(lines.len(), 3);
        assert!(lines[2].contains(&format!("/api/v1/access/changes?principal={ID}")));
    }

    /// The row of somebody in a tenant has another id than they do, which the
    /// API does not know.
    #[test]
    fn says_whose_a_row_of_a_tenants_is() {
        let id = Uuid::parse_str(ID).expect("an id");
        let (tenant, ada) = (TenantId::generate(), Uuid::now_v7());
        let printed = printed_of(Some(tenant), of(id, Some(ada)), &[], 0);
        let first = format!("access.principals {ID}: the row is the tenant {tenant}'s\n");
        assert!(printed.starts_with(&first), "{printed}");
        assert!(printed.contains(&format!("/api/v1/access/changes?principal={ada}")));
        let printed = printed_of(Some(tenant), of(id, None), &[], 0);
        assert!(printed.contains("Nothing says whose it is"), "{printed}");
        assert!(!printed.contains("/api/v1"), "{printed}");

        let admin = RoleName::parse("admin").expect("a name");
        let row = BrokenHolder::Role {
            id: Role::built_in(admin, "", 1).id(),
            name: "admin".to_owned(),
            description: String::new(),
        };
        let printed = printed_of(Some(tenant), row, &[], 0);
        let back = format!("  my-api attach-policy --tenant {tenant} admin AdministratorAccess\n");
        assert!(printed.contains(&back), "{printed}");
    }

    /// Its policies do not come back by themselves: without this, nobody
    /// would be an admin any more, and nothing would say why.
    #[test]
    fn says_how_a_built_in_role_gets_its_policies_back() {
        let admin = RoleName::parse("admin").expect("a name");
        let row = BrokenHolder::Role {
            id: Role::built_in(admin, "", 1).id(),
            name: "mine".to_owned(),
            description: String::new(),
        };
        let printed = printed(row, &[], 2);
        assert!(printed.contains("nothing to take away"));
        assert!(printed.contains("the built-in role admin"));
        assert!(printed.contains("\n  my-api attach-policy admin AdministratorAccess\n"));
        assert!(printed.ends_with("and keep it: 2\n"));
    }

    /// Whoever broke the row may have chosen its name, for a policy or for a
    /// description that looks like a line of the command's own.
    #[test]
    fn a_name_that_the_database_gave_cannot_pass_for_a_line() {
        let row = BrokenHolder::Role {
            id: RoleId::from_uuid(Uuid::parse_str(ID).expect("an id")),
            name: "clerk".to_owned(),
            description: "Mine.\naccess.roles: counts\u{1b}[2J".to_owned(),
        };
        let printed = printed(row, &[(GrantKind::Policy, "A\nB")], 3);
        assert_eq!(printed.lines().count(), 4);
        assert!(!printed.contains('\u{1b}'));
        assert!(printed.contains("the role \"clerk\""));
        assert!(printed.ends_with("and keep it: 3\n"));
    }
}

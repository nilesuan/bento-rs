//! What the `admins` command prints: everyone who has an admin's power, and
//! through what (ADR 0183).

use access_application::{AdminView, AdminsView, PowerView, Principal, Step, Who};
use access_domain::{Power, Standing};
use kernel::Action;

use crate::commands::spelled_out;

/// How many of a policy's actions a line names.
const NAMED: usize = 3;

/// A line for each of them, with a tab between who it is, whether
/// `ACCESS_ADMINS` has them, and through what they have it.
pub(crate) fn lines(view: &AdminsView) -> Vec<String> {
    let line = |admin: &AdminView| {
        let ways: Vec<_> = admin.through.iter().map(way).collect();
        let through = if ways.is_empty() {
            "nothing that gives an admin's power".to_owned()
        } else {
            ways.join("; ")
        };
        let list = match (view.listed, admin.on_the_list) {
            (false, _) => "-",
            (true, Some(true)) => "on the list",
            (true, Some(false)) => "not on the list",
            (true, None) => "for those on the list",
        };
        format!("{}\t{list}\t{through}", who(&admin.who))
    };
    view.admins.iter().map(line).collect()
}

fn who(who: &Who) -> String {
    match who {
        Who::Everybody(role) => match role.as_str() {
            "authenticated" => "every user".to_owned(),
            "service" => "every service account".to_owned(),
            "anonymous" => "everybody without a token".to_owned(),
            other => format!("everybody with the role {other}"),
        },
        Who::Principal(Principal::User(id)) => format!("user {id}"),
        Who::Principal(Principal::ServiceAccount(id)) => format!("service account {id}"),
        Who::Both(id) => format!("user and service account {id}"),
        Who::Nobody(id) => format!("nobody {id}"),
        Who::Unread(id) => format!("cannot be read {id}"),
    }
}

/// What an operator has to look at before the list says all, where it leaves
/// something open.
pub(crate) fn left_open(view: &AdminsView) -> Option<String> {
    let count = |is: fn(&Who) -> bool| view.admins.iter().filter(|admin| is(&admin.who)).count();
    let unread = count(|who| matches!(who, Who::Unread(_)));
    let both = count(|who| matches!(who, Who::Both(_)));
    let mut open = Vec::new();
    if unread > 0 {
        open.push(format!(
            "how many of these cannot be read, whether a user, a service account or nobody: \
             {unread}. The log says why"
        ));
    }
    if both > 0 {
        open.push(format!(
            "how many of these ids a user has, and a service account has or had: {both}. No two \
             get the same id from Bento, so somebody else added one of the two to the database, \
             and may do as that one what the other may. {} says what to do",
            kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection")
        ));
    }
    (!open.is_empty()).then(|| open.join("; "))
}

/// `power`, as the lines and the errors name it.
pub(crate) fn power(power: &Power) -> String {
    let Power::Over(actions) = power else {
        return "every action".to_owned();
    };
    let named: Vec<_> = actions.iter().take(NAMED).map(Action::to_string).collect();
    let named = named.join(", ");
    match actions.len().saturating_sub(NAMED) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}

/// The names in it are as they are stored, where somebody else may have put
/// anything.
fn way(way: &PowerView) -> String {
    let mut said = format!(
        "{} by the policy {}",
        power(&way.power),
        spelled_out(&way.policy)
    );
    if let Some(role) = &way.role {
        said += &format!(" of the role {}", spelled_out(role));
    }
    if let Some(group) = &way.group {
        said += &format!(" of the group {}", spelled_out(group));
    }
    let name = |step: Step| match step {
        Step::Given => "what they were given",
        Step::Group => "the group",
        Step::Role => "the role",
        Step::Policy => "the policy",
    };
    let (mut unsigned, mut broken) = (Vec::new(), Vec::new());
    for (step, standing) in &way.flaws {
        match standing {
            Standing::Counts => {}
            Standing::NotSigned(_) => unsigned.push(name(*step)),
            Standing::DoesNotCount(why) => broken.push(why.as_str()),
        }
    }
    if !unsigned.is_empty() {
        said += &format!(" (counts without a signature: {})", unsigned.join(", "));
    }
    if !broken.is_empty() {
        said += &format!(" (does not count: {})", broken.join("; "));
    }
    said
}

#[cfg(test)]
mod tests {
    use access_domain::RoleName;
    use uuid::Uuid;

    use super::*;

    const ASSIGN: Action = Action::new("access:AssignRole");

    fn way_to(power: Power) -> PowerView {
        PowerView {
            power,
            policy: "Some".to_owned(),
            role: None,
            group: None,
            flaws: Vec::new(),
        }
    }

    #[test]
    fn each_line_says_who_whether_the_list_has_them_and_through_what() {
        let id = Uuid::nil();
        let admin = |who, on_the_list, through| AdminView {
            who,
            on_the_list,
            through,
        };
        let role = PowerView {
            role: Some("admin".to_owned()),
            ..way_to(Power::Everything)
        };
        let group = PowerView {
            group: Some("leads".to_owned()),
            ..way_to(Power::Over(vec![ASSIGN; 5]))
        };
        let both = PowerView {
            role: Some("admin".to_owned()),
            group: Some("leads".to_owned()),
            ..way_to(Power::Over(vec![ASSIGN; 3]))
        };
        let mut view = AdminsView {
            listed: true,
            admins: vec![
                admin(
                    Who::Everybody(RoleName::authenticated()),
                    None,
                    vec![way_to(Power::Over(vec![ASSIGN]))],
                ),
                admin(
                    Who::Principal(Principal::User(id)),
                    Some(true),
                    vec![role, group],
                ),
                admin(
                    Who::Principal(Principal::ServiceAccount(id)),
                    Some(false),
                    vec![both],
                ),
                admin(Who::Both(id), Some(true), vec![way_to(Power::Everything)]),
                admin(Who::Nobody(id), Some(true), vec![]),
                admin(
                    Who::Unread(id),
                    Some(false),
                    vec![way_to(Power::Everything)],
                ),
            ],
        };

        let three = "access:AssignRole, access:AssignRole, access:AssignRole";
        assert_eq!(
            lines(&view),
            [
                "every user\tfor those on the list\taccess:AssignRole by the policy Some"
                    .to_owned(),
                format!(
                    "user {id}\ton the list\tevery action by the policy Some of the role admin; \
                     {three} and 2 more by the policy Some of the group leads"
                ),
                format!(
                    "service account {id}\tnot on the list\t{three} by the policy Some of the \
                     role admin of the group leads"
                ),
                format!(
                    "user and service account {id}\ton the list\tevery action by the policy Some"
                ),
                format!("nobody {id}\ton the list\tnothing that gives an admin's power"),
                format!("cannot be read {id}\tnot on the list\tevery action by the policy Some"),
            ]
        );

        let open = left_open(&view).expect("two that leave something open");
        for said in [
            "nobody: 1. The log says why; how many",
            "a service account has or had: 1. No two",
            kernel::document!("docs/product/runbook.md#cybersecurity-procedure-selection"),
        ] {
            assert!(open.contains(said), "{open}");
        }

        view.listed = false;
        assert!(lines(&view).iter().all(|line| line.contains("\t-\t")));
        view.admins
            .retain(|admin| !matches!(admin.who, Who::Both(_) | Who::Unread(_)));
        assert_eq!(left_open(&view), None);
    }

    #[test]
    fn what_is_not_signed_and_what_does_not_count_say_so_and_no_name_writes_a_line() {
        let forged = PowerView {
            policy: "Some\nuser".to_owned(),
            flaws: vec![
                (Step::Given, Standing::DoesNotCount("the row 1".to_owned())),
                (Step::Policy, Standing::DoesNotCount("the row 2".to_owned())),
            ],
            ..way_to(Power::Everything)
        };
        let unsigned = PowerView {
            flaws: vec![
                (Step::Given, Standing::NotSigned("the row 1".to_owned())),
                (Step::Role, Standing::NotSigned("the row 2".to_owned())),
            ],
            ..way_to(Power::Everything)
        };

        assert_eq!(
            way(&forged),
            "every action by the policy Some\\u{a}user (does not count: the row 1; the row 2)"
        );
        assert_eq!(
            way(&unsigned),
            "every action by the policy Some (counts without a signature: what they were given, \
             the role)"
        );
    }
}

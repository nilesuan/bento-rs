use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use access_domain::{
    Admins, Holds, KnownPrincipals, Power, Powers, Principal, RoleName, Standing, Stored,
    StoredGrants,
};
use kernel::AppError;
use uuid::Uuid;

/// Lists everyone who may do everything, or change who may do what, and
/// through which policies (ADR 0183): each user and service account once, and
/// everybody, for what the roles give that nobody is given. Where the
/// settings list who may be an admin, it says who of them is on the list, and
/// which ids on it hold nothing.
///
/// It tells what is stored, whether it counts or not, and rather too much
/// than too little: what a policy denies, and the conditions that it sets,
/// may leave somebody less than it says. Several reads make it, so what
/// changes while it runs may be missing.
///
/// Only the system asks, for an operator (ADR 0033).
#[derive(Clone)]
pub struct ListAdmins {
    stored: Arc<dyn StoredGrants>,
    principals: Arc<dyn KnownPrincipals>,
    powers: Powers,
    admins: Option<Arc<Admins>>,
    /// What everybody holds without being given it.
    everybodys: Vec<RoleName>,
}

/// How many users and service accounts it looks up at once.
const BATCH: usize = 500;

/// Who has an admin's power.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AdminsView {
    /// Whether the settings list who may be an admin.
    pub listed: bool,
    /// Everybody first, by role, then those who have a power and after them
    /// those who are on the list and have none, each by id.
    pub admins: Vec<AdminView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminView {
    pub who: Who,
    /// Whether the list of the settings has them. None for everybody, and
    /// without a list.
    pub on_the_list: Option<bool>,
    /// What gives it to them. Nothing for an id that is only on the list.
    pub through: Vec<PowerView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Who {
    /// Everybody who holds this role without being given it.
    Everybody(RoleName),
    Principal(Principal),
    /// A user has this id, and a service account has it or ever had it. No
    /// two get the same from Bento, so somebody else added one of them to the
    /// database, and may do as that one what was given to the other.
    Both(Uuid),
    /// No user or service account has this id.
    Nobody(Uuid),
    /// Whether one has this id cannot be read. The log says why.
    Unread(Uuid),
}

/// A policy that gives an admin's power, and how somebody comes to have it.
/// Names are as they are stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PowerView {
    pub power: Power,
    pub policy: String,
    /// The role that has the policy.
    pub role: Option<String>,
    /// The group that has the role or the policy.
    pub group: Option<String>,
    /// What on the way to it does not count, or counts without a signature
    /// that fits, and why.
    pub flaws: Vec<(Step, Standing)>,
}

/// What is stored on the way from somebody to a policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// What the user or service account was given itself.
    Given,
    Group,
    Role,
    Policy,
}

impl PowerView {
    fn then(mut self, step: Step, standing: &Standing) -> Self {
        if *standing != Standing::Counts {
            self.flaws.insert(0, (step, standing.clone()));
        }
        self
    }
}

impl ListAdmins {
    pub fn new(
        stored: Arc<dyn StoredGrants>,
        principals: Arc<dyn KnownPrincipals>,
        powers: Powers,
        admins: Option<Arc<Admins>>,
    ) -> Self {
        Self {
            stored,
            principals,
            powers,
            admins,
            everybodys: vec![
                RoleName::authenticated(),
                RoleName::service(),
                RoleName::anonymous(),
            ],
        }
    }

    /// The same, for a tenant: whoever has an admin's power over what is that
    /// tenant's, when the task works for it. The list of the settings is about
    /// the deployment's admins alone, and nobody is in a tenant without a token
    /// (ADR 0221).
    #[must_use]
    pub fn of_a_tenant(&self) -> Self {
        Self {
            admins: None,
            everybodys: vec![RoleName::authenticated(), RoleName::service()],
            ..self.clone()
        }
    }

    /// Adds them to `view`, which has those that were found also where this
    /// fails or is stopped half way. Whoever cannot be looked up is there all
    /// the same, as [`Who::Unread`].
    pub async fn execute(&self, view: &mut AdminsView) -> Result<(), AppError> {
        view.listed = self.admins.is_some();
        let ways = Ways::of(&self.stored.all().await?, &self.powers);
        let ids = |ways: &BTreeMap<Uuid, Vec<PowerView>>| ways.keys().copied().collect::<Vec<_>>();
        let holders = self
            .stored
            .holders(&ids(&ways.roles), &ids(&ways.groups), &ids(&ways.policies))
            .await?;
        view.admins
            .extend(self.everybodys.iter().filter_map(|role| {
                let through = ways.of_everybody(role)?;
                Some(AdminView {
                    who: Who::Everybody(role.clone()),
                    on_the_list: None,
                    through,
                })
            }));
        for holders in holders.chunks(BATCH) {
            let through = holders.iter().map(|holder| (holder.id, ways.from(holder)));
            view.admins.extend(self.look_up(through.collect()).await);
        }
        let shown: BTreeSet<Uuid> = holders.iter().map(|holder| holder.id).collect();
        let listed = self.admins.iter().flat_map(|admins| admins.ids());
        let idle: Vec<Uuid> = listed.filter(|id| !shown.contains(id)).collect();
        for ids in idle.chunks(BATCH) {
            let through = ids.iter().map(|id| (*id, Vec::new()));
            view.admins.extend(self.look_up(through.collect()).await);
        }
        Ok(())
    }

    /// Who each of `holders` is, in their order. Where not all can be looked
    /// up, it looks up each half of them, and so on: so one that cannot be
    /// read hides nobody else, and costs few more reads.
    async fn look_up(&self, holders: Vec<(Uuid, Vec<PowerView>)>) -> Vec<AdminView> {
        let ids: Vec<Uuid> = holders.iter().map(|(id, _)| *id).collect();
        let mut known: BTreeMap<Uuid, Who> = BTreeMap::new();
        let mut unread = BTreeSet::new();
        let mut parts = vec![ids.as_slice()];
        while let Some(part) = parts.pop() {
            match (self.principals.find_all(part).await, part) {
                (Ok(found), _) => {
                    for one in found {
                        let is = Who::Principal(one);
                        let who = known.entry(one.id()).or_insert_with(|| is.clone());
                        if *who != is {
                            *who = Who::Both(one.id());
                        }
                    }
                }
                (Err(error), [id]) => {
                    tracing::error!(
                        principal = %id,
                        error = std::error::Error::source(&error).unwrap_or(&error),
                        details = ?error,
                        "someone who has an admin's power, or is listed as one who may, cannot \
                         be looked up"
                    );
                    unread.insert(*id);
                }
                (Err(_), part) => {
                    let (first, second) = part.split_at(part.len() / 2);
                    parts.extend([second, first]);
                }
            }
        }
        let each = holders.into_iter().map(|(id, through)| AdminView {
            who: match known.get(&id) {
                Some(who) => who.clone(),
                None if unread.contains(&id) => Who::Unread(id),
                None => Who::Nobody(id),
            },
            on_the_list: self.admins.as_ref().map(|admins| admins.lists(id)),
            through,
        });
        each.collect()
    }
}

/// The ways to an admin's power that each policy, role and group is, by its
/// id: none that gives nothing of it.
struct Ways {
    policies: BTreeMap<Uuid, Vec<PowerView>>,
    roles: BTreeMap<Uuid, Vec<PowerView>>,
    groups: BTreeMap<Uuid, Vec<PowerView>>,
    role_names: BTreeMap<String, Uuid>,
}

impl Ways {
    fn of(stored: &Stored, powers: &Powers) -> Self {
        let policies = stored.policies.iter().filter_map(|policy| {
            let power = powers.of(policy.document.as_ref()?)?;
            let way = PowerView {
                power,
                policy: policy.name.clone(),
                role: None,
                group: None,
                flaws: Vec::new(),
            };
            Some((policy.id, vec![way.then(Step::Policy, &policy.standing)]))
        });
        let mut ways = Self {
            policies: policies.collect(),
            roles: BTreeMap::new(),
            groups: BTreeMap::new(),
            role_names: BTreeMap::new(),
        };
        for role in &stored.roles {
            let through = ways.held(role).map(|way| PowerView {
                role: Some(role.name.clone()),
                ..way.clone().then(Step::Role, &role.standing)
            });
            let through: Vec<_> = through.collect();
            if !through.is_empty() {
                ways.roles.insert(role.id, through);
            }
            ways.role_names.insert(role.name.clone(), role.id);
        }
        for group in &stored.groups {
            let through = ways.held(group).map(|way| PowerView {
                group: Some(group.name.clone()),
                ..way.clone().then(Step::Group, &group.standing)
            });
            let through: Vec<_> = through.collect();
            if !through.is_empty() {
                ways.groups.insert(group.id, through);
            }
        }
        ways
    }

    /// The ways that what `holds` was given is: its own policies first, then
    /// its roles', then its groups'.
    fn held(&self, holds: &Holds) -> impl Iterator<Item = &PowerView> {
        let policies = holds.policies.iter().filter_map(|id| self.policies.get(id));
        let roles = holds.roles.iter().filter_map(|id| self.roles.get(id));
        let groups = holds.groups.iter().filter_map(|id| self.groups.get(id));
        policies.chain(roles).chain(groups).flatten()
    }

    fn from(&self, holder: &Holds) -> Vec<PowerView> {
        let ways = self.held(holder).cloned();
        in_order(ways.map(|way| way.then(Step::Given, &holder.standing)))
    }

    /// The ways that everybody has who holds `role` without being given it.
    fn of_everybody(&self, role: &RoleName) -> Option<Vec<PowerView>> {
        let id = self.role_names.get(role.as_str())?;
        Some(in_order(self.roles.get(id)?.iter().cloned()))
    }
}

/// In the same order each time, whatever the ids are.
fn in_order(ways: impl Iterator<Item = PowerView>) -> Vec<PowerView> {
    let mut ways: Vec<_> = ways.collect();
    ways.sort_by(|a, b| {
        let key = |way: &PowerView| (way.group.clone(), way.role.clone(), way.policy.clone());
        key(a).cmp(&key(b))
    });
    ways
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, poll_fn},
        pin::pin,
        sync::atomic::{AtomicUsize, Ordering},
        task::Poll,
    };

    use access_domain::authorization::{ASSIGN_ROLE, ATTACH_USER_POLICY, LIST_ROLES, REVOKE_ROLE};
    use async_trait::async_trait;
    use kernel::Actor;
    use serde_json::json;

    use super::*;
    use crate::testing::Harness;

    fn id(actor: &Actor) -> Uuid {
        actor.principal_id().unwrap()
    }

    async fn view(harness: &Harness) -> AdminsView {
        let mut view = AdminsView::default();
        let listed = harness.use_cases.list_admins.execute(&mut view).await;
        listed.expect("the list");
        view
    }

    /// Who has a power, whether they are on the list, and by which policy,
    /// role and group.
    async fn admins(harness: &Harness) -> Vec<(Who, Option<bool>, Vec<String>)> {
        let view = view(harness).await;
        let each = view.admins.into_iter().map(|admin| {
            let through = admin.through.into_iter().map(|way| {
                assert_eq!(way.flaws, [], "in memory, everything counts");
                let names = [Some(way.policy), way.role, way.group];
                names.into_iter().flatten().collect::<Vec<_>>().join(" ")
            });
            (admin.who, admin.on_the_list, through.collect())
        });
        each.collect()
    }

    #[tokio::test]
    async fn each_admin_is_listed_once_with_every_way_that_makes_them_one() {
        let harness = Harness::new().await;
        let helpers = json!({ "Statement": {
            "Effect": "Allow",
            "Action": ["access:AssignRole", "access:RevokeRole", "access:ListRoles"],
            "Resource": "urn:bento::access:role/support",
        } });
        harness.put_policy("Helpers", helpers).await;
        let harmless = json!({ "Statement": { "Effect": "Allow", "Action": "access:List*", "Resource": "*" } });
        harness.put_policy("Harmless", harmless).await;
        harness.group("leads", &["admin"], &["Helpers"]).await;
        harness.group("readers", &["support"], &["Harmless"]).await;
        let ada = harness.member_of(&["leads"]).await;
        harness.attach_to_user(&ada, "AdministratorAccess").await;
        let robot = harness.service_account_with(&["admin"]).await;
        let reader = harness.member_of(&["readers"]).await;
        harness.attach_to_user(&reader, "Harmless").await;

        let view = view(&harness).await;

        assert!(!view.listed);
        let powers: Vec<_> = view.admins[0]
            .through
            .iter()
            .map(|way| &way.power)
            .collect();
        assert_eq!(
            powers,
            [
                &Power::Everything,
                &Power::Over(vec![ASSIGN_ROLE, REVOKE_ROLE]),
                &Power::Everything,
            ],
            "and not {LIST_ROLES}"
        );
        assert_eq!(
            admins(&harness).await,
            [
                (
                    Who::Principal(Principal::User(id(&ada))),
                    None,
                    vec![
                        "AdministratorAccess".to_owned(),
                        "Helpers leads".to_owned(),
                        "AdministratorAccess admin leads".to_owned(),
                    ],
                ),
                (
                    Who::Principal(Principal::ServiceAccount(id(&robot))),
                    None,
                    vec!["AdministratorAccess admin".to_owned()],
                ),
            ],
            "by id, and nobody whose policies change nothing"
        );
    }

    #[tokio::test]
    async fn what_everybody_has_is_said_once_for_all() {
        let harness = Harness::new().await;
        // Their own account, which for this action is no less than all.
        let own = json!({ "Statement": {
            "Effect": "Allow",
            "Action": "access:AttachUserPolicy",
            "Resource": "urn:bento::users:user/${principal:Id}",
        } });
        harness.put_policy("Own", own).await;
        for role in ["authenticated", "anonymous"] {
            harness
                .use_cases
                .attach_role_policy
                .execute(&Actor::system(), role, "Own")
                .await
                .unwrap();
        }
        harness.user_with(&[]).await;

        let view = view(&harness).await;

        let everybody: Vec<_> = view.admins.iter().map(|admin| admin.who.clone()).collect();
        assert_eq!(
            everybody,
            [RoleName::authenticated(), RoleName::anonymous()].map(Who::Everybody)
        );
        assert!(view.admins.iter().all(|admin| {
            admin.on_the_list.is_none()
                && matches!(&admin.through[..], [way] if way.policy == "Own"
                    && way.power == Power::Over(vec![ATTACH_USER_POLICY]))
        }));
    }

    #[tokio::test]
    async fn the_list_is_held_against_who_is_an_admin_and_whoever_holds_nothing_comes_last() {
        let harness = Harness::new().await;
        let ada = harness.user_with(&["admin"]).await;
        let idle = harness.user_with(&["support"]).await;
        let bob = harness.user_with(&["admin"]).await;
        let gone = Actor::user(Uuid::nil());
        let listing = harness.with_admins(&[&ada, &idle, &gone]).await;
        let everything = || vec!["AdministratorAccess admin".to_owned()];

        let listed = view(&listing).await;

        assert!(listed.listed);
        assert_eq!(
            admins(&listing).await,
            [
                (
                    Who::Principal(Principal::User(id(&ada))),
                    Some(true),
                    everything()
                ),
                (
                    Who::Principal(Principal::User(id(&bob))),
                    Some(false),
                    everything()
                ),
                (Who::Nobody(Uuid::nil()), Some(true), vec![]),
                (
                    Who::Principal(Principal::User(id(&idle))),
                    Some(true),
                    vec![]
                ),
            ]
        );
    }

    /// Whoever can write to the users' table adds one there with the id of a
    /// service account, and may then do, signed in as that user, what the
    /// service account may.
    #[tokio::test]
    async fn an_id_that_a_user_and_a_service_account_have_is_marked() {
        let harness = Harness::new().await;
        let robot = harness.service_account_with(&["admin"]).await;
        let honest = harness.service_account_with(&["admin"]).await;
        harness.user_with_the_id_of(&robot);

        let found = admins(&harness).await;

        let who: Vec<Who> = found.into_iter().map(|(who, ..)| who).collect();
        assert_eq!(
            who,
            [
                Who::Both(id(&robot)),
                Who::Principal(Principal::ServiceAccount(id(&honest))),
            ]
        );
    }

    /// Says that every id is a user's, for so many calls, and then nothing
    /// any more. It fails for those that it cannot read.
    struct Users {
        unread: Vec<Uuid>,
        calls: AtomicUsize,
        answers: usize,
    }

    impl Users {
        fn new(unread: Vec<Uuid>, answers: usize) -> Arc<Self> {
            Arc::new(Self {
                unread,
                calls: AtomicUsize::new(0),
                answers,
            })
        }
    }

    #[async_trait]
    impl KnownPrincipals for Users {
        async fn find(&self, _: Uuid) -> Result<Option<Principal>, AppError> {
            Err(AppError::internal("one by one takes too long"))
        }

        async fn find_all(&self, ids: &[Uuid]) -> Result<Vec<Principal>, AppError> {
            if self.calls.fetch_add(1, Ordering::Relaxed) >= self.answers {
                pending::<()>().await;
            }
            if ids.iter().any(|id| self.unread.contains(id)) {
                return Err(AppError::internal("infinity is no time"));
            }
            Ok(ids.iter().copied().map(Principal::User).collect())
        }
    }

    /// The ids of `count` admins, in order.
    async fn admins_of(harness: &Harness, count: usize) -> Vec<Uuid> {
        let mut admins = Vec::new();
        for _ in 0..count {
            admins.push(id(&harness.user_with(&["admin"]).await));
        }
        admins.sort();
        admins
    }

    #[tokio::test]
    async fn whoever_cannot_be_read_is_listed_too_and_hides_nobody() {
        let harness = Harness::new().await;
        let admins = admins_of(&harness, 2 * BATCH + 1).await;
        let unread = vec![admins[1], admins[2 * BATCH]];
        let users = Users::new(unread.clone(), usize::MAX);

        let mut view = AdminsView::default();
        let list = harness.list_admins_of(users.clone());
        list.execute(&mut view).await.expect("the others are found");

        let who = admins.iter().map(|id| match unread.contains(id) {
            true => Who::Unread(*id),
            false => Who::Principal(Principal::User(*id)),
        });
        let found: Vec<_> = view.admins.iter().map(|admin| admin.who.clone()).collect();
        assert_eq!(found, who.collect::<Vec<_>>());
        assert!(view.admins.iter().all(|admin| admin.through.len() == 1));
        let calls = users.calls.load(Ordering::Relaxed);
        assert!(calls < 25, "{calls} calls for {} ids", admins.len());
    }

    #[tokio::test]
    async fn whom_it_found_before_it_is_stopped_is_there() {
        let harness = Harness::new().await;
        let admins = admins_of(&harness, BATCH + 1).await;
        let users = Users::new(Vec::new(), 1);

        let mut view = AdminsView::default();
        {
            let list = harness.list_admins_of(users);
            let mut listing = pin!(list.execute(&mut view));
            let once = poll_fn(|cx| Poll::Ready(listing.as_mut().poll(cx))).await;
            assert!(once.is_pending(), "nothing answers any more");
        }

        let found = view.admins.iter().map(|admin| admin.who.clone());
        let users = admins[..BATCH].iter().copied().map(Principal::User);
        let users = users.map(Who::Principal);
        assert_eq!(found.collect::<Vec<_>>(), users.collect::<Vec<_>>());
    }
}

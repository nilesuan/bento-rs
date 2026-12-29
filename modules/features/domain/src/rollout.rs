use std::collections::BTreeSet;

use kernel::{Actor, Feature, Timestamp};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::FeatureError;

/// Who a feature is on for. It is on for a caller when any part of its
/// rollout includes them. The default includes no one: that is the state
/// of every feature until an admin turns it on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rollout {
    everyone: bool,
    percent: u8,
    users: BTreeSet<Uuid>,
}

impl Rollout {
    /// The most users a rollout can name. Past that, use a percentage.
    pub const MAX_USERS: usize = 1_000;

    /// - `everyone`: every caller, signed in or not, and the system.
    /// - `percent`: that share of signed-in users, from 0 to 100, picked by
    ///   [`bucket`], so that raising it only adds users.
    /// - `users`: these signed-in users, whatever the percentage.
    pub fn new(
        everyone: bool,
        percent: u8,
        users: impl IntoIterator<Item = Uuid>,
    ) -> Result<Self, FeatureError> {
        if percent > 100 {
            return Err(FeatureError::InvalidPercent);
        }
        let users: BTreeSet<Uuid> = users.into_iter().collect();
        if users.len() > Self::MAX_USERS {
            return Err(FeatureError::TooManyUsers);
        }
        Ok(Self {
            everyone,
            percent,
            users,
        })
    }

    /// On for no one.
    pub fn off() -> Self {
        Self::default()
    }

    pub fn everyone(&self) -> bool {
        self.everyone
    }

    pub fn percent(&self) -> u8 {
        self.percent
    }

    pub fn users(&self) -> &BTreeSet<Uuid> {
        &self.users
    }

    /// The same rollout without `user` among its named users, as when that
    /// user is deleted.
    #[must_use]
    pub fn without(&self, user: Uuid) -> Self {
        let mut users = self.users.clone();
        users.remove(&user);
        Self {
            users,
            ..self.clone()
        }
    }

    /// Fails if `feature` may not have this rollout: one that is on for
    /// everyone or for no one takes neither a share of users nor named ones,
    /// nor beside `everyone`, where they would count for nothing.
    pub fn check_for(&self, feature: Feature) -> Result<(), FeatureError> {
        if feature.is_all_or_nothing() && self.names_some_users() {
            return Err(FeatureError::AllOrNothing);
        }
        Ok(())
    }

    /// Whether `feature` is on for `actor`. Only `everyone` includes callers
    /// who are not signed in, service accounts and the system: they have no
    /// user id. Nothing else counts for a feature that is on for everyone or
    /// for no one: a rollout to some users, set before its module said so, is
    /// off.
    pub fn includes(&self, feature: Feature, actor: &Actor) -> bool {
        if self.everyone || feature.is_all_or_nothing() {
            return self.everyone;
        }
        actor.user_id().is_some_and(|user| {
            self.users.contains(&user) || bucket(feature.name(), user) < self.percent
        })
    }

    /// Whether `feature` is on for anyone at all.
    pub fn includes_anyone(&self, feature: Feature) -> bool {
        self.everyone || !feature.is_all_or_nothing() && self.names_some_users()
    }

    /// Whether it names users, or a share of them.
    fn names_some_users(&self) -> bool {
        self.percent > 0 || !self.users.is_empty()
    }
}

/// Where `user` falls in `feature`'s rollout, from 0 to 99: a rollout to
/// `n` percent includes the users below `n`. It never changes for a user
/// and a feature, so raising the percentage only adds users. It differs
/// between features, so the first 10% of one are not the first 10% of
/// every one.
///
/// It is the first 8 bytes of the SHA-256 of `<feature>/<user id>`, read
/// as a big-endian number, modulo 100, so that any other program can work
/// it out too. Changing it would reshuffle every rollout.
pub fn bucket(feature: &str, user: Uuid) -> u8 {
    let digest = Sha256::digest(format!("{feature}/{user}").as_bytes());
    let first = digest
        .first_chunk()
        .expect("a SHA-256 digest is 32 bytes long");
    u8::try_from(u64::from_be_bytes(*first) % 100).expect("a number below 100 fits in a u8")
}

/// A feature's rollout, as an admin last set it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureState {
    /// The feature's name: `orders:Reorder`.
    pub name: String,
    pub rollout: Rollout,
    pub updated_at: Timestamp,
    /// Who set it: a user's or a service account's id; `None` for the
    /// system.
    pub updated_by: Option<Uuid>,
}

#[cfg(test)]
mod tests {
    use super::*;

    const FEATURE: Feature = Feature::new("orders:Reorder", "Place an order again.");
    const THUMBNAILS: Feature = Feature::new("files:Thumbnails", "Thumbnails of images.");

    fn users(count: u128) -> impl Iterator<Item = Uuid> {
        (1..=count).map(Uuid::from_u128)
    }

    fn included(rollout: &Rollout, feature: Feature) -> BTreeSet<Uuid> {
        users(10_000)
            .filter(|user| rollout.includes(feature, &Actor::user(*user)))
            .collect()
    }

    #[test]
    fn a_rollout_includes_no_one_by_default() {
        let off = Rollout::default();

        assert!(!off.includes_anyone(FEATURE));
        assert_eq!(off, Rollout::off());
        for caller in [
            Actor::user(Uuid::now_v7()),
            Actor::service_account(Uuid::now_v7()),
            Actor::anonymous(),
            Actor::system(),
        ] {
            assert!(!off.includes(FEATURE, &caller));
        }
    }

    #[test]
    fn a_rollout_without_a_user_keeps_the_rest() {
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());
        let rollout = Rollout::new(false, 10, [ada, bob]).unwrap();

        let without = rollout.without(ada);

        assert_eq!(without, Rollout::new(false, 10, [bob]).unwrap());
        assert_eq!(without.without(ada), without, "once is enough");
    }

    #[test]
    fn everyone_includes_every_caller() {
        let everyone = Rollout::new(true, 0, []).unwrap();

        assert!(everyone.includes_anyone(FEATURE));
        for caller in [
            Actor::user(Uuid::now_v7()),
            Actor::service_account(Uuid::now_v7()),
            Actor::anonymous(),
            Actor::system(),
        ] {
            assert!(everyone.includes(FEATURE, &caller));
        }
    }

    #[test]
    fn named_users_and_percentages_include_signed_in_users_only() {
        let (ada, robot) = (Uuid::now_v7(), Uuid::now_v7());
        let named = Rollout::new(false, 0, [ada, robot]).unwrap();
        let all_users = Rollout::new(false, 100, []).unwrap();

        assert!(named.includes(FEATURE, &Actor::user(ada)));
        assert!(!named.includes(FEATURE, &Actor::user(Uuid::now_v7())));
        assert!(all_users.includes(FEATURE, &Actor::user(Uuid::now_v7())));
        for rollout in [named, all_users] {
            assert!(rollout.includes_anyone(FEATURE));
            assert!(!rollout.includes(FEATURE, &Actor::anonymous()));
            assert!(!rollout.includes(FEATURE, &Actor::system()));
            assert!(
                !rollout.includes(FEATURE, &Actor::service_account(robot)),
                "a service account is not a user, even when its id is named"
            );
        }
    }

    #[test]
    fn a_feature_that_is_all_or_nothing_takes_no_rollout_to_some_users() {
        const SLACK: Feature =
            Feature::new("notifications:Slack", "Send alerts to Slack.").all_or_nothing();
        let ada = Uuid::now_v7();

        for (everyone, percent, users) in [
            (false, 1, vec![]),
            (false, 100, vec![]),
            (false, 0, vec![ada]),
            (true, 100, vec![ada]),
        ] {
            let some = Rollout::new(everyone, percent, users).unwrap();
            assert_eq!(some.check_for(SLACK), Err(FeatureError::AllOrNothing));
            assert_eq!(some.check_for(FEATURE), Ok(()));
            // One that was stored before the module said so.
            assert_eq!(some.includes_anyone(SLACK), everyone, "{some:?}");
            for caller in [Actor::user(ada), Actor::system()] {
                assert_eq!(some.includes(SLACK, &caller), everyone, "{some:?}");
            }
        }
        for everyone in [true, false] {
            let all_or_none = Rollout::new(everyone, 0, []).unwrap();
            assert_eq!(all_or_none.check_for(SLACK), Ok(()));
            assert_eq!(all_or_none.includes(SLACK, &Actor::system()), everyone);
        }
    }

    #[test]
    fn a_percentage_includes_about_that_share_and_raising_it_only_adds_users() {
        let ten = included(&Rollout::new(false, 10, []).unwrap(), FEATURE);
        let twenty = included(&Rollout::new(false, 20, []).unwrap(), FEATURE);

        assert!((900..=1_100).contains(&ten.len()), "{}", ten.len());
        assert!((1_800..=2_200).contains(&twenty.len()), "{}", twenty.len());
        assert!(ten.is_subset(&twenty));
    }

    #[test]
    fn a_percentage_includes_the_buckets_below_it_and_no_other() {
        // `buckets_never_change` says that this user falls in bucket 85.
        let user = Actor::user(Uuid::from_u128(1));
        let share = |percent| Rollout::new(false, percent, []).unwrap();

        assert!(!share(85).includes(FEATURE, &user));
        assert!(share(86).includes(FEATURE, &user));
        // Off is off for every user, those in bucket 0 too.
        assert!(included(&share(0), FEATURE).is_empty());
        assert_eq!(included(&share(100), FEATURE).len(), 10_000);
    }

    #[test]
    fn each_feature_picks_its_own_users() {
        let ten = Rollout::new(false, 10, []).unwrap();

        let reorder = included(&ten, FEATURE);
        let thumbnails = included(&ten, THUMBNAILS);

        // Independent picks share about 10% of 10%: 100 of 10,000 users.
        let shared = reorder.intersection(&thumbnails).count();
        assert!((40..=200).contains(&shared), "{shared}");
    }

    #[test]
    fn buckets_never_change() {
        // From any SHA-256 tool: the first 8 bytes of
        // sha256("orders:Reorder/00000000-0000-0000-0000-000000000001"),
        // big-endian, modulo 100.
        assert_eq!(bucket("orders:Reorder", Uuid::from_u128(1)), 85);
        let user = Uuid::parse_str("0193d2a4-5a7b-7c3e-9f00-1234567890ab").unwrap();
        assert_eq!(bucket("orders:Reorder", user), 13);
        assert_eq!(bucket("files:Thumbnails", user), 53);
    }

    #[test]
    fn a_rollout_has_limits() {
        assert_eq!(
            Rollout::new(false, 101, []),
            Err(FeatureError::InvalidPercent)
        );
        assert_eq!(
            Rollout::new(false, 0, users(1_001)),
            Err(FeatureError::TooManyUsers)
        );
        let ada = Uuid::now_v7();
        let twice = Rollout::new(false, 0, [ada, ada]).unwrap();
        assert_eq!(twice.users().len(), 1);
        assert_eq!(
            Rollout::new(false, 100, users(1_000)).unwrap().percent(),
            100
        );
    }
}

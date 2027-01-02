use std::sync::Arc;

use access_domain::{
    EmptyHolder, GrantRepository, HolderId, TakenAway, authorization::CLEAR_GRANTS,
};
use kernel::{Actor, AppError, Change, Clock, TenantId};

/// Empties what a principal, a role or a group holds whose row does not count
/// (ADR 0182), and has it count again: until then its requests are refused,
/// and nobody can change it over the API. What belongs there is given back
/// over the API afterwards.
///
/// For an operator's command, which acts as the system, and nothing else: so
/// it asks nobody whether it may. One that counts is left alone, since the
/// API changes that, and asks who may.
#[derive(Clone)]
pub struct ClearGrants {
    grants: Arc<dyn GrantRepository>,
    clock: Arc<dyn Clock>,
}

/// What a holder is now, and what was taken away from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearedGrants {
    pub holder: EmptyHolder,
    pub taken_away: Vec<TakenAway>,
    /// How many have the role or the group, and keep it.
    pub held_by: u64,
}

impl ClearGrants {
    pub fn new(grants: Arc<dyn GrantRepository>, clock: Arc<dyn Clock>) -> Self {
        Self { grants, clock }
    }

    /// The tenant whose the row of `holder` is, for which
    /// [`execute`](Self::execute) has to work. None for the deployment.
    pub async fn tenant_of(&self, holder: HolderId) -> Result<Option<TenantId>, AppError> {
        self.grants.tenant_of(holder).await
    }

    pub async fn execute(&self, holder: HolderId) -> Result<ClearedGrants, AppError> {
        let holder = self.grants.find_broken(holder).await?.emptied()?;
        let system = Actor::system();
        let mut change = Change::new(&system, CLEAR_GRANTS, holder.urn(), self.clock.now());
        if let EmptyHolder::Principal { who: Some(who), .. } = holder {
            change = change.principal(who);
        }
        let emptied = self.grants.clear(&holder, &change).await?;
        change.trace();
        Ok(ClearedGrants {
            holder,
            taken_away: emptied.taken_away,
            held_by: emptied.held_by,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use access_domain::{BrokenHolder, Emptied, GrantKind, Role, RoleId, RoleName};
    use async_trait::async_trait;
    use kernel::{Author, SystemClock};
    use uuid::Uuid;

    use super::*;

    /// One that holds a single broken row.
    struct OneBroken {
        row: BrokenHolder,
        cleared: Mutex<Vec<(EmptyHolder, Change)>>,
    }

    #[async_trait]
    impl GrantRepository for OneBroken {
        async fn forget(&self, _: Uuid, _: &Change) -> Result<bool, AppError> {
            Err(AppError::internal("nobody is deleted here"))
        }

        async fn tenant_of(&self, _: HolderId) -> Result<Option<TenantId>, AppError> {
            Ok(None)
        }

        async fn find_broken(&self, _: HolderId) -> Result<BrokenHolder, AppError> {
            Ok(self.row.clone())
        }

        async fn clear(&self, holder: &EmptyHolder, change: &Change) -> Result<Emptied, AppError> {
            let cleared = (holder.clone(), change.clone());
            self.cleared.lock().expect("not poisoned").push(cleared);
            Ok(Emptied {
                taken_away: vec![TakenAway {
                    kind: GrantKind::Policy,
                    id: Uuid::nil(),
                    name: "Mine".to_owned(),
                }],
                held_by: 3,
            })
        }
    }

    async fn clear(row: BrokenHolder, id: HolderId) -> (ClearedGrants, Change) {
        let grants = Arc::new(OneBroken {
            row,
            cleared: Mutex::default(),
        });
        let use_case = ClearGrants::new(grants.clone(), Arc::new(SystemClock));
        let cleared = use_case.execute(id).await.expect("it is cleared");
        let mut kept = grants.cleared.lock().expect("not poisoned");
        let (holder, change) = kept.pop().expect("once");
        assert_eq!(cleared.holder, holder, "it says what was written");
        (cleared, change)
    }

    #[tokio::test]
    async fn the_system_empties_it_and_the_record_says_whose_it_was() {
        let (row, id) = (Uuid::now_v7(), Uuid::now_v7());
        for (who, named) in [(Some(id), id), (None, row)] {
            let broken = BrokenHolder::Principal { row, who };

            let (cleared, change) = clear(broken, HolderId::Principal(row)).await;

            assert_eq!((cleared.taken_away.len(), cleared.held_by), (1, 3));
            assert_eq!(change.by, Author::System);
            assert_eq!(change.action, "access:ClearGrants");
            let urn = format!("urn:bento::access:principal/{named}");
            assert_eq!(change.resource, urn);
            assert_eq!(change.principal, who);
        }
    }

    /// The database may call it something else by then.
    #[tokio::test]
    async fn a_built_in_role_is_recorded_by_the_name_that_it_has_in_the_code() {
        let admin = RoleName::parse("admin").expect("a name");
        let id: RoleId = Role::built_in(admin, "", 1).id();
        let row = BrokenHolder::Role {
            id,
            name: "support".to_owned(),
            description: String::new(),
        };

        let (_, change) = clear(row, HolderId::Role(id)).await;

        assert_eq!(change.resource, "urn:bento::access:role/admin");
        assert_eq!(change.principal, None);
    }
}

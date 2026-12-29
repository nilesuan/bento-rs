use features_domain::{FeatureState, Rollout};
use kernel::{Feature, Timestamp};
use uuid::Uuid;

/// A feature as use cases return it, with who it is on for: plain data,
/// safe to hand to any transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureView {
    pub name: String,
    pub description: String,
    /// Its flag stays, where that of any other goes once it is on for
    /// everyone.
    pub lasting: bool,
    /// It is on for everyone or for no one.
    pub all_or_nothing: bool,
    pub rollout: RolloutView,
    /// When its rollout was last set. `None` if it never was: it is off.
    pub updated_at: Option<Timestamp>,
    /// Who set it: `None` if no one has, or if the system did.
    pub updated_by: Option<Uuid>,
}

/// Who a feature is on for. All empty: no one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RolloutView {
    pub everyone: bool,
    pub percent: u8,
    /// In ascending order.
    pub users: Vec<Uuid>,
}

impl FeatureView {
    /// `feature` with its stored state; off if it has none, or one that
    /// counts for no one.
    pub(crate) fn new(feature: Feature, state: Option<&FeatureState>) -> Self {
        let rollout = state
            .map(|state| &state.rollout)
            .filter(|rollout| rollout.includes_anyone(feature));
        Self {
            name: feature.name().to_owned(),
            description: feature.description().to_owned(),
            lasting: feature.is_lasting(),
            all_or_nothing: feature.is_all_or_nothing(),
            rollout: rollout.map_or_else(RolloutView::default, RolloutView::from),
            updated_at: state.map(|state| state.updated_at),
            updated_by: state.and_then(|state| state.updated_by),
        }
    }
}

impl From<&Rollout> for RolloutView {
    fn from(rollout: &Rollout) -> Self {
        Self {
            everyone: rollout.everyone(),
            percent: rollout.percent(),
            users: rollout.users().iter().copied().collect(),
        }
    }
}

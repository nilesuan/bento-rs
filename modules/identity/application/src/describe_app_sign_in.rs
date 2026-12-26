use std::sync::Arc;

use identity_domain::features::CONNECTED_APPS;
use kernel::{AppError, FeatureFlags};

use crate::{AppSignInSettings, IdentityPorts};

/// Says at which address people sign in to apps here, which names this
/// server to them ([`AppSignInSettings::issuer`]): for the document where
/// apps find it all, and for the page, before anyone has signed in there.
/// While the feature is on for nobody, neither exists.
#[derive(Clone)]
pub struct DescribeAppSignIn {
    features: Arc<dyn FeatureFlags>,
    issuer: String,
}

impl DescribeAppSignIn {
    pub fn new(ports: &IdentityPorts, settings: &AppSignInSettings) -> Self {
        Self {
            features: ports.features.clone(),
            issuer: settings.issuer.clone(),
        }
    }

    pub async fn execute(&self) -> Result<&str, AppError> {
        self.features.require_for_anyone(CONNECTED_APPS).await?;
        Ok(&self.issuer)
    }
}

#[cfg(test)]
mod tests {
    use kernel::{ErrorKind, testing::FakeFeatures};
    use uuid::Uuid;

    use super::*;
    use crate::testing::{Harness, ISSUER};

    #[tokio::test]
    async fn names_the_server_while_someone_may_connect_an_app() {
        let harness = Harness::new();

        for features in [
            FakeFeatures::on(&[CONNECTED_APPS]),
            FakeFeatures::on_for(Uuid::now_v7(), &[CONNECTED_APPS]),
        ] {
            let use_cases = harness.with_features(features);
            let describe = &use_cases.app_sign_in().unwrap().describe_app_sign_in;
            assert_eq!(describe.execute().await.unwrap(), ISSUER);
        }
    }

    #[tokio::test]
    async fn there_is_nothing_to_describe_while_the_feature_is_off() {
        let use_cases = Harness::new().with_features(FakeFeatures::off());
        let describe = &use_cases.app_sign_in().unwrap().describe_app_sign_in;

        let err = describe.execute().await.unwrap_err();

        assert_eq!(err.kind(), ErrorKind::NotFound);
        assert_eq!(err.code(), "feature.unavailable");
    }
}

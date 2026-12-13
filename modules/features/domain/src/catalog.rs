use kernel::Feature;

/// Why the declared features could not be collected into a catalog.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FeatureCatalogError {
    #[error("{0:?} is not a feature name: <module>:<Feature>, such as orders:Reorder")]
    MalformedName(&'static str),
    #[error("the feature {0} is declared twice")]
    DuplicateName(&'static str),
}

/// Every feature the modules declare. Rollouts can be set only for these,
/// so that a typo is an error instead of a rollout that never applies.
#[derive(Debug, Clone, Default)]
pub struct FeatureCatalog {
    /// By name.
    features: Vec<Feature>,
}

impl FeatureCatalog {
    /// Fails when a name is not `<module>:<Feature>`, such as
    /// `orders:Reorder`, or when two features share one.
    pub fn new(features: impl IntoIterator<Item = Feature>) -> Result<Self, FeatureCatalogError> {
        let mut features: Vec<Feature> = features.into_iter().collect();
        features.sort_by_key(|feature| feature.name());
        if let Some(feature) = features.iter().find(|feature| !is_name(feature.name())) {
            return Err(FeatureCatalogError::MalformedName(feature.name()));
        }
        if let Some([feature, _]) = features
            .windows(2)
            .find(|pair| matches!(pair, [a, b] if a.name() == b.name()))
        {
            return Err(FeatureCatalogError::DuplicateName(feature.name()));
        }
        Ok(Self { features })
    }

    /// Every feature, by name.
    pub fn features(&self) -> &[Feature] {
        &self.features
    }

    /// The feature named exactly `name`.
    pub fn find(&self, name: &str) -> Option<Feature> {
        self.features
            .binary_search_by(|feature| feature.name().cmp(name))
            .ok()
            .and_then(|index| self.features.get(index).copied())
    }
}

/// `<module>:<Feature>`: a module name in lowercase, a colon, and a name in
/// PascalCase, in letters and digits, 128 characters at most.
fn is_name(name: &str) -> bool {
    let Some((module, feature)) = name.split_once(':') else {
        return false;
    };
    let module_ok = module.starts_with(|c: char| c.is_ascii_lowercase())
        && module
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    let feature_ok = feature.starts_with(|c: char| c.is_ascii_uppercase())
        && feature.chars().all(|c| c.is_ascii_alphanumeric());
    module_ok && feature_ok && name.len() <= 128
}

#[cfg(test)]
mod tests {
    use super::*;

    const REORDER: Feature = Feature::new("orders:Reorder", "Place an order again.");
    const THUMBNAILS: Feature = Feature::new("files:Thumbnails", "Thumbnails of images.");

    #[test]
    fn finds_features_by_their_exact_name() {
        let catalog = FeatureCatalog::new([REORDER, THUMBNAILS]).unwrap();

        assert_eq!(catalog.features(), [THUMBNAILS, REORDER]);
        assert_eq!(catalog.find("orders:Reorder"), Some(REORDER));
        assert_eq!(catalog.find("orders:reorder"), None);
        assert_eq!(catalog.find("orders:Refunds"), None);
    }

    #[test]
    fn refuses_names_that_are_not_module_and_feature() {
        for bad in [
            "Reorder",
            "orders:",
            ":Reorder",
            "Orders:Reorder",
            "orders:reorder",
            "orders:Re-order",
            "orders:Re order",
            "orders:Re:order",
        ] {
            let err = FeatureCatalog::new([Feature::new(bad, "")]).unwrap_err();
            assert_eq!(err, FeatureCatalogError::MalformedName(bad));
            assert_eq!(
                err.to_string(),
                format!(
                    "{bad:?} is not a feature name: <module>:<Feature>, such as orders:Reorder"
                )
            );
        }
        let long = format!("orders:R{}", "e".repeat(121));
        assert!(FeatureCatalog::new([Feature::new(long.leak(), "")]).is_err());
        assert!(FeatureCatalog::new([Feature::new("billing_2:Refunds2", "")]).is_ok());
    }

    #[test]
    fn refuses_a_name_declared_twice() {
        let again = Feature::new("orders:Reorder", "Something else.");

        let err = FeatureCatalog::new([REORDER, THUMBNAILS, again]).unwrap_err();

        assert_eq!(err, FeatureCatalogError::DuplicateName("orders:Reorder"));
        assert_eq!(
            err.to_string(),
            "the feature orders:Reorder is declared twice"
        );
    }
}

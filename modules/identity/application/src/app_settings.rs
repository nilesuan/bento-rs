use identity_domain::{AllowedApps, AppAddress, Resources};

/// What a token can be made for alone, and which apps may ask people for
/// one (ADR 0165). `framework` reads both from the configuration.
#[derive(Debug, Clone, Default)]
pub struct AppSettings {
    /// The parts of the API that a token can be made for alone: for an app,
    /// always one of them, and for a service account that asks for one.
    pub resources: Resources,
    /// `None` lets no app in: the page where people do, and what leads to
    /// it, are then not there. The apps connected before get nothing, and
    /// people still see them, and disconnect them.
    pub sign_in: Option<AppSignInSettings>,
}

/// How apps ask people for their accounts, where they may.
#[derive(Debug, Clone)]
pub struct AppSignInSettings {
    /// The address at which clients reach this server
    /// (`APP_PUBLIC_URL`), without a path: what names it to apps, OAuth's
    /// issuer.
    pub issuer: String,
    /// The apps that may ask (`AUTH_CONNECTED_APPS`).
    pub allowed: AllowedApps,
}

impl AppSettings {
    /// Whether the app at `address` may be connected now.
    pub(crate) fn allow(&self, address: &AppAddress) -> bool {
        self.sign_in
            .as_ref()
            .is_some_and(|sign_in| sign_in.allowed.allow(address))
    }
}

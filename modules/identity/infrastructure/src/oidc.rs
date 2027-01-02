//! [`OidcTokens`]: an identity provider's tokens, checked against the keys
//! it publishes. Works with any provider that speaks OpenID Connect:
//! Firebase, Auth0, Amazon Cognito, Microsoft Entra ID, Okta, Keycloak and
//! others.
//!
//! It reads where the provider's keys are from its discovery document
//! (`<issuer>/.well-known/openid-configuration`), and fetches them: when it
//! is made, with [`OidcTokens::discover`], so that a provider that cannot
//! be reached stops the start; or when it first checks a token, with
//! [`OidcTokens::new`], for a process that may never check one, which then
//! starts while the provider is down. It fetches them again when a token
//! is signed with a key it does not know, as when the provider rotates its
//! keys, and once they are an hour old, so that a key the provider
//! withdraws stops working, even where those left are for encryption or
//! cannot be read: at most once a minute, so that tokens naming made-up
//! keys cannot make it hammer the provider. While the provider
//! cannot be reached, it keeps the keys it has, and a token signed with a
//! key it does not have fails with an internal error rather than making its
//! caller anonymous.

use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::{PoisonError, RwLock},
    time::Duration,
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::VerifyingKey;
use identity_domain::{ExternalClaims, ExternalIdentity, ExternalTokens, RequiredClaim};
use jsonwebtoken::{
    Algorithm, DecodingKey, Validation,
    jwk::{AlgorithmParameters, EllipticCurve, Jwk},
};
use kernel::{AppError, Timestamp};
use reqwest::{Url, header, redirect};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Map, Value};
use tokio::{
    sync::{Mutex, OnceCell},
    time::Instant,
};

/// The signature algorithms accepted: public-key ones only, so that a key
/// published for checking signatures can never be used to make them, as
/// the secret of an HS256 token.
const ALGORITHMS: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

/// Those of [`ALGORITHMS`] that an RSA key checks.
const RSA_ALGORITHMS: &[Algorithm] = &[
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::PS384,
    Algorithm::PS512,
];

/// The least length of an RSA key, as RFC 7518 requires (sections 3.3 and
/// 3.5): a shorter one could be broken, and tokens forged with it.
const MIN_RSA_BITS: usize = 2048;

/// The length of an Ed25519 public key, in bytes (RFC 8032, section 5.1.5;
/// RFC 8037, section 2).
const ED25519_KEY_BYTES: usize = 32;

/// The algorithms for encryption in IANA's JOSE registry, as it stood on
/// 2026-11-16 (<https://www.iana.org/assignments/jose>): those that manage a
/// JWE's key, those that encrypt its content, and those that only WebCrypto
/// names. A key whose `alg` is one of these is for encryption. One whose
/// `alg` is in none of the registry's lists may be for signatures.
const ENCRYPTION_ALGORITHMS: &[&str] = &[
    // RFC 7518, section 4, and WebCrypto.
    "RSA1_5",
    "RSA-OAEP",
    "RSA-OAEP-256",
    "RSA-OAEP-384",
    "RSA-OAEP-512",
    "A128KW",
    "A192KW",
    "A256KW",
    "dir",
    "ECDH-ES",
    "ECDH-ES+A128KW",
    "ECDH-ES+A192KW",
    "ECDH-ES+A256KW",
    "A128GCMKW",
    "A192GCMKW",
    "A256GCMKW",
    "PBES2-HS256+A128KW",
    "PBES2-HS384+A192KW",
    "PBES2-HS512+A256KW",
    // HPKE in JWE (draft-ietf-jose-hpke-encrypt-22).
    "HPKE-0",
    "HPKE-1",
    "HPKE-2",
    "HPKE-3",
    "HPKE-4",
    "HPKE-5",
    "HPKE-6",
    "HPKE-7",
    "HPKE-0-KE",
    "HPKE-1-KE",
    "HPKE-2-KE",
    "HPKE-3-KE",
    "HPKE-5-KE",
    "HPKE-7-KE",
    // RFC 7518, section 5, and WebCrypto.
    "A128CBC-HS256",
    "A192CBC-HS384",
    "A256CBC-HS512",
    "A128GCM",
    "A192GCM",
    "A256GCM",
    "A128CBC",
    "A192CBC",
    "A256CBC",
    "A128CTR",
    "A192CTR",
    "A256CTR",
];

/// How long fetched keys are used before they are fetched again.
const KEYS_MAX_AGE: Duration = Duration::from_secs(60 * 60);
/// The least time between two fetches of the keys.
const REFETCH_AFTER: Duration = Duration::from_secs(60);
/// Longer tokens are refused unread.
const MAX_TOKEN_BYTES: usize = 16 * 1024;
/// Longer documents from the provider are refused.
const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
/// Longer user names (`sub`) are refused.
const MAX_SUBJECT_BYTES: usize = 255;

/// Which provider [`OidcTokens`] trusts, for which audience, and which
/// claims it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcSettings {
    /// The provider, exactly as its tokens' `iss` names it, such as
    /// `https://securetoken.google.com/<project>`. Its discovery document
    /// is at `<issuer>/.well-known/openid-configuration`.
    pub issuer: String,
    /// What the audience claim of a token must hold: this API, as the
    /// provider knows it.
    pub audience: String,
    /// The claim that holds the audience: `aud`, or `client_id` for Amazon
    /// Cognito's access tokens, which have no `aud`.
    pub audience_claim: String,
    /// The claim that names the user: `sub`, or another that never
    /// changes, such as Okta's `uid` or Entra ID's `oid`.
    pub subject_claim: String,
    /// Where the user's email address is, for their account here.
    pub email_claim: String,
    /// Whether the provider has confirmed it: `true` or `false`.
    pub email_verified_claim: String,
    /// Where the user's name is.
    pub name_claim: String,
    /// Where the provider's keys are, for a provider without a discovery
    /// document. `None` reads it from the discovery document.
    pub jwks_url: Option<String>,
    /// The claim that lets a user in, and the value that it must hold.
    /// `None` lets in everyone with a good token.
    pub required_claim: Option<RequiredClaim>,
}

impl OidcSettings {
    /// What suits most providers: the audience in `aud`, the user in `sub`,
    /// and the standard `email`, `email_verified` and `name` claims.
    pub fn new(issuer: impl Into<String>, audience: impl Into<String>) -> Self {
        Self {
            issuer: issuer.into(),
            audience: audience.into(),
            audience_claim: "aud".to_owned(),
            subject_claim: "sub".to_owned(),
            email_claim: "email".to_owned(),
            email_verified_claim: "email_verified".to_owned(),
            name_claim: "name".to_owned(),
            jwks_url: None,
            required_claim: None,
        }
    }
}

/// Why [`OidcTokens`] could not be made.
#[derive(Debug, thiserror::Error)]
pub enum OidcSetupError {
    #[error("the {0} is empty")]
    Missing(&'static str),
    #[error("{url:?} is not a URL that can be trusted: {reason}")]
    Url { url: String, reason: &'static str },
    #[error("could not set up an HTTP client: {0}")]
    Client(#[source] reqwest::Error),
    #[error("could not fetch {url}: {reason}")]
    Fetch { url: String, reason: String },
    #[error(
        "the provider's discovery document names its issuer {discovered:?}, not {configured:?}: \
         the issuer must be exactly what its tokens say"
    )]
    IssuerMismatch {
        configured: String,
        discovered: String,
    },
    #[error("{url} has no keys for checking signatures")]
    NoKeys { url: String },
}

/// The keys of a provider.
struct KeyCache {
    keys: HashMap<String, Key>,
    /// When they were fetched.
    fetched: Instant,
    /// When they were last fetched again, whether that worked or not:
    /// `None` until they are.
    refetched: Option<Instant>,
    /// Whether the keys may be missing one: none has been fetched yet, the
    /// last fetch failed, or none of the keys that it fetched for
    /// signatures could be read.
    stale: bool,
}

/// A key set as fetched: how many keys the provider published that may
/// check signatures ([`may_check_signatures`]), and which public key each
/// holds under which id ([`identity`]), how many of those could be read,
/// and those that can check signatures, which leave out the ones that
/// have a flaw, such as the wrong length ([`flaw`]).
struct Fetched {
    published: usize,
    identities: HashSet<String>,
    read: usize,
    keys: HashMap<String, Key>,
}

#[derive(Clone)]
struct Key {
    decoding: DecodingKey,
    /// The algorithms that the key checks: the one that the provider says
    /// it is for, or, where it says none, those of its type and curve
    /// ([`algorithms_for`]).
    algorithms: &'static [Algorithm],
    /// Which public key it is, under which id, as published
    /// ([`identity`]).
    identity: Option<String>,
}

/// An identity provider's tokens, checked against the keys it publishes:
/// the signature, the issuer, the audience and, if the token has one, its
/// start (`nbf`). The use case checks the expiry. See the
/// [module documentation](self).
pub struct OidcTokens {
    settings: OidcSettings,
    /// Where the keys are: from the settings, or else from the discovery
    /// document, kept once keys have come from it.
    jwks_url: OnceCell<Url>,
    http: reqwest::Client,
    cache: RwLock<KeyCache>,
    /// One fetch of the keys at a time.
    fetching: Mutex<()>,
    keys_max_age: Duration,
    refetch_after: Duration,
}

impl OidcTokens {
    /// Finds where the provider's keys are, from its discovery document
    /// unless the settings say, and fetches them. Fails when the settings
    /// are wrong, or when the provider cannot be reached or gives no keys.
    pub async fn discover(settings: OidcSettings) -> Result<Self, OidcSetupError> {
        let tokens = Self::new(settings)?;
        let jwks_url = tokens.jwks_url().await?;
        let keys = fetch_keys(&tokens.http, &jwks_url)
            .await
            .map_err(|reason| OidcSetupError::Fetch {
                url: jwks_url.to_string(),
                reason,
            })?
            .keys;
        if keys.is_empty() {
            return Err(OidcSetupError::NoKeys {
                url: jwks_url.to_string(),
            });
        }
        // Already set when the settings name it.
        let _ = tokens.jwks_url.set(jwks_url);
        {
            let mut cache = tokens.cache.write().unwrap_or_else(PoisonError::into_inner);
            cache.keys = keys;
            cache.fetched = Instant::now();
            cache.stale = false;
        }
        Ok(tokens)
    }

    /// The same tokens, without reaching the provider until the first token
    /// is checked: for a process that may never check one, such as
    /// `work`, which then starts while the provider is down. Fails
    /// only when the settings are wrong. The first token makes it read the
    /// discovery document and fetch the keys; until that works, a token is
    /// an error, never an anonymous caller, and each fetch reads the
    /// document again, as a new start would.
    pub fn new(settings: OidcSettings) -> Result<Self, OidcSetupError> {
        let required = settings.required_claim.iter().flat_map(|required| {
            [
                ("required claim", &required.claim),
                ("required claim's value", &required.value),
            ]
        });
        for (name, value) in [
            ("issuer", &settings.issuer),
            ("audience", &settings.audience),
            ("audience claim", &settings.audience_claim),
            ("subject claim", &settings.subject_claim),
            ("email claim", &settings.email_claim),
            ("email verified claim", &settings.email_verified_claim),
            ("name claim", &settings.name_claim),
        ]
        .into_iter()
        .chain(required)
        {
            if value.trim().is_empty() {
                return Err(OidcSetupError::Missing(name));
            }
        }
        trusted_url(&settings.issuer)?;
        let http = reqwest::Client::builder()
            .user_agent(concat!(
                env!("CARGO_PKG_NAME"),
                "/",
                env!("CARGO_PKG_VERSION")
            ))
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(10))
            // Never to a URL that would not be trusted to begin with.
            .redirect(redirect::Policy::custom(|attempt| {
                match may_redirect(attempt.url(), attempt.previous()) {
                    Ok(()) => attempt.follow(),
                    Err(reason) => attempt.error(reason),
                }
            }))
            .build()
            .map_err(OidcSetupError::Client)?;
        let jwks_url = match &settings.jwks_url {
            Some(url) => OnceCell::from(trusted_url(url)?),
            None => OnceCell::new(),
        };
        Ok(Self {
            settings,
            jwks_url,
            http,
            // None yet: the first token fetches them. Until a fetch ends, a
            // token is an error, even when the one that began was given up.
            cache: RwLock::new(KeyCache {
                keys: HashMap::new(),
                fetched: Instant::now(),
                refetched: None,
                stale: true,
            }),
            fetching: Mutex::new(()),
            keys_max_age: KEYS_MAX_AGE,
            refetch_after: REFETCH_AFTER,
        })
    }

    /// Where the provider's keys are: as the settings say, or where keys
    /// last came from, or else as its discovery document says now. A URL
    /// from the document is kept only once keys have come from it, so that
    /// a provider that moves its keys before any could be fetched is
    /// followed there, as a new start would.
    async fn jwks_url(&self) -> Result<Url, OidcSetupError> {
        if let Some(url) = self.jwks_url.get() {
            return Ok(url.clone());
        }
        let url = discovery_url(&self.settings);
        let discovery: Discovery =
            get_json(&self.http, &trusted_url(&url)?)
                .await
                .map_err(|reason| OidcSetupError::Fetch {
                    url: url.clone(),
                    reason,
                })?;
        if discovery.issuer != self.settings.issuer {
            return Err(OidcSetupError::IssuerMismatch {
                configured: self.settings.issuer.clone(),
                discovered: discovery.issuer,
            });
        }
        trusted_url(&discovery.jwks_uri)
    }

    /// For tests: how long keys are used, and the least time between two
    /// fetches.
    #[cfg(any(test, feature = "testing"))]
    pub fn with_key_timing(mut self, max_age: Duration, refetch_after: Duration) -> Self {
        self.keys_max_age = max_age;
        self.refetch_after = refetch_after;
        self
    }

    /// What a good token says. Fails only when the token names a key that
    /// the keys may be missing ([`key`](Self::key)).
    async fn check(&self, token: &str) -> Result<Option<ExternalClaims>, AppError> {
        let Some(header) = Self::header(token) else {
            return Ok(None);
        };
        let Some(kid) = header.kid.as_deref() else {
            return Ok(None);
        };
        let Some(key) = self.key(kid).await? else {
            return Ok(None);
        };
        Ok(self.decode(token, &header, &key))
    }

    /// The token's header, if the token is worth checking.
    fn header(token: &str) -> Option<jsonwebtoken::Header> {
        if token.len() > MAX_TOKEN_BYTES {
            return None;
        }
        let header = jsonwebtoken::decode_header(token).ok()?;
        ALGORITHMS.contains(&header.alg).then_some(header)
    }

    /// What a token says, if the key checks the algorithm that it names,
    /// and its signature, its issuer and its start are good.
    fn decode(
        &self,
        token: &str,
        header: &jsonwebtoken::Header,
        key: &Key,
    ) -> Option<ExternalClaims> {
        if !key.algorithms.contains(&header.alg) {
            return None;
        }
        let mut validation = Validation::new(header.alg);
        // The use case checks the expiry, against its clock.
        validation.validate_exp = false;
        validation.validate_nbf = true;
        // Checked by `read`: the audience may be in another claim.
        validation.validate_aud = false;
        validation.set_issuer(&[&self.settings.issuer]);
        validation.set_required_spec_claims(&["exp", "iss"]);
        let claims = jsonwebtoken::decode::<Map<String, Value>>(token, &key.decoding, &validation)
            .ok()?
            .claims;
        self.read(&claims)
    }

    /// What a token whose signature and issuer are good says, if it is for
    /// this API and names its user.
    fn read(&self, claims: &Map<String, Value>) -> Option<ExternalClaims> {
        let audience = &self.settings.audience;
        let for_this_api = match claims.get(&self.settings.audience_claim)? {
            Value::String(value) => value == audience,
            Value::Array(values) => values.iter().any(|value| value.as_str() == Some(audience)),
            _ => false,
        };
        if !for_this_api {
            return None;
        }
        let subject = match claims.get(&self.settings.subject_claim)? {
            // A string, as OpenID Connect requires: the number 1 and the
            // string "1" must not name the same user.
            Value::String(subject) => subject.clone(),
            _ => return None,
        };
        if subject.is_empty() || subject.len() > MAX_SUBJECT_BYTES {
            return None;
        }
        let text = |claim: &str| claims.get(claim).and_then(Value::as_str).map(str::to_owned);
        Some(ExternalClaims {
            identity: ExternalIdentity {
                issuer: self.settings.issuer.clone(),
                subject,
            },
            email: text(&self.settings.email_claim),
            email_verified: match claims.get(&self.settings.email_verified_claim) {
                None | Some(Value::Null) => None,
                Some(Value::Bool(verified)) => Some(*verified),
                // Some providers say "true" or "false" in a string.
                Some(Value::String(verified)) => Some(verified.eq_ignore_ascii_case("true")),
                // A claim that says something else confirms nothing, even
                // where a token that says nothing would count as confirmed.
                Some(_) => Some(false),
            },
            name: text(&self.settings.name_claim),
            expires_at: claims
                .get("exp")
                .and_then(Value::as_i64)
                .and_then(Timestamp::from_timestamp_clamped)?,
            required_claim: match &self.settings.required_claim {
                None => Ok(()),
                Some(required) => required.check(texts(claims.get(&required.claim)).as_deref()),
            },
        })
    }

    /// The key with this id, fetching the keys again if it is unknown, or
    /// if they are old. Fails when the key is unknown and the keys may be
    /// missing it, since none has been fetched yet, the last fetch failed,
    /// or none of the keys that it fetched for signatures could be read:
    /// the provider may sign with it.
    async fn key(&self, kid: &str) -> Result<Option<Key>, AppError> {
        if let Some(key) = self.cached(kid, true) {
            return Ok(Some(key));
        }
        let _one_at_a_time = self.fetching.lock().await;
        // Another request may have fetched them while this one waited.
        if self.cached(kid, true).is_none() && self.due() {
            self.refetch().await;
        }
        if let Some(key) = self.cached(kid, false) {
            return Ok(Some(key));
        }
        if self
            .cache
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .stale
        {
            return Err(AppError::internal(
                "a token names a key that the server does not have, while the identity provider's \
                 keys could not be fetched or read",
            ));
        }
        Ok(None)
    }

    /// The key with this id, if the keys are not too old for `fresh`.
    fn cached(&self, kid: &str, fresh: bool) -> Option<Key> {
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        if fresh && cache.fetched.elapsed() >= self.keys_max_age {
            return None;
        }
        cache.keys.get(kid).cloned()
    }

    fn due(&self) -> bool {
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        cache
            .refetched
            .is_none_or(|refetched| refetched.elapsed() >= self.refetch_after)
    }

    /// Fetches the keys. Keeps the old ones if that fails. If none of those
    /// published for signatures can be read, keeps those of the old ones
    /// that the provider still publishes, the same public key, written the
    /// same way, under the same id ([`identity`]), and drops the others,
    /// which it has withdrawn. Those it keeps stay as old as when it last read them, so
    /// that it goes on fetching them again, at most once a minute, once
    /// they are an hour old. If none are published for signatures, drops
    /// them all: the provider has withdrawn them all, even where it still
    /// publishes keys for encryption.
    async fn refetch(&self) {
        // Counted before it starts, so that a fetch whose request gives up
        // on it counts too.
        self.cache
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .refetched = Some(Instant::now());
        let (url, fetched) = match self.jwks_url().await {
            Ok(url) => {
                let shown = url.to_string();
                let fetched = fetch_keys(&self.http, &url).await;
                (shown, fetched.map(|fetched| (url, fetched)))
            }
            // The discovery document could not be read, or names no
            // trusted keys.
            Err(err) => (discovery_url(&self.settings), Err(err.to_string())),
        };
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        match fetched {
            Ok((
                from,
                Fetched {
                    published,
                    read,
                    keys,
                    ..
                },
            )) if published == 0 || read > 0 => {
                if keys.is_empty() {
                    // No key came from it: until one does, the discovery
                    // document says where they are.
                    tracing::warn!(
                        %url,
                        "the identity provider published no keys that can be used; every token is \
                         refused until it does"
                    );
                } else {
                    // Keys came from it: it is where they are from now on.
                    // Already set when the settings name it, or by an
                    // earlier fetch.
                    let _ = self.jwks_url.set(from);
                }
                cache.keys = keys;
                cache.fetched = Instant::now();
                cache.stale = false;
            }
            Ok((_, Fetched { identities, .. })) => {
                // It may still sign with a key that it publishes in a form
                // that cannot be read here, but not with one that it no
                // longer publishes: under another id, or another key under
                // its id. One that it publishes again written otherwise
                // counts as withdrawn too: its tokens are an internal error,
                // never taken.
                cache.keys.retain(|_, key| {
                    key.identity
                        .as_ref()
                        .is_some_and(|identity| identities.contains(identity))
                });
                tracing::warn!(
                    %url,
                    "none of the identity provider's keys could be read; the ones it had that it \
                     still publishes are kept"
                );
                cache.stale = true;
            }
            Err(reason) => {
                tracing::warn!(
                    %url,
                    %reason,
                    "could not fetch the identity provider's keys; the ones it had are kept"
                );
                cache.stale = true;
            }
        }
    }
}

#[async_trait]
impl ExternalTokens for OidcTokens {
    async fn verify(&self, token: &str) -> Result<Option<ExternalClaims>, AppError> {
        self.check(token).await
    }
}

/// The texts that a claim holds, as [`RequiredClaim::check`] reads them: a
/// string is one, a boolean is its word, and a list has its strings. A number
/// or an object holds none. `None` if the token has no such claim, or says
/// `null` there.
fn texts(claim: Option<&Value>) -> Option<Vec<&str>> {
    Some(match claim? {
        Value::Null => return None,
        Value::String(text) => vec![text],
        Value::Bool(true) => vec!["true"],
        Value::Bool(false) => vec!["false"],
        Value::Array(values) => values.iter().filter_map(Value::as_str).collect(),
        Value::Number(_) | Value::Object(_) => Vec::new(),
    })
}

/// Where the provider's discovery document is.
fn discovery_url(settings: &OidcSettings) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        settings.issuer.trim_end_matches('/')
    )
}

/// What this adapter reads from a discovery document.
#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    jwks_uri: String,
}

/// A JSON Web Key Set, each key kept as it is until it is read.
#[derive(Deserialize)]
struct KeySet {
    keys: Vec<Value>,
}

/// The provider's keys for checking signatures, by id. A key that is for
/// encryption is neither counted nor read. Each other key is counted, with
/// its identity if it has one. One that cannot be read here is left out:
/// one that the JWT library cannot read, that has no id, whose type, curve
/// or `alg` this server does not take, or whose `alg` its type and curve
/// do not check ([`algorithms_for`]). So is one that has a flaw, such as
/// the wrong length ([`flaw`]), though it counts as read.
async fn fetch_keys(http: &reqwest::Client, url: &Url) -> Result<Fetched, String> {
    let set: KeySet = get_json(http, url).await?;
    let for_signatures: Vec<Value> = set.keys.into_iter().filter(may_check_signatures).collect();
    let published = for_signatures.len();
    let identities = for_signatures.iter().filter_map(identity).collect();
    let mut read = 0;
    let keys = for_signatures
        .into_iter()
        .filter_map(|key| {
            let identity = identity(&key);
            let jwk = serde_json::from_value::<Jwk>(key).ok()?;
            let usable = algorithms_for(&jwk.algorithm);
            let algorithms = match jwk.common.key_algorithm {
                Some(named) => {
                    let named = Algorithm::try_from(named).ok()?;
                    std::slice::from_ref(usable.iter().find(|&&algorithm| algorithm == named)?)
                }
                None => usable,
            };
            if algorithms.is_empty() {
                return None;
            }
            let key = Key {
                decoding: DecodingKey::from_jwk(&jwk).ok()?,
                algorithms,
                identity,
            };
            let flaw = flaw(&jwk);
            let id = jwk.common.key_id?;
            read += 1;
            if let Some(flaw) = flaw {
                tracing::warn!(
                    %url,
                    "the identity provider publishes {flaw}; no token signed with it is accepted"
                );
                return None;
            }
            Some((id, key))
        })
        .collect();
    Ok(Fetched {
        published,
        identities,
        read,
        keys,
    })
}

/// Which public key a published key holds, under which id: its `kid`, and
/// the members that make up an RSA, EC or OKP public key (RFC 7638,
/// section 3.2; RFC 8037, section 2), as they are written. Two keys say the
/// same only if they hold the same key, written the same way, under the
/// same id, whatever else they say about themselves: the same key written
/// otherwise, such as in base64 with padding, says another. `None` for a
/// key of another type, or without an id or one of those members, or where
/// one of them is not a string.
fn identity(key: &Value) -> Option<String> {
    let members: &[&str] = match key.get("kty")?.as_str()? {
        "RSA" => &["e", "kty", "n"],
        "EC" => &["crv", "kty", "x", "y"],
        "OKP" => &["crv", "kty", "x"],
        _ => return None,
    };
    let mut identity = serde_json::Map::new();
    for &name in ["kid"].iter().chain(members) {
        let value = key.get(name)?.as_str()?;
        identity.insert(name.to_owned(), Value::from(value));
    }
    Some(Value::Object(identity).to_string())
}

/// Whether a published key may check signatures, as far as it says: not
/// one whose `use` is `enc`, whose `alg` is for encryption
/// ([`ENCRYPTION_ALGORITHMS`]), or whose `key_ops` leaves out `verify`
/// (RFC 7517, sections 4.2 to 4.4), nor one on a curve for key agreement
/// alone, X25519 or X448 (RFC 8037). A key that says none of these may,
/// even one that cannot be read: so the old keys that the provider still
/// publishes are kept while none of those for signatures can be read, and
/// a set of keys for encryption alone has withdrawn every key for
/// signatures.
fn may_check_signatures(key: &Value) -> bool {
    let text = |name| key.get(name).and_then(Value::as_str);
    let for_encryption = text("use") == Some("enc")
        || text("alg").is_some_and(|alg| ENCRYPTION_ALGORITHMS.contains(&alg))
        || matches!(text("crv"), Some("X25519" | "X448"))
        || key
            .get("key_ops")
            .and_then(Value::as_array)
            .is_some_and(|operations| {
                !operations
                    .iter()
                    .any(|operation| operation.as_str() == Some("verify"))
            });
    !for_encryption
}

/// The algorithms of [`ALGORITHMS`] that a key of its type, on its curve,
/// checks: RSA's for an RSA key, ES256 for an EC key on P-256 and ES384 on
/// P-384, and EdDSA for an OKP key on Ed25519. None for any other key,
/// such as an EC key on P-521, for which the server takes no algorithm, or
/// a shared secret (`oct`). The JWT library reads a key whatever its curve.
fn algorithms_for(key: &AlgorithmParameters) -> &'static [Algorithm] {
    match key {
        AlgorithmParameters::RSA(_) => RSA_ALGORITHMS,
        AlgorithmParameters::EllipticCurve(key) => match key.curve {
            EllipticCurve::P256 => &[Algorithm::ES256],
            EllipticCurve::P384 => &[Algorithm::ES384],
            _ => &[],
        },
        AlgorithmParameters::OctetKeyPair(key) if key.curve == EllipticCurve::Ed25519 => {
            &[Algorithm::EdDSA]
        }
        _ => &[],
    }
}

/// What makes a key that can be read here unfit to check a signature, if
/// anything: an RSA key shorter than [`MIN_RSA_BITS`]; or an Ed25519 key
/// that is not [`ED25519_KEY_BYTES`] long, that is not a point on the
/// curve, or that is one of small order, for which anyone can make a
/// signature that it takes: the neutral point and zero for R and s hold
/// for every message where the key is the neutral point, and for one
/// message in four where it is of order 4 (#433). The JWT library takes
/// each of these. It panics when it checks a signature with an Ed25519 key
/// that is shorter, and checks one with ed25519-dalek's `verify`, which
/// takes a key of small order, where `verify_strict` would not. An EC key
/// needs no check here: where its coordinates have the wrong length, or
/// are not a point on the curve, the library fails to check any signature
/// with it, without a panic; and P-256 and P-384 have no point of small
/// order that a key's `x` and `y` can name.
fn flaw(jwk: &Jwk) -> Option<String> {
    match &jwk.algorithm {
        AlgorithmParameters::RSA(key) => {
            let long_enough = URL_SAFE_NO_PAD
                .decode(&key.n)
                .is_ok_and(|modulus| bit_length(&modulus) >= MIN_RSA_BITS);
            (!long_enough).then(|| format!("an RSA key shorter than {MIN_RSA_BITS} bits"))
        }
        AlgorithmParameters::OctetKeyPair(key) if key.curve == EllipticCurve::Ed25519 => {
            let Some(x) = URL_SAFE_NO_PAD
                .decode(&key.x)
                .ok()
                .and_then(|x| <[u8; ED25519_KEY_BYTES]>::try_from(x).ok())
            else {
                return Some(format!(
                    "an Ed25519 key that is not {ED25519_KEY_BYTES} bytes long"
                ));
            };
            match VerifyingKey::from_bytes(&x) {
                Err(_) => Some("an Ed25519 key that is not a point on the curve".to_owned()),
                Ok(point) if point.is_weak() => Some(
                    "an Ed25519 key of small order, for which anyone can make a signature"
                        .to_owned(),
                ),
                Ok(_) => None,
            }
        }
        _ => None,
    }
}

/// How many bits a number has, from its bytes, the highest first. Zeros in
/// front of it count for nothing.
fn bit_length(mut number: &[u8]) -> usize {
    while let [0, rest @ ..] = number {
        number = rest;
    }
    number.first().map_or(0, |highest| {
        number.len() * 8 - highest.leading_zeros() as usize
    })
}

async fn get_json<T: DeserializeOwned>(http: &reqwest::Client, url: &Url) -> Result<T, String> {
    let mut response = http
        .get(url.clone())
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|err| err.to_string())?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DOCUMENT_BYTES as u64)
    {
        return Err("the document is too large".to_owned());
    }
    // Read a piece at a time, so that a body of unknown length, such as a
    // compressed one, stops at the limit.
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|err| err.to_string())? {
        if body.len() + chunk.len() > MAX_DOCUMENT_BYTES {
            return Err("the document is too large".to_owned());
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body).map_err(|err| format!("not the JSON expected: {err}"))
}

/// Whether a fetch may follow a redirect to `url`, after `previous`: to a
/// URL that would be trusted, never from https down to http, even on this
/// machine, and at most five times.
fn may_redirect(url: &Url, previous: &[Url]) -> Result<(), &'static str> {
    if previous.len() >= 5 {
        return Err("too many redirects");
    }
    if url.scheme() != "https" && previous.iter().any(|url| url.scheme() == "https") {
        return Err("a redirect from https to http");
    }
    is_trusted(url).map_err(|_| "a redirect to a URL that is not https")
}

/// `url`, if keys and tokens may be trusted from it: over https, or over
/// http on this machine, for tests and local development.
fn trusted_url(url: &str) -> Result<Url, OidcSetupError> {
    let parsed = Url::parse(url).map_err(|_| OidcSetupError::Url {
        url: url.to_owned(),
        reason: "it is not a URL",
    })?;
    is_trusted(&parsed).map_err(|reason| OidcSetupError::Url {
        url: url.to_owned(),
        reason,
    })?;
    Ok(parsed)
}

fn is_trusted(url: &Url) -> Result<(), &'static str> {
    // A URL is logged when a fetch fails: it must not carry a password.
    if !url.username().is_empty() || url.password().is_some() {
        return Err("it must not hold a user name or a password");
    }
    match url.scheme() {
        "https" => Ok(()),
        "http" if is_this_machine(url) => Ok(()),
        "http" => Err("it must use https (http only on localhost)"),
        _ => Err("it must use https"),
    }
}

fn is_this_machine(url: &Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(host) => host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use identity_domain::UnmetClaim;
    use serde_json::json;

    use super::*;
    use crate::testing::{AUDIENCE, FakeProvider, TestKey};

    async fn tokens(provider: &FakeProvider) -> OidcTokens {
        OidcTokens::discover(provider.settings())
            .await
            .expect("the provider is up")
    }

    async fn verify(tokens: &OidcTokens, token: &str) -> Option<ExternalClaims> {
        tokens
            .verify(token)
            .await
            .expect("fails only when the keys cannot be fetched")
    }

    #[tokio::test]
    async fn reads_who_a_token_names() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;

        let claims = verify(&tokens, &provider.token("ada"))
            .await
            .expect("valid");

        assert_eq!(
            claims.identity,
            ExternalIdentity {
                issuer: provider.issuer().to_owned(),
                subject: "ada".to_owned(),
            }
        );
        assert_eq!(claims.email.as_deref(), Some("ada@example.com"));
        assert_eq!(claims.email_verified, Some(true));
        assert_eq!(claims.name.as_deref(), Some("Ada Lovelace"));
        assert!(claims.expires_at > Timestamp::now());
    }

    #[tokio::test]
    async fn refuses_tokens_for_another_api_or_from_another_issuer() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let with = |changes: Value| {
            let mut claims = provider.claims("ada");
            for (name, value) in changes.as_object().expect("an object") {
                claims[name] = value.clone();
            }
            provider.sign(&claims)
        };

        for (case, token) in [
            ("another API", with(json!({"aud": "another-api"}))),
            ("no audience", with(json!({"aud": null}))),
            (
                "another issuer",
                with(json!({"iss": "https://other.example"})),
            ),
            ("no subject", with(json!({"sub": null}))),
            ("an empty subject", with(json!({"sub": ""}))),
            ("no expiry", with(json!({"exp": null}))),
            (
                "not valid yet",
                with(json!({"nbf": Timestamp::now().timestamp() + 3600})),
            ),
        ] {
            assert_eq!(verify(&tokens, &token).await, None, "{case}");
        }
        let audiences = with(json!({"aud": ["another-api", AUDIENCE]}));
        assert!(
            verify(&tokens, &audiences).await.is_some(),
            "one of its audiences"
        );
    }

    /// An expiry past the year 9999 reads as `Timestamp::MAX`, still later
    /// than now, and one past the year +262142 not at all: a token that
    /// worked before ADR 0058 still works.
    #[tokio::test]
    async fn reads_an_expiry_past_the_year_9999_as_the_latest() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let expiring = |exp: i64| {
            let mut claims = provider.claims("ada");
            claims["exp"] = json!(exp);
            provider.sign(&claims)
        };

        for exp in [253_402_300_800, 8_210_266_876_799] {
            let claims = verify(&tokens, &expiring(exp)).await.expect("read");
            assert_eq!(claims.expires_at, Timestamp::MAX, "{exp}");
        }
        assert_eq!(verify(&tokens, &expiring(8_210_266_876_800)).await, None);
    }

    #[tokio::test]
    async fn refuses_forged_tokens() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let claims = provider.claims("ada");
        // Signed with another key, under the id of the provider's.
        let impostor = TestKey::new(&provider.key_id()).sign(&claims);
        let token = provider.token("ada");
        let (unsigned, _) = token.rsplit_once('.').expect("three parts");
        let header = |header: Value| URL_SAFE_NO_PAD.encode(header.to_string());
        let (_, rest) = token.split_once('.').expect("three parts");
        let none = format!(
            "{}.{rest}",
            header(json!({"alg": "none", "kid": provider.key_id()}))
        );
        let hs256 = format!(
            "{}.{rest}",
            header(json!({"alg": "HS256", "kid": provider.key_id()}))
        );

        for (case, token) in [
            ("another key", impostor.as_str()),
            ("no signature", &format!("{unsigned}.")),
            ("alg none", &none),
            ("alg HS256", &hs256),
            ("garbage", "not.a.token"),
        ] {
            assert_eq!(verify(&tokens, token).await, None, "{case}");
        }
    }

    #[tokio::test]
    async fn reads_the_claims_it_is_told_to() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let custom = OidcTokens::discover(OidcSettings {
            audience_claim: "client_id".to_owned(),
            subject_claim: "uid".to_owned(),
            email_claim: "https://example.com/email".to_owned(),
            email_verified_claim: "https://example.com/email_verified".to_owned(),
            name_claim: "nickname".to_owned(),
            ..provider.settings()
        })
        .await
        .unwrap();
        let mut claims = provider.claims("ada");
        claims["aud"] = Value::Null;
        claims["client_id"] = json!(AUDIENCE);
        claims["uid"] = json!("00u1a2b3c");
        claims["https://example.com/email"] = json!("ada@example.com");
        claims["https://example.com/email_verified"] = json!("false");
        claims["nickname"] = json!("Ada");
        let token = provider.sign(&claims);

        let read = verify(&custom, &token).await.expect("valid");

        assert_eq!(read.identity.subject, "00u1a2b3c");
        assert_eq!(read.email.as_deref(), Some("ada@example.com"));
        assert_eq!(read.email_verified, Some(false));
        assert_eq!(read.name.as_deref(), Some("Ada"));
        assert_eq!(verify(&tokens, &token).await, None, "no aud");
    }

    /// What a token is told that says `claims`, beside what each of the
    /// provider's does, where `claim` has to be `value`.
    async fn required(
        provider: &FakeProvider,
        (claim, value): (&str, &str),
        claims: Value,
    ) -> Result<(), UnmetClaim> {
        let tokens = OidcTokens::discover(OidcSettings {
            required_claim: Some(RequiredClaim {
                claim: claim.to_owned(),
                value: value.to_owned(),
            }),
            ..provider.settings()
        })
        .await
        .expect("the provider is up");
        let mut said = provider.claims("ada");
        for (name, value) in claims.as_object().expect("an object") {
            said[name] = value.clone();
        }
        let read = verify(&tokens, &provider.sign(&said)).await;
        read.expect("a good token").required_claim
    }

    fn unmet(claim: &str, missing: bool) -> Result<(), UnmetClaim> {
        let claim = claim.to_owned();
        Err(UnmetClaim { claim, missing })
    }

    #[tokio::test]
    async fn a_required_claim_is_met_by_its_value_alone_or_in_a_list() {
        let provider = FakeProvider::start().await;
        const TENANT: (&str, &str) = ("tenant", "employees");

        for met in [
            json!({"tenant": "employees"}),
            json!({"tenant": ["employees"]}),
            json!({"tenant": ["customers", 7, null, "employees"]}),
        ] {
            let said = required(&provider, TENANT, met.clone()).await;
            assert_eq!(said, Ok(()), "{met}");
        }
        for other in [
            json!({"tenant": "customers"}),
            json!({"tenant": "Employees"}),
            json!({"tenant": " employees "}),
            json!({"tenant": "employees-of-a-customer"}),
            json!({"tenant": "customers,employees"}),
            json!({"tenant": ""}),
            json!({"tenant": []}),
            json!({"tenant": ["customers"]}),
            json!({"tenant": [["employees"]]}),
            json!({"tenant": [{"employees": "employees"}]}),
            json!({"tenant": {"employees": true}}),
            json!({"tenant": {"tenant": "employees"}}),
            json!({"tenant": 1}),
            json!({"tenant": true}),
        ] {
            let said = required(&provider, TENANT, other.clone()).await;
            assert_eq!(said, unmet("tenant", false), "{other}");
        }
        for missing in [
            json!({}),
            json!({"tenant": null}),
            json!({"Tenant": "employees"}),
            // Inside another claim, as Firebase has its own `tenant`.
            json!({"firebase": {"tenant": "employees"}}),
        ] {
            let said = required(&provider, TENANT, missing.clone()).await;
            assert_eq!(said, unmet("tenant", true), "{missing}");
        }
    }

    #[tokio::test]
    async fn a_required_claim_may_be_true_or_false_in_a_word_or_as_json() {
        let provider = FakeProvider::start().await;
        const CLAIM: &str = "https://example.com/employee";

        for (value, held, said) in [
            ("true", json!(true), Ok(())),
            ("true", json!("true"), Ok(())),
            ("true", json!(false), unmet(CLAIM, false)),
            ("true", json!("TRUE"), unmet(CLAIM, false)),
            ("true", json!(1), unmet(CLAIM, false)),
            ("true", json!([true]), unmet(CLAIM, false)),
            ("false", json!(false), Ok(())),
            ("false", json!(true), unmet(CLAIM, false)),
            ("false", json!(null), unmet(CLAIM, true)),
            ("1", json!(1), unmet(CLAIM, false)),
        ] {
            let claims = json!({ CLAIM: held });
            let told = required(&provider, (CLAIM, value), claims.clone()).await;
            assert_eq!(told, said, "{value}: {claims}");
        }
    }

    #[tokio::test]
    async fn without_a_required_claim_every_good_token_gets_in() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let mut claims = provider.claims("ada");
        claims["tenant"] = json!("customers");

        for token in [provider.token("ada"), provider.sign(&claims)] {
            let read = verify(&tokens, &token).await.expect("a good token");
            assert_eq!(read.required_claim, Ok(()));
        }
    }

    #[test]
    fn a_required_claim_has_a_name_and_a_value() {
        for (claim, value, missing) in [
            (" ", "employees", "the required claim is empty"),
            ("tenant", "", "the required claim's value is empty"),
        ] {
            let required_claim = Some(RequiredClaim {
                claim: claim.to_owned(),
                value: value.to_owned(),
            });
            let refused = OidcTokens::new(OidcSettings {
                required_claim,
                ..OidcSettings::new("https://issuer.example", AUDIENCE)
            });

            let err = refused.err().expect("refused");
            assert_eq!(err.to_string(), missing);
        }
    }

    #[tokio::test]
    async fn an_email_verified_claim_it_cannot_read_confirms_nothing() {
        /// What a token whose claim is `value`, or that has none, says.
        async fn read(
            provider: &FakeProvider,
            tokens: &OidcTokens,
            value: Option<Value>,
        ) -> Option<bool> {
            let mut claims = provider.claims("ada");
            let object = claims.as_object_mut().expect("an object");
            match value {
                Some(value) => object.insert("email_verified".to_owned(), value),
                None => object.remove("email_verified"),
            };
            verify(tokens, &provider.sign(&claims))
                .await
                .expect("valid")
                .email_verified
        }
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;

        for (value, says) in [
            (Some(json!("TRUE")), Some(true)),
            (Some(json!("yes")), Some(false)),
            (Some(json!(1)), Some(false)),
            (Some(json!({ "verified": true })), Some(false)),
            (Some(Value::Null), None),
            (None, None),
        ] {
            assert_eq!(
                read(&provider, &tokens, value.clone()).await,
                says,
                "{value:?}"
            );
        }
    }

    #[tokio::test]
    async fn follows_the_provider_when_it_rotates_its_keys() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let old = provider.token("ada");

        provider.rotate_key();
        let new = provider.token("ada");

        assert!(
            verify(&tokens, &new).await.is_some(),
            "the new key is fetched"
        );
        assert!(
            verify(&tokens, &old).await.is_some(),
            "the old one is still published"
        );
        assert_eq!(provider.jwks_requests(), 2);
    }

    #[tokio::test]
    async fn made_up_key_ids_fetch_the_keys_at_most_once_a_minute() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;

        for kid in ["one", "two", "three"] {
            let token = TestKey::new(kid).sign(&provider.claims("ada"));
            assert_eq!(verify(&tokens, &token).await, None);
        }

        assert_eq!(provider.jwks_requests(), 2, "when it started, then once");
    }

    #[tokio::test]
    async fn a_key_the_provider_withdraws_stops_working_once_the_keys_are_old() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider)
            .await
            .with_key_timing(Duration::from_millis(50), Duration::ZERO);
        let old = provider.token("ada");
        provider.rotate_key();
        provider.withdraw_old_keys();
        assert!(
            verify(&tokens, &old).await.is_some(),
            "until the keys are old"
        );

        tokio::time::sleep(Duration::from_millis(60)).await;

        assert_eq!(verify(&tokens, &old).await, None);
        assert!(verify(&tokens, &provider.token("ada")).await.is_some());
    }

    #[tokio::test]
    async fn a_numeric_subject_names_nobody() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let mut claims = provider.claims("ada");
        claims["sub"] = json!(1234);

        assert_eq!(verify(&tokens, &provider.sign(&claims)).await, None);
    }

    #[tokio::test]
    async fn when_the_provider_withdraws_every_key_every_token_is_refused() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider)
            .await
            .with_key_timing(Duration::ZERO, Duration::ZERO);
        let token = provider.token("ada");

        provider.withdraw_every_key();

        assert_eq!(verify(&tokens, &token).await, None);
    }

    #[tokio::test]
    async fn a_new_key_that_cannot_be_fetched_is_an_error_not_an_anonymous_caller() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        provider.rotate_key();
        provider.go_down();
        let token = provider.token("ada");

        let first = tokens.verify(&token).await;
        let within_the_minute = tokens.verify(&token).await;

        assert!(first.is_err(), "{first:?}");
        assert!(within_the_minute.is_err(), "{within_the_minute:?}");
    }

    #[tokio::test]
    async fn keeps_its_keys_while_the_provider_is_down() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider)
            .await
            .with_key_timing(Duration::ZERO, Duration::ZERO);
        let token = provider.token("ada");

        provider.go_down();

        assert!(verify(&tokens, &token).await.is_some());
    }

    #[tokio::test]
    async fn made_with_new_it_reaches_the_provider_only_at_the_first_token() {
        let provider = FakeProvider::start().await;
        let tokens = OidcTokens::new(provider.settings()).expect("good settings");
        assert_eq!(provider.jwks_requests(), 0, "nothing is fetched yet");

        assert!(verify(&tokens, &provider.token("ada")).await.is_some());
        assert!(verify(&tokens, &provider.token("grace")).await.is_some());
        assert_eq!(provider.jwks_requests(), 1, "fetched once, then kept");
    }

    #[tokio::test]
    async fn made_with_new_while_the_provider_is_down_a_token_is_an_error_until_it_is_back() {
        let provider = FakeProvider::start().await;
        provider.go_down();
        let tokens = OidcTokens::new(provider.settings())
            .expect("made without reaching the provider")
            .with_key_timing(KEYS_MAX_AGE, Duration::ZERO);
        let token = provider.token("ada");

        let while_down = tokens.verify(&token).await;
        assert!(
            while_down.is_err(),
            "an error, never an anonymous caller: {while_down:?}"
        );

        provider.come_back();
        assert!(verify(&tokens, &token).await.is_some());
    }

    #[tokio::test]
    async fn made_with_new_a_token_is_an_error_after_a_first_fetch_given_up_on() {
        let provider = FakeProvider::start().await;
        let tokens = OidcTokens::new(provider.settings()).expect("good settings");
        let token = provider.token("ada");

        // The first check begins to fetch the keys, and its caller gives up
        // on it, as a request that times out, or whose client goes, does.
        let mut first = tokens.verify(&token);
        let polled = first
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(polled.is_pending(), "the fetch is under way");
        drop(first);

        // The next fetch is not due for a minute. Until one works, a token
        // is an error, never an anonymous caller.
        let next = tokens.verify(&token).await;
        assert!(next.is_err(), "{next:?}");
    }

    #[tokio::test]
    async fn discovered_it_refuses_unknown_keys_after_a_fetch_given_up_on_as_before() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider).await;
        let made_up = TestKey::new("made-up").sign(&provider.claims("ada"));

        let mut first = tokens.verify(&made_up);
        let polled = first
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(polled.is_pending(), "the fetch is under way");
        drop(first);

        // It has the keys it started with: a key not among them is refused.
        assert_eq!(verify(&tokens, &made_up).await, None);
        assert!(verify(&tokens, &provider.token("ada")).await.is_some());
    }

    #[tokio::test]
    async fn made_with_new_it_follows_keys_moved_before_any_could_be_fetched() {
        let provider = FakeProvider::start().await;
        provider.go_down_for_keys();
        let tokens = OidcTokens::new(provider.settings())
            .expect("good settings")
            .with_key_timing(KEYS_MAX_AGE, Duration::ZERO);
        let token = provider.token("ada");
        let while_down = tokens.verify(&token).await;
        assert!(while_down.is_err(), "{while_down:?}");

        // The provider comes back with its keys elsewhere, and its
        // discovery document says where.
        provider.move_keys("/keys");
        assert!(verify(&tokens, &token).await.is_some());

        // Keys came from there: it is kept, and the document not read again.
        provider.go_down_for_discovery();
        provider.rotate_key();
        assert!(verify(&tokens, &provider.token("grace")).await.is_some());
    }

    #[tokio::test]
    async fn made_with_new_it_follows_keys_moved_after_it_found_none_published() {
        let provider = FakeProvider::start().await;
        provider.withdraw_every_key();
        let tokens = OidcTokens::new(provider.settings())
            .expect("good settings")
            .with_key_timing(KEYS_MAX_AGE, Duration::ZERO);
        let token = provider.token("ada");
        assert_eq!(verify(&tokens, &token).await, None);

        // No key came from there: the provider publishes its keys
        // elsewhere, and its discovery document says where.
        provider.move_keys("/keys");
        provider.republish_keys();
        assert!(verify(&tokens, &token).await.is_some());
    }

    #[tokio::test]
    async fn made_with_new_it_checks_the_issuer_the_provider_names_at_the_first_token() {
        let provider = FakeProvider::start().await;
        let tokens = OidcTokens::new(OidcSettings {
            issuer: format!("{}/", provider.issuer()),
            ..provider.settings()
        })
        .expect("made without reaching the provider");

        let first = tokens.verify(&provider.token("ada")).await;

        assert!(first.is_err(), "{first:?}");
        assert_eq!(provider.jwks_requests(), 0, "no keys from that document");
    }

    #[test]
    fn made_with_new_it_still_refuses_wrong_settings() {
        let not_https = OidcTokens::new(OidcSettings::new("http://example.com", AUDIENCE));
        assert!(
            matches!(not_https, Err(OidcSetupError::Url { .. })),
            "{:?}",
            not_https.err()
        );

        let no_audience = OidcTokens::new(OidcSettings::new("https://example.com", " "));
        assert!(
            matches!(no_audience, Err(OidcSetupError::Missing("audience"))),
            "{:?}",
            no_audience.err()
        );
    }

    #[tokio::test]
    async fn the_issuer_must_be_the_one_the_provider_names() {
        let provider = FakeProvider::start().await;
        let settings = OidcSettings {
            issuer: format!("{}/", provider.issuer()),
            ..provider.settings()
        };

        let err = OidcTokens::discover(settings).await.err().expect("refused");

        assert!(
            matches!(err, OidcSetupError::IssuerMismatch { .. }),
            "{err}"
        );
    }

    #[tokio::test]
    async fn keys_can_be_fetched_without_discovery() {
        let provider = FakeProvider::start().await;
        provider.go_down_for_discovery();
        let settings = OidcSettings {
            jwks_url: Some(provider.jwks_url()),
            ..provider.settings()
        };

        let tokens = OidcTokens::discover(settings)
            .await
            .expect("no discovery needed");

        assert!(verify(&tokens, &provider.token("ada")).await.is_some());
    }

    #[tokio::test]
    async fn only_https_providers_are_trusted() {
        for (issuer, trusted) in [
            ("https://issuer.example", true),
            ("http://localhost:8080", true),
            ("http://127.0.0.1:8080", true),
            ("http://[::1]:8080", true),
            ("http://issuer.example", false),
            ("https://user:secret@issuer.example", false),
            ("https://user@issuer.example", false),
            ("ftp://issuer.example", false),
            ("not a url", false),
        ] {
            assert_eq!(trusted_url(issuer).is_ok(), trusted, "{issuer}");
        }
        let err = OidcTokens::discover(OidcSettings::new("http://issuer.example", "api"))
            .await
            .err()
            .expect("refused");
        assert!(matches!(err, OidcSetupError::Url { .. }), "{err}");
        let err = OidcTokens::discover(OidcSettings::new("https://issuer.example", " "))
            .await
            .err()
            .expect("refused");
        assert!(matches!(err, OidcSetupError::Missing("audience")), "{err}");
    }

    #[test]
    fn redirects_never_leave_https() {
        let url = |url: &str| Url::parse(url).unwrap();
        let https = url("https://issuer.example/jwks");
        let local = url("http://127.0.0.1:8080/jwks");

        assert_eq!(may_redirect(&https, std::slice::from_ref(&https)), Ok(()));
        assert_eq!(may_redirect(&local, std::slice::from_ref(&local)), Ok(()));
        assert!(may_redirect(&local, std::slice::from_ref(&https)).is_err());
        assert!(may_redirect(&url("http://issuer.example/jwks"), &[]).is_err());
        assert!(may_redirect(&https, &vec![https.clone(); 5]).is_err());
    }

    /// A token signed with RS256, as most providers sign theirs, by a key
    /// made for this test and thrown away: only its public half is here.
    /// It names `rsa-user` and is valid until 2100.
    const RS256_TOKEN: &[&str] = &[
        "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6InJzYS1maXh0dXJlIn0.eyJpc3MiOiJodHRwczovL2lzc3",
        "Vlci5leGFtcGxlIiwiYXVkIjoidGVzdC1hcGkiLCJzdWIiOiJyc2EtdXNlciIsImVtYWlsIjoicnNhQGV4YW1wbGUu",
        "Y29tIiwiZW1haWxfdmVyaWZpZWQiOnRydWUsIm5hbWUiOiJBZGEgTG92ZWxhY2UiLCJpYXQiOjE3NjcyMjU2MDAsIm",
        "V4cCI6NDEwMjQ0NDgwMH0.o8kdy0jVODQ1IZd24Eyyf413IiqBxQospgwWg2R-WKpvLp41VNzW4s08w0GPq05weoZu",
        "OD-HABcTJIAEvs_JfGLMMG6MaAY6AJyhq88KEOKUfxob71IV_DEqIPNLNCsSD0tiHS_3_v4cfpU9TUp--B092m2g87",
        "pCR_qKWVkOTAYOZ2n-hHTILtmVrC_aSxHGxu0yK6e3odDTr-KN8ifi08mGbqWMRCdU_mCFOXkni1dm95rkEGcYg9Rr",
        "4VbthLP3OFELuugCpTwGcANGHKjy8-geplxA6b7T8m-0T032KgzvsLYITm-j1d1F8sMDybnSmu2cielt2A08gvGKVK",
        "C8eA",
    ];
    const RS256_MODULUS: &[&str] = &[
        "vM9fAByyS-x9_0viB-wpeiaxgN9YjTG8CYV3DVkk6J2XuE6dpK3g8h7aiw2iRloH9Bb6OAKkD7_5ugtILTTqvjljSJ",
        "mZ-K0A6KezHSm1KbgBa52F3xsuOYr9LCq4-iJWFV2_UIEFjbqW9UOjab7IQYGybK3TJ-PwfdLhTmEdVT7DxsE--4_M",
        "FfYilkPpu_ortphoWKeVY1owA4BgG_jy_TVu6CM0LjZ-N8qfPUUqoCP9YbJXP3O_CT5Jp4zWhXuODOPL_-OtdL-KZg",
        "cSXcD6D1Qo1-BIVgd0jFYDN5KHlzeUCRO1F9m4KvwmbCCuUARAsZosPT6c7aT2p2PttDbMNQ",
    ];

    /// The key with this modulus, as a provider publishes it.
    fn rsa_key(modulus: &[&str]) -> Value {
        json!({
            "kty": "RSA",
            "use": "sig",
            "alg": "RS256",
            "kid": "rsa-fixture",
            "n": modulus.concat(),
            "e": "AQAB",
        })
    }

    #[tokio::test]
    async fn checks_rs256_signatures() {
        let provider = FakeProvider::start().await;
        provider.publish(rsa_key(RS256_MODULUS));
        let tokens = OidcTokens::discover(OidcSettings {
            jwks_url: Some(provider.jwks_url()),
            ..OidcSettings::new("https://issuer.example", AUDIENCE)
        })
        .await
        .unwrap();
        let token = RS256_TOKEN.concat();

        let claims = verify(&tokens, &token).await.expect("valid");

        assert_eq!(claims.identity.subject, "rsa-user");
        assert_eq!(claims.email.as_deref(), Some("rsa@example.com"));
        // Another user, under the same signature.
        let (header, rest) = token.split_once('.').expect("three parts");
        let (_, signature) = rest.split_once('.').expect("three parts");
        let mut forged = provider.claims("rsa-user");
        forged["iss"] = json!("https://issuer.example");
        forged["sub"] = json!("someone-else");
        let payload = URL_SAFE_NO_PAD.encode(forged.to_string());
        let tampered = format!("{header}.{payload}.{signature}");
        assert_eq!(verify(&tokens, &tampered).await, None);
    }

    /// A key that names its algorithm checks that one alone, though its
    /// type checks others (ADR 0015): an RSA key that says PS256 refuses a
    /// token signed with it for RS256.
    #[tokio::test]
    async fn a_key_that_names_its_algorithm_checks_that_one_alone() {
        let provider = FakeProvider::start().await;
        let mut for_ps256 = rsa_key(RS256_MODULUS);
        for_ps256["alg"] = json!("PS256");
        provider.publish(for_ps256);
        let tokens = OidcTokens::discover(OidcSettings {
            jwks_url: Some(provider.jwks_url()),
            ..OidcSettings::new("https://issuer.example", AUDIENCE)
        })
        .await
        .unwrap();

        assert_eq!(verify(&tokens, &RS256_TOKEN.concat()).await, None);
    }

    // The same claims, signed with a key of 2047 bits.
    const SHORT_KEY_TOKEN: &[&str] = &[
        "eyJhbGciOiJSUzI1NiIsInR5cCI6IkpXVCIsImtpZCI6InJzYS1maXh0dXJlIn0.eyJpc3MiOiJodHRwczovL2lzc3",
        "Vlci5leGFtcGxlIiwiYXVkIjoidGVzdC1hcGkiLCJzdWIiOiJyc2EtdXNlciIsImVtYWlsIjoicnNhQGV4YW1wbGUu",
        "Y29tIiwiZW1haWxfdmVyaWZpZWQiOnRydWUsIm5hbWUiOiJBZGEgTG92ZWxhY2UiLCJpYXQiOjE3NjcyMjU2MDAsIm",
        "V4cCI6NDEwMjQ0NDgwMH0.T6Odr9b3GL07skDOClxSO8kVcyhk0GYnOLNXHgBQUIW-dPh0ETBWUo4aMkAFex1Pu2Zs",
        "U27R5BnckceCv8FwsYdHF8jYB1AB7aEN6-kJodtCDvBfL19ogm4NkYMdRPieDMzU-7Nt87C9VHlTA3tuKnv-0DDncq",
        "vzlpl1E8cyLakV91Z_zRzgbzMYNHSp5w3RAGiFFUj-ji5vIOxTz5ekr-hZNXK9Yy076F3_iPRW-ZncyG9J3I8QyO3Z",
        "uWB6AXAKJC4IEThZ21WldoadoWG8B_esmEEaMi15ZI8sIzygNk52iSCl58OEyTun2IkUEDxrt2v3JD-KLpghCot1de",
        "DlXQ",
    ];
    const SHORT_KEY_MODULUS: &[&str] = &[
        "arl-QIHR84A9fCzll1cZfoo2iKAZZ0tZHCbElD91Z3ynEjHoEt7FhKyJI_ox2_qq74I4aakCzURh-fmKpuHrt1TnSm",
        "WYs-1rVE2n4xR0lcE6hVAImRT1D2Sh5eNwu-UgTlUItsnH4ZWMg_M_uAJtdOQTu-taX45tPCCtFjUd_BO8SHZ5ME6_",
        "muz0uTu30yQr10RSQ1AaBwdh6e_qYdm0OA7pNV_xrdpDu66pw9UVo0ABp3z6k_9JnpoNTbxFuFjs2lY2n7lBu2OiGu",
        "RWiK9rlIRpoxi7twbuPmaAajzg05cguEHU2V0JQlB8UPkk7WifnP5-dorVba4Nc4zQDGzXSw",
    ];

    #[tokio::test]
    async fn refuses_an_rsa_key_shorter_than_2048_bits() {
        let token = SHORT_KEY_TOKEN.concat();
        let provider = FakeProvider::start().await;
        provider.publish(rsa_key(SHORT_KEY_MODULUS));
        let tokens = OidcTokens::discover(OidcSettings {
            jwks_url: Some(provider.jwks_url()),
            ..OidcSettings::new("https://issuer.example", AUDIENCE)
        })
        .await
        .unwrap();

        assert_eq!(verify(&tokens, &token).await, None);

        // The token's signature is good: only the key's length is wrong.
        let key = serde_json::from_value(rsa_key(SHORT_KEY_MODULUS)).unwrap();
        let key = DecodingKey::from_jwk(&key).unwrap();
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_audience(&[AUDIENCE]);
        jsonwebtoken::decode::<Value>(&token, &key, &validation).unwrap();
    }

    #[tokio::test]
    async fn a_provider_left_with_a_short_rsa_key_has_withdrawn_the_others() {
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider)
            .await
            .with_key_timing(Duration::ZERO, Duration::ZERO);
        let token = provider.token("ada");
        assert!(verify(&tokens, &token).await.is_some());

        provider.withdraw_every_key();
        provider.publish(rsa_key(SHORT_KEY_MODULUS));
        // Beside it, one for encryption, as Keycloak has, and one that
        // cannot be read.
        let mut for_encryption = rsa_key(RS256_MODULUS);
        for_encryption["use"] = json!("enc");
        for_encryption["alg"] = json!("RSA-OAEP");
        provider.publish(for_encryption);
        provider.publish(json!({"kty": "unknown", "kid": "unknown"}));

        assert_eq!(verify(&tokens, &token).await, None);
        assert_eq!(verify(&tokens, &SHORT_KEY_TOKEN.concat()).await, None);
    }

    /// The secret half of RFC 8037's Ed25519 key (appendix A.1), and its
    /// public half, `x`.
    const ED25519_SECRET: &str = "nWGxne_9WmC6hEr0kuwsxERJxWl7MmkZcDusAxyuf2A";
    const ED25519_PUBLIC: &str = "11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo";

    /// What comes before an Ed25519 key's 32 secret bytes in PKCS#8 (RFC
    /// 8410, section 7), the form that the JWT library signs with.
    const ED25519_PKCS8_HEADER: [u8; 16] = [
        0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04,
        0x20,
    ];

    /// A token that says `claims`, signed with RFC 8037's Ed25519 key,
    /// under `kid`.
    fn ed25519_token(kid: &str, claims: &Value) -> String {
        let mut der = ED25519_PKCS8_HEADER.to_vec();
        der.extend(URL_SAFE_NO_PAD.decode(ED25519_SECRET).unwrap());
        let mut header = jsonwebtoken::Header::new(Algorithm::EdDSA);
        header.kid = Some(kid.to_owned());
        let key = jsonwebtoken::EncodingKey::from_ed_der(&der);
        jsonwebtoken::encode(&header, claims, &key).unwrap()
    }

    /// An Ed25519 key whose `x` holds `public`, as a provider publishes it.
    fn ed25519_key(kid: &str, public: &[u8]) -> Value {
        json!({
            "kty": "OKP",
            "crv": "Ed25519",
            "use": "sig",
            "alg": "EdDSA",
            "kid": kid,
            "x": URL_SAFE_NO_PAD.encode(public),
        })
    }

    /// What is logged.
    #[derive(Clone, Default)]
    struct Log(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Log {
        fn lines(&self) -> Vec<String> {
            let log = self.0.lock().unwrap();
            let lines = std::str::from_utf8(&log).unwrap().lines();
            lines.map(str::to_owned).collect()
        }
    }

    impl std::io::Write for Log {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What this thread logs while the guard lives.
    fn logged() -> (Log, tracing::subscriber::DefaultGuard) {
        // The test binary's own subscriber first. While tracing knows of one
        // only, it asks that one alone whether to log an event that a thread
        // reaches first, and keeps the answer, which a test beside this one
        // could make a no.
        drop(kernel::testing::TracedErrors::start());
        let log = Log::default();
        let lines = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || lines.clone())
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    /// How many of the lines logged are WARNs that the provider publishes
    /// a key with `flaw` ([`flaw`]).
    fn flaws_logged(lines: &[String], flaw: &str) -> usize {
        let said =
            format!("the identity provider publishes {flaw}; no token signed with it is accepted");
        let warns = lines.iter().filter(|line| line.contains(" WARN "));
        warns.filter(|line| line.contains(&said)).count()
    }

    /// An Ed25519 key is 32 bytes long (RFC 8032, section 5.1.5). The JWT
    /// library reads one of any length: it panicked as it checked a
    /// signature with a shorter one, and took the first 32 bytes of a
    /// longer one. Such a key is not used, as an RSA key that is too short
    /// is not, and each fetch of the keys says so once for each, naming no
    /// part of it. A good one still checks signatures (#433).
    #[tokio::test]
    async fn uses_an_ed25519_key_only_if_it_is_32_bytes_long() {
        let (log, _logging) = logged();
        let public = URL_SAFE_NO_PAD.decode(ED25519_PUBLIC).unwrap();
        let short = public[..16].to_vec();
        let long = [public.as_slice(), &[0]].concat();
        let provider = FakeProvider::start().await;
        provider.publish(ed25519_key("ed25519-16", &short));
        provider.publish(ed25519_key("ed25519-33", &long));
        provider.publish(ed25519_key("ed25519-32", &public));
        let tokens = Arc::new(tokens(&provider).await);
        let claims = provider.claims("ada");

        let good = verify(&tokens, &ed25519_token("ed25519-32", &claims)).await;
        assert_eq!(good.expect("a good key").identity.subject, "ada");
        let mut outcomes = Vec::new();
        let mut sent = Vec::new();
        for kid in ["ed25519-16", "ed25519-33"] {
            let token = ed25519_token(kid, &claims);
            sent.push(token.clone());
            let tokens = tokens.clone();
            // Spawned, so that a panic says which key made it.
            let outcome = match tokio::spawn(async move { tokens.verify(&token).await }).await {
                Err(_) => "panicked",
                Ok(Err(_)) => "an internal error",
                Ok(Ok(Some(_))) => "taken",
                Ok(Ok(None)) => "refused",
            };
            outcomes.push((kid, outcome));
        }
        assert_eq!(
            outcomes,
            [("ed25519-16", "refused"), ("ed25519-33", "refused")]
        );

        let lines = log.lines();
        let said = flaws_logged(&lines, "an Ed25519 key that is not 32 bytes long");
        assert_eq!(said, 2 * provider.jwks_requests(), "{lines:#?}");
        let parts = sent.iter().flat_map(|token| token.split('.'));
        for part in [short, long, public]
            .iter()
            .map(|key| URL_SAFE_NO_PAD.encode(key))
            .chain(parts.map(str::to_owned))
        {
            assert!(
                lines.iter().all(|line| !line.contains(&part)),
                "{part} in {lines:#?}"
            );
        }
    }

    /// A token for `claims`, under `kid`, with the Ed25519 signature that
    /// anyone can make: the neutral point for R, and zero for s (RFC 8032,
    /// section 5.1.6).
    fn ed25519_token_anyone_can_sign(kid: &str, claims: &Value) -> String {
        let header = json!({"alg": "EdDSA", "typ": "JWT", "kid": kid}).to_string();
        let claims = claims.to_string();
        let mut signature = [0; 64];
        signature[0] = 1;
        let parts = [header.as_bytes(), claims.as_bytes(), &signature];
        parts.map(|part| URL_SAFE_NO_PAD.encode(part)).join(".")
    }

    /// The JWT library checks an Ed25519 signature with ed25519-dalek's
    /// `verify`, which takes a key of small order: with the neutral point
    /// for R and zero for s, a signature that anyone can make holds for
    /// every message where the key is the neutral point, here written two
    /// of the four ways that ed25519-dalek reads it, and for one message in
    /// four where the key is of order 4. So whoever sent such a token signed in as anyone that
    /// they named, where the provider published such a key. Neither is
    /// used now, nor a key that is not a point on the curve, which checks
    /// no signature; each fetch of the keys says so once for each (#433).
    #[tokio::test]
    async fn uses_no_ed25519_key_of_small_order() {
        let (log, _logging) = logged();
        let mut neutral = [0; 32];
        neutral[0] = 1;
        // y = 1 again, written as p + 1, which ed25519-dalek reads too.
        let mut neutral_again = [0xff; 32];
        neutral_again[0] = 0xee;
        neutral_again[31] = 0x7f;
        let of_order_4 = [0; 32];
        // y = 2, for which no x is on the curve.
        let mut off_the_curve = [0; 32];
        off_the_curve[0] = 2;
        let provider = FakeProvider::start().await;
        provider.publish(ed25519_key("neutral", &neutral));
        provider.publish(ed25519_key("neutral-again", &neutral_again));
        provider.publish(ed25519_key("of-order-4", &of_order_4));
        provider.publish(ed25519_key("off-the-curve", &off_the_curve));
        let public = URL_SAFE_NO_PAD.decode(ED25519_PUBLIC).unwrap();
        provider.publish(ed25519_key("good", &public));
        let tokens = tokens(&provider).await;
        let claims = provider.claims("ada");

        let good = verify(&tokens, &ed25519_token("good", &claims)).await;
        assert_eq!(good.expect("a good key").identity.subject, "ada");
        let mut taken = Vec::new();
        for kid in ["neutral", "neutral-again", "of-order-4", "off-the-curve"] {
            // Messages enough that one in four is all but sure to be among
            // them: (3/4)^64 is less than one in 90 million.
            for n in 0..64 {
                let mut claims = claims.clone();
                claims["jti"] = json!(n);
                let token = ed25519_token_anyone_can_sign(kid, &claims);
                if verify(&tokens, &token).await.is_some() {
                    taken.push((kid, n));
                }
            }
        }
        assert_eq!(taken, []);

        let lines = log.lines();
        let fetches = provider.jwks_requests();
        let of_small_order = "an Ed25519 key of small order, for which anyone can make a signature";
        assert_eq!(
            flaws_logged(&lines, of_small_order),
            3 * fetches,
            "{lines:#?}"
        );
        let off = "an Ed25519 key that is not a point on the curve";
        assert_eq!(flaws_logged(&lines, off), fetches, "{lines:#?}");
    }

    /// A key that names no algorithm checks those of its type and curve,
    /// and those alone: `alg` is optional (RFC 7517, section 4.4), and some
    /// providers leave it out. The JWT library reads a key whatever its
    /// curve says, so that a P-256 key that says that it is on P-384 would
    /// check ES256.
    #[tokio::test]
    async fn a_key_that_names_no_algorithm_checks_those_of_its_kind() {
        fn without_algorithm(mut key: Value) -> Value {
            key.as_object_mut()
                .expect("a key is an object")
                .remove("alg");
            key
        }
        let provider = FakeProvider::start().await;
        let ec = TestKey::new("ec");
        provider.publish(without_algorithm(ec.jwk()));
        let public = URL_SAFE_NO_PAD.decode(ED25519_PUBLIC).unwrap();
        provider.publish(without_algorithm(ed25519_key("ed25519", &public)));
        provider.publish(without_algorithm(rsa_key(RS256_MODULUS)));
        let mislabelled = TestKey::new("p-256-said-to-be-on-p-384");
        let mut said_to_be_on_p384 = without_algorithm(mislabelled.jwk());
        said_to_be_on_p384["crv"] = json!("P-384");
        provider.publish(said_to_be_on_p384);
        let tokens = tokens(&provider).await;
        let claims = provider.claims("ada");
        // The RSA key's token is from another issuer.
        let rsa_tokens = OidcTokens::discover(OidcSettings {
            jwks_url: Some(provider.jwks_url()),
            ..OidcSettings::new("https://issuer.example", AUDIENCE)
        })
        .await
        .unwrap();

        assert!(verify(&tokens, &ec.sign(&claims)).await.is_some());
        let signed = ed25519_token("ed25519", &claims);
        assert!(verify(&tokens, &signed).await.is_some());
        assert!(verify(&rsa_tokens, &RS256_TOKEN.concat()).await.is_some());
        assert_eq!(verify(&tokens, &mislabelled.sign(&claims)).await, None);
    }

    /// The key that the provider signs with now, as it publishes it, but in
    /// a form that this server cannot read: `key_ops` that is not a list
    /// (RFC 7517, section 4.3).
    fn unreadable_key(provider: &FakeProvider) -> Value {
        let mut key = provider.key_jwk();
        key["key_ops"] = json!("verify");
        key
    }

    /// A provider that still publishes a key that it signed with, the same
    /// public key, written the same way, under the same id, but in a form
    /// that this server cannot read, has not withdrawn it: the key is kept.
    /// One that it withdrew meanwhile stops working: a token signed with it
    /// is an internal error, since the provider may sign with one that
    /// cannot be read.
    #[tokio::test]
    async fn keeps_its_keys_when_none_of_the_new_ones_can_be_read() {
        let provider = FakeProvider::start().await;
        let kept = unreadable_key(&provider);
        let token = provider.token("ada");
        provider.rotate_key();
        let withdrawn = provider.token("grace");
        let tokens = tokens(&provider)
            .await
            .with_key_timing(Duration::ZERO, Duration::ZERO);
        assert!(verify(&tokens, &withdrawn).await.is_some());

        provider.withdraw_every_key();
        provider.publish(kept);

        assert!(verify(&tokens, &token).await.is_some());
        assert!(tokens.verify(&withdrawn).await.is_err());
    }

    /// The keys kept while none of the provider's keys can be read stay as
    /// old as when they were last read: once they are too old, they are
    /// fetched again for each token, as often as they may be, so that a key
    /// withdrawn meanwhile stops working then, not an hour later.
    #[tokio::test]
    async fn fetches_the_keys_again_as_soon_as_it_may_while_none_can_be_read() {
        let max_age = Duration::from_secs(1);
        let provider = FakeProvider::start().await;
        let tokens = tokens(&provider)
            .await
            .with_key_timing(max_age, Duration::ZERO);
        let token = provider.token("ada");

        let unreadable = unreadable_key(&provider);
        provider.withdraw_every_key();
        provider.publish(unreadable);
        tokio::time::sleep(max_age).await;
        // Old, so fetched again, and kept.
        assert!(verify(&tokens, &token).await.is_some());

        provider.withdraw_every_key();
        provider.publish(
            json!({"kty": "AKP", "alg": "ML-DSA-65", "kid": "post-quantum", "pub": "AAAA"}),
        );

        assert!(tokens.verify(&token).await.is_err());
    }

    /// A key that the provider withdraws stops working at the next fetch,
    /// even where none of the keys that it publishes in its place can be
    /// read here: for an algorithm, or on a curve, that this server does not
    /// take, for an algorithm that its type or curve does not check, without
    /// an id, or under the withdrawn key's id. A token signed with it is
    /// then an internal error, as one that names a key that the server does
    /// not have is while the keys cannot be fetched: the provider may sign
    /// with one of those that cannot be read. Before #399, the old keys
    /// were kept.
    #[tokio::test]
    async fn a_key_withdrawn_while_the_new_ones_cannot_be_read_stops_working() {
        fn post_quantum() -> Value {
            json!({"kty": "AKP", "alg": "ML-DSA-65", "kid": "post-quantum", "pub": "AAAA"})
        }
        type NewKeys = fn(&FakeProvider) -> Vec<Value>;
        let cases: [(&str, NewKeys); 12] = [
            ("ML-DSA", |_| vec![post_quantum()]),
            ("ES512", |_| {
                vec![
                    json!({"kty": "EC", "crv": "P-521", "alg": "ES512", "kid": "p-521", "x": "AAAA", "y": "AAAA"}),
                ]
            }),
            // The same, without the `alg` that says so: read before #433.
            ("P-521", |_| {
                vec![json!({"kty": "EC", "crv": "P-521", "kid": "p-521", "x": "AAAA", "y": "AAAA"})]
            }),
            ("EC on Ed25519", |_| {
                vec![
                    json!({"kty": "EC", "crv": "Ed25519", "kid": "ec", "x": ED25519_PUBLIC, "y": "AAAA"}),
                ]
            }),
            ("OKP on P-256", |_| {
                vec![json!({"kty": "OKP", "crv": "P-256", "kid": "okp", "x": ED25519_PUBLIC})]
            }),
            ("ES384 on P-256", |_| {
                let mut key = TestKey::new("p-256").jwk();
                key["alg"] = json!("ES384");
                vec![key]
            }),
            ("RSA for ES256", |_| {
                let mut key = rsa_key(RS256_MODULUS);
                key["alg"] = json!("ES256");
                vec![key]
            }),
            ("a shared secret", |_| {
                vec![json!({"kty": "oct", "kid": "secret", "k": "AAAA"})]
            }),
            ("without an id", |_| {
                let mut key = rsa_key(RS256_MODULUS);
                key.as_object_mut()
                    .expect("a key is an object")
                    .remove("kid");
                vec![key]
            }),
            ("misread", |_| {
                let mut key = rsa_key(RS256_MODULUS);
                key["n"] = json!(format!("{}==", RS256_MODULUS.concat()));
                vec![key]
            }),
            // Another key, under the withdrawn key's id.
            ("its id", |provider| {
                vec![
                    json!({"kty": "EC", "crv": "P-521", "alg": "ES512", "kid": provider.key_id(), "x": "AAAA", "y": "AAAA"}),
                ]
            }),
            // The withdrawn key itself, but for encryption from now on.
            ("for encryption", |provider| {
                let mut key = provider.key_jwk();
                key["use"] = json!("enc");
                vec![key, post_quantum()]
            }),
        ];
        let mut not_an_internal_error = Vec::new();
        for (case, new_keys) in cases {
            let provider = FakeProvider::start().await;
            let tokens = tokens(&provider)
                .await
                .with_key_timing(Duration::ZERO, Duration::ZERO);
            let token = provider.token("ada");
            assert!(verify(&tokens, &token).await.is_some(), "{case}");

            let new_keys = new_keys(&provider);
            provider.withdraw_every_key();
            for key in new_keys {
                provider.publish(key);
            }

            match tokens.verify(&token).await {
                Err(_) => {}
                Ok(Some(_)) => not_an_internal_error.push((case, "taken")),
                Ok(None) => not_an_internal_error.push((case, "refused")),
            }
        }
        assert_eq!(not_an_internal_error, Vec::<(&str, &str)>::new());
    }

    /// A provider that withdraws its last key for signatures, and publishes
    /// keys for encryption alone, has withdrawn every key, whatever says
    /// that a key is for encryption: its `use`, its `alg` alone, its
    /// `key_ops`, or its curve (RFC 7517, sections 4.2 to 4.4; RFC 8037),
    /// on a key that can be read or not. A token signed with the withdrawn
    /// key is then refused, as one signed with a key that the provider does
    /// not publish. Before #399, the old keys were kept.
    #[tokio::test]
    async fn a_provider_left_with_keys_for_encryption_has_withdrawn_the_others() {
        let mut keycloaks = rsa_key(RS256_MODULUS);
        keycloaks["use"] = json!("enc");
        keycloaks["alg"] = json!("RSA-OAEP");
        let mut by_algorithm = rsa_key(RS256_MODULUS);
        by_algorithm
            .as_object_mut()
            .expect("a key is an object")
            .remove("use");
        by_algorithm["alg"] = json!("RSA-OAEP-256");
        let mut not_taken = Vec::new();
        for (case, for_encryption) in [
            ("Keycloak's", keycloaks),
            (
                "use",
                json!({"kty": "unknown", "kid": "unknown", "use": "enc"}),
            ),
            ("alg", by_algorithm),
            (
                "key_ops",
                json!({"kty": "unknown", "kid": "unknown", "key_ops": ["encrypt"]}),
            ),
            (
                "crv",
                json!({"kty": "OKP", "crv": "X25519", "kid": "agreement", "x": "3p7bfXt9wbTTW2HC7OQ1Nz-DQ8hbeGdNrfx-FG-IK08"}),
            ),
        ] {
            let provider = FakeProvider::start().await;
            let tokens = tokens(&provider)
                .await
                .with_key_timing(Duration::ZERO, Duration::ZERO);
            let token = provider.token("ada");
            assert!(verify(&tokens, &token).await.is_some(), "{case}");

            provider.withdraw_every_key();
            provider.publish(for_encryption);

            match tokens.verify(&token).await {
                Ok(None) => {}
                Ok(Some(_)) => not_taken.push((case, "taken")),
                Err(_) => not_taken.push((case, "an internal error")),
            }
        }
        assert_eq!(not_taken, Vec::<(&str, &str)>::new());
    }

    /// A key for encryption checks no signature, though the JWT library
    /// can read it: one whose `use` is `enc`, or whose `key_ops` leaves out
    /// `verify` (RFC 7517, sections 4.2 and 4.3).
    #[tokio::test]
    async fn a_key_for_encryption_checks_no_signature() {
        let mut by_use = rsa_key(RS256_MODULUS);
        by_use["use"] = json!("enc");
        let mut by_operations = rsa_key(RS256_MODULUS);
        by_operations["key_ops"] = json!(["encrypt"]);
        for (case, for_encryption) in [("use", by_use), ("key_ops", by_operations)] {
            let provider = FakeProvider::start().await;
            provider.publish(for_encryption);
            let tokens = OidcTokens::discover(OidcSettings {
                jwks_url: Some(provider.jwks_url()),
                ..OidcSettings::new("https://issuer.example", AUDIENCE)
            })
            .await
            .unwrap();

            assert_eq!(verify(&tokens, &RS256_TOKEN.concat()).await, None, "{case}");
        }
    }

    /// Two published keys have the same identity only if they are the same
    /// public key under the same id, whatever else they say (RFC 7638,
    /// section 3.2; RFC 8037, section 2).
    #[test]
    fn names_the_public_key_that_a_key_holds_under_its_id() {
        let ec = json!({"kty": "EC", "crv": "P-256", "kid": "a", "x": "x", "y": "y"});
        let rsa = json!({"kty": "RSA", "kid": "a", "n": "n", "e": "AQAB"});
        let okp = json!({"kty": "OKP", "crv": "Ed25519", "kid": "a", "x": "x"});
        for (key, described_otherwise) in [
            (
                &ec,
                json!({"kty": "EC", "crv": "P-256", "kid": "a", "x": "x", "y": "y", "alg": "ES512", "use": "enc", "key_ops": "verify"}),
            ),
            (
                &rsa,
                json!({"kty": "RSA", "kid": "a", "n": "n", "e": "AQAB", "alg": "RS256", "x5c": ["c"]}),
            ),
            (
                &okp,
                json!({"kty": "OKP", "crv": "Ed25519", "kid": "a", "x": "x", "d": "d"}),
            ),
        ] {
            assert!(identity(key).is_some(), "{key}");
            assert_eq!(identity(key), identity(&described_otherwise), "{key}");
        }
        for (key, other) in [
            (
                &ec,
                json!({"kty": "EC", "crv": "P-256", "kid": "b", "x": "x", "y": "y"}),
            ),
            (
                &ec,
                json!({"kty": "EC", "crv": "P-384", "kid": "a", "x": "x", "y": "y"}),
            ),
            (
                &ec,
                json!({"kty": "EC", "crv": "P-256", "kid": "a", "x": "x", "y": "z"}),
            ),
            (
                &ec,
                json!({"kty": "EC", "crv": "P-256", "kid": "a", "x": "z", "y": "y"}),
            ),
            (
                &rsa,
                json!({"kty": "RSA", "kid": "a", "n": "m", "e": "AQAB"}),
            ),
            (
                &rsa,
                json!({"kty": "RSA", "kid": "a", "n": "n", "e": "AQAC"}),
            ),
            (
                &okp,
                json!({"kty": "OKP", "crv": "Ed448", "kid": "a", "x": "x"}),
            ),
            (
                &okp,
                json!({"kty": "OKP", "crv": "Ed25519", "kid": "a", "x": "z"}),
            ),
            (
                &okp,
                json!({"kty": "EC", "crv": "Ed25519", "kid": "a", "x": "x", "y": "y"}),
            ),
        ] {
            assert_ne!(identity(key), identity(&other), "{other}");
        }
        for key in [
            json!({"kty": "EC", "crv": "P-256", "x": "x", "y": "y"}),
            json!({"kty": "EC", "crv": "P-256", "kid": 7, "x": "x", "y": "y"}),
            json!({"kty": "EC", "crv": "P-256", "kid": "a", "x": "x"}),
            json!({"kty": "RSA", "kid": "a", "n": "n"}),
            json!({"kty": "AKP", "kid": "a", "pub": "p"}),
            json!({"kty": "oct", "kid": "a", "k": "k"}),
            json!({"kid": "a", "x": "x"}),
        ] {
            assert_eq!(identity(&key), None, "{key}");
        }
    }

    /// What says that a key is for encryption, and that no algorithm for
    /// signatures in the registry is taken for one (RFC 7517, sections 4.2
    /// to 4.4; RFC 8037).
    #[test]
    fn tells_keys_for_encryption_from_keys_that_may_check_signatures() {
        for (key, may) in [
            (json!({"kty": "RSA"}), true),
            (json!({"use": "sig", "alg": "RS256"}), true),
            (json!({"use": "other"}), true),
            (json!({"key_ops": ["verify"]}), true),
            (json!({"key_ops": ["sign", "verify"]}), true),
            // A name, not a list: such a key cannot be read, and counts.
            (json!({"key_ops": "verify"}), true),
            (json!({"alg": 7}), true),
            (json!({"alg": "made-up"}), true),
            (json!({"kty": "OKP", "crv": "Ed25519"}), true),
            (json!({"use": "enc"}), false),
            (json!({"use": "sig", "alg": "RSA-OAEP"}), false),
            (json!({"alg": "ECDH-ES+A256KW"}), false),
            (json!({"alg": "HPKE-4"}), false),
            (json!({"alg": "A256GCM"}), false),
            (json!({"alg": "dir"}), false),
            (json!({"key_ops": ["encrypt", "wrapKey"]}), false),
            (json!({"key_ops": []}), false),
            (json!({"kty": "OKP", "crv": "X25519"}), false),
            (json!({"kty": "OKP", "crv": "X448", "use": "sig"}), false),
        ] {
            assert_eq!(may_check_signatures(&key), may, "{key}");
        }
        // Every algorithm for signatures and MACs in the registry, on
        // 2026-11-16.
        for alg in [
            "HS256",
            "HS384",
            "HS512",
            "RS256",
            "RS384",
            "RS512",
            "ES256",
            "ES384",
            "ES512",
            "PS256",
            "PS384",
            "PS512",
            "none",
            "EdDSA",
            "ES256K",
            "ML-DSA-44",
            "ML-DSA-65",
            "ML-DSA-87",
            "Ed25519",
            "Ed448",
            "RS1",
            "HS1",
        ] {
            assert!(may_check_signatures(&json!({ "alg": alg })), "{alg}");
        }
    }

    #[test]
    fn counts_the_bits_of_a_number() {
        for (number, bits) in [
            (&[][..], 0),
            (&[0, 0], 0),
            (&[1], 1),
            (&[0x7f], 7),
            (&[0x80], 8),
            (&[1, 0], 9),
            // Some providers put a zero in front of the modulus.
            (&[0, 0x80, 0], 16),
        ] {
            assert_eq!(bit_length(number), bits, "{number:?}");
        }
    }

    /// Each algorithm that the server takes has a kind of key that checks
    /// it, and each kind of key checks only algorithms that it takes.
    #[test]
    fn each_algorithm_taken_has_a_kind_of_key() {
        let kinds = [
            json!({"kty": "RSA", "n": "AQAB", "e": "AQAB"}),
            json!({"kty": "EC", "crv": "P-256", "x": "AAAA", "y": "AAAA"}),
            json!({"kty": "EC", "crv": "P-384", "x": "AAAA", "y": "AAAA"}),
            json!({"kty": "OKP", "crv": "Ed25519", "x": "AAAA"}),
        ];

        let checked: Vec<Algorithm> = kinds
            .into_iter()
            .map(|key| serde_json::from_value::<Jwk>(key).unwrap())
            .flat_map(|key| algorithms_for(&key.algorithm))
            .copied()
            .collect();

        assert_eq!(checked, ALGORITHMS);
    }
}

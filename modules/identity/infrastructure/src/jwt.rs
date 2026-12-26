use identity_domain::{AccessClaims, AccessTokens, AppAddress, SessionId, Subject};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use kernel::{AppError, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// An access-token setting that cannot work. Reported at startup. A
/// previous secret is named by where it is in the list, from 1, never by
/// its value.
#[derive(Debug, thiserror::Error)]
pub enum AccessTokenSetupError {
    #[error("the JWT secret must be at least {min} bytes long", min = JwtAccessTokens::MIN_SECRET_BYTES)]
    SecretTooShort,
    #[error(
        "the JWT secret is the example once published in .env.example, so anyone could sign \
         tokens with it; generate one with `openssl rand -base64 48`"
    )]
    PublishedSecret,
    #[error(
        "previous JWT secret number {0} must be at least {min} bytes long",
        min = JwtAccessTokens::MIN_SECRET_BYTES
    )]
    PreviousSecretTooShort(usize),
    #[error(
        "previous JWT secret number {0} is the current secret: list only the secrets that it \
         replaced"
    )]
    PreviousSecretIsCurrent(usize),
    #[error(
        "previous JWT secret number {0} is the example once published in .env.example, so \
         anyone could sign tokens with it: leave it out"
    )]
    PublishedPreviousSecret(usize),
    #[error("invalid JWT key: {0}")]
    Key(#[source] jsonwebtoken::errors::Error),
}

/// Why a secret may not sign or read tokens.
enum Unfit {
    TooShort,
    Published,
}

/// What a secret signs to make its `kid`. What a token's signature signs
/// holds no spaces, so a `kid` is never the signature of a token; nor is it
/// another value derived from the secret, such as the key of the attempt
/// limits' counts, which has a label of its own.
const KEY_ID_LABEL: &[u8] = b"bento identity access token key id";

/// What reads the tokens that a secret signed, and what names the secret in
/// them.
#[derive(Clone)]
struct Key {
    /// The `kid` of the tokens that the secret signs: its signature of
    /// [`KEY_ID_LABEL`], HMAC-SHA256 in base64url, which tells nothing of
    /// the secret that a token's own signature does not.
    kid: String,
    decoding: DecodingKey,
}

impl Key {
    fn new(secret: &[u8]) -> Result<Self, jsonwebtoken::errors::Error> {
        let signing = EncodingKey::from_secret(secret)?;
        Ok(Self {
            kid: jsonwebtoken::crypto::sign(KEY_ID_LABEL, &signing, Algorithm::HS256)?,
            decoding: DecodingKey::from_secret(secret)?,
        })
    }
}

/// What the JWT carries: registered claims (RFC 7519), `sid`, and
/// `client_id` in the token of a service account, or of an app that acts
/// for a user. What the caller may do is not in the token; the authorizer
/// decides on every request.
#[derive(Serialize, Deserialize)]
struct Claims {
    /// A user's id, or `service-account:<id>` for a service account, the
    /// OAuth client itself (RFC 9068, section 2.2). Releases before service
    /// accounts read `sub` as a user's id, and refuse a token whose `sub` is
    /// not one: a service account's token must never pass there for a user's.
    sub: String,
    /// Which client the token was given to, unless it was the user's own: a
    /// service account, by its id, or an app, by its address. Releases
    /// before apps take an id alone, and refuse an app's token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<String>,
    /// The one thing that the token is for, by its address: absent from a
    /// token for REST and GraphQL. Releases before resources refuse a token
    /// that has it, since they expect no audience.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    aud: Option<String>,
    /// What revoking stops the token by: the user's session, as in OpenID
    /// Connect, or the client secret it was bought with. Optional when
    /// read, so that tokens signed before it existed keep working, during
    /// a rollout, until they expire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sid: Option<Uuid>,
    iss: String,
    iat: i64,
    exp: i64,
}

/// [`AccessTokens`] as JSON Web Tokens signed with HMAC-SHA256 (HS256).
///
/// Only this server reads its tokens, so a shared secret is enough. To let
/// other services check tokens themselves, switch to an asymmetric
/// algorithm such as EdDSA and publish the public key.
///
/// It signs with one secret, the current one, and names it in each token's
/// `kid`. It reads tokens signed with that secret, and with each of the
/// secrets it replaced that it was told to accept
/// ([`accepting`](Self::accepting)), so that a new secret signs nobody out
/// (ADR 0085). The `kid` picks the secret that checks the signature, and a
/// token that names no secret it knows is refused. A token without a `kid`,
/// signed before tokens named their secret, is checked with each of them.
#[derive(Clone)]
pub struct JwtAccessTokens {
    issuer: String,
    /// Signs every token, with the current secret.
    encoding: EncodingKey,
    /// The current secret, which reads what it signed.
    current: Key,
    /// The secrets that the current one replaced, and that still read what
    /// they signed.
    previous: Vec<Key>,
    validation: Validation,
}

impl JwtAccessTokens {
    /// 256 bits, the size of the HMAC-SHA256 key.
    pub const MIN_SECRET_BYTES: usize = 32;

    /// Secrets that were published as examples, and are refused: anyone who
    /// has read them could sign a token for any user.
    const PUBLISHED_SECRETS: &[&str] = &["local-development-only-change-me-0123456789"];

    /// Signs and reads with `secret` alone. `issuer` goes in the `iss`
    /// claim, and tokens with another issuer are refused.
    pub fn new(secret: &[u8], issuer: &str) -> Result<Self, AccessTokenSetupError> {
        match Self::unfit(secret) {
            Some(Unfit::TooShort) => return Err(AccessTokenSetupError::SecretTooShort),
            Some(Unfit::Published) => return Err(AccessTokenSetupError::PublishedSecret),
            None => {}
        }
        let mut validation = Validation::new(Algorithm::HS256);
        // The use case checks expiry against its clock, so tests can move time.
        validation.validate_exp = false;
        // As it checks what the token is for, which each part of the API
        // knows of itself.
        validation.validate_aud = false;
        validation.set_required_spec_claims(&["exp", "iat", "iss", "sub"]);
        validation.set_issuer(&[issuer]);
        Ok(Self {
            issuer: issuer.to_owned(),
            encoding: EncodingKey::from_secret(secret).map_err(AccessTokenSetupError::Key)?,
            current: Key::new(secret).map_err(AccessTokenSetupError::Key)?,
            previous: Vec::new(),
            validation,
        })
    }

    /// The same, reading too the tokens that each of `previous` signed: the
    /// secrets that the current one replaced, which sign nothing more. Each
    /// must be fit to sign, as the current one, and not be it: an error
    /// names it by where it is in `previous`, from 1, never by its value.
    pub fn accepting<S: AsRef<[u8]>>(
        self,
        previous: impl IntoIterator<Item = S>,
    ) -> Result<Self, AccessTokenSetupError> {
        let mut keys = Vec::new();
        for (index, secret) in previous.into_iter().enumerate() {
            let number = index + 1;
            let secret = secret.as_ref();
            match Self::unfit(secret) {
                Some(Unfit::TooShort) => {
                    return Err(AccessTokenSetupError::PreviousSecretTooShort(number));
                }
                Some(Unfit::Published) => {
                    return Err(AccessTokenSetupError::PublishedPreviousSecret(number));
                }
                None => {}
            }
            let key = Key::new(secret).map_err(AccessTokenSetupError::Key)?;
            // Two secrets never make one `kid`: it is an HMAC-SHA256.
            if key.kid == self.current.kid {
                return Err(AccessTokenSetupError::PreviousSecretIsCurrent(number));
            }
            keys.push(key);
        }
        Ok(Self {
            previous: keys,
            ..self
        })
    }

    /// Why `secret` may not sign or read tokens, if it may not.
    fn unfit(secret: &[u8]) -> Option<Unfit> {
        if secret.len() < Self::MIN_SECRET_BYTES {
            Some(Unfit::TooShort)
        } else if Self::is_published(secret) {
            Some(Unfit::Published)
        } else {
            None
        }
    }

    /// Whether `secret` is one that was published as an example, which
    /// keeps nothing: no setting that holds a secret may be it.
    pub fn is_published(secret: &[u8]) -> bool {
        Self::PUBLISHED_SECRETS
            .iter()
            .any(|published| published.as_bytes() == secret)
    }

    /// The claims of `token`, if the secret that its `kid` names signed it,
    /// or, without a `kid`, if any of the secrets did.
    fn verified(&self, token: &str) -> Option<Claims> {
        // Read before the signature is checked, only to pick the secret
        // that checks it: a `kid` that names a secret which did not sign
        // the token fails that check.
        let kid = jsonwebtoken::decode_header(token).ok()?.kid;
        std::iter::once(&self.current)
            .chain(&self.previous)
            .filter(|key| kid.as_ref().is_none_or(|kid| *kid == key.kid))
            .find_map(|key| {
                jsonwebtoken::decode::<Claims>(token, &key.decoding, &self.validation)
                    .ok()
                    .map(|data| data.claims)
            })
    }
}

impl AccessTokens for JwtAccessTokens {
    fn sign(&self, claims: &AccessClaims) -> Result<String, AppError> {
        let (sub, client_id) = match (claims.subject, &claims.app) {
            (Subject::User(id), None) => (id.to_string(), None),
            (Subject::User(id), Some(app)) if claims.resource.is_some() => {
                (id.to_string(), Some(app.as_str().to_owned()))
            }
            (Subject::ServiceAccount(id), None) => {
                (service_account_subject(id), Some(id.to_string()))
            }
            // `read` would refuse it.
            (_, Some(_)) => {
                return Err(AppError::internal(
                    "an app's token is for a user, and for one resource",
                ));
            }
        };
        let claims = Claims {
            sub,
            client_id,
            aud: claims.resource.clone(),
            sid: claims.session.map(SessionId::as_uuid),
            iss: self.issuer.clone(),
            iat: claims.issued_at.timestamp(),
            exp: claims.expires_at.timestamp(),
        };
        let mut header = Header::new(Algorithm::HS256);
        header.kid = Some(self.current.kid.clone());
        jsonwebtoken::encode(&header, &claims, &self.encoding).map_err(AppError::internal)
    }

    fn read(&self, token: &str) -> Option<AccessClaims> {
        let claims = self.verified(token)?;
        let (subject, app) = match claims.client_id.as_deref() {
            None => (Subject::User(Uuid::parse_str(&claims.sub).ok()?), None),
            Some(client) => match Uuid::parse_str(client) {
                Ok(id) if claims.sub == service_account_subject(id) => {
                    (Subject::ServiceAccount(id), None)
                }
                // Never issued here: a token for a user, through a service
                // account; nor an app's, for no resource.
                Ok(_) => return None,
                Err(_) if claims.aud.is_none() => return None,
                Err(_) => (
                    Subject::User(Uuid::parse_str(&claims.sub).ok()?),
                    Some(AppAddress::parse(client).ok()?),
                ),
            },
        };
        Some(AccessClaims {
            subject,
            session: claims.sid.map(SessionId::from_uuid),
            resource: claims.aud,
            app,
            issued_at: Timestamp::from_timestamp_clamped(claims.iat)?,
            expires_at: Timestamp::from_timestamp_clamped(claims.exp)?,
        })
    }
}

/// The `sub` of a service account's token.
fn service_account_subject(id: Uuid) -> String {
    format!("service-account:{id}")
}

#[cfg(test)]
mod tests {
    use kernel::TimeDelta;

    use super::*;

    const SECRET: &[u8] = b"a test secret, at least 32 bytes long";

    fn claims() -> AccessClaims {
        claims_of(Subject::User(Uuid::now_v7()))
    }

    fn claims_of(subject: Subject) -> AccessClaims {
        let now = Timestamp::from_timestamp(Timestamp::now().timestamp(), 0).unwrap();
        AccessClaims {
            subject,
            session: Some(SessionId::new()),
            resource: None,
            app: None,
            issued_at: now,
            expires_at: now + TimeDelta::minutes(15),
        }
    }

    const RESOURCE: &str = "https://api.example.com/mcp";
    const APP: &str = "https://claude.ai/oauth/client";

    /// What the token of an app that acts for a user says.
    fn claims_of_an_app() -> AccessClaims {
        AccessClaims {
            resource: Some(RESOURCE.to_owned()),
            app: Some(AppAddress::parse(APP).unwrap()),
            ..claims()
        }
    }

    #[test]
    fn reads_back_what_it_signed() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let service = claims_of(Subject::ServiceAccount(Uuid::now_v7()));
        let for_a_resource = |claims: &AccessClaims| AccessClaims {
            resource: Some(RESOURCE.to_owned()),
            ..claims.clone()
        };
        for claims in [
            for_a_resource(&service),
            service,
            for_a_resource(&claims()),
            claims(),
            claims_of_an_app(),
        ] {
            let token = tokens.sign(&claims).unwrap();

            assert_eq!(tokens.read(&token), Some(claims));
        }
    }

    #[test]
    fn an_apps_token_names_it_and_the_one_thing_that_it_is_for() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let claims = claims_of_an_app();

        let said = payload(&tokens.sign(&claims).unwrap());

        assert_eq!(said["sub"], claims.subject.id().to_string());
        assert_eq!(said["client_id"], APP);
        assert_eq!(said["aud"], RESOURCE);
        assert_eq!(
            payload(&tokens.sign(&self::claims()).unwrap()).get("aud"),
            None
        );

        // Never issued here, and neither signed nor read.
        for never in [
            AccessClaims {
                resource: None,
                ..claims.clone()
            },
            AccessClaims {
                subject: Subject::ServiceAccount(claims.subject.id()),
                ..claims
            },
        ] {
            assert!(tokens.sign(&never).is_err());
        }
        for (client_id, aud) in [
            (APP, None),
            ("not an address", Some(RESOURCE)),
            ("", Some(RESOURCE)),
        ] {
            let forged = Claims {
                sub: Uuid::now_v7().to_string(),
                client_id: Some(client_id.to_owned()),
                aud: aud.map(str::to_owned),
                sid: None,
                iss: "bento".to_owned(),
                iat: Timestamp::now().timestamp(),
                exp: Timestamp::now().timestamp() + 60,
            };
            let key = EncodingKey::from_secret(SECRET).unwrap();
            let forged = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &forged, &key);
            assert_eq!(tokens.read(&forged.unwrap()), None, "{client_id:?} {aud:?}");
        }
    }

    /// The release before apps took a `client_id` that is a service
    /// account's id alone, and no audience. During a rollout, or after a
    /// rollback, it must refuse a token that is for one resource, not take
    /// it for one that is for all.
    #[test]
    fn a_release_before_apps_refuses_a_token_for_one_resource() {
        #[derive(Deserialize)]
        #[allow(dead_code)] // Read only to see whether the token decodes.
        struct EarlierClaims {
            sub: String,
            #[serde(default)]
            client_id: Option<Uuid>,
            iss: String,
            iat: i64,
            exp: i64,
        }
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let read_earlier = |claims: &AccessClaims, validate_aud| {
            let token = tokens.sign(claims).unwrap();
            let mut earlier = tokens.validation.clone();
            earlier.validate_aud = validate_aud;
            jsonwebtoken::decode::<EarlierClaims>(&token, &tokens.current.decoding, &earlier)
                .is_ok()
        };
        let service = claims_of(Subject::ServiceAccount(Uuid::now_v7()));

        for whole in [claims(), service.clone()] {
            assert!(read_earlier(&whole, true));
            let of_one = AccessClaims {
                resource: Some(RESOURCE.to_owned()),
                ..whole
            };
            assert!(!read_earlier(&of_one, true), "it expects no audience");
        }
        assert!(!read_earlier(&claims_of_an_app(), true));
        assert!(!read_earlier(&claims_of_an_app(), false), "for its app too");
    }

    /// `iat` and `exp` past the year 9999 read as `Timestamp::MAX`, later
    /// than any time before, and past the year +262142 not at all: what
    /// read before ADR 0058 still reads.
    #[test]
    fn reads_times_past_the_year_9999_as_the_latest() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let key = EncodingKey::from_secret(SECRET).unwrap();
        let signed_at = |seconds: i64| {
            let claims = Claims {
                sub: Uuid::now_v7().to_string(),
                client_id: None,
                aud: None,
                sid: None,
                iss: "bento".to_owned(),
                iat: seconds,
                exp: seconds,
            };
            jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &key).unwrap()
        };

        for seconds in [253_402_300_800, 8_210_266_876_799] {
            let claims = tokens.read(&signed_at(seconds)).expect("read");
            assert_eq!(claims.issued_at, Timestamp::MAX, "{seconds}");
            assert_eq!(claims.expires_at, Timestamp::MAX, "{seconds}");
        }
        assert_eq!(tokens.read(&signed_at(8_210_266_876_800)), None);
    }

    #[test]
    fn a_service_accounts_token_names_it_as_the_client() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let id = Uuid::now_v7();

        let service = payload(
            &tokens
                .sign(&claims_of(Subject::ServiceAccount(id)))
                .unwrap(),
        );
        let user = payload(&tokens.sign(&claims_of(Subject::User(id))).unwrap());

        assert_eq!(service["sub"], format!("service-account:{id}"));
        assert_eq!(service["client_id"], id.to_string());
        assert_eq!(user["sub"], id.to_string());
        assert_eq!(user.get("client_id"), None);

        // A token naming a user through another client was never issued
        // here, and is refused.
        let mut other = Claims {
            sub: id.to_string(),
            client_id: Some(Uuid::now_v7().to_string()),
            aud: None,
            sid: None,
            iss: "bento".to_owned(),
            iat: Timestamp::now().timestamp(),
            exp: Timestamp::now().timestamp() + 60,
        };
        let key = EncodingKey::from_secret(SECRET).unwrap();
        let forged = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &other, &key).unwrap();
        assert_eq!(tokens.read(&forged), None);
        other.client_id = Some(id.to_string());
        let as_user = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &other, &key).unwrap();
        assert_eq!(
            tokens.read(&as_user),
            None,
            "a client's token names no user"
        );
        other.sub = format!("service-account:{id}");
        let issued = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &other, &key).unwrap();
        assert!(tokens.read(&issued).is_some());
    }

    /// A release from before service accounts reads `sub` as a user's id,
    /// with the same key and issuer, during a rollout or after a rollback.
    /// It must refuse a service account's token, not take it for a user's.
    #[test]
    fn a_release_before_service_accounts_refuses_their_tokens() {
        #[derive(Deserialize)]
        #[allow(dead_code)] // Read only to see whether the token decodes.
        struct EarlierClaims {
            sub: Uuid,
            iss: String,
            iat: i64,
            exp: i64,
        }
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let read_earlier = |token: &str| {
            jsonwebtoken::decode::<EarlierClaims>(
                token,
                &tokens.current.decoding,
                &tokens.validation,
            )
            .is_ok()
        };

        let user = tokens.sign(&claims()).unwrap();
        let service = tokens
            .sign(&claims_of(Subject::ServiceAccount(Uuid::now_v7())))
            .unwrap();

        assert!(read_earlier(&user));
        assert!(!read_earlier(&service));
    }

    #[test]
    fn the_session_is_the_sid_claim_and_a_token_without_one_still_reads() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let claims = claims();
        let token = tokens.sign(&claims).unwrap();
        let session = claims.session.unwrap().as_uuid().to_string();
        assert!(
            payload(&token)["sid"] == session.as_str(),
            "the session goes in sid"
        );

        // Signed before tokens carried a session: read, without one.
        let older = tokens
            .sign(&AccessClaims {
                session: None,
                ..claims.clone()
            })
            .unwrap();
        assert_eq!(payload(&older).get("sid"), None);
        assert_eq!(
            tokens.read(&older),
            Some(AccessClaims {
                session: None,
                ..claims
            })
        );
    }

    /// The claims in a token, unchecked.
    fn payload(token: &str) -> serde_json::Value {
        use base64::Engine as _;
        let part = token.split('.').nth(1).unwrap();
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(part)
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn refuses_other_secrets_issuers_and_tampering() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        let token = tokens.sign(&claims()).unwrap();

        let other_secret = JwtAccessTokens::new(b"another secret, at least 32 bytes long", "bento");
        let other_issuer = JwtAccessTokens::new(SECRET, "elsewhere");
        assert_eq!(other_secret.unwrap().read(&token), None);
        assert_eq!(other_issuer.unwrap().read(&token), None);

        let mut tampered = token.clone();
        tampered.insert(tampered.len() - 2, 'x');
        assert_eq!(tokens.read(&tampered), None);
        assert_eq!(tokens.read("not a token"), None);
    }

    /// A secret that `SECRET` replaced.
    const PREVIOUS: &[u8] = b"token-secret-token-secret-token-secret";

    /// A secret in neither setting.
    const OTHER: &[u8] = b"another secret, at least 32 bytes long";

    /// Signs with `SECRET`, and reads what `PREVIOUS` signed too.
    fn rotated() -> JwtAccessTokens {
        JwtAccessTokens::new(SECRET, "bento")
            .unwrap()
            .accepting([PREVIOUS])
            .unwrap()
    }

    /// A user's `claims`, signed with `secret` and `kid` in the header.
    fn signed_with(secret: &[u8], kid: Option<&str>, claims: &AccessClaims) -> String {
        let Subject::User(id) = claims.subject else {
            panic!("a user's claims");
        };
        let mut header = Header::new(Algorithm::HS256);
        header.kid = kid.map(str::to_owned);
        let claims = Claims {
            sub: id.to_string(),
            client_id: None,
            aud: None,
            sid: claims.session.map(SessionId::as_uuid),
            iss: "bento".to_owned(),
            iat: claims.issued_at.timestamp(),
            exp: claims.expires_at.timestamp(),
        };
        let key = EncodingKey::from_secret(secret).unwrap();
        jsonwebtoken::encode(&header, &claims, &key).unwrap()
    }

    /// The `kid` that `secret` signs with.
    fn kid(secret: &[u8]) -> String {
        Key::new(secret).unwrap().kid
    }

    #[test]
    fn new_tokens_carry_the_current_secrets_kid_and_only_it_signs_them() {
        let tokens = rotated();

        let token = tokens.sign(&claims()).unwrap();

        let header = jsonwebtoken::decode_header(&token).unwrap();
        assert_eq!(header.kid.as_deref(), Some(kid(SECRET).as_str()));
        assert_ne!(kid(SECRET), kid(PREVIOUS));
        assert_eq!(
            JwtAccessTokens::new(PREVIOUS, "bento")
                .unwrap()
                .read(&token),
            None,
            "signed with the current secret alone"
        );
        // A release before the `kid`, during a rollout or after a rollback,
        // reads past it, with the same secret.
        let earlier = DecodingKey::from_secret(SECRET).unwrap();
        assert!(jsonwebtoken::decode::<Claims>(&token, &earlier, &tokens.validation).is_ok());
    }

    /// ADR 0085. Every instance, of every release, must make the same `kid`
    /// from a secret, or one refuses the tokens that another signs.
    #[test]
    fn a_kid_is_its_secrets_signature_of_a_fixed_label() {
        let label = b"bento identity access token key id";
        for secret in [SECRET, PREVIOUS] {
            let key = DecodingKey::from_secret(secret).unwrap();
            let signed =
                jsonwebtoken::crypto::verify(&kid(secret), label, &key, Algorithm::HS256).unwrap();
            assert!(signed, "{}", kid(secret));
        }
    }

    #[test]
    fn reads_what_a_listed_previous_secret_signed() {
        let before = JwtAccessTokens::new(PREVIOUS, "bento").unwrap();
        let several = JwtAccessTokens::new(SECRET, "bento")
            .unwrap()
            .accepting([OTHER, PREVIOUS])
            .unwrap();
        let unlisted = JwtAccessTokens::new(SECRET, "bento").unwrap();

        for claims in [claims(), claims_of(Subject::ServiceAccount(Uuid::now_v7()))] {
            let token = before.sign(&claims).unwrap();

            assert_eq!(rotated().read(&token), Some(claims.clone()));
            assert_eq!(several.read(&token), Some(claims));
            assert_eq!(unlisted.read(&token), None, "once it is no longer listed");
        }
    }

    #[test]
    fn refuses_an_unlisted_secret_and_a_kid_that_names_none() {
        let tokens = rotated();
        let claims = claims();

        let unlisted = JwtAccessTokens::new(OTHER, "bento")
            .unwrap()
            .sign(&claims)
            .unwrap();
        assert_eq!(tokens.read(&unlisted), None);
        for named in [kid(SECRET), kid(PREVIOUS)] {
            let forged = signed_with(OTHER, Some(&named), &claims);
            assert_eq!(tokens.read(&forged), None, "another secret, a known kid");
        }
        let unknown = signed_with(SECRET, Some(&kid(OTHER)), &claims);
        assert_eq!(
            tokens.read(&unknown),
            None,
            "a kid that names no secret, though the current one signed it"
        );
        assert_eq!(
            tokens.read(&signed_with(SECRET, Some(&kid(SECRET)), &claims)),
            Some(claims)
        );
    }

    /// Signed before tokens named their secret: read with any of them, so
    /// that the release that adds the `kid` signs nobody out, even when the
    /// secret changes with it.
    #[test]
    fn a_token_without_a_kid_is_read_with_each_configured_secret() {
        let tokens = rotated();
        let claims = claims();

        for secret in [SECRET, PREVIOUS] {
            let token = signed_with(secret, None, &claims);
            assert_eq!(tokens.read(&token), Some(claims.clone()));
        }
        let unlisted = signed_with(OTHER, None, &claims);
        assert_eq!(tokens.read(&unlisted), None, "signed with neither");
    }

    #[test]
    fn previous_secrets_that_are_short_published_or_the_current_one_are_refused() {
        let current = || JwtAccessTokens::new(SECRET, "bento").unwrap();
        let published = b"local-development-only-change-me-0123456789".as_slice();

        let short = current().accepting([PREVIOUS, b"too short".as_slice()]);
        let again = current().accepting([SECRET]);
        let example = current().accepting([OTHER, PREVIOUS, published]);

        assert!(
            matches!(short, Err(AccessTokenSetupError::PreviousSecretTooShort(2))),
            "named by where it is, from 1"
        );
        assert!(matches!(
            again,
            Err(AccessTokenSetupError::PreviousSecretIsCurrent(1))
        ));
        assert!(matches!(
            example,
            Err(AccessTokenSetupError::PublishedPreviousSecret(3))
        ));
        for (err, secret) in [(short, "too short"), (example, "local-development")] {
            let message = err.err().map(|err| err.to_string()).unwrap_or_default();
            assert!(
                message.starts_with("previous JWT secret number"),
                "it names which one"
            );
            assert!(!message.contains(secret), "and never the secret");
        }
        assert!(current().accepting(Vec::<String>::new()).is_ok());
    }

    #[test]
    fn short_secrets_are_refused() {
        assert!(matches!(
            JwtAccessTokens::new(b"too short", "bento"),
            Err(AccessTokenSetupError::SecretTooShort)
        ));
    }

    #[test]
    fn the_published_example_secret_is_refused() {
        let refused = JwtAccessTokens::new(b"local-development-only-change-me-0123456789", "bento");

        assert!(matches!(
            refused,
            Err(AccessTokenSetupError::PublishedSecret)
        ));
        assert!(
            refused
                .err()
                .is_some_and(|err| err.to_string().contains("openssl rand -base64 48")),
            "the error says how to make a secret"
        );
    }
}

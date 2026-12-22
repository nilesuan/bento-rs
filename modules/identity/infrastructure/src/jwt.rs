use std::fmt::Write as _;

use hmac::{Hmac, KeyInit, Mac};
use identity_domain::{AccessClaims, AccessTokens, SessionId, Subject};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use kernel::{AppError, Timestamp};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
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

/// What `kid` is made from: a label, so that it is unlike any other value
/// derived from the secret, such as the key of the attempt limits'
/// counts.
const KEY_ID_LABEL: &[u8] = b"bento identity access token key id";

/// How many bytes of the tag a `kid` holds: 8, written as 16 hex digits.
const KEY_ID_BYTES: usize = 8;

/// What reads the tokens that a secret signed, and what names the secret
/// in them, which tells nothing of it.
#[derive(Clone)]
struct Key {
    /// HMAC-SHA256, keyed with the secret, of [`KEY_ID_LABEL`].
    tag: [u8; 32],
    /// The `kid` of the tokens the secret signs: the tag's first
    /// [`KEY_ID_BYTES`] bytes, in lowercase hex.
    kid: String,
    decoding: DecodingKey,
}

impl Key {
    fn new(secret: &[u8]) -> Result<Self, AccessTokenSetupError> {
        let mut mac =
            Hmac::<Sha256>::new_from_slice(secret).expect("HMAC takes a key of any length");
        mac.update(KEY_ID_LABEL);
        let tag: [u8; 32] = mac.finalize().into_bytes().into();
        let kid = tag.iter().take(KEY_ID_BYTES).fold(
            String::with_capacity(2 * KEY_ID_BYTES),
            |mut hex, byte| {
                let _ = write!(hex, "{byte:02x}");
                hex
            },
        );
        Ok(Self {
            tag,
            kid,
            decoding: DecodingKey::from_secret(secret).map_err(AccessTokenSetupError::Key)?,
        })
    }
}

/// What the JWT carries: registered claims (RFC 7519), `sid`, and
/// `client_id` in a service account's token. What the caller may do is not
/// in the token; the authorizer decides on every request.
#[derive(Serialize, Deserialize)]
struct Claims {
    /// A user's id, or `service-account:<id>` for a service account, the
    /// OAuth client itself (RFC 9068, section 2.2). Releases before service
    /// accounts read `sub` as a user's id, and refuse a token whose `sub` is
    /// not one: a service account's token must never pass there for a user's.
    sub: String,
    /// Only in a service account's token: its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    client_id: Option<Uuid>,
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
/// signed before tokens named their secret, is checked with the current
/// secret alone.
#[derive(Clone)]
pub struct JwtAccessTokens {
    issuer: String,
    /// Signs every token, with the current secret.
    encoding: EncodingKey,
    /// The current secret: it reads what it signed, and the tokens without
    /// a `kid`.
    current: Key,
    /// The secrets that the current one replaced, and that still read the
    /// tokens they signed, each by its `kid`.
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
        validation.set_required_spec_claims(&["exp", "iat", "iss", "sub"]);
        validation.set_issuer(&[issuer]);
        Ok(Self {
            issuer: issuer.to_owned(),
            encoding: EncodingKey::from_secret(secret).map_err(AccessTokenSetupError::Key)?,
            current: Key::new(secret)?,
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
            let key = Key::new(secret)?;
            // Equal tags are equal secrets: HMAC-SHA256 tells them apart.
            if key.tag == self.current.tag {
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
        } else if Self::PUBLISHED_SECRETS
            .iter()
            .any(|published| published.as_bytes() == secret)
        {
            Some(Unfit::Published)
        } else {
            None
        }
    }

    /// The claims of `token`, if a secret that it may have been signed with
    /// signed it: the one its `kid` names, or, without a `kid`, the current
    /// one.
    fn verified(&self, token: &str) -> Option<Claims> {
        let decode = |key: &Key| {
            jsonwebtoken::decode::<Claims>(token, &key.decoding, &self.validation)
                .ok()
                .map(|data| data.claims)
        };
        // Read before the signature is checked, only to pick the secret
        // that checks it: a `kid` that names a secret which did not sign
        // the token fails that check.
        match jsonwebtoken::decode_header(token).ok()?.kid {
            None => decode(&self.current),
            Some(kid) => std::iter::once(&self.current)
                .chain(&self.previous)
                .filter(|key| key.kid == kid)
                .find_map(decode),
        }
    }
}

impl AccessTokens for JwtAccessTokens {
    fn sign(&self, claims: &AccessClaims) -> Result<String, AppError> {
        let (sub, client_id) = match claims.subject {
            Subject::User(id) => (id.to_string(), None),
            Subject::ServiceAccount(id) => (service_account_subject(id), Some(id)),
        };
        let claims = Claims {
            sub,
            client_id,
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
        let subject = match claims.client_id {
            None => Subject::User(Uuid::parse_str(&claims.sub).ok()?),
            Some(client) if claims.sub == service_account_subject(client) => {
                Subject::ServiceAccount(client)
            }
            // Never issued here: a token for a user, through a client.
            Some(_) => return None,
        };
        Some(AccessClaims {
            subject,
            session: claims.sid.map(SessionId::from_uuid),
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
            issued_at: now,
            expires_at: now + TimeDelta::minutes(15),
        }
    }

    #[test]
    fn reads_back_what_it_signed() {
        let tokens = JwtAccessTokens::new(SECRET, "bento").unwrap();
        for claims in [claims(), claims_of(Subject::ServiceAccount(Uuid::now_v7()))] {
            let token = tokens.sign(&claims).unwrap();

            assert_eq!(tokens.read(&token), Some(claims));
        }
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
            client_id: Some(Uuid::now_v7()),
            sid: None,
            iss: "bento".to_owned(),
            iat: Timestamp::now().timestamp(),
            exp: Timestamp::now().timestamp() + 60,
        };
        let key = EncodingKey::from_secret(SECRET).unwrap();
        let forged = jsonwebtoken::encode(&Header::new(Algorithm::HS256), &other, &key).unwrap();
        assert_eq!(tokens.read(&forged), None);
        other.client_id = Some(id);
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
    const PREVIOUS: &[u8] = b"bento-secret-bento-secret-bento-secret";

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

    /// ADR 0085: the first 8 bytes of HMAC-SHA256, keyed with the secret,
    /// of `bento identity access token key id`, in lowercase hex. Every
    /// instance, of every release, must make the same `kid` from a secret,
    /// or one refuses the tokens that another signs.
    #[test]
    fn a_kid_is_16_hex_digits_of_an_hmac_of_the_secret() {
        assert_eq!(kid(SECRET), "390615786ab254ea");
        assert_eq!(kid(PREVIOUS), "90904780c5cb0d13");
    }

    #[test]
    fn reads_what_a_listed_previous_secret_signed() {
        let claims = claims();
        let before = JwtAccessTokens::new(PREVIOUS, "bento").unwrap();
        let token = before.sign(&claims).unwrap();

        assert_eq!(rotated().read(&token), Some(claims.clone()));
        let several = JwtAccessTokens::new(SECRET, "bento")
            .unwrap()
            .accepting([OTHER, PREVIOUS])
            .unwrap();
        assert_eq!(several.read(&token), Some(claims));
        let unlisted = JwtAccessTokens::new(SECRET, "bento").unwrap();
        assert_eq!(unlisted.read(&token), None, "once it is no longer listed");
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
        let unknown = signed_with(SECRET, Some("0123456789abcdef"), &claims);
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

    /// Signed before tokens named their secret: read with the current one,
    /// so that the release that adds the `kid` signs nobody out.
    #[test]
    fn a_token_without_a_kid_is_read_with_the_current_secret_alone() {
        let tokens = rotated();
        let claims = claims();

        let current = signed_with(SECRET, None, &claims);
        let previous = signed_with(PREVIOUS, None, &claims);

        assert_eq!(tokens.read(&current), Some(claims));
        assert_eq!(tokens.read(&previous), None);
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
                "{message}"
            );
            assert!(!message.contains(secret), "never the secret: {message}");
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

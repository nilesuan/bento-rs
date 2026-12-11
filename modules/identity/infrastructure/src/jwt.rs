use identity_domain::{AccessClaims, AccessTokens, SessionId, Subject};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation};
use kernel::{AppError, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// An access-token setting that cannot work. Reported at startup.
#[derive(Debug, thiserror::Error)]
pub enum AccessTokenSetupError {
    #[error("the JWT secret must be at least {min} bytes long", min = JwtAccessTokens::MIN_SECRET_BYTES)]
    SecretTooShort,
    #[error(
        "the JWT secret is the example once published in .env.example, so anyone could sign \
         tokens with it; generate one with `openssl rand -base64 48`"
    )]
    PublishedSecret,
    #[error("invalid JWT key: {0}")]
    Key(#[source] jsonwebtoken::errors::Error),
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
#[derive(Clone)]
pub struct JwtAccessTokens {
    issuer: String,
    encoding: EncodingKey,
    decoding: DecodingKey,
    validation: Validation,
}

impl JwtAccessTokens {
    /// 256 bits, the size of the HMAC-SHA256 key.
    pub const MIN_SECRET_BYTES: usize = 32;

    /// Secrets that were published as examples, and are refused: anyone who
    /// has read them could sign a token for any user.
    const PUBLISHED_SECRETS: &[&str] = &["local-development-only-change-me-0123456789"];

    /// `issuer` goes in the `iss` claim, and tokens with another issuer
    /// are refused.
    pub fn new(secret: &[u8], issuer: &str) -> Result<Self, AccessTokenSetupError> {
        if secret.len() < Self::MIN_SECRET_BYTES {
            return Err(AccessTokenSetupError::SecretTooShort);
        }
        if Self::PUBLISHED_SECRETS
            .iter()
            .any(|published| published.as_bytes() == secret)
        {
            return Err(AccessTokenSetupError::PublishedSecret);
        }
        let mut validation = Validation::new(Algorithm::HS256);
        // The use case checks expiry against its clock, so tests can move time.
        validation.validate_exp = false;
        validation.set_required_spec_claims(&["exp", "iat", "iss", "sub"]);
        validation.set_issuer(&[issuer]);
        Ok(Self {
            issuer: issuer.to_owned(),
            encoding: EncodingKey::from_secret(secret).map_err(AccessTokenSetupError::Key)?,
            decoding: DecodingKey::from_secret(secret).map_err(AccessTokenSetupError::Key)?,
            validation,
        })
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
        jsonwebtoken::encode(&Header::new(Algorithm::HS256), &claims, &self.encoding)
            .map_err(AppError::internal)
    }

    fn read(&self, token: &str) -> Option<AccessClaims> {
        let claims = jsonwebtoken::decode::<Claims>(token, &self.decoding, &self.validation)
            .ok()?
            .claims;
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
            jsonwebtoken::decode::<EarlierClaims>(token, &tokens.decoding, &tokens.validation)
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

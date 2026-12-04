-- The users of an identity provider (Firebase, Auth0, Cognito, Entra ID,
-- Okta...) and the account each of them has here, made the first time they
-- call. Used when AUTH_PROVIDER=oidc.
CREATE TABLE identity.external_identities (
    -- The provider, as its tokens name it (`iss`).
    issuer TEXT NOT NULL,
    -- The user, as the provider names them (`sub`, or AUTH_OIDC_SUBJECT_CLAIM).
    subject TEXT NOT NULL,
    -- A users-module id. No foreign key: modules own their data.
    user_id UUID NOT NULL,
    linked_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (issuer, subject)
);
CREATE INDEX external_identities_user_idx ON identity.external_identities (user_id);

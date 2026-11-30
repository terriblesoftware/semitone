-- Signing in with an OpenID provider. An account may have a password, one
-- or more external identities, or both; the application never removes an
-- account's last way to sign in.
ALTER TABLE users ALTER COLUMN password_hash DROP NOT NULL;

CREATE TABLE external_identities (
    issuer     text        NOT NULL CHECK (char_length(issuer) BETWEEN 1 AND 255),
    subject    text        NOT NULL CHECK (char_length(subject) BETWEEN 1 AND 255),
    user_id    bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT external_identities_pkey PRIMARY KEY (issuer, subject),
    -- One identity per provider and account.
    CONSTRAINT external_identities_user_issuer_key UNIQUE (user_id, issuer)
);

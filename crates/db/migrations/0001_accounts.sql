-- Accounts and registration invites.
--
-- Every domain below mirrors a newtype in `semitone-domain` and enforces the
-- same invariant, so the database rejects anything the Rust types could not
-- represent, even rows written by hand. Constraint names are part of the
-- contract: `semitone-db` maps violations of them to typed errors.

-- ---------------------------------------------------------------------------
-- Types
-- ---------------------------------------------------------------------------

-- account::Username
CREATE DOMAIN username AS text
    CONSTRAINT username_format CHECK (VALUE ~ '^[A-Za-z0-9_-]{2,32}$');

-- account::DisplayName (trimmed, 1–64 characters, no control characters)
CREATE DOMAIN display_name AS text
    CONSTRAINT display_name_format CHECK (
        char_length(VALUE) BETWEEN 1 AND 64
        AND VALUE = btrim(VALUE)
        AND VALUE !~ '[[:cntrl:]]'
    );

-- account::EmailAddress (structural check only; see the Rust type)
CREATE DOMAIN email_address AS text
    CONSTRAINT email_address_format CHECK (
        char_length(VALUE) <= 254
        AND VALUE ~ '^[^@[:space:][:cntrl:]]+@[^@.[:space:][:cntrl:]][^@[:space:][:cntrl:]]*$'
        AND VALUE !~ '\.$'
    );

-- credentials::PasswordHash (PHC string format)
CREATE DOMAIN password_hash AS text
    CONSTRAINT password_hash_format CHECK (VALUE ~ '^\$[a-z0-9-]+\$');

-- invite::InviteCode (128 bits as lowercase hex)
CREATE DOMAIN invite_code AS text
    CONSTRAINT invite_code_format CHECK (VALUE ~ '^[0-9a-f]{32}$');

-- account::Role
CREATE TYPE user_role AS ENUM ('user', 'editor', 'admin');

-- ---------------------------------------------------------------------------
-- Tables
-- ---------------------------------------------------------------------------

CREATE TABLE users (
    id             bigint        GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username       username      NOT NULL,
    email          email_address,
    display_name   display_name,
    password_hash  password_hash NOT NULL,
    role           user_role     NOT NULL DEFAULT 'user',
    -- account::AccountStatus: NULL = active, set = disabled since.
    disabled_at    timestamptz,
    created_at     timestamptz   NOT NULL DEFAULT now()
);

-- Usernames and emails keep their casing but are unique case-insensitively.
CREATE UNIQUE INDEX users_username_key ON users (lower(username));
CREATE UNIQUE INDEX users_email_key ON users (lower(email));

CREATE TABLE invites (
    code        invite_code PRIMARY KEY,
    created_by  bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz,
    used_by     bigint      REFERENCES users (id) ON DELETE CASCADE,
    used_at     timestamptz,

    CONSTRAINT invites_expiry_after_creation CHECK (expires_at > created_at),
    -- invite::Redemption is all-or-nothing.
    CONSTRAINT invites_redemption_complete CHECK ((used_by IS NULL) = (used_at IS NULL)),
    -- An account is created from at most one invite.
    CONSTRAINT invites_used_by_key UNIQUE (used_by)
);

CREATE INDEX invites_created_at_idx ON invites (created_at DESC);

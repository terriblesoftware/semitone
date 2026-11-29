-- Instance-wide charts scan listens by time across every user; per-user
-- statistics keep using listens_user_started_idx.
CREATE INDEX listens_started_idx ON listens (started_at DESC);

-- People a user wants quick access to. Private to the bookmarker; nothing
-- is ever sent to them or to the bookmarked person.
CREATE TABLE bookmarks (
    user_id    bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    target_id  bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL,
    PRIMARY KEY (user_id, target_id),
    CONSTRAINT bookmarks_not_self CHECK (user_id <> target_id)
);

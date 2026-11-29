-- Tags describe works, people and recordings ("sonata", "piano",
-- "baroque", "historically informed"). Each tag has a kind, the facet it
-- belongs to when browsing. Users vote tags up or down; a tag applies
-- where its score is positive.
CREATE TYPE tag_kind AS ENUM ('form', 'instrument', 'era', 'other');

-- Canonical form (trimmed, lower case, single spaces) is the
-- application's (`tag::TagName`); the database holds it to that.
CREATE DOMAIN tag_name AS text
    CHECK (char_length(VALUE) BETWEEN 1 AND 40 AND VALUE = lower(VALUE) AND VALUE = btrim(VALUE));

CREATE TABLE tags (
    id         bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name       tag_name    NOT NULL CONSTRAINT tags_name_key UNIQUE,
    kind       tag_kind    NOT NULL,
    created_at timestamptz NOT NULL
);

-- One vote per user, tag and target; exactly one target column is set.
CREATE TABLE tag_votes (
    tag_id       bigint      NOT NULL REFERENCES tags (id) ON DELETE CASCADE,
    user_id      bigint      NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    work_id      bigint      REFERENCES works (id) ON DELETE CASCADE,
    person_id    bigint      REFERENCES persons (id) ON DELETE CASCADE,
    recording_id bigint      REFERENCES recordings (id) ON DELETE CASCADE,
    vote         smallint    NOT NULL CHECK (vote IN (-1, 1)),
    voted_at     timestamptz NOT NULL,
    CONSTRAINT tag_votes_one_target CHECK (num_nonnulls(work_id, person_id, recording_id) = 1)
);
CREATE UNIQUE INDEX tag_votes_work_key ON tag_votes (work_id, tag_id, user_id) WHERE work_id IS NOT NULL;
CREATE UNIQUE INDEX tag_votes_person_key ON tag_votes (person_id, tag_id, user_id) WHERE person_id IS NOT NULL;
CREATE UNIQUE INDEX tag_votes_recording_key ON tag_votes (recording_id, tag_id, user_id) WHERE recording_id IS NOT NULL;
CREATE INDEX tag_votes_tag_idx ON tag_votes (tag_id);

-- Each tag's score on each target, counting active accounts only.
CREATE VIEW tag_scores AS
SELECT v.tag_id, v.work_id, v.person_id, v.recording_id, sum(v.vote)::bigint AS score
FROM tag_votes v JOIN users u ON u.id = v.user_id
WHERE u.disabled_at IS NULL
GROUP BY v.tag_id, v.work_id, v.person_id, v.recording_id;

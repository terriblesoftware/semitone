-- A performance: one rendition of a work across its movements, e.g.
-- "Argerich / Abbado, BPO 1967". It groups the recordings (one per
-- movement, usually from one release) so listeners can compare whole
-- performances. Wiki-edited like the rest of the catalog.
CREATE TABLE performances (
    id         bigint      GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    work_id    bigint      NOT NULL REFERENCES works (id),
    title      title       NOT NULL,
    locked     boolean     NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX performances_work_idx ON performances (work_id);

ALTER TABLE recordings ADD COLUMN performance_id bigint REFERENCES performances (id);
CREATE INDEX recordings_performance_idx ON recordings (performance_id) WHERE performance_id IS NOT NULL;

ALTER TYPE entity_kind ADD VALUE 'performance';

-- Invariant: a recording joins only a performance of the work it belongs
-- to (the performance's work, or a work above it). Checked when a
-- recording changes, and after a work moves within the tree.
CREATE FUNCTION recording_performance_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.performance_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM work_ancestors a JOIN performances p ON p.id = NEW.performance_id
        WHERE a.work_id = NEW.work_id AND a.ancestor_id = p.work_id
    ) THEN
        RAISE EXCEPTION 'recording % is not part of the work of performance %', NEW.id, NEW.performance_id
            USING ERRCODE = 'check_violation', CONSTRAINT = 'recordings_performance_within_work';
    END IF;
    RETURN NEW;
END $$;
CREATE TRIGGER recordings_performance_guard BEFORE INSERT OR UPDATE OF performance_id, work_id ON recordings
    FOR EACH ROW EXECUTE FUNCTION recording_performance_guard();

CREATE FUNCTION work_move_performance_guard() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (
        SELECT 1 FROM work_ancestors sub
        JOIN recordings r ON r.work_id = sub.work_id
        JOIN performances p ON p.id = r.performance_id
        WHERE sub.ancestor_id = NEW.id
          AND NOT EXISTS (SELECT 1 FROM work_ancestors a WHERE a.work_id = r.work_id AND a.ancestor_id = p.work_id)
    ) THEN
        RAISE EXCEPTION 'moving work % would take grouped recordings out of their performance', NEW.id
            USING ERRCODE = 'check_violation', CONSTRAINT = 'recordings_performance_within_work';
    END IF;
    RETURN NULL;
END $$;
-- Named to sort after works_tree_move, so it sees the updated ancestry.
CREATE TRIGGER works_tree_performances AFTER UPDATE OF parent_id ON works
    FOR EACH ROW EXECUTE FUNCTION work_move_performance_guard();

-- Each user's time zone: what their "day", "week" and "evening" mean in
-- reports. Validated against the IANA database by the application
-- (`time_zone::TimeZoneName`); Postgres resolves the same names with
-- AT TIME ZONE when grouping listens by local time.
ALTER TABLE users
    ADD COLUMN time_zone text NOT NULL DEFAULT 'UTC'
        CONSTRAINT users_time_zone_format CHECK (time_zone ~ '^[A-Za-z0-9_+\-/]{1,64}$');

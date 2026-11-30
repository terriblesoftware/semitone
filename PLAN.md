# Music Scrobbler: Project Plan

Name: **Semitone**.

A self-hosted, multi-user listening tracker in the spirit of Last.fm. It tracks **exact
listening time** (ms precision) **and** classic scrobbles (play counts), and is built on a
**classical-music-aware catalog**:
composers → works (pieces) → recordings (performances) → source tracks (Spotify/Jellyfin items).

---

## 1. Goals and non-goals

### Goals
- Track listening time automatically from **Spotify** (live polling) and **Jellyfin** (covers
  Finamp and other Jellyfin clients).
- Store **milliseconds actually played**: pauses and skipped portions don't count.
- Keep a **shared public catalog** where many recordings roll up into one piece, movements roll up
  into the parent work, and works roll up into composers.
- Let **admins/editors** curate the catalog: merge, split, reassign, and edit, with a full audit
  history and undo.
- Support **multiple users** with registration (open, invite-only, or closed), login, roles, and privacy.
- Offer Last.fm-style **stats, charts, reports, and social features**.
- Ship as **one Rust binary plus Postgres**, deployable as a NixOS module (`services.semitone`).

### Non-goals (for v1)
- Playing music, or recommending music through an ML engine.
- Federation between instances. This could come later: ListenBrainz-compatible APIs make it
  easier.
- Mobile apps. The website should work well on phones.

---

## 2. What we take from Last.fm (and what we change)

| Last.fm feature | Our version |
|---|---|
| Scrobbles (track plays) | **Both**: exact listening time (summed in ms, shown as h:mm:ss) and scrobbles, with a toggle on every view |
| Artist / Album / Track | **Composer / Performer**, **Work (with movements)**, **Recording**, **Release (album)** |
| Profile with top artists/albums/tracks by period | Top composers, works, recordings, performers, and releases over 7d/30d/90d/180d/365d/all time/custom periods |
| Recent tracks + "Scrobbling now" | Recent listens with a live **Now playing** card that shows progress |
| Library | Per-user library of every entity with total time and scrobbles, first and last listen |
| Weekly charts | Weekly, monthly, and yearly charts, both per user and global |
| Listening reports | Weekly/monthly/yearly **reports**: total time, a listening clock (hour × weekday heatmap), new discoveries, streaks, longest session, and the most-listened-to recording of each work |
| Loved tracks | **Loved works and recordings** |
| Tags | Community tags with votes (genre, era such as *Baroque*, form such as *concerto*, instrumentation) |
| Friends / following, Taste-o-meter | Follow users, a **compatibility score** (cosine similarity of listening-time vectors per composer and work), shown only when you open it. **No activity feed**: following is a bookmark list, never a stream |
| Artist wiki / bio | Composer and performer bio, dates, and image, enriched from MusicBrainz/Wikidata |
| Scrobble editing / deleting | Users can delete or edit their own listens, or re-point a listen to another recording |
| Import (via third parties) | Built-in importers for **Spotify Extended Streaming History**, **Last.fm**, and **ListenBrainz** |
| API | A REST API with personal tokens and a **ListenBrainz-compatible submit endpoint**, so existing clients and plugins work |

New features that Last.fm can't offer because it doesn't model works:
- **"Recordings of this work"** pages that compare time and scrobbles per recording, for you and for everyone.
- **Movement completion**: e.g. "You've heard 3 of 4 movements of this recording".
- **Composer catalog browsing** (BWV, K., Op. numbers), with "unheard works" lists.
- **Performer stats**: conductors, orchestras, and soloists as their own charts.

---

## 3. Catalog model (the core of the project)

The catalog is a smaller version of MusicBrainz's model. We use MusicBrainz as the
seed and matching source but keep our own editable copy.

```
Person/Group ──(composer, lyricist, arranger)──► Work ◄──parent── Work (movement)
     │                                             ▲
     └──(performer, conductor, soloist, ensemble)──┐│
                                                   ▼│ recording_of
                                               Recording ◄──parent── Recording (movement)
                                                   ▲
                                                   │ resolves_to (nullable = unmatched)
                                              SourceTrack (spotify:track:…, jellyfin item …)
                                                   ▲
                                                   │
                                                 Listen (user, start, end, ms_played)
```

### Entities
- **Person**: an artist, composer, performer, conductor, orchestra, ensemble, or choir (`kind`).
  Has aliases, life dates, an MBID, and a Wikidata ID. A band and a composer are the same entity
  type. Only the *role* in a credit differs.
- **Work**: a piece or song. A work is a **node** that is either a **whole work** or a **movement**
  (a work with `parent_id` set). Movements are **optional**:
  - *Bohemian Rhapsody*: a work with no movements.
  - *Gymnopédies*: a work with three movements.
  - *Symphony No. 5, Op. 67* → *I. Allegro con brio* … *IV. Allegro*.
  Fields: title, catalog number, key, form, year composed, MBID. A cached `root_id` makes
  roll-ups fast. Covers are new recordings of the same work.
- **Recording**: one performance of **one work node**, which can be either a whole work or a single
  movement. Both kinds can exist for the same piece:
  - A single 32-minute track of the whole symphony is a recording of *Symphony No. 5*.
  - An album split into four tracks gives four recordings, one for each movement node.
  - An optional **performance group** (`parent_id` on recordings) ties the four movement recordings
    together as "Karajan / BPO 1963". This makes "you heard 3 of 4 movements of this performance"
    possible. It is not required.
  Credits list performers and their roles.
- **Release**: an album or other release, with cover art. A source track appears on a release.
- **SourceTrack**: a provider item (`provider`, `provider_id`, raw title/artists/album,
  duration, ISRC, MBIDs when available). It points to **one Recording**, or to none while unmatched.
- **Listen**: one listening event that belongs to a user and points to a **SourceTrack**, never directly to a
  recording.

### Composer, Performer, and the "Artist" headline
There are two stored roles. Each one means the same thing in every genre:
- **Composer** = who *wrote* it. Stored on the **work** as `work_credits`: composer, lyricist,
  librettist, arranger. For pop the songwriter is the composer, so Max Martin is a composer.
- **Performer** = who *played or sang* it. Stored on the **recording** as `recording_credits`:
  main performer, featured, soloist (+ instrument), conductor, ensemble, choir.

**Artist is not a stored role.** It is the **headline**: the name you would say for the piece.
Each work has `headline {composer, performer}`, and a recording can optionally override it:
- *Symphony No. 5*: the headline is the composer, so it shows as **Beethoven** — *Karajan / BPO*.
- *Anti-Hero*: the headline is the performer, so it shows as **Taylor Swift**.

This gives three person charts, and each one has a clear meaning:
- **Artists**: the headline names. Beethoven and Taylor Swift appear side by side, the way they would on Last.fm.
- **Composers**: always the writers. Only works that have composer credits count.
- **Performers**: always the players and singers.

Plus **Works / songs**, **Recordings**, and **Releases**.

**Import defaults.** Spotify only provides a flat "artists" list, so roles start out provisional:
- Each artist is added as a `performer` credit, and the headline is `performer`.
  This is the Last.fm-like default.
- If an artist is already a known composer in our catalog, they are credited as `composer`
  on the work instead, and the headline flips to `composer`.
  For example, "Johann Sebastian Bach, Glenn Gould" becomes composer Bach and performer Gould.
- MusicBrainz enrichment, or any user (wiki-style), can later correct the roles and the headline.
  Nothing about the listens changes.

### Aggregation rules (exact, no rounding)
- All time is stored and summed in **milliseconds**. Rounding happens **only when it is shown**:
  `1:32` + `3:43` + `1:25` + `2:52` + `2:23` = **11:55**, never "10 min".
  - Totals show as `11:55`, `3:04:17`, or `127 h 12 m` as the size grows.
  - Tooltips show the exact `h:mm:ss`.
- **Two metrics are first-class everywhere**: **time listened** and **scrobbles** (play count).
  Every chart, library, and profile has a toggle (`?metric=time|scrobbles`), and both
  numbers are shown side by side.
- A listen counts toward exactly **one recording**. That recording belongs to one work node.
- **Node totals**:
  - A **movement's** total is the listens to recordings of that movement.
  - A **whole work's** total is its own whole-work recordings **plus** all of its movements'
    recordings, so nothing is counted twice.
  - Scrobbles roll up the same way. A full listen to a 4-movement album version is **4 scrobbles**
    of the work, because each track is one scrobble. A full listen to a one-track version is **1 scrobble**.
    Time is the metric that makes these comparable, which is one reason to track it.
- **Person totals** sum over every listen where the person has a matching credit. For the Artist
  chart, the matching credit is the headline role. Each listen
  counts **once per person**, even if that person has several roles on it, such as composer and performer.

### Why listens point to source tracks
Merges and reassignments then only touch the catalog (`source_tracks.recording_id`,
`recordings.work_id`, …) and **never require rewriting user history**. Stats resolve through
the current catalog when queried, so a merge updates everyone's charts immediately.

### Merges, splits, and history
- Every catalog entity has `merged_into` (nullable). Merged entities redirect, so old URLs
  keep working.
- **Operations**: merge works, merge recordings, merge persons, move a recording to another work,
  attach a recording as a movement of a parent recording, split a work (move selected recordings out),
  re-point a source track, and edit fields and credits.
- Every operation writes an **edit** row (`actor`, `op`, `before`/`after` JSON, `reason`).
  The **history is public**, like Wikipedia's, and every edit can be **reverted**.
- **Wikipedia-style permissions**:
  - Any logged-in `user` can edit **directly**: fields, credits, aliases, tags, matching an
    unmatched source track, moving a recording to another work or movement, and creating movements.
  - **Structural, destructive operations** need `editor` or `admin`: merges, splits, and deletes.
    Users can **propose a merge** with one click, and it goes into a queue.
  - Admins can **lock** an entity so only editors can edit it, block users from editing,
    and promote users to editor.
  - New accounts are rate-limited on edits to prevent vandalism.
  - The first registered user becomes admin.
- **Recent changes** feed (`/edit/recent`) plus **review queues**:
  - *Unmatched source tracks*: auto-match failed or confidence was low.
  - *Suggested merges*: duplicates detected by matching titles, composers, and catalog numbers,
    plus merges that users proposed.

### Automatic matching pipeline
When a SourceTrack is first seen, an enrichment job runs:
1. **Direct IDs**: a Jellyfin item with MusicBrainz tags (from Picard) gives a Recording MBID → Work → Composer.
2. **ISRC**: the ISRC from Spotify is looked up in MusicBrainz (`/isrc/{isrc}`), which returns a recording and its works.
3. **Local fuzzy match**: `pg_trgm` similarity over normalized titles. The normalizer removes
   "Op. 67", "BWV 988", "I.", "- Remastered 2015", and similar noise, and keeps catalog numbers as structured data.
4. **Fallback**: create a provisional Work and Recording from the raw metadata and flag them for review.

MusicBrainz calls go through a **1 request/second rate-limited queue** with a proper User-Agent.
Results are cached. A large instance can optionally point at a local MusicBrainz mirror.

---

## 4. Measuring listening time

All providers feed a single **playback state engine**. Each provider emits snapshots:

```
Snapshot { user, source_track, is_playing, position_ms, observed_at, device }
```

The engine keeps one **active listen** per user and per connection:
- If the same track is still playing, add `min(position delta, wall-clock delta × 1.05)` when
  the delta is positive. This filters out seeks forward, and pauses add nothing.
- If the position goes backwards to near 0 on the same track, treat it as a **repeat**: close the
  listen and start a new one.
- If the track changes, close the old listen. If the last observed position was within one poll
  interval of the end, credit up to the full duration (this fixes the error a poll interval causes).
- Nothing playing, or a timeout, closes the listen.
- A listen is stored only if `ms_played ≥ min_listen_ms` (default 10 s, configurable).
- **Time listened** counts every stored listen.
- **Scrobbles** count only listens with `scrobbled = true`. The rule is the same as Last.fm's:
  `ms_played ≥ 50% of the duration` or `≥ 4 min`, and the track must be longer than 30 s.
  - A 2-minute skip partway through a 9-minute movement adds 2:00 of time but **no** scrobble.
  - Both thresholds can be set for the whole instance.

Active listens are written to the DB as they happen (status `active`). Now playing then survives a
restart, and the UI can show live progress.

### Spotify
- OAuth Authorization Code with PKCE. Scopes: `user-read-currently-playing`,
  `user-read-playback-state`, `user-read-recently-played`.
- **Adaptive polling** of `/me/player/currently-playing`: every 5–10 s while a track is
  playing, and every 30–60 s when idle.
- **Gap filling**: `/me/player/recently-played` (last 50) runs every few minutes and after downtime.
  Plays the poller missed are added as `estimated = true` with the full duration.
- Refresh tokens are **encrypted at rest** (AES-256-GCM, key from env).
- Limitation: listens in a Spotify private session are invisible to the API. Podcasts and episodes are
  ignored at first.
- **Spotify API constraints (2026)**: each instance operator registers their own Spotify app.
  In Development Mode the app owner needs **Spotify Premium**, the developer gets one client ID, and
  the app allows up to **25 authorized users** (raised from 5 in July 2026). The quota is counted per
  developer account. That's fine for a personal or friends instance. Users must be added manually
  in the Spotify dashboard, so the UI should explain this. The redirect URI must be HTTPS, or a
  loopback IP such as `127.0.0.1`.

### Spotify history import (important for listening time)
The GDPR **Extended Streaming History** export (`Streaming_History_Audio_*.json`) contains
`ts`, `ms_played`, and `spotify_track_uri`, which means **accurate listening time back to the account's creation**.
The importer creates listens with `source = spotify_import` and deduplicates them against live data
by time-window overlap.

### Jellyfin (+ Finamp)
Two ingestion modes, both supported:
1. **Session polling** (default): an admin registers a Jellyfin server (URL + API key). Users
   link their Jellyfin user by logging in through Jellyfin or with Quick Connect. The poller reads `/Sessions` for
   `NowPlayingItem`, `PlayState.PositionTicks`, and `IsPaused`. This works with every client,
   Finamp included, as long as the client reports playback to the server.
2. **Webhook push**: the Jellyfin Webhook plugin posts `PlaybackStart/Progress/Stop` to
   `/ingest/jellyfin/{server_token}`. Latency is lower and the server needs no polling.

The Jellyfin item metadata gives title, artists, album, duration, and often MusicBrainz IDs. That
makes matching much more reliable than with Spotify.

**Offline Finamp plays**: offline plays that never reach the server can't be observed live.
Finamp's beta can export its offline playback history to a file, so an **importer for that file**
is planned (format to be checked). It would be added once live ingestion works.

### Other sources
- A **ListenBrainz-compatible `POST /1/submit-listens`** endpoint authenticated with a user token.
  It instantly supports Navidrome, Pano Scrobbler, multi-scrobbler, and the Jellyfin ListenBrainz plugin.
  If a submission has no duration, ms_played is estimated from the track duration and marked `estimated`.
- **Last.fm import** (via their API, by username) and **ListenBrainz import** (JSON export).
  Both supply counts only, so listening time is estimated from the track duration.

---

## 5. Architecture

```
                ┌──────────────── single binary (tokio) ─────────────────┐
 Browser ─HTTP─►│ Axum router: web (HTML) · /api/v1 (JSON) · /1 (LB-compat)│
                │      │                                                  │
 Jellyfin ─hook►│ ingest ──► Playback engine ──► listens                  │
                │              ▲                                          │
                │ Pollers (Spotify, Jellyfin) — per-connection tasks      │
                │ Job runner (Postgres queue, SKIP LOCKED):               │
                │   enrichment/matching · imports · rollups · reports     │
                │ MusicBrainz client (rate-limited, cached)               │
                └───────────────────────────┬─────────────────────────────┘
                                            ▼
                                      PostgreSQL 16+
```

### Layering (enforced by crate boundaries)
```
domain  ← pure types + invariants, no I/O (parse, don't validate)
  ▲
 db     ← sqlx repositories; rows → domain types at the boundary; Postgres
  ▲       DOMAINs/enums/CHECKs mirror every domain invariant
 app    ← use cases: authorization, cross-entity invariants, transactions;
  ▲       grouped into per-area services (app.accounts(), app.admin(),
  ▲       app.spotify(), app.stats()); one error enum per use case
 web    ← axum handlers: parse request → call one use case → render
  ▲
server  ← config, wiring, lifecycle (the `semitone` binary)
```
Later milestones add sibling crates at the `app` level or below (`catalog`,
`providers`, `jobs`) rather than growing existing ones.

### Tech choices
| Concern | Choice | Notes |
|---|---|---|
| Web framework | **axum** + tower / tower-http | compression, tracing, timeouts, static files |
| DB | **PostgreSQL** + **sqlx** (compile-time checked queries, migrations) | `pg_trgm` for search and fuzzy matching. SQLite is not worth supporting because of the aggregation queries. |
| Frontend | **Server-rendered HTML: askama templates + htmx**, with a little JS for charts (uPlot or Chart.js, vendored) | Everything stays in one binary. No Node build step. Pages are fast. |
| Auth | **argon2id** password hashes (decoy-hash timing parity), **tower-sessions** (Postgres store, id cycled on sign-in), `SameSite=Lax` cookies | Optional OIDC login later |
| CSRF | **tower-http `CsrfLayer`**: Fetch-Metadata + Origin verification (the Go 1.25 scheme) | No token state; cannot be forgotten on a form |
| Background jobs | In-process tokio tasks + a `jobs` table queue | No Redis needed |
| HTTP client | reqwest (rustls) | |
| Spotify | Our own thin client (only ~4 endpoints are needed) | Avoids coupling to rspotify's endpoint churn |
| Config | Optional TOML (`SEMITONE_CONFIG`) + `SEMITONE_*` env (figment); unknown keys rejected | |
| Dev env & deployment | **Nix flake**: dev shell, package, NixOS module `services.semitone`, VM test | No Docker |
| Observability | `tracing` + an optional Prometheus `/metrics` | |
| Images | Cover art: Spotify CDN URLs, Jellyfin image proxy, Cover Art Archive. Cached on disk. | |

### Workspace layout
```
music-scrobbler/
├── flake.nix / flake.lock    dev shell, package, NixOS module, checks
├── nix/                      package.nix · module.nix · vm-test.nix
├── justfile                  dev tasks (local Postgres, run, test, lint, sqlx-prepare)
├── .sqlx/                    offline query cache (for sandboxed builds)
├── crates/
│   ├── domain/               pure domain types and invariants
│   ├── db/                   repositories + migrations/
│   ├── app/                  use cases
│   ├── web/                  axum routes, askama templates/, static/
│   └── server/               the `semitone` binary
│   (planned: catalog/, providers/, jobs/, api/)
└── PLAN.md
```

---

## 6. Database schema (first draft)

```sql
-- users & auth
users(id, username UNIQUE, email UNIQUE, password_hash, role {user,editor,admin},
      display_name, bio, avatar_path, timezone, privacy {public,followers,private},
      default_metric {time,scrobbles}, edit_blocked BOOL, created_at, disabled_at)
invites(code, created_by, used_by, expires_at)
api_tokens(id, user_id, name, token_hash, scopes, last_used_at, created_at)
-- tower-sessions table

-- provider connections
jellyfin_servers(id, name, base_url, api_key_enc, webhook_token, added_by, created_at)
connections(id, user_id, provider {spotify,jellyfin}, jellyfin_server_id NULL,
            external_user_id, access_token_enc, refresh_token_enc, token_expires_at,
            status {ok,error,revoked}, last_error, last_polled_at, created_at)

-- catalog
-- (every catalog table also has: locked BOOL, merged_into NULL, created_at, updated_at)
persons(id, name, sort_name, kind {person,group,orchestra,ensemble,choir},
        begin_date, end_date, mbid, wikidata_id, bio, image_url)
person_aliases(person_id, name, locale)
works(id, title, parent_id NULL,          -- NULL = whole work, set = movement of parent
      root_id, position NULL,              -- movement number / ordering
      catalog_number, key, form, composed_year, mbid, created_by)
work_ancestors(work_id, ancestor_id, depth)  -- closure table; makes "work incl. movements"
                                             -- roll-ups a single join, works for any depth
                                             -- (e.g. opera → act → scene)
work_aliases(work_id, title, locale)
work_credits(work_id, person_id,
             role {composer,lyricist,librettist,arranger}, ordinal)
-- works also get: headline {composer,performer} DEFAULT 'performer'
recordings(id, work_id NULL,              -- the work node it performs (whole work OR movement)
           group_id NULL,                  -- optional performance group (album-style split)
           title, year, duration_ms, mbid,
           headline_override NULL)          -- {composer,performer}; NULL = use work's
recording_groups(id, work_id, title, year)  -- "Karajan / BPO 1963 – Symphony No. 5"
recording_credits(recording_id, person_id, role {primary,featured,performer,conductor,
                  soloist,ensemble,choir}, instrument NULL, ordinal)
releases(id, title, release_date, cover_url, mbid, merged_into)
source_tracks(id, provider, provider_id, title_raw, artists_raw JSONB, album_raw,
              duration_ms, isrc, mb_recording_id, release_id, recording_id NULL,
              match_method, match_confidence, first_seen_at,
              UNIQUE(provider, provider_id))
isrcs(isrc, recording_id)

-- listening
listens(id, user_id, source_track_id, started_at, ended_at, ms_played BIGINT, duration_ms,
        scrobbled BOOL, estimated BOOL, source {spotify,jellyfin,lb_api,spotify_import,
        lastfm_import,lb_import,finamp_import}, connection_id, device, status {active,done},
        deleted_at)
  INDEX (user_id, started_at DESC), INDEX (source_track_id)
  -- partition by month (range on started_at) once it gets big

-- rollups (rebuildable from listens; keyed by source_track so merges don't invalidate)
daily_user_track(user_id, day, source_track_id, ms BIGINT, listens, scrobbles,
                 PRIMARY KEY(...))

-- social & curation
follows(follower_id, followee_id, created_at)
loves(user_id, entity_type, entity_id, created_at)
tags(id, name UNIQUE), entity_tags(entity_type, entity_id, tag_id, user_id)
edits(id, actor_id, op, entity_type, entity_id, before JSONB, after JSONB, reason,
      reverted_by NULL, created_at)
merge_proposals(id, author_id, entity_type, source_id, target_id, reason,
                status {open,accepted,rejected}, reviewer_id, created_at, resolved_at)
jobs(id, kind, payload JSONB, run_at, attempts, locked_until, last_error)
```

**Stats queries** join `daily_user_track → source_tracks → recordings → work_ancestors →
work_credits/recording_credits → persons`. They sum `ms` and `scrobbles` side by side.
Person totals use `COUNT/SUM` over `DISTINCT (listen, person)`, so a person with two roles
on one listen is counted once. A user's "day" is computed in that user's timezone when the rollup row is written. A timezone
change triggers a background rebuild. Global charts use materialized views that are refreshed every
few minutes.

---

## 7. Pages and API

### Web pages
- `/` landing (logged out) / home (logged in: your own now playing, this week's report and search; nobody else's activity)
- `/register`, `/login`, `/settings` (profile, privacy, timezone, connections, API tokens,
  import/export, delete account)
- `/user/{name}`: overview (time this week, top composers/works, recent listens, now playing)
- `/user/{name}/library/{artists|composers|performers|works|recordings|releases}`.
  Every list and chart takes `?period=` and `?metric=time|scrobbles`, and shows both columns.
- `/user/{name}/listens`: full history with filters and editing
- `/user/{name}/reports/{week|month|year}/{date}`
- `/user/{name}/compare/{other}`: compatibility
- `/composer/{id}`: bio, works catalog (tree), top recordings, top listeners, your stats
- `/work/{id}`: movements, **all recordings** of the whole work and of each movement, with
  time and scrobbles (global and yours), tags, and an edit button
- `/recording/{id}`, `/artist/{id}` (one person page with sections for composer and performer roles), `/release/{id}`
- `/charts`: global top artists, composers, performers, works, recordings (weekly / all time)
- `/search`
- `/admin`: users, roles, edit blocks, invites, instance settings, Jellyfin servers, job status
- `/edit/recent` (recent changes), `/edit/unmatched`, `/edit/merges` (proposals + side-by-side
  merge tool), `/{entity}/{id}/history` with revert

### JSON API (`/api/v1`, token or session auth)
- `GET /users/{name}/listens`, `/top/{entity}?period=`, `/now-playing`, `/stats/summary`
- `GET /composers/{id}`, `/works/{id}`, `/recordings/{id}`, `GET /search?q=`
- `POST /catalog/edit`, `/catalog/move`, `/catalog/merge-proposals` (any user);
  `POST /catalog/merge`, `/catalog/split` (editor+)
- `GET /export` (JSON/CSV of all of your listens)
- ListenBrainz compat: `POST /1/submit-listens`, `GET /1/validate-token`

---

## 8. Deployment

- **NixOS** (primary): import the flake's `nixosModules.default` and set `services.semitone`.
  With `database.createLocally = true` (the default), the module provisions PostgreSQL through
  `services.postgresql` and connects over the Unix socket with peer auth, so there are no passwords.
  The service runs as a hardened systemd unit.
- **Other systems**: `nix build` produces a single static-asset-embedded binary. Configure it with
  `SEMITONE_*` env vars or a TOML file, and point it at any PostgreSQL.
- Migrations run automatically at startup.
- Runs behind a reverse proxy (Caddy/nginx) for HTTPS. HTTPS is required for the Spotify OAuth
  callback, and `https` public URLs make session cookies `Secure`.
- Secrets (e.g. a remote DB URL, Spotify client secret) go through `environmentFile` and never
  enter the Nix store.
- Backup: `pg_dump`. A built-in "export everything" option is available for each user (M3).

---

## 9. Roadmap

**Milestone 0: Skeleton** (foundation) — ✅ done 2026-11-29
- Layered workspace, typed config, axum server, sqlx + migrations, tracing
- Users: register/login/logout, sessions, CSRF, roles, founder = admin, registration modes,
  invites, admin user management with last-admin protection, profile & settings pages
- Base layout/templates and htmx
- Nix flake: dev shell with local Postgres, package, NixOS module, VM test

**Milestone 1: Spotify → time + scrobbles** (first useful version), done 2026-11-29
- Spotify OAuth (authorization code + PKCE). Tokens are sealed at rest with XChaCha20-Poly1305,
  bound to their purpose.
- The poller is scheduled from the database: due accounts are claimed with leases, intervals
  adapt (≤ 10 s while playing, tighter near the end of a track), and failures back off.
  Revocation stops polling.
- A pure **playback engine** in `domain`: pauses, seeks, repeats and track changes, with the
  interval split between tracks and no overlapping listens. The DB enforces this too, through
  the `listens_no_overlap` exclusion constraint.
- Minimal catalog: SourceTrack → auto-created Work + Recording. Spotify artists become
  performers with headline = performer, and known composers are promoted. Tracks with the same
  ISRC are one recording.
- Profile page: now playing (refreshed by htmx), totals, top artists/works/recordings by period
  with a time/scrobbles ranking, and recent listens.
- NixOS module: `secretKeyFile`, `spotify.*`, with secrets passed as systemd credentials.
- *Deferred, since done*: gap filling (M3) and per-user time zones (M4).

**Milestone 2: Real catalog** — done 2026-11-29
- Work tree: movements under whole works, with a closure table maintained by triggers and
  cycles refused by the database (`works_no_cycles`). Totals and rankings roll up to the whole
  work, and movements inherit composers from their ancestors.
- Ingestion parses classical titles (`Symphony No. 5, Op. 67: I. Allegro`): catalog numbers
  (BWV/K./Op./Hob./D./RV/…), movement numerals, and edition markers stripped.
- Wiki-style editing: typed `CatalogEdit`s, each a compare-and-set against the value the editor
  saw. History is kept with authors, and revert is the inverse edit with the same conflict
  detection. Locks are editor-only and bind bots too, and new accounts have an edit quota.
- Merges move every reference and leave redirects. Users propose merges and editors decide.
- Pages: artist / work / recording with inline edit forms, entity history, recent changes,
  merge proposals, and trigram search. Profile rankings link into the catalog.
- MusicBrainz enrichment (opt-in): a durable Postgres job queue with leases and backoff, and
  a rate-limited client following ISRC → recording → work → composers/parent work. Findings are
  applied as edits attributed to MusicBrainz. Duplicates become merge proposals, never
  automatic merges.
- *Deferred, since done*: recording groups (performances), the unmatched-tracks page, and
  creating works and movements in the UI (see "Finishing").

**Milestone 3: Imports & more sources**: done 2026-11-29
- Every listen records its provenance (`live`, `history_import`, `submitted`, `gap_fill`) and
  whether its time is estimated. **Measurements replace estimates**: recording an exact listen
  first removes any estimated listens it overlaps, under a savepoint.
- Spotify extended streaming history import. Uploads are staged, then a resumable background
  job resolves unknown tracks via `/tracks/{id}` (once each) and records exact listens.
  Re-imports are idempotent through `listens_no_overlap`.
- Gap filling from `recently-played` every 30 min. Plays are recorded as estimated full-track
  listens, a cursor prevents reprocessing, and failures don't block live tracking.
- Personal API tokens (shown once, stored as SHA-256) and a ListenBrainz-compatible
  `POST /1/submit-listens` / `GET /1/validate-token`. Submitted tracks get stable identities
  from the MBID or a digest of the normalised metadata.
- Jellyfin (covers Finamp): admins register servers with an API key (sealed). Users link by
  signing in once (the password is not stored). One `/Sessions` poll per server feeds the
  playback engine, for exact time.
- Ingestion is provider-neutral: every source becomes a `ProviderTrack`.
- Streaming export of all listens as CSV (RFC 4180, formula-defused) or JSON Lines.
- *Deferred, since done*: Last.fm, ListenBrainz and Finamp imports, and MusicBrainz ids from
  Jellyfin (see "Finishing"). The Jellyfin client was checked against Jellyfin's source and
  API spec; a run against a live server remains for whoever deploys it first.

**Milestone 4: Stats & reports**: done 2026-11-29
- Per-user IANA time zones, validated against jiff's bundled database. Each user's days,
  weeks and hours follow their zone, and times are shown on the viewer's clock.
- Weekly, monthly and yearly reports on calendar periods:
  - totals and the change from the previous period
  - day-by-day bars, the busiest day and the longest streak
  - a weekday × hour listening clock
  - top lists, and artists heard for the first time
- Instance-wide charts (`/charts`) by period and metric. Disabled accounts are excluded.
- Work pages compare recordings, with the viewer's own time next to everyone's.
- Statistics queries take a `Scope` (one user or everyone) and a `TimeWindow`.
- *Deferred, since done*: custom date ranges, movement completion, comparing performances,
  and (once measured) the listening rollup (see "Finishing").

**Milestone 5: Social & polish**: done 2026-11-29
- **Nothing is pushed to the user.** No activity feed, notifications, unread counts, infinite
  scroll or recommendation stream. Discovery is something the user starts.
- Privacy: profiles are public, members-only or private, under one domain rule
  (`User::profile_visible_to`). Private listening is also left out of charts, catalog totals
  and "who listens", through one SQL definition (`sharing_users`).
- Loves for recordings (a performance) and works (a piece).
- Bookmarks instead of following: a private list with no stream, where nobody is told.
- Compatibility on request: cosine similarity of listening time per artist, plus the artists
  and works two people share.
- Tags on works, people and recordings:
  - each tag has a kind: form/genre, instrument, era/style or other
  - users vote up or down, and a tag applies while its score is positive
  - votes follow catalog merges
- Browse (`/browse`): works or artists, filtered by tags (AND), composer, and heard or not yet
  heard. Sorted by title, everyone's listening or yours. The URL holds the whole state.
- "Who listens" on work and artist pages, limited to profiles the viewer may see.

**Finishing**: done 2026-11-30. Everything deferred above:
- Create works and movements from the UI. A movement is two edits (creation, placement)
  applied atomically.
- Performances group a work's movement recordings:
  - albums are grouped automatically on ingest
  - wiki-edited, revertible and lockable
  - Postgres enforces that a recording joins only a performance of its own work
  - work pages compare performances and show movement completion
- Custom date ranges (`DateRange`, `Span`) for profiles and charts.
- History imports:
  - ListenBrainz exports (a ZIP of JSON Lines)
  - Last.fm (`user.getRecentTracks`, durations from `track.getInfo`)
  - Finamp's offline listen log (verified from its source), matched through Jellyfin items
- Provider-named MusicBrainz recordings (Jellyfin `MusicBrainzRecording`, submissions) speed up
  ingest and enrichment.
- Prometheus metrics on a private listener, and an OpenAPI 3.1 document for the submission
  API, tested against the router.
- OpenID Connect sign-in:
  - PKCE, state and nonce, with full ID-token validation
  - passwordless accounts, and linking and unlinking providers
  - the last way to sign in can never be removed
- Unmatched provider tracks can be listed and rematched, and wrong matches fixed.
- Performance, measured at a million listens:
  - a trigger-maintained `source_track_totals` rollup, which respects privacy
  - per-recording pre-aggregation for rankings
  - per-entity index walks for totals
  - set-based browse filters
  
  Every page stays under about 0.3 s; work pages went from 1 s to 10 ms.

---

## 10. Decisions (confirmed 2026-11-29)
1. **Frontend**: server-rendered askama + htmx. Pages are mostly static. Small htmx swaps handle
   toggles, filters, and edit forms. There is no live-updating UI beyond an optional
   now-playing refresh.
2. **Credits**: there are two stored roles, Composer (on the work) and Performer (on the recording).
   "Artist" is the **headline**, chosen for each work (`composer` or `performer`, default `performer`).
   This gives three charts: Artists, Composers, and Performers.
3. **Thresholds**: store listens ≥ 10 s. A scrobble requires ≥ 50% of the track or ≥ 4 min.
4. **Editing**: Wikipedia-style. Any user edits directly, with public history and revert.
   Merges, splits, and deletes are editor or admin only, and users can propose them.
5. **Name**: **Semitone**.
6. **Precision**: time is stored and summed in ms and rounded only when shown. Time and
   scrobbles are equal metrics throughout.

---

## Sources consulted
- Spotify Dev Mode changes: <https://developer.spotify.com/blog/2026-02-06-update-on-developer-access-and-platform-security>,
  <https://developer.spotify.com/documentation/web-api/tutorials/february-2026-migration-guide>,
  <https://developer.spotify.com/blog/2026-07-23-web-api-quota-updates>
- Jellyfin webhook scrobbling (multi-scrobbler docs): <https://www.github.com/FoxxMD/multi-scrobbler/blob/master/docsite/docs/configuration/configuration.md>
- Finamp offline history discussion: <https://github.com/jmshrv/finamp/discussions/926>
- Jellyfin ListenBrainz plugin notes on offline playback: <https://github.com/lyarenei/jellyfin-plugin-listenbrainz/blob/main/doc/configuration.md>

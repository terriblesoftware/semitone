# Semitone

A self-hosted music scrobbler, in the spirit of Last.fm, that tracks **how long you actually
listen** (to the millisecond) as well as classic scrobbles. It understands music the way it is
written: composers, works and their movements, and the many recordings of each.

> **Status:** Milestones 0–5 are complete:
> - accounts, invites and administration
> - **Spotify tracking**: exact listening time and scrobbles, now playing, and top artists,
>   works and recordings
> - a **shared, wiki-editable catalog**: works with movements, composers vs. performers,
>   history and revert, merges, search, and optional MusicBrainz enrichment
> - **more sources**:
>   - Spotify streaming-history import
>   - gap filling
>   - **Jellyfin/Finamp**
>   - a ListenBrainz-compatible submit API for other players
> - export of your full history
> - **reports and charts**:
>   - weekly, monthly and yearly reports in your own time zone, with a listening clock,
>     streaks and discoveries
>   - instance-wide charts
>   - comparing a work's recordings
> - **performances**: compare whole renditions of a work, and see which movements you've heard
> - **imports** from Spotify, ListenBrainz, Last.fm and Finamp's offline log
> - **OpenID Connect** sign-in, **Prometheus** metrics, and an **OpenAPI** description of the submission API
> - **people and discovery, without feeds**:
>   - public, members-only or private profiles
>   - loves and voted tags
>   - private bookmarks and compatibility on request
>   - browsing by tag, composer and "heard or not yet"
>
> See [`PLAN.md`](PLAN.md) for the design and roadmap.

## Deploying on NixOS

```nix
# flake.nix
inputs.semitone.url = "git+https://…/semitone";

# configuration.nix
{ inputs, ... }: {
  imports = [ inputs.semitone.nixosModules.default ];

  services.semitone = {
    enable = true;
    publicUrl = "https://music.example.org";
    registration = "invite-only";      # "open" | "invite-only" | "closed"
    # database.createLocally = true;   # default: local PostgreSQL over peer auth

    secretKeyFile = "/run/secrets/semitone-secret-key";  # head -c 32 /dev/urandom | base64
    spotify = {
      enable = true;
      clientId = "…";
      clientSecretFile = "/run/secrets/spotify-client-secret";
    };
    musicbrainz.enable = true;         # look new tracks up in MusicBrainz (sends ISRCs)
  };

  services.caddy.virtualHosts."music.example.org".extraConfig =
    "reverse_proxy 127.0.0.1:8080";
}
```

The first account registered on a fresh instance becomes its administrator, whatever the
registration policy says. That administrator can then issue invites from `/admin`.

### Connecting Spotify

1. Create an app at <https://developer.spotify.com/dashboard>. Select the **Web API** and
   add the redirect URI `https://<your public_url>/connections/spotify/callback`.
2. Spotify only accepts `https` redirect URIs, or `http` to a loopback IP such as
   `http://127.0.0.1:8080`. It never accepts `localhost`. Semitone refuses to start with a
   `public_url` that Spotify would reject.
3. In Development Mode the app owner needs Spotify Premium. Every listener must be added under
   **User Management** (up to 25 users). Spotify refuses unlisted accounts, and the settings
   page then shows Spotify's reason.
4. Users connect from **Settings → Spotify**. Semitone asks only for read access to playback.

OAuth tokens are encrypted at rest (XChaCha20-Poly1305) with `secret_key`. Losing the key
only means users have to reconnect.

### Configuration reference

The binary reads an optional TOML file named by `SEMITONE_CONFIG`, then `SEMITONE_*`
environment variables. Unknown keys are rejected.

| Key | Default | |
|---|---|---|
| `database_url` | *(required)* | e.g. `postgres:///semitone?host=/run/postgresql&user=semitone` |
| `database_max_connections` | `10` | |
| `bind` | `127.0.0.1:8080` | |
| `public_url` | `http://127.0.0.1:8080` | Site root only; `https` makes cookies `Secure` |
| `registration` | `invite-only` | `open`, `invite-only` or `closed` |
| `secret_key` / `secret_key_file` | | 32 random bytes, base64. Encrypts tokens at rest. Required for Spotify |
| `spotify_client_id` | | Enables Spotify tracking |
| `spotify_client_secret` / `spotify_client_secret_file` | | |
| `musicbrainz_contact` | | Enables MusicBrainz enrichment; a URL or email where MusicBrainz can reach you |
| `musicbrainz_url` | `https://musicbrainz.org/ws/2/` | A mirror, if you run one |
| `oidc_issuer`, `oidc_client_id`, `oidc_client_secret` (or `_file`) | | Enables signing in with an OpenID provider; register `<public_url>/login/oidc/callback` as its redirect URI |
| `oidc_name` | `single sign-on` | What the sign-in button calls the provider |
| `metrics_bind` | | Serves Prometheus metrics at `/metrics` on this address (keep it private) |
| `lastfm_api_key` (or `_file`) | | Enables Last.fm history imports and track-length lookups for imports |

## Development

Everything you need is in the dev shell. You don't need Docker or a system Postgres.

```sh
nix develop          # Rust toolchain, just, PostgreSQL, sqlx-cli
cp .env.example .env
just run             # starts a project-local Postgres in .dev/, then the server
just check           # fmt + clippy (-D warnings) + all tests
just sqlx-prepare    # after changing any SQL query: refresh .sqlx/ for offline builds
nix flake check      # package build + NixOS VM integration test
```

### Architecture

```
domain → db → app → web → server
              ▲
              spotify, musicbrainz (typed API clients)
```

- **domain**: pure types. Each one upholds its invariants at construction. Includes the
  **playback engine**, which turns player snapshots into listens with exact listening time.
- **db**: Postgres repositories. The schema's domains and constraints mirror the Rust invariants.
- **app**: use cases. Each has its own error type.
- **web**: thin axum handlers that render askama templates enhanced with htmx.
- **server**: configuration and lifecycle.

See [`PLAN.md` §5](PLAN.md#5-architecture) for details.

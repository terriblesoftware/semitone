# Semitone

A self-hosted music scrobbler, in the spirit of Last.fm, that tracks **how long you actually
listen** (to the millisecond) as well as classic scrobbles. It understands music the way it is
written: composers, works and their movements, and the many recordings of each.

> **Status:** Milestone 0 is complete: accounts, sessions, registration policy and invites, admin
> tools, and Nix deployment. Spotify tracking is next. See [`PLAN.md`](PLAN.md) for the design
> and roadmap.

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
  };

  services.caddy.virtualHosts."music.example.org".extraConfig =
    "reverse_proxy 127.0.0.1:8080";
}
```

The first account registered on a fresh instance becomes its administrator, whatever the
registration policy says. That administrator can then issue invites from `/admin`.

### Configuration reference

The binary reads an optional TOML file named by `SEMITONE_CONFIG`, then `SEMITONE_*`
environment variables. Unknown keys are rejected.

| Key | Default | |
|---|---|---|
| `database_url` | *(required)* | e.g. `postgres:///semitone?host=/run/postgresql&user=semitone` |
| `database_max_connections` | `10` | |
| `bind` | `127.0.0.1:8080` | |
| `public_url` | `http://localhost:8080` | Site root only; `https` makes cookies `Secure` |
| `registration` | `invite-only` | `open`, `invite-only` or `closed` |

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
```

- **domain**: pure types. Each one upholds its invariants at construction.
- **db**: Postgres repositories. The schema's domains and constraints mirror the Rust invariants.
- **app**: use cases. Each has its own error type.
- **web**: thin axum handlers that render askama templates enhanced with htmx.
- **server**: configuration and lifecycle.

See [`PLAN.md` §5](PLAN.md#5-architecture) for details.

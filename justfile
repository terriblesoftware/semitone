# Semitone development tasks. Run inside `nix develop` (or via direnv).

set dotenv-load

pgdata := justfile_directory() / ".dev/postgres"
pgport := "54320"

default:
    @just --list

# Start a project-local PostgreSQL (initialising it on first run).
db-start:
    #!/usr/bin/env bash
    set -euo pipefail
    if [ ! -d "{{pgdata}}" ]; then
        initdb --pgdata="{{pgdata}}" --username=semitone --auth=trust --encoding=UTF8 --no-locale >/dev/null
    fi
    if ! pg_ctl --pgdata="{{pgdata}}" status >/dev/null 2>&1; then
        pg_ctl --pgdata="{{pgdata}}" --log="{{pgdata}}/server.log" \
            --options="-p {{pgport}} -k {{pgdata}} -c listen_addresses=localhost" start >/dev/null
    fi
    psql -h localhost -p {{pgport}} -U semitone -d postgres -tAc \
        "SELECT 1 FROM pg_database WHERE datname = 'semitone'" | grep -q 1 \
        || createdb -h localhost -p {{pgport}} -U semitone semitone
    echo "postgres running on localhost:{{pgport}}"

# Stop the project-local PostgreSQL.
db-stop:
    pg_ctl --pgdata="{{pgdata}}" stop

# Open a psql shell on the dev database.
psql:
    psql -h localhost -p {{pgport}} -U semitone semitone

# Run the server against the dev database.
run: db-start
    cargo run -p semitone-server

fmt:
    cargo fmt --all

lint:
    cargo clippy --workspace --all-targets -- -D warnings

test: db-start
    cargo test --workspace

# Refresh the offline query cache (.sqlx/) used by builds without a database.
# Invokes the dev shell's cargo-sqlx directly, so a stale global install in
# ~/.cargo/bin cannot shadow it.
sqlx-prepare: db-start
    CARGO="$(command -v cargo)" cargo-sqlx sqlx prepare --workspace -- --all-targets

check: fmt lint test

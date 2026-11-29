{
  lib,
  rustPlatform,
}:

let
  manifest = (lib.importTOML ../Cargo.toml).workspace.package;
in
rustPlatform.buildRustPackage {
  pname = "semitone";
  inherit (manifest) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
      ../.sqlx
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  # Queries are checked at compile time against the committed `.sqlx/`
  # cache; the build sandbox has no database.
  env.SQLX_OFFLINE = "true";

  cargoBuildFlags = [ "--package=semitone-server" ];
  # Only database-free tests run here; the database-backed suites run in the
  # dev shell (`just test`) and the VM test exercises the deployed service.
  cargoTestFlags = [
    "--workspace"
    "--lib"
    "--bins"
  ];

  meta = {
    description = "Self-hosted music scrobbler that tracks listening time";
    license = lib.licenses.agpl3Plus;
    mainProgram = "semitone";
    platforms = lib.platforms.unix;
  };
}

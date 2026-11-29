{
  lib,
  rustPlatform,
  pkg-config,
  aws-lc,
  cacert,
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

  # TLS (rustls) uses aws-lc as its single crypto provider, linked from
  # nixpkgs rather than compiled from vendored C sources.
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [ aws-lc ];

  # Queries are checked at compile time against the committed `.sqlx/`
  # cache; the build sandbox has no database.
  env.SQLX_OFFLINE = "true";

  # HTTP clients built in unit tests load the system's CA roots (they only
  # ever talk to local mock servers).
  nativeCheckInputs = [ cacert ];
  preCheck = ''
    export SSL_CERT_FILE=${cacert}/etc/ssl/certs/ca-bundle.crt
  '';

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

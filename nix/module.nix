# NixOS module: `services.semitone`.
#
# Imported through the flake as `semitone.nixosModules.default`; `self` is
# the flake, so the package defaults to the one this flake builds.
self:
{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.semitone;
  inherit (lib)
    mkEnableOption
    mkIf
    mkOption
    mkPackageOption
    optional
    optionalAttrs
    types
    ;

  localDatabaseUrl = "postgres:///${cfg.database.name}?host=/run/postgresql&user=${cfg.user}";
in
{
  options.services.semitone = {
    enable = mkEnableOption "Semitone, a self-hosted music scrobbler";

    package = mkPackageOption self.packages.${pkgs.stdenv.hostPlatform.system} "default" {
      pkgsText = "semitone.packages.\${system}";
    };

    listenAddress = mkOption {
      type = types.str;
      default = "127.0.0.1";
      description = "Address to listen on. Put a TLS-terminating reverse proxy in front.";
    };

    port = mkOption {
      type = types.port;
      default = 8080;
      description = "Port to listen on.";
    };

    publicUrl = mkOption {
      type = types.str;
      example = "https://music.example.org";
      description = ''
        The externally visible root URL of this instance. Must be the site
        root (no sub-path). An `https` URL makes session cookies `Secure`.
      '';
    };

    registration = mkOption {
      type = types.enum [
        "open"
        "invite-only"
        "closed"
      ];
      default = "invite-only";
      description = ''
        Who may create accounts. The very first account is always allowed
        and becomes the administrator, whatever this is set to.
      '';
    };

    database = {
      createLocally = mkOption {
        type = types.bool;
        default = true;
        description = ''
          Provision a local PostgreSQL database and role via
          `services.postgresql`, connecting over the Unix socket with peer
          authentication (no password).
        '';
      };

      name = mkOption {
        type = types.str;
        default = "semitone";
        description = "Database name when {option}`services.semitone.database.createLocally` is set.";
      };

      maxConnections = mkOption {
        type = types.ints.positive;
        default = 10;
        description = "Maximum size of the database connection pool.";
      };
    };

    secretKeyFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = "/run/secrets/semitone-secret-key";
      description = ''
        File containing the instance's secret key: 32 random bytes, base64
        encoded (`head -c 32 /dev/urandom | base64`). It encrypts secrets at
        rest (Spotify tokens, Jellyfin API keys), so keep it safe: losing it
        means services must be reconnected. Required by
        {option}`services.semitone.spotify.enable`; also lets admins register
        Jellyfin servers.
        Passed to the service as a systemd credential, never via the Nix store.
      '';
    };

    spotify = {
      enable = mkEnableOption "listening tracking via Spotify";

      clientId = mkOption {
        type = types.str;
        example = "0123456789abcdef0123456789abcdef";
        description = ''
          Client id of a Spotify app registered at
          <https://developer.spotify.com/dashboard>. Its redirect URI must be
          `''${publicUrl}/connections/spotify/callback`. In development mode,
          each user must also be added to the app's user list.
        '';
      };

      clientSecretFile = mkOption {
        type = types.path;
        example = "/run/secrets/spotify-client-secret";
        description = "File containing the Spotify app's client secret.";
      };
    };

    musicbrainz = {
      enable = mkEnableOption ''
        catalog enrichment from MusicBrainz: newly seen tracks are looked up
        by ISRC to find their works, movements and composers. Sends track
        ISRCs to musicbrainz.org (rate-limited to one request per second)
      '';

      contact = mkOption {
        type = types.str;
        default = cfg.publicUrl;
        defaultText = lib.literalExpression "config.services.semitone.publicUrl";
        example = "admin@music.example.org";
        description = "How MusicBrainz can reach this instance's operator (their usage policy requires one).";
      };
    };

    oidc = {
      enable = mkEnableOption "signing in with an OpenID Connect provider (Authelia, Authentik, Keycloak, …)";
      issuer = mkOption {
        type = types.str;
        example = "https://auth.example.org";
        description = "The provider's issuer URL (where `/.well-known/openid-configuration` lives).";
      };
      clientId = mkOption {
        type = types.str;
        description = "The client id registered for Semitone at the provider.";
      };
      clientSecretFile = mkOption {
        type = types.path;
        description = "File containing the client secret. Passed as a systemd credential.";
      };
      name = mkOption {
        type = types.str;
        default = "single sign-on";
        example = "Authelia";
        description = "What the sign-in button calls the provider.";
      };
    };

    metrics = {
      enable = mkEnableOption "Prometheus metrics at `/metrics` on a separate, private listener";
      listenAddress = mkOption {
        type = types.str;
        default = "127.0.0.1";
        description = "Address the metrics listener binds to. Keep it private.";
      };
      port = mkOption {
        type = types.port;
        default = 9464;
        description = "Port of the metrics listener.";
      };
    };

    lastfm.apiKeyFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = "/run/secrets/semitone-lastfm-api-key";
      description = ''
        File containing a Last.fm API key (create one at
        <https://www.last.fm/api/account/create>). Lets users import their
        Last.fm scrobbles, and looks up track lengths that imports lack.
        Passed to the service as a systemd credential.
      '';
    };

    environmentFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = "/run/secrets/semitone.env";
      description = ''
        File of `KEY=value` lines added to the service environment, for
        secrets that must not enter the Nix store, e.g.
        `SEMITONE_DATABASE_URL=postgres://user:password@host/db` when not
        using {option}`services.semitone.database.createLocally`.
      '';
    };

    logLevel = mkOption {
      type = types.str;
      default = "info,sqlx::postgres::notice=warn";
      example = "info,semitone_app=debug";
      description = "`RUST_LOG` filter directives.";
    };

    openFirewall = mkOption {
      type = types.bool;
      default = false;
      description = "Open {option}`services.semitone.port` in the firewall.";
    };

    user = mkOption {
      type = types.str;
      default = "semitone";
      description = "System user (and, with a local database, PostgreSQL role) to run as.";
    };

    group = mkOption {
      type = types.str;
      default = "semitone";
      description = "System group to run as.";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.database.createLocally || cfg.environmentFile != null;
        message = ''
          services.semitone: without database.createLocally, provide
          SEMITONE_DATABASE_URL through services.semitone.environmentFile.
        '';
      }
      {
        assertion = cfg.spotify.enable -> cfg.secretKeyFile != null;
        message = "services.semitone: spotify.enable requires secretKeyFile (it encrypts Spotify tokens).";
      }
      {
        assertion = !cfg.database.createLocally || cfg.database.name == cfg.user;
        message = ''
          services.semitone: with database.createLocally, database.name must
          equal user, so that the role owns its database (ensureDBOwnership).
        '';
      }
    ];

    users.users = optionalAttrs (cfg.user == "semitone") {
      semitone = {
        isSystemUser = true;
        inherit (cfg) group;
      };
    };
    users.groups = optionalAttrs (cfg.group == "semitone") { semitone = { }; };

    services.postgresql = mkIf cfg.database.createLocally {
      enable = true;
      ensureDatabases = [ cfg.database.name ];
      ensureUsers = [
        {
          name = cfg.user;
          ensureDBOwnership = true;
        }
      ];
    };

    networking.firewall.allowedTCPPorts = optional cfg.openFirewall cfg.port;

    systemd.services.semitone = {
      description = "Semitone music scrobbler";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ] ++ optional cfg.database.createLocally "postgresql.service";
      requires = optional cfg.database.createLocally "postgresql.service";

      environment = {
        SEMITONE_BIND = "${cfg.listenAddress}:${toString cfg.port}";
        SEMITONE_PUBLIC_URL = cfg.publicUrl;
        SEMITONE_REGISTRATION = cfg.registration;
        SEMITONE_DATABASE_MAX_CONNECTIONS = toString cfg.database.maxConnections;
        RUST_LOG = cfg.logLevel;
      }
      // optionalAttrs cfg.database.createLocally { SEMITONE_DATABASE_URL = localDatabaseUrl; }
      # `%d` is the unit's credentials directory (see LoadCredential below).
      // optionalAttrs (cfg.secretKeyFile != null) { SEMITONE_SECRET_KEY_FILE = "%d/secret-key"; }
      // optionalAttrs cfg.musicbrainz.enable { SEMITONE_MUSICBRAINZ_CONTACT = cfg.musicbrainz.contact; }
      // optionalAttrs (cfg.lastfm.apiKeyFile != null) {
        SEMITONE_LASTFM_API_KEY_FILE = "%d/lastfm-api-key";
      }
      // optionalAttrs cfg.oidc.enable {
        SEMITONE_OIDC_ISSUER = cfg.oidc.issuer;
        SEMITONE_OIDC_CLIENT_ID = cfg.oidc.clientId;
        SEMITONE_OIDC_CLIENT_SECRET_FILE = "%d/oidc-client-secret";
        SEMITONE_OIDC_NAME = cfg.oidc.name;
      }
      // optionalAttrs cfg.metrics.enable {
        SEMITONE_METRICS_BIND = "${cfg.metrics.listenAddress}:${toString cfg.metrics.port}";
      }
      // optionalAttrs cfg.spotify.enable {
        SEMITONE_SPOTIFY_CLIENT_ID = cfg.spotify.clientId;
        SEMITONE_SPOTIFY_CLIENT_SECRET_FILE = "%d/spotify-client-secret";
      };

      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        User = cfg.user;
        Group = cfg.group;
        EnvironmentFile = lib.mkIf (cfg.environmentFile != null) cfg.environmentFile;
        LoadCredential =
          optional (cfg.secretKeyFile != null) "secret-key:${cfg.secretKeyFile}"
          ++ optional cfg.spotify.enable "spotify-client-secret:${cfg.spotify.clientSecretFile}"
          ++ optional (cfg.lastfm.apiKeyFile != null) "lastfm-api-key:${cfg.lastfm.apiKeyFile}"
          ++ optional cfg.oidc.enable "oidc-client-secret:${cfg.oidc.clientSecretFile}";
        Restart = "on-failure";
        RestartSec = 5;

        # Hardening: Semitone needs only the network and its database.
        CapabilityBoundingSet = "";
        LockPersonality = true;
        MemoryDenyWriteExecute = true;
        NoNewPrivileges = true;
        PrivateDevices = true;
        PrivateTmp = true;
        PrivateUsers = true;
        ProcSubset = "pid";
        ProtectClock = true;
        ProtectControlGroups = true;
        ProtectHome = true;
        ProtectHostname = true;
        ProtectKernelLogs = true;
        ProtectKernelModules = true;
        ProtectKernelTunables = true;
        ProtectProc = "invisible";
        ProtectSystem = "strict";
        RemoveIPC = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        RestrictRealtime = true;
        RestrictSUIDSGID = true;
        SystemCallArchitectures = "native";
        SystemCallFilter = [
          "@system-service"
          "~@privileged"
          "~@resources"
        ];
        UMask = "0077";
      };
    };
  };
}

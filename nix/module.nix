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
      // optionalAttrs cfg.database.createLocally { SEMITONE_DATABASE_URL = localDatabaseUrl; };

      serviceConfig = {
        ExecStart = lib.getExe cfg.package;
        User = cfg.user;
        Group = cfg.group;
        EnvironmentFile = lib.mkIf (cfg.environmentFile != null) cfg.environmentFile;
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

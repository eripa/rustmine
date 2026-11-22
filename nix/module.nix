{
  config,
  lib,
  pkgs,
  ...
}:

let
  cfg = config.services.rustmine;
  settingsFormat = pkgs.formats.yaml { };
  configFile = settingsFormat.generate "rustmine.yaml" cfg.settings;
  dockerEnabled = cfg.settings.docker.enabled or false;
in
{
  options.services.rustmine = {
    enable = lib.mkEnableOption "the rustmine NetherNet LAN router";

    package = lib.mkOption {
      type = lib.types.package;
      description = ''
        The rustmine package to run. The flake's nixosModules.default supplies
        its own package, so importing that module needs no explicit value.
      '';
    };

    user = lib.mkOption {
      type = lib.types.str;
      default = "rustmine";
      description = "User the router runs as.";
    };

    group = lib.mkOption {
      type = lib.types.str;
      default = "rustmine";
      description = "Group the router runs as.";
    };

    supplementaryGroups = lib.mkOption {
      type = lib.types.listOf lib.types.str;
      default = [ ];
      description = "Extra groups for the service user; `docker` is added automatically.";
    };

    openFirewall = lib.mkOption {
      type = lib.types.bool;
      default = false;
      description = "Open UDP 7551 for LAN discovery.";
    };

    settings = lib.mkOption {
      type = settingsFormat.type;
      default = { };
      description = "Configuration rendered verbatim to YAML.";
    };
  };

  config = lib.mkIf cfg.enable {
    users.users.${cfg.user} = {
      isSystemUser = true;
      group = cfg.group;
      extraGroups = cfg.supplementaryGroups ++ lib.optional dockerEnabled "docker";
    };
    users.groups.${cfg.group} = { };

    systemd.services.rustmine = {
      description = "rustmine NetherNet LAN discovery and signaling multiplexer";
      wantedBy = [ "multi-user.target" ];
      wants = [ "network-online.target" ];
      after = [ "network-online.target" ] ++ lib.optional dockerEnabled "docker.service";

      serviceConfig = {
        ExecStart = "${cfg.package}/bin/rustmine run --config ${configFile}";
        User = cfg.user;
        Group = cfg.group;
        Restart = "on-failure";
        RestartSec = 2;

        NoNewPrivileges = true;
        ProtectSystem = "strict";
        ProtectHome = true;
        PrivateTmp = true;
        PrivateDevices = true;
        RestrictAddressFamilies = [
          "AF_INET"
          "AF_INET6"
          "AF_UNIX"
        ];
        RestrictNamespaces = true;
        SystemCallArchitectures = "native";

        # ProtectSystem = strict makes /var read-only; the Docker socket needs
        # a write-open even though the provider only lists and inspects.
        ReadWritePaths = lib.optionals dockerEnabled [ "/var/run/docker.sock" ];
      };
    };

    networking.firewall.allowedUDPPorts = lib.mkIf cfg.openFirewall [ 7551 ];
  };
}

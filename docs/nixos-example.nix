# NixOS example: nine NetherNet worlds behind one rustmine router.
#
# This replaces a manymine setup (https://github.com/dmreiland/manymine): the
# worlds switch from RakNet to NetherNet, stop publishing UDP 19132, and each
# publishes a UDP range for gameplay.
# rustmine itself owns LAN discovery on UDP 7551.
#
# Flake wiring (flake.nix):
#
#   {
#     inputs.rustmine.url = "github:eripa/rustmine";
#
#     outputs = { self, nixpkgs, rustmine, ... }: {
#       nixosConfigurations.nixos-host = nixpkgs.lib.nixosSystem {
#         modules = [
#           rustmine.nixosModules.default
#           ./hosts/nixos-host.nix
#         ];
#       };
#     };
#   }
#
# `rustmine.nixosModules.default` supplies its own package, so nothing below
# sets `services.rustmine.package`.

{ ... }:

let
  # The address clients use for gameplay. With bridge networking this must be
  # the Docker host's LAN address, not the container's. 192.0.2.0/24 is the
  # documentation range; replace it with your LAN address.
  lanAddress = "192.0.2.10";

  # Each player gets one UDP port of the world's range.
  maxPlayers = 4;

  # World N owns [ firstGameplayPort + N*maxPlayers, ... + maxPlayers - 1 ].
  firstGameplayPort = 19500;

  world =
    {
      index,
      name,
      title,
      mode,
      difficulty,
    }:
    let
      low = firstGameplayPort + index * maxPlayers;
      high = low + maxPlayers - 1;
      range = "${toString low}-${toString high}";
    in
    {
      image = "docker.io/itzg/minecraft-bedrock-server:2026.11.1";

      environment = {
        EULA = "TRUE";
        # NetherNet is the default in BDS 1.26.50+, so TRANSPORT stays unset.
        # An enabled but empty allow-list refuses every player, so set it
        # explicitly; the value must be lowercase.
        ALLOW_LIST = "false";
        GAMEMODE = mode;
        DIFFICULTY = difficulty;
        SERVER_NAME = "Bedrock world";
        LEVEL_NAME = title;
        ALLOW_CHEATS = "true";
        MAX_PLAYERS = toString maxPlayers;
        VIEW_DISTANCE = "16";
        TICK_DISTANCE = "6";
        COMPRESSION_ALGORITHM = "snappy";
        MAX_THREADS = "0";
        ONLINE_MODE = "true";
        # OPS = "<xuid>,<xuid>";  # operator-specific Xbox user IDs
        # <public-ip>:<public-range>:<local-range>. The range must have at
        # least one port per player, and the same range is published below.
        SERVER_UDP_PORTS = "${lanAddress}:${range}:${range}";
      };

      # Gameplay only. Do not publish TCP 19132 or UDP 7551: signaling goes
      # through rustmine, and rustmine owns LAN discovery.
      ports = [ "${range}:${range}/udp" ];

      # The image's stock healthcheck speaks RakNet and reports unhealthy under
      # NetherNet, which is what raised the nightly Netdata alarm before.
      # Either drop it here or replace it with a probe of GET /v1/join.
      extraOptions = [ "--no-healthcheck" ];

      volumes = [ "${name}:/data" ];

      # The Docker provider accepts manymine.enable=true too, so existing
      # labels can stay; this example uses the primary name.
      labels."rustmine.enable" = "true";
    };
in
{
  services.rustmine = {
    enable = true;
    # Opens UDP 7551. Gameplay ports are published by Docker, which installs
    # its own firewall rules.
    openFirewall = true;

    settings = {
      listen = "0.0.0.0:7551";
      status_listen = "127.0.0.1:9101";
      probe_interval = "1s";
      unreachable_after = "3s";
      client_ttl = "5m";
      log_format = "json";

      docker = {
        enabled = true;
        labels = [ "rustmine.enable=true" ];
        interval = "2s";
        port = 7551;
        # Published ports are for runtimes that proxy container addresses (a VM
        # on macOS). Linux routes them directly, so it stays unset here.
      };

      static = [ ];
    };
  };

  # The Docker provider speaks the Docker Engine API over
  # /var/run/docker.sock, so the docker backend is required (podman's socket
  # lives elsewhere and is untested).
  virtualisation.docker.enable = true;
  virtualisation.oci-containers.backend = "docker";

  # Bridge networking keeps each world off the host's 7551. rustmine runs on
  # host networking and reaches these bridge addresses at UDP 7551.
  virtualisation.oci-containers.containers = {
    world-a = world {
      index = 0;
      name = "world-a";
      title = "World A";
      mode = "survival";
      difficulty = "normal";
    };
    world-b = world {
      index = 1;
      name = "world-b";
      title = "World B";
      mode = "survival";
      difficulty = "normal";
    };
    world-c = world {
      index = 2;
      name = "world-c";
      title = "World C";
      mode = "survival";
      difficulty = "normal";
    };
    world-d = world {
      index = 3;
      name = "world-d";
      title = "World D";
      mode = "creative";
      difficulty = "normal";
    };
    world-e = world {
      index = 4;
      name = "world-e";
      title = "World E";
      mode = "survival";
      difficulty = "normal";
    };
    world-f = world {
      index = 5;
      name = "world-f";
      title = "World F";
      mode = "survival";
      difficulty = "hard";
    };
    world-g = world {
      index = 6;
      name = "world-g";
      title = "World G";
      mode = "survival";
      difficulty = "normal";
    };
    world-h = world {
      index = 7;
      name = "world-h";
      title = "World H";
      mode = "survival";
      difficulty = "normal";
    };
    world-i = world {
      index = 8;
      name = "world-i";
      title = "World I";
      mode = "survival";
      difficulty = "normal";
    };
  };
}

{
  description = "NetherNet LAN discovery and signaling multiplexer for Bedrock Dedicated Server";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: rec {
        rustmine = pkgs.rustPlatform.buildRustPackage {
          pname = "rustmine";
          version = "0.1.0";
          src = pkgs.lib.cleanSource ./.;
          cargoLock.lockFile = ./Cargo.lock;

          meta = {
            description = "NetherNet LAN discovery and signaling multiplexer";
            license = pkgs.lib.licenses.mit;
            mainProgram = "rustmine";
            platforms = pkgs.lib.platforms.linux;
          };
        };

        default = rustmine;
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            just
          ];
        };
      });

      nixosModules.default = import ./nix/module.nix;
    };
}

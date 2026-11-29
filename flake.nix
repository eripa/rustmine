{
  description = "NetherNet LAN discovery and signaling multiplexer for Bedrock Dedicated Server";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      lib = nixpkgs.lib;

      # Deployment artifacts are Linux-only; the dev shell also runs on macOS.
      linuxSystems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      devSystems = linuxSystems ++ [
        "aarch64-darwin"
        "x86_64-darwin"
      ];

      forSystems =
        systems: f:
        lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forSystems linuxSystems (pkgs: rec {
        rustmine = pkgs.rustPlatform.buildRustPackage {
          pname = "rustmine";
          version = "0.4.0";
          src = pkgs.lib.cleanSource ./.;
          cargoLock.lockFile = ./Cargo.lock;

          meta = {
            description = "NetherNet LAN discovery and signaling multiplexer";
            license = pkgs.lib.licenses.unlicense;
            mainProgram = "rustmine";
            platforms = pkgs.lib.platforms.linux;
          };
        };

        default = rustmine;
      });

      devShells = forSystems devSystems (pkgs: {
        default =
          let
            # The LLVM rustc was built against: nixpkgs' rustc ships no
            # llvm-tools-preview, and pkgs.llvmPackages.llvm can be a different
            # major, whose llvm-profdata refuses rustc's profile format.
            llvm = pkgs.rustPlatform.rust.rustc.llvmPackages.llvm;
          in
          pkgs.mkShell {
            packages = with pkgs; [
              # Rust toolchain matching the project's requirements.
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer

              # Task runner the repository uses.
              just

              # Needed by the two-world lab and the health/status workflow.
              docker-client
              curl
              jq
              coreutils

              # Build-time helpers some crypto/HTTP crates expect.
              cmake
              pkg-config
              perl

              # `llvm` here is the let binding above, not pkgs.llvm.
              cargo-llvm-cov
              llvm
            ];

            LLVM_COV = "${llvm}/bin/llvm-cov";
            LLVM_PROFDATA = "${llvm}/bin/llvm-profdata";

            shellHook = ''
              echo "rustmine dev shell"
              echo "  cargo test                                  # unit + integration tests"
              echo "  just coverage                               # test coverage table"
              echo "  cargo run -- check --config config/rustmine.yaml"
              echo "  cargo run -- run   --config config/rustmine.yaml"
              echo "  just lab                                    # needs a Docker daemon and DOCKER_GID"
            '';
          };
      });

      nixosModules.default =
        { pkgs, lib, ... }:
        {
          imports = [ ./nix/module.nix ];
          services.rustmine.package =
            lib.mkDefault self.packages.${pkgs.stdenv.hostPlatform.system}.rustmine;
        };
    };
}

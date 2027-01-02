{
  description = "Texel: PlayStation, PlayStation 2, NES, Super Nintendo and Game Boy emulators for the browser, with a self-hosted game library";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      rust-overlay,
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems =
        f:
        nixpkgs.lib.genAttrs systems (
          system:
          f (
            import nixpkgs {
              inherit system;
              overlays = [ rust-overlay.overlays.default ];
            }
          )
        );
    in
    {
      packages = forAllSystems (pkgs: {
        texel-desktop = pkgs.callPackage ./nix/desktop.nix {
          rustToolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;
          commit = self.shortRev or self.dirtyShortRev or "";
        };
      });

      devShells = forAllSystems (pkgs: {
        # The desktop application's: `cmake -S desktop/kde -B ...`.
        desktop = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.texel-desktop ];
          packages = [
            (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml)
            pkgs.kdePackages.qttools
          ];
          # Where Qt finds plugins and QML modules, as the package's wrapper
          # says it: `--prefix VARIABLE : PATH`.
          shellHook = ''
            set -- "''${qtWrapperArgs[@]}"
            while [ $# -ge 4 ]; do
              export "$2=$4''${!2:+$3''${!2}}"
              shift 4
            done
          '';
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.vulkan-loader ];
        };
        default = pkgs.mkShell {
          packages = with pkgs; [
            # Toolchain and targets come from rust-toolchain.toml.
            (rust-bin.fromRustupToolchainFile ./rust-toolchain.toml)
            rust-analyzer
            # Must match the exact `wasm-bindgen` version in Cargo.toml. Built
            # here as nixpkgs has no 0.2.131 yet: `wasm-bindgen-cli_0_2_131`
            # once it does.
            (
              (buildWasmBindgenCli rec {
                src = fetchCrate {
                  pname = "wasm-bindgen-cli";
                  version = "0.2.131";
                  hash = "sha256-Yd6yWYGO9K0GapVloCYjBDmGPNhjQ4GjwfguNRld5pI=";
                };
                cargoDeps = rustPlatform.fetchCargoVendor {
                  inherit src;
                  inherit (src) pname version;
                  hash = "sha256-Loul5MW8UXz7aZ9CMRUAqIhjeqxedHDc4tMFcZFhZME=";
                };
              }).overrideAttrs
                (old: {
                  # Its TLS library, which nixpkgs asks to link from the system.
                  buildInputs = old.buildInputs ++ [ aws-lc ];
                })
            )
            binaryen
            cargo-deny
            # chdman: converting discs to CHD, and verifying CHDs (.assets/verify.py).
            mame-tools
            nodejs_26
            pnpm
            yamllint
            nixfmt
            # Inspecting the GPU wgpu runs on (crates/ps2-gpu).
            vulkan-tools
            # The player's sound and controllers (crates/player).
            pkg-config
            sdl3
          ];
          # wgpu loads the Vulkan loader at run time (crates/ps2-gpu): the
          # drivers themselves come from the system (hardware.graphics).
          LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath [ pkgs.vulkan-loader ];
        };
      });

      formatter = forAllSystems (pkgs: pkgs.nixfmt-tree);
    };
}

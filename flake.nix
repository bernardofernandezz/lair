{
  description = "Your own AI on your own hardware: local GGUF models, desktop app, agent and APIs";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
  };

  outputs = { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
        "x86_64-darwin"
      ];

      forEachSystem = f:
        nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

      cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);

      mkLair = { pkgs, features ? [ ] }:
        let
          hasVulkan = builtins.elem "vulkan" features;
        in
        pkgs.rustPlatform.buildRustPackage {
          pname = "lair";
          version = cargoToml.package.version;

          src = pkgs.lib.cleanSource ./.;

          cargoLock = {
            lockFile = ./Cargo.lock;
          };

          buildFeatures = features;

          # llama-cpp-sys-2 invokes cmake from build.rs; keep Nix's cmake hook from taking over configurePhase.
          dontUseCmakeConfigure = true;

          nativeBuildInputs = with pkgs; [
            cmake
            clang
            pkg-config
            rustPlatform.bindgenHook
          ] ++ lib.optionals hasVulkan [
            shaderc
          ];

          buildInputs = with pkgs;
            lib.optionals hasVulkan [
              vulkan-headers
              vulkan-loader
              spirv-headers
            ];

          LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";

          # The React UI in web/dist is embedded at compile time (#[allow_missing = true]).
          # In a pure Nix sandbox without network access for bun install, ensure web/dist exists;
          # to bundle the UI in a local flake build, run `(cd web && bun install && bun run build)` first.
          preBuild = ''
            mkdir -p web/dist
          '';

          meta = with pkgs.lib; {
            description = "Your own AI on your own hardware: local GGUF models, desktop app, agent and APIs";
            homepage = "https://github.com/bernardofernandezz/lair";
            license = licenses.mit;
            mainProgram = "lair";
            platforms = platforms.unix;
          };
        };
    in
    {
      packages = forEachSystem (pkgs:
        let
          defaultPkg = mkLair {
            inherit pkgs;
            features = pkgs.lib.optionals pkgs.stdenv.isDarwin [ "metal" ];
          };
        in
        {
          default = defaultPkg;
          lair = defaultPkg;
        }
        // pkgs.lib.optionalAttrs pkgs.stdenv.isLinux {
          lair-vulkan = mkLair {
            inherit pkgs;
            features = [ "vulkan" ];
          };
        });

      apps = forEachSystem (pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${pkgs.stdenv.hostPlatform.system}.default}/bin/lair";
        };
      });

      devShells = forEachSystem (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [
            rustc
            cargo
            clippy
            rustfmt
            rust-analyzer
            bun
            cmake
            clang
            llvmPackages.libclang
            pkg-config
          ] ++ lib.optionals stdenv.isLinux [
            vulkan-headers
            vulkan-loader
            shaderc
            spirv-headers
          ];

          LIBCLANG_PATH = "${pkgs.llvmPackages.libclang.lib}/lib";
        };
      });
    };
}

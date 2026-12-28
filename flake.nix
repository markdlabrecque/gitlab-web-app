{
  description = "Desktop wrapper for a self-hosted GitLab";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs, ... }:
    let
      systems = [ "x86_64-linux" "aarch64-darwin" ];
      each = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${s});
    in {
      # macOS uses the signed release instead.
      packages.x86_64-linux.default =
        let
          pkgs = nixpkgs.legacyPackages.x86_64-linux;
          version = (pkgs.lib.importTOML ./src-tauri/Cargo.toml).package.version;
          # Update outputHash whenever bun.lock changes.
          nodeModules = pkgs.stdenvNoCC.mkDerivation {
            pname = "gitlab-web-app-node-modules";
            inherit version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [ ./package.json ./bun.lock ];
            };
            nativeBuildInputs = [ pkgs.bun ];
            dontConfigure = true;
            dontFixup = true;
            buildPhase = ''
              export HOME=$TMPDIR
              bun install --frozen-lockfile --ignore-scripts --no-progress
            '';
            installPhase = "cp -r node_modules $out";
            outputHashMode = "recursive";
            outputHash = "sha256-bHkoCWqEJaNzdmvRnH3X9QUXCembR85LaYyf456s9kU=";
          };
        in pkgs.rustPlatform.buildRustPackage {
          pname = "gitlab-web-app";
          inherit version;
          src = self;
          cargoRoot = "src-tauri";
          buildAndTestSubdir = "src-tauri";
          cargoLock.lockFile = ./src-tauri/Cargo.lock;
          nativeBuildInputs = with pkgs; [ cargo-tauri.hook bun nodejs pkg-config wrapGAppsHook3 ];
          buildInputs = with pkgs; [ webkitgtk_4_1 gtk3 libsoup_3 glib-networking librsvg sqlite ];
          preBuild = ''
            # nixpkgs asks for a system AWS-LC, which it doesn't have; build the bundled one.
            unset AWS_LC_SYS_USE_SYSTEM
            cp -r ${nodeModules} node_modules
            chmod -R u+w node_modules
            patchShebangs node_modules
          '';
          meta = {
            description = "Desktop wrapper for a self-hosted GitLab, with a fast jump-to search";
            homepage = "https://github.com/markdlabrecque/gitlab-web-app";
            mainProgram = "gitlab-web-app";
            platforms = [ "x86_64-linux" ];
          };
        };

      devShells = each (pkgs: {
        default = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [ cargo rustc rustfmt clippy cargo-tauri pkg-config bun nodejs ]
            ++ lib.optionals stdenv.hostPlatform.isLinux [ wrapGAppsHook3 ];
          buildInputs = with pkgs; lib.optionals stdenv.hostPlatform.isLinux [
            webkitgtk_4_1 gtk3 libsoup_3 glib-networking librsvg gsettings-desktop-schemas
          ];
          # TLS and GTK settings for an unwrapped dev binary.
          shellHook = pkgs.lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
            export GIO_EXTRA_MODULES=${pkgs.glib-networking}/lib/gio/modules
            export XDG_DATA_DIRS=${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/${pkgs.gsettings-desktop-schemas.name}:${pkgs.gtk3}/share/gsettings-schemas/${pkgs.gtk3.name}:$XDG_DATA_DIRS
          '';
        };
      });
    };
}

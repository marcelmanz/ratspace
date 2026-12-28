{
  description = "Ratspace — a terminal-first Wayland desktop";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      crane,
      fenix,
      ...
    }:
    let
      eachSystem = nixpkgs.lib.genAttrs [
        "aarch64-linux"
        "x86_64-linux"
      ];
      perSystem = eachSystem (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          inherit (pkgs) lib;
          # Fenix's complete profile tracks nightly with all requested components available.
          inherit (fenix.packages.${system}.complete) withComponents;
          buildComponents = [
            "cargo"
            "rust-std"
            "rustc"
          ];
          devToolchain = withComponents (
            buildComponents
            ++ [
              "clippy"
              "rust-analyzer"
              "rust-src"
              "rustfmt"
            ]
          );
          craneFor = (crane.mkLib pkgs).overrideToolchain;
          craneLib = craneFor (withComponents buildComponents);
          buildLibs = with pkgs; [
            fontconfig
            libdrm
            libgbm
            libinput
            libxkbcommon
            pixman
            seatd
            udev
            wayland
          ];
          dlopenPath = lib.makeLibraryPath (
            with pkgs;
            [
              libglvnd
              libx11
              libxcb
              libxcursor
              libxi
              libxkbcommon
              wayland
            ]
          );
          systemdRun = lib.getExe' pkgs.systemdMinimal "systemd-run";
          # Viewer tests use pixel coordinates to hit pane borders in a fixed-size display.
          testFonts = pkgs.makeFontsConf { fontDirectories = [ pkgs.hack-font ]; };
          cargoArgs = {
            pname = "ratspace";
            version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;
            # Both the default configuration and backend README are embedded at compile time.
            src = lib.fileset.toSource {
              root = ./.;
              fileset = lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./crates
              ];
            };
            # The release binary supports direct TTY output alongside nested and headless modes.
            cargoExtraArgs = "--locked --features tty";
            nativeBuildInputs = [ pkgs.pkg-config ];
            buildInputs = buildLibs;
          };
          ratspace = craneLib.buildPackage (
            cargoArgs
            // {
              cargoArtifacts = craneLib.buildDepsOnly cargoArgs;
              nativeBuildInputs = cargoArgs.nativeBuildInputs ++ [ pkgs.patchelf ];
              nativeCheckInputs = [ pkgs.gitMinimal ];
              postPatch = ''
                # Use a separate user scope for named sessions even without /usr/bin on NixOS.
                substituteInPlace crates/ratspace/src/session/launch.rs \
                  --replace-fail '/usr/bin/systemd-run' '${systemdRun}'
                # The recovery test runs sleep under the name "codex"; it needs a standalone binary.
                substituteInPlace crates/ratspace/tests/sessions/recovery.rs \
                  --replace-fail '"/bin/sleep"' '"${pkgs.coreutils.override { singleBinary = false; }}/bin/sleep"' \
                  --replace-fail '#!/bin/sh' '#!${pkgs.runtimeShell}'
                substituteInPlace crates/ratspace/tests/{headless,sessions}.rs \
                  --replace-fail '"/bin/sh"' '"${pkgs.runtimeShell}"'
              '';
              preCheck = ''
                # Integration tests run the unpatched Cargo binary.
                export LD_LIBRARY_PATH=${dlopenPath}
                export FONTCONFIG_FILE=${testFonts}
              '';
              postFixup = ''
                # Add dlopen paths after fixup prunes unused entries, without exporting
                # library paths to the shells and apps Ratspace starts.
                patchelf --add-rpath ${dlopenPath} "$out/bin/ratspace"
              '';
              meta = {
                mainProgram = "ratspace";
                description = "Terminal-first Wayland desktop with a built-in multiplexer";
              };
            }
          );
          app = {
            type = "app";
            program = lib.getExe ratspace;
            meta.description = ratspace.meta.description;
          };
        in
        {
          packages = {
            inherit ratspace;
            default = ratspace;
          };
          apps = {
            ratspace = app;
            default = app;
          };
          checks.installed =
            pkgs.runCommand "ratspace-installed"
              {
                nativeBuildInputs = [
                  ratspace
                  pkgs.jq
                ];
                FONTCONFIG_FILE = testFonts;
              }
              ''
                unset LD_LIBRARY_PATH
                export HOME="$TMPDIR" XDG_RUNTIME_DIR="$TMPDIR/run" SHELL=${pkgs.runtimeShell}
                mkdir -m 700 "$XDG_RUNTIME_DIR"
                bin=$(command -v ratspace)

                # The sandbox has no systemd user manager, so verify the packaged path here.
                test -x '${systemdRun}'
                grep -aFq '${systemdRun}' "$bin"

                # The session host must be the installed executable, not a wrapper's payload.
                (
                  ratspace --json session create smoke > session.json
                  trap 'ratspace session stop smoke' ERR
                  test "$bin" -ef "/proc/$(jq -r .pid session.json)/exe"
                  ratspace session inspect smoke
                  trap - ERR
                  ratspace session stop smoke
                )

                # Bound the failure case if the default shell guard ever regresses.
                (
                  ulimit -u 128
                  rc=0
                  SHELL="$bin" timeout -k 1 10 ratspace --headless 2>error || rc=$?
                  cat error
                  test "$rc" = 1
                  grep -Fq 'default shell points to Ratspace' error
                )

                touch "$out"
              '';
          devShells.default = (craneFor devToolchain).devShell {
            inputsFrom = [ ratspace ];
            LD_LIBRARY_PATH = dlopenPath;
            RUST_SRC_PATH = "${devToolchain}/lib/rustlib/src/rust/library";
          };
        }
      );
    in
    {
      packages = eachSystem (system: perSystem.${system}.packages);
      apps = eachSystem (system: perSystem.${system}.apps);
      checks = eachSystem (system: perSystem.${system}.checks);
      devShells = eachSystem (system: perSystem.${system}.devShells);
      formatter = eachSystem (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}

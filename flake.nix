{
  description = "autocrank — local-first, Merkle-verified iterative mathematics workbench";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    crane.url = "github:ipetkov/crane";
  };

  outputs = { self, nixpkgs, crane }:
    let
      version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f system nixpkgs.legacyPackages.${system});
      mkRustSrc = pkgs:
        pkgs.lib.fileset.toSource {
          root = ./.;
          fileset = pkgs.lib.fileset.unions [
            ./Cargo.toml
            ./Cargo.lock
            ./clippy.toml
            ./src
            ./assets
            ./tests
            ./docs/cli-reference.md
          ];
        };
      mkCraneEnv = pkgs:
        let
          craneLib = crane.mkLib pkgs;
          rustSrc = mkRustSrc pkgs;
          commonArgs = {
            pname = "autocrank";
            inherit version;
            src = rustSrc;
            strictDeps = true;
            # Tests that spawn git or bind localhost sockets (e.g. `autocrank serve --port 0`)
            # require Darwin local loopback access in the Nix macOS sandbox.
            __darwinAllowLocalNetworking = true;
            nativeBuildInputs = [ pkgs.git pkgs.pkg-config ];
            buildInputs = [ pkgs.sqlite ];
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
          devCargoArtifacts = craneLib.buildDepsOnly (commonArgs // {
            pnameSuffix = "-dev-deps";
            CARGO_PROFILE = "";
          });
        in
        {
          inherit craneLib rustSrc commonArgs cargoArtifacts devCargoArtifacts;
        };

      # Composable tool bundles for math research repositories.
      # Keeps the core autocrank binary lightweight while letting each math project
      # declare its exact computation/proof toolchain in a few lines.
      mkResearchShell =
        { system
        , pkgs ? nixpkgs.legacyPackages.${system}
        , tools ? [ "python" ]
        , extraPackages ? (_: [ ])
        }:
        let
          validTools = [
            "python" "sympy" "numpy" "scipy" "mpmath"
            "pari" "sage" "lean4" "elan" "typst" "tex"
          ];
          unknownTools = builtins.filter (t: !(builtins.elem t validTools)) tools;
          has = name: builtins.elem name tools;
          pyPkgs =
            (pkgs.lib.optional (has "sympy") "sympy")
            ++ (pkgs.lib.optional (has "numpy") "numpy")
            ++ (pkgs.lib.optional (has "scipy") "scipy")
            ++ (pkgs.lib.optional (has "mpmath") "mpmath");
          needPython = (has "python") || (pyPkgs != [ ]);
          pythonEnv = pkgs.python3.withPackages (ps: map (p: ps.${p}) pyPkgs);
          toolPkgs =
            [ self.packages.${system}.default pkgs.git pkgs.poppler-utils ]
            ++ (pkgs.lib.optional pkgs.stdenv.isLinux pkgs.bubblewrap)
            ++ (pkgs.lib.optional needPython pythonEnv)
            ++ (pkgs.lib.optional (has "pari") pkgs.pari)
            ++ (pkgs.lib.optional (has "sage") pkgs.sage)
            ++ (pkgs.lib.optional (has "lean4") pkgs.lean4)
            ++ (pkgs.lib.optional (has "elan") pkgs.elan)
            ++ (pkgs.lib.optional (has "typst") pkgs.typst)
            ++ (pkgs.lib.optional (has "tex") pkgs.texliveMedium)
            ++ (extraPackages pkgs);
        in
        if unknownTools != [ ] then
          throw "autocrank.lib.mkResearchShell: unknown tool(s): ${builtins.concatStringsSep ", " unknownTools} (valid keys: ${builtins.concatStringsSep ", " validTools})"
        else
          pkgs.mkShell {
            packages = toolPkgs;
            shellHook = ''
              if [ -t 1 ] && [ -t 2 ]; then
                echo "autocrank research shell ready (tools: ${builtins.concatStringsSep ", " tools})" >&2
              fi
            '';
          };
    in
    {
      lib = {
        inherit mkResearchShell;
      };

      packages = forAllSystems (system: pkgs:
        let
          c = mkCraneEnv pkgs;
        in
        rec {
          autocrank = c.craneLib.buildPackage (c.commonArgs // {
            inherit (c) cargoArtifacts;
            # Full unit and E2E test coverage runs in checks.tests under the dev profile
            # so release builds avoid compiling 221K LOC a second time at -O3.
            doCheck = false;
            meta = {
              description = "Local-first, Merkle-verified iterative mathematics workbench";
              homepage = "https://ptem.github.io/autocrank/";
              license = pkgs.lib.licenses.mpl20;
            };
          });
          default = autocrank;
        });

      checks = forAllSystems (system: pkgs:
        let
          c = mkCraneEnv pkgs;
        in
        {
          autocrank = self.packages.${system}.autocrank;
          tests = c.craneLib.cargoTest (c.commonArgs // {
            cargoArtifacts = c.devCargoArtifacts;
            CARGO_PROFILE = "";
          });
          clippy = c.craneLib.cargoClippy (c.commonArgs // {
            inherit (c) cargoArtifacts;
            cargoClippyExtraArgs = "--all-targets -- -D warnings";
          });
          fmt = pkgs.runCommand "autocrank-fmt-check" {
            nativeBuildInputs = [ pkgs.rustfmt ];
          } ''
            cd ${c.rustSrc}
            find src tests -name '*.rs' -exec rustfmt --edition 2024 --check {} +
            mkdir -p $out
          '';
        });

      apps = forAllSystems (system: _pkgs: {
        default = {
          type = "app";
          program = "${self.packages.${system}.default}/bin/autocrank";
          meta = {
            description = "Local-first, Merkle-verified iterative mathematics workbench";
          };
        };
      });

      devShells = forAllSystems (system: pkgs:
        let
          isLinux = pkgs.stdenv.hostPlatform.isLinux;
          mkDevShell =
            if isLinux then
              pkgs.mkShell.override { stdenv = pkgs.stdenvAdapters.useMoldLinker pkgs.stdenv; }
            else
              pkgs.mkShell;
          linuxDevPkgs = pkgs.lib.optionals isLinux [ pkgs.mold ];
        in
        {
          default = mkDevShell {
            packages = [
              pkgs.cargo
              pkgs.rustc
              pkgs.rustfmt
              pkgs.clippy
              pkgs.git
              pkgs.python3
              pkgs.watchexec
              pkgs.sccache
            ] ++ linuxDevPkgs;
          };
          qa = mkDevShell {
            packages = [
              pkgs.cargo
              pkgs.rustc
              pkgs.rustfmt
              pkgs.clippy
              pkgs.git
              pkgs.python3
              pkgs.poppler-utils
              pkgs.lean4
              pkgs.watchexec
              pkgs.sccache
            ] ++ linuxDevPkgs ++ pkgs.lib.optionals isLinux [ pkgs.chromium pkgs.bubblewrap ];
            shellHook = ''
              if [ -t 1 ] && [ -t 2 ]; then
                echo "autocrank QA shell ready (run ./scripts/check.sh [--fast] or python3 ./scripts/visual-qa.py [--fast])" >&2
              fi
            '';
          };
        });

      templates = {
        python = {
          path = ./templates/python;
          description = "Python + SymPy + mpmath math research workspace for autocrank";
        };
        hybrid = {
          path = ./templates/hybrid;
          description = "Hybrid Python + PARI/GP + Lean 4 math research workspace for autocrank";
        };
        formal = {
          path = ./templates/formal;
          description = "Lean 4 formal verification workspace for autocrank";
        };
        default = {
          path = ./templates/hybrid;
          description = "Hybrid math research workspace for autocrank";
        };
      };
    };
}

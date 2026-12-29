{
  description = "t3wire: stream T3 Code state as NDJSON and dispatch commands from headless frontends";
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    leanfran.url = "github:conao3/lean-leanfran";
    leanfran.inputs.nixpkgs.follows = "nixpkgs";
    leankeel = {
      url = "github:conao3/rust-leankeel";
      inputs.nixpkgs.follows = "nixpkgs";
      inputs.leanfran.follows = "leanfran";
    };
    crane.url = "github:ipetkov/crane";
    flake-parts.url = "github:hercules-ci/flake-parts";
    treefmt-nix = {
      url = "github:numtide/treefmt-nix";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };
  outputs =
    inputs:
    inputs.flake-parts.lib.mkFlake { inherit inputs; } {
      imports = [ inputs.treefmt-nix.flakeModule ];
      systems = [
        "x86_64-linux"
        "aarch64-darwin"
      ];
      perSystem =
        { pkgs, system, ... }:
        let
          leanfran = inputs.leanfran.packages.${system}.leanfran;
          lean =
            assert pkgs.lib.assertMsg (
              pkgs.lean4.version == "4.37.1"
            ) "t3wire requires nixpkgs Lean 4.37.1; update lean-toolchain together with the lock file";
            pkgs.lean4;
          craneLib = inputs.crane.mkLib pkgs;
          commonArgs = {
            pname = "t3wire";
            version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;
            src = pkgs.lib.fileset.toSource {
              root = ./.;
              fileset = pkgs.lib.fileset.unions [
                ./Cargo.toml
                ./Cargo.lock
                ./AGENTS.md
                ./README.md
                ./build.rs
                ./leanfran.manifest.json
                ./.leanfran/.gitignore
                ./.leanfran/rust/cache
                ./src
                ./tests
              ];
            };
            strictDeps = true;
            cargoExtraArgs = "--locked";
            LEANFRAN_OFFLINE = "1";
          };
          cargoArtifacts = craneLib.buildDepsOnly commonArgs;
        in
        {
          treefmt = {
            projectRootFile = "flake.nix";
            programs.nixfmt.enable = true;
            programs.rustfmt.enable = true;
            programs.shfmt.enable = true;
          };
          packages.default = craneLib.buildPackage (
            commonArgs
            // {
              inherit cargoArtifacts;
              meta = {
                description = "Stream T3 Code state as NDJSON and dispatch commands from headless frontends";
                homepage = "https://github.com/conao3/rust-t3wire";
                mainProgram = "t3wire";
                license = pkgs.lib.licenses.asl20;
              };
            }
          );
          devShells.default = pkgs.mkShell {
            packages = [
              leanfran
              (inputs.leanfran.packages.${system}.cargo-leanfran.overrideAttrs { doCheck = false; })
              (inputs.leankeel.packages.${system}.default.overrideAttrs { doCheck = false; })
              pkgs.cargo
              pkgs.rustc
              pkgs.rustfmt
              pkgs.clippy
              pkgs.rust-analyzer
              lean
              pkgs.gnumake
            ];
            LEANFRAN_CLI = "${leanfran}/bin/leanfran";
          };
        };
    };
}

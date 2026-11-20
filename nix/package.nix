{
  lib,
  rustPlatform,
}:

let
  workspace = (lib.importTOML ../Cargo.toml).workspace;
in
rustPlatform.buildRustPackage {
  pname = "betake";
  inherit (workspace.package) version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml
      ../Cargo.lock
      ../crates
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  doCheck = false;

  meta = {
    description = "Local browser broker and command-line client";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}

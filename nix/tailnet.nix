{
  lib,
  buildGoModule,
}:

buildGoModule {
  pname = "betake-tailnet";
  inherit ((lib.importTOML ../Cargo.toml).workspace.package) version;

  src = lib.fileset.toSource {
    root = ../tailnet;
    fileset = lib.fileset.difference ../tailnet ../tailnet/AGENTS.md;
  };

  vendorHash = "sha256-mibghizKFySgfxI3qp7+PFHpFmzsBmeix5b7tpsV0RY=";
  overrideModAttrs = _: previous: {
    name = "${previous.name}-${
      builtins.hashString "sha256" (
        builtins.hashFile "sha256" ../tailnet/go.mod + builtins.hashFile "sha256" ../tailnet/go.sum
      )
    }";
  };

  subPackages = [ "cmd/betake-tailnet" ];
  tags = import ./tailnet-tags.nix;

  doCheck = false;

  meta = {
    description = "Helper that serves the betake handoff view on the tailnet";
    mainProgram = "betake-tailnet";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}

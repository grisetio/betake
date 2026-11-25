{
  description = "betake: local browser broker and command-line client";

  outputs =
    { self }:
    let
      devenvLock = builtins.fromJSON (builtins.readFile ./devenv.lock);
      lockNode = name: devenvLock.nodes.${name};
      devenvNixpkgs = lockNode (lockNode devenvLock.root).inputs.nixpkgs;
      nixpkgs = builtins.fetchTree (lockNode devenvNixpkgs.inputs.nixpkgs-src).locked;
      devenvOverlays = import (builtins.fetchTree devenvNixpkgs.locked + "/overlays");

      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];

      packagesFor =
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = devenvOverlays;
          };
          betake = pkgs.callPackage ./nix/package.nix { };
        in
        {
          inherit betake;
          betake-tailnet = pkgs.callPackage ./nix/tailnet.nix { };
          default = betake;
        }
        // (
          if builtins.match ".*-linux" system == null then
            { }
          else
            { betake-static = pkgs.pkgsStatic.callPackage ./nix/package.nix { }; }
        );
    in
    {
      packages = builtins.listToAttrs (
        map (system: {
          name = system;
          value = packagesFor system;
        }) systems
      );
    };
}

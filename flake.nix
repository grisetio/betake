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

      firefoxSystems = [
        "aarch64-darwin"
        "aarch64-linux"
      ];

      packagesFor =
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = devenvOverlays;
          };
          betake = pkgs.callPackage ./nix/package.nix { };
          betake-tailnet = pkgs.callPackage ./nix/tailnet.nix { };
          betake-engine = pkgs.callPackage ./nix/engine.nix { inherit betake; };
          assets = pkgs.callPackage ./nix/addons.nix { };
          betake-firefox = pkgs.callPackage ./nix/firefox.nix { inherit betake-engine; };
        in
        {
          inherit betake betake-tailnet betake-engine;
          inherit (assets) betake-addons;
          default = betake;
        }
        // assets.addons
        // assets.filterLists
        // (
          if builtins.elem system firefoxSystems then
            {
              inherit betake-firefox;
              betake-bundle = pkgs.linkFarm "betake-bundle" [
                {
                  name = "betake";
                  path = betake;
                }
                {
                  name = "skill";
                  path = betake.skill;
                }
                {
                  name = "betake-tailnet";
                  path = betake-tailnet;
                }
                {
                  name = "firefox";
                  path = betake-firefox;
                }
                {
                  name = "addons";
                  path = assets.betake-addons;
                }
              ];
            }
          else
            { }
        )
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

      homeManagerModules = rec {
        betake = import ./nix/home-manager.nix { inherit self; };
        default = betake;
      };
    };
}

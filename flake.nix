{
  description = "betake: local browser broker and command-line client";

  outputs =
    { self }:
    let
      devenvLock = builtins.fromJSON (builtins.readFile ./devenv.lock);
      devenvInputs = devenvLock.nodes.${devenvLock.root}.inputs;
      nixpkgs = builtins.fetchTree devenvLock.nodes.${devenvInputs.nixpkgs}.locked;

      systems = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];

      packagesFor =
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          betake = pkgs.callPackage ./nix/package.nix { };
        in
        {
          inherit betake;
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

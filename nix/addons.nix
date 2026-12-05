{
  lib,
  stdenvNoCC,
  fetchurl,
  linkFarm,
  unzip,
  jq,
}:

let
  assets = lib.importJSON ./assets.json;

  addon =
    name: pin:
    let
      archive = fetchurl {
        name = "${name}-${pin.version}.xpi";
        inherit (pin) url sha256;
      };
    in
    stdenvNoCC.mkDerivation {
      pname = name;
      inherit (pin) version;
      src = archive;

      dontUnpack = true;
      dontConfigure = true;
      dontBuild = true;
      dontFixup = true;
      nativeBuildInputs = [
        unzip
        jq
      ];

      installPhase = ''
        runHook preInstall
        mkdir -p "$out"
        unzip -q "$src" -d "$out"
        test "$(jq -r '.version // empty' "$out/manifest.json")" = ${lib.escapeShellArg pin.version}
        test "$(jq -r '(.browser_specific_settings.gecko.id // .applications.gecko.id) // empty' "$out/manifest.json")" = ${lib.escapeShellArg pin.id}
        runHook postInstall
      '';

      passthru = {
        inherit archive;
        inherit (pin) id url sha256;
      };

      meta.platforms = lib.platforms.all;
    };

  filterList =
    name: pin:
    fetchurl {
      name = "${name}.txt";
      inherit (pin) url sha256;
      passthru = { inherit (pin) commit; };
    };

  addons = lib.mapAttrs addon assets.addons;
  filterLists = lib.mapAttrs filterList assets.filter_lists;
in
{
  inherit addons filterLists;
  betake-addons = linkFarm "betake-addons" (
    lib.mapAttrsToList (_: package: {
      name = "addons/${package.id}";
      path = package;
    }) addons
    ++ lib.mapAttrsToList (name: list: {
      name = "filter-lists/${name}.txt";
      path = list;
    }) filterLists
  );
}

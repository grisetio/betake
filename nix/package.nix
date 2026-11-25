{
  lib,
  stdenv,
  rustPlatform,
}:

let
  workspace = (lib.importTOML ../Cargo.toml).workspace;
  host = stdenv.hostPlatform;
  dynamicLibraries = import ./dynamic-libraries.nix;
  allowedLibraries =
    if host.isStatic then
      [ ]
    else if host.isDarwin then
      dynamicLibraries.darwin
    else
      dynamicLibraries.linux;
  linkedLibraries =
    if host.isDarwin then
      ''otool -L "$binary" | sed -n 's/^[[:space:]]\{1,\}\([^ ]*\) (.*/\1/p' ''
    else
      ''"$READELF" -d "$binary" | sed -n 's/.*(NEEDED).*\[\(.*\)\]/\1/p' '';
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
      ../fixtures/firefox/scripts
      (lib.fileset.difference ../src/betake/firefox_experiment ../src/betake/firefox_experiment/AGENTS.md)
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  doCheck = false;

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    refused=0
    for binary in "$out"/bin/*; do
      [ -f "$binary" ] || continue
      linked=$(${linkedLibraries})
      for library in $linked; do
        case " ${toString allowedLibraries} " in
          *" $library "*) ;;
          *)
            echo "$(basename "$binary") links $library, which nix/dynamic-libraries.nix does not allow" >&2
            refused=1
            ;;
        esac
      done
    done
    [ "$refused" = 0 ]
    runHook postInstallCheck
  '';

  meta = {
    description = "Local browser broker and command-line client";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}

{
  lib,
  stdenv,
  buildGoModule,
  darwin,
}:

let
  dynamicLibraries = import ./dynamic-libraries.nix;
in
buildGoModule (
  {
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
  // lib.optionalAttrs stdenv.hostPlatform.isDarwin {
    nativeBuildInputs = [ darwin.autoSignDarwinBinariesHook ];

    preFixup = ''
      otool -L "$out/bin/betake-tailnet" | sed -n 's|^[[:space:]]*\(/nix/store/[^ ]*\) (.*|\1|p' | while read -r lib; do
        case "''${lib##*/}" in
          libresolv.9.dylib)
            install_name_tool -change "$lib" "/usr/lib/''${lib##*/}" "$out/bin/betake-tailnet"
            ;;
          *)
            echo "betake-tailnet loads $lib" >&2
            exit 1
            ;;
        esac
      done
    '';

    doInstallCheck = true;
    installCheckPhase = ''
      runHook preInstallCheck
      printf '%s\n' ${lib.escapeShellArgs dynamicLibraries.tailnetDarwin} > allowed-libraries
      bash ${./check-linkage} macho allowed-libraries "$out/bin/betake-tailnet"
      runHook postInstallCheck
    '';
  }
)

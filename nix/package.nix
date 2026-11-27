{
  lib,
  stdenv,
  rustPlatform,
  procps,
}:

let
  workspace = (lib.importTOML ../Cargo.toml).workspace;
  host = stdenv.hostPlatform;
  dynamicLibraries = import ./dynamic-libraries.nix;
  buildOnlyBinaries = lib.filter (name: name != "") (
    lib.splitString "\n" (lib.readFile ./build-only-binaries)
  );
  linkage =
    if host.isDarwin then
      {
        format = "macho";
        allowed = dynamicLibraries.darwin;
        interpreter = [ ];
      }
    else if host.isStatic then
      {
        format = "elf";
        allowed = [ ];
        interpreter = [ "" ];
      }
    else
      let
        loader = dynamicLibraries.linux.loaders.${host.parsed.cpu.name};
        inherit (stdenv.cc.bintools) dynamicLinker;
      in
      assert baseNameOf dynamicLinker == loader;
      {
        format = "elf";
        allowed = dynamicLibraries.linux.libraries ++ [ loader ];
        interpreter = [ dynamicLinker ];
      };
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
      ../fixtures/lab-adapter/scripts
      ../src/betake/handoff_input.js
      ../src/betake/handoff_viewer.css
      ../src/betake/handoff_viewer.html
      ../src/betake/handoff_viewer.js
      ../src/betake/readability.js
      (lib.fileset.difference ../src/betake/firefox_experiment ../src/betake/firefox_experiment/AGENTS.md)
    ];
  };

  cargoLock.lockFile = ../Cargo.lock;

  env =
    lib.optionalAttrs host.isDarwin {
      RUSTFLAGS = "-C link-arg=-Wl,-dead_strip_dylibs";
    }
    // lib.optionalAttrs (host.isLinux && !host.isStatic) {
      BETAKE_PS_BIN = "${procps}/bin/ps";
    };

  outputs = [
    "out"
    "skill"
  ];

  doCheck = false;

  postInstall = ''
    mkdir -p "$skill"
    "$out"/bin/betake-skill > "$skill"/SKILL.md
    rm ${lib.concatMapStringsSep " " (name: ''"$out"/bin/${name}'') buildOnlyBinaries}
  '';

  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    printf '%s\n' ${lib.escapeShellArgs linkage.allowed} > allowed-libraries
    bash ${./check-linkage} ${linkage.format} allowed-libraries ${lib.escapeShellArgs linkage.interpreter} "$out"/bin/*
    runHook postInstallCheck
  '';

  meta = {
    description = "Local browser broker and command-line client";
    platforms = lib.platforms.linux ++ lib.platforms.darwin;
  };
}

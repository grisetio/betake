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
  crateBinaries =
    directory:
    let
      manifest = lib.importTOML (directory + "/Cargo.toml");
      package = manifest.package.name;
      declared = map (bin: {
        inherit (bin) name;
        path = bin.path or (if bin.name == package then "src/main.rs" else "src/bin/${bin.name}.rs");
      }) (manifest.bin or [ ]);
      binDirectory = directory + "/src/bin";
      inferred =
        lib.optional (builtins.pathExists (directory + "/src/main.rs")) {
          name = package;
          path = "src/main.rs";
        }
        ++ lib.optionals (builtins.pathExists binDirectory) (
          lib.mapAttrsToList
            (file: _: {
              name = lib.removeSuffix ".rs" file;
              path = "src/bin/${file}";
            })
            (
              lib.filterAttrs (file: kind: kind == "regular" && lib.hasSuffix ".rs" file) (
                builtins.readDir binDirectory
              )
            )
        );
      declaredPaths = map (bin: bin.path) declared;
    in
    map (bin: bin.name) (declared ++ lib.filter (bin: !lib.elem bin.path declaredPaths) inferred);
  workspaceBinaries = lib.concatMap (name: crateBinaries (../crates + "/${name}")) (
    lib.attrNames (
      lib.filterAttrs (
        name: kind: kind == "directory" && builtins.pathExists (../crates + "/${name}/Cargo.toml")
      ) (builtins.readDir ../crates)
    )
  );
  shippedBinaries = lib.subtractLists buildOnlyBinaries workspaceBinaries;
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
      ../LICENSE
      ../licenses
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
  cargoBuildFlags = map (name: "--bin=${name}") (shippedBinaries ++ [ "betake-skill" ]);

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
    rm "$out"/bin/betake-skill
    install -Dm644 -t "$out"/share/licenses/betake LICENSE licenses/*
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

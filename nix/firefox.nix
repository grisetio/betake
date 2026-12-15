{
  lib,
  pkgs,
  betake-engine,
  compilerCache ? null,
}:

let
  inherit (pkgs.stdenv.hostPlatform) isDarwin;
  rustTarget = pkgs.stdenv.hostPlatform.rust.rustcTarget;
  profilePin = if isDarwin then "PGO_PROFILE" else "LINUX_PGO_PROFILE";

  buildFiles = [
    "series"
    "REVISION"
    "RUST_VERSION"
    profilePin
  ];
  engineDirectory = ../engine/firefox;
  engine = builtins.path {
    name = "betake-firefox-engine";
    path = engineDirectory;
    filter =
      path: _:
      let
        relative = lib.removePrefix "${toString engineDirectory}/" path;
      in
      lib.elem relative buildFiles
      || relative == "patches"
      || (lib.hasPrefix "patches/" relative && lib.hasSuffix ".patch" relative);
  };
  fields =
    name:
    lib.filter (field: lib.isString field && field != "") (
      builtins.split "[[:space:]]+" (builtins.readFile "${engine}/${name}")
    );
  pinned =
    table: key: what: source:
    table.${key}
      or (throw "nix/firefox.nix has no ${what} hash for ${key}; add the one ${source} publishes");

  series = fields "series";
  seriesPatches = map (name: "${engine}/patches/${name}") series;
  tag = lib.elemAt (fields "REVISION") 0;
  revision = lib.elemAt (fields "REVISION") 1;
  tagParts = builtins.match "FIREFOX_([0-9_]+)(esr)?_RELEASE" tag;
  version =
    lib.replaceStrings [ "_" ] [ "." ] (lib.elemAt tagParts 0)
    + lib.optionalString (lib.elemAt tagParts 1 != null) "esr";
  pgoTask = lib.elemAt (fields profilePin) 0;
  pgoSha256 = lib.elemAt (fields profilePin) 1;
  rustVersion = lib.head (fields "RUST_VERSION");

  sourceSha512 = {
    "161.0.1" =
      "c0bef1c2784d2b735dd699146410db0a236a0ce8d7ae3da67bbed23b513454fd08c4354ce9c679101416461b3fc387fc5da3f2d7f9b7a485995025c391e508e7";
  };
  rustSha256 = {
    "1.95.0-aarch64-apple-darwin" = "ec23ad2e0e15a7397d2c3c232356149cc871b7df7f47e25c2acb1070157f5398";
    "1.95.0-aarch64-unknown-linux-gnu" =
      "3b9385d3144ac57616befa0ccbac524f857ba1b4ab074226e73a24d43568a98e";
    "1.95.0-x86_64-unknown-linux-gnu" =
      "a47ac940abd12399d59ad15c877e7113fa35f2b9ec7e6a8a045d4fd8b9741dea";
  };

  src = pkgs.fetchurl {
    url = "https://archive.mozilla.org/pub/firefox/releases/${version}/source/firefox-${version}.source.tar.xz";
    sha512 =
      pinned sourceSha512 version "Firefox source SHA-512"
        "https://archive.mozilla.org/pub/firefox/releases/${version}/SHA512SUMS";
  };

  pgoArchive = pkgs.fetchurl {
    name = "firefox-${version}-profdata.tar.xz";
    url = "https://firefox-ci-tc.services.mozilla.com/api/queue/v1/task/${pgoTask}/artifacts/public/build/profdata.tar.xz";
    sha256 = pgoSha256;
  };
  pgoProfile = pkgs.runCommand "firefox-${version}-pgo-profile" { } ''
    mkdir "$out"
    tar -xJf ${pgoArchive} -C "$out" merged.profdata en-US.log
  '';

  rustBootstrap = pkgs.callPackage "${pkgs.path}/pkgs/development/compilers/rust/bootstrap.nix" {
    version = rustVersion;
    hashes.${rustTarget} =
      pinned rustSha256 "${rustVersion}-${rustTarget}" "Rust"
        "https://static.rust-lang.org/dist/rust-${rustVersion}-${rustTarget}.tar.gz.sha256";
  };
  rust =
    rustBootstrap
    // lib.optionalAttrs (rustTarget == "x86_64-unknown-linux-gnu") {
      rustc =
        pkgs.runCommand "rustc-bootstrap-nix-linker-${rustVersion}"
          {
            preferLocalBuild = true;
            inherit (rustBootstrap.rustc) meta passthru;
          }
          ''
            mkdir -p "$out/bin"
            ln -s ${rustBootstrap.rustc}/bin/* "$out/bin/"
            rm "$out/bin/rustc"
            printf '#!%s\nexec %s -Clinker-features=-lld -Clink-self-contained=-linker "$@"\n' \
              ${lib.escapeShellArg pkgs.runtimeShell} \
              ${lib.escapeShellArg "${rustBootstrap.rustc}/bin/rustc"} \
              > "$out/bin/rustc"
            chmod +x "$out/bin/rustc"
          '';
    };
  llvmPackages = pkgs.llvmPackages_22;
  toolchain = {
    rustc = rust.rustc // {
      inherit llvmPackages;
    };
    inherit (rust) cargo;
  };
  bindgenHook = pkgs.makeSetupHook {
    name = "rust-bindgen-hook";
    substitutions = {
      libclang = lib.getLib llvmPackages.clang.cc;
      clang = llvmPackages.clang;
      targetFlag = "";
    };
  } "${pkgs.path}/pkgs/build-support/rust/hooks/rust-bindgen-hook.sh";

  cached = compilerCache != null;

  without =
    flags: from:
    let
      missing = lib.subtractLists from flags;
    in
    if missing == [ ] then
      lib.subtractLists flags from
    else
      throw "buildMozillaMach no longer passes ${lib.concatStringsSep " " missing}; recheck nix/firefox.nix";

  mach = pkgs.buildMozillaMach {
    pname = "betake-firefox";
    inherit version src;
    branding = "browser/branding/unofficial";
    extraPatches = seriesPatches;
    extraNativeBuildInputs = [ pkgs.git ];
    extraConfigureFlags = [
      "--enable-update-channel=default"
      "--enable-lto=cross"
      "--enable-rust-simd"
      "--enable-profile-use=cross"
      "--with-pgo-profile-path=${pgoProfile}/merged.profdata"
      "--with-pgo-jarlog=${pgoProfile}/en-US.log"
    ]
    ++ (
      if isDarwin then
        [ "--enable-instruments" ]
      else
        [ "--enable-default-toolkit=cairo-gtk3-x11-wayland" ]
    );
    extraPreConfigure = ''
      rust_llvm=$(rustc -vV | sed -n 's/^LLVM version: \([0-9]*\)\..*/\1/p')
      if [ "$rust_llvm" != ${lib.versions.major llvmPackages.llvm.version} ]; then
        echo "rustc ${rustVersion} uses LLVM $rust_llvm, clang uses ${llvmPackages.llvm.version}" >&2
        exit 1
      fi
      export MOZILLA_OFFICIAL=1
      export MOZ_SOURCE_REPO=https://github.com/mozilla-firefox/firefox
      export MOZ_SOURCE_CHANGESET=${revision}
      export LDFLAGS="''${LDFLAGS:-} -Wl,--thinlto-jobs=$NIX_BUILD_CORES"
    ''
    + lib.optionalString isDarwin ''
      export MACOSX_DEPLOYMENT_TARGET=11.0
      export CFLAGS="''${CFLAGS:-} -mcpu=apple-m1"
      export CXXFLAGS="''${CXXFLAGS:-} -mcpu=apple-m1"
    '';
    meta = {
      description = "Firefox ${version} with betake's patch series";
      homepage = "https://github.com/grisetio/betake/tree/main/engine/firefox";
      license = lib.licenses.mpl20;
      platforms = [
        "aarch64-darwin"
        "aarch64-linux"
        "x86_64-linux"
      ];
      timeout = 24 * 60 * 60;
    };
  };

  darwinUnwrapped = {
    configureFlags = [ ];
    override = { };
    attrs = _: {
      postInstall = ''
        mkdir -p "$out/Applications"
        cp -R dist/firefox/*.app "$out/Applications/"
        cd ..
      '';
      postFixup = ''
        find "$out/Applications" -type f | while read -r file; do
          isMachO "$file" || continue
          ${llvmPackages.bintools-unwrapped}/bin/llvm-otool -L "$file" | sed -n 's|^[[:space:]]*\(/nix/store/[^ ]*\) (.*|\1|p' | while read -r lib; do
            case "''${lib##*/}" in
              libresolv.9.dylib | libcups.2.dylib | libiconv.2.dylib)
                ${llvmPackages.bintools-unwrapped}/bin/llvm-install-name-tool -change "$lib" "/usr/lib/''${lib##*/}" "$file"
                ;;
              *)
                echo "$file loads $lib" >&2
                exit 1
                ;;
            esac
          done
        done
      '';
    };
  };

  linuxUnwrapped = {
    configureFlags = [
      "--enable-default-toolkit=cairo-gtk3-wayland"
      "--enable-system-pixman"
      "--with-system-ffi"
      "--with-system-jpeg"
      "--with-system-libevent"
      "--with-system-libvpx"
      "--with-system-nspr"
      "--with-system-nss"
      "--with-system-png"
      "--with-system-webp"
      "--with-system-zlib"
    ];
    override = {
      pgoSupport = false;
      enableDebugSymbols = false;
      crashreporterSupport = false;
      alsaSupport = false;
      jackSupport = false;
      sndioSupport = false;
    };
    attrs = previous: {
      buildInputs = previous.buildInputs ++ [ pkgs.alsa-lib ];
      postInstall = ''
        rm -rf "$out/share/idl" "$out/include" "$out"/lib/firefox-devel-*
        cd ..
      '';
    };
  };

  platformUnwrapped = if isDarwin then darwinUnwrapped else linuxUnwrapped;

  unwrapped =
    (mach.override (
      toolchain
      // {
        requireSigning = false;
        allowAddonSideload = true;
        enableOfficialBranding = false;
        buildPackages = pkgs.buildPackages // toolchain;
        pkgsBuildBuild = pkgs.pkgsBuildBuild // toolchain;
        rustPlatform = pkgs.rustPlatform // {
          inherit bindgenHook;
        };
      }
      // platformUnwrapped.override
    )).overrideAttrs
      (
        previous:
        {
          patches = seriesPatches;
          patchFlags = [
            "-p1"
            "--fuzz=0"
          ];
          hardeningDisable = [ "all" ];
          configureFlags = without (
            [
              "--disable-tests"
              "--disable-updater"
              "--with-distribution-id=org.nixos"
              "--enable-lto=cross,full"
              "--enable-ffmpeg"
            ]
            ++ platformUnwrapped.configureFlags
          ) previous.configureFlags;
          doInstallCheck = false;
          passthru = previous.passthru // {
            inherit
              pgoProfile
              rust
              tag
              revision
              series
              engine
              ;
          };
        }
        // platformUnwrapped.attrs previous
        // lib.optionalAttrs cached {
          nativeBuildInputs = previous.nativeBuildInputs ++ [ pkgs.sccache ];
          env = previous.env // {
            SCCACHE_DIR = compilerCache.directory;
            SCCACHE_CACHE_SIZE = compilerCache.maxSize;
            SCCACHE_IDLE_TIMEOUT = "0";
            SCCACHE_C_CUSTOM_CACHE_BUSTER = "firefox-${version}";
          };
          preConfigure = previous.preConfigure + ''
            if [ -w "$SCCACHE_DIR" ]; then
              find "$SCCACHE_DIR" -user "$(id -u)" -exec chmod g+rwX {} + || echo "some compiler cache entries stay owner-only" >&2
              appendToVar configureFlags --with-ccache=sccache
            else
              echo "$SCCACHE_DIR is not writable by this builder; building without the compiler cache" >&2
            fi
          '';
          postBuild = ''
            if [ -w "$SCCACHE_DIR" ]; then
              sccache --stop-server
              find "$SCCACHE_DIR" -user "$(id -u)" -exec chmod g+rwX {} + || echo "some compiler cache entries stay owner-only" >&2
            fi
          ''
          + previous.postBuild;
        }
      );

  runtimeLibraries = with pkgs; [
    libglvnd
    libgbm
    libva
    (lib.getLib udev)
    pciutils
    vulkan-loader
    (lib.getLib ffmpeg)
    libpulseaudio
  ];
  dlopeners = [
    "libxul.so"
    "libnspr4.so"
    "gfxtest"
  ];

  appDir = if isDarwin then "Applications" else "lib/firefox";
  installApp =
    if isDarwin then
      ''
        mkdir -p "$out/Applications"
        cp -R ${unwrapped}/Applications/*.app "$out/Applications/"
        chmod -R u+w "$out/Applications"
      ''
    else
      ''
        mkdir -p "$out/lib"
        cp -R ${unwrapped}/lib/firefox "$out/lib/firefox"
        chmod -R u+w "$out/lib/firefox"
        for file in ${lib.concatStringsSep " " dlopeners}; do
          patchelf --add-rpath ${lib.makeLibraryPath runtimeLibraries} "$out/lib/firefox/$file"
        done
      '';

  firefox =
    pkgs.runCommand "betake-firefox-${version}"
      {
        nativeBuildInputs = [
          pkgs.git
          betake-engine
        ]
        ++ lib.optional (!isDarwin) pkgs.patchelf;
        passthru = {
          inherit
            unwrapped
            tag
            revision
            series
            engine
            ;
          tests.manifest = manifestCheck;
        };
        inherit (unwrapped) meta;
      }
      ''
        ${installApp}
        mkdir source
        tar -xJf ${src} -C source --strip-components=1
        for patch in ${lib.concatStringsSep " " seriesPatches}; do
          patch -d source -p1 --fuzz=0 -s -i "$patch"
        done
        betake-engine firefox tree-manifest --engine-dir ${engine} --source "$PWD/source" --app-dir "$out/${appDir}"
        rm -rf source
      '';

  manifestCheck =
    pkgs.runCommand "betake-firefox-manifest-check" { nativeBuildInputs = [ pkgs.jq ]; }
      ''
        manifest=$(echo ${firefox}/${
          if isDarwin then "Applications/*.app/Contents/Resources" else "lib/firefox"
        }/betake-patches.json)
        test "$(jq -r .tag "$manifest")" = ${tag}
        test "$(jq -r .revision "$manifest")" = ${revision}
        test "$(jq -r '[.patches[].name + ".patch"] | join(" ")' "$manifest")" = ${lib.escapeShellArg (lib.concatStringsSep " " series)}
        ${lib.concatImapStrings (index: name: ''
          test "$(jq -r '.patches[${toString (index - 1)}].sha256' "$manifest")" = "$(sha256sum ${engine}/patches/${name} | cut -d ' ' -f 1)"
        '') series}
        ${lib.optionalString (!isDarwin) ''
          for file in ${lib.concatStringsSep " " dlopeners}; do
            ${pkgs.patchelf}/bin/patchelf --print-rpath ${firefox}/lib/firefox/$file | grep -q ${lib.getLib pkgs.libglvnd}/lib
          done
        ''}
        cp "$manifest" "$out"
      '';
in
firefox

{
  pkgs,
  lib,
  config,
  ...
}:

let
  mozillaPin = lib.splitString " " (lib.trim (builtins.readFile ./engine/firefox/MOZILLA_BUILD));
  mozillaTask = builtins.elemAt mozillaPin 0;
  mozillaBuild = pkgs.stdenvNoCC.mkDerivation {
    name = "firefox-mozilla-add-on-devel";
    src = pkgs.fetchurl {
      url = "https://firefox-ci-tc.services.mozilla.com/api/queue/v1/task/${mozillaTask}/artifacts/public/build/target.dmg";
      sha256 = builtins.elemAt mozillaPin 1;
    };
    nativeBuildInputs = [ pkgs._7zz ];
    unpackPhase = ''
      7zz x -y -bso0 -bsp0 -ovolume "$src" '*/*.app'
    '';
    installPhase = ''
      mkdir -p "$out"
      mv volume/*/*.app "$out/Firefox.app"
    '';
    dontFixup = true;
  };
  chromeForTesting = pkgs.callPackage ./engine/chrome/package.nix { };
  webkit = pkgs.callPackage ./engine/webkit/package.nix { };
in
{
  packages = [
    pkgs._7zz
    pkgs.curl
    pkgs.jq
    pkgs.nodejs
    pkgs.openssl
    pkgs.cargo-nextest
    pkgs.cargo-deny
    pkgs.cargo-machete
    pkgs.sccache
  ];

  languages.python = {
    enable = true;
    package = pkgs.python312;
    lsp.enable = false;
    venv.enable = true;
    uv = {
      enable = true;
      sync = {
        enable = true;
        arguments = [ "--frozen" ];
      };
    };
  };

  languages.go.enable = true;

  languages.rust = {
    enable = true;
    channel = "nixpkgs";
    components = [
      "rustc"
      "cargo"
      "clippy"
      "rustfmt"
    ];
    lsp.enable = false;
  };

  env.RUSTC_WRAPPER = lib.getExe pkgs.sccache;
  env.CARGO_INCREMENTAL = "0";

  env.BETAKE_TZPATH = "${pkgs.tzdata}/share/zoneinfo";

  env.GOFLAGS = "-tags=${lib.concatStringsSep "," (import ./nix/tailnet-tags.nix)}";

  env.UV_PYTHON_DOWNLOADS = "never";

  scripts.lint.exec = ''
    ruff check tests "$@"
  '';

  scripts.typecheck.exec = ''
    export UV_PROJECT_ENVIRONMENT=${config.devenv.state}/typecheck-venv
    uv sync --frozen --exact --extra viewer --quiet
    PATH="$UV_PROJECT_ENVIRONMENT/bin:$PATH" ci/tier1 typecheck "$@"
  '';

  enterShell =
    lib.optionalString (pkgs.stdenv.hostPlatform.system == "aarch64-darwin") ''
      export BETAKE_FIREFOX_MOZILLA_APP="''${BETAKE_FIREFOX_MOZILLA_APP:-${mozillaBuild}/Firefox.app}"
    ''
    + lib.optionalString (lib.meta.availableOn pkgs.stdenv.hostPlatform chromeForTesting) ''
      export BETAKE_CHROME_FOR_TESTING_DIR="''${BETAKE_CHROME_FOR_TESTING_DIR:-${chromeForTesting}}"
    ''
    + lib.optionalString (lib.meta.availableOn pkgs.stdenv.hostPlatform webkit) ''
      export BETAKE_WEBKIT_DIR="''${BETAKE_WEBKIT_DIR:-${webkit}}"
    ''
    + lib.optionalString pkgs.stdenv.hostPlatform.isLinux ''
      export BETAKE_BUBBLEWRAP="''${BETAKE_BUBBLEWRAP:-${lib.getExe pkgs.bubblewrap}}"
      export BETAKE_LAB_SANDBOX_REQUIRED="''${BETAKE_LAB_SANDBOX_REQUIRED:-1}"
      export BETAKE_PS_BIN=${pkgs.procps}/bin/ps
    '';

  enterTest = ''
    uv lock --check
    ci/tier1 lint
    typecheck
    ci/tier1 unit
    ci/tier1 boundary
    ci/tier1 broker-boundary
    ci/tier1 go
    ci/tier1 rust-lint
    ci/tier1 rust-test
    ci/tier1 package
    python --version
    uv --version
    cargo --version
  '';
}

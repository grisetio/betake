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
in
{
  packages = [
    pkgs._7zz
    pkgs.basedpyright
    pkgs.openssl
    pkgs.ruff
  ];

  languages.python = {
    enable = true;
    package = pkgs.python312;
    lsp.enable = false;
    uv = {
      enable = true;
      sync = {
        enable = true;
        arguments = [ "--frozen" ];
      };
    };
  };

  languages.go.enable = true;

  env.GOFLAGS = "-tags=ts_omit_peerapiserver,ts_omit_portmapper";

  env.UV_PYTHON_DOWNLOADS = "never";

  scripts.lint.exec = ''
    ruff check src tests engine "$@"
  '';

  scripts.typecheck.exec = ''
    export UV_PROJECT_ENVIRONMENT=${config.devenv.state}/typecheck-venv
    uv sync --frozen --exact --extra viewer --quiet
    basedpyright --pythonpath "$UV_PROJECT_ENVIRONMENT/bin/python" "$@"
  '';

  enterShell = lib.optionalString (pkgs.stdenv.hostPlatform.system == "aarch64-darwin") ''
    export BETAKE_FIREFOX_MOZILLA_APP="''${BETAKE_FIREFOX_MOZILLA_APP:-${mozillaBuild}/Firefox.app}"
  '';

  enterTest = ''
    uv lock --check
    ruff format --check src tests engine
    lint
    typecheck
    uv run python -c "import betake"
    uv run python -m unittest discover -s tests -q -b
    test -z "$(gofmt -l tailnet)"
    go -C tailnet vet ./...
    go -C tailnet test -race ./...
    python --version
    uv --version
  '';
}

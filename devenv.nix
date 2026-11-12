{ pkgs, config, ... }:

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
    uv sync --frozen --exact --extra camoufox --quiet
    basedpyright --pythonpath "$UV_PROJECT_ENVIRONMENT/bin/python" "$@"
  '';

  enterTest = ''
    uv lock --check
    ruff format --check src tests engine
    lint
    typecheck
    uv run python -c "import betake"
    uv run python -m unittest discover -s tests -v
    test -z "$(gofmt -l tailnet)"
    go -C tailnet vet ./...
    go -C tailnet test -race ./...
    UV_PROJECT_ENVIRONMENT=${config.devenv.state}/typecheck-venv uv run --no-sync python -m unittest -v tests.test_benchmark_switch_identity.CamoufoxIdentityTests
    python --version
    uv --version
  '';
}

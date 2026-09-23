{ pkgs, ... }:

{
  packages = [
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

  env.UV_PYTHON_DOWNLOADS = "never";

  enterTest = ''
    uv lock --check
    ruff format --check src tests
    uv run python -c "import live_web"
    uv run python -m unittest discover -s tests -v
    python --version
    uv --version
  '';
}

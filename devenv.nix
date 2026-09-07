{ pkgs, ... }:

{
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
    uv run python -c "import live_web"
    python --version
    uv --version
  '';
}

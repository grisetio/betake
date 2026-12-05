{ betake }:

betake.overrideAttrs (previous: {
  pname = "betake-engine";
  cargoBuildFlags = [ "--bin=betake-engine" ];
  outputs = [ "out" ];
  postInstall = "";
  doInstallCheck = false;
  meta = previous.meta // {
    description = "Build-only tooling for betake's browser engines";
    mainProgram = "betake-engine";
  };
})

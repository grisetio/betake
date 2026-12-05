{ self }:
{
  _file = ./home-manager.nix;
  key = "betake-home-manager";
  imports = [
    (
      {
        config,
        lib,
        pkgs,
        ...
      }:

      let
        cfg = config.programs.betake;
        home = config.home.homeDirectory;
        flakePackages = self.packages.${pkgs.stdenv.hostPlatform.system} or { };
        flakePackage =
          name:
          flakePackages.${name}
            or (throw "betake: the flake builds no ${name} for ${pkgs.stdenv.hostPlatform.system}; set programs.betake options to packages for this system");
        assets = lib.importJSON ./assets.json;
        addonIds = map (name: assets.addons.${name}.id) [
          "ublock-origin"
          "consent-o-matic"
        ];
        skillDirectories = {
          claude = ".claude/skills/betake";
          codex = ".codex/skills/betake";
        };

        environment = {
          BETAKE_DATA_DIR = cfg.dataDir;
          BETAKE_RUNTIME_DIR = cfg.runtimeDir;
          BETAKE_SOCKET_PATH = cfg.socketPath;
          BETAKE_ADDON_PATHS = lib.concatMapStringsSep ":" (id: "${cfg.addonsPackage}/addons/${id}") addonIds;
          BETAKE_FIREFOX_PATCHED_BROWSER_DIR = cfg.firefoxDir;
          BETAKE_FIREFOX_RELEASE_LINE = cfg.releaseLine;
          BETAKE_UBLOCK_PHISHING_LIST = "${cfg.addonsPackage}/filter-lists/curben-phishing.txt";
        }
        // lib.optionalAttrs (cfg.handoff == "loopback") {
          BETAKE_SERVE_VIEW_ON_LOOPBACK = "1";
        }
        // lib.optionalAttrs (cfg.handoff == "tailnet") {
          BETAKE_TAILNET_HELPER = lib.getExe cfg.tailnetPackage;
        }
        // cfg.extraEnvironment;

        installConfig = {
          format = 1;
          socket_path = cfg.socketPath;
          data_dir = cfg.dataDir;
          runtime_dir = cfg.runtimeDir;
          firefox_dir = cfg.firefoxDir;
          firefox_release_line = cfg.releaseLine;
          addon_paths = map (id: "${cfg.addonsPackage}/addons/${id}") addonIds;
          phishing_list = "${cfg.addonsPackage}/filter-lists/curben-phishing.txt";
          serve_view_on_loopback = cfg.handoff == "loopback";
        }
        // lib.optionalAttrs (cfg.handoff == "tailnet") {
          tailnet_helper = lib.getExe cfg.tailnetPackage;
        };

        brokerEnvironment = environment // {
          HOME = home;
          PATH = "/usr/bin:/bin:/usr/sbin:/sbin";
        };

        labVariables = [
          "BETAKE_CHROME_FOR_TESTING_DIR"
          "BETAKE_WEBKIT_DIR"
          "BETAKE_LIGHTHOUSE_DIR"
        ];
        activeLabEnv = lib.listToAttrs (
          map (name: {
            inherit name;
            value = "1";
          }) (builtins.filter (name: (environment.${name} or "") != "") labVariables)
        );
        skillFile =
          if activeLabEnv == { } && (cfg.package ? skill) then
            "${cfg.package.skill}/SKILL.md"
          else
            pkgs.runCommand "betake-skill.md" activeLabEnv ''
              "${cfg.package}/bin/betake" skill > "$out"
            '';
      in
      {
        options.programs.betake = {
          enable = lib.mkEnableOption "betake headless Firefox broker and CLI";

          handoff = lib.mkOption {
            type = lib.types.enum [
              "loopback"
              "tailnet"
            ];
            default = "loopback";
            description = "Where the broker serves the handoff view: on loopback only, or on the tailnet through the betake-tailnet helper.";
          };

          package = lib.mkOption {
            type = lib.types.package;
            default = flakePackage "betake";
            defaultText = lib.literalExpression "betake.packages.\${system}.betake";
            description = "betake build that provides the CLI, the broker, the security watch and SKILL.md.";
          };

          tailnetPackage = lib.mkOption {
            type = lib.types.package;
            default = flakePackage "betake-tailnet";
            defaultText = lib.literalExpression "betake.packages.\${system}.betake-tailnet";
            description = "Tailnet helper that serves the handoff view when handoff is \"tailnet\".";
          };

          firefoxPackage = lib.mkOption {
            type = lib.types.nullOr lib.types.package;
            default = flakePackage "betake-firefox";
            defaultText = lib.literalExpression "betake.packages.\${system}.betake-firefox";
            description = "Patched Firefox build. Set to null and set firefoxDir to use a Firefox unpacked outside Nix.";
          };

          firefoxDir = lib.mkOption {
            type = lib.types.str;
            default = if cfg.firefoxPackage != null then "${cfg.firefoxPackage}/Applications" else "";
            defaultText = lib.literalExpression ''"''${firefoxPackage}/Applications"'';
            description = "Directory that holds the patched Firefox application, passed as BETAKE_FIREFOX_PATCHED_BROWSER_DIR.";
          };

          addonsPackage = lib.mkOption {
            type = lib.types.package;
            default = flakePackage "betake-addons";
            defaultText = lib.literalExpression "betake.packages.\${system}.betake-addons";
            description = "Add-on and filter-list bundle with addons/<id> directories and filter-lists/curben-phishing.txt.";
          };

          releaseLine = lib.mkOption {
            type = lib.types.enum [
              "rapid"
              "esr"
            ];
            default = "rapid";
            description = "Firefox release line that the broker and the security watch follow.";
          };

          dataDir = lib.mkOption {
            type = lib.types.str;
            default = "${home}/.local/share/betake";
            defaultText = lib.literalExpression ''"''${config.home.homeDirectory}/.local/share/betake"'';
            description = "Directory for profiles, identity and journals.";
          };

          runtimeDir = lib.mkOption {
            type = lib.types.str;
            default = "${home}/Library/Caches/betake/runtime";
            defaultText = lib.literalExpression ''"''${config.home.homeDirectory}/Library/Caches/betake/runtime"'';
            description = "Directory for the broker's runtime files.";
          };

          socketPath = lib.mkOption {
            type = lib.types.str;
            default = "${cfg.runtimeDir}/broker.sock";
            defaultText = lib.literalExpression ''"''${runtimeDir}/broker.sock"'';
            description = "Unix socket where the broker listens and the CLI connects.";
          };

          skills = lib.mkOption {
            type = lib.types.listOf (
              lib.types.enum [
                "claude"
                "codex"
              ]
            );
            default = [
              "claude"
              "codex"
            ];
            description = "Agents that receive the betake SKILL.md.";
          };

          extraEnvironment = lib.mkOption {
            type = lib.types.attrsOf lib.types.str;
            default = { };
            example = lib.literalExpression ''{ BETAKE_CHROME_FOR_TESTING_DIR = "/opt/chrome-for-testing"; }'';
            description = "Variables added to the session and to the broker's environment.";
          };
        };

        config = lib.mkIf cfg.enable {
          assertions = [
            {
              assertion = pkgs.stdenv.hostPlatform.isDarwin;
              message = "programs.betake supports macOS only: it runs the broker as a launchd agent, and no systemd service is wired for Linux yet.";
            }
            {
              assertion = !pkgs.stdenv.hostPlatform.isDarwin || cfg.firefoxDir != "";
              message = "programs.betake.firefoxDir is empty: set firefoxPackage, or set firefoxDir to the directory that holds the patched Firefox application.";
            }
            {
              assertion =
                !pkgs.stdenv.hostPlatform.isDarwin
                || (config.launchd.agents.betake-broker.config.ProcessType or null) == "Interactive";
              message = "betake-broker must keep ProcessType = Interactive: it sets the browser's timer latency tier (betake#307).";
            }
          ];

          home.packages = [ cfg.package ] ++ lib.optional (cfg.handoff == "tailnet") cfg.tailnetPackage;

          home.sessionVariables = environment;

          home.file =
            lib.listToAttrs (
              map (agent: {
                name = "${skillDirectories.${agent}}/SKILL.md";
                value.source = skillFile;
              }) cfg.skills
            )
            // {
              "Library/Application Support/betake/install.json".text = builtins.toJSON installConfig + "\n";
            };

          launchd.agents.betake-broker = {
            enable = true;
            config = {
              ProgramArguments = [ "${cfg.package}/bin/betake-broker" ];
              EnvironmentVariables = brokerEnvironment;
              KeepAlive = true;
              RunAtLoad = true;
              ExitTimeOut = 45;
              ProcessType = "Interactive";
              StandardOutPath = "${home}/Library/Logs/betake-broker.log";
              StandardErrorPath = "${home}/Library/Logs/betake-broker.log";
            };
          };

          launchd.agents.betake-security-watch = {
            enable = true;
            config = {
              ProgramArguments = [ "${cfg.package}/bin/betake-security-watch" ];
              EnvironmentVariables = {
                HOME = home;
                BETAKE_DATA_DIR = cfg.dataDir;
                BETAKE_FIREFOX_RELEASE_LINE = cfg.releaseLine;
              };
              RunAtLoad = true;
              StartInterval = 3 * 60 * 60;
              ProcessType = "Background";
              StandardOutPath = "${home}/Library/Logs/betake-security-watch.log";
              StandardErrorPath = "${home}/Library/Logs/betake-security-watch.log";
            };
          };
        };
      }
    )
  ];
}

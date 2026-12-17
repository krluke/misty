# NixOS module for the Nexus Compositor.
#
#   programs.nexus.enable = true;
#
# 既定で tty1 上に systemd サービスとして起動し (autoStart)、クラッシュ時は
# 自動再起動する。display-manager (Ly/greetd等) から使う場合は
# `programs.nexus.autoStart = false;` にして sessionPackages 経由で起動する。
self:
{
  config,
  lib,
  pkgs,
  utils,
  ...
}:

with lib;

let
  cfg = config.programs.nexus;
  system = pkgs.stdenv.hostPlatform.system;
  unitName = "nexus-${cfg.tty}";
  # UX テンプレートはコアへ同梱しない。外部配布 (nexus-ui 等) の
  # `templates/` を `templateDir` で指定する。未指定なら雛形だけがある。
  templateDirValue =
    if cfg.templateDir != null then
      toString cfg.templateDir
    else
      "${cfg.package}/share/nexus/templates";
in
{
  options.programs.nexus = {
    enable = mkEnableOption "the Nexus Wayland compositor";

    package = mkOption {
      type = types.package;
      default = self.packages.${system}.nexus-compositor;
      defaultText = literalExpression "nexus.packages.\${pkgs.stdenv.hostPlatform.system}.nexus-compositor";
      description = "The nexus-compositor package to use.";
    };

    user = mkOption {
      type = types.str;
      default = "nexus";
      description = "User to run the compositor as. Must exist.";
    };

    tty = mkOption {
      type = types.str;
      default = "tty1";
      description = "Virtual terminal used for the systemd auto-start service.";
    };

    autoStart = mkOption {
      type = types.bool;
      default = true;
      description = ''
        Install a systemd service that starts Nexus on {option}`programs.nexus.tty`
        and restarts it on exit/crash. Disable when launching from a
        display-manager session instead.
      '';
    };

    restartIfChanged = mkOption {
      type = types.bool;
      default = false;
      description = "Restart the service when its configuration changes.";
    };

    autoRestart = mkOption {
      type = types.bool;
      default = true;
      description = "Restart the compositor automatically if it exits or crashes.";
    };

    session = mkOption {
      type = types.bool;
      default = true;
      description = "Expose Nexus as a Wayland session for display managers.";
    };

    template = mkOption {
      type = types.str;
      default = "standard";
      description = "Template used by the auto-start service (`--template`).";
    };

    templateDir = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = literalExpression "./nexus-ui/templates";
      description = ''
        Directory containing UI templates (for example the `templates/`
        directory of Nexus-Ecosystem/nexus-ui). The compositor no longer
        bundles UX templates; when null, only the package's `_template`
        scaffold is available.
      '';
    };

    templates = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = ''
        Templates exposed as individual Wayland sessions (visible on the
        login screen). Names resolve under {option}`programs.nexus.templateDir`.
        Empty by default because the core package ships no UX templates.
      '';
    };

    settings = mkOption {
      type = types.attrsOf types.str;
      default = { };
      example = {
        NEXUS_SCALE = "1.5";
        NEXUS_DPMS_TIMEOUT = "600";
      };
      description = "Environment variables (typically `NEXUS_*`) passed to the compositor.";
    };

    configFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = literalExpression "./nexus.js";
      description = "Path to the JS config, exported as `NEXUS_CONFIG`.";
    };

    extraArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Extra command line arguments passed to nexus-compositor.";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.session -> cfg.package ? providedSessions;
        message = "programs.nexus.package must provide wayland sessions.";
      }
    ];

    environment.systemPackages = [ cfg.package ];

    # テンプレートごとに Wayland セッションを生成し、ログイン画面で選べるようにする。
    services.displayManager.sessionPackages = mkIf cfg.session (
      map (
        name:
        (pkgs.runCommand "nexus-session-${name}" { } ''
          mkdir -p $out/share/wayland-sessions
          cat > $out/share/wayland-sessions/nexus-${name}.desktop <<EOF
          [Desktop Entry]
          Name=Nexus (${name})
          Comment=Web-Driven Wayland Compositor (${name})
          Exec=env NEXUS_TEMPLATE_DIR=${templateDirValue} ${cfg.package}/bin/nexus-compositor --template ${name}
          Type=Application
          DesktopNames=nexus-${name}
          EOF
        '').overrideAttrs
          (_: {
            passthru.providedSessions = [ "nexus-${name}" ];
          })
      ) cfg.templates
    );

    # 描画に必要なカーネル/ユーザ空間 (DRM/GBM/EGL)。
    hardware.graphics.enable = mkDefault true;
    security.polkit.enable = mkDefault true;

    systemd.services.${unitName} = mkIf cfg.autoStart {
      description = "Nexus Wayland compositor (${cfg.tty})";
      after = [
        "systemd-user-sessions.service"
        "plymouth-start.service"
        "plymouth-quit.service"
        "systemd-logind.service"
        "getty@${cfg.tty}.service"
      ];
      before = [ "graphical.target" ];
      wants = [
        "systemd-user-sessions.service"
        "systemd-logind.service"
        "dbus.socket"
        "plymouth-quit.service"
      ];
      wantedBy = [ "graphical.target" ];
      conflicts = [ "getty@${cfg.tty}.service" ];

      restartIfChanged = cfg.restartIfChanged;
      unitConfig.ConditionPathExists = "/dev/${cfg.tty}";

      serviceConfig = {
        Type = "simple";
        ExecStart = "${cfg.package}/bin/nexus-compositor --template ${cfg.template} ${
          escapeShellArgs cfg.extraArgs
        }";
        User = cfg.user;

        IgnoreSIGPIPE = "no";

        # getty を置き換えるため utmp へ記録する (w/who に出る)。
        UtmpIdentifier = "%n";
        UtmpMode = "user";

        # 仮想端末を占有する。
        TTYPath = "/dev/${cfg.tty}";
        TTYReset = "yes";
        TTYVHangup = "yes";
        TTYVTDisallocate = "yes";
        StandardInput = "tty-fail";
        StandardOutput = "journal";
        StandardError = "journal";

        # シート (DRM/input) へアクセスするためのログインセッション。
        PAMName = "nexus";

        Restart = mkIf cfg.autoRestart "always";
        RestartSec = mkIf cfg.autoRestart "2s";
      };

      environment = cfg.settings // {
        NEXUS_TEMPLATE_DIR = templateDirValue;
      } // optionalAttrs (cfg.configFile != null) {
        NEXUS_CONFIG = toString cfg.configFile;
      };
    };

    security.pam.services.nexus = mkIf cfg.autoStart {
      useDefaultRules = false;
      rules = {
        auth = utils.pam.autoOrderRules [
          {
            name = "unix";
            control = "required";
            modulePath = config.security.pam.pam_unixModulePath;
            settings.nullok = true;
          }
        ];
        account = utils.pam.autoOrderRules [
          {
            name = "unix";
            control = "required";
            modulePath = config.security.pam.pam_unixModulePath;
          }
        ];
        session = utils.pam.autoOrderRules [
          {
            name = "unix";
            control = "required";
            modulePath = config.security.pam.pam_unixModulePath;
          }
          {
            name = "env";
            control = "required";
            modulePath = "${config.security.pam.package}/lib/security/pam_env.so";
            settings.conffile = "/etc/pam/environment";
            settings.readenv = 0;
          }
          {
            name = "systemd";
            control = "required";
            modulePath = "${config.systemd.package}/lib/security/pam_systemd.so";
          }
        ];
      };
    };
  };
}

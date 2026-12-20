# NixOS module for the Misty Compositor.
#
#   programs.misty.enable = true;
#
# 既定で tty1 上に systemd サービスとして起動し (autoStart)、クラッシュ時は
# 自動再起動する。display-manager (Ly/greetd等) から使う場合は
# `programs.misty.autoStart = false;` にして sessionPackages 経由で起動する。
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
  cfg = config.programs.misty;
  system = pkgs.stdenv.hostPlatform.system;
  unitName = "misty-${cfg.tty}";
  # UX templates are not bundled with the core. Point templateDir at a
  # user-provided (externally borrowed) templates directory; when unset only
  # the scaffold template exists.
  templateDirValue =
    if cfg.templateDir != null then
      "${cfg.templateDir}"
    else
      "${cfg.package}/share/misty/templates";
  # Display-manager sessions launch via a .desktop Exec line rather than a
  # systemd unit, so pass the same settings/configFile/extraArgs explicitly.
  # Some display managers (notably Ly) split quoted values containing spaces
  # inside Exec=, so never put environment assignments directly in Exec.
  # Generate a store-path launcher script and reference it with a spaceless
  # path instead.
  sessionEnvPairs =
    lib.mapAttrsToList (name: value: "${name}=${value}") (
      cfg.settings // { MISTY_TEMPLATE_DIR = templateDirValue; }
    )
    ++ lib.optional (cfg.configFile != null) "MISTY_CONFIG=${toString cfg.configFile}";
  mkSessionLauncher = name:
    let
      envArgs = lib.concatMapStringsSep " " lib.escapeShellArg sessionEnvPairs;
      extraArgs = lib.optionalString (cfg.extraArgs != [ ]) (
        " " + lib.concatMapStringsSep " " lib.escapeShellArg cfg.extraArgs
      );
    in
    pkgs.writeShellScript "misty-session-${name}" ''
      exec ${lib.escapeShellArg "${pkgs.coreutils}/bin/env"} ${envArgs} \
        ${lib.escapeShellArg "${cfg.package}/bin/misty-compositor"} \
        --template ${lib.escapeShellArg name}${extraArgs}
    '';
in
{
  options.programs.misty = {
    enable = mkEnableOption "the Misty Wayland compositor";

    package = mkOption {
      type = types.package;
      default = self.packages.${system}.misty-compositor;
      defaultText = literalExpression "misty.packages.\${pkgs.stdenv.hostPlatform.system}.misty-compositor";
      description = "The misty-compositor package to use.";
    };

    user = mkOption {
      type = types.str;
      default = "misty";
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
        Install a systemd service that starts Misty on {option}`programs.misty.tty`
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
      description = "Expose Misty as a Wayland session for display managers.";
    };

    template = mkOption {
      type = types.str;
      default = "standard";
      description = "Template used by the auto-start service (`--template`).";
    };

    templateDir = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = literalExpression "./templates";
      description = ''
        Directory containing user-provided UI templates (borrowed from an
        external repository or kept locally). The compositor does not bundle
        UX templates; when null, only the package's `_template` scaffold is
        available.
      '';
    };

    templates = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = ''
        Templates exposed as individual Wayland sessions (visible on the
        login screen). Names resolve under {option}`programs.misty.templateDir`.
        Empty by default because the core package ships no UX templates.
      '';
    };

    settings = mkOption {
      type = types.attrsOf types.str;
      default = { };
      example = {
        MISTY_SCALE = "1.5";
        MISTY_DPMS_TIMEOUT = "600";
      };
      description = "Environment variables (typically `MISTY_*`) passed to the compositor.";
    };

    configFile = mkOption {
      type = types.nullOr types.path;
      default = null;
      example = literalExpression "./misty.js";
      description = "Path to the JS config, exported as `MISTY_CONFIG`.";
    };

    extraArgs = mkOption {
      type = types.listOf types.str;
      default = [ ];
      description = "Extra command line arguments passed to misty-compositor.";
    };
  };

  config = mkIf cfg.enable {
    assertions = [
      {
        assertion = cfg.session -> cfg.package ? providedSessions;
        message = "programs.misty.package must provide wayland sessions.";
      }
    ];

    environment.systemPackages = [ cfg.package ];

    # テンプレートごとに Wayland セッションを生成し、ログイン画面で選べるようにする。
    services.displayManager.sessionPackages = mkIf cfg.session (
      map (
        name:
        let
          launcher = mkSessionLauncher name;
        in
        (pkgs.runCommand "misty-session-${name}" { } ''
          mkdir -p $out/share/wayland-sessions
          cat > $out/share/wayland-sessions/misty-${name}.desktop <<EOF
          [Desktop Entry]
          Name=Misty (${name})
          Comment=Web-Driven Wayland Compositor (${name})
          Exec=${launcher}
          Type=Application
          DesktopNames=misty-${name}
          EOF
        '').overrideAttrs
          (_: {
            passthru.providedSessions = [ "misty-${name}" ];
          })
      ) cfg.templates
    );

    # 描画に必要なカーネル/ユーザ空間 (DRM/GBM/EGL)。
    hardware.graphics.enable = mkDefault true;
    security.polkit.enable = mkDefault true;

    systemd.services.${unitName} = mkIf cfg.autoStart {
      description = "Misty Wayland compositor (${cfg.tty})";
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
        ExecStart = "${cfg.package}/bin/misty-compositor --template ${cfg.template} ${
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
        PAMName = "misty";

        Restart = mkIf cfg.autoRestart "always";
        RestartSec = mkIf cfg.autoRestart "2s";
      };

      environment = cfg.settings // {
        MISTY_TEMPLATE_DIR = templateDirValue;
      } // optionalAttrs (cfg.configFile != null) {
        MISTY_CONFIG = toString cfg.configFile;
      };
    };

    security.pam.services.misty = mkIf cfg.autoStart {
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

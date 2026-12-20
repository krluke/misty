{
  description = "Misty Compositor (仮称) - Web-Driven Wayland Compositor";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    crane.url = "github:ipetkov/crane";
  };

  outputs = { self, nixpkgs, flake-utils, crane }:
    let
      # v8 のプリビルド静的ライブラリと実機検証の都合で x86_64-linux に限定する。
      perSystem = flake-utils.lib.eachSystem [ "x86_64-linux" ] (system:
      let
        pkgs = import nixpkgs { inherit system; };
        inherit (pkgs) lib;

        # 実行に必要なライブラリのみ。rustc/cargoを含めないため、
        # 旧機への配布 (nix develop .#runtime) が軽量になる。
        runtimeLibs = with pkgs; [
          wayland
          libxkbcommon
          fontconfig
          libGL
          libglvnd
          mesa
          libgbm
          libdrm
          seatd
          systemd
          libinput
          pixman
          vulkan-loader
        ];

        # libglvnd/mesa の EGL vendor と DRI ドライバの探索パスを明示する。
        # NixOS では /run/opengl-driver があるため不要だが、非NixOS (CIの
        # Ubuntu runner等) ではこれが無いと libEGL がベンダを発見できず、
        # EGL 初期化に失敗し、winit バックエンドが起動できない。
        runtimeHook = ''
          export LD_LIBRARY_PATH="$LD_LIBRARY_PATH:${pkgs.lib.makeLibraryPath runtimeLibs}"
          export __EGL_VENDOR_LIBRARY_DIRS="${pkgs.mesa}/share/glvnd/egl_vendor.d''${__EGL_VENDOR_LIBRARY_DIRS:+:$__EGL_VENDOR_LIBRARY_DIRS}"
          export LIBGL_DRIVERS_PATH="${pkgs.mesa}/lib/dri''${LIBGL_DRIVERS_PATH:+:$LIBGL_DRIVERS_PATH}"
        '';

        misty-compositor = pkgs.callPackage ./nix/package.nix {
          craneLib = crane.mkLib pkgs;
        };

        apps = {
          misty = {
            type = "app";
            program = "${misty-compositor}/bin/misty-compositor";
          };
        };
      in {
        packages = {
          inherit misty-compositor;
          default = misty-compositor;
        };

        apps = apps // { default = apps.misty; };

        devShells.default = pkgs.mkShell {
          name = "misty-compositor";

          buildInputs = with pkgs; [
            # Rust toolchain
            rustc
            cargo
            rust-analyzer
            rustfmt
            clippy
            python3 # deno_core内蔵V8のビルドスクリプト用

            # Build essentials
            pkg-config

            # Wayland / Smithay (winit backend + 将来のDRM/udev用)
            wayland
            wayland-protocols
            wayland-scanner
            libxkbcommon
            fontconfig # cosmic-textのシステムフォント検出用
            libGL
            libglvnd       # EGL/GLヘッダ (use_system_lib用)
            mesa          # libEGL / libGLESv2
            libgbm        # libgbm (DRM/GBMバックエンドのリンク用)
            libdrm
            seatd
            systemd       # libudev
            libinput
            pixman
            vulkan-loader

            # Nestedテスト用コンポジタ + デバッグ用クライアント
            weston
            alacritty
            foot
            swaybg        # layer-shell (背景) クライアント。e2eのlayer-shell検証用
            wofi          # 外部ランチャー (drun)。standard テンプレート (misty-ui) の Super+D で起動
            grim          # wlr-screencopy クライアント。e2eのscreencopy検証用
            wayland-utils # wayland-info, wayland-scanner等

            # XWayland (X11クライアント対応) + テスト用X11クライアント
            xwayland
            xauth
            xeyes
            # クリップボード連携の検証用 (Wayland⇔X)
            wl-clipboard
            xclip

            # GitHub / CI
            gh
            curl
          ];

          shellHook = runtimeHook + ''
            echo "=== Misty Compositor devShell ==="
            echo "  rustc $(rustc --version 2>/dev/null || echo missing)"
            echo "  cargo $(cargo --version 2>/dev/null || echo missing)"
            echo "  Nested test: cargo run  (親Wayland上でwinitウィンドウが開きます)"
            echo "  WAYLAND_DISPLAY=$WAYLAND_DISPLAY  DISPLAY=$DISPLAY"
          '';
        };

        devShells.runtime = pkgs.mkShell {
          name = "misty-compositor-runtime";
          buildInputs = runtimeLibs ++ (with pkgs; [
            xwayland
            xauth
            foot
            grim
            wayland-utils
            python3
            curl
            # Phase 1 実機検証用クライアント
            xeyes       # XWayland (X11) クライアント
            mesa-demos  # es2gears_wayland 等 (EGL/GLES = dmabuf経路)
          ]);
          shellHook = runtimeHook + ''
            echo "=== Misty runtime shell (DRM run/smoke) ==="
          '';
        };
      });
      mistyModule = import ./nix/module.nix self;
    in
    perSystem // {
      overlays.default = final: prev: {
        misty-compositor = final.callPackage ./nix/package.nix {
          craneLib = crane.mkLib final;
        };
      };
      nixosModules = {
        misty = mistyModule;
        default = mistyModule;
      };
    };
}

# Misty Compositor のビルド。実行時ライブラリをラップし、
# display-manager から起動できる wayland-sessions .desktop を同梱する。
#
# crane の buildDepsOnly で依存クレートだけを別 derivation にキャッシュし、
# 本体の buildPackage では Misty 自身 (とローカル patch の smithay) だけを
# 再コンパイルする。ソース変更時に依存クレートを毎回ビルドし直さない。
{
  lib,
  pkgs,
  craneLib,
  ...
}:

let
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

  # v8 (rusty_v8) のプリビルド静的ライブラリ。deno_core が有効化する
  # feature (simdutf、pointer compression無し) に対応するアーカイブを使う。
  # build.rs は RUSTY_V8_ARCHIVE に非httpのパスを渡すと展開せずコピーする
  # ため、ここで gzip を解凍して .a を用意する。
  v8Archive = pkgs.fetchurl {
    url = "https://github.com/denoland/rusty_v8/releases/download/v150.4.0/librusty_v8_simdutf_release_x86_64-unknown-linux-gnu.a.gz";
    hash = "sha256-9IdiyhDR8fxgWkQcWuQw7Izh6egPFNePvELLh4wwtHY=";
  };
  v8Lib = pkgs.runCommand "librusty_v8.a" { nativeBuildInputs = [ pkgs.gzip ]; } ''
    gunzip -c ${v8Archive} > $out
  '';

  # target/ などの生成物を除外する (パスflakeのコピーで巨大化しないため)。
  src = lib.cleanSourceWith {
    src = ../.;
    filter =
      path: type:
      !(builtins.elem (baseNameOf (toString path)) [
        "target"
        ".git"
        ".direnv"
        "result"
      ]);
  };
in
let
  # 依存クレートのビルドに影響する設定だけを commonArgs に置く。
  # ここを変更した場合だけ misty-compositor-deps が再ビルドされる。
  commonArgs = {
    pname = "misty-compositor";
    version = "0.1.0";
    inherit src;
    strictDeps = true;
    # 実機セッション用にDRMバックエンドを有効化する。
    # crane は buildRustPackage の buildFeatures を解釈しないため、
    # cargo の引数として明示する (既定の --locked も維持する)。
    cargoExtraArgs = "--locked --features drm";
    # オフラインで v8 をリンクする (fetch済みの静的ライブラリを渡す)。
    RUSTY_V8_ARCHIVE = "${v8Lib}";
    nativeBuildInputs = with pkgs; [
      pkg-config
      python3
      wayland-scanner
    ];
    buildInputs = runtimeLibs ++ (with pkgs; [ wayland-protocols ]);
  };

  cargoArtifacts = craneLib.buildDepsOnly commonArgs;
in
craneLib.buildPackage (
  commonArgs
  // {
    inherit cargoArtifacts;

    nativeBuildInputs = commonArgs.nativeBuildInputs ++ [ pkgs.makeWrapper ];

    # webui のテキスト描画テストはフォントを必要とする。サンドボックスには
    # 既定フォントが無いため、DejaVu を fontconfig 経由で与える。
    nativeCheckInputs = with pkgs; [
      fontconfig
      dejavu_fonts
    ];
    preCheck = ''
      export FONTCONFIG_FILE=${pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; }}
      # Unit tests construct Wayland displays and EGL/libinput objects. The
      # sandbox has no global ld.so cache, so expose the same runtime library
      # paths as the wrapped binary on the device.
      export LD_LIBRARY_PATH="${lib.makeLibraryPath runtimeLibs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
      export __EGL_VENDOR_LIBRARY_DIRS="${pkgs.mesa}/share/glvnd/egl_vendor.d''${__EGL_VENDOR_LIBRARY_DIRS:+:$__EGL_VENDOR_LIBRARY_DIRS}"
      export LIBGL_DRIVERS_PATH="${pkgs.mesa}/lib/dri''${LIBGL_DRIVERS_PATH:+:$LIBGL_DRIVERS_PATH}"
      export XDG_RUNTIME_DIR="$(mktemp -d)"
    '';

    postFixup = ''
      wrapProgram $out/bin/misty-compositor \
        --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath runtimeLibs}" \
        --set __EGL_VENDOR_LIBRARY_DIRS "${pkgs.mesa}/share/glvnd/egl_vendor.d" \
        --set LIBGL_DRIVERS_PATH "${pkgs.mesa}/lib/dri" \
        --set-default MISTY_BACKEND drm
    '';

    postInstall = ''
      # Ship only the `_template` scaffold. UX templates are user-provided
      # (borrowed from external repositories) and loaded via MISTY_TEMPLATE_DIR
      # or the NixOS module's templateDir option.
      mkdir -p $out/share/misty/templates
      # Store sources are read-only; crane's fixup hooks may rewrite files in
      # $out, so copy templates with writable owner permissions.
      cp -r --no-preserve=mode ${src}/templates/_template $out/share/misty/templates/
      chmod -R u+w $out/share/misty/templates

      # 既定セッション。設定・テンプレートは実行時に探索する。
      # テンプレート別セッションは NixOS module が生成する。
      mkdir -p $out/share/wayland-sessions
      cat > $out/share/wayland-sessions/misty.desktop <<EOF
      [Desktop Entry]
      Name=Misty
      Comment=Web-Driven Wayland Compositor
      Exec=$out/bin/misty-compositor
      Type=Application
      DesktopNames=misty
      EOF
    '';

    # display-manager が wayland セッションとして列挙するための識別子。
    passthru.providedSessions = [ "misty" ];

    meta = with lib; {
      description = "Web-Driven Wayland Compositor";
      license = licenses.mit;
      mainProgram = "misty-compositor";
    };
  }
)

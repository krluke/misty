# はじめに (Getting Started)

Nexus Compositor を clone して起動するまでの最短手順。前提は Nix (flakes 有効) と
Wayland セッション (ネスト起動用) です。実機の TTY/DRM で動かす場合は
`x86_64-linux` と DRM/seat 環境が必要です。

## 1. ソースからビルドして起動 (最短)

```sh
git clone https://github.com/krluke/Compositor.git
cd Compositor
nix develop
cargo build --locked
./target/debug/nexus-compositor
```

- バックエンドは自動判定 (`-b winit` なら親 Wayland 上のウィンドウ、`-b headless` なら画面なし)。
- 親 Wayland セッションの上で起動すると、fullscreen ウィンドウとして表示されます。
- ソケットは既定で `wayland-nexus-0`。別ターミナルから:

```sh
WAYLAND_DISPLAY=wayland-nexus-0 foot
```

- `--version` / `--help` でバージョンとオプションを確認できます。

設定やテンプレートが無くても、Rust の内蔵フォールバック (グリッド配置 +
内蔵キーバインド) で起動します。

## 2. Nix から使う

flake は `packages.x86_64-linux.nexus-compositor` と `apps.x86_64-linux.nexus` を提供します。

```sh
# ビルドせず直接実行。Nix package の既定バックエンドは drm (実機 TTY 用)。
# 親 Wayland 上のネスト実行なら --backend winit を指定する。
nix run github:krluke/Compositor -- --backend winit

# プロファイルへインストール
nix profile install github:krluke/Compositor#nexus-compositor
nexus-compositor --version

# ヘッドレスでの簡易確認 (実画面なし)
nix run . -- --backend headless
```

実機 (DRM/GBM/libinput) で使うバイナリは `--features drm` 付きでビルドします
(Nix package は DRM feature 込みでビルドされ、既定バックエンドも drm です)。
手動ビルドの場合:

```sh
nix develop
cargo build --locked --release --features drm
./target/release/nexus-compositor -b drm
```

## 3. UX テンプレート (standard / atlas)

UX テンプレート (`standard` / `atlas` / `_shared`) はコアに同梱せず、
`Nexus-Ecosystem/nexus-ui/templates` で配布します。コアが同梱するのは雛形
`templates/_template` のみです。

```sh
# 同じ親ディレクトリに Nexus-Ecosystem を clone している場合
NEXUS_TEMPLATE_DIR=../Nexus-Ecosystem/nexus-ui/templates \
  ./target/debug/nexus-compositor --template standard

# 直接 config.js を指定してもよい
NEXUS_CONFIG=../Nexus-Ecosystem/nexus-ui/templates/atlas/config.js \
  ./target/debug/nexus-compositor
```

テンプレート探索順は `$NEXUS_TEMPLATE_DIR` > `./templates` >
`~/.config/nexus/templates` > `/usr/share/nexus/templates` >
`/run/current-system/sw/share/nexus/templates` です。

雛形から新しいテンプレートを作る場合:

```sh
./target/debug/nexus-compositor --new-template my-theme
./target/debug/nexus-compositor --check-template ./templates/my-theme/config.js
```

詳細は [templates.md](templates.md) を参照。

## 4. NixOS module

`programs.nexus` を有効にすると、tty1 の自動起動サービスまたは
ログイン画面 (Ly 等) 用のセッションとして使えます。

```nix
{
  inputs.nexus.url = "github:krluke/Compositor";
  # ... flake の nixosConfigurations へ nixosModules.default を import

  programs.nexus = {
    enable = true;
    autoStart = true;          # tty1 で systemd サービスとして起動
    template = "standard";
    templateDir = ./nexus-ui/templates; # nexus-ui の templates ディレクトリ
    templates = [ "standard" "atlas" ]; # ログイン画面に出すセッション
  };
}
```

- `package` の既定は flake の `nexus-compositor` (DRM feature 込み) です。
- `templateDir` を省略すると、パッケージ同梱の雛形 (`_template`) だけが見えます。
- `autoStart = false` の場合は `services.displayManager.sessionPackages` に
  `templates` の各項目が追加されます (display manager が必要)。
- 出力先やプロトコル設定は `settings` (環境変数 `NEXUS_*`) で渡せます。

## 5. 検証

```sh
nix develop
./scripts/check.sh
```

`scripts/check.sh` は fmt / clippy (default + drm) / unit テスト / headless E2E を
まとめて実行します。E2E はコアの契約 (`docs/bridge-api.md`, `docs/roadmap.md`) を
検証します。

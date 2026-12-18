# はじめに (Getting Started)

Misty Compositor を clone して起動するまでの最短手順。前提は Nix (flakes 有効) と
Wayland セッション (ネスト起動用) です。実機の TTY/DRM で動かす場合は
`x86_64-linux` と DRM/seat 環境が必要です。

## 1. ソースからビルドして起動 (最短)

```sh
git clone https://github.com/krluke/Compositor.git
cd Compositor
nix develop
cargo build --locked
./target/debug/misty-compositor
```

- バックエンドは自動判定 (`-b winit` なら親 Wayland 上のウィンドウ、`-b headless` なら画面なし)。
- 親 Wayland セッションの上で起動すると、fullscreen ウィンドウとして表示されます。
- ソケットは既定で `wayland-misty-0`。別ターミナルから:

```sh
WAYLAND_DISPLAY=wayland-misty-0 foot
```

- `--version` / `--help` でバージョンとオプションを確認できます。

設定やテンプレートが無くても、Rust の内蔵フォールバック (グリッド配置 +
内蔵キーバインド) で起動します。

## 2. Nix から使う

flake は `packages.x86_64-linux.misty-compositor` と `apps.x86_64-linux.misty` を提供します。

```sh
# ビルドせず直接実行。Nix package の既定バックエンドは drm (実機 TTY 用)。
# 親 Wayland 上のネスト実行なら --backend winit を指定する。
nix run github:krluke/Compositor -- --backend winit

# プロファイルへインストール
nix profile install github:krluke/Compositor#misty-compositor
misty-compositor --version

# ヘッドレスでの簡易確認 (実画面なし)
nix run . -- --backend headless
```

実機 (DRM/GBM/libinput) で使うバイナリは `--features drm` 付きでビルドします
(Nix package は DRM feature 込みでビルドされ、既定バックエンドも drm です)。
手動ビルドの場合:

```sh
nix develop
cargo build --locked --release --features drm
./target/release/misty-compositor -b drm
```

## 3. UX テンプレート (standard / atlas)

UX テンプレート (`standard` / `atlas` / `_shared`) はコアに同梱せず、
`Misty-Ecosystem/misty-ui/templates` で配布します。コアが同梱するのは雛形
`templates/_template` のみです。

```sh
# 同じ親ディレクトリに Misty-Ecosystem を clone している場合
MISTY_TEMPLATE_DIR=../Misty-Ecosystem/misty-ui/templates \
  ./target/debug/misty-compositor --template standard

# 直接 config.js を指定してもよい
MISTY_CONFIG=../Misty-Ecosystem/misty-ui/templates/atlas/config.js \
  ./target/debug/misty-compositor
```

テンプレート探索順は `$MISTY_TEMPLATE_DIR` > `./templates` >
`~/.config/misty/templates` > `/usr/share/misty/templates` >
`/run/current-system/sw/share/misty/templates` です。

雛形から新しいテンプレートを作る場合:

```sh
./target/debug/misty-compositor --new-template my-theme
./target/debug/misty-compositor --check-template ./templates/my-theme/config.js
```

詳細は [templates.md](templates.md) を参照。

## 4. NixOS module

`programs.misty` を有効にすると、tty1 の自動起動サービスまたは
ログイン画面 (Ly 等) 用のセッションとして使えます。

```nix
{
  inputs.misty.url = "github:krluke/Compositor";
  # ... flake の nixosConfigurations へ nixosModules.default を import

  programs.misty = {
    enable = true;
    autoStart = true;          # tty1 で systemd サービスとして起動
    template = "standard";
    templateDir = ./misty-ui/templates; # misty-ui の templates ディレクトリ
    templates = [ "standard" "atlas" ]; # ログイン画面に出すセッション
  };
}
```

- `package` の既定は flake の `misty-compositor` (DRM feature 込み) です。
- `templateDir` を省略すると、パッケージ同梱の雛形 (`_template`) だけが見えます。
- `autoStart = false` の場合は `services.displayManager.sessionPackages` に
  `templates` の各項目が追加されます (display manager が必要)。
- 出力先やプロトコル設定は `settings` (環境変数 `MISTY_*`) で渡せます。

## 5. 検証

```sh
nix develop
./scripts/check.sh
```

`scripts/check.sh` は fmt / clippy (default + drm) / unit テスト / headless E2E を
まとめて実行します。E2E はコアの契約 (`docs/bridge-api.md`, `docs/layout-contract.md`,
`docs/tile-contract.md`, `docs/roadmap.md`) を検証します。実機検証は
[device-testing.md](device-testing.md) の git bundle 手順で行います。

## 6. 対応環境と既知の制限

- Nix flake は `x86_64-linux` 向けです。開発・実行には NixOS / Nix と Wayland
  環境、DRM 実機では `/dev/dri` と seat (または検証用の `MISTY_DRM_NO_SEAT=1`) が
  必要です。
- 参照実機で検証済みの構成は **2画面 DRM (eDP + HDMI)** と headless (weston /
  headless backend) です。他 GPU・他コネクタ構成での動作は保証しません。
- 実装済みの主な範囲と残課題は [roadmap.md](roadmap.md) を参照してください。
  `MISTY_*` の既定は安全側 (bridge token 必須・`/api/eval` 無効・特権 global の
  allowlist は fail-closed) です。詳細は [security.md](security.md)。
- 本格的な UX (bar / launcher / dashboard 等) はコアに同梱しません。
  `Misty-Ecosystem/misty-ui` などの外部テンプレート/クライアントを
  `MISTY_TEMPLATE_DIR` 等で読み込んで使います。設定なしでも Rust フォールバックで
  起動します。
- `wlr-screencopy` は wl_shm (Xrgb8888/Argb8888) のみ対応で dmabuf コピーは未対応、
  XWayland は PATH に `Xwayland` がある場合のみ自動起動します。

## 7. セキュリティ上の注意

- bridge の TCP port を外部ネットワークへ公開しないでください。既定は
  `127.0.0.1` と token 必須ですが、token を保持するプロセスは `/api/spawn` /
  `/api/launch` 等でユーザー権限のプロセスを起動できます。
- `/api/eval` は `MISTY_ALLOW_EVAL=1` を明示しない限り無効です。有効化は開発・
  デバッグ用途に限ってください。
- 設定 JS・テンプレート・`//@misty-import` は compositor と同等の権限で実行されます。
  本人所有で group/other 書込不可の信頼できるファイルだけを使ってください。
- data-control / session-lock / IME の allowlist は未設定時に何も許可しません。
  必要なクライアントの実体パスだけを指定してください。詳細は [security.md](security.md)。

## 8. 識別子の移行 (Misty)

2026-12-19 の改名により、公開識別子はすべて `misty` 系に統一されました。
旧識別子の別名は提供しません。

| 対象 | 新識別子 |
|---|---|
| バイナリ / パッケージ | `misty-compositor` |
| 環境変数 | `MISTY_*` (例 `MISTY_CONFIG`, `MISTY_SOCKET`, `MISTY_TEMPLATE_DIR`) |
| 設定 JS / フック | `Misty.*`、`data-misty`、`__misty_on_*` |
| NixOS module | `programs.misty` |
| Wayland socket 既定 | `wayland-misty-0` |
| bridge socket / token | `misty-bridge.sock` / `misty-bridge-token` |
| テンプレート探索 | `~/.config/misty/templates` 等 |

既存の設定ファイルやスクリプトは上表に合わせて書き換えてください。
外部の分離プロジェクトも `Misty-Ecosystem` / `misty-ui` / `misty-web` の名前に
合わせて更新する必要があります。変更点の詳細は [CHANGELOG.md](../CHANGELOG.md) を参照してください。

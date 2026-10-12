# Nexus Compositor (仮称)

Web-Driven, Visual-Art Wayland Compositor powered by Rust & Web Technologies

デスクトップ全体を一つのインタラクティブなキャンバスとして、HTML/CSS/JSで操作感やデザイン自体をプログラミングできる次世代Waylandコンポジタを目指すプロジェクト。

## Phase 1: コア基盤 (Rust + Smithay) — 現在地

- `flake.nix`: NixOS向け再現性開発環境 (Rust 1.87+ / Wayland / Mesa / libinput / weston等)
- `src/main.rs`: Smithay 0.7ベースの最小Waylandコンポジタ (winit nestedバックエンド)
  - 親Waylandセッション上にウィンドウとして起動
  - `wayland-nexus-0` ソケットで外部クライアント (Alacritty等) を受け付け
  - xdg-shell toplevelのマッピング・GLESレンダリング・簡易入力中継
  - `Esc` で終了

## 使い方

```bash
# 開発環境に入る
nix develop

# 起動 (親Wayland上でwinitウィンドウが開く)
cargo run

# 別ターミナルでクライアントを出す
WAYLAND_DISPLAY=wayland-nexus-0 alacritty
WAYLAND_DISPLAY=wayland-nexus-0 foot
```

## 動作確認

```bash
# プロトコル側の検証 (描画なしでも応答するはず)
WAYLAND_DISPLAY=wayland-nexus-0 wayland-info
# wl_compositor / xdg_wm_base / wl_shm / wl_seat(nexus-seat-0) /
# wl_output(nexus-winit-0) / wl_data_device_manager が出ればOK
```

## トラブルシューティング

### `EGLCreateSurface(BadAlloc)` / `BAD_SURFACE` が出る

winitバックエンドのEGLウィンドウサーフェス作成が親環境で失敗している状態。
切り分け済みの知見:

- GPU実機・ソフトウェアGL (`LIBGL_ALWAYS_SOFTWARE=1`)・westonネストのいずれでも再現 → 親コンポジタ (niri等) 固有ではなく、この環境での smithay winitバックエンドとMesa EGLの組み合わせの問題
- weston自体は同環境でEGLウィンドウを正常に開ける
- コンポジタのプロトコル側 (ソケット/xdg-shell/seat) は `wayland-info` で応答確認済みのため、Waylandクライアントの接続・列挙は可能。描画プレゼンテーションのみ失敗している

対策:

- 本コードは描画失敗時にログを2秒に1回へ間引き＋リトライを2秒間隔に落とすバックオフ済みのため、放置してもCPUを食い潰さない
- 実機セッション (Display Manager直起動や別GPU環境) で再試行する
- 根本解決の候補: smithay/winitのバージョン更新、DRMバックエンド (Phase 5) への移行でwinit経由をやめる

## ロードマップ

- [x] Phase 1: Smithay最小コンポジタ + flake.nix (winit nested)
- [x] Phase 1.1: フォーカス管理 (pointer enter/leave、click-to-focus、activate+raise、新規ウィンドウのフォーカス獲得)
  - 検証: `foot` がtoplevelを開き `new toplevel mapped` + panicなしを確認
  - 既知の不足 (footが警告する未実装protocol): primary selection、xdg-activation、fractional scaling、server-side cursor
- [ ] Phase 2: JSランタイム統合 (V8 / deno_core ブリッジ)
- [ ] Phase 3: Web UI・レイアウト連動 (タスクバー、CSS Gridタイリング)
- [ ] Phase 4: アニメーション・GLSLエフェクト
- [ ] Phase 5: 実機NixOSデプロイ (DRM/udev/libseatバックエンド追加)

### Phase 5に向けた拡張ポイント

- `Cargo.toml` のsmithay featuresに `backend_drm, backend_udev, backend_session_libseat, backend_libinput, renderer_multi` を追加
- `flake.nix` には既に `libdrm, seatd, systemd(libudev), libinput, vulkan-loader` を含めてある

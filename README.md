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

## キーバインド (Super または Ctrl+Alt)

| キー | 動作 |
|---|---|
| Super+T / Ctrl+Alt+T | footを起動 |
| Super+Enter / Ctrl+Alt+Enter | alacrittyを起動 |
| Super+Q / Ctrl+Alt+Q | 操作中ウィンドウを閉じる |
| Super+J/K / Ctrl+Alt+J/K | フォーカスを次 / 前へ巡回 |
| Esc | コンポジタ終了 |

> ネスト実行時は親コンポジタ (niri等) がSuper系を横取りするため、
> Nexusウィンドウにフォーカスを当てて **Ctrl+Alt+?** を使う。
> (niriデフォルトはCtrl+Alt+T/Q/J/K/Enterを使っていないため素通しされる)
> 実機直起動 (Phase 5) ではSuper系がそのまま使える。

ウィンドウはグリッドタイリングで自動配置される (1枚→全画面、2枚→左右、4枚→2x2…)。

## 動作確認

```bash
nix develop
cargo run
# niri上に紺色のウィンドウが出れば描画OK
```

```bash
# プロトコル側の検証
WAYLAND_DISPLAY=wayland-nexus-0 wayland-info
# wl_compositor / xdg_wm_base / wl_shm / wl_seat(nexus-seat-0) /
# wl_output(nexus-winit-0) / wl_data_device_manager が出ればOK

# 実クライアントの検証
WAYLAND_DISPLAY=wayland-nexus-0 foot
# `new toplevel mapped` がログに出ればOK
```

## トラブルシューティング

### `EGLCreateSurface(BadAlloc)` / `BAD_SURFACE` が毎フレーム出る (解決済み)

原因: `render()` 内で `frame.finish()` 後に呼んでいた `renderer.wait(&sync)`。
`wait()` 内部の `make_current()` (サーフェスなし) がEGLウィンドウサーフェスの
状態を壊し、直後の `eglSwapBuffers` が `BAD_SURFACE` になる。
smithayは自動再作成を試みるが、Mesaが古いサーフェスを掴んだまま
`EGL_BAD_ALLOC` を返すため永久に復帰しない楔状態だった
(上流anvilのwinitバックエンドは `wait()` を呼んでいない)。

対策: `wait()` を呼ばず、`finish()` の返す `SyncPoint` は破棄する。
単一GLESバックエンドではswapが暗黙同期を提供するため問題ない。

切り分けで否定済みの仮説 (参考):
- 10bitカラーフォーマット (`color_bits: 30`) — 無罪。anvilも同設定で動作する
- GPUドライバ / ソフトウェアGL / 親コンポジタ (niri・weston) — いずれでも再現した
- `submit()` のdamage引数 (`None` vs `Some`) — 無関係

## ロードマップ

- [x] Phase 1: Smithay最小コンポジタ + flake.nix (winit nested)
- [x] Phase 1.1: フォーカス管理 (pointer enter/leave、click-to-focus、activate+raise、新規ウィンドウのフォーカス獲得)
- [x] Phase 1.2: グリッドタイリング + キーバインド (Super+T/Q/J/K/Enter) + toplevel破棄処理
- [x] Phase 1.3: dmabuf対応 (`zwp_linux_dmabuf_v1` v3広告 + `bind_wl_display`)
  - GPUクライアント (alacritty等) がバッファを確保できるように
- [x] Phase 1.4: クライアント描画修正 (`on_commit_buffer_handler` の呼び忘れ)
  - `commit()` でバッファを取り込んでおらず、全クライアントが透明スキップされていた
  - 検証: footで `9 element(s)` の描画要素を確認
- [x] Phase 2.1: JSランタイム基盤 (deno_core 0.412埋め込み)
  - `src/js.rs` + `src/boot.js`: 同期op (`log/spawn/windows/closeActive/focus`) と
    window-opened/closedイベント配送。非同期opはPhase 2.x (要tokio駆動)
  - JSは `Nexus.spawn / Nexus.windows / Nexus.closeActive / Nexus.focus / Nexus.on` を使う
  - 検証: `NEXUS_JS_TEST=1 cargo run` でJS→foot起動→toplevel→JS通知の往復を確認
  - 検証: foot×2で `1x1 → 2x1` 配置、終了時にunmap＋再配置、panicなしを確認
  - 検証: `foot` がtoplevelを開き `new toplevel mapped` + panicなしを確認
  - 既知の不足 (footが警告する未実装protocol): primary selection、xdg-activation、fractional scaling、server-side cursor
- [ ] Phase 2: JSランタイム統合 (V8 / deno_core ブリッジ)
- [ ] Phase 3: Web UI・レイアウト連動 (タスクバー、CSS Gridタイリング)
- [ ] Phase 4: アニメーション・GLSLエフェクト
- [ ] Phase 5: 実機NixOSデプロイ (DRM/udev/libseatバックエンド追加)

### Phase 5に向けた拡張ポイント

- `Cargo.toml` のsmithay featuresに `backend_drm, backend_udev, backend_session_libseat, backend_libinput, renderer_multi` を追加
- `flake.nix` には既に `libdrm, seatd, systemd(libudev), libinput, vulkan-loader` を含めてある

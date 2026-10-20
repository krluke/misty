//! Nexus Compositor (仮称) - Phase 1: 最小Waylandコンポジタ (winit nested)
//!
//! 実行:
//!   nix develop
//!   cargo run
//! 別ターミナル:
//!   WAYLAND_DISPLAY=wayland-nexus-0 alacritty

use std::{
    collections::HashMap,
    ffi::OsString,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

mod anim;
mod bridge;
mod cursor;
mod effects;
mod ime;
mod js;
mod layer_shell;
mod screencopy;
mod session_lock;
mod tearing;
mod webui;

use smithay::{
    backend::{
        allocator::{dmabuf::Dmabuf, Fourcc},
        renderer::{
            element::{
                surface::WaylandSurfaceRenderElement,
                texture::{TextureBuffer, TextureRenderElement},
                AsRenderElements, Element, Kind, RenderElement,
            },
            gles::{GlesRenderer, GlesTexture},
            ImportDma, ImportEgl, ImportMem,
        },
        winit::{self, WinitEvent},
    },
    desktop::{
        find_popup_root_surface, get_popup_toplevel_coords, space::SpaceElement, PopupKind,
        PopupManager, Space, Window,
    },
    input::{
        keyboard::{FilterResult, XkbConfig},
        pointer::{
            AxisFrame, CursorIcon, CursorImageAttributes, CursorImageStatus, PointerHandle,
            RelativeMotionEvent,
        },
        Seat, SeatHandler, SeatState,
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::{EventLoop, LoopHandle},
        wayland_protocols::{
            wp::presentation_time::server::wp_presentation_feedback,
            xdg::shell::server::xdg_toplevel,
        },
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{
                wl_buffer::WlBuffer, wl_output::WlOutput, wl_seat::WlSeat, wl_surface::WlSurface,
            },
            Client, Display, DisplayHandle, Resource,
        },
    },
    utils::{
        Clock, IsAlive, Logical, Monotonic, Physical, Point, Rectangle, Scale, Serial, Size,
        Transform, SERIAL_COUNTER,
    },
    wayland::seat::WaylandFocus,
    wayland::{
        alpha_modifier::AlphaModifierState,
        buffer::BufferHandler,
        commit_timing::CommitTimingManagerState,
        compositor::{with_states, CompositorClientState, CompositorHandler, CompositorState},
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier},
        fifo::FifoManagerState,
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
        },
        fractional_scale::{FractionalScaleHandler, FractionalScaleManagerState},
        idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState},
        idle_notify::{IdleNotifierHandler, IdleNotifierState},
        input_method::InputMethodManagerState,
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat,
        },
        output::{OutputHandler, OutputManagerState},
        pointer_constraints::{
            with_pointer_constraint, PointerConstraint, PointerConstraintsHandler,
            PointerConstraintsState,
        },
        pointer_gestures::PointerGesturesState,
        presentation::{PresentationFeedbackCachedState, PresentationState, Refresh},
        relative_pointer::RelativePointerManagerState,
        selection::{
            data_device::{
                set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
                ServerDndGrabHandler,
            },
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{DataControlHandler, DataControlState},
            SelectionHandler,
        },
        session_lock::SessionLockManagerState,
        shell::{
            wlr_layer::{Layer as WlrLayer, WlrLayerShellState},
            xdg::{
                decoration::{XdgDecorationHandler, XdgDecorationState},
                dialog::{XdgDialogHandler, XdgDialogState},
                PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
                XdgToplevelSurfaceData,
            },
        },
        shm::{ShmHandler, ShmState},
        single_pixel_buffer::SinglePixelBufferState,
        socket::ListeningSocketSource,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_system_bell::{XdgSystemBellHandler, XdgSystemBellState},
        xdg_toplevel_icon::{XdgToplevelIconHandler, XdgToplevelIconManager},
    },
};
use smithay::{
    delegate_data_control, delegate_input_method_manager, delegate_keyboard_shortcuts_inhibit,
    delegate_pointer_constraints, delegate_pointer_gestures, delegate_session_lock,
    delegate_text_input_manager,
};

/// 描画要素のまとめ。ウィンドウ/カーソルの異種 texture を同一配列で扱う。
/// `ScaledSurface` は光学ズーム用: 要素を窓原点基準で表示サイズへ縮小する。
#[allow(clippy::large_enum_variant)]
enum NexusRenderElement {
    Surface(WaylandSurfaceRenderElement<GlesRenderer>),
    ScaledSurface(
        WaylandSurfaceRenderElement<GlesRenderer>,
        Point<i32, Physical>,
        f64,
        f64,
    ),
    Cursor(TextureRenderElement<GlesTexture>),
}

/// 原点基準で矩形をスケールする (光学ズーム用)。
fn scale_rect_about(
    origin: Point<i32, Physical>,
    rect: Rectangle<i32, Physical>,
    fx: f64,
    fy: f64,
) -> Rectangle<i32, Physical> {
    let loc = Point::<i32, Physical>::from((
        (origin.x as f64 + (rect.loc.x - origin.x) as f64 * fx).round() as i32,
        (origin.y as f64 + (rect.loc.y - origin.y) as f64 * fy).round() as i32,
    ));
    let size = Size::<i32, Physical>::from((
        ((rect.size.w as f64 * fx).round() as i32).max(1),
        ((rect.size.h as f64 * fy).round() as i32).max(1),
    ));
    Rectangle::new(loc, size)
}

impl NexusRenderElement {
    fn draw(
        &self,
        frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        region: Rectangle<i32, smithay::utils::Physical>,
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        let scale = Scale::from(1.0_f64);
        match self {
            Self::Surface(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &[region], &[])
            }
            Self::ScaledSurface(e, origin, fx, fy) => {
                let geom = scale_rect_about(*origin, e.geometry(scale), *fx, *fy);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &[region], &[])
            }
            Self::Cursor(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &[region], &[])
            }
        }
    }
}
/// フィールドはOptionにせず省略時は現状維持とする
/// (未知キーは無視されるため将来の拡張と互換)。
#[derive(Debug, Clone, Copy)]
struct RenderFlags {
    /// クライアントカーソル面を描画する。falseなら親カーソルを表示する。
    draw_cursor: bool,
    /// 内蔵HTMLオーバーレイを描画する。
    draw_overlay: bool,
}

impl RenderFlags {
    fn enabled() -> Self {
        Self {
            draw_cursor: true,
            draw_overlay: true,
        }
    }
}

/// `Nexus.configure()` が受け付けるJSONの形。省略可フィールドのみ。
#[derive(Debug, Default, serde::Deserialize)]
struct RenderConfigJson {
    cursor: Option<bool>,
    overlay: Option<bool>,
    animations: Option<anim::AnimConfigJson>,
    effects: Option<effects::EffectsConfigJson>,
    layout: Option<LayoutPolicyJson>,
    grid: Option<GridConfigJson>,
    window: Option<WindowConfigJson>,
}

/// 配置ポリシー (内蔵グリッド用。JS主導レイアウトは自前で解釈する)。
#[derive(Debug, Clone, Copy)]
struct LayoutPolicy {
    gap: i32,
    margin: i32,
}

impl Default for LayoutPolicy {
    fn default() -> Self {
        Self { gap: 8, margin: 0 }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct LayoutPolicyJson {
    gap: Option<i32>,
    margin: Option<i32>,
}

/// タイトルバーの高さpx (表示時のみ窓上部に描く。領域確保はしない)。
pub(crate) const TITLEBAR_H: i32 = 28;

/// 窓装飾設定 (`Nexus.configure({window})`)。
#[derive(Debug, Clone, Copy, Default)]
struct WindowConfig {
    /// 窓周囲の余白px (タイル内に収める。既定0)
    margin: i32,
    /// 窓上部に名前欄 (タイトルバー) を描くか (既定false=描かない)
    titlebar: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
struct WindowConfigJson {
    margin: Option<i32>,
    titlebar: Option<bool>,
}

/// 入力ポリシー (`Nexus.setInputPolicy`)。既定は組み込み挙動と同じ。
#[derive(Debug, Clone, Copy)]
struct InputPolicy {
    /// クリックでフォーカスを移す (既定 true)。
    click_to_focus: bool,
    /// クリックした窓を最前面へ上げる (既定 true)。
    raise_on_click: bool,
    /// 背景クリックで全窓のフォーカスを外す (既定 true)。
    blur_on_background_click: bool,
    /// 新規窓に自動でフォーカスを移す (既定 true)。
    focus_new_windows: bool,
    /// 移動ドラッグを開始するボタン (既定 BTN_LEFT=0x110)。
    drag_button: u32,
    /// 移動ドラッグに必要な修飾キー。
    drag_ctrl: bool,
    drag_alt: bool,
    drag_shift: bool,
    drag_logo: bool,
}

impl Default for InputPolicy {
    fn default() -> Self {
        Self {
            click_to_focus: true,
            raise_on_click: true,
            blur_on_background_click: true,
            focus_new_windows: true,
            drag_button: 0x110, // BTN_LEFT
            drag_ctrl: true,
            drag_alt: true,
            drag_shift: false,
            drag_logo: false,
        }
    }
}

impl InputPolicy {
    /// この押下 (ボタン＋修飾キー) が移動ドラッグ開始条件か。
    fn is_drag_start(&self, mods: &KeyMods, button: u32) -> bool {
        button == self.drag_button
            && (!self.drag_logo || mods.logo)
            && (!self.drag_ctrl || mods.ctrl)
            && (!self.drag_alt || mods.alt)
            && (!self.drag_shift || mods.shift)
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct InputPolicyJson {
    #[serde(rename = "clickToFocus")]
    click_to_focus: Option<bool>,
    #[serde(rename = "raiseOnClick")]
    raise_on_click: Option<bool>,
    #[serde(rename = "blurOnBackgroundClick")]
    blur_on_background_click: Option<bool>,
    #[serde(rename = "focusNewWindows")]
    focus_new_windows: Option<bool>,
    #[serde(rename = "dragButton")]
    drag_button: Option<serde_json::Value>,
    #[serde(rename = "dragMods")]
    drag_mods: Option<Vec<String>>,
}

/// 生入力の購読/グラブ設定 (`Nexus.setInputCapture`)。すべて既定OFF。
#[derive(Debug, Clone, Copy, Default)]
struct InputCapture {
    /// pointer motion/button を `__nexus_on_input` に渡す
    pointer: bool,
    /// key press/release を渡す
    keyboard: bool,
    /// pointer axis を渡す
    axis: bool,
    /// フックが `pass` を返さない限り pointer イベントを消費する
    grab_pointer: bool,
    /// フックが `pass` を返さない限り key イベントを消費する
    grab_keyboard: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
struct InputCaptureJson {
    pointer: Option<bool>,
    keyboard: Option<bool>,
    axis: Option<bool>,
    #[serde(rename = "grabPointer")]
    grab_pointer: Option<bool>,
    #[serde(rename = "grabKeyboard")]
    grab_keyboard: Option<bool>,
}

/// per-windowスタイル (`__nexus_on_style`)。窓ごとに全体設定を上書きする。
#[derive(Debug, Clone, Copy)]
struct WindowStyle {
    effects: effects::EffectsConfig,
    titlebar: bool,
}

#[derive(Debug, Default, serde::Deserialize)]
struct StyleSpecJson {
    effects: Option<effects::EffectsConfigJson>,
    window: Option<WindowConfigJson>,
}

/// 破棄フェードアウト中の窓 (unmapを遅延する)。
#[derive(Clone)]
struct ClosingWindow {
    window: Window,
    surface: WlSurface,
    start: std::time::Instant,
    duration_ms: u64,
}

/// 画面注釈/ホットスポット1件 (`Nexus.setMarks`)。
/// `name`付きはクリックを捕捉して`mark`イベントを配送する。
/// `border`付きは縁を描画する (AtlasのWS緑縁・中央タイル等)。
#[derive(Debug, Clone)]
struct Mark {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    border: Option<(effects::Rgb, i32)>,
    fill: Option<(effects::Rgb, f32)>,
    name: Option<String>,
    /// 角丸半径。指定時は塗り・縁を窓と同じ角丸形状にする (未指定は従来=塗り四角/縁8)。
    radius: Option<i32>,
}

#[derive(Debug, serde::Deserialize)]
struct MarkJson {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    border: Option<String>,
    #[serde(default)]
    border_width: Option<i32>,
    fill: Option<String>,
    #[serde(default)]
    fill_alpha: Option<f32>,
    name: Option<String>,
    #[serde(default)]
    radius: Option<i32>,
}

/// `setMarks` のカメラ変換 (`{camera:{sx,sy,tx,ty,tw,th}}`)。
#[derive(Debug, serde::Deserialize)]
struct AffineJson {
    sx: f64,
    sy: f64,
    #[serde(default)]
    tx: f64,
    #[serde(default)]
    ty: f64,
    #[serde(default)]
    tw: f64,
    #[serde(default)]
    th: f64,
}

/// `setMarks` のペイロード。旧形式 (配列のみ) と新形式 (`{marks,camera}`) の両対応。
fn parse_marks_message(json: &str) -> (Vec<Mark>, Option<anim::Affine>) {
    let v: serde_json::Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("marks: invalid JSON, ignored: {e}");
            return (Vec::new(), None);
        }
    };
    match v {
        serde_json::Value::Array(_) => (build_marks(&v), None),
        serde_json::Value::Object(o) => {
            let affine = o.get("camera").and_then(|c| {
                serde_json::from_value::<AffineJson>(c.clone())
                    .ok()
                    .map(|a| anim::Affine {
                        sx: a.sx,
                        sy: a.sy,
                        tx: a.tx,
                        ty: a.ty,
                        tw: a.tw,
                        th: a.th,
                    })
            });
            let marks = o.get("marks").map(build_marks).unwrap_or_default();
            (marks, affine)
        }
        _ => (Vec::new(), None),
    }
}

fn build_marks(v: &serde_json::Value) -> Vec<Mark> {
    let arr: Vec<MarkJson> = serde_json::from_value(v.clone()).unwrap_or_default();
    let mut out = Vec::new();
    for m in arr.into_iter().take(64) {
        if m.w < 10 || m.h < 10 {
            tracing::warn!("marks: too small, entry skipped");
            continue;
        }
        let border = match &m.border {
            Some(s) => match effects::parse_hex_color(s) {
                Some(c) => Some((c, m.border_width.unwrap_or(2).clamp(1, 8))),
                None => {
                    tracing::warn!("marks: invalid color '{s}', entry skipped");
                    continue;
                }
            },
            None => None,
        };
        let fill = match &m.fill {
            Some(s) => match effects::parse_hex_color(s) {
                Some(c) => Some((c, m.fill_alpha.unwrap_or(0.25).clamp(0.0, 1.0))),
                None => {
                    tracing::warn!("marks: invalid fill '{s}', entry skipped");
                    continue;
                }
            },
            None => None,
        };
        let name = m.name.filter(|n| !n.is_empty());
        if border.is_none() && fill.is_none() && name.is_none() {
            tracing::warn!("marks: neither border, fill nor name, entry skipped");
            continue;
        }
        out.push(Mark {
            // 画面外 (負値) も保持する: カメラ移動のアニメでタイルを画面外へ
            // スライドさせて退場させるため、ここでクリップしない。
            x: m.x,
            y: m.y,
            w: m.w,
            h: m.h,
            border,
            fill,
            name,
            radius: m.radius.map(|v| v.clamp(0, 64)),
        });
    }
    out
}

/// 方眼グリッド設定 (`Nexus.configure({grid})`)。
/// stepX/stepYで矩形セルに対応し、fillで市松塗り (タイル識別用) ができる。
#[derive(Debug, Clone, Copy)]
struct GridConfig {
    show: bool,
    step_x: i32,
    step_y: i32,
    color: effects::Rgb,
    alpha: f32,
    fill: Option<(effects::Rgb, f32)>,
}

impl Default for GridConfig {
    fn default() -> Self {
        Self {
            show: false,
            step_x: 0,
            step_y: 0,
            color: (255, 255, 255),
            alpha: 0.10,
            fill: None,
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct GridConfigJson {
    show: Option<bool>,
    step: Option<i32>,
    #[serde(rename = "stepX")]
    step_x: Option<i32>,
    #[serde(rename = "stepY")]
    step_y: Option<i32>,
    color: Option<String>,
    alpha: Option<f32>,
    fill: Option<String>,
    #[serde(rename = "fillAlpha")]
    fill_alpha: Option<f32>,
}

/// 方眼テクスチャのキー: (w,h,sx,sy,r,g,b,fr,fg,fb,fa8)
type GridTexKey = (i32, i32, i32, i32, u8, u8, u8, u8, u8, u8, u8);
/// Marks縁テクスチャのキー: (w,h,radius,r,g,b,bw)
type MarkTexKey = (i32, i32, i32, u8, u8, u8, i32);

struct NexusState {
    display_handle: DisplayHandle,
    space: Space<Window>,
    #[allow(dead_code)]
    loop_handle: LoopHandle<'static, NexusState>,
    clock: Clock<Monotonic>,
    compositor_state: CompositorState,
    xdg_shell_state: XdgShellState,
    /// xdg-decoration (サーバ側装飾)。無いとクライアントが自前タイトルバーを描く
    #[allow(dead_code)]
    xdg_decoration_state: XdgDecorationState,
    shm_state: ShmState,
    dmabuf_state: DmabufState,
    /// Dropされるとzwp_linux_dmabuf_v1グローバルが消えるため保持する
    #[allow(dead_code)]
    dmabuf_global: Option<DmabufGlobal>,
    popups: PopupManager,
    /// wp_text_input_v3 (アプリ側) マネージャ。IMEと組み合わせて使う。
    #[allow(dead_code)]
    text_input_state: TextInputManagerState,
    /// zwp_input_method_v2 (IME側) マネージャ。
    #[allow(dead_code)]
    input_method_state: InputMethodManagerState,
    /// IME候補ウィンドウ (input-method popup surface) の追跡。
    input_popups: ime::InputPopups,
    /// wlr-layer-shell (バー/パネル/壁紙) のグローバルと既知レイヤー面。
    #[allow(dead_code)]
    layer_shell_state: WlrLayerShellState,
    #[allow(dead_code)]
    fractional_scale_state: FractionalScaleManagerState,
    #[allow(dead_code)]
    viewporter_state: ViewporterState,
    activation_state: XdgActivationState,
    primary_selection_state: PrimarySelectionState,
    #[allow(dead_code)]
    single_pixel_state: SinglePixelBufferState,
    #[allow(dead_code)]
    toplevel_icon_manager: XdgToplevelIconManager,
    #[allow(dead_code)]
    system_bell_state: XdgSystemBellState,
    #[allow(dead_code)]
    presentation_state: PresentationState,
    presentation_seq: u64,
    #[allow(dead_code)]
    relative_pointer_state: RelativePointerManagerState,
    /// zwp-pointer-gestures-v1 (swipe/pinch/hold) のグローバル。
    #[allow(dead_code)]
    pointer_gestures_state: PointerGesturesState,
    /// wp-pointer-constraints-v1 (locked/confined pointer) のグローバル。
    #[allow(dead_code)]
    pointer_constraints_state: PointerConstraintsState,
    /// wp-keyboard-shortcuts-inhibit-v1 のグローバル。
    #[allow(dead_code)]
    keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    /// zwlr-data-control-v1 (クリップボードマネージャ向け) のグローバル。
    #[allow(dead_code)]
    data_control_state: DataControlState,
    /// wp-tearing-control-v1 (staging) のグローバル。
    #[allow(dead_code)]
    tearing_state: tearing::TearingControlState,
    /// zwlr-screencopy-v1 のグローバル。
    #[allow(dead_code)]
    screencopy_state: screencopy::ScreencopyState,
    /// コピー待ちの screencopy フレーム。
    screencopy_frames: Vec<screencopy::PendingFrame>,
    /// screencopy 用オフスクリーンテクスチャ (サイズ一致時に再利用)。
    screencopy_tex: Option<GlesTexture>,
    /// ext-session-lock-v1 のグローバル。
    #[allow(dead_code)]
    session_lock_state: SessionLockManagerState,
    /// ロック画面の状態 (ロック中はロック面のみ描画する)。
    session_lock: session_lock::LockState,
    #[allow(dead_code)]
    idle_inhibit_state: IdleInhibitManagerState,
    /// ext-idle-notify: idle-inhibit を反映してクライアントへ idle/resumed を通知
    idle_notifier_state: IdleNotifierState<Self>,
    /// idle-inhibit中のsurface
    inhibitors: std::collections::HashSet<WlSurface>,
    #[allow(dead_code)]
    content_type_state: ContentTypeState,
    #[allow(dead_code)]
    cursor_shape_state: CursorShapeManagerState,
    #[allow(dead_code)]
    alpha_modifier_state: AlphaModifierState,
    #[allow(dead_code)]
    commit_timing_state: CommitTimingManagerState,
    #[allow(dead_code)]
    fifo_state: FifoManagerState,
    foreign_toplevel_state: ForeignToplevelListState,
    /// wid→foreign handle (破棄時にremoveする)
    foreign_handles: HashMap<u32, ForeignToplevelHandle>,
    #[allow(dead_code)]
    dialog_state: XdgDialogState,
    #[allow(dead_code)]
    output_manager_state: OutputManagerState,
    seat_state: SeatState<NexusState>,
    data_device_state: DataDeviceState,
    seat: Seat<NexusState>,
    pointer: PointerHandle<NexusState>,
    /// winitのボタンイベントは座標を持たないため、直近のmotion位置を保持
    pointer_pos: Point<f64, Logical>,
    /// click-to-focusやSuper+J/Kで操作対象にするウィンドウ
    active_window: Option<Window>,
    /// Ctrl+Alt+左ドラッグ中の窓移動 (タイルスナップ)
    drag: Option<DragMove>,
    /// JS宣言的キーバインド表 (空ならRust内蔵既定を使う)
    keybinds: Vec<Keybind>,
    /// JSブリッジ用ウィンドウID: 採番カウンタと surface→id 対応
    next_window_id: u32,
    window_ids: HashMap<WlSurface, u32>,
    /// 最後にconfigureしたcanvasサイズ surface→(w,h)
    window_sizes: HashMap<WlSurface, (i32, i32)>,
    /// 最後に適用した表示サイズ surface→(w,h) (JSスナップショット・装飾用)
    window_display: HashMap<WlSurface, (i32, i32)>,
    /// surface→(pid,cmd)キャッシュ (new_toplevel時に取得。/proc再読み防止)
    window_procs: HashMap<WlSurface, (i32, String)>,
    /// trueなら次回pump後にレイアウト再計算する
    layout_dirty: bool,
    /// 押しっぱなしのホットキー (自前repeat用)
    held_hotkey: Option<HeldHotkey>,
    /// Ctrl+Alt+スクロールによるズームのタッチパッド向け累積量
    zoom_scroll_accum: f64,
    /// クライアントが要求するカーソル画像 (None相当はdefault_named)
    cursor_status: CursorImageStatus,
    /// 描画機能のトグル群 (JSのNexus.configureで変更可能)
    render_flags: RenderFlags,
    /// 名前付きカーソルのテーマ/テクスチャキャッシュ
    cursor_theme: cursor::CursorThemeCache,
    /// 診断用: commit総数
    commits: u64,
    /// 診断用: 前回の (windows, elements, commits)
    last_frame_stats: Option<(usize, usize, u64)>,
    /// 描画フレーム総数 (成功したrender呼び出し)
    frames_total: u64,
    /// 視覚変化なしで描画スキップした回数
    frames_skipped: u64,
    /// 直近フレームの所要時間 (ms)
    last_frame_ms: f64,
    /// FPSの指数移動平均 (描画実行フレーム基準)
    fps_ema: f64,
    /// 直前フレームの変化領域が画面全体だったか (damage把握用)
    damage_full: bool,
    /// 直前フレームの変化矩形数
    damage_rects: u32,
    /// 直前フレームの変化面積 (px^2)
    damage_area: u64,
    /// 内蔵HTMLオーバーレイのレンダラ
    webui: webui::WebUi,
    /// JS指定のオーバーレイHTML (None=内蔵既定)
    overlay_custom: Option<String>,
    /// オーバーレイのGPUテクスチャ (dirty時に再生成)
    overlay_tex: Option<GlesTexture>,
    overlay_tex_size: (i32, i32),
    overlay_dirty: bool,
    overlay_frame: u64,
    /// 何らかの視覚変化があり次フレームの描画が必要 (P2: 無変化時は描画スキップ)
    redraw_dirty: bool,
    /// 前回描画したHTMLのハッシュ (内容不変の再生成スキップ用)
    overlay_html_hash: u64,
    /// Phase 4: ウィンドウトランジション管理と設定
    anim: anim::AnimManager,
    anim_config: anim::AnimConfig,
    /// 名前付きMarks (タイル基盤等) の位置・サイズ補間 (カメラ移動のアニメ)
    mark_anim: anim::RectAnim,
    /// Phase 4.2: エフェクト設定とテクスチャキャッシュ
    effects: effects::EffectsCache,
    effects_config: effects::EffectsConfig,
    /// 配置ポリシー (gap・余白。`Nexus.configure({layout})`で変更可)
    layout_policy: LayoutPolicy,
    /// 除外中 (hidden) の窓: id→(Window, 最終x, 最終y)
    hidden_windows: HashMap<u32, (Window, i32, i32)>,
    /// 窓装飾設定 (`Nexus.configure({window})`)
    window_config: WindowConfig,
    /// 入力ポリシー (`Nexus.setInputPolicy`)
    input_policy: InputPolicy,
    /// 生入力の購読/グラブ (`Nexus.setInputCapture`)
    input_capture: InputCapture,
    /// `/api/input` の疑似入力キュー (テスト・自動化用)
    pending_inputs: std::collections::VecDeque<String>,
    /// per-windowスタイル (`__nexus_on_style`) の解決結果: id→スタイル
    window_styles: HashMap<u32, WindowStyle>,
    /// per-windowスタイルを再解決すべきか (焦点/タイトル/レイアウト変化で立てる)
    style_dirty: bool,
    /// タイトルバーテクスチャキャッシュ: (w,title)
    title_tex: HashMap<(i32, String), TextureBuffer<GlesTexture>>,
    /// 画面注釈/ホットスポット (`Nexus.setMarks`)
    marks: Vec<Mark>,
    /// 方眼グリッド設定 (`Nexus.configure({grid})`)
    grid_config: GridConfig,
    /// 方眼テクスチャキャッシュ
    grid_tex: Option<(GridTexKey, GlesTexture)>,
    /// Marks縁テクスチャキャッシュ
    mark_tex: HashMap<MarkTexKey, GlesTexture>,
    /// 破棄フェードアウト中 (描画後にunmapする)
    closing: Vec<ClosingWindow>,
    /// toplevel状態変化検出用キャッシュ surface→(maximized,fullscreen)
    window_states: HashMap<WlSurface, (bool, bool)>,
    running: Arc<AtomicBool>,
    #[allow(dead_code)]
    socket_name: OsString,
}

impl NexusState {
    /// surfaceのtitle/app_idを読む (xdg-shellコミット済み状態)。
    fn surface_title_appid(surface: &WlSurface) -> (String, String) {
        with_states(surface, |states| {
            states
                .data_map
                .get::<XdgToplevelSurfaceData>()
                .map(|d| {
                    let data = d.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        data.title.clone().unwrap_or_default(),
                        data.app_id.clone().unwrap_or_default(),
                    )
                })
                .unwrap_or_default()
        })
    }

    /// surfaceの所有クライアントのpidと実行コマンド名を返す。
    /// 取得失敗時 (既に死んだ等) は (0, "")。同一マシン前提 (/proc読み)。
    fn surface_pid_cmd(&self, surface: &WlSurface) -> (i32, String) {
        let pid = self
            .display_handle
            .get_client(surface.id())
            .ok()
            .and_then(|c| c.get_credentials(&self.display_handle).ok())
            .map(|cred| cred.pid)
            .unwrap_or(0);
        if pid <= 0 {
            return (0, String::new());
        }
        // /proc/pid/exe → バイナリ名を優先、無ければcmdline先頭
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
                return (pid, name.to_string());
            }
        }
        if let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) {
            if let Some(first) = cmdline.split(|b| *b == 0).next() {
                if let Ok(s) = std::str::from_utf8(first) {
                    if let Some(base) = s.rsplit('/').next() {
                        if !base.is_empty() {
                            return (pid, base.to_string());
                        }
                    }
                }
            }
        }
        (pid, String::new())
    }

    /// foreign-toplevel-listにtitle/app_idの最新値を反映する。
    fn sync_foreign_info(&mut self, surface: &ToplevelSurface) {
        let (title, app_id) = Self::surface_title_appid(surface.wl_surface());
        let wid = self.window_ids.get(surface.wl_surface()).copied();
        if let Some(handle) = wid.and_then(|id| self.foreign_handles.get(&id)) {
            handle.send_title(&title);
            handle.send_app_id(&app_id);
        }
        // JS側にも更新通知 (title/app_idが確定するのは大抵このタイミング)
        if let Some(wid) = wid {
            let (max, full) = toplevel_states(surface);
            js::emit_window_updated(wid, &title, &app_id, max, full);
        }
    }

    /// 出力一覧をJS/HTTPブリッジ用に収集する (マルチ出力足場)。
    fn output_infos(&self) -> Vec<js::OutputInfo> {
        self.space
            .outputs()
            .map(|o| {
                let (w, h) = o
                    .current_mode()
                    .map(|m| (m.size.w, m.size.h))
                    .unwrap_or((0, 0));
                let (x, y) = self
                    .space
                    .output_geometry(o)
                    .map(|g| (g.loc.x, g.loc.y))
                    .unwrap_or((0, 0));
                let usable = layer_shell::usable_area(o);
                js::OutputInfo {
                    name: o.name(),
                    x,
                    y,
                    w,
                    h,
                    usable_x: usable.loc.x,
                    usable_y: usable.loc.y,
                    usable_w: usable.size.w,
                    usable_h: usable.size.h,
                }
            })
            .collect()
    }

    /// 1フレームの所要時間を記録し、FPSの指数移動平均を更新する。
    fn record_frame(&mut self, dur: std::time::Duration) {
        let ms = dur.as_secs_f64() * 1000.0;
        self.last_frame_ms = ms;
        if ms > 0.0 {
            let inst = 1000.0 / ms;
            self.fps_ema = if self.fps_ema <= 0.0 {
                inst
            } else {
                self.fps_ema * 0.9 + inst * 0.1
            };
        }
        self.frames_total += 1;
        js::set_frame_stats(self.frame_stats_json());
    }

    /// 直前フレームの変化領域 (推定) を記録する。
    fn note_damage(&mut self, full: bool, rects: u32, area: u64) {
        self.damage_full = full;
        self.damage_rects = rects;
        self.damage_area = area;
    }

    /// `/api/stats/frame` 用のフレーム統計JSON。
    fn frame_stats_json(&self) -> String {
        let textures =
            self.title_tex.len() + self.mark_tex.len() + usize::from(self.overlay_tex.is_some());
        serde_json::json!({
            "frames_total": self.frames_total,
            "frames_skipped": self.frames_skipped,
            "last_frame_ms": (self.last_frame_ms * 100.0).round() / 100.0,
            "fps": (self.fps_ema * 10.0).round() / 10.0,
            "textures": textures,
            "windows": self.space.elements().count(),
            "commits": self.commits,
            "session_locked": self.session_lock.locked,
            "layer_surfaces": layer_shell::count(self),
            "damage_full": self.damage_full,
            "damage_rects": self.damage_rects,
            "damage_area": self.damage_area,
        })
        .to_string()
    }

    /// closing中 (破棄フェードアウト中) かを判定する。
    fn is_closing(&self, surface: &WlSurface) -> bool {
        self.closing.iter().any(|c| &c.surface == surface)
    }

    /// 観測用にMarks表をJSON化する。
    fn marks_debug(&self) -> Vec<serde_json::Value> {
        self.marks
            .iter()
            .map(|m| {
                let (border, border_width) = match m.border {
                    Some(((r, g, b), bw)) => (Some(format!("#{r:02x}{g:02x}{b:02x}")), Some(bw)),
                    None => (None, None),
                };
                let (fill, fill_alpha) = match m.fill {
                    Some(((r, g, b), fa)) => (Some(format!("#{r:02x}{g:02x}{b:02x}")), Some(fa)),
                    None => (None, None),
                };
                serde_json::json!({
                    "x": m.x, "y": m.y, "w": m.w, "h": m.h,
                    "border": border, "border_width": border_width,
                    "fill": fill, "fill_alpha": fill_alpha,
                    "name": m.name, "radius": m.radius,
                })
            })
            .collect()
    }

    fn new(display_handle: DisplayHandle, loop_handle: LoopHandle<'static, NexusState>) -> Self {
        let mut seat_state = SeatState::new();
        // new_wl_seat = Seat作成 + wl_seatグローバル広告 (new_seatだけだとglobalが出ない)
        let mut seat = seat_state.new_wl_seat(&display_handle, "nexus-seat-0");
        // キーボード初期化失敗でもコンポジタを落とさない (入力のみ退化)
        let _keyboard = match seat.add_keyboard(XkbConfig::default(), 200, 25) {
            Ok(k) => Some(k),
            Err(e) => {
                tracing::error!("keyboard init failed; keyboard input disabled: {e}");
                None
            }
        };
        let pointer = seat.add_pointer();

        let idle_notifier_state = IdleNotifierState::new(&display_handle, loop_handle.clone());
        let primary_selection_state = PrimarySelectionState::new::<Self>(&display_handle);
        let data_control_state = DataControlState::new::<Self, _>(
            &display_handle,
            Some(&primary_selection_state),
            |_| true,
        );

        Self {
            display_handle: display_handle.clone(),
            space: Space::default(),
            loop_handle,
            clock: Clock::new(),
            compositor_state: CompositorState::new::<Self>(&display_handle),
            xdg_shell_state: XdgShellState::new::<Self>(&display_handle),
            xdg_decoration_state: XdgDecorationState::new::<Self>(&display_handle),
            shm_state: ShmState::new::<Self>(&display_handle, vec![]),
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            popups: PopupManager::default(),
            text_input_state: TextInputManagerState::new::<Self>(&display_handle),
            input_method_state: InputMethodManagerState::new::<Self, _>(&display_handle, |_| true),
            input_popups: HashMap::new(),
            layer_shell_state: WlrLayerShellState::new::<Self>(&display_handle),
            fractional_scale_state: FractionalScaleManagerState::new::<Self>(&display_handle),
            viewporter_state: ViewporterState::new::<Self>(&display_handle),
            activation_state: XdgActivationState::new::<Self>(&display_handle),
            primary_selection_state,
            data_control_state,
            tearing_state: tearing::TearingControlState::new(&display_handle),
            screencopy_state: screencopy::ScreencopyState::new(&display_handle),
            screencopy_frames: Vec::new(),
            screencopy_tex: None,
            session_lock_state: SessionLockManagerState::new::<Self, _>(&display_handle, |_| true),
            session_lock: session_lock::LockState::default(),
            single_pixel_state: SinglePixelBufferState::new::<Self>(&display_handle),
            toplevel_icon_manager: XdgToplevelIconManager::new::<Self>(&display_handle),
            system_bell_state: XdgSystemBellState::new::<Self>(&display_handle),
            presentation_state: PresentationState::new::<Self>(
                &display_handle,
                libc::CLOCK_MONOTONIC as u32,
            ),
            presentation_seq: 0,
            relative_pointer_state: RelativePointerManagerState::new::<Self>(&display_handle),
            pointer_gestures_state: PointerGesturesState::new::<Self>(&display_handle),
            pointer_constraints_state: PointerConstraintsState::new::<Self>(&display_handle),
            keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState::new::<Self>(
                &display_handle,
            ),
            idle_inhibit_state: IdleInhibitManagerState::new::<Self>(&display_handle),
            idle_notifier_state,
            inhibitors: std::collections::HashSet::new(),
            content_type_state: ContentTypeState::new::<Self>(&display_handle),
            cursor_shape_state: CursorShapeManagerState::new::<Self>(&display_handle),
            alpha_modifier_state: AlphaModifierState::new::<Self>(&display_handle),
            commit_timing_state: CommitTimingManagerState::new::<Self>(&display_handle),
            fifo_state: FifoManagerState::new::<Self>(&display_handle),
            foreign_toplevel_state: ForeignToplevelListState::new::<Self>(&display_handle),
            foreign_handles: HashMap::new(),
            dialog_state: XdgDialogState::new::<Self>(&display_handle),
            output_manager_state: OutputManagerState::new_with_xdg_output::<Self>(&display_handle),
            seat_state,
            data_device_state: DataDeviceState::new::<Self>(&display_handle),
            seat,
            pointer,
            pointer_pos: Point::from((0.0, 0.0)),
            active_window: None,
            drag: None,
            keybinds: Vec::new(),
            next_window_id: 1,
            window_ids: HashMap::new(),
            window_sizes: HashMap::new(),
            window_display: HashMap::new(),
            window_procs: HashMap::new(),
            layout_dirty: true,
            held_hotkey: None,
            zoom_scroll_accum: 0.0,
            cursor_status: CursorImageStatus::default_named(),
            render_flags: RenderFlags::enabled(),
            cursor_theme: cursor::CursorThemeCache::new(),
            commits: 0,
            last_frame_stats: None,
            frames_total: 0,
            frames_skipped: 0,
            last_frame_ms: 0.0,
            fps_ema: 0.0,
            damage_full: true,
            damage_rects: 1,
            damage_area: 0,
            webui: webui::WebUi::new(),
            overlay_custom: None,
            overlay_tex: None,
            overlay_tex_size: (0, 0),
            overlay_dirty: true,
            redraw_dirty: true,
            overlay_frame: 0,
            overlay_html_hash: 0,
            anim: anim::AnimManager::new(),
            anim_config: anim::AnimConfig::default(),
            mark_anim: anim::RectAnim::new(),
            effects: effects::EffectsCache::new(),
            effects_config: effects::EffectsConfig::default(),
            layout_policy: LayoutPolicy::default(),
            hidden_windows: HashMap::new(),
            window_config: WindowConfig::default(),
            input_policy: InputPolicy::default(),
            input_capture: InputCapture::default(),
            pending_inputs: std::collections::VecDeque::new(),
            window_styles: HashMap::new(),
            style_dirty: true,
            title_tex: HashMap::new(),
            closing: Vec::new(),
            window_states: HashMap::new(),
            marks: Vec::new(),
            grid_config: GridConfig::default(),
            grid_tex: None,
            mark_tex: HashMap::new(),
            running: Arc::new(AtomicBool::new(true)),
            socket_name: OsString::new(),
        }
    }
}

// --- Wayland handlers ---

struct ClientState {
    compositor_state: CompositorClientState,
}
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

impl CompositorHandler for NexusState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor_state
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        // insert_client時に必ずClientStateを入れるため通常はSome。
        // 万一欠けてもパニックさせず共有フォールバックを返す。
        static FALLBACK: std::sync::LazyLock<CompositorClientState> =
            std::sync::LazyLock::new(CompositorClientState::default);
        match client.get_data::<ClientState>() {
            Some(s) => &s.compositor_state,
            None => {
                tracing::warn!("client without ClientState; using fallback compositor state");
                &FALLBACK
            }
        }
    }
    fn commit(&mut self, surface: &WlSurface) {
        // 必須: バッファをRendererSurfaceStateに取り込まないと
        // render_elementsが表面を黙ってスキップし続ける (真っ暗の原因)。
        smithay::backend::renderer::utils::on_commit_buffer_handler::<NexusState>(surface);
        self.popups.commit(surface);
        // IME候補ウィンドウの再描画と、消えた候補の掃除。
        if self.input_popups.contains_key(surface) {
            self.redraw_dirty = true;
        }
        if !self.input_popups.is_empty() {
            self.input_popups.retain(|_, p| p.alive());
        }
        // レイヤー面: クライアントのanchor/size/exclusive_zone反映後に再配置する。
        layer_shell::on_commit(self, surface);
        self.commits += 1;
    }
}

impl BufferHandler for NexusState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl DmabufHandler for NexusState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        _dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        // Phase 1.3時点では事前importせず成功扱いにし、
        // 実際のimportは描画時 (render_elements) に行う。
        // TODO: backendのrendererで事前importして可否を正しく通知する
        // (要: backendをstate保持に再設計)。
        if notifier.successful::<NexusState>().is_err() {
            tracing::warn!("dmabuf import notify failed (client gone?)");
        }
    }
}

impl ShmHandler for NexusState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

/// ポップアップの位置を出力内に収まるようConstraintAdjustmentで補正する (P1-9)。
/// 親ウィンドウの出力内位置を基準に、positionerの制約を適用したgeometryを設定する。
fn unconstrain_popup(state: &NexusState, popup: &PopupSurface) {
    let kind = PopupKind::Xdg(popup.clone());
    let Ok(root) = find_popup_root_surface(&kind) else {
        return;
    };
    // 親ウィンドウの出力内位置 (単一出力想定)
    let parent_loc = state
        .space
        .elements()
        .find(|w| w.wl_surface().map(|s| *s == root).unwrap_or(false))
        .and_then(|w| state.space.element_location(w));
    let Some(parent_loc) = parent_loc else {
        return;
    };
    let Some(out_geo) = active_output(state).and_then(|o| state.space.output_geometry(&o)) else {
        return;
    };
    // positionerの座標系 (親surface基準) に合わせ、親ポップアップの累積も差し引く
    let mut target = out_geo;
    target.loc -= parent_loc;
    target.loc -= get_popup_toplevel_coords(&kind);
    popup.with_pending_state(|s| {
        s.geometry = s.positioner.get_unconstrained_geometry(target);
    });
}

impl XdgShellHandler for NexusState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface.clone());
        let focus_new = self.input_policy.focus_new_windows;
        surface.with_pending_state(|state| {
            if focus_new {
                state.states.set(xdg_toplevel::State::Activated);
            }
        });
        surface.send_configure();
        // 仮配置 (次回layout_stepで正規位置・サイズに直す)
        self.space.map_element(
            window.clone(),
            Point::<i32, Logical>::from((100, 100)),
            false,
        );
        tracing::info!("new toplevel mapped");
        self.layout_dirty = true;
        self.overlay_dirty = true;
        // JSブリッジに通知するためIDを採番
        let wid = self.next_window_id;
        self.next_window_id += 1;
        self.window_ids.insert(surface.wl_surface().clone(), wid);
        let (title, app_id) = Self::surface_title_appid(surface.wl_surface());
        let (pid, cmd) = self.surface_pid_cmd(surface.wl_surface());
        self.window_procs
            .insert(surface.wl_surface().clone(), (pid, cmd.clone()));
        js::emit_window_opened(wid, &title, &app_id, pid, &cmd);
        // タスクバー等のためのforeign-toplevel登録
        // (title/app_idは設定後にapp_id_changed/title_changed経由で反映)
        let handle = self
            .foreign_toplevel_state
            .new_toplevel::<NexusState>("", "");
        self.foreign_handles.insert(wid, handle);
        self.style_dirty = true;
        // 新規ウィンドウにフォーカスを移す (入力ポリシーで無効化できる)
        if focus_new {
            activate_window(self, &window);
            set_keyboard_focus(self, Some(surface.wl_surface().clone()));
        }
    }
    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        // 出力外に出ないよう制約調整してからconfigureを送る
        unconstrain_popup(self, &surface);
        if let Err(e) = surface.send_configure() {
            tracing::warn!("popup initial configure failed: {e:?}");
            return;
        }
        if let Err(e) = self.popups.track_popup(PopupKind::Xdg(surface)) {
            tracing::warn!("popup track failed: {e:?}");
        }
    }
    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let kind = PopupKind::Xdg(surface);
        let Ok(root) = find_popup_root_surface(&kind) else {
            tracing::warn!("popup grab: no root surface");
            return;
        };
        let Some(seat) = Seat::<NexusState>::from_resource(&seat) else {
            tracing::warn!("popup grab: unknown seat");
            return;
        };
        if let Err(e) = self.popups.grab_popup(root, kind, &seat, serial) {
            tracing::warn!("popup grab failed: {e:?}");
        }
    }
    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            state.geometry = positioner.get_geometry();
            state.positioner = positioner;
        });
        unconstrain_popup(self, &surface);
        if let Err(e) = surface.send_configure() {
            tracing::warn!("popup reposition configure failed: {e:?}");
        }
        surface.send_repositioned(token);
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let dead = surface.wl_surface().clone();
        let wid = self.window_ids.remove(&dead);
        if let Some(wid) = wid {
            js::emit_window_closed(wid);
            self.anim.remove(wid);
            self.hidden_windows.remove(&wid);
            self.window_styles.remove(&wid);
            if let Some(handle) = self.foreign_handles.remove(&wid) {
                self.foreign_toplevel_state.remove_toplevel(&handle);
            }
        }
        self.window_sizes.remove(&dead);
        self.window_display.remove(&dead);
        self.window_procs.remove(&dead);
        self.window_states.remove(&dead);
        // ドラッグ中の窓が消えたらドラッグを中断する
        if self
            .drag
            .as_ref()
            .map(|d| d.surface == dead)
            .unwrap_or(false)
        {
            self.drag = None;
        }
        let gone: Vec<Window> = self
            .space
            .elements()
            .filter(|w| {
                w.toplevel()
                    .map(|t| t.wl_surface() == &dead)
                    .unwrap_or(false)
            })
            .cloned()
            .collect();
        // 破棄フェードアウト: アニメ有効時はunmapを遅延し、render側で減衰描画する
        let fade_ms = if self.anim_config.enabled {
            self.anim_config.duration_ms
        } else {
            0
        };
        let mut lost_active = false;
        for w in gone {
            let was_active = self.active_window.as_ref() == Some(&w);
            if fade_ms > 0 {
                self.closing.push(ClosingWindow {
                    window: w.clone(),
                    surface: dead.clone(),
                    start: std::time::Instant::now(),
                    duration_ms: fade_ms,
                });
                tracing::info!("toplevel destroyed, closing fade started");
            } else {
                self.space.unmap_elem(&w);
                tracing::info!("toplevel destroyed, unmapped");
            }
            if was_active {
                self.active_window = None;
                lost_active = true;
            }
        }
        // 閉じた窓がアクティブだった場合、最前面の残存窓へフォーカスを移す
        if lost_active {
            let next = self
                .space
                .elements()
                .rev()
                .find(|&cand| {
                    cand.toplevel()
                        .map(|t| !self.is_closing(t.wl_surface()))
                        .unwrap_or(false)
                })
                .cloned();
            match next {
                Some(next) => {
                    let surf = next.toplevel().map(|t| t.wl_surface().clone());
                    activate_window(self, &next);
                    set_keyboard_focus(self, surf);
                }
                None => set_keyboard_focus(self, None),
            }
        }
        self.layout_dirty = true;
        self.overlay_dirty = true;
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        self.sync_foreign_info(&surface);
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        self.sync_foreign_info(&surface);
    }

    /// クライアントの最大化要求: 状態を立てて出力大にconfigureし直す。
    /// 実配置は次回layout (JSはmaximizedフラグを見て決める) で確定する。
    fn maximize_request(&mut self, surface: ToplevelSurface) {
        let (w, h) = active_output(self)
            .and_then(|o| o.current_mode())
            .map(|m| {
                (
                    m.size.w - self.layout_policy.margin * 2,
                    m.size.h - self.layout_policy.margin * 2,
                )
            })
            .unwrap_or((800, 600));
        surface.with_pending_state(|s| {
            s.states.set(xdg_toplevel::State::Maximized);
            s.size = Some((w.max(1), h.max(1)).into());
        });
        surface.send_configure();
        self.layout_dirty = true;
        tracing::info!("maximize requested, configured {w}x{h}");
    }

    fn unmaximize_request(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|s| {
            s.states.unset(xdg_toplevel::State::Maximized);
        });
        surface.send_configure();
        self.layout_dirty = true;
        tracing::info!("unmaximize requested");
    }

    fn fullscreen_request(&mut self, surface: ToplevelSurface, _output: Option<WlOutput>) {
        let (w, h) = active_output(self)
            .and_then(|o| o.current_mode())
            .map(|m| (m.size.w, m.size.h))
            .unwrap_or((800, 600));
        surface.with_pending_state(|s| {
            s.states.set(xdg_toplevel::State::Fullscreen);
            s.size = Some((w.max(1), h.max(1)).into());
        });
        surface.send_configure();
        self.layout_dirty = true;
        tracing::info!("fullscreen requested, configured {w}x{h}");
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|s| {
            s.states.unset(xdg_toplevel::State::Fullscreen);
        });
        surface.send_configure();
        self.layout_dirty = true;
        tracing::info!("unfullscreen requested");
    }
}

impl SeatHandler for NexusState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<NexusState> {
        &mut self.seat_state
    }
    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&Self::KeyboardFocus>) {}
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.redraw_dirty = true;
    }
}

impl DataDeviceHandler for NexusState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}
impl SelectionHandler for NexusState {
    type SelectionUserData = ();
}
impl PrimarySelectionHandler for NexusState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}
impl DataControlHandler for NexusState {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}
impl KeyboardShortcutsInhibitHandler for NexusState {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }
    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        // ユーザー判断を挟まず即座に有効化する (ゲーム/VM/リモートデスクトップ向け)。
        inhibitor.activate();
        tracing::debug!("keyboard shortcuts inhibited");
    }
}
impl PointerConstraintsHandler for NexusState {
    fn new_constraint(
        &mut self,
        surface: &WlSurface,
        pointer: &smithay::input::pointer::PointerHandle<Self>,
    ) {
        // 要求された時点で有効化する。ポインタが他の面にある場合は
        // 移動時の `pointer_constraint_allows` が面の一致まで拘束を課さない。
        with_pointer_constraint(surface, pointer, |constraint| {
            if let Some(constraint) = constraint {
                if !constraint.is_active() {
                    constraint.activate();
                    tracing::debug!("pointer constraint activated");
                }
            }
        });
    }

    fn cursor_position_hint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &smithay::input::pointer::PointerHandle<Self>,
        _location: Point<f64, Logical>,
    ) {
    }
}
impl FractionalScaleHandler for NexusState {}
impl ForeignToplevelListHandler for NexusState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_state
    }
}
impl IdleInhibitHandler for NexusState {
    fn inhibit(&mut self, surface: WlSurface) {
        tracing::info!("idle inhibited by a surface");
        self.inhibitors.insert(surface);
        let inhibited = !self.inhibitors.is_empty();
        self.idle_notifier_state.set_is_inhibited(inhibited);
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        self.inhibitors.remove(&surface);
        let inhibited = !self.inhibitors.is_empty();
        self.idle_notifier_state.set_is_inhibited(inhibited);
    }
}
impl IdleNotifierHandler for NexusState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}
impl XdgToplevelIconHandler for NexusState {}
impl smithay::wayland::tablet_manager::TabletSeatHandler for NexusState {}
impl XdgDialogHandler for NexusState {
    fn modal_changed(&mut self, _toplevel: ToplevelSurface, is_modal: bool) {
        tracing::info!("dialog modal changed: {is_modal}");
    }
}
impl XdgSystemBellHandler for NexusState {
    fn ring(&mut self, surface: Option<WlSurface>) {
        tracing::info!("system bell rang (surface present: {})", surface.is_some());
    }
}
impl XdgActivationHandler for NexusState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.activation_state
    }

    fn request_activation(
        &mut self,
        _token: XdgActivationToken,
        _token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // 要求されたsurfaceを持つウィンドウを探してフォーカスする
        let win = self
            .space
            .elements()
            .find(|w| {
                w.toplevel()
                    .map(|t| t.wl_surface() == &surface)
                    .unwrap_or(false)
            })
            .cloned();
        match win {
            Some(win) => {
                tracing::info!("activation requested, focusing window");
                activate_window(self, &win);
                set_keyboard_focus(self, Some(surface));
            }
            None => tracing::warn!("activation requested for unknown surface"),
        }
    }
}
impl ClientDndGrabHandler for NexusState {}
impl ServerDndGrabHandler for NexusState {}
impl OutputHandler for NexusState {}

/// サーバ側装飾を常 時 ServerSide で应答する。
/// 応答しないと winit 等が *クライアント側装飾* を自分で描き、白いタイトルバーと
/// ✕ボタンが窓の上に被さる (Barが窓上にはみ出す原因)。
impl XdgDecorationHandler for NexusState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
        tracing::info!("decoration: server-side advertised");
    }
    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: DecorationMode) {
        // クライアント希望を無視してサーバ側装飾を維持 (Atlasは装飾を描かない)
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }
    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(DecorationMode::ServerSide);
        });
        toplevel.send_configure();
    }
}

use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode as DecorationMode;

use smithay::{
    delegate_alpha_modifier, delegate_commit_timing, delegate_compositor, delegate_content_type,
    delegate_cursor_shape, delegate_data_device, delegate_dmabuf, delegate_fifo,
    delegate_foreign_toplevel_list, delegate_fractional_scale, delegate_idle_inhibit,
    delegate_idle_notify, delegate_layer_shell, delegate_output, delegate_presentation,
    delegate_primary_selection, delegate_relative_pointer, delegate_seat, delegate_shm,
    delegate_single_pixel_buffer, delegate_viewporter, delegate_xdg_activation,
    delegate_xdg_decoration, delegate_xdg_dialog, delegate_xdg_shell, delegate_xdg_system_bell,
    delegate_xdg_toplevel_icon,
};
delegate_compositor!(NexusState);
delegate_shm!(NexusState);
delegate_dmabuf!(NexusState);
delegate_xdg_shell!(NexusState);
delegate_layer_shell!(NexusState);
delegate_seat!(NexusState);
delegate_data_device!(NexusState);
delegate_output!(NexusState);
delegate_fractional_scale!(NexusState);
delegate_viewporter!(NexusState);
delegate_primary_selection!(NexusState);
delegate_single_pixel_buffer!(NexusState);
delegate_xdg_activation!(NexusState);
delegate_xdg_system_bell!(NexusState);
delegate_xdg_toplevel_icon!(NexusState);
delegate_xdg_decoration!(NexusState);
delegate_xdg_dialog!(NexusState);
delegate_presentation!(NexusState);
delegate_relative_pointer!(NexusState);
delegate_pointer_gestures!(NexusState);
delegate_pointer_constraints!(NexusState);
delegate_keyboard_shortcuts_inhibit!(NexusState);
delegate_data_control!(NexusState);
delegate_session_lock!(NexusState);
delegate_idle_inhibit!(NexusState);
delegate_idle_notify!(NexusState);
delegate_content_type!(NexusState);
delegate_alpha_modifier!(NexusState);
delegate_commit_timing!(NexusState);
delegate_fifo!(NexusState);
delegate_foreign_toplevel_list!(NexusState);
delegate_cursor_shape!(NexusState);
delegate_text_input_manager!(NexusState);
delegate_input_method_manager!(NexusState);

// --- input ---

/// ポインタのフォーカス先。通常窓または wlr-layer-shell のレイヤー面。
enum PointerFocus {
    Window(Window),
    Layer(smithay::desktop::LayerSurface),
}

/// カーソル下のsurfaceと、Smithayの `pointer.motion` に渡す座標情報。
struct PointerTarget {
    focus: PointerFocus,
    surface: WlSurface,
    /// focus原点 (surface座標系の原点。グローバル座標)
    origin: Point<f64, Logical>,
    /// Smithayへ渡す`MotionEvent.location`。
    /// 光学ズーム中は原点基準でバッファ座標系へ逆スケールした点。
    location: Point<f64, Logical>,
}

impl PointerTarget {
    fn window(&self) -> Option<&Window> {
        match &self.focus {
            PointerFocus::Window(window) => Some(window),
            PointerFocus::Layer(_) => None,
        }
    }
}

/// カーソル位置の入力対象を返す。
/// レイヤー面は Overlay → Top → 通常窓 → Bottom → Background の順に優先する。
fn pointer_target(state: &NexusState, pos: Point<f64, Logical>) -> Option<PointerTarget> {
    if let Some(output) = active_output(state) {
        if let Some((surface, origin, layer)) =
            layer_shell::target_under(&output, pos, &[WlrLayer::Overlay, WlrLayer::Top])
        {
            return Some(PointerTarget {
                focus: PointerFocus::Layer(layer),
                surface,
                origin,
                location: pos,
            });
        }
    }
    if let Some(target) = window_target(state, pos) {
        return Some(target);
    }
    let output = active_output(state)?;
    layer_shell::target_under(&output, pos, &[WlrLayer::Bottom, WlrLayer::Background]).map(
        |(surface, origin, layer)| PointerTarget {
            focus: PointerFocus::Layer(layer),
            surface,
            origin,
            location: pos,
        },
    )
}

/// カーソル位置にある通常窓を返す。光学ズーム中は「表示矩形」で判定し、
/// input region判定と座標はバッファ座標系へ逆スケールする。
/// (Smithayは `event.location - origin` をsurfaceローカル座標にするため、
///  originにはグローバル原点、locationには逆スケール済みの点を渡す)
fn window_target(state: &NexusState, pos: Point<f64, Logical>) -> Option<PointerTarget> {
    for win in state.space.elements().rev() {
        let Some(surface) = win.toplevel().map(|t| t.wl_surface().clone()) else {
            continue;
        };
        if state.is_closing(&surface) {
            continue;
        }
        let Some(loc) = state.space.element_location(win) else {
            continue;
        };
        let origin = loc.to_f64();
        // canvas (configure済みバッファ) と表示サイズ。光学ズーム時は前者が大きい。
        let buf_size = win.geometry().size;
        let buf = (buf_size.w, buf_size.h);
        let disp = state
            .window_display
            .get(&surface)
            .copied()
            .or_else(|| state.window_sizes.get(&surface).copied())
            .unwrap_or(buf);
        if disp.0 <= 0 || disp.1 <= 0 {
            continue;
        }
        // 表示矩形でヒットテスト (光学ズームではバッファbboxより小さい)
        if !Rectangle::new(loc, Size::from(disp)).to_f64().contains(pos) {
            continue;
        }
        let scaled = inverse_scaled(pos - origin, buf, disp);
        if !SpaceElement::is_in_input_region(win, &scaled) {
            continue;
        }
        return Some(PointerTarget {
            focus: PointerFocus::Window(win.clone()),
            surface,
            origin,
            location: origin + scaled,
        });
    }
    None
}

/// ポインタ下の面にwp-pointer-constraintsが課されていれば、`pos`への移動を
/// 許可するか返す。Lockedは領域内のみ (領域未指定なら不動)、Confinedは領域外を弾く。
fn pointer_constraint_allows(
    state: &NexusState,
    target: &PointerTarget,
    pos: Point<f64, Logical>,
) -> bool {
    let local = (pos - target.origin).to_i32_round();
    let pointer = state.pointer.clone();
    with_pointer_constraint(&target.surface, &pointer, |constraint| {
        let Some(constraint) = constraint else {
            return true;
        };
        if !constraint.is_active() {
            return true;
        }
        match &*constraint {
            PointerConstraint::Locked(locked) => {
                locked.region().map(|r| r.contains(local)).unwrap_or(false)
            }
            PointerConstraint::Confined(confined) => {
                confined.region().map(|r| r.contains(local)).unwrap_or(true)
            }
        }
    })
}

/// 光学ズーム時の座標変換。表示上の原点相対座標 `rel` をバッファ座標系へ
/// 逆スケールする (canvas==display のときは恒等)。Smithayへ渡す
/// `MotionEvent.location` は「原点 + この戻り値」で作る。
fn inverse_scaled(
    rel: Point<f64, Logical>,
    buf: (i32, i32),
    disp: (i32, i32),
) -> Point<f64, Logical> {
    let sx = if disp.0 > 0 {
        buf.0 as f64 / disp.0 as f64
    } else {
        1.0
    };
    let sy = if disp.1 > 0 {
        buf.1 as f64 / disp.1 as f64
    } else {
        1.0
    };
    Point::from((rel.x * sx, rel.y * sy))
}

/// Ctrl+Alt+スクロールの1イベントをズーム段数へ変換する。
/// ホイール (`v120`, 1ノッチ=±120) はそのまま段数、タッチパッド (連続量 `amount`) は
/// 15px で1段に丸める (`accum` に端数を繰り越す)。
/// 戻り値: 正=縮小 (zoom-out)、負=拡大 (zoom-in)。
fn zoom_scroll_steps(v120: Option<f64>, amount: f64, accum: &mut f64) -> i32 {
    if let Some(s) = v120 {
        if s != 0.0 {
            return (s / 120.0).round() as i32;
        }
    }
    if amount == 0.0 {
        return 0;
    }
    *accum += amount;
    let mut steps = 0;
    while *accum >= 15.0 {
        *accum -= 15.0;
        steps += 1;
    }
    while *accum <= -15.0 {
        *accum += 15.0;
        steps -= 1;
    }
    steps
}

/// Ctrl+Alt+左ドラッグによる窓のタイルスナップ移動の状態。
/// release時に `window-drag-drop` を発行し、JSが最寄りセルへ割り当てる。
struct DragMove {
    wid: u32,
    window: Window,
    surface: WlSurface,
    /// 掴んだ点の窓原点からの相対 (グローバル)
    grab: (f64, f64),
    /// 実際に移動したか (単なるクリックとの区別)
    moved: bool,
}

/// 指定ウィンドウだけをActivatedにし、他をDeactivatedにして最前面化する。
/// 変化があったウィンドウにはconfigureを送り直す。
fn activate_window(state: &mut NexusState, window: &Window) {
    for other in state.space.elements().cloned().collect::<Vec<_>>() {
        if other.set_activated(&other == window) {
            if let Some(tl) = other.toplevel() {
                tl.send_configure();
            }
        }
    }
    state.space.raise_element(window, true);
    state.active_window = Some(window.clone());
}

/// 全ウィンドウを非アクティブ化し、キーボードフォーカスを外す (背景クリック時)。
/// `active_window` と実際のフォーカス・Activated状態の乖離を防ぐ。
fn deactivate_all(state: &mut NexusState) {
    for other in state.space.elements().cloned().collect::<Vec<_>>() {
        if other.set_activated(false) {
            if let Some(tl) = other.toplevel() {
                tl.send_configure();
            }
        }
    }
    state.active_window = None;
    set_keyboard_focus(state, None);
}

/// toplevelの最大化/フルスクリーン状態を読む (コミット済み)。
fn toplevel_states(tl: &ToplevelSurface) -> (bool, bool) {
    let cur = tl.current_state();
    (
        cur.states.contains(xdg_toplevel::State::Maximized),
        cur.states.contains(xdg_toplevel::State::Fullscreen),
    )
}

/// 窓の所属出力名。関連付けが無い場合は主出力名 (単一出力想定)。
fn output_name_for(state: &NexusState, win: &Window) -> String {
    state
        .space
        .outputs_for_element(win)
        .into_iter()
        .next()
        .map(|o| o.name())
        .unwrap_or_else(|| active_output(state).map(|o| o.name()).unwrap_or_default())
}

/// ID指定で (Window, WlSurface) を解決する。無ければNone。
fn window_by_id(state: &NexusState, id: u32) -> Option<(Window, WlSurface)> {
    let surface = state
        .window_ids
        .iter()
        .find_map(|(s, i)| (*i == id).then(|| s.clone()))?;
    let win = state
        .space
        .elements()
        .find(|w| {
            w.toplevel()
                .map(|t| t.wl_surface() == &surface)
                .unwrap_or(false)
        })
        .cloned()?;
    Some((win, surface))
}

/// 単一出力前提のアクティブ出力取得。マルチモニタ対応時はここを拡張する。
fn active_output(state: &NexusState) -> Option<Output> {
    state.space.outputs().next().cloned()
}

/// 内蔵グリッド配置を計算する (JS未定義時のフォールバック)。
/// 位置・サイズの決定のみ行い、適用は apply_placements が行う。
fn compute_rust_grid(state: &NexusState) -> Vec<js::Placement> {
    let gap = state.layout_policy.gap.max(0);
    let margin = state.layout_policy.margin.max(0);
    let Some(output) = active_output(state) else {
        return vec![];
    };
    let Some(mode) = output.current_mode() else {
        return vec![];
    };
    let (ow, oh) = (mode.size.w, mode.size.h);
    // パネル等の排他ゾーンを除いた利用可能領域を通常窓の基準にする。
    let usable = layer_shell::usable_area(&output);
    let (ux, uy) = (usable.loc.x, usable.loc.y);
    let (uw, uh) = (usable.size.w, usable.size.h);
    let mut out = Vec::new();
    // フルスクリーン窓は出力全体を専有する
    let mut ids: Vec<u32> = {
        let mut ids: Vec<u32> = state
            .window_ids
            .values()
            .copied()
            .filter(|id| !state.hidden_windows.contains_key(id))
            .collect();
        ids.sort_unstable();
        ids
    };
    // フルスクリーン窓を先に確定し、残りをグリッド配置する
    let mut tiled = Vec::new();
    for id in ids.drain(..) {
        let full = window_by_id(state, id)
            .map(|(w, _)| w.toplevel().map(|t| toplevel_states(t).1).unwrap_or(false))
            .unwrap_or(false);
        if full {
            out.push(js::Placement {
                id,
                x: 0,
                y: 0,
                w: ow,
                h: oh,
                hidden: false,
                z: None,
                output: None,
                buf_w: None,
                buf_h: None,
            });
        } else {
            tiled.push(id);
        }
    }
    let n = tiled.len();
    if n == 0 {
        return out;
    }
    // 最大化窓は余白のみ残して出力大に、残りはグリッドに
    let mut grid_ids = Vec::new();
    for id in tiled {
        let (max, _) = window_by_id(state, id)
            .map(|(w, _)| w.toplevel().map(toplevel_states).unwrap_or((false, false)))
            .unwrap_or((false, false));
        if max {
            out.push(js::Placement {
                id,
                x: ux + margin,
                y: uy + margin,
                w: (uw - margin * 2).max(100),
                h: (uh - margin * 2).max(100),
                hidden: false,
                z: None,
                output: None,
                buf_w: None,
                buf_h: None,
            });
        } else {
            grid_ids.push(id);
        }
    }
    let n = grid_ids.len();
    if n == 0 {
        return out;
    }
    let cols = (n as f64).sqrt().ceil() as i32;
    let rows = ((n as i32 + cols - 1) / cols).max(1);
    let aw = (uw - margin * 2).max(200);
    let ah = (uh - margin * 2).max(200);
    let cell_w = ((aw - gap * (cols + 1)) / cols).max(100);
    let cell_h = ((ah - gap * (rows + 1)) / rows).max(100);
    out.extend(grid_ids.into_iter().enumerate().map(|(i, id)| {
        let col = i as i32 % cols;
        let row = i as i32 / cols;
        js::Placement {
            id,
            x: ux + margin + gap + col * (cell_w + gap),
            y: uy + margin + gap + row * (cell_h + gap),
            w: cell_w,
            h: cell_h,
            hidden: false,
            z: None,
            output: None,
            buf_w: None,
            buf_h: None,
        }
    }));
    out
}

/// スナップショット (JSのwindows()/outputs()・HTTPが読む) を作り直す。
/// 可視窓 + 除外中(hidden)窓を含み、closing中は含まない。
/// toplevel状態の変化があれば`window-updated`も配送する。
fn refresh_snapshot(state: &mut NexusState) {
    let active_surface = state
        .active_window
        .as_ref()
        .and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()));
    let mut geoms: Vec<js::WindowGeom> = state
        .space
        .elements()
        .cloned()
        .filter_map(|w| {
            let tl = w.toplevel()?;
            let surface = tl.wl_surface().clone();
            let id = *state.window_ids.get(&surface)?;
            let loc = state.space.element_location(&w)?;
            // スナップショットは表示サイズ (canvasとは別。ズーム時は縮小表示値)
            let (gw, gh) = state
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.window_sizes.get(&surface).copied())
                .unwrap_or((0, 0));
            let (title, app_id) = NexusState::surface_title_appid(&surface);
            let (pid, cmd) = state
                .window_procs
                .get(&surface)
                .cloned()
                .unwrap_or((0, String::new()));
            let (maximized, fullscreen) = toplevel_states(tl);
            let output = output_name_for(state, &w);
            Some(js::WindowGeom {
                id,
                x: loc.x,
                y: loc.y,
                w: gw,
                h: gh,
                active: active_surface.as_ref() == Some(&surface),
                title,
                app_id,
                pid,
                cmd,
                maximized,
                fullscreen,
                hidden: false,
                output,
            })
        })
        .collect();
    // 除外中も一覧に含める (JSが復帰指定できるように)
    let mut hidden_ids: Vec<u32> = state.hidden_windows.keys().copied().collect();
    hidden_ids.sort_unstable();
    for id in hidden_ids {
        let Some((win, hx, hy)) = state.hidden_windows.get(&id).cloned() else {
            continue;
        };
        let Some(tl) = win.toplevel() else { continue };
        let surface = tl.wl_surface().clone();
        let (gw, gh) = state
            .window_display
            .get(&surface)
            .copied()
            .or_else(|| state.window_sizes.get(&surface).copied())
            .unwrap_or((0, 0));
        let (title, app_id) = NexusState::surface_title_appid(&surface);
        let (pid, cmd) = state
            .window_procs
            .get(&surface)
            .cloned()
            .unwrap_or((0, String::new()));
        let (maximized, fullscreen) = toplevel_states(tl);
        geoms.push(js::WindowGeom {
            id,
            x: hx,
            y: hy,
            w: gw,
            h: gh,
            active: false,
            title,
            app_id,
            pid,
            cmd,
            maximized,
            fullscreen,
            hidden: true,
            output: String::new(),
        });
    }
    geoms.sort_by_key(|g| g.id);
    // 状態変化の検出・通知
    for g in &geoms {
        let key = (g.maximized, g.fullscreen);
        let surface_opt = state
            .window_ids
            .iter()
            .find_map(|(s, i)| (*i == g.id).then(|| s.clone()));
        if let Some(surface) = surface_opt {
            if state.window_states.get(&surface).copied() != Some(key) {
                state.window_states.insert(surface, key);
                js::emit_window_updated(g.id, &g.title, &g.app_id, key.0, key.1);
                state.redraw_dirty = true;
                // タイトル/状態が変わるとスタイル条件 (例: titleに含む文字) も変わる
                state.style_dirty = true;
            }
        }
    }
    let out_wh = active_output(state)
        .and_then(|o| o.current_mode())
        .map(|m| (m.size.w, m.size.h))
        .unwrap_or((0, 0));
    js::set_snapshot(geoms, out_wh);
    js::set_outputs(state.output_infos());
    if let Some(o) = active_output(state) {
        let u = layer_shell::usable_area(&o);
        js::set_usable_area((u.loc.x, u.loc.y, u.size.w, u.size.h));
    }
    update_hit_scene(state);
}

/// 配置を適用する: 移動 + サイズconfigure + 除外/重ね順 + スナップショット更新。
/// 含まれないウィンドウには触らない。`hidden`で除外、`z`で重ね順指定ができる。
fn apply_placements(
    state: &mut NexusState,
    placements: Vec<js::Placement>,
    source: &str,
    js: &mut js::NexusJs,
) {
    let mut applied = 0;
    let mut zorder: Vec<(f64, usize, Window)> = Vec::new();
    for (seq, p) in placements.into_iter().enumerate() {
        // 除外指定: spaceから外して保持する (id対応は維持)
        if p.hidden {
            if let Some((win, _)) = window_by_id(state, p.id) {
                let loc = state.space.element_location(&win).unwrap_or((0, 0).into());
                let was_active = state.active_window.as_ref() == Some(&win);
                state.space.unmap_elem(&win);
                state
                    .hidden_windows
                    .insert(p.id, (win.clone(), loc.x, loc.y));
                state.anim.remove(p.id);
                if was_active {
                    state.active_window = None;
                    set_keyboard_focus(state, None);
                }
                tracing::info!("layout: window id={} hidden", p.id);
            }
            continue;
        }
        // 復帰: 除外ストアにあれば戻す
        let (win, surface) = match window_by_id(state, p.id) {
            Some(found) => found,
            None => match state.hidden_windows.remove(&p.id) {
                Some((w, hx, hy)) => {
                    let s = w.toplevel().map(|t| t.wl_surface().clone());
                    match s {
                        Some(s) => {
                            state.space.map_element(
                                w.clone(),
                                Point::<i32, Logical>::from((hx, hy)),
                                false,
                            );
                            tracing::info!("layout: window id={} unhidden", p.id);
                            (w, s)
                        }
                        None => {
                            tracing::warn!("layout: hidden window id={} lost toplevel", p.id);
                            continue;
                        }
                    }
                }
                None => {
                    tracing::warn!("layout: unknown window id={}", p.id);
                    continue;
                }
            },
        };
        if p.w < 1 || p.h < 1 {
            tracing::warn!("layout: skipping invalid placement (id={})", p.id);
            continue;
        }
        // 出力指定: 名前解決し、その原点相対で配置する (不明名は主出力扱い)
        let (ox, oy) = match &p.output {
            Some(name) => state
                .space
                .outputs()
                .find(|o| &o.name() == name)
                .and_then(|o| state.space.output_geometry(o).map(|g| (g.loc.x, g.loc.y)))
                .unwrap_or_else(|| {
                    tracing::warn!("layout: unknown output '{}', using active", name);
                    (0, 0)
                }),
            None => (0, 0),
        };
        let mut x = (p.x + ox).max(0);
        let mut y = (p.y + oy).max(0);
        let mut dw = p.w;
        let mut dh = p.h;
        // 窓余白: タイル内に収め、下のタイル基盤を見せる
        let m = state.window_config.margin;
        if m > 0 {
            x += m;
            y += m;
            dw = (dw - m * 2).max(1);
            dh = (dh - m * 2).max(1);
        }
        let loc = Point::<i32, Logical>::from((x, y));
        let is_new = !state.window_sizes.contains_key(&surface);
        // 直前の表示サイズ (ズーム=サイズ変化の判定とトランジションの起点に使う)
        let prev_disp = state.window_display.get(&surface).copied();
        let size_changed_display = prev_disp.map(|d| d != (dw, dh)).unwrap_or(false);
        let from = if is_new {
            // 新規窓は仮配置(100,100)ではなく画面中心から現れる
            let (cx, cy) = active_output(state)
                .and_then(|o| state.space.output_geometry(&o))
                .map(|g| (g.loc.x + g.size.w / 2, g.loc.y + g.size.h / 2))
                .unwrap_or((x, y));
            (cx - dw / 2, cy - dh / 2, dw, dh)
        } else {
            let (pw, ph) = prev_disp.unwrap_or((dw, dh));
            state
                .space
                .element_location(&win)
                .map(|l| (l.x, l.y, pw, ph))
                .unwrap_or((x, y, dw, dh))
        };
        if state.space.element_location(&win) != Some(loc) {
            state.space.map_element(win.clone(), loc, false);
        }
        // 個別トランジション指定 (__nexus_on_transition)。無ければ全体設定。
        // サイズが変わったレイアウト (ズーム・リサイズ) は "zoom" として扱い、
        // animations.zoom の期間・easing を既定にする。
        let kind = if is_new {
            "open"
        } else if size_changed_display {
            "zoom"
        } else {
            "move"
        };
        let (title, app_id) = NexusState::surface_title_appid(&surface);
        let win_json = serde_json::json!({
            "id": p.id, "x": x, "y": y, "w": dw, "h": dh,
            "title": title, "appId": app_id,
        })
        .to_string();
        let base_cfg = if kind == "zoom" {
            state.anim_config.zoomed()
        } else {
            state.anim_config
        };
        let eff_cfg = match js.request_transition(kind, &win_json) {
            Some(s) => match serde_json::from_str::<anim::TransitionSpec>(&s) {
                Ok(spec) => base_cfg.with_override(&spec),
                Err(e) => {
                    tracing::warn!("transition: invalid JSON, using global: {e}");
                    base_cfg
                }
            },
            None => base_cfg,
        };
        let now = std::time::Instant::now();
        state
            .anim
            .start(p.id, from, (x, y, dw, dh), is_new, &eff_cfg, now);
        // canvas追従: bufW/bufH指定時はそちらをconfigureし、表示はGPUスケール
        // (光学ズーム。省略時は表示サイズ=canvasで従来通り)。
        // 変化時のみ送る (毎レイアウト送信はクライアント負荷になる)。
        let buf = match (p.buf_w, p.buf_h) {
            (Some(bw), Some(bh)) => (bw.max(1), bh.max(1)),
            _ => (dw, dh),
        };
        let size_changed = state.window_sizes.get(&surface).copied() != Some(buf);
        if size_changed {
            if let Some(tl) = win.toplevel() {
                tl.with_pending_state(|s| {
                    s.size = Some(buf.into());
                });
                tl.send_configure();
            }
            state.window_sizes.insert(surface.clone(), buf);
        }
        state.window_display.insert(surface.clone(), (dw, dh));
        if buf != (dw, dh) {
            tracing::info!(
                "layout: optical id={} buf={}x{} disp={}x{}",
                p.id,
                buf.0,
                buf.1,
                dw,
                dh
            );
        }
        if let Some(z) = p.z {
            zorder.push((z, seq, win));
        }
        applied += 1;
    }
    // 重ね順: z昇順に前面化する (指定がある場合のみ。フォーカスは変えない)
    if !zorder.is_empty() {
        zorder.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        for (_, _, win) in zorder {
            state.space.raise_element(&win, false);
        }
    }
    refresh_snapshot(state);
    state.redraw_dirty = true;
    tracing::info!("layout applied ({source}): {applied} window(s)");
}

/// レイアウトが必要なら実行する。JS設定があればJSに計算させ、
/// 未定義・失敗時は内蔵グリッドにフォールバックする。
fn layout_step(state: &mut NexusState, js: &mut js::NexusJs) {
    if !state.layout_dirty {
        return;
    }
    state.layout_dirty = false;
    // 幾何が変わると active 判定や見た目の条件も変わり得る
    state.style_dirty = true;
    if state.space.elements().count() == 0 && state.hidden_windows.is_empty() {
        // 窓が無くても出力サイズは追従させる (JSの初期配置・Marks計算用)
        let out_wh = active_output(state)
            .and_then(|o| o.current_mode())
            .map(|m| (m.size.w, m.size.h))
            .unwrap_or((0, 0));
        js::set_snapshot(vec![], out_wh);
        js::set_outputs(state.output_infos());
        publish_keyboard_state(state);
        return;
    }
    // JSへの入力: [{id,x,y,w,h,active,title,appId,maximized,fullscreen,output}] と
    // {w,h} と [{name,x,y,w,h}]。旧設定と互換のため付加は追加のみとする。
    let active_surface = state
        .active_window
        .as_ref()
        .and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()));
    let mut entries: Vec<(u32, serde_json::Value)> = state
        .space
        .elements()
        .cloned()
        .filter_map(|w| {
            let tl = w.toplevel()?;
            let surface = tl.wl_surface().clone();
            let id = *state.window_ids.get(&surface)?;
            let loc = state.space.element_location(&w)?;
            let (gw, gh) = state
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.window_sizes.get(&surface).copied())
                .unwrap_or((0, 0));
            let (title, app_id) = NexusState::surface_title_appid(&surface);
            let (maximized, fullscreen) = toplevel_states(tl);
            let output = output_name_for(state, &w);
            Some((
                id,
                serde_json::json!({
                    "id": id,
                    "x": loc.x, "y": loc.y, "w": gw, "h": gh,
                    "active": active_surface.as_ref() == Some(&surface),
                    "title": title, "appId": app_id,
                    "maximized": maximized, "fullscreen": fullscreen,
                    "output": output,
                }),
            ))
        })
        .collect();
    entries.sort_by_key(|(id, _)| *id);
    let wins: Vec<serde_json::Value> = entries.into_iter().map(|(_, v)| v).collect();
    let wins_json = serde_json::to_string(&wins).unwrap_or_else(|_| "[]".into());
    let out_json = active_output(state)
        .and_then(|o| o.current_mode())
        .map(|m| format!(r#"{{"w":{},"h":{}}}"#, m.size.w, m.size.h))
        .unwrap_or_else(|| r#"{"w":0,"h":0}"#.into());
    let outputs_json = serde_json::to_string(&state.output_infos()).unwrap_or_else(|_| "[]".into());
    let placements = js
        .request_layout(&wins_json, &out_json, &outputs_json)
        .and_then(|s| {
            serde_json::from_str::<Vec<js::Placement>>(&s)
                .map_err(|e| {
                    tracing::warn!("layout: invalid JSON from JS, using grid: {e}");
                })
                .ok()
        })
        .map(|v| (v, "js"))
        .unwrap_or_else(|| (compute_rust_grid(state), "rust-grid"));
    apply_placements(state, placements.0, placements.1, js);
}

/// per-windowスタイル (`__nexus_on_style`) を解決する。
/// `style_dirty` のときだけ可視窓ぶんJSフックを呼び、結果をキャッシュする。
/// フック未定義の窓はキャッシュに載せず、描画側で全体設定へフォールバックする。
fn style_step(state: &mut NexusState, js: &mut js::NexusJs) {
    if !state.style_dirty {
        return;
    }
    state.style_dirty = false;
    let active_surface = state
        .active_window
        .as_ref()
        .and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()));
    let mut styles: HashMap<u32, WindowStyle> = HashMap::new();
    for window in state.space.elements().cloned().collect::<Vec<_>>() {
        let Some(tl) = window.toplevel() else {
            continue;
        };
        let surface = tl.wl_surface().clone();
        let Some(id) = state.window_ids.get(&surface).copied() else {
            continue;
        };
        let (title, app_id) = NexusState::surface_title_appid(&surface);
        let (maximized, fullscreen) = toplevel_states(tl);
        let active = active_surface.as_ref() == Some(&surface);
        let win_json = serde_json::json!({
            "id": id,
            "title": title,
            "appId": app_id,
            "active": active,
            "maximized": maximized,
            "fullscreen": fullscreen,
        })
        .to_string();
        let Some(spec_json) = js.request_style(&win_json) else {
            continue;
        };
        let spec = match serde_json::from_str::<StyleSpecJson>(&spec_json) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("style: invalid JSON for id={id}, ignored: {e}");
                continue;
            }
        };
        let mut style = WindowStyle {
            effects: state.effects_config,
            titlebar: state.window_config.titlebar,
        };
        if let Some(fx) = &spec.effects {
            style.effects.apply_json(fx);
        }
        if let Some(w) = &spec.window {
            if let Some(t) = w.titlebar {
                style.titlebar = t;
            }
        }
        styles.insert(id, style);
    }
    state.window_styles = styles;
    state.redraw_dirty = true;
}

/// 内蔵HTMLオーバーレイのHTMLを組み立てる (v1: タスクバー風バー)。
/// ルートは出力サイズのpx指定が必須 (%は親不定のため潰れる)。
fn overlay_html(window_count: usize, viewport_w: i32, viewport_h: i32) -> String {
    format!(
        r#"<div style="display:flex;flex-direction:column;justify-content:flex-end;width:{viewport_w}px;height:{viewport_h}px"><div style="display:flex;flex-direction:row;align-items:center;gap:10px;margin:12px;padding:8px 14px;background:#0d1122dd;border-radius:14px;color:#e8ecf8;font-size:14px"><span>⬢ Nexus</span><span>{window_count} window(s)</span><span>{}</span></div></div>"#,
        current_jst_hhmm()
    )
}

/// 時刻表示用 (JST固定。日本にDSTなし)。
fn current_jst_hhmm() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let jst = (secs + 9 * 3600) % 86400;
    format!("{:02}:{:02}", jst / 3600, (jst % 3600) / 60)
}

/// WAYLAND_DISPLAYを差してクライアントを起動する (Super+T / Super+Enter用)。
/// `Nexus.spawn` / `spawn:`キーバインド用。引数付き (`"foot -e sh"`) に対応するため
/// シェルを経由せず`split_argv`で分割して起動する。
fn spawn_client(state: &NexusState, cmd: &str) {
    let argv = crate::js::split_argv(cmd);
    if argv.is_empty() {
        tracing::warn!("spawn: empty command");
        return;
    }
    spawn_argv(state, &argv);
}

/// argv指定で起動する (apps.launch用シェル不経由)。
fn spawn_argv(state: &NexusState, argv: &[String]) {
    let Some((prog, args)) = argv.split_first() else {
        tracing::warn!("launch: empty argv");
        return;
    };
    match std::process::Command::new(prog)
        .args(args)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(_) => tracing::info!("launched {prog}"),
        Err(e) => tracing::warn!("launch {prog} failed: {e}"),
    }
}

/// 操作対象ウィンドウを閉じる (Super+Q用)。
fn close_active(state: &mut NexusState) {
    if let Some(win) = state.active_window.clone() {
        if let Some(tl) = win.toplevel() {
            tl.send_close();
            tracing::info!("close requested");
        }
    }
}

/// キーボードフォーカスを変更し、data-device / primary-selection のフォーカスも追従させる。
fn set_keyboard_focus(state: &mut NexusState, focus: Option<WlSurface>) {
    state.style_dirty = true;
    let serial = SERIAL_COUNTER.next_serial();
    if let Some(kb) = state.seat.get_keyboard() {
        kb.set_focus(state, focus.clone(), serial);
    }
    // JS側へフォーカス通知 (Atlasの緑タイル追従等)
    if let Some(id) = focus
        .as_ref()
        .and_then(|s| state.window_ids.get(s).copied())
    {
        js::emit_window_focused(id);
    }
    let client = focus.and_then(|s| state.display_handle.get_client(s.id()).ok());
    set_data_device_focus(&state.display_handle, &state.seat, client.clone());
    smithay::wayland::selection::primary_selection::set_primary_focus(
        &state.display_handle,
        &state.seat,
        client,
    );
}

/// ポインタ押下時のフォーカス処理。通常窓は入力ポリシーに従い、
/// レイヤー面 (バー等) はキーボード要求時のみフォーカスする。
fn pointer_click_focus(state: &mut NexusState, pos: Point<f64, Logical>) {
    let target = pointer_target(state, pos);
    let policy = state.input_policy;
    if let Some(window) = target.as_ref().and_then(|t| t.window().cloned()) {
        if policy.click_to_focus {
            activate_window(state, &window);
            let surface = window.toplevel().map(|t| t.wl_surface().clone());
            set_keyboard_focus(state, surface);
        } else if policy.raise_on_click {
            // フォーカスは移さず最前面化だけ行う
            state.space.raise_element(&window, true);
            state.redraw_dirty = true;
        }
        return;
    }
    if let Some(PointerFocus::Layer(layer)) = target.as_ref().map(|t| &t.focus) {
        if layer.can_receive_keyboard_focus() {
            set_keyboard_focus(state, Some(layer.wl_surface().clone()));
        }
        return;
    }
    if policy.blur_on_background_click {
        // 背景クリック: 全窓を非アクティブ化しフォーカスを外す
        deactivate_all(state);
    }
}

/// JSブリッジ用: ID指定でフォーカスする。除去中は復帰させてから当てる。
fn focus_window_by_id(state: &mut NexusState, id: u32) {
    if let Some((win, hx, hy)) = state.hidden_windows.remove(&id) {
        let surface = win.toplevel().map(|t| t.wl_surface().clone());
        match surface {
            Some(surface) => {
                state
                    .space
                    .map_element(win.clone(), Point::<i32, Logical>::from((hx, hy)), false);
                state.layout_dirty = true;
                tracing::info!("focus: window id={id} unhidden");
                activate_window(state, &win);
                set_keyboard_focus(state, Some(surface));
            }
            None => tracing::warn!("focus: hidden window id={id} lost toplevel"),
        }
        return;
    }
    let Some((win, surface)) = window_by_id(state, id) else {
        tracing::warn!("focus: unknown window id={id}");
        return;
    };
    activate_window(state, &win);
    set_keyboard_focus(state, Some(surface));
}

/// JSの `Nexus.configure({...})` を描画フラグに反映する。省略時は現状維持。
fn apply_render_config(state: &mut NexusState, json: &str) {
    state.redraw_dirty = true;
    // 全体設定が変わると per-window スタイルの既定も変わるため再解決する
    state.style_dirty = true;
    match serde_json::from_str::<RenderConfigJson>(json) {
        Ok(cfg) => {
            if let Some(draw_cursor) = cfg.cursor {
                state.render_flags.draw_cursor = draw_cursor;
            }
            if let Some(draw_overlay) = cfg.overlay {
                state.render_flags.draw_overlay = draw_overlay;
                state.overlay_dirty = true;
            }
            if let Some(anim) = cfg.animations {
                state.anim_config.apply_json(&anim);
            }
            if let Some(fx) = cfg.effects {
                state.effects_config.apply_json(&fx);
            }
            if let Some(layout) = cfg.layout {
                if let Some(gap) = layout.gap {
                    state.layout_policy.gap = gap.clamp(0, 128);
                }
                if let Some(margin) = layout.margin {
                    state.layout_policy.margin = margin.clamp(0, 512);
                }
                state.layout_dirty = true;
            }
            if let Some(win) = cfg.window {
                if let Some(m) = win.margin {
                    state.window_config.margin = m.clamp(0, 128);
                    state.layout_dirty = true;
                }
                if let Some(t) = win.titlebar {
                    state.window_config.titlebar = t;
                }
            }
            if let Some(grid) = cfg.grid {
                if let Some(v) = grid.show {
                    state.grid_config.show = v;
                }
                // 旧stepは両軸に適用 (互換用)。上限は8K想定の8192
                // (単一セル表示では出力寸法そのままが刻みになるため)。
                if let Some(v) = grid.step {
                    let v = v.clamp(0, 8192);
                    state.grid_config.step_x = v;
                    state.grid_config.step_y = v;
                }
                if let Some(v) = grid.step_x {
                    state.grid_config.step_x = v.clamp(0, 8192);
                }
                if let Some(v) = grid.step_y {
                    state.grid_config.step_y = v.clamp(0, 8192);
                }
                if let Some(s) = grid.color {
                    if let Some(c) = effects::parse_hex_color(&s) {
                        state.grid_config.color = c;
                    } else {
                        tracing::warn!("grid: invalid color '{s}', ignored");
                    }
                }
                if let Some(s) = grid.fill {
                    match effects::parse_hex_color(&s) {
                        Some(c) => {
                            let a = grid.fill_alpha.unwrap_or(0.12).clamp(0.0, 0.5);
                            state.grid_config.fill = Some((c, a));
                        }
                        None => tracing::warn!("grid: invalid fill '{s}', ignored"),
                    }
                } else if grid.fill_alpha.is_some() && state.grid_config.fill.is_some() {
                    let a = grid.fill_alpha.unwrap_or(0.12).clamp(0.0, 0.5);
                    state.grid_config.fill = state.grid_config.fill.map(|(c, _)| (c, a));
                }
                if let Some(v) = grid.alpha {
                    state.grid_config.alpha = v.clamp(0.0, 0.5);
                }
            }
            tracing::info!(
                "render config applied: draw_cursor={} draw_overlay={} anim(enabled={} {}ms) fx(enabled={} shadows={} dim={}) layout(gap={} margin={}) window(margin={} titlebar={})",
                state.render_flags.draw_cursor,
                state.render_flags.draw_overlay,
                state.anim_config.enabled,
                state.anim_config.duration_ms,
                state.effects_config.enabled,
                state.effects_config.shadows,
                state.effects_config.dim,
                state.layout_policy.gap,
                state.layout_policy.margin,
                state.window_config.margin,
                state.window_config.titlebar,
            );
        }
        Err(e) => tracing::warn!("render config: invalid JSON, ignored: {e}"),
    }
}

/// `Nexus.setInputPolicy({...})` を適用する。省略キーは現状維持。
fn apply_input_policy(state: &mut NexusState, json: &str) {
    let j = match serde_json::from_str::<InputPolicyJson>(json) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("input policy: invalid JSON, ignored: {e}");
            return;
        }
    };
    let p = &mut state.input_policy;
    if let Some(v) = j.click_to_focus {
        p.click_to_focus = v;
    }
    if let Some(v) = j.raise_on_click {
        p.raise_on_click = v;
    }
    if let Some(v) = j.blur_on_background_click {
        p.blur_on_background_click = v;
    }
    if let Some(v) = j.focus_new_windows {
        p.focus_new_windows = v;
    }
    if let Some(b) = &j.drag_button {
        match b {
            serde_json::Value::String(s) => match s.as_str() {
                "left" => p.drag_button = 0x110,
                "middle" => p.drag_button = 0x112,
                "right" => p.drag_button = 0x111,
                other => tracing::warn!("input policy: unknown dragButton '{other}'"),
            },
            serde_json::Value::Number(n) => {
                if let Some(v) = n.as_u64() {
                    p.drag_button = v as u32;
                }
            }
            _ => tracing::warn!("input policy: dragButton must be string or number"),
        }
    }
    if let Some(mods) = &j.drag_mods {
        let has = |m: &str| mods.iter().any(|x| x.eq_ignore_ascii_case(m));
        p.drag_ctrl = has("ctrl") || has("control");
        p.drag_alt = has("alt");
        p.drag_shift = has("shift");
        p.drag_logo = has("logo") || has("super") || has("mod");
    }
    tracing::info!(
        "input policy applied: clickToFocus={} raiseOnClick={} blurOnBgClick={} focusNew={} dragButton=0x{:x} dragMods(ctrl={} alt={} shift={} logo={})",
        p.click_to_focus, p.raise_on_click, p.blur_on_background_click, p.focus_new_windows,
        p.drag_button, p.drag_ctrl, p.drag_alt, p.drag_shift, p.drag_logo
    );
}

/// `Nexus.setInputCapture({...})` を適用する。省略キーは現状維持。
fn apply_input_capture(state: &mut NexusState, json: &str) {
    let j = match serde_json::from_str::<InputCaptureJson>(json) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("input capture: invalid JSON, ignored: {e}");
            return;
        }
    };
    let c = &mut state.input_capture;
    if let Some(v) = j.pointer {
        c.pointer = v;
    }
    if let Some(v) = j.keyboard {
        c.keyboard = v;
    }
    if let Some(v) = j.axis {
        c.axis = v;
    }
    if let Some(v) = j.grab_pointer {
        c.grab_pointer = v;
    }
    if let Some(v) = j.grab_keyboard {
        c.grab_keyboard = v;
    }
    tracing::info!(
        "input capture applied: pointer={} keyboard={} axis={} grabPointer={} grabKeyboard={}",
        c.pointer,
        c.keyboard,
        c.axis,
        c.grab_pointer,
        c.grab_keyboard
    );
}

/// カーソル下の窓IDと名前付きMarkをJSONで返す (入力イベントへ添付する)。
fn hit_json(state: &NexusState, x: f64, y: f64) -> serde_json::Value {
    let mark = state
        .marks
        .iter()
        .rev()
        .find(|m| {
            x >= m.x as f64 && x < (m.x + m.w) as f64 && y >= m.y as f64 && y < (m.y + m.h) as f64
        })
        .and_then(|m| m.name.clone());
    let window = pointer_target(state, Point::<f64, Logical>::from((x, y)))
        .and_then(|t| state.window_ids.get(&t.surface).copied());
    serde_json::json!({ "mark": mark, "window": window })
}

/// `__nexus_on_input` にイベントを渡し、消費すべきか返す。
/// - `{pass:true}` / `{handled:false}` → 通常処理へ
/// - `{handled:true}` → 消費 (クライアント・WM・キーバインドへ流さない)
/// - 戻りなし/null → グラブ中なら消費、それ以外は通常処理
fn js_input_handled(
    js: &mut js::NexusJs,
    ev: serde_json::Value,
    enabled: bool,
    grab: bool,
) -> bool {
    if !enabled && !grab {
        return false;
    }
    let Some(resp) = js.request_input(&ev.to_string()) else {
        return grab;
    };
    let v: serde_json::Value = serde_json::from_str(&resp).unwrap_or(serde_json::Value::Null);
    if v.get("pass").and_then(|b| b.as_bool()).unwrap_or(false) {
        return false;
    }
    match v.get("handled").and_then(|b| b.as_bool()) {
        Some(handled) => handled,
        None => grab,
    }
}

/// 直近レイアウトの窓と名前付きMarksを `Nexus.hitTest` 用に保存する。
fn update_hit_scene(state: &NexusState) {
    let windows: Vec<serde_json::Value> = state
        .space
        .elements()
        .filter_map(|w| {
            let surface = w.toplevel()?.wl_surface().clone();
            let id = *state.window_ids.get(&surface)?;
            let loc = state.space.element_location(w)?;
            let (gw, gh) = state
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.window_sizes.get(&surface).copied())
                .unwrap_or((0, 0));
            Some(serde_json::json!({"id":id,"x":loc.x,"y":loc.y,"w":gw,"h":gh}))
        })
        .collect();
    let marks: Vec<serde_json::Value> = state
        .marks
        .iter()
        .filter_map(|m| {
            m.name
                .as_ref()
                .map(|n| serde_json::json!({"name":n,"x":m.x,"y":m.y,"w":m.w,"h":m.h}))
        })
        .collect();
    js::set_hit_scene(serde_json::json!({"windows":windows,"marks":marks}).to_string());
}

/// `/api/input` の疑似入力を処理する (テスト・自動化用)。
/// JSフックへの配送と最小限のWM挙動のみ行い、クライアントへは転送しない。
fn handle_synthetic_input(state: &mut NexusState, js: &mut js::NexusJs, raw: &str) {
    let Ok(mut ev) = serde_json::from_str::<serde_json::Value>(raw) else {
        tracing::warn!("synthetic input: invalid JSON, ignored");
        return;
    };
    let ty = ev
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let (capture, grab) = match ty.as_str() {
        "key" => (
            state.input_capture.keyboard,
            state.input_capture.grab_keyboard,
        ),
        "pointer-axis" => (state.input_capture.axis, state.input_capture.grab_pointer),
        "pointer-motion" | "pointer-button" => (
            state.input_capture.pointer,
            state.input_capture.grab_pointer,
        ),
        _ => {
            tracing::warn!("synthetic input: unknown type '{ty}'");
            return;
        }
    };
    state.redraw_dirty = true;
    if ty == "pointer-motion" {
        if let (Some(x), Some(y)) = (ev["x"].as_f64(), ev["y"].as_f64()) {
            state.pointer_pos = Point::from((x, y));
        }
    }
    if ty.starts_with("pointer") {
        let pos = state.pointer_pos;
        ev["hit"] = hit_json(state, pos.x, pos.y);
    }
    if js_input_handled(js, ev.clone(), capture, grab) {
        return;
    }
    // 最小限のWM挙動 (フォーカス/最前面/背景blur)
    if ty == "pointer-button" && ev["pressed"].as_bool().unwrap_or(false) {
        pointer_click_focus(state, state.pointer_pos);
        update_hit_scene(state);
    }
}

/// JS宣言的キーバインド (Nexus.setKeybinds) の1件。
#[derive(Debug, Clone, Copy, Default)]
struct KeyMods {
    logo: bool,
    ctrl: bool,
    alt: bool,
    shift: bool,
    /// CapsLock (トグル)
    caps: bool,
    /// NumLock (トグル)
    num: bool,
    /// ISO level3 shift (AltGr)
    altgr: bool,
}

#[derive(Debug, Clone)]
enum KeyAction {
    Spawn(String),
    Close,
    FocusNext,
    FocusPrev,
    Reload,
    Quit,
    /// JSへ `key` イベント配送 (`Nexus.on("key", ...)` で受けるAtlas用)
    Emit(String),
}

#[derive(Debug, Clone)]
struct Keybind {
    mods: KeyMods,
    code: u32,
    action: KeyAction,
    /// 長押しで連続実行するか (既定true。Enter/分割等はfalse推奨)
    repeat: bool,
}

impl KeyAction {
    /// 長押しで連続実行する動作のみ繰り返す (起動/終了/リロード等は1回だけ)。
    fn is_repeatable(&self) -> bool {
        matches!(
            self,
            KeyAction::FocusNext | KeyAction::FocusPrev | KeyAction::Emit(_)
        )
    }
}

/// 押しっぱなしのホットキー。repeatを自前合成する (P0-4)。
struct HeldHotkey {
    code: u32,
    action: KeyAction,
    /// このキーを長押しで連続実行するか (JSのkeybind `repeat` 指定)
    repeat: bool,
    next: std::time::Instant,
}

/// 長押し検出までの待ち時間と、以降の繰り返し間隔。
const HOTKEY_REPEAT_DELAY: std::time::Duration = std::time::Duration::from_millis(400);
const HOTKEY_REPEAT_INTERVAL: std::time::Duration = std::time::Duration::from_millis(45);

/// 設定リロード時に、旧設定が適用したRust側状態を初期化する (P0-6)。
/// 新設定の要求は次回pumpで再適用される。
fn reset_applied_state(state: &mut NexusState) {
    state.marks.clear();
    state.keybinds.clear();
    state.overlay_custom = None;
    state.overlay_dirty = true;
    state.overlay_tex = None;
    state.grid_config = GridConfig::default();
    state.grid_tex = None;
    state.mark_tex.clear();
    state.title_tex.clear();
    state.render_flags = RenderFlags::enabled();
    state.layout_policy = LayoutPolicy::default();
    state.effects_config = effects::EffectsConfig::default();
    state.window_config = WindowConfig::default();
    state.input_policy = InputPolicy::default();
    state.input_capture = InputCapture::default();
    state.pending_inputs.clear();
    js::set_hit_scene(String::new());
    state.window_styles.clear();
    state.style_dirty = true;
    state.anim_config = anim::AnimConfig::default();
    state.layout_dirty = true;
    js::set_marks_snapshot("[]".into());
    tracing::info!("config reload: applied state reset");
}

/// ホットキー押下をアクションと repeat可否へ解決する。
/// JS宣言表を優先し、無ければRust内蔵。
/// クライアントがキーボードショートカットを阻害しているか
/// (wp-keyboard-shortcuts-inhibit-v1)。阻害中はコンポジタのホットキーを抑止する。
fn shortcuts_inhibited(state: &NexusState) -> bool {
    state.seat.keyboard_shortcuts_inhibited()
}

fn resolve_hotkey(state: &NexusState, code: u32, held: &KeyMods) -> Option<(KeyAction, bool)> {
    if !state.keybinds.is_empty() {
        return state
            .keybinds
            .iter()
            .find(|kb| kb.code == code && mods_match(&kb.mods, held))
            .map(|kb| (kb.action.clone(), kb.repeat));
    }
    // 内蔵既定 (XKBコード = evdev + 8)
    const KEY_ENTER: u32 = 36;
    const KEY_Q: u32 = 24;
    const KEY_T: u32 = 28;
    const KEY_J: u32 = 44;
    const KEY_K: u32 = 45;
    const KEY_R: u32 = 27;
    let action = match code {
        KEY_T => KeyAction::Spawn("foot".into()),
        KEY_ENTER => KeyAction::Spawn("alacritty".into()),
        KEY_Q => KeyAction::Close,
        KEY_J => KeyAction::FocusNext,
        KEY_K => KeyAction::FocusPrev,
        KEY_R => KeyAction::Reload,
        _ => return None,
    };
    let repeat = action.is_repeatable();
    Some((action, repeat))
}

#[derive(Debug, serde::Deserialize)]
struct KeybindJson {
    #[serde(default)]
    mods: Vec<String>,
    code: u32,
    action: String,
    /// 長押しrepeat可否 (省略時true)
    #[serde(default = "default_true")]
    repeat: bool,
}

fn default_true() -> bool {
    true
}

/// JSのキーバインド表をパースする。不正エントリは警告して捨てる。
fn parse_keybinds(json: &str) -> Vec<Keybind> {
    let arr: Vec<KeybindJson> = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("keybinds: invalid JSON, ignored: {e}");
            return Vec::new();
        }
    };
    let mut out = Vec::new();
    for entry in arr {
        let mut mods = KeyMods::default();
        let mut bad_mod = None;
        for m in &entry.mods {
            match m.to_ascii_lowercase().as_str() {
                "logo" | "super" | "mod" => mods.logo = true,
                "ctrl" | "control" => mods.ctrl = true,
                "alt" => mods.alt = true,
                "shift" => mods.shift = true,
                "caps" | "capslock" => mods.caps = true,
                "num" | "numlock" => mods.num = true,
                "altgr" | "iso_level3" => mods.altgr = true,
                other => {
                    bad_mod = Some(other.to_string());
                    break;
                }
            }
        }
        if let Some(other) = bad_mod {
            tracing::warn!("keybinds: unknown mod '{other}', entry skipped");
            continue;
        }
        let action = if let Some(cmd) = entry.action.strip_prefix("spawn:") {
            if cmd.is_empty() {
                tracing::warn!("keybinds: empty spawn command, entry skipped");
                continue;
            }
            KeyAction::Spawn(cmd.to_string())
        } else if let Some(name) = entry.action.strip_prefix("emit:") {
            if name.is_empty() {
                tracing::warn!("keybinds: empty emit name, entry skipped");
                continue;
            }
            KeyAction::Emit(name.to_string())
        } else {
            match entry.action.as_str() {
                "close" => KeyAction::Close,
                "focus-next" => KeyAction::FocusNext,
                "focus-prev" => KeyAction::FocusPrev,
                "reload" => KeyAction::Reload,
                "quit" => KeyAction::Quit,
                other => {
                    tracing::warn!("keybinds: unknown action '{other}', entry skipped");
                    continue;
                }
            }
        };
        out.push(Keybind {
            mods,
            code: entry.code,
            action,
            repeat: entry.repeat,
        });
    }
    out
}

/// 要求モディファイアが全て押下されていれば発火 (余分は許容)。
fn mods_match(req: &KeyMods, held: &KeyMods) -> bool {
    (!req.logo || held.logo)
        && (!req.ctrl || held.ctrl)
        && (!req.alt || held.alt)
        && (!req.shift || held.shift)
        && (!req.caps || held.caps)
        && (!req.num || held.num)
        && (!req.altgr || held.altgr)
}

fn run_key_action(state: &mut NexusState, action: &KeyAction) {
    match action {
        KeyAction::Spawn(cmd) => spawn_client(state, cmd),
        KeyAction::Close => close_active(state),
        KeyAction::FocusNext => cycle_focus(state, 1),
        KeyAction::FocusPrev => cycle_focus(state, -1),
        KeyAction::Reload => js::request_reload(),
        KeyAction::Emit(name) => js::emit_key(name),
        KeyAction::Quit => {
            tracing::info!("quit requested via keybind");
            state.running.store(false, Ordering::SeqCst);
        }
    }
}

/// フォーカスを前後に巡回する (Super+J/K用)。closing中は除外する。
fn cycle_focus(state: &mut NexusState, dir: i32) {
    let wins: Vec<Window> = state
        .space
        .elements()
        .filter(|&w| {
            w.toplevel()
                .map(|t| !state.is_closing(t.wl_surface()))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    if wins.is_empty() {
        return;
    }
    let cur = state
        .active_window
        .as_ref()
        .and_then(|a| wins.iter().position(|w| w == a))
        .unwrap_or(0);
    let next = ((cur as i32 + dir).rem_euclid(wins.len() as i32)) as usize;
    let win = wins[next].clone();
    activate_window(state, &win);
    let surf = win.toplevel().map(|t| t.wl_surface().clone());
    set_keyboard_focus(state, surf);
}

/// 現在の修飾キー/ロック状態をJSスナップショットへ公開する (P1-6)。
fn publish_keyboard_state(state: &NexusState) {
    let m = state
        .seat
        .get_keyboard()
        .map(|kb| kb.modifier_state())
        .unwrap_or_default();
    let json = serde_json::json!({
        "ctrl": m.ctrl,
        "alt": m.alt,
        "shift": m.shift,
        "logo": m.logo,
        "caps": m.caps_lock,
        "num": m.num_lock,
        "altgr": m.iso_level3_shift,
    })
    .to_string();
    js::set_keyboard_snapshot(json);
}

fn process_winit_event(state: &mut NexusState, js: &mut js::NexusJs, event: WinitEvent) {
    state.redraw_dirty = true;
    use smithay::backend::input::{
        AbsolutePositionEvent, Axis, ButtonState, Event, InputEvent, KeyState, KeyboardKeyEvent,
        PointerAxisEvent, PointerButtonEvent,
    };

    match event {
        WinitEvent::Resized { size, .. } => {
            if let Some(output) = active_output(state) {
                let mode = Mode {
                    size,
                    refresh: 60_000,
                };
                output.change_current_state(Some(mode), None, None, None);
                output.set_preferred(mode);
            }
            // 出力サイズが変わったので次回レイアウトし直す
            state.layout_dirty = true;
            state.overlay_dirty = true;
        }
        WinitEvent::Input(event) => {
            // セッションロック中はロック面のみへ入力する (ホットキー抑止)。
            if state.session_lock.locked {
                use smithay::backend::input::{
                    AbsolutePositionEvent, Event as _, KeyboardKeyEvent, PointerButtonEvent,
                };
                let focus = session_lock::target_surface(state)
                    .map(|s| (s.wl_surface().clone(), (0.0f64, 0.0f64).into()));
                match event {
                    InputEvent::Keyboard { event, .. } => {
                        let serial = SERIAL_COUNTER.next_serial();
                        let time = event.time() as u32;
                        if let Some(keyboard) = state.seat.get_keyboard() {
                            let _ = keyboard.input::<(), _>(
                                state,
                                event.key_code(),
                                event.state(),
                                serial,
                                time,
                                |_, _, _| FilterResult::Forward,
                            );
                        }
                    }
                    InputEvent::PointerMotionAbsolute { event, .. } => {
                        let serial = SERIAL_COUNTER.next_serial();
                        let time = event.time() as u32;
                        let location = Point::<f64, Logical>::from((event.x(), event.y()));
                        state.pointer_pos = location;
                        let pointer = state.pointer.clone();
                        pointer.motion(
                            state,
                            focus,
                            &smithay::input::pointer::MotionEvent {
                                location,
                                serial,
                                time,
                            },
                        );
                        pointer.frame(state);
                    }
                    InputEvent::PointerButton { event, .. } => {
                        let serial = SERIAL_COUNTER.next_serial();
                        let time = event.time() as u32;
                        let pointer = state.pointer.clone();
                        pointer.button(
                            state,
                            &smithay::input::pointer::ButtonEvent {
                                serial,
                                time,
                                button: event.button_code(),
                                state: event.state(),
                            },
                        );
                        pointer.frame(state);
                    }
                    _ => {}
                }
                return;
            }
            // あらゆる入力で idle タイマーをリセット (ext-idle-notify)
            let seat = state.seat.clone();
            state.idle_notifier_state.notify_activity(&seat);
            // 修飾キー/ロック状態の変化をJSへ公開
            publish_keyboard_state(state);
            match event {
                InputEvent::Keyboard { event, .. } => {
                    // winitのscancodeはevdev値、smithayが+8してXKBコードになる。
                    // よってここではXKBコード (= evdev + 8) で比較する。
                    // 実測: T=28, J=44, K=45, Q=24, Enter=36, R=27, Esc=9
                    const KEY_ESC: u32 = 9;
                    let code = event.key_code().raw();
                    let is_press = event.state() == KeyState::Pressed;
                    // ネスト時は親コンポジタがSuper系を横取りするため、
                    // Super または Ctrl+Alt のどちらでも発火する。
                    // (niriデフォルトはCtrl+Alt+T/Q/J/K/Enterを使っていない)
                    let mods = state
                        .seat
                        .get_keyboard()
                        .map(|kb| kb.modifier_state())
                        .unwrap_or_default();
                    let hotkey_mod = mods.logo || (mods.ctrl && mods.alt);
                    let held = KeyMods {
                        logo: mods.logo,
                        ctrl: mods.ctrl,
                        alt: mods.alt,
                        shift: mods.shift,
                        caps: mods.caps_lock,
                        num: mods.num_lock,
                        altgr: mods.iso_level3_shift,
                    };
                    // ホットキーの解放: 長押し状態を解除しクライアントへは流さない
                    if !is_press && state.held_hotkey.as_ref().map(|h| h.code) == Some(code) {
                        state.held_hotkey = None;
                        return;
                    }
                    let (capture, grab) = (
                        state.input_capture.keyboard,
                        state.input_capture.grab_keyboard,
                    );
                    if capture || grab {
                        let ev = serde_json::json!({
                            "type": "key",
                            "code": code,
                            "pressed": is_press,
                            "mods": {
                                "ctrl": mods.ctrl,
                                "alt": mods.alt,
                                "shift": mods.shift,
                                "logo": mods.logo,
                                "caps": mods.caps_lock,
                                "num": mods.num_lock,
                                "altgr": mods.iso_level3_shift,
                            },
                        });
                        if js_input_handled(js, ev, capture, grab) {
                            return;
                        }
                    }
                    // Super+? / Ctrl+Alt+? はクライアントに転送せずコンポジタが横取りする
                    // (クライアントがショートカットを阻害中はクライアントへ流す)
                    if hotkey_mod && is_press && !shortcuts_inhibited(state) {
                        // 長押し中の再イベント (winit repeat等) はタイマー側で処理済み
                        if state.held_hotkey.as_ref().map(|h| h.code) == Some(code) {
                            return;
                        }
                        // 解決できたアクションのみ実行 (未割当はクライアントへ転送)
                        if let Some((action, repeat)) = resolve_hotkey(state, code, &held) {
                            tracing::debug!("hotkey: code={code}");
                            run_key_action(state, &action);
                            let repeat = repeat && action.is_repeatable();
                            // 長押しrepeatのため保持 (repeat指定かつrepeatableのみ再実行)
                            state.held_hotkey = Some(HeldHotkey {
                                code,
                                action,
                                repeat,
                                next: std::time::Instant::now() + HOTKEY_REPEAT_DELAY,
                            });
                            return;
                        }
                    }
                    let serial = SERIAL_COUNTER.next_serial();
                    let time = Event::time(&event) as u32;
                    if let Some(keyboard) = state.seat.get_keyboard() {
                        let _ = keyboard.input::<(), _>(
                            state,
                            event.key_code(),
                            event.state(),
                            serial,
                            time,
                            |_, _, _| FilterResult::Forward,
                        );
                    }
                    // 終了は Super+Esc / Ctrl+Alt+Esc のみ (単押しEscはクライアントに転送)。
                    // 単押しで落とすと編集中のvim等が巻き添えになるため。
                    if event.state() == KeyState::Pressed
                        && event.key_code().raw() == KEY_ESC
                        && hotkey_mod
                        && !shortcuts_inhibited(state)
                    {
                        tracing::info!("quit hotkey (Esc + modifier), shutting down");
                        state.running.store(false, Ordering::SeqCst);
                    }
                }
                InputEvent::PointerMotionAbsolute { event, .. } => {
                    let serial = SERIAL_COUNTER.next_serial();
                    let time = Event::time(&event) as u32;
                    // winitのグローバル座標をそのままlogical座標として扱う (scale=1想定)
                    let location = Point::<f64, Logical>::from((event.x(), event.y()));
                    // relative-pointer用に移動量を算出 (更新前の位置との差)
                    let delta = location - state.pointer_pos;
                    let prev_pos = state.pointer_pos;
                    state.pointer_pos = location;
                    let (capture, grab) = (
                        state.input_capture.pointer,
                        state.input_capture.grab_pointer,
                    );
                    if capture || grab {
                        let ev = serde_json::json!({
                            "type": "pointer-motion",
                            "x": location.x,
                            "y": location.y,
                            "dx": delta.x,
                            "dy": delta.y,
                            "hit": hit_json(state, location.x, location.y),
                        });
                        if js_input_handled(js, ev, capture, grab) {
                            return;
                        }
                    }
                    // タイルスナップ移動中: 窓をポインタに追従させ、クライアントには流さない
                    if let Some(d) = state.drag.as_mut() {
                        let nx = (location.x - d.grab.0).round() as i32;
                        let ny = (location.y - d.grab.1).round() as i32;
                        d.moved = true;
                        let wid = d.wid;
                        let win = d.window.clone();
                        state.anim.remove(wid);
                        state.space.map_element(win, Point::from((nx, ny)), false);
                        state.redraw_dirty = true;
                        let pointer = state.pointer.clone();
                        pointer.frame(state);
                        return;
                    }
                    // カーソル下のsurfaceにpointer enter/leaveを流す
                    // (closing中・光学ズーム時の逆スケールはpointer_targetが処理)
                    let target = pointer_target(state, location);
                    // pointer-constraints: locked/confined面では移動を制限する。
                    if let Some(t) = target.as_ref() {
                        if !pointer_constraint_allows(state, t, location) {
                            state.pointer_pos = prev_pos;
                            return;
                        }
                    }
                    let focus = target.as_ref().map(|t| (t.surface.clone(), t.origin));
                    let motion_location = target.as_ref().map(|t| t.location).unwrap_or(location);
                    let pointer = state.pointer.clone();
                    pointer.motion(
                        state,
                        focus.clone(),
                        &smithay::input::pointer::MotionEvent {
                            location: motion_location,
                            serial,
                            time,
                        },
                    );
                    // relative-pointer利用クライアント (ゲーム等) に移動量を流す
                    pointer.relative_motion(
                        state,
                        focus,
                        &RelativeMotionEvent {
                            delta,
                            delta_unaccel: delta,
                            utime: state.clock.now().as_micros(),
                        },
                    );
                    pointer.frame(state);
                }
                InputEvent::PointerButton { event, .. } => {
                    let serial = SERIAL_COUNTER.next_serial();
                    let time = Event::time(&event) as u32;
                    let pressed = event.state() == ButtonState::Pressed;
                    let mods = state
                        .seat
                        .get_keyboard()
                        .map(|kb| kb.modifier_state())
                        .unwrap_or_default();
                    // ドラッグ終了: 落とした位置をJSへ通知しスナップさせる
                    if !pressed {
                        if let Some(d) = state.drag.take() {
                            if d.moved {
                                let pos = state.pointer_pos;
                                js::emit_window_drag_drop(d.wid, pos.x, pos.y);
                            }
                            state.redraw_dirty = true;
                            let pointer = state.pointer.clone();
                            pointer.frame(state);
                            return;
                        }
                    }
                    let pos = state.pointer_pos;
                    let (capture, grab) = (
                        state.input_capture.pointer,
                        state.input_capture.grab_pointer,
                    );
                    if capture || grab {
                        let ev = serde_json::json!({
                            "type": "pointer-button",
                            "button": event.button_code(),
                            "pressed": pressed,
                            "x": pos.x,
                            "y": pos.y,
                            "mods": {
                                "ctrl": mods.ctrl,
                                "alt": mods.alt,
                                "shift": mods.shift,
                                "logo": mods.logo,
                                "caps": mods.caps_lock,
                                "num": mods.num_lock,
                                "altgr": mods.iso_level3_shift,
                            },
                            "hit": hit_json(state, pos.x, pos.y),
                        });
                        if js_input_handled(js, ev, capture, grab) {
                            return;
                        }
                    }
                    // ドラッグ開始: ポリシー指定のボタン+修飾キーが窓の上。
                    // クライアントには流さない。
                    let drag_mods = KeyMods {
                        logo: mods.logo,
                        ctrl: mods.ctrl,
                        alt: mods.alt,
                        shift: mods.shift,
                        ..Default::default()
                    };
                    if pressed
                        && state
                            .input_policy
                            .is_drag_start(&drag_mods, event.button_code())
                    {
                        let pos = state.pointer_pos;
                        if let Some(t) = pointer_target(state, pos) {
                            if let (Some(wid), Some(window)) = (
                                state.window_ids.get(&t.surface).copied(),
                                t.window().cloned(),
                            ) {
                                let origin = state
                                    .space
                                    .element_location(&window)
                                    .map(|l| (l.x, l.y))
                                    .unwrap_or((0, 0));
                                let surface = t.surface;
                                state.drag = Some(DragMove {
                                    wid,
                                    window,
                                    surface,
                                    grab: (pos.x - origin.0 as f64, pos.y - origin.1 as f64),
                                    moved: false,
                                });
                                state.redraw_dirty = true;
                                let pointer = state.pointer.clone();
                                pointer.frame(state);
                                return;
                            }
                        }
                    }
                    // press時に click-to-focus: activate + 最前面化 + キーボードフォーカス。
                    // ただし名前付きMarks上はそちらを優先し、窓操作もポインタ転送もしない。
                    if pressed {
                        let pos = state.pointer_pos;
                        let mark_hit = state
                            .marks
                            .iter()
                            .rev()
                            .filter(|m| {
                                pos.x >= m.x as f64
                                    && pos.x < (m.x + m.w) as f64
                                    && pos.y >= m.y as f64
                                    && pos.y < (m.y + m.h) as f64
                            })
                            .find_map(|m| m.name.clone());
                        if let Some(name) = mark_hit {
                            js::emit_mark(&name);
                            let pointer = state.pointer.clone();
                            pointer.frame(state);
                            return;
                        }
                        pointer_click_focus(state, pos);
                    }
                    let pointer = state.pointer.clone();
                    pointer.button(
                        state,
                        &smithay::input::pointer::ButtonEvent {
                            button: event.button_code(),
                            state: event.state(),
                            serial,
                            time,
                        },
                    );
                    pointer.frame(state);
                }
                InputEvent::PointerAxis { event, .. } => {
                    let time = Event::time(&event) as u32;
                    let source = event.source();
                    // マウスホイールはLineDelta (v120)、タッチパッドはPixelDelta (amount)。
                    // v120しか無い場合は1ノッチ=15px相当として値を補完する。
                    let h = event
                        .amount(Axis::Horizontal)
                        .or_else(|| {
                            event
                                .amount_v120(Axis::Horizontal)
                                .map(|v| v * 15.0 / 120.0)
                        })
                        .unwrap_or(0.0);
                    let v = event
                        .amount(Axis::Vertical)
                        .or_else(|| event.amount_v120(Axis::Vertical).map(|v| v * 15.0 / 120.0))
                        .unwrap_or(0.0);
                    let (capture, grab) =
                        (state.input_capture.axis, state.input_capture.grab_pointer);
                    if capture || grab {
                        let pos = state.pointer_pos;
                        let ev = serde_json::json!({
                            "type": "pointer-axis",
                            "dx": h,
                            "dy": v,
                            "source": format!("{source:?}"),
                            "x": pos.x,
                            "y": pos.y,
                            "hit": hit_json(state, pos.x, pos.y),
                        });
                        if js_input_handled(js, ev, capture, grab) {
                            return;
                        }
                    }
                    // Ctrl+Alt+スクロール = ズーム (Ctrl+Alt+-/+ と同等)。
                    // クライアントへは流さない。ホイールはv120(1ノッチ=120)、
                    // タッチパッドは連続量なので閾値で1段ずつに丸める。
                    let mods = state
                        .seat
                        .get_keyboard()
                        .map(|kb| kb.modifier_state())
                        .unwrap_or_default();
                    if mods.ctrl && mods.alt {
                        let steps = zoom_scroll_steps(
                            event.amount_v120(Axis::Vertical),
                            v,
                            &mut state.zoom_scroll_accum,
                        );
                        if steps != 0 {
                            let name = if steps > 0 { "zoom-out" } else { "zoom-in" };
                            for _ in 0..steps.unsigned_abs() {
                                js::emit_key(name);
                            }
                            let pointer = state.pointer.clone();
                            pointer.frame(state);
                            return;
                        }
                    }
                    let mut frame = AxisFrame::new(time)
                        .source(source)
                        .relative_direction(
                            Axis::Horizontal,
                            event.relative_direction(Axis::Horizontal),
                        )
                        .relative_direction(
                            Axis::Vertical,
                            event.relative_direction(Axis::Vertical),
                        );
                    if h != 0.0 {
                        frame = frame.value(Axis::Horizontal, h);
                        if let Some(s) = event.amount_v120(Axis::Horizontal) {
                            frame = frame.v120(Axis::Horizontal, s.round() as i32);
                        }
                    }
                    if v != 0.0 {
                        frame = frame.value(Axis::Vertical, v);
                        if let Some(s) = event.amount_v120(Axis::Vertical) {
                            frame = frame.v120(Axis::Vertical, s.round() as i32);
                        }
                    }
                    let pointer = state.pointer.clone();
                    pointer.axis(state, frame);
                    pointer.frame(state);
                }
                _ => {}
            }
        }
        _ => {}
    }
}

// --- render ---

/// render()の失敗理由。ContextLostはバックエンド再作成で回復する可能性がある。
enum RenderError {
    /// EGLコンテキスト/サーフェス喪失 (再作成で回復する可能性あり)
    ContextLost(anyhow::Error),
    /// その他 (bind/draw等のプログラミング由来エラー)
    Other(anyhow::Error),
}

impl std::fmt::Debug for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::ContextLost(e) => write!(f, "ContextLost({e:?})"),
            RenderError::Other(e) => write!(f, "Other({e:?})"),
        }
    }
}

/// セッションロック中の描画。黒背景の上に各出力のロック面を描くだけ。
fn render_locked(
    state: &mut NexusState,
    backend: &mut smithay::backend::winit::WinitGraphicsBackend<GlesRenderer>,
    output: &Output,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Frame, Renderer};
    use smithay::utils::{Physical, Size};

    let size: Size<i32, Physical> = backend.window_size();
    let scale = Scale::from(output.current_scale().fractional_scale());
    let transform = output.current_transform();

    {
        let (renderer, mut framebuffer) = backend
            .bind()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("bind: {e:?}")))?;
        let elems: Vec<NexusRenderElement> = session_lock::render_surfaces(state, renderer, scale)
            .into_iter()
            .map(NexusRenderElement::Surface)
            .collect();
        let mut frame = renderer
            .render(&mut framebuffer, size, transform)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
        let full = Rectangle::from_size(size);
        frame
            .clear([0.0, 0.0, 0.0, 1.0].into(), &[full])
            .map_err(|e| RenderError::Other(anyhow::anyhow!("clear: {e:?}")))?;
        for elem in elems.iter() {
            elem.draw(&mut frame, full)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("locked draw: {e:?}")))?;
        }
        let _syncpoint = frame
            .finish()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
    }
    let full_damage = [Rectangle::from_size(size)];
    match backend.submit(Some(&full_damage)) {
        Ok(()) => {}
        Err(smithay::backend::SwapBuffersError::ContextLost(e)) => {
            return Err(RenderError::ContextLost(anyhow::anyhow!("submit: {e}")));
        }
        Err(e) => return Err(RenderError::Other(anyhow::anyhow!("submit: {e:?}"))),
    }
    session_lock::send_frames(state, output, state.clock.now());
    Ok(())
}

/// 通常フレームの描画内容を `frame` へ書き込む。
///
/// ウィンドウへの直接描画と screencopy 用オフスクリーン描画の両方から
/// 呼ぶため、対象のフレームバッファには依存しない。
#[allow(clippy::too_many_arguments)]
fn draw_main_scene(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    full: Rectangle<i32, Physical>,
    scale: Scale<f64>,
    grid_draw: Option<&(GlesTexture, f32)>,
    elements: &[NexusRenderElement],
    overlay: Option<&GlesTexture>,
    mark_draws: &[(GlesTexture, i32, i32)],
    cursor_elements: &[NexusRenderElement],
) -> Result<(), RenderError> {
    use smithay::backend::renderer::Frame;

    frame
        .clear([0.05, 0.06, 0.12, 1.0].into(), &[full])
        .map_err(|e| RenderError::Other(anyhow::anyhow!("clear: {e:?}")))?;

    // 方眼グリッド (背景。Marks・窓より背面に敷く)
    if let Some((tex, alpha)) = grid_draw {
        frame
            .render_texture_at(
                tex,
                (0, 0).into(),
                1,
                scale,
                Transform::Normal,
                &[full],
                &[],
                *alpha,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("grid draw: {e:?}")))?;
    }

    for elem in elements.iter() {
        elem.draw(frame, full)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("draw: {e:?}")))?;
    }

    // 内蔵HTMLオーバーレイ (窓・方眼の上、Marks・カーソルの下)
    if let Some(tex) = overlay {
        frame
            .render_texture_at(
                tex,
                (0, 0).into(),
                1,
                scale,
                Transform::Normal,
                &[full],
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("overlay draw: {e:?}")))?;
    }

    // Marks縁 (注釈。オーバーレイの上・カーソルの下)
    for (tex, x, y) in mark_draws {
        frame
            .render_texture_at(
                tex,
                (*x, *y).into(),
                1,
                scale,
                Transform::Normal,
                &[full],
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("mark draw: {e:?}")))?;
    }

    // カーソル (全レイヤーの最前面。何にも隠れない)
    for elem in cursor_elements.iter() {
        elem.draw(frame, full)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("cursor draw: {e:?}")))?;
    }

    Ok(())
}

fn render(
    state: &mut NexusState,
    backend: &mut smithay::backend::winit::WinitGraphicsBackend<GlesRenderer>,
    output: &Output,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Bind, Frame, Offscreen, Renderer, Texture};
    use smithay::utils::{Physical, Size};

    // セッションロック中はロック面のみを描画する。
    if state.session_lock.locked {
        return render_locked(state, backend, output);
    }

    let size: Size<i32, Physical> = backend.window_size();
    let scale = Scale::from(output.current_scale().fractional_scale());
    let transform = output.current_transform();

    // カーソルの描画先 (クライアント面 or 名前付きテーマ)
    enum CursorDraw {
        ClientSurface(WlSurface, Point<i32, Physical>),
        Named(CursorIcon, Point<i32, Physical>),
    }
    let mut cursor_draw: Option<CursorDraw> = None;
    if state.render_flags.draw_cursor {
        // 死亡カーソル面は破棄して既定に戻す
        if let CursorImageStatus::Surface(surface) = &state.cursor_status {
            if !surface.alive() {
                state.cursor_status = CursorImageStatus::default_named();
            }
        }
        match state.cursor_status.clone() {
            CursorImageStatus::Surface(surface) => {
                let hotspot = with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<Mutex<CursorImageAttributes>>()
                        .map(|attrs| attrs.lock().unwrap_or_else(|e| e.into_inner()).hotspot)
                })
                .unwrap_or_else(|| (0, 0).into());
                let pos = (state.pointer_pos - hotspot.to_f64()).to_physical_precise_round(scale);
                cursor_draw = Some(CursorDraw::ClientSurface(surface, pos));
            }
            CursorImageStatus::Named(icon) => {
                // hotspotはtexture解決時に判明するため位置は描画側で補正する。
                // ここではポインタ位置のみ渡す。
                let pos = state.pointer_pos.to_physical_precise_round(scale);
                cursor_draw = Some(CursorDraw::Named(icon, pos));
            }
            CursorImageStatus::Hidden => {}
        }
    }

    // 破棄フェードアウトの期限切れをunmapする (renderer借用前に済ませる)
    {
        let now = std::time::Instant::now();
        let mut kept = Vec::new();
        for c in state.closing.drain(..) {
            if now.duration_since(c.start).as_millis() as u64 >= c.duration_ms.max(1) {
                state.space.unmap_elem(&c.window);
            } else {
                kept.push(c);
            }
        }
        state.closing = kept;
    }

    // 内蔵HTMLオーバーレイ: dirty時・初回・約1秒毎(時計更新)の候補でHTMLを組み立て、
    // 内容ハッシュが変わった時のみ再レンダリングする (カスタムHTMLの無駄な再生成を防止)。
    state.overlay_frame += 1;
    let mut new_overlay: Option<tiny_skia::Pixmap> = None;
    if state.render_flags.draw_overlay
        && (state.overlay_dirty
            || state.overlay_tex.is_none()
            || state.overlay_frame.is_multiple_of(60))
    {
        let html: String = match state.overlay_custom.clone() {
            Some(custom) if !custom.is_empty() => custom,
            _ => overlay_html(state.window_ids.len(), size.w, size.h),
        };
        let hash = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            html.hash(&mut h);
            size.w.hash(&mut h);
            size.h.hash(&mut h);
            h.finish()
        };
        if state.overlay_dirty || state.overlay_tex.is_none() || hash != state.overlay_html_hash {
            match state.webui.render(&html, size.w as u32, size.h as u32) {
                Ok(pixmap) => {
                    new_overlay = Some(pixmap);
                    state.overlay_html_hash = hash;
                }
                Err(e) => tracing::warn!("overlay render failed: {e:?}"),
            }
        }
        state.overlay_dirty = false;
    }

    let _captured;
    {
        let (renderer, mut framebuffer) = backend
            .bind()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("bind: {e:?}")))?;

        // 先にエレメントを集める (rendererの可変借用が必要なためrender()の前に行う)
        // Phase 4: 進行中トランジションがあれば補間位置・alphaで描画する
        // Phase 4.2: 各窓の背後にシャドウ、非アクティブ窓の前面にディムを重ねる
        let now = std::time::Instant::now();
        // 名前付きMarksの補間矩形 (カメラ移動・ズーム時のタイル基盤アニメ)。
        // 補間中でない/名前なしは目標矩形を使う。端を丸めて幅を導出し、
        // 隣接タイルの継ぎ目を揃える。
        let round_rect = |x: f64, y: f64, w: f64, h: f64| -> (i32, i32, i32, i32) {
            let x0 = x.round() as i32;
            let y0 = y.round() as i32;
            (
                x0,
                y0,
                ((x + w).round() as i32 - x0).max(1),
                ((y + h).round() as i32 - y0).max(1),
            )
        };
        let mark_rect: std::collections::HashMap<usize, (i32, i32, i32, i32)> = state
            .marks
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                let name = m.name.as_deref()?;
                state
                    .mark_anim
                    .sample(name, now)
                    .map(|(x, y, w, h)| (i, round_rect(x, y, w, h)))
            })
            .collect();
        // Marksアニメ品質: High は補間サイズで角丸テクスチャを毎フレーム生成する
        let high_marks = state.anim_config.marks == anim::MarkQuality::High;
        // High用の使い捨て角丸塗りは毎フレーム作り直す
        if high_marks {
            state.effects.clear_anim_fills();
        }
        let active_surface = state
            .active_window
            .as_ref()
            .and_then(|w| w.toplevel().map(|t| t.wl_surface().clone()));
        let mut elements: Vec<NexusRenderElement> = Vec::new();
        // Marks塗りテクスチャを用意 (要素化より前に必要。初回フレーム取りこぼし防止)
        for (i, m) in state.marks.iter().enumerate() {
            if let Some((color, _)) = m.fill {
                let (_, _, mw, mh) = mark_rect.get(&i).copied().unwrap_or((m.x, m.y, m.w, m.h));
                match m.radius.filter(|r| *r > 0) {
                    // High: サイズが変化している間だけ補間サイズで角丸を生成する
                    // (平行移動はサイズ不変なので通常キャッシュを等倍描画)。
                    Some(r) if high_marks && (mw, mh) != (m.w, m.h) => state
                        .effects
                        .ensure_anim_round_fill(renderer, mw, mh, r, color),
                    Some(r) => state
                        .effects
                        .ensure_round_fill(renderer, m.w, m.h, r, color),
                    None => state.effects.ensure_fill(renderer, color),
                }
            }
        }
        // Marks塗りは全窓の背後に描く (配置基盤タイル等。窓を覆わない)
        for (i, m) in state.marks.iter().enumerate() {
            let Some((color, alpha)) = m.fill else {
                continue;
            };
            // 補間中は補間矩形で位置・サイズを描く (カメラ移動のアニメ)
            let (mx, my, mw, mh) = mark_rect.get(&i).copied().unwrap_or((m.x, m.y, m.w, m.h));
            // radius指定時は窓と同じ角丸形状で塗る (タイルとウィンドウの形を一致させる)。
            // High はサイズ変化中だけ補間サイズのテクスチャを等倍で描く (滲みなし)。
            let buf = match m.radius.filter(|r| *r > 0) {
                Some(r) if high_marks && (mw, mh) != (m.w, m.h) => {
                    state.effects.anim_round_fill_buffer(mw, mh, r, color)
                }
                Some(r) => state.effects.round_fill_buffer(m.w, m.h, r, color),
                None => state.effects.fill_buffer(color),
            };
            let Some(buf) = buf else {
                continue;
            };
            let pos = Point::<i32, Physical>::from((mx, my));
            elements.push(NexusRenderElement::Cursor(
                TextureRenderElement::from_texture_buffer(
                    pos.to_f64(),
                    buf,
                    Some(alpha),
                    None,
                    Some((mw, mh).into()),
                    Kind::Unspecified,
                ),
            ));
        }
        // レイヤー面 (Background/Bottom) は通常窓より背面に描く。
        elements.extend(
            layer_shell::render_layers(
                output,
                renderer,
                scale,
                &[WlrLayer::Background, WlrLayer::Bottom],
            )
            .into_iter()
            .map(NexusRenderElement::Surface),
        );
        for window in state.space.elements().cloned().collect::<Vec<_>>() {
            let Some(loc) = state.space.element_location(&window) else {
                continue;
            };
            let surface_opt = window.toplevel().map(|t| t.wl_surface().clone());
            let wid = surface_opt
                .as_ref()
                .and_then(|s| state.window_ids.get(s).copied());
            let is_active = surface_opt.as_ref() == active_surface.as_ref();
            // per-windowスタイル (未定義の窓は全体設定へフォールバック)
            let wcfg = wid
                .and_then(|id| state.window_styles.get(&id).copied())
                .unwrap_or(WindowStyle {
                    effects: state.effects_config,
                    titlebar: state.window_config.titlebar,
                });
            // 表示サイズ (装飾用) とcanvasサイズ (configure済み)。不一致時は
            // 光学スケール描画する (ズームアウトで内容ごと縮小)。
            // アニメ中は補間された位置・サイズを使う (ズーム=サイズ補間)。
            let (draw_loc, gw, gh, alpha) = match wid.and_then(|id| state.anim.sample(id, now)) {
                Some((fx, fy, fw, fh, a)) => (
                    Point::<f64, Logical>::from((fx, fy)).to_i32_round(),
                    (fw.round() as i32).max(0),
                    (fh.round() as i32).max(0),
                    a,
                ),
                None => {
                    let (gw, gh) = surface_opt
                        .as_ref()
                        .and_then(|s| {
                            state
                                .window_display
                                .get(s)
                                .copied()
                                .or_else(|| state.window_sizes.get(s).copied())
                        })
                        .unwrap_or((0, 0));
                    (loc, gw, gh, 1.0)
                }
            };
            let (bw, bh) = surface_opt
                .as_ref()
                .and_then(|s| state.window_sizes.get(s).copied())
                .unwrap_or((gw.max(1), gh.max(1)));
            let (fx, fy) = (gw as f64 / bw.max(1) as f64, gh as f64 / bh.max(1) as f64);
            let scaled = (fx - 1.0).abs() > 0.001 || (fy - 1.0).abs() > 0.001;
            // シャドウ (窓の背後。色・ブラー・オフセットはJS設定可)
            if wcfg.effects.shadows_active() && gw > 0 && gh > 0 {
                let cfg = wcfg.effects;
                if let Some((buf, pad)) = state.effects.shadow_for(renderer, gw, gh, &cfg) {
                    let (ox, oy) = cfg.shadow_offset;
                    let shadow_pos: Point<i32, Physical> = (draw_loc.to_f64()
                        - Point::<i32, Logical>::from((pad - ox, pad - oy)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(NexusRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            shadow_pos.to_f64(),
                            buf,
                            Some(cfg.shadow_opacity * alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            let phys = draw_loc.to_physical_precise_round(scale);
            if scaled {
                // 光学ズーム: 各要素を窓原点基準で表示サイズへスケールする
                for elem in window.render_elements(renderer, phys, scale, alpha) {
                    elements.push(NexusRenderElement::ScaledSurface(elem, phys, fx, fy));
                }
            } else {
                elements.extend(
                    window
                        .render_elements(renderer, phys, scale, alpha)
                        .into_iter()
                        .map(NexusRenderElement::Surface),
                );
            }
            // ディム (非アクティブ窓の前面)
            if wcfg.effects.dim_active() && !is_active && gw > 0 && gh > 0 {
                // 角丸でクリップするため、1x1伸長ではなく窓と同形の黒塗りを使う
                let cfg = wcfg.effects;
                state
                    .effects
                    .ensure_round_fill(renderer, gw, gh, cfg.radius, (0, 0, 0));
                if let Some(buf) = state
                    .effects
                    .round_fill_buffer(gw, gh, cfg.radius, (0, 0, 0))
                {
                    elements.push(NexusRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            phys.to_f64(),
                            buf,
                            Some(cfg.dim_strength * alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            // タイトルバー (窓上部の名前欄。既定OFF。領域確保はしない)
            if wcfg.titlebar && gw > 0 {
                let title = surface_opt
                    .as_ref()
                    .map(|s| {
                        let (t, a) = NexusState::surface_title_appid(s);
                        if t.is_empty() {
                            a
                        } else {
                            t
                        }
                    })
                    .unwrap_or_default();
                let key = (gw, title.clone());
                if !state.title_tex.contains_key(&key) {
                    if state.title_tex.len() > 32 {
                        state.title_tex.clear();
                    }
                    if let Some(pm) = state.webui.render_titlebar(gw as u32, &title) {
                        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
                        if let Ok(tex) = renderer.import_memory(
                            pm.data(),
                            Fourcc::Abgr8888,
                            (pw, ph).into(),
                            false,
                        ) {
                            let buf = TextureBuffer::from_texture(
                                renderer,
                                tex,
                                1,
                                Transform::Normal,
                                None,
                            );
                            state.title_tex.insert(key.clone(), buf);
                        }
                    }
                }
                if let Some(buf) = state.title_tex.get(&key) {
                    let tpos: Point<i32, Physical> = (draw_loc.to_f64()
                        - Point::<i32, Logical>::from((0, TITLEBAR_H)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(NexusRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            tpos.to_f64(),
                            buf,
                            Some(alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            // アクティブ縁 (選択窓の周囲。幅・色はJS設定可)
            if wcfg.effects.border_active() && is_active && gw > 0 && gh > 0 {
                let cfg = wcfg.effects;
                if let Some(buf) = state.effects.border_for(renderer, gw, gh, &cfg) {
                    let bw = cfg.border_width;
                    let border_pos: Point<i32, Physical> = (draw_loc.to_f64()
                        - Point::<i32, Logical>::from((bw, bw)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(NexusRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            border_pos.to_f64(),
                            buf,
                            Some(alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
        }

        // 破棄フェードアウト中: 減衰alphaで描画する (失敗時は黙って消える)
        for c in state.closing.clone() {
            let elapsed = now.duration_since(c.start).as_millis() as f32;
            let total = c.duration_ms.max(1) as f32;
            let alpha = (1.0 - elapsed / total).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let Some(loc) = state.space.element_location(&c.window) else {
                continue;
            };
            let phys = loc.to_physical_precise_round(scale);
            elements.extend(
                c.window
                    .render_elements(renderer, phys, scale, alpha)
                    .into_iter()
                    .map(NexusRenderElement::Surface),
            );
        }

        // カーソルは別配列に集める。オーバーレイ・方眼・Marksより後 (最前面) に
        // 描画し、何にも隠れないようにする。
        // IME候補ウィンドウは窓・オーバーレイの上、カーソルの下に描く。
        // Top/Overlay レイヤーは窓・HTMLオーバーレイの前面、IME/カーソルの背面。
        let mut cursor_elements: Vec<NexusRenderElement> = layer_shell::render_layers(
            output,
            renderer,
            scale,
            &[WlrLayer::Top, WlrLayer::Overlay],
        )
        .into_iter()
        .map(NexusRenderElement::Surface)
        .collect();
        cursor_elements.extend(ime::render_popups(state, renderer, scale));
        match &cursor_draw {
            Some(CursorDraw::ClientSurface(surface, pos)) => {
                cursor_elements.extend(
                    smithay::desktop::space::SurfaceTree::from_surface(surface)
                        .render_elements(renderer, *pos, scale, 1.0)
                        .into_iter()
                        .map(NexusRenderElement::Surface),
                );
            }
            Some(CursorDraw::Named(icon, pos)) => {
                let scale_u32 = output.current_scale().integer_scale().max(1) as u32;
                if let Some((buffer, hotspot)) =
                    state
                        .cursor_theme
                        .get_or_load(renderer, icon.name(), scale_u32)
                {
                    let pos = *pos - hotspot;
                    cursor_elements.push(NexusRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            pos.to_f64(),
                            buffer,
                            None,
                            None,
                            None,
                            Kind::Cursor,
                        ),
                    ));
                }
            }
            None => {}
        }

        // 診断: ウィンドウ数・描画要素数・commit数に変化があれば記録
        let stats = (
            state.space.elements().count(),
            elements.len(),
            state.commits,
        );
        if state.last_frame_stats != Some(stats) {
            state.last_frame_stats = Some(stats);
            tracing::info!(
                "render stats: {} window(s), {} element(s), {} commit(s)",
                stats.0,
                stats.1,
                stats.2
            );
        }

        // 内蔵HTMLオーバーレイのテクスチャ化 (frame生成前にimportを済ませる)
        if let Some(pixmap) = new_overlay {
            let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
            match renderer.import_memory(pixmap.data(), Fourcc::Abgr8888, (pw, ph).into(), false) {
                Ok(tex) => {
                    state.overlay_tex = Some(tex);
                    state.overlay_tex_size = (pw, ph);
                }
                Err(e) => tracing::warn!("overlay texture import failed: {e:?}"),
            }
        }

        // Marks縁・方眼テクスチャの準備 (frame生成前にimportを済ませる)
        let mut mark_draws: Vec<(GlesTexture, i32, i32)> = Vec::new();
        for (i, m) in state.marks.iter().enumerate() {
            if let Some(((r, g, b), bw)) = m.border {
                let base_radius = m.radius.unwrap_or(8);
                // 補間中は補間矩形で縁も位置・サイズを合わせる (タイル基盤のアニメ)
                let (mx, my, mw, mh) = mark_rect.get(&i).copied().unwrap_or((m.x, m.y, m.w, m.h));
                let (mw, mh) = (mw.max(bw * 2 + 2), mh.max(bw * 2 + 2));
                // Medium: 塗りは目標サイズのテクスチャを縮尺描画するため、縁の角丸も
                // 同じ比率でスケールさせて角を一致させる。Highは等倍描画なので固定。
                let radius = if high_marks {
                    base_radius
                } else {
                    ((base_radius as f64) * (mw as f64 / m.w.max(1) as f64))
                        .round()
                        .max(1.0) as i32
                };
                let key = (mw, mh, radius, r, g, b, bw);
                if !state.mark_tex.contains_key(&key) {
                    if state.mark_tex.len() > 32 {
                        state.mark_tex.clear();
                    }
                    if let Some(t) =
                        effects::import_border_gl(renderer, mw, mh, radius, bw, (r, g, b))
                    {
                        state.mark_tex.insert(key, t);
                    }
                }
                if let Some(t) = state.mark_tex.get(&key) {
                    mark_draws.push((t.clone(), mx - bw, my - bw));
                }
            }
        }
        let mut grid_draw: Option<(GlesTexture, f32)> = None;
        if state.grid_config.show
            && state.grid_config.step_x >= 20
            && state.grid_config.step_y >= 20
        {
            let (r, g, b) = state.grid_config.color;
            let (fr, fg, fb, fa8) = match state.grid_config.fill {
                Some(((fr, fg, fb), fa)) => (fr, fg, fb, (fa.clamp(0.0, 0.5) * 255.0) as u8),
                None => (0, 0, 0, 0),
            };
            let key = (
                size.w,
                size.h,
                state.grid_config.step_x,
                state.grid_config.step_y,
                r,
                g,
                b,
                fr,
                fg,
                fb,
                fa8,
            );
            if state.grid_tex.as_ref().map(|(k, _)| k) != Some(&key) {
                state.grid_tex = None;
                tracing::info!(
                    "grid shown: {}x{} step={}x{}",
                    size.w,
                    size.h,
                    state.grid_config.step_x,
                    state.grid_config.step_y
                );
                if let Some(pm) = effects::grid_pixmap(
                    size.w,
                    size.h,
                    state.grid_config.step_x,
                    state.grid_config.step_y,
                    (r, g, b),
                    state.grid_config.fill,
                ) {
                    match renderer.import_memory(
                        pm.data(),
                        Fourcc::Abgr8888,
                        (size.w, size.h).into(),
                        false,
                    ) {
                        Ok(t) => state.grid_tex = Some((key, t)),
                        Err(e) => tracing::warn!("grid texture import failed: {e:?}"),
                    }
                }
            }
            if let Some((_, t)) = &state.grid_tex {
                grid_draw = Some((t.clone(), state.grid_config.alpha));
            }
        } else {
            state.grid_tex = None;
        }

        // 描画レイヤー状態を公開 (デバッグ・UI診断用)
        {
            let dbg = serde_json::json!({
                "output": { "w": size.w, "h": size.h },
                "layers": {
                    "overlay": state.render_flags.draw_overlay,
                    "grid": state.grid_config.show,
                    "cursor": state.render_flags.draw_cursor,
                    "titlebar": state.window_config.titlebar,
                    "window_margin": state.window_config.margin,
                    "marks": state.marks.len(),
                    "shadows": state.effects_config.shadows,
                    "border": state.effects_config.border_active(),
                    "mark_anim": state.mark_anim.total(),
                    "mark_anim_quality": state.anim_config.marks.as_str(),
                },
                "marks": state.marks_debug(),
            });
            js::set_debug_snapshot(dbg.to_string());
        }

        let full = Rectangle::from_size(size);
        // オーバーレイ無効化中は古いテクスチャを破棄する
        if !state.render_flags.draw_overlay {
            state.overlay_tex = None;
        }
        let overlay_tex = state.overlay_tex.clone();
        let needs_capture = state.screencopy_frames.iter().any(|f| f.buffer.is_some());

        if needs_capture {
            // winit のスワップチェーンは内容を保持しないため、ウィンドウ
            // サーフェスから直接 ReadPixels するとサーフェスが壊れる。
            // いったんオフスクリーンへ描画し、そこからコピーする。
            let buf_size: Size<i32, smithay::utils::Buffer> = (size.w, size.h).into();
            let mut tex = match state.screencopy_tex.take() {
                Some(t) if t.size() == buf_size => t,
                _ => renderer
                    .create_buffer(Fourcc::Xrgb8888, buf_size)
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("offscreen create: {e:?}")))?,
            };
            {
                let mut off_fb = renderer
                    .bind(&mut tex)
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("offscreen bind: {e:?}")))?;
                {
                    let mut frame = renderer.render(&mut off_fb, size, transform).map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("offscreen render: {e:?}"))
                    })?;
                    draw_main_scene(
                        &mut frame,
                        full,
                        scale,
                        grid_draw.as_ref(),
                        &elements,
                        overlay_tex.as_ref(),
                        &mark_draws,
                        &cursor_elements,
                    )?;
                    let _ = frame.finish().map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("offscreen finish: {e:?}"))
                    })?;
                }
                _captured = screencopy::capture_pending(state, renderer, &off_fb);
            }

            // オフスクリーン結果 (transform適用済み) をウィンドウへ等倍blitする。
            let mut frame = renderer
                .render(&mut framebuffer, size, Transform::Normal)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
            frame
                .render_texture_at(
                    &tex,
                    (0, 0).into(),
                    1,
                    scale,
                    Transform::Normal,
                    &[full],
                    &[],
                    1.0,
                )
                .map_err(|e| RenderError::Other(anyhow::anyhow!("blit: {e:?}")))?;
            let _syncpoint = frame
                .finish()
                .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
            state.screencopy_tex = Some(tex);
        } else {
            let mut frame = renderer
                .render(&mut framebuffer, size, transform)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
            draw_main_scene(
                &mut frame,
                full,
                scale,
                grid_draw.as_ref(),
                &elements,
                overlay_tex.as_ref(),
                &mark_draws,
                &cursor_elements,
            )?;
            // finish()の返すSyncPointは単一バックエンドでは不要なので破棄する
            // (swapが暗黙同期を提供する)
            let _syncpoint = frame
                .finish()
                .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
            _captured = false;
        }
        // NOTE: renderer.wait()は呼ばない。単一GLESバックエンドではswapが
        // 暗黙同期を提供し、wait()内のmake_currentがサーフェス状態を壊して
        // 以降のswapをBAD_SURFACEにする (radeonsi+Mesaで確認)。
        // anvilのwinitバックエンドもwait()していない。
    } // renderer / framebuffer の借用をここで終わらせる
      // anvil同様に全画面damage付きでsubmitする (submit(None)との差異切り分け)
    let full_damage = [Rectangle::from_size(size)];
    match backend.submit(Some(&full_damage)) {
        Ok(()) => {}
        Err(smithay::backend::SwapBuffersError::ContextLost(e)) => {
            return Err(RenderError::ContextLost(anyhow::anyhow!("submit: {e}")));
        }
        Err(e) => {
            return Err(RenderError::Other(anyhow::anyhow!("submit: {e:?}")));
        }
    }

    // frameコールバック
    let time = state.clock.now();
    for window in state.space.elements().cloned().collect::<Vec<_>>() {
        window.send_frame(output, time, None, |_, _| Some(output.clone()));
    }
    layer_shell::send_frames(output, time);

    // presentation-time: 描画した面に feedback を返す
    let time = state.clock.now();
    let refresh = output
        .current_mode()
        .map(|mode| Refresh::Fixed(Duration::from_secs_f64(1_000f64 / mode.refresh as f64)))
        .unwrap_or(Refresh::Unknown);
    for window in state.space.elements().cloned().collect::<Vec<_>>() {
        let mut feeds = Vec::new();
        if let Some(surface) = window.wl_surface() {
            let mut collect = |surface: &WlSurface| {
                with_states(surface, |states| {
                    feeds.append(
                        &mut states
                            .cached_state
                            .get::<PresentationFeedbackCachedState>()
                            .current()
                            .callbacks,
                    );
                })
            };
            collect(&surface);
            for (popup, _) in PopupManager::popups_for_surface(&surface) {
                collect(popup.wl_surface());
            }
        }
        for feedback in feeds {
            feedback.presented(
                output,
                time,
                refresh,
                state.presentation_seq,
                wp_presentation_feedback::Kind::Vsync,
            );
        }
    }
    state.presentation_seq += 1;

    // クライアントカーソル描画中は親カーソルを隠し、そうでなければ表示する
    backend.window().set_cursor_visible(cursor_draw.is_none());

    Ok(())
}

// --- main ---

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let mut event_loop: EventLoop<NexusState> =
        EventLoop::try_new().map_err(|e| anyhow::anyhow!("eventloop: {e:?}"))?;
    let mut display: Display<NexusState> =
        Display::new().map_err(|e| anyhow::anyhow!("display: {e:?}"))?;
    let display_handle = display.handle();

    let socket = ListeningSocketSource::with_name("wayland-nexus-0")
        .map_err(|e| anyhow::anyhow!("socket: {e:?}"))?;
    let socket_name = socket.socket_name().to_os_string();

    let (mut backend, mut winit_events) =
        winit::init::<GlesRenderer>().map_err(|e| anyhow::anyhow!("winit init: {e:?}"))?;
    // 親コンポジタ (niri等) のタイルに埋もれないよう、起動時にボーダーレス
    // フルスクリーンを要求する。親が受諾すれば実画面大で起動する。
    // `NEXUS_NO_FULLSCREEN=1` で無効化 (ウィンドウのまま起動)。
    if std::env::var_os("NEXUS_NO_FULLSCREEN").is_none() {
        backend
            .window()
            .set_fullscreen(Some(::winit::window::Fullscreen::Borderless(None)));
        tracing::info!("winit fullscreen requested (borderless)");
    }
    tracing::info!("winit size: {:?}", backend.window_size());

    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };
    let output = Output::new(
        "nexus-winit-0".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Nexus".into(),
            model: "Winit".into(),
        },
    );
    let _global = output.create_global::<NexusState>(&display_handle);
    // winitバックエンドではGL描画がY反転するため、anvil同様Flipped180で補正する
    // (Normalのままだと全ウィンドウが上下逆さまに表示される)。
    // ポインタ座標系には影響しない。
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    let mut state = NexusState::new(display_handle.clone(), event_loop.handle());
    state.socket_name = socket_name.clone();
    state.space.map_output(&output, (0, 0));

    // GPUクライアント (alacritty等) のため、EGLをWayland displayにbindし、
    // zwp_linux_dmabuf_v1グローバルを広告する (dmabuf v3)。
    match backend.renderer().bind_wl_display(&display_handle) {
        Ok(_) => tracing::info!("EGL hardware-acceleration enabled (bind_wl_display)"),
        Err(e) => tracing::warn!("bind_wl_display failed, GPU clients may not work: {e:?}"),
    }
    let dmabuf_global = state
        .dmabuf_state
        .create_global::<NexusState>(&display_handle, backend.renderer().dmabuf_formats());
    tracing::info!("zwp_linux_dmabuf_v1 advertised");
    state.dmabuf_global = Some(dmabuf_global);

    // UIテスト用: NEXUS_UI_TEST=1 で内蔵HTMLレンダラの出力をPNG保存する
    // (compositorはそのまま起動する)
    if std::env::var_os("NEXUS_UI_TEST").is_some() {
        let size = backend.window_size();
        let mut webui = webui::WebUi::new();
        let html = overlay_html(2, size.w, size.h);
        match webui.render(&html, size.w as u32, size.h as u32) {
            Ok(pixmap) => match pixmap.encode_png() {
                Ok(png) => match std::fs::write("/tmp/nexus-ui-test.png", &png) {
                    Ok(()) => tracing::info!(
                        "UI test PNG written to /tmp/nexus-ui-test.png ({} bytes)",
                        png.len()
                    ),
                    Err(e) => tracing::warn!("UI test PNG write failed: {e}"),
                },
                Err(e) => tracing::warn!("UI test PNG encode failed: {e:?}"),
            },
            Err(e) => tracing::warn!("UI test render failed: {e:?}"),
        }
        // NEXUS_UI_TEST_HTML があればカスタムHTMLも描画する (setOverlay相当)
        if let Some(custom) = std::env::var_os("NEXUS_UI_TEST_HTML") {
            let custom = custom.to_string_lossy().into_owned();
            match webui.render(&custom, size.w as u32, size.h as u32) {
                Ok(pixmap) => match pixmap.encode_png() {
                    Ok(png) => match std::fs::write("/tmp/nexus-ui-test-custom.png", &png) {
                        Ok(()) => {
                            tracing::info!("UI test custom PNG written ({} bytes)", png.len())
                        }
                        Err(e) => tracing::warn!("UI test custom PNG write failed: {e}"),
                    },
                    Err(e) => tracing::warn!("UI test custom PNG encode failed: {e:?}"),
                },
                Err(e) => tracing::warn!("UI test custom render failed: {e:?}"),
            }
        }
    }

    event_loop.handle().insert_source(socket, |stream, _, s| {
        if let Err(e) = s.display_handle.insert_client(
            stream,
            Arc::new(ClientState {
                compositor_state: CompositorClientState::default(),
            }),
        ) {
            tracing::error!("insert_client failed: {e}");
        }
    })?;

    tracing::info!("==============================================");
    tracing::info!(" Nexus Compositor Phase 1 起動");
    tracing::info!(" WAYLAND_DISPLAY={:?}", socket_name);
    tracing::info!(" 例: WAYLAND_DISPLAY={:?} alacritty", socket_name);
    tracing::info!(" Super+Esc / Ctrl+Alt+Escで終了");
    tracing::info!("==============================================");

    // Phase 2: JSランタイム起動 (失敗してもコンポジタは継続)
    let mut js = js::NexusJs::new();
    if !js.is_enabled() {
        tracing::warn!("running without JS runtime");
    }

    // Phase 3基盤: ローカルHTTPブリッジ (Web UI実画面表示用。失敗時は無効)
    bridge::start();

    let mut consecutive_render_errors: u32 = 0;
    let mut last_render_error_log = std::time::Instant::now() - Duration::from_secs(10);
    // 連続失敗が続く間は描画リトライを間引く (EGLスパム防止)
    let mut render_suspended_until = std::time::Instant::now();
    // アイドル検出用: 変化がなければスリープを延ばしてCPUを休める
    let mut last_commits_seen = 0u64;
    let mut last_pointer_seen = Point::<f64, Logical>::from((0.0, 0.0));
    let mut last_windows_seen = 0usize;
    let mut idle_frames: u32 = 0;
    // 前フレームにアニメ等の時間依存描画が動いていたか (終了時の最終フレーム用)
    let mut was_busy = true;

    while state.running.load(Ordering::SeqCst) {
        winit_events.dispatch_new_events(|event| match event {
            WinitEvent::CloseRequested => {
                state.running.store(false, Ordering::SeqCst);
            }
            other => process_winit_event(&mut state, &mut js, other),
        });

        // 待機はsleepではなくdispatchのタイムアウトで行う (P0-5)。
        // イベント到着時は即座にdispatchが返るため入力レイテンシが増えない。
        let timeout = if idle_frames > 60 {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(16)
        };
        event_loop.dispatch(Some(timeout), &mut state)?;
        display.dispatch_clients(&mut state)?;
        display.flush_clients()?;
        state.space.refresh();
        state.popups.cleanup();

        // ホットキーの自前repeat: 長押し中なら間隔ごとに再実行する (P0-4)
        let repeat_due = state.held_hotkey.as_ref().and_then(|h| {
            if h.repeat && std::time::Instant::now() >= h.next {
                Some(h.action.clone())
            } else {
                None
            }
        });
        if let Some(action) = repeat_due {
            run_key_action(&mut state, &action);
            if let Some(h) = state.held_hotkey.as_mut() {
                h.next = std::time::Instant::now() + HOTKEY_REPEAT_INTERVAL;
            }
        }

        // Phase 2: JSブリッジの駆動 (JS→Rust要求の適用 + Rust→JSイベント配送)
        // ReloadConfigはpump内部で処理されるためここには来ない
        js.pump(|requests| {
            for req in requests {
                match req {
                    js::JsRequest::Spawn(cmd) => spawn_client(&state, &cmd),
                    js::JsRequest::Launch(id) => match js::resolve_app(&id) {
                        Some(argv) => spawn_argv(&state, &argv),
                        None => tracing::warn!("launch: unknown app id={id}"),
                    },
                    js::JsRequest::CloseActive => close_active(&mut state),
                    js::JsRequest::Focus(id) => focus_window_by_id(&mut state, id),
                    js::JsRequest::Blur => deactivate_all(&mut state),
                    js::JsRequest::Configure(json) => apply_render_config(&mut state, &json),
                    js::JsRequest::Keybinds(json) => {
                        state.keybinds = parse_keybinds(&json);
                        tracing::info!("keybinds registered: {}", state.keybinds.len());
                    }
                    js::JsRequest::InputPolicy(json) => apply_input_policy(&mut state, &json),
                    js::JsRequest::InputCapture(json) => apply_input_capture(&mut state, &json),
                    js::JsRequest::SyntheticInput(json) => state.pending_inputs.push_back(json),
                    js::JsRequest::ResetAppliedState => reset_applied_state(&mut state),
                    js::JsRequest::Overlay(html) => {
                        if html.is_empty() {
                            state.overlay_custom = None;
                            tracing::info!("overlay source: built-in default");
                        } else {
                            tracing::info!("overlay source: custom HTML ({} bytes)", html.len());
                            state.overlay_custom = Some(html);
                        }
                        state.overlay_dirty = true;
                        state.redraw_dirty = true;
                    }
                    js::JsRequest::ReloadConfig => {}
                    js::JsRequest::RequestLayout => {
                        state.layout_dirty = true;
                    }
                    js::JsRequest::Marks(json) => {
                        let (new_marks, affine) = parse_marks_message(&json);
                        // カメラ移動なら全Marksを同じ変換でまとめて補間する。
                        // 品質Lowは補間せず即時。変換なし (構造編集・同一カメラ) も即時。
                        let affine = if state.anim_config.marks == anim::MarkQuality::Low {
                            None
                        } else {
                            affine
                        };
                        let targets: Vec<(String, anim::Rect)> = new_marks
                            .iter()
                            .filter_map(|m| {
                                m.name.as_ref().map(|n| {
                                    (
                                        n.clone(),
                                        anim::Rect {
                                            x: m.x,
                                            y: m.y,
                                            w: m.w,
                                            h: m.h,
                                        },
                                    )
                                })
                            })
                            .collect();
                        state.mark_anim.set(
                            &targets,
                            affine,
                            &state.anim_config,
                            std::time::Instant::now(),
                        );
                        state.marks = new_marks;
                        update_hit_scene(&state);
                        js::set_marks_snapshot(
                            serde_json::to_string(&state.marks_debug())
                                .unwrap_or_else(|_| "[]".into()),
                        );
                        tracing::info!("marks registered: {}", state.marks.len());
                        state.redraw_dirty = true;
                    }
                }
            }
        });

        // /api/input の疑似入力をJSフックへ流す (テスト・自動化用)
        while let Some(raw) = state.pending_inputs.pop_front() {
            handle_synthetic_input(&mut state, &mut js, &raw);
        }

        // Phase 2.2: レイアウトが必要ならJS (なければ内蔵グリッド) で配置する
        layout_step(&mut state, &mut js);

        // Phase 2.3: per-windowスタイル (見た目) を変化時のみJSで解決する
        style_step(&mut state, &mut js);

        // IME状態を /api/ime 用に公開する (候補ウィンドウ/グラブ/フォーカス)
        js::set_ime_status(ime::status_json(&state).to_string());
        // layer-shell面を /api/layers 用に公開する
        js::set_layers_status(layer_shell::status_json(&state));

        let Some(output) = active_output(&state) else {
            // 出力未確定: 次回dispatchで50ms待つ (sleepしない)
            idle_frames = 61;
            continue;
        };
        // 視覚変化の有無を判定し、無変化なら描画をスキップする (P2: 無駄な全面再描画の抑制)。
        // 変化検出はcommit数・ポインタ位置・ウィンドウ数・明示dirtyフラグ。
        // アニメ/フェード/長押しrepeat中は時間依存で毎フレーム描画する。
        let windows_now = state.space.elements().count();
        state.mark_anim.tick(std::time::Instant::now());
        let time_busy = state.anim.has_active()
            || state.mark_anim.has_active()
            || !state.closing.is_empty()
            || state.held_hotkey.is_some();
        let needs_redraw = state.redraw_dirty
            || state.commits != last_commits_seen
            || state.pointer_pos != last_pointer_seen
            || windows_now != last_windows_seen
            || time_busy
            || was_busy;
        // 変化領域の推定。winit のスワップチェーンは内容を保持しないため
        // 実際の描画は常に全面 clear + 全面 draw + 全面 submit のまま
        // (部分再描画はDRMバックエンド移行後)。ここでは観測用に記録する。
        {
            let structural = state.redraw_dirty
                || state.commits != last_commits_seen
                || windows_now != last_windows_seen
                || time_busy
                || was_busy;
            let pointer_moved = state.pointer_pos != last_pointer_seen;
            if structural {
                let size = backend.window_size();
                state.note_damage(true, 1, size.w as u64 * size.h as u64);
            } else if pointer_moved {
                // カーソル矩形 (32px) の移動前後を変化とみなす
                let area = 32u64 * 32 * 2;
                state.note_damage(false, 2, area);
            } else {
                state.note_damage(false, 0, 0);
            }
        }
        // 描画サスペンド中はプロトコル処理だけ回してスキップ
        if needs_redraw && std::time::Instant::now() >= render_suspended_until {
            let frame_started = std::time::Instant::now();
            match render(&mut state, &mut backend, &output) {
                Ok(()) => {
                    state.redraw_dirty = false;
                    state.record_frame(frame_started.elapsed());
                    if consecutive_render_errors > 0 {
                        tracing::info!(
                            "render recovered after {} failures",
                            consecutive_render_errors
                        );
                        consecutive_render_errors = 0;
                    }
                }
                Err(e) => {
                    consecutive_render_errors = consecutive_render_errors.saturating_add(1);
                    // 同じエラーを毎フレーム出さない (2秒に1回だけ要約)
                    if last_render_error_log.elapsed() >= Duration::from_secs(2) {
                        tracing::warn!(
                            "render failing ({} consecutive): {e:?} — protocol side keeps running",
                            consecutive_render_errors
                        );
                        last_render_error_log = std::time::Instant::now();
                    }
                    // ContextLostは復帰不能として扱い、リトライを間引く。
                    // (winitバックエンドの再作成はwinit 0.30の単一EventLoop制約で
                    //  同一プロセス内では不可能なため試みない)
                    let _context_lost = matches!(e, RenderError::ContextLost(_));
                    if consecutive_render_errors >= 10 {
                        // 恒常的失敗とみなし、リトライを2秒間隔に間引く
                        render_suspended_until = std::time::Instant::now() + Duration::from_secs(2);
                    } else {
                        // ドライバをビジーループさせないためのバックオフ
                        // (sleepせず次回描画を遅らせる)
                        render_suspended_until = std::time::Instant::now()
                            + Duration::from_millis(
                                (consecutive_render_errors.min(20) * 25) as u64,
                            );
                    }
                }
            }
        }
        // アイドル時は約20fpsまで落としてCPU/GPUを休める。
        if needs_redraw {
            idle_frames = 0;
        } else {
            idle_frames = idle_frames.saturating_add(1);
            state.frames_skipped = state.frames_skipped.saturating_add(1);
            js::set_frame_stats(state.frame_stats_json());
        }
        was_busy = time_busy;
        last_commits_seen = state.commits;
        last_pointer_seen = state.pointer_pos;
        last_windows_seen = windows_now;
        // 待機は次回ループ先頭のdispatchタイムアウトが担う (P0-5)
    }

    tracing::info!("Nexus Compositor 終了");
    Ok(())
}

#[cfg(test)]
mod keybind_tests {
    use super::{mods_match, parse_keybinds, KeyAction, KeyMods};

    fn held(logo: bool, ctrl: bool, alt: bool, shift: bool) -> KeyMods {
        KeyMods {
            logo,
            ctrl,
            alt,
            shift,
            ..KeyMods::default()
        }
    }

    #[test]
    fn parse_valid_table() {
        let v = parse_keybinds(
            r#"[{"mods":["logo"],"code":28,"action":"spawn:foot"},{"mods":["ctrl","alt"],"code":36,"action":"spawn:alacritty"}]"#,
        );
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].code, 28);
        assert!(v[0].mods.logo);
        assert!(matches!(v[0].action, KeyAction::Spawn(ref c) if c == "foot"));
    }

    #[test]
    fn parse_actions() {
        let v = parse_keybinds(
            r#"[{"mods":[],"code":1,"action":"close"},{"mods":[],"code":2,"action":"focus-next"},{"mods":[],"code":3,"action":"focus-prev"},{"mods":[],"code":4,"action":"reload"},{"mods":[],"code":5,"action":"quit"}]"#,
        );
        assert_eq!(v.len(), 5);
        assert!(matches!(v[3].action, KeyAction::Reload));
        assert!(matches!(v[4].action, KeyAction::Quit));
    }

    #[test]
    fn parse_rejects_bad_entries() {
        // 不正JSON全体
        assert!(parse_keybinds("not json").is_empty());
        // 未知mod / 未知action / 空spawn / 空emitは捨てる
        let v = parse_keybinds(
            r#"[{"mods":["win"],"code":1,"action":"close"},{"mods":[],"code":2,"action":"explode"},{"mods":[],"code":3,"action":"spawn:"},{"mods":[],"code":6,"action":"emit:"},{"mods":["super"],"code":28,"action":"spawn:foot"}]"#,
        );
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].code, 28);
    }

    #[test]
    fn parse_marks_table() {
        let v = super::parse_marks_message(
            r##"[{"x":10,"y":20,"w":100,"h":50,"border":"#00ff00","border_width":3,"name":"ws:0"},{"x":0,"y":0,"w":100,"h":100,"fill":"#00cc66","fill_alpha":0.3,"radius":12},{"x":0,"y":0,"w":5,"h":5},{"x":0,"y":0,"w":100,"h":100,"border":"bogus"}]"##,
        )
        .0;
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].name.as_deref(), Some("ws:0"));
        assert_eq!(v[0].border, Some(((0, 255, 0), 3)));
        assert!(v[0].radius.is_none());
        assert_eq!(v[1].fill, Some(((0, 204, 102), 0.3)));
        assert_eq!(v[1].radius, Some(12));
        assert!(v[1].name.is_none());
        assert!(super::parse_marks_message("not json").0.is_empty());
        // 新形式: {marks, camera} はカメラ変換付きで返る
        let (m, a) = super::parse_marks_message(
            r#"{"marks":[{"x":0,"y":0,"w":100,"h":100,"name":"tile:0"}],"camera":{"sx":0.5,"sy":0.5,"tx":10,"ty":20}}"#,
        );
        assert_eq!(m.len(), 1);
        let a = a.expect("camera affine");
        assert!((a.sx - 0.5).abs() < 1e-9 && (a.tx - 10.0).abs() < 1e-9);
    }

    #[test]
    fn parse_lock_modifiers() {
        // caps/num/altgr エイリアスを受理する
        let v = parse_keybinds(
            r#"[{"mods":["caps"],"code":1,"action":"emit:a"},{"mods":["numlock"],"code":2,"action":"emit:b"},{"mods":["altgr"],"code":3,"action":"emit:c"}]"#,
        );
        assert_eq!(v.len(), 3);
        assert!(v[0].mods.caps && !v[0].mods.num && !v[0].mods.altgr);
        assert!(v[1].mods.num);
        assert!(v[2].mods.altgr);
    }

    #[test]
    fn mods_match_includes_locks() {
        let held = KeyMods {
            ctrl: true,
            caps: true,
            ..KeyMods::default()
        };
        // 要求modは全て一致、余分は許容
        assert!(mods_match(
            &KeyMods {
                ctrl: true,
                ..KeyMods::default()
            },
            &held
        ));
        assert!(mods_match(
            &KeyMods {
                ctrl: true,
                caps: true,
                ..KeyMods::default()
            },
            &held
        ));
        // NumLock未押下なら発火しない
        assert!(!mods_match(
            &KeyMods {
                num: true,
                ..KeyMods::default()
            },
            &held
        ));
    }

    #[test]
    fn parse_repeat_flag() {
        let v = parse_keybinds(
            r#"[{"mods":[],"code":1,"action":"emit:a"},{"mods":[],"code":2,"action":"emit:b","repeat":false}]"#,
        );
        assert_eq!(v.len(), 2);
        assert!(v[0].repeat);
        assert!(!v[1].repeat);
    }

    #[test]
    fn repeatable_actions() {
        assert!(KeyAction::FocusNext.is_repeatable());
        assert!(KeyAction::FocusPrev.is_repeatable());
        assert!(KeyAction::Emit("overview".into()).is_repeatable());
        assert!(!KeyAction::Close.is_repeatable());
        assert!(!KeyAction::Spawn("foot".into()).is_repeatable());
        assert!(!KeyAction::Reload.is_repeatable());
        assert!(!KeyAction::Quit.is_repeatable());
    }

    #[test]
    fn scale_rect_about_origin() {
        use super::scale_rect_about;
        use smithay::utils::{Physical, Point, Rectangle, Size};
        let origin = Point::<i32, Physical>::from((100, 100));
        let rect = Rectangle::<i32, Physical>::new(Point::from((100, 100)), Size::from((800, 600)));
        let half = scale_rect_about(origin, rect, 0.5, 0.5);
        assert_eq!(half.loc, Point::from((100, 100)));
        assert_eq!(half.size, Size::from((400, 300)));
        let quarter = scale_rect_about(origin, rect, 0.25, 0.25);
        assert_eq!(quarter.size, Size::from((200, 150)));
        // 原点外矩形は原点方向へ寄る
        let off = Rectangle::<i32, Physical>::new(Point::from((500, 100)), Size::from((400, 600)));
        let scaled = scale_rect_about(origin, off, 0.5, 0.5);
        assert_eq!(scaled.loc, Point::from((300, 100)));
    }

    #[test]
    fn parse_window_config() {
        let cfg: super::RenderConfigJson =
            serde_json::from_str(r#"{"window":{"margin":8,"titlebar":true},"cursor":false}"#)
                .expect("parse");
        let w = cfg.window.expect("window key");
        assert_eq!(w.margin, Some(8));
        assert_eq!(w.titlebar, Some(true));
        assert_eq!(cfg.cursor, Some(false));
        // 未知キーは無視される
        let cfg: super::RenderConfigJson =
            serde_json::from_str(r#"{"window":{"unknown":1}}"#).expect("parse");
        assert!(cfg.window.unwrap().margin.is_none());
    }

    #[test]
    fn parse_emit_action() {
        let v = parse_keybinds(
            r#"[{"mods":["logo"],"code":20,"action":"emit:zoom-out"},{"mods":["logo"],"code":21,"action":"emit:zoom-in"}]"#,
        );
        assert_eq!(v.len(), 2);
        assert!(matches!(v[0].action, KeyAction::Emit(ref n) if n == "zoom-out"));
        assert!(matches!(v[1].action, KeyAction::Emit(ref n) if n == "zoom-in"));
    }

    #[test]
    fn parse_mod_aliases() {
        let v = parse_keybinds(r#"[{"mods":["super","control"],"code":1,"action":"close"}]"#);
        assert_eq!(v.len(), 1);
        assert!(v[0].mods.logo && v[0].mods.ctrl);
    }

    #[test]
    fn match_requires_all_listed_mods() {
        let req = KeyMods {
            logo: true,
            ..Default::default()
        };
        assert!(mods_match(&req, &held(true, false, false, false)));
        // 余分な同時押しは許容
        assert!(mods_match(&req, &held(true, true, false, false)));
        // 要求不足は不発
        assert!(!mods_match(&req, &held(false, true, true, false)));
        let req2 = KeyMods {
            ctrl: true,
            alt: true,
            ..Default::default()
        };
        assert!(mods_match(&req2, &held(false, true, true, false)));
        assert!(!mods_match(&req2, &held(false, true, false, false)));
        // 空要求は常に発火
        assert!(mods_match(
            &KeyMods::default(),
            &held(false, false, false, false)
        ));
    }
}

#[cfg(test)]
mod pointer_tests {
    use super::{inverse_scaled, zoom_scroll_steps};
    use smithay::utils::{Logical, Point};

    fn p(x: f64, y: f64) -> Point<f64, Logical> {
        Point::from((x, y))
    }

    #[test]
    fn zoom_scroll_wheel_is_one_step_per_notch() {
        let mut acc = 0.0;
        // 下スクロール (v120=+120) は縮小、上は拡大
        assert_eq!(zoom_scroll_steps(Some(120.0), 0.0, &mut acc), 1);
        assert_eq!(zoom_scroll_steps(Some(-120.0), 0.0, &mut acc), -1);
        // 端数は出ない (累積は変化しない)
        assert_eq!(acc, 0.0);
    }

    #[test]
    fn zoom_scroll_touchpad_accumulates() {
        let mut acc = 0.0;
        // 10pxずつ: 閾値15px未満では段数0
        assert_eq!(zoom_scroll_steps(None, 10.0, &mut acc), 0);
        // 合計20pxで1段 (端数5pxを繰り越す)
        assert_eq!(zoom_scroll_steps(None, 10.0, &mut acc), 1);
        assert!((acc - 5.0).abs() < 1e-6);
        // 逆向きは負 (拡大)
        let mut acc2 = 0.0;
        assert_eq!(zoom_scroll_steps(None, -30.0, &mut acc2), -2);
    }

    #[test]
    fn identity_when_not_zoomed() {
        // canvas==display: 表示座標がそのままバッファ座標
        assert_eq!(
            inverse_scaled(p(10.0, 20.0), (800, 600), (800, 600)),
            p(10.0, 20.0)
        );
    }

    #[test]
    fn doubles_when_display_is_half_canvas() {
        // 光学ズーム: 表示800x600はcanvas1600x1200の縮小。表示座標は2倍する
        assert_eq!(
            inverse_scaled(p(400.0, 300.0), (1600, 1200), (800, 600)),
            p(800.0, 600.0)
        );
    }

    #[test]
    fn degenerate_display_is_identity() {
        assert_eq!(inverse_scaled(p(5.0, 5.0), (0, 0), (0, 0)), p(5.0, 5.0));
    }
}

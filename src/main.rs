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

/// SIGINT/SIGTERMを捕捉し、メインループを安全に終了させる。
mod signals {
    use std::sync::atomic::{AtomicBool, Ordering};

    static INTERRUPTED: AtomicBool = AtomicBool::new(false);

    extern "C" fn handle(_sig: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
    }

    pub(crate) fn install() {
        unsafe {
            libc::signal(libc::SIGINT, handle as *const () as libc::sighandler_t);
            libc::signal(libc::SIGTERM, handle as *const () as libc::sighandler_t);
        }
    }

    pub(crate) fn interrupted() -> bool {
        INTERRUPTED.load(Ordering::Relaxed)
    }
}

mod anim;
mod backend;
#[cfg(feature = "drm")]
mod backend_drm;
mod backend_headless;
mod bridge;
mod caches;
mod config;
mod cursor;
mod effects;
mod ime;
mod ime_overlay;
mod input;
mod js;
mod keybinds;
mod layer_shell;
mod layout;
mod outputs;
mod overlay;
#[cfg(test)]
mod pixel_tests;
mod protocols;
mod render;
mod rules;
mod screencopy;
mod session;
mod session_lock;
mod stats;
mod tearing;
mod ui;
mod windows;
mod wm;
mod xwayland;

use caches::{SceneCache, TexCaches};
use config::{apply_input_capture, apply_input_policy, apply_render_config};
use input::process_winit_event;
use keybinds::{
    parse_keybinds, publish_keyboard_state, reset_applied_state, resolve_hotkey, run_key_action,
    shortcuts_inhibited,
};
use layout::{
    activate_window, active_output, deactivate_all, layout_step, raise_always_on_top,
    restore_wm_visible, style_step, toplevel_states, window_by_id,
};
use overlay::OverlayState;
use protocols::Protocols;
use render::RenderError;
use stats::{advance_frame_deadline, FrameStats};
use ui::UiEngine as _;
use windows::{window_send_close, window_title_appid, window_wl_surface, WindowRegistry};

use smithay::xwayland::X11Surface;
use smithay::{
    backend::{
        allocator::{dmabuf::Dmabuf, format::FormatSet, Buffer as AllocBuffer, Fourcc},
        renderer::{
            element::{
                memory::MemoryRenderBufferRenderElement,
                surface::WaylandSurfaceRenderElement,
                texture::{TextureBuffer, TextureRenderElement},
                AsRenderElements, Element, Kind, RenderElement, UnderlyingStorage,
            },
            gles::{GlesRenderer, GlesTexture},
            utils::{CommitCounter, DamageSet, OpaqueRegions},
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
    output::{Mode, Output, PhysicalProperties, Scale as OutputScale, Subpixel},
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
        fractional_scale::{
            with_fractional_scale, FractionalScaleHandler, FractionalScaleManagerState,
        },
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
        security_context::{
            SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
            SecurityContextState,
        },
        selection::{
            data_device::{
                set_data_device_focus, ClientDndGrabHandler, DataDeviceHandler, DataDeviceState,
                ServerDndGrabHandler,
            },
            ext_data_control::{
                DataControlHandler as ExtDataControlHandler,
                DataControlState as ExtDataControlState,
            },
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
            wlr_data_control::{DataControlHandler, DataControlState},
            SelectionHandler, SelectionSource, SelectionTarget,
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
        virtual_keyboard::VirtualKeyboardManagerState,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
        xdg_system_bell::{XdgSystemBellHandler, XdgSystemBellState},
        xdg_toplevel_icon::{XdgToplevelIconHandler, XdgToplevelIconManager},
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
};
use smithay::{
    delegate_data_control, delegate_ext_data_control, delegate_input_method_manager,
    delegate_keyboard_shortcuts_inhibit, delegate_pointer_constraints, delegate_pointer_gestures,
    delegate_security_context, delegate_session_lock, delegate_text_input_manager,
    delegate_virtual_keyboard_manager, delegate_xwayland_shell,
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
    /// 名前付きテーマカーソル。HWカーソル面へ割り当て可能。
    Cursor(TextureRenderElement<GlesTexture>),
    /// クライアントが指定したカーソル面。HWカーソル面へ割り当て可能。
    CursorSurface(WaylandSurfaceRenderElement<GlesRenderer>),
    /// 汎用テクスチャ要素 (例: シーンを焼いたオフスクリーンテクスチャ)。
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    Texture(TextureRenderElement<GlesTexture>),
    /// メモリ裏付けの要素 (名前付きカーソル)。HWカーソル面へコピー可能。
    Memory(MemoryRenderBufferRenderElement<GlesRenderer>),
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
        damage: &[Rectangle<i32, smithay::utils::Physical>],
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        let scale = Scale::from(1.0_f64);
        match self {
            Self::Surface(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::ScaledSurface(e, origin, fx, fy) => {
                let geom = scale_rect_about(*origin, e.geometry(scale), *fx, *fy);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::Cursor(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::CursorSurface(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::Texture(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::Memory(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
        }
    }
}

// DrmCompositor など汎用の描画経路から使うための Element/RenderElement 実装。
// 既存の描画は固有メソッド `draw` を使っており挙動は変わらない。
impl Element for NexusRenderElement {
    fn id(&self) -> &smithay::backend::renderer::element::Id {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.id(),
            Self::ScaledSurface(e, ..) => e.id(),
            Self::Cursor(e) | Self::Texture(e) => e.id(),
            Self::Memory(e) => e.id(),
        }
    }

    fn current_commit(&self) -> CommitCounter {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.current_commit(),
            Self::ScaledSurface(e, ..) => e.current_commit(),
            Self::Cursor(e) | Self::Texture(e) => e.current_commit(),
            Self::Memory(e) => e.current_commit(),
        }
    }

    fn src(&self) -> Rectangle<f64, smithay::utils::Buffer> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.src(),
            Self::ScaledSurface(e, ..) => e.src(),
            Self::Cursor(e) | Self::Texture(e) => e.src(),
            Self::Memory(e) => e.src(),
        }
    }

    fn transform(&self) -> Transform {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.transform(),
            Self::ScaledSurface(e, ..) => e.transform(),
            Self::Cursor(e) | Self::Texture(e) => e.transform(),
            Self::Memory(e) => e.transform(),
        }
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.geometry(scale),
            Self::ScaledSurface(e, origin, fx, fy) => {
                scale_rect_about(*origin, e.geometry(scale), *fx, *fy)
            }
            Self::Cursor(e) | Self::Texture(e) => e.geometry(scale),
            Self::Memory(e) => e.geometry(scale),
        }
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.damage_since(scale, commit),
            Self::ScaledSurface(e, ..) => e.damage_since(scale, commit),
            Self::Cursor(e) | Self::Texture(e) => e.damage_since(scale, commit),
            Self::Memory(e) => e.damage_since(scale, commit),
        }
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.opaque_regions(scale),
            Self::ScaledSurface(e, ..) => e.opaque_regions(scale),
            Self::Cursor(e) | Self::Texture(e) => e.opaque_regions(scale),
            Self::Memory(e) => e.opaque_regions(scale),
        }
    }

    fn alpha(&self) -> f32 {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.alpha(),
            Self::ScaledSurface(e, ..) => e.alpha(),
            Self::Cursor(e) | Self::Texture(e) => e.alpha(),
            Self::Memory(e) => e.alpha(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Surface(_) | Self::ScaledSurface(..) => Kind::default(),
            Self::Cursor(e) | Self::Texture(e) => e.kind(),
            Self::Memory(e) => e.kind(),
            Self::CursorSurface(_) => Kind::Cursor,
        }
    }
}

impl RenderElement<GlesRenderer> for NexusRenderElement {
    fn draw(
        &self,
        frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        src: Rectangle<f64, smithay::utils::Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        match self {
            Self::Surface(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::ScaledSurface(e, ..) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Cursor(e) | Self::Texture(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::CursorSurface(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Memory(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
        }
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.underlying_storage(renderer),
            // 光学ズーム中は要素の実geometryと一致しないため直接scanoutさせない。
            Self::ScaledSurface(..) => None,
            // テクスチャ要素はdmabuf/メモリ裏付けがなく直接scanout不可。
            Self::Cursor(_) | Self::Texture(_) => None,
            // メモリ裏付け要素 (名前付きカーソル)。HWカーソル面へコピー可能。
            Self::Memory(e) => e.underlying_storage(renderer),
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
    keyboard: Option<KeyboardJson>,
    input: Option<InputDeviceJson>,
}

/// キーボードのXKB設定とリピート。空文字は `XKB_DEFAULT_*` 環境変数へ委ねる。
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyboardConfig {
    rules: String,
    model: String,
    layout: String,
    variant: String,
    options: String,
    repeat_delay: i32,
    repeat_rate: i32,
}

impl Default for KeyboardConfig {
    fn default() -> Self {
        Self {
            rules: String::new(),
            model: String::new(),
            layout: String::new(),
            variant: String::new(),
            options: String::new(),
            repeat_delay: 200,
            repeat_rate: 25,
        }
    }
}

impl KeyboardConfig {
    /// `NEXUS_XKB_*` / `NEXUS_KEY_REPEAT_*` から起動時設定を作る。
    /// 未設定なら空文字のまま (xkbcommonが `XKB_DEFAULT_*` を使う)。
    fn from_env() -> Self {
        let env = |key: &str| std::env::var(key).ok().filter(|s| !s.is_empty());
        let number = |key: &str, default: i32| {
            env(key)
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(default)
        };
        Self {
            rules: env("NEXUS_XKB_RULES").unwrap_or_default(),
            model: env("NEXUS_XKB_MODEL").unwrap_or_default(),
            layout: env("NEXUS_XKB_LAYOUT").unwrap_or_default(),
            variant: env("NEXUS_XKB_VARIANT").unwrap_or_default(),
            options: env("NEXUS_XKB_OPTIONS").unwrap_or_default(),
            repeat_delay: number("NEXUS_KEY_REPEAT_DELAY", 200).clamp(1, 2000),
            repeat_rate: number("NEXUS_KEY_REPEAT_RATE", 25).clamp(1, 200),
        }
    }

    fn to_xkb(&self) -> XkbConfig<'_> {
        XkbConfig {
            rules: &self.rules,
            model: &self.model,
            layout: &self.layout,
            variant: &self.variant,
            options: (!self.options.is_empty()).then(|| self.options.clone()),
        }
    }
}

/// `Nexus.configure({keyboard})` が受け付けるJSON。省略キーは現状維持。
#[derive(Debug, Default, serde::Deserialize)]
struct KeyboardJson {
    rules: Option<String>,
    model: Option<String>,
    layout: Option<String>,
    variant: Option<String>,
    options: Option<String>,
    #[serde(rename = "repeatDelay")]
    repeat_delay: Option<i32>,
    #[serde(rename = "repeatRate")]
    repeat_rate: Option<i32>,
}

/// libinputデバイス設定 (DRMのみ)。未設定キーはデバイス既定のまま。
#[derive(Debug, Clone, PartialEq, Default)]
struct InputDeviceConfig {
    tap_to_click: Option<bool>,
    tap_drag: Option<bool>,
    tap_drag_lock: Option<bool>,
    natural_scroll: Option<bool>,
    accel_speed: Option<f64>,
    accel_profile: Option<AccelProfileKind>,
    left_handed: Option<bool>,
    middle_emulation: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccelProfileKind {
    Adaptive,
    Flat,
}

impl AccelProfileKind {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "adaptive" => Some(Self::Adaptive),
            "flat" => Some(Self::Flat),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Adaptive => "adaptive",
            Self::Flat => "flat",
        }
    }
}

/// `Nexus.configure({input})` が受け付けるlibinputデバイス設定。
#[derive(Debug, Default, serde::Deserialize)]
struct InputDeviceJson {
    #[serde(rename = "tapToClick")]
    tap_to_click: Option<bool>,
    #[serde(rename = "tapDrag")]
    tap_drag: Option<bool>,
    #[serde(rename = "tapDragLock")]
    tap_drag_lock: Option<bool>,
    #[serde(rename = "naturalScroll")]
    natural_scroll: Option<bool>,
    #[serde(rename = "accelSpeed")]
    accel_speed: Option<f64>,
    #[serde(rename = "accelProfile")]
    accel_profile: Option<String>,
    #[serde(rename = "leftHanded")]
    left_handed: Option<bool>,
    #[serde(rename = "middleEmulation")]
    middle_emulation: Option<bool>,
}

/// 内蔵 (Rustフォールバック) レイアウトのプリセット。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum LayoutPreset {
    #[default]
    Grid,
    Columns,
    Rows,
    Master,
}

impl LayoutPreset {
    fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "grid" => Some(Self::Grid),
            "columns" | "column" => Some(Self::Columns),
            "rows" | "row" => Some(Self::Rows),
            "master" | "master-stack" => Some(Self::Master),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::Columns => "columns",
            Self::Rows => "rows",
            Self::Master => "master",
        }
    }
}

/// 配置ポリシー (内蔵グリッド用。JS主導レイアウトは自前で解釈する)。
#[derive(Debug, Clone, Copy)]
struct LayoutPolicy {
    gap: i32,
    margin: i32,
    preset: LayoutPreset,
}

impl Default for LayoutPolicy {
    fn default() -> Self {
        Self {
            gap: 8,
            margin: 0,
            preset: LayoutPreset::Grid,
        }
    }
}

#[derive(Debug, Default, serde::Deserialize)]
struct LayoutPolicyJson {
    gap: Option<i32>,
    margin: Option<i32>,
    preset: Option<String>,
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
    /// フロート窓のリサイズを開始するボタン (既定 BTN_RIGHT=0x111)。
    resize_button: u32,
    /// リサイズに必要な修飾キー。
    resize_ctrl: bool,
    resize_alt: bool,
    resize_shift: bool,
    resize_logo: bool,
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
            resize_button: 0x111, // BTN_RIGHT
            resize_ctrl: true,
            resize_alt: true,
            resize_shift: false,
            resize_logo: false,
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

    /// この押下がフロート窓のリサイズ開始条件か。
    fn is_resize_start(&self, mods: &KeyMods, button: u32) -> bool {
        button == self.resize_button
            && (!self.resize_logo || mods.logo)
            && (!self.resize_ctrl || mods.ctrl)
            && (!self.resize_alt || mods.alt)
            && (!self.resize_shift || mods.shift)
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
    #[serde(rename = "resizeButton")]
    resize_button: Option<serde_json::Value>,
    #[serde(rename = "resizeMods")]
    resize_mods: Option<Vec<String>>,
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
    /// true なら名前付きでも押下を消費せずクライアントへ転送する (窓を覆う
    /// 装飾マーク用。Atlasのタイル枠など)。
    passthrough: bool,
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
    #[serde(default)]
    passthrough: bool,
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
            passthrough: m.passthrough,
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
    /// プロトコルグローバルと関連状態
    protocols: Protocols,
    /// rendererがimport可能なdmabufフォーマット (起動時に設定)。
    dmabuf_formats: FormatSet,
    /// コピー待ちの screencopy フレーム。
    screencopy_frames: Vec<screencopy::PendingFrame>,
    /// ロック画面の状態 (ロック中はロック面のみ描画する)。
    session_lock: session_lock::LockState,
    /// idle-inhibit中のsurface
    inhibitors: std::collections::HashSet<WlSurface>,
    seat: Seat<NexusState>,
    pointer: PointerHandle<NexusState>,
    /// winitのボタンイベントは座標を持たないため、直近のmotion位置を保持
    pointer_pos: Point<f64, Logical>,
    /// click-to-focusやSuper+J/Kで操作対象にするウィンドウ
    active_window: Option<Window>,
    /// Ctrl+Alt+左ドラッグ中の窓移動 (タイルスナップ)
    drag: Option<DragMove>,
    /// Ctrl+Alt+右ドラッグ中のフロート窓リサイズ
    resize: Option<ResizeMove>,
    /// JS宣言的キーバインド表 (空ならRust内蔵既定を使う)
    keybinds: Vec<Keybind>,
    /// DRMバックエンドのlibseatセッション (VT切替用)
    #[cfg(feature = "drm")]
    pub(crate) drm_session: Option<smithay::backend::session::libseat::LibSeatSession>,
    /// ウィンドウ台帳 (surface→ID/サイズ/状態、隠蔽・破棄フェード)
    windows: WindowRegistry,
    /// trueなら次回pump後にレイアウト再計算する
    layout_dirty: bool,
    /// JS/HTTPからの変更要求を適用した回数 (単調増加。適用完了待ちに使う)
    applied_seq: u64,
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
    /// フレーム統計・damage推定 (診断用)
    stats: FrameStats,
    /// 描画テクスチャキャッシュ (タイトル/方眼/Marks縁/screencopy)
    tex: TexCaches,
    /// ポインタ移動のみのフレームで使い回すシーン要素キャッシュ
    scene: SceneCache,
    /// 内蔵HTMLオーバーレイのレンダラ (Blitz)
    ui_engine: ui::blitz::BlitzEngine,
    /// オーバーレイ用のプロセス内 text-input-v3 クライアント (外部IME連携)
    ime_overlay: Option<ime_overlay::ImeOverlay>,
    /// オーバーレイIMEを有効化済みか (text-input フォーカスを奪っているか)
    overlay_ime_active: bool,
    /// オーバーレイHTMLの状態・テクスチャ
    overlay: OverlayState,
    /// 何らかの視覚変化があり次フレームの描画が必要 (P2: 無変化時は描画スキップ)
    redraw_dirty: bool,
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
    /// 窓装飾設定 (`Nexus.configure({window})`)
    window_config: WindowConfig,
    /// 入力ポリシー (`Nexus.setInputPolicy`)
    input_policy: InputPolicy,
    /// ネイティブ窓管理 (フロート/最小化/常に前面/WS)
    wm: wm::WmState,
    /// 宣言的ウィンドウルール (`Nexus.setWindowRules`)
    window_rules: Vec<rules::WindowRule>,
    /// セッション復元ルール (ユーザー設定ルールより先に適用)
    session_rules: Vec<rules::WindowRule>,
    /// セッション保存が必要か (窓の増減・メタデータ変化で立てる)
    session_dirty: bool,
    /// 生入力の購読/グラブ (`Nexus.setInputCapture`)
    input_capture: InputCapture,
    /// キーボードのXKB設定 (`Nexus.configure({keyboard})`)
    keyboard_config: KeyboardConfig,
    /// libinputデバイス設定 (`Nexus.configure({input})`。DRMのみ反映)
    input_device_config: InputDeviceConfig,
    /// 設定適用済みのlibinputデバイス (DRMのみ)
    #[cfg(feature = "drm")]
    input_devices: Vec<smithay::reexports::input::Device>,
    /// `/api/input` の疑似入力キュー (テスト・自動化用)
    pending_inputs: std::collections::VecDeque<String>,
    /// per-windowスタイルを再解決すべきか (焦点/タイトル/レイアウト変化で立てる)
    style_dirty: bool,
    /// 画面注釈/ホットスポット (`Nexus.setMarks`)
    marks: Vec<Mark>,
    /// 方眼グリッド設定 (`Nexus.configure({grid})`)
    grid_config: GridConfig,
    running: Arc<AtomicBool>,
    /// 出力リフレッシュレート (Hz)。frame pacingとresize時のmode更新に使う。
    refresh_hz: i32,
    #[allow(dead_code)]
    socket_name: OsString,
    /// 実行中XWaylandの情報 (DISPLAY/XAUTHORITY を子プロセスへ渡す)。
    xwayland: Option<xwayland::XWaylandInfo>,
    /// 起動したクライアント。終了したものを毎ループ回収する (ゾンビ防止)。
    children: Vec<std::process::Child>,
}

/// ルール/モーダル用の既定フロート矩形。現在サイズが分かれば尊重し、
/// 無ければ利用可能領域の60%で中央配置する。
fn default_float_rect(state: &NexusState, size: (i32, i32)) -> wm::FloatRect {
    let (ux, uy, uw, uh) = active_output(state)
        .map(|o| {
            let u = layer_shell::usable_area(&o);
            (u.loc.x, u.loc.y, u.size.w.max(1), u.size.h.max(1))
        })
        .unwrap_or((0, 0, 1280, 800));
    let w = if size.0 > 0 {
        size.0.min(uw)
    } else {
        (uw * 3 / 5).max(320).min(uw)
    };
    let h = if size.1 > 0 {
        size.1.min(uh)
    } else {
        (uh * 3 / 5).max(200).min(uh)
    };
    wm::FloatRect {
        x: ux + (uw - w) / 2,
        y: uy + (uh - h) / 2,
        w: w.max(1),
        h: h.max(1),
    }
}

impl NexusState {
    /// surfaceのtitle/app_idを読む (xdg-shellコミット済み状態)。
    pub(crate) fn surface_title_appid(surface: &WlSurface) -> (String, String) {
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

    /// surfaceを所有するWaylandクライアントのpid (取得失敗時0)。
    fn surface_pid(&self, surface: &WlSurface) -> i32 {
        self.display_handle
            .get_client(surface.id())
            .ok()
            .and_then(|c| c.get_credentials(&self.display_handle).ok())
            .map(|cred| cred.pid)
            .unwrap_or(0)
    }

    /// `/proc/{pid}/cmdline` をNUL分割したargv。取得できなければ `cmd` を単一要素。
    fn argv_for_pid(pid: i32, cmd: &str) -> Vec<String> {
        if pid > 0 {
            if let Ok(bytes) = std::fs::read(format!("/proc/{pid}/cmdline")) {
                let argv: Vec<String> = bytes
                    .split(|b| *b == 0)
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| std::str::from_utf8(s).ok().map(str::to_string))
                    .collect();
                if !argv.is_empty() {
                    return argv;
                }
            }
        }
        if cmd.is_empty() {
            Vec::new()
        } else {
            vec![cmd.to_string()]
        }
    }

    /// セッション復元用の起動argv (Waylandクライアント)。
    fn surface_argv(&self, surface: &WlSurface, cmd: &str) -> Vec<String> {
        Self::argv_for_pid(self.surface_pid(surface), cmd)
    }

    /// pidから実行ファイル名を得る (X11クライアントのcmd用)。
    fn cmd_for_pid(pid: i32) -> String {
        if pid <= 0 {
            return String::new();
        }
        if let Ok(exe) = std::fs::read_link(format!("/proc/{pid}/exe")) {
            if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
                return name.to_string();
            }
        }
        String::new()
    }

    /// X11ウィンドウIDから (Window, wl_surface) を解決する。
    pub(crate) fn x11_find_window(&self, x11_id: u32) -> Option<(Window, WlSurface)> {
        self.space
            .elements()
            .find(|w| {
                w.x11_surface()
                    .map(|x| x.window_id() == x11_id)
                    .unwrap_or(false)
            })
            .and_then(|w| window_wl_surface(w).map(|s| (w.clone(), s)))
    }

    /// X11ウィンドウを台帳へ登録し、IDを返す (既登録なら既存ID)。
    /// wl_surfaceがまだ関連付いていない場合はNone (surface_associatedで再試行)。
    pub(crate) fn register_x11_window(&mut self, win: &Window, x11: &X11Surface) -> Option<u32> {
        let surface = window_wl_surface(win)?;
        if let Some(&id) = self.windows.window_ids.get(&surface) {
            return Some(id);
        }
        let id = self.windows.next_window_id;
        self.windows.next_window_id += 1;
        self.windows.window_ids.insert(surface.clone(), id);
        let (title, app_id) = window_title_appid(win);
        // _NET_WM_PID が未設定でもXRes経由で取得を試みる。
        let pid = x11
            .pid()
            .map(|p| p as i32)
            .or_else(|| x11.get_client_pid().ok().map(|p| p as i32))
            .unwrap_or(0);
        let cmd = Self::cmd_for_pid(pid);
        self.windows
            .window_procs
            .insert(surface.clone(), (pid, cmd.clone()));
        self.windows
            .window_argv
            .insert(surface.clone(), Self::argv_for_pid(pid, &cmd));
        let handle = self
            .protocols
            .foreign_toplevel_state
            .new_toplevel::<NexusState>(&title, &app_id);
        self.protocols.foreign_handles.insert(id, handle);
        js::emit_window_opened(id, &title, &app_id, pid, &cmd);
        self.session_dirty = true;
        self.layout_dirty = true;
        self.redraw_dirty = true;
        tracing::info!("xwayland: window id={id} registered ({app_id})");
        Some(id)
    }

    /// X11ウィンドウを台帳から外し、spaceから取り除く。
    pub(crate) fn unregister_x11_window(&mut self, x11_id: u32) {
        let Some((win, surface)) = self.x11_find_window(x11_id) else {
            // 未登録の override-redirect 等は space からのみ外す
            let orphan = self
                .space
                .elements()
                .find(|w| {
                    w.x11_surface()
                        .map(|x| x.window_id() == x11_id)
                        .unwrap_or(false)
                })
                .cloned();
            if let Some(w) = orphan {
                self.space.unmap_elem(&w);
                self.redraw_dirty = true;
            }
            return;
        };
        if let Some(id) = self.windows.window_ids.remove(&surface) {
            self.windows.hidden_windows.remove(&id);
            self.windows.hidden_by_wm.remove(&id);
            self.windows.window_styles.remove(&id);
            self.anim.remove(id);
            self.wm.forget(id);
            if let Some(handle) = self.protocols.foreign_handles.remove(&id) {
                self.protocols
                    .foreign_toplevel_state
                    .remove_toplevel(&handle);
            }
            js::emit_window_closed(id);
            self.session_dirty = true;
        }
        self.windows.window_sizes.remove(&surface);
        self.windows.window_display.remove(&surface);
        self.windows.window_procs.remove(&surface);
        self.windows.window_argv.remove(&surface);
        self.windows.window_states.remove(&surface);
        if self.active_window.as_ref() == Some(&win) {
            self.active_window = None;
            set_keyboard_focus(self, None);
        }
        self.space.unmap_elem(&win);
        self.layout_dirty = true;
        self.redraw_dirty = true;
        tracing::info!("xwayland: window xid={x11_id} removed");
    }

    /// surfaceの所有クライアントのpidと実行コマンド名を返す。
    /// 取得失敗時 (既に死んだ等) は (0, "")。同一マシン前提 (/proc読み)。
    fn surface_pid_cmd(&self, surface: &WlSurface) -> (i32, String) {
        let pid = self.surface_pid(surface);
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

    /// 現在のメタデータでウィンドウルールを評価し、未変更の窓へ適用する。
    /// title/app_idはmap直後は空のことがあるため、更新時にも呼ぶ。
    fn apply_window_rules(&mut self, surface: &WlSurface) {
        let Some(&id) = self.windows.window_ids.get(surface) else {
            return;
        };
        if self.wm.is_user_touched(id) {
            return;
        }
        let (title, app_id) = Self::surface_title_appid(surface);
        let cmd = self
            .windows
            .window_procs
            .get(surface)
            .map(|(_, c)| c.clone())
            .unwrap_or_default();
        let size = self
            .windows
            .window_sizes
            .get(surface)
            .copied()
            .unwrap_or((0, 0));
        let default = default_float_rect(self, size);
        let mut flags = self.wm.get(id);
        let mut matched = false;
        for rule in self.session_rules.iter().chain(self.window_rules.iter()) {
            if rule.matches(&app_id, &title, &cmd) {
                rule.apply(&mut flags, default);
                matched = true;
            }
        }
        if matched {
            self.wm.set_rule_flags(id, flags);
            restore_wm_visible(self);
            self.layout_dirty = true;
            self.redraw_dirty = true;
            self.session_dirty = true;
        }
    }

    /// ルール変更時に既存窓へ再評価する。
    fn apply_window_rules_to_all(&mut self) {
        let surfaces: Vec<WlSurface> = self.windows.window_ids.keys().cloned().collect();
        for surface in surfaces {
            self.apply_window_rules(&surface);
        }
    }

    /// モーダルダイアログを自動でフロート表示する。
    fn auto_float_modal(&mut self, surface: &WlSurface) {
        let Some(&id) = self.windows.window_ids.get(surface) else {
            return;
        };
        if self.wm.is_user_touched(id) {
            return;
        }
        let mut flags = self.wm.get(id);
        if flags.floating.is_some() {
            return;
        }
        let size = self
            .windows
            .window_sizes
            .get(surface)
            .copied()
            .unwrap_or((0, 0));
        flags.floating = Some(default_float_rect(self, size));
        self.wm.set_rule_flags(id, flags);
        restore_wm_visible(self);
        self.layout_dirty = true;
        self.redraw_dirty = true;
        self.session_dirty = true;
        tracing::info!("dialog: auto-float id={id}");
    }

    /// foreign-toplevel-listにtitle/app_idの最新値を反映する。
    fn sync_foreign_info(&mut self, surface: &ToplevelSurface) {
        let (title, app_id) = Self::surface_title_appid(surface.wl_surface());
        let wid = self.windows.window_ids.get(surface.wl_surface()).copied();
        if let Some(handle) = wid.and_then(|id| self.protocols.foreign_handles.get(&id)) {
            handle.send_title(&title);
            handle.send_app_id(&app_id);
        }
        // JS側にも更新通知 (title/app_idが確定するのは大抵このタイミング)
        if let Some(wid) = wid {
            self.apply_window_rules(surface.wl_surface());
            let (max, full) = toplevel_states(surface);
            js::emit_window_updated(wid, &title, &app_id, max, full);
            self.session_dirty = true;
        }
    }

    /// 出力一覧をJS/HTTPブリッジ用に収集する (マルチ出力足場)。
    fn output_infos(&self) -> Vec<js::OutputInfo> {
        crate::outputs::infos(self)
    }

    /// XWaylandの状態を `/api/xwayland` 用JSONへ。外部ランチャーが
    /// DISPLAY/XAUTHORITY を再利用できるように公開する。
    pub(crate) fn xwayland_status_json(&self) -> String {
        match &self.xwayland {
            Some(x) => serde_json::json!({
                "running": true,
                "display": x.display,
                "displayString": x.display_string(),
                "xauthority": x.xauthority.as_ref().map(|p| p.display().to_string()),
            })
            .to_string(),
            None => r#"{"running":false}"#.to_string(),
        }
    }

    /// closing中 (破棄フェードアウト中) かを判定する。
    fn is_closing(&self, surface: &WlSurface) -> bool {
        self.windows.closing.iter().any(|c| &c.surface == surface)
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

    fn new(
        mut display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, NexusState>,
    ) -> Self {
        // オーバーレイの外部IME連携用に、プロセス内 text-input-v3 クライアントを
        // 起動する (socketpair を自分自身の Display へ接続)。
        let (ime_client_id, ime_overlay) = {
            let mut id = None;
            let mut ov = None;
            match std::os::unix::net::UnixStream::pair() {
                Ok((server_end, client_end)) => {
                    let client = Arc::new(ClientState {
                        compositor_state: CompositorClientState::default(),
                        security_context: None,
                    });
                    match display_handle.insert_client(server_end, client) {
                        Ok(c) => {
                            id = Some(c.id());
                            ov = ime_overlay::ImeOverlay::new(client_end);
                        }
                        Err(e) => tracing::warn!("overlay IME: insert_client failed: {e}"),
                    }
                }
                Err(e) => tracing::warn!("overlay IME: socketpair failed: {e}"),
            }
            (id, ov)
        };

        let mut seat_state = SeatState::new();
        // new_wl_seat = Seat作成 + wl_seatグローバル広告 (new_seatだけだとglobalが出ない)
        let mut seat = seat_state.new_wl_seat(&display_handle, "nexus-seat-0");
        // キーボード初期化失敗でもコンポジタを落とさない (入力のみ退化)
        let keyboard_config = KeyboardConfig::from_env();
        let _keyboard = match seat.add_keyboard(
            keyboard_config.to_xkb(),
            keyboard_config.repeat_delay,
            keyboard_config.repeat_rate,
        ) {
            Ok(k) => Some(k),
            Err(e) => {
                tracing::error!("keyboard init failed; keyboard input disabled: {e}");
                None
            }
        };
        let pointer = seat.add_pointer();
        // タッチ対応 (winitからのtouchイベントをクライアントへ転送する)。
        let _touch = seat.add_touch();

        let idle_notifier_state = IdleNotifierState::new(&display_handle, loop_handle.clone());
        let primary_selection_state = PrimarySelectionState::new::<Self>(&display_handle);
        // data-control はクリップボードを非フォーカスで読めるため、
        // `NEXUS_DATA_CONTROL_CLIENTS` 指定時は実行ファイル名で制限する。
        let data_control_state = DataControlState::new::<Self, _>(
            &display_handle,
            Some(&primary_selection_state),
            optional_client_filter("NEXUS_DATA_CONTROL_CLIENTS", display_handle.clone()),
        );
        // ext-data-control-v1 (wlr-data-control-v1の後継)
        let ext_data_control_state = ExtDataControlState::new::<Self, _>(
            &display_handle,
            Some(&primary_selection_state),
            optional_client_filter("NEXUS_DATA_CONTROL_CLIENTS", display_handle.clone()),
        );

        // 外部IMEを許すクライアントの許可リスト (input-method/virtual-keyboard)。
        let ime_allowed = allowed_ime_clients();
        let protocols = Protocols {
            compositor_state: CompositorState::new::<Self>(&display_handle),
            xdg_shell_state: XdgShellState::new::<Self>(&display_handle),
            xdg_decoration_state: XdgDecorationState::new::<Self>(&display_handle),
            shm_state: ShmState::new::<Self>(&display_handle, vec![]),
            dmabuf_state: DmabufState::new(),
            dmabuf_global: None,
            popups: PopupManager::default(),
            text_input_state: TextInputManagerState::new::<Self>(&display_handle),
            input_method_state: InputMethodManagerState::new::<Self, _>(
                &display_handle,
                ime_global_filter(display_handle.clone(), ime_allowed.clone()),
            ),
            virtual_keyboard_state: VirtualKeyboardManagerState::new::<Self, _>(
                &display_handle,
                ime_global_filter(display_handle.clone(), ime_allowed.clone()),
            ),
            input_popups: HashMap::new(),
            ime_client_id,
            ime_surface: None,
            layer_shell_state: WlrLayerShellState::new::<Self>(&display_handle),
            fractional_scale_state: FractionalScaleManagerState::new::<Self>(&display_handle),
            viewporter_state: ViewporterState::new::<Self>(&display_handle),
            activation_state: XdgActivationState::new::<Self>(&display_handle),
            xdg_foreign_state: XdgForeignState::new::<Self>(&display_handle),
            primary_selection_state,
            data_control_state,
            ext_data_control_state,
            tearing_state: tearing::TearingControlState::new(&display_handle),
            screencopy_state: screencopy::ScreencopyState::new(&display_handle),
            // 任意クライアントがロック画面を出せる (DoS/フィッシング)。
            // `NEXUS_SESSION_LOCK_CLIENTS` 指定時は実行ファイル名で制限する。
            session_lock_state: SessionLockManagerState::new::<Self, _>(
                &display_handle,
                optional_client_filter("NEXUS_SESSION_LOCK_CLIENTS", display_handle.clone()),
            ),
            security_context_state: SecurityContextState::new::<Self, _>(
                &display_handle,
                |client| {
                    // セキュリティコンテキスト内のクライアントにはこのグローバルを見せない。
                    client
                        .get_data::<ClientState>()
                        .map(|d| d.security_context.is_none())
                        .unwrap_or(true)
                },
            ),
            single_pixel_state: SinglePixelBufferState::new::<Self>(&display_handle),
            toplevel_icon_manager: XdgToplevelIconManager::new::<Self>(&display_handle),
            system_bell_state: XdgSystemBellState::new::<Self>(&display_handle),
            presentation_state: PresentationState::new::<Self>(
                &display_handle,
                libc::CLOCK_MONOTONIC as u32,
            ),
            relative_pointer_state: RelativePointerManagerState::new::<Self>(&display_handle),
            pointer_gestures_state: PointerGesturesState::new::<Self>(&display_handle),
            pointer_constraints_state: PointerConstraintsState::new::<Self>(&display_handle),
            keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState::new::<Self>(
                &display_handle,
            ),
            idle_inhibit_state: IdleInhibitManagerState::new::<Self>(&display_handle),
            idle_notifier_state,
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
            xwayland_shell_state: XWaylandShellState::new::<Self>(&display_handle),
            xwm: None,
        };
        let windows = WindowRegistry {
            next_window_id: 1,
            window_ids: HashMap::new(),
            window_sizes: HashMap::new(),
            window_display: HashMap::new(),
            window_procs: HashMap::new(),
            window_argv: HashMap::new(),
            hidden_windows: HashMap::new(),
            hidden_by_wm: std::collections::HashSet::new(),
            window_styles: HashMap::new(),
            closing: Vec::new(),
            window_states: HashMap::new(),
        };
        Self {
            display_handle: display_handle.clone(),
            space: Space::default(),
            loop_handle,
            clock: Clock::new(),
            protocols,
            dmabuf_formats: FormatSet::default(),
            screencopy_frames: Vec::new(),
            session_lock: session_lock::LockState::default(),
            inhibitors: std::collections::HashSet::new(),
            seat,
            pointer,
            pointer_pos: Point::from((0.0, 0.0)),
            active_window: None,
            drag: None,
            resize: None,
            keybinds: Vec::new(),
            #[cfg(feature = "drm")]
            drm_session: None,
            windows,
            layout_dirty: true,
            applied_seq: 0,
            held_hotkey: None,
            zoom_scroll_accum: 0.0,
            cursor_status: CursorImageStatus::default_named(),
            render_flags: RenderFlags::enabled(),
            cursor_theme: cursor::CursorThemeCache::new(),
            stats: FrameStats {
                damage_full: true,
                damage_rects: 1,
                ..Default::default()
            },
            tex: TexCaches::default(),
            scene: SceneCache::default(),
            ui_engine: ui::blitz::BlitzEngine::new(),
            ime_overlay,
            overlay_ime_active: false,
            overlay: OverlayState {
                dirty: true,
                ..Default::default()
            },
            redraw_dirty: true,
            anim: anim::AnimManager::new(),
            anim_config: anim::AnimConfig::default(),
            mark_anim: anim::RectAnim::new(),
            effects: effects::EffectsCache::new(),
            effects_config: effects::EffectsConfig::default(),
            layout_policy: LayoutPolicy::default(),
            window_config: WindowConfig::default(),
            input_policy: InputPolicy::default(),
            wm: wm::WmState::default(),
            window_rules: Vec::new(),
            session_rules: Vec::new(),
            session_dirty: false,
            input_capture: InputCapture::default(),
            keyboard_config,
            input_device_config: InputDeviceConfig::default(),
            #[cfg(feature = "drm")]
            input_devices: Vec::new(),
            pending_inputs: std::collections::VecDeque::new(),
            style_dirty: true,
            marks: Vec::new(),
            grid_config: GridConfig::default(),
            running: Arc::new(AtomicBool::new(true)),
            refresh_hz: 60,
            socket_name: OsString::new(),
            xwayland: None,
            children: Vec::new(),
        }
    }

    /// オーバーレイ入力欄の外部IME (変換) を有効/無効にする。
    ///
    /// 有効時はサーバ側の text-input フォーカスをダミー surface へ向け、
    /// クライアント側で `enable` を送る。無効時はキーボードフォーカスの面へ戻す。
    pub(crate) fn set_overlay_ime_active(&mut self, active: bool) {
        let (rect, surrounding) = if active {
            (
                self.ui_engine.caret_rect(),
                self.ui_engine.surrounding_text(),
            )
        } else {
            (None, None)
        };
        if let Some(ime) = self.ime_overlay.as_mut() {
            ime.set_active(active, rect, surrounding);
        }
        // サーバ側 text-input フォーカスの付け替えは状態が変化した時だけ行う
        // (無関係なクリックでアプリの text-input フォーカスを乱さないため)。
        let changed = active != self.overlay_ime_active;
        self.overlay_ime_active = active;
        if !changed {
            return;
        }
        tracing::debug!(
            "overlay IME: set_active={active} (surface={})",
            self.protocols.ime_surface.is_some()
        );
        use smithay::wayland::text_input::TextInputSeat;
        let surface = self.protocols.ime_surface.clone();
        let kb_focus = self.seat.get_keyboard().and_then(|kb| kb.current_focus());
        let ti = self.seat.text_input();
        if active {
            if let Some(s) = surface {
                ti.set_focus(Some(s));
                ti.enter();
            }
        } else {
            ti.set_focus(kb_focus);
            ti.enter();
        }
    }

    /// オーバーレイIMEが有効なとき、カーソル矩形の変化をIMEへ再送する。
    /// (入力・変換の進行で候補ウィンドウ位置を追従させる)
    pub(crate) fn refresh_overlay_ime_cursor(&mut self) {
        if !self.overlay_ime_active {
            return;
        }
        let rect = self.ui_engine.caret_rect();
        let surrounding = self.ui_engine.surrounding_text();
        if let Some(ime) = self.ime_overlay.as_mut() {
            ime.update_cursor(rect);
            ime.update_surrounding(surrounding);
        }
    }

    /// 終了した子プロセスを回収する (waitせずに放置するとゾンビになる)。
    /// メインループから定期的に呼ぶ。Xwaylandはsmithay側が管理するため対象外。
    pub(crate) fn reap_children(&mut self) {
        self.children.retain_mut(|child| match child.try_wait() {
            Ok(Some(_)) => false,
            Ok(None) => true,
            Err(_) => false,
        });
    }
}

// --- Wayland handlers ---

pub(crate) struct ClientState {
    pub(crate) compositor_state: CompositorClientState,
    /// セキュリティコンテキスト経由で接続した場合のメタデータ。
    #[allow(dead_code)]
    pub(crate) security_context: Option<SecurityContext>,
}
impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}

impl CompositorHandler for NexusState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.protocols.compositor_state
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        // オーバーレイIME用のダミー surface を捕捉する (text-input フォーカスに使う)。
        if let Some(id) = self.protocols.ime_client_id.as_ref() {
            if surface.client().map(|c| c.id()).as_ref() == Some(id) {
                tracing::debug!("overlay IME: captured dummy surface");
                self.protocols.ime_surface = Some(surface.clone());
            }
        }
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
        self.protocols.popups.commit(surface);
        // IME候補ウィンドウの再描画と、消えた候補の掃除。
        if self.protocols.input_popups.contains_key(surface) {
            self.redraw_dirty = true;
        }
        if !self.protocols.input_popups.is_empty() {
            self.protocols.input_popups.retain(|_, p| p.alive());
        }
        // レイヤー面: クライアントのanchor/size/exclusive_zone反映後に再配置する。
        layer_shell::on_commit(self, surface);
        self.stats.commits += 1;
    }
}

impl BufferHandler for NexusState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl DmabufHandler for NexusState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.protocols.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        // 実際のimportは描画時に遅延するが、広告していないフォーマットは
        // ここで拒否する (成功扱いにすると描画時に不可解な失敗になる)。
        let format = dmabuf.format();
        if !self.dmabuf_formats.contains(&format) {
            tracing::warn!("dmabuf import rejected: unsupported format {format:?}");
            notifier.failed();
            return;
        }
        if notifier.successful::<NexusState>().is_err() {
            tracing::warn!("dmabuf import notify failed (client gone?)");
        }
    }
}

impl ShmHandler for NexusState {
    fn shm_state(&self) -> &ShmState {
        &self.protocols.shm_state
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
        &mut self.protocols.xdg_shell_state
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
        self.overlay.dirty = true;
        // JSブリッジに通知するためIDを採番
        let wid = self.windows.next_window_id;
        self.windows.next_window_id += 1;
        self.windows
            .window_ids
            .insert(surface.wl_surface().clone(), wid);
        let (title, app_id) = Self::surface_title_appid(surface.wl_surface());
        let (pid, cmd) = self.surface_pid_cmd(surface.wl_surface());
        self.windows
            .window_procs
            .insert(surface.wl_surface().clone(), (pid, cmd.clone()));
        self.windows.window_argv.insert(
            surface.wl_surface().clone(),
            self.surface_argv(surface.wl_surface(), &cmd),
        );
        self.session_dirty = true;
        self.apply_window_rules(surface.wl_surface());
        js::emit_window_opened(wid, &title, &app_id, pid, &cmd);
        // タスクバー等のためのforeign-toplevel登録
        // (title/app_idは設定後にapp_id_changed/title_changed経由で反映)
        let handle = self
            .protocols
            .foreign_toplevel_state
            .new_toplevel::<NexusState>("", "");
        self.protocols.foreign_handles.insert(wid, handle);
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
        if let Err(e) = self.protocols.popups.track_popup(PopupKind::Xdg(surface)) {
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
        if let Err(e) = self.protocols.popups.grab_popup(root, kind, &seat, serial) {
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
        let wid = self.windows.window_ids.remove(&dead);
        if let Some(wid) = wid {
            js::emit_window_closed(wid);
            self.anim.remove(wid);
            self.windows.hidden_windows.remove(&wid);
            self.windows.hidden_by_wm.remove(&wid);
            self.windows.window_styles.remove(&wid);
            self.wm.forget(wid);
            if let Some(handle) = self.protocols.foreign_handles.remove(&wid) {
                self.protocols
                    .foreign_toplevel_state
                    .remove_toplevel(&handle);
            }
        }
        self.windows.window_sizes.remove(&dead);
        self.windows.window_display.remove(&dead);
        self.windows.window_procs.remove(&dead);
        self.windows.window_argv.remove(&dead);
        self.windows.window_states.remove(&dead);
        self.session_dirty = true;
        // ドラッグ/リサイズ中の窓が消えたら中断する
        if self
            .drag
            .as_ref()
            .map(|d| d.surface == dead)
            .unwrap_or(false)
        {
            self.drag = None;
        }
        if self
            .resize
            .as_ref()
            .map(|r| r.surface == dead)
            .unwrap_or(false)
        {
            self.resize = None;
        }
        let gone: Vec<Window> = self
            .space
            .elements()
            .filter(|w| window_wl_surface(w).as_ref() == Some(&dead))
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
                self.windows.closing.push(ClosingWindow {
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
                    window_wl_surface(cand)
                        .map(|s| !self.is_closing(&s))
                        .unwrap_or(false)
                })
                .cloned();
            match next {
                Some(next) => {
                    let surf = window_wl_surface(&next);
                    activate_window(self, &next);
                    set_keyboard_focus(self, surf);
                }
                None => set_keyboard_focus(self, None),
            }
        }
        self.layout_dirty = true;
        self.overlay.dirty = true;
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
            .map(|o| crate::outputs::logical_size(&o))
            .map(|(w, h)| {
                (
                    w - self.layout_policy.margin * 2,
                    h - self.layout_policy.margin * 2,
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
            .map(|o| crate::outputs::logical_size(&o))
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
        &mut self.protocols.seat_state
    }
    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&Self::KeyboardFocus>) {}
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.redraw_dirty = true;
    }
}

impl DataDeviceHandler for NexusState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.protocols.data_device_state
    }
}
impl SelectionHandler for NexusState {
    // X11由来のコンポジタ提供選択では、どの選択かを保持してX11Wmから読む。
    type SelectionUserData = SelectionTarget;

    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        // Wayland側の選択をX11クライアントへ見せる (Wayland→X)。
        // X→WaylandはXwmHandler::new_selectionが担当する。
        let mime_types = source.as_ref().map(|s| s.mime_types());
        if let Some(xwm) = self.protocols.xwm.as_mut() {
            if let Err(e) = xwm.new_selection(ty, mime_types) {
                tracing::warn!("xwayland: new_selection failed: {e:?}");
            }
        }
    }

    fn send_selection(
        &mut self,
        _ty: SelectionTarget,
        mime_type: String,
        fd: std::os::unix::io::OwnedFd,
        _seat: Seat<Self>,
        user_data: &Self::SelectionUserData,
    ) {
        // X→Wayland: Waylandクライアントの読み取り要求をX11へ転送する。
        let loop_handle = self.loop_handle.clone();
        if let Some(xwm) = self.protocols.xwm.as_mut() {
            if let Err(e) = xwm.send_selection(*user_data, mime_type.clone(), fd, loop_handle) {
                tracing::warn!("xwayland: X11 selection read failed ({mime_type}): {e:?}");
            }
        }
    }
}
impl PrimarySelectionHandler for NexusState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.protocols.primary_selection_state
    }
}
impl DataControlHandler for NexusState {
    fn data_control_state(&self) -> &DataControlState {
        &self.protocols.data_control_state
    }
}
impl ExtDataControlHandler for NexusState {
    fn data_control_state(&self) -> &ExtDataControlState {
        &self.protocols.ext_data_control_state
    }
}
impl KeyboardShortcutsInhibitHandler for NexusState {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.protocols.keyboard_shortcuts_inhibit_state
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
/// 窓が載っている出力のfractional scale (未配置ならフォーカス出力)。
fn window_fractional_scale(state: &NexusState, win: &Window) -> f64 {
    state
        .space
        .outputs_for_element(win)
        .first()
        .map(outputs::scale)
        .or_else(|| outputs::focused(state).map(|o| outputs::scale(&o)))
        .unwrap_or(1.0)
}

/// wp_fractional_scale_v1 クライアントへ現在の推奨scaleを通知する。
pub(crate) fn set_window_fractional_scale(state: &NexusState, win: &Window) {
    let Some(surface) = win.wl_surface() else {
        return;
    };
    let scale = window_fractional_scale(state, win);
    with_states(&surface, |states| {
        with_fractional_scale(states, |data| data.set_preferred_scale(scale));
    });
}

/// 全窓 (一時的に隠れている窓も含む) の推奨scaleを現在の配置に合わせる。
pub(crate) fn sync_fractional_scales(state: &NexusState) {
    for win in state.space.elements() {
        set_window_fractional_scale(state, win);
    }
    for (win, _, _) in state.windows.hidden_windows.values() {
        set_window_fractional_scale(state, win);
    }
}

impl FractionalScaleHandler for NexusState {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        // オブジェクト生成時点の配置から推奨scaleを返す。
        let win = self
            .space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(&surface))
            .cloned();
        if let Some(win) = win {
            set_window_fractional_scale(self, &win);
        } else {
            let scale = outputs::focused(self)
                .map(|o| outputs::scale(&o))
                .unwrap_or(1.0);
            with_states(&surface, |states| {
                with_fractional_scale(states, |data| data.set_preferred_scale(scale));
            });
        }
    }
}
impl ForeignToplevelListHandler for NexusState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.protocols.foreign_toplevel_state
    }
}
impl IdleInhibitHandler for NexusState {
    fn inhibit(&mut self, surface: WlSurface) {
        tracing::info!("idle inhibited by a surface");
        self.inhibitors.insert(surface);
        let inhibited = !self.inhibitors.is_empty();
        self.protocols
            .idle_notifier_state
            .set_is_inhibited(inhibited);
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        self.inhibitors.remove(&surface);
        let inhibited = !self.inhibitors.is_empty();
        self.protocols
            .idle_notifier_state
            .set_is_inhibited(inhibited);
    }
}
impl IdleNotifierHandler for NexusState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.protocols.idle_notifier_state
    }
}
impl XdgToplevelIconHandler for NexusState {}
impl smithay::wayland::tablet_manager::TabletSeatHandler for NexusState {}
impl XdgDialogHandler for NexusState {
    fn modal_changed(&mut self, toplevel: ToplevelSurface, is_modal: bool) {
        tracing::info!("dialog modal changed: {is_modal}");
        if is_modal {
            self.auto_float_modal(toplevel.wl_surface());
        }
    }
}
impl XdgSystemBellHandler for NexusState {
    fn ring(&mut self, surface: Option<WlSurface>) {
        tracing::info!("system bell rang (surface present: {})", surface.is_some());
    }
}
impl XdgForeignHandler for NexusState {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.protocols.xdg_foreign_state
    }
}
impl SecurityContextHandler for NexusState {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        // サンドボックス内のクライアントは専用ソケット経由で接続する。
        let handle = self.loop_handle.clone();
        if let Err(e) = handle.insert_source(source, move |stream, _, state: &mut NexusState| {
            let client = Arc::new(ClientState {
                compositor_state: CompositorClientState::default(),
                security_context: Some(context.clone()),
            });
            if let Err(e) = state.display_handle.insert_client(stream, client) {
                tracing::error!("security context: insert_client failed: {e}");
            }
        }) {
            tracing::error!("security context: listener registration failed: {e}");
        }
    }
}
impl XdgActivationHandler for NexusState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.protocols.activation_state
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
            .find(|w| window_wl_surface(w).as_ref() == Some(&surface))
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
    delegate_xdg_decoration, delegate_xdg_dialog, delegate_xdg_foreign, delegate_xdg_shell,
    delegate_xdg_system_bell, delegate_xdg_toplevel_icon,
};
delegate_compositor!(NexusState);
delegate_shm!(NexusState);
delegate_dmabuf!(NexusState);
delegate_xdg_shell!(NexusState);
delegate_layer_shell!(NexusState);
delegate_seat!(NexusState);
delegate_virtual_keyboard_manager!(NexusState);
delegate_data_device!(NexusState);
delegate_output!(NexusState);
delegate_fractional_scale!(NexusState);
delegate_viewporter!(NexusState);
delegate_primary_selection!(NexusState);
delegate_single_pixel_buffer!(NexusState);
delegate_xdg_activation!(NexusState);
delegate_xdg_foreign!(NexusState);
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
delegate_ext_data_control!(NexusState);
delegate_security_context!(NexusState);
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
    // ポインタ直下の出力を優先することで、マルチモニタでも正しいバー/背景を拾う。
    let output = crate::outputs::at(state, pos).or_else(|| active_output(state));
    if let Some(output) = output.as_ref() {
        if let Some((surface, origin, layer)) =
            layer_shell::target_under(output, pos, &[WlrLayer::Overlay, WlrLayer::Top])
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
    let output = output?;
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
        let Some(surface) = window_wl_surface(win) else {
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
            .windows
            .window_display
            .get(&surface)
            .copied()
            .or_else(|| state.windows.window_sizes.get(&surface).copied())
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

/// フロート窓の右下角リサイズ状態。開始時のポインタ位置とサイズからの差分で決める。
struct ResizeMove {
    wid: u32,
    window: Window,
    surface: WlSurface,
    /// 開始時の窓原点 (リサイズ中も固定)
    origin: (i32, i32),
    /// 開始時のポインタ位置
    start: (f64, f64),
    /// 開始時のサイズ
    start_size: (i32, i32),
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
fn spawn_client(state: &mut NexusState, cmd: &str) {
    let argv = crate::js::split_argv(cmd);
    if argv.is_empty() {
        tracing::warn!("spawn: empty command");
        return;
    }
    spawn_argv(state, &argv);
}

/// argv指定で起動する (apps.launch用シェル不経由)。
fn spawn_argv(state: &mut NexusState, argv: &[String]) {
    let Some((prog, args)) = argv.split_first() else {
        tracing::warn!("launch: empty argv");
        return;
    };
    let mut command = std::process::Command::new(prog);
    command
        .args(args)
        .env("WAYLAND_DISPLAY", &state.socket_name)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // XWayland稼働中はX11クライアントが繋げるよう DISPLAY/XAUTHORITY を渡す。
    if let Some(x11) = state.xwayland.as_ref() {
        command.env("DISPLAY", x11.display_string());
        if let Some(auth) = x11.xauthority.as_ref() {
            command.env("XAUTHORITY", auth);
        }
    }
    match command.spawn() {
        Ok(child) => {
            tracing::info!("launched {prog}");
            // 終了時に回収する (放置するとゾンビになる)。
            state.children.push(child);
        }
        Err(e) => tracing::warn!("launch {prog} failed: {e}"),
    }
}

/// 操作対象ウィンドウを閉じる (Super+Q用)。
fn close_active(state: &mut NexusState) {
    if let Some(win) = state.active_window.clone() {
        window_send_close(&win);
        tracing::info!("close requested");
    }
}

/// 指定IDの窓へcloseを要求する (`Nexus.close(id)` / `/api/close` のid指定)。
/// クライアントが拒否した場合はcloseされない (xdg-shellの仕様)。
fn close_window_by_id(state: &mut NexusState, id: u32) {
    let win = state
        .windows
        .hidden_windows
        .get(&id)
        .map(|(w, _, _)| w.clone())
        .or_else(|| window_by_id(state, id).map(|(w, _)| w));
    match win {
        Some(win) => {
            window_send_close(&win);
            tracing::info!("close requested id={id}");
        }
        None => tracing::warn!("close: unknown window id={id}"),
    }
}

fn rgb_hex(c: effects::Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2)
}

/// `/api/state` 用のスナップショット。
fn state_status_json(
    state: &NexusState,
    config_watch: bool,
    config_path: Option<String>,
) -> String {
    serde_json::json!({
        "appliedSeq": state.applied_seq,
        "js": js::js_runtime_ok(),
        "configPath": config_path,
        "configWatch": config_watch,
        "workspace": state.wm.active_workspace,
        "windows": state.space.elements().count(),
        "hiddenWindows": state.windows.hidden_windows.len(),
        "keybinds": state.keybinds.len(),
        "keyboard": {
            "layout": state.keyboard_config.layout,
            "variant": state.keyboard_config.variant,
            "options": state.keyboard_config.options,
            "repeatDelay": state.keyboard_config.repeat_delay,
            "repeatRate": state.keyboard_config.repeat_rate,
        },
        "activeWindow": state.windows.window_ids.iter().find_map(|(s, id)| {
            (state.active_window.as_ref().and_then(window_wl_surface).as_ref() == Some(s)).then_some(*id)
        }),
    })
    .to_string()
}

/// `/api/config` 用の現在設定スナップショット。
fn config_snapshot_json(state: &NexusState, config_path: Option<String>) -> String {
    let grid = &state.grid_config;
    let fill = grid
        .fill
        .map(|(c, a)| serde_json::json!({ "color": rgb_hex(c), "alpha": a }));
    serde_json::json!({
        "configPath": config_path,
        "render": {
            "cursor": state.render_flags.draw_cursor,
            "overlay": state.render_flags.draw_overlay,
        },
        "grid": {
            "show": grid.show,
            "stepX": grid.step_x,
            "stepY": grid.step_y,
            "color": rgb_hex(grid.color),
            "alpha": grid.alpha,
            "fill": fill,
        },
        "layout": {
            "gap": state.layout_policy.gap,
            "margin": state.layout_policy.margin,
            "preset": state.layout_policy.preset.as_str(),
        },
        "window": {
            "margin": state.window_config.margin,
            "titlebar": state.window_config.titlebar,
        },
        "input": {
            "clickToFocus": state.input_policy.click_to_focus,
            "raiseOnClick": state.input_policy.raise_on_click,
            "blurOnBackgroundClick": state.input_policy.blur_on_background_click,
            "focusNewWindows": state.input_policy.focus_new_windows,
            "dragButton": state.input_policy.drag_button,
            "resizeButton": state.input_policy.resize_button,
        },
        "keyboard": {
            "rules": state.keyboard_config.rules,
            "model": state.keyboard_config.model,
            "layout": state.keyboard_config.layout,
            "variant": state.keyboard_config.variant,
            "options": state.keyboard_config.options,
            "repeatDelay": state.keyboard_config.repeat_delay,
            "repeatRate": state.keyboard_config.repeat_rate,
        },
        "inputDevices": {
            "tapToClick": state.input_device_config.tap_to_click,
            "tapDrag": state.input_device_config.tap_drag,
            "tapDragLock": state.input_device_config.tap_drag_lock,
            "naturalScroll": state.input_device_config.natural_scroll,
            "accelSpeed": state.input_device_config.accel_speed,
            "accelProfile": state.input_device_config.accel_profile.map(AccelProfileKind::as_str),
            "leftHanded": state.input_device_config.left_handed,
            "middleEmulation": state.input_device_config.middle_emulation,
        },
        "wm": state.wm.snapshot_json(),
        "keybinds": state.keybinds.len(),
        "windowRules": state.window_rules.len(),
    })
    .to_string()
}

/// 外部IME (input-method-v2 / virtual-keyboard-v1) を許すクライアントの
/// 実行ファイル名 (basename) リスト。
///
/// これらグローバルを任意クライアントへ広告すると、キー入力の傍受
/// (input-method の keyboard grab) や任意キー注入 (virtual-keyboard) を
/// 許してしまう。既定では主要IMEのみに制限する。`NEXUS_IME_CLIENTS`
/// (カンマ区切り) で上書き、空文字なら一切許可しない。
fn allowed_ime_clients() -> Arc<Vec<String>> {
    let list = std::env::var("NEXUS_IME_CLIENTS")
        .unwrap_or_else(|_| "fcitx5,fcitx,ibus-daemon,ibus".to_string());
    Arc::new(
        list.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
    )
}

/// `/proc/<pid>/exe` の basename が許可リストにあるか。
///
/// pid は接続時の SO_PEERCRED 由来 (wayland-server)。exe は exec 後は変わらないため
/// 実行ファイル名による許可リストとして使える。
fn client_exe_allowed(pid: i32, allowed: &[String]) -> bool {
    if pid <= 0 || allowed.is_empty() {
        return false;
    }
    match std::fs::read_link(format!("/proc/{pid}/exe")) {
        Ok(exe) => exe
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .map(|name| allowed.iter().any(|a| a == &name))
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// 環境変数 `name` のカンマ区切り実行ファイル名リスト。未設定なら `None`
/// (= 制限しない)。
fn opt_client_allowlist(name: &str) -> Option<Arc<Vec<String>>> {
    std::env::var(name).ok().map(|list| {
        Arc::new(
            list.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
        )
    })
}

/// 任意のグローバル向けフィルタ。対応する環境変数が設定されていれば
/// 実行ファイル名で制限し、未設定なら全クライアントへ許可する (後方互換)。
fn optional_client_filter(
    env_name: &'static str,
    display_handle: DisplayHandle,
) -> impl Fn(&Client) -> bool + Send + Sync + 'static {
    let allowed = opt_client_allowlist(env_name);
    move |client: &Client| match allowed.as_ref() {
        None => true,
        Some(list) => {
            let Ok(creds) = client.get_credentials(&display_handle) else {
                return false;
            };
            let ok = client_exe_allowed(creds.pid, list);
            if !ok {
                tracing::debug!("{env_name}: denied client pid={}", creds.pid);
            }
            ok
        }
    }
}

/// IME系グローバル (`zwp_input_method_manager_v2` / `zwp_virtual_keyboard_manager_v1`)
/// を広告してよいクライアントかを判定するフィルタを作る。
fn ime_global_filter(
    display_handle: DisplayHandle,
    allowed: Arc<Vec<String>>,
) -> impl Fn(&Client) -> bool + Send + Sync + 'static {
    move |client: &Client| {
        let Ok(creds) = client.get_credentials(&display_handle) else {
            return false;
        };
        let ok = client_exe_allowed(creds.pid, &allowed);
        if !ok {
            tracing::debug!("ime global denied for client pid={}", creds.pid);
        }
        ok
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
        .and_then(|s| state.windows.window_ids.get(s).copied())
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
            let surface = window_wl_surface(&window);
            set_keyboard_focus(state, surface);
        } else if policy.raise_on_click {
            // フォーカスは移さず最前面化だけ行う
            state.space.raise_element(&window, true);
            raise_always_on_top(state);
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
    // 最小化中なら復帰させる。別WSの窓ならそのWSへ切り替える。
    let ws_before = state.wm.active_workspace;
    state.wm.focus_workspace(id);
    state.wm.clear_minimized(id);
    if state.wm.active_workspace != ws_before {
        state.layout_dirty = true;
    }
    state.windows.hidden_by_wm.remove(&id);
    if let Some((win, hx, hy)) = state.windows.hidden_windows.remove(&id) {
        let surface = window_wl_surface(&win);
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
        .and_then(|t| state.windows.window_ids.get(&t.surface).copied());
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
            let surface = window_wl_surface(w)?;
            let id = *state.windows.window_ids.get(&surface)?;
            let loc = state.space.element_location(w)?;
            let (gw, gh) = state
                .windows
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.windows.window_sizes.get(&surface).copied())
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
    /// 発火条件 (アクティブ窓の appId/title等)。None なら無条件。
    when: Option<crate::keybinds::KeybindWhen>,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BackendKind {
    Winit,
    Drm,
    Headless,
}

/// `NEXUS_BACKEND` (`winit`/`drm`/`headless`/`auto`、既定 `auto`) から決める。
/// `auto` は親Wayland/X11が無く `/dev/dri` に card と render node があればDRM、
/// それ以外はwinit。
fn select_backend() -> BackendKind {
    let requested = std::env::var("NEXUS_BACKEND")
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();
    match requested.as_str() {
        "winit" => BackendKind::Winit,
        "drm" => BackendKind::Drm,
        "headless" => BackendKind::Headless,
        "auto" | "" => auto_backend(),
        other => {
            tracing::warn!("unknown NEXUS_BACKEND={other:?}; using auto");
            auto_backend()
        }
    }
}

fn auto_backend() -> BackendKind {
    #[cfg(feature = "drm")]
    {
        let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
            || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if !has_display && has_drm_card() {
            return BackendKind::Drm;
        }
    }
    BackendKind::Winit
}

/// `/dev/dri` に card と render node の両方があるか。
/// simpledrm のみ (render node 無し) の環境で auto が DRM を選ばないようにする。
#[cfg(feature = "drm")]
fn has_drm_card() -> bool {
    let Ok(entries) = std::fs::read_dir("/dev/dri") else {
        return false;
    };
    let mut has_card = false;
    let mut has_render = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name
            .strip_prefix("card")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        {
            has_card = true;
        }
        if name
            .strip_prefix("renderD")
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
        {
            has_render = true;
        }
    }
    has_card && has_render
}

// --- winit バックエンド ---

/// winit (親Wayland/X11上のウィンドウ) バックエンド。描画と入力の取り込みだけを
/// 提供し、毎周処理は `backend::run_loop` が担う。
struct WinitBackend {
    backend: winit::WinitGraphicsBackend<GlesRenderer>,
    events: winit::WinitEventLoop,
    output: Output,
    refresh_hz: i32,
}

impl backend::Backend for WinitBackend {
    fn refresh_hz(&self) -> i32 {
        self.refresh_hz
    }

    fn pre_dispatch(&mut self, state: &mut NexusState, js: &mut js::NexusJs) {
        self.events.dispatch_new_events(|event| match event {
            WinitEvent::CloseRequested => {
                state.running.store(false, Ordering::SeqCst);
            }
            other => process_winit_event(state, js, other),
        });
    }

    fn note_estimated_damage(&mut self, state: &mut NexusState, full: bool, pointer_moved: bool) {
        if full {
            let size = self.backend.window_size();
            state.note_damage(true, 1, size.w.max(0) as u64 * size.h.max(0) as u64);
        } else if pointer_moved {
            // カーソル矩形 (32px) の移動前後を変化とみなす
            state.note_damage(false, 2, 32u64 * 32 * 2);
        } else {
            state.note_damage(false, 0, 0);
        }
    }

    fn render(
        &mut self,
        state: &mut NexusState,
        _structural: bool,
        _pointer_moved: bool,
        _last_pointer: Point<f64, Logical>,
    ) -> Result<backend::RenderOutcome, RenderError> {
        render::render(state, &mut self.backend, &self.output)?;
        Ok(backend::RenderOutcome {
            queued: true,
            full: false,
            rects: 0,
            area: 0,
        })
    }
}

// --- main ---

/// CLI で受け付ける操作。環境変数へ反映するか、ヘルプ/バージョン表示。
#[derive(Debug, PartialEq, Eq)]
enum CliAction {
    Set { key: &'static str, value: String },
    Help,
    Version,
    NewTemplate(String),
}

const USAGE: &str = "\
Nexus Compositor

使い方: nexus-compositor [options]

Options:
  -b, --backend <winit|drm|headless|auto>  バックエンド (既定: 自動判定)
  -t, --template <name>                    テンプレート名 (NEXUS_TEMPLATE、既定 atlas)
      --new-template <name>                 templates/<name>/ を雛形から生成して終了
  -c, --config <path>                      JS設定ファイル (NEXUS_CONFIG)
  -s, --socket <name>                      Waylandソケット名 (NEXUS_SOCKET)
      --output <spec>                      使用出力 (NEXUS_OUTPUT)
      --scale <factor>                     フラクショナルスケール (NEXUS_SCALE)
      --refresh <hz>                       リフレッシュレート (NEXUS_REFRESH)
      --drm-device <path>                  DRMデバイス (NEXUS_DRM_DEVICE)
  -h, --help                               このヘルプを表示
  -V, --version                            バージョンを表示

環境変数 (NEXUS_*) でも同じ設定ができる。CLI が優先される。
";

/// 引数を解析する。値が必要なオプションの欠落はエラー文字列を返す。
fn parse_cli_args<I: IntoIterator<Item = String>>(args: I) -> Result<Vec<CliAction>, String> {
    let mut out = Vec::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let take = |name: &str, it: &mut dyn Iterator<Item = String>| {
            it.next().ok_or_else(|| format!("{name} requires a value"))
        };
        match arg.as_str() {
            "-h" | "--help" => out.push(CliAction::Help),
            "-V" | "--version" => out.push(CliAction::Version),
            "-b" | "--backend" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_BACKEND",
                    value: v,
                })
            }
            "-t" | "--template" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_TEMPLATE",
                    value: v,
                })
            }
            "--new-template" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::NewTemplate(v))
            }
            "-c" | "--config" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_CONFIG",
                    value: v,
                })
            }
            "-s" | "--socket" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_SOCKET",
                    value: v,
                })
            }
            "--output" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_OUTPUT",
                    value: v,
                })
            }
            "--scale" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_SCALE",
                    value: v,
                })
            }
            "--refresh" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_REFRESH",
                    value: v,
                })
            }
            "--drm-device" => {
                let v = take(&arg, &mut it)?;
                out.push(CliAction::Set {
                    key: "NEXUS_DRM_DEVICE",
                    value: v,
                })
            }
            "--" => break,
            other => return Err(format!("unknown option: {other}")),
        }
    }
    Ok(out)
}

/// CLI を環境変数へ反映する。ヘルプ/バージョン/不正引数ではその場で終了する。
fn apply_cli_args() {
    let actions = match parse_cli_args(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    for action in actions {
        match action {
            CliAction::Help => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            CliAction::Version => {
                println!("nexus-compositor {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            CliAction::Set { key, value } => {
                // 安全: シングルスレッド起動前 (edition 2021)。
                std::env::set_var(key, value);
            }
            CliAction::NewTemplate(name) => match js::scaffold_template(&name) {
                Ok(path) => {
                    println!("created template: {}", path.display());
                    println!("  run: nexus-compositor --template {name}");
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(2);
                }
            },
        }
    }
}

fn main() -> anyhow::Result<()> {
    apply_cli_args();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    signals::install();
    match select_backend() {
        BackendKind::Drm => {
            #[cfg(feature = "drm")]
            {
                tracing::info!("backend: drm (NEXUS_BACKEND)");
                return backend_drm::run();
            }
            #[cfg(not(feature = "drm"))]
            {
                tracing::warn!(
                    "NEXUS_BACKEND=drm but built without `--features drm`; falling back to winit"
                );
            }
        }
        BackendKind::Headless => {
            tracing::info!("backend: headless (NEXUS_BACKEND)");
            return backend_headless::run();
        }
        BackendKind::Winit => {}
    }

    let mut event_loop: EventLoop<NexusState> =
        EventLoop::try_new().map_err(|e| anyhow::anyhow!("eventloop: {e:?}"))?;
    let mut display: Display<NexusState> =
        Display::new().map_err(|e| anyhow::anyhow!("display: {e:?}"))?;
    let display_handle = display.handle();

    let socket_name_env =
        std::env::var("NEXUS_SOCKET").unwrap_or_else(|_| "wayland-nexus-0".to_string());
    let socket = ListeningSocketSource::with_name(&socket_name_env)
        .map_err(|e| anyhow::anyhow!("socket: {e:?}"))?;
    let socket_name = socket.socket_name().to_os_string();

    let (mut backend, winit_events) =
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

    // フラクショナルスケール (物理px ↔ 論理px)。既定1.0。0.5〜4.0に制限。
    let output_scale = std::env::var("NEXUS_SCALE")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map(|s| s.clamp(0.5, 4.0))
        .unwrap_or(1.0);
    // 出力リフレッシュレート (Hz)。フレームペーシングの基準に使う。
    let refresh_hz = std::env::var("NEXUS_REFRESH")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .map(|r| r.clamp(24, 360))
        .unwrap_or(60);
    if (output_scale - 1.0).abs() > f64::EPSILON {
        tracing::info!("fractional scale: {output_scale} (NEXUS_SCALE)");
    }
    let mode = Mode {
        size: backend.window_size(),
        refresh: refresh_hz * 1000,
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
        Some(OutputScale::Fractional(output_scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    let mut state = NexusState::new(display_handle.clone(), event_loop.handle());
    state.socket_name = socket_name.clone();
    state.refresh_hz = refresh_hz;
    state.space.map_output(&output, (0, 0));

    // GPUクライアント (alacritty等) のため、EGLをWayland displayにbindし、
    // zwp_linux_dmabuf_v1グローバルを広告する (dmabuf v3)。
    match backend.renderer().bind_wl_display(&display_handle) {
        Ok(_) => tracing::info!("EGL hardware-acceleration enabled (bind_wl_display)"),
        Err(e) => tracing::warn!("bind_wl_display failed, GPU clients may not work: {e:?}"),
    }
    // import可否の事前判定用に、広告するフォーマット集合を保持する。
    let dmabuf_formats = backend.renderer().dmabuf_formats();
    let dmabuf_global = state
        .protocols
        .dmabuf_state
        .create_global::<NexusState>(&display_handle, dmabuf_formats.iter().copied());
    state.dmabuf_formats = dmabuf_formats;
    tracing::info!("zwp_linux_dmabuf_v1 advertised");
    state.protocols.dmabuf_global = Some(dmabuf_global);

    // UIテスト用: NEXUS_UI_TEST=1 で内蔵HTMLレンダラの出力をPNG保存する
    // (compositorはそのまま起動する)
    if std::env::var_os("NEXUS_UI_TEST").is_some() {
        let size = backend.window_size();
        let mut eng = ui::blitz::BlitzEngine::new();
        let html = overlay_html(2, size.w, size.h);
        match eng.render_html(&html, size.w as u32, size.h as u32, 1.0) {
            Some(pixmap) => match pixmap.encode_png() {
                Ok(png) => match std::fs::write("/tmp/nexus-ui-test.png", &png) {
                    Ok(()) => tracing::info!(
                        "UI test PNG written to /tmp/nexus-ui-test.png ({} bytes)",
                        png.len()
                    ),
                    Err(e) => tracing::warn!("UI test PNG write failed: {e}"),
                },
                Err(e) => tracing::warn!("UI test PNG encode failed: {e:?}"),
            },
            None => tracing::warn!("UI test render failed"),
        }
        // NEXUS_UI_TEST_HTML があればカスタムHTMLも描画する (setOverlay相当)
        if let Some(custom) = std::env::var_os("NEXUS_UI_TEST_HTML") {
            let custom = custom.to_string_lossy().into_owned();
            match eng.render_html(&custom, size.w as u32, size.h as u32, 1.0) {
                Some(pixmap) => match pixmap.encode_png() {
                    Ok(png) => match std::fs::write("/tmp/nexus-ui-test-custom.png", &png) {
                        Ok(()) => {
                            tracing::info!("UI test custom PNG written ({} bytes)", png.len())
                        }
                        Err(e) => tracing::warn!("UI test custom PNG write failed: {e}"),
                    },
                    Err(e) => tracing::warn!("UI test custom PNG encode failed: {e:?}"),
                },
                None => tracing::warn!("UI test custom render failed"),
            }
        }
    }

    event_loop.handle().insert_source(socket, |stream, _, s| {
        if let Err(e) = s.display_handle.insert_client(
            stream,
            Arc::new(ClientState {
                compositor_state: CompositorClientState::default(),
                security_context: None,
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

    // XWayland起動 (X11クライアント対応)。バイナリが無ければ自動的に無効。
    xwayland::init(&mut state);
    js::set_xwayland_status(state.xwayland_status_json());

    // セッション復元 (オプトイン)。保存済みフラグをルールとして先に適用し、
    // アプリを保存順に再起動する。JS設定のルールは後段で上書きできる。
    if let Some(session) = session::load() {
        state.wm.set_workspace(session.active_workspace);
        state.session_rules = session.rules();
        let launches = session.launches();
        tracing::info!(
            "session: restoring workspace {} with {} launch(es)",
            session.active_workspace,
            launches.len()
        );
        for argv in launches {
            spawn_argv(&mut state, &argv);
        }
        state.layout_dirty = true;
    }

    let mut backend = WinitBackend {
        backend,
        events: winit_events,
        output,
        refresh_hz,
    };
    backend::run_loop(
        &mut backend,
        &mut event_loop,
        &mut display,
        &mut state,
        &mut js,
    )?;

    tracing::info!("Nexus Compositor 終了");
    Ok(())
}

/// `CoreLoop::step` が返す、描画判定に使うバックエンド非依存の値。
pub(crate) struct CoreStep {
    /// `/api/input` の擬似入力があったか (実入力はバックエンド側でORする)。
    /// winitはDPMSが無いため未使用。
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) synthetic_input: bool,
    /// アニメ/破棄フェード/長押しrepeat中で時間依存の描画が必要か。
    pub(crate) time_busy: bool,
    /// 現在のウィンドウ数。
    pub(crate) windows_now: usize,
}

/// winit/DRMで重複していたバックエンド非依存の毎周処理を1か所にまとめる。
/// これにより片方のバックエンドだけ挙動がずれる事故を防ぐ。
pub(crate) struct CoreLoop {
    config_watch: bool,
    cfg_sig: Option<(std::path::PathBuf, u64)>,
    cfg_pending: Option<(std::path::PathBuf, u64)>,
    last_cfg_check: std::time::Instant,
    last_snapshot_at: std::time::Instant,
    last_snapshot_seq: u64,
    last_session_save: std::time::Instant,
    /// `Nexus.onFrame` へ渡す単調時刻の基準。
    frame_base: std::time::Instant,
}

impl CoreLoop {
    pub(crate) fn new() -> Self {
        let config_watch = std::env::var("NEXUS_CONFIG_WATCH")
            .map(|v| v != "0")
            .unwrap_or(true);
        let cfg_sig = js::config_signature();
        let now = std::time::Instant::now();
        Self {
            config_watch,
            cfg_pending: cfg_sig.clone(),
            cfg_sig,
            last_cfg_check: now - Duration::from_secs(1),
            last_snapshot_at: now - Duration::from_secs(1),
            last_snapshot_seq: 0,
            last_session_save: now,
            frame_base: now,
        }
    }

    /// ホットキーrepeat・設定監視・JS駆動・擬似入力・レイアウト/スタイル解決・
    /// スナップショット公開・セッション保存を1周分処理する。
    pub(crate) fn step(&mut self, state: &mut NexusState, js: &mut js::NexusJs) -> CoreStep {
        // ホットキーの自前repeat: 長押し中なら間隔ごとに再実行する。
        let repeat_due = state.held_hotkey.as_ref().and_then(|h| {
            if h.repeat && std::time::Instant::now() >= h.next {
                Some(h.action.clone())
            } else {
                None
            }
        });
        if let Some(action) = repeat_due {
            run_key_action(state, &action);
            if let Some(h) = state.held_hotkey.as_mut() {
                h.next = std::time::Instant::now() + HOTKEY_REPEAT_INTERVAL;
            }
        }

        // 設定ファイル監視。atomic rename中の空読みを避けるため、同じシグネチャを
        // 2回連続で観測してからリロードする (約400msデバウンス)。
        if self.config_watch && self.last_cfg_check.elapsed() >= Duration::from_millis(400) {
            self.last_cfg_check = std::time::Instant::now();
            if let Some(sig) = js::config_signature() {
                if self.cfg_sig.as_ref() == Some(&sig) {
                    self.cfg_pending = self.cfg_sig.clone();
                } else if self.cfg_pending.as_ref() == Some(&sig) {
                    tracing::info!("config changed on disk, reloading");
                    self.cfg_sig = Some(sig);
                    js::request_reload();
                } else {
                    self.cfg_pending = Some(sig);
                }
            }
        }

        // Nexus.onFrame: 購読があれば毎周JSへ1フレーム配送する。
        // (購読は連続描画を意味するため time_busy にも反映する)
        let frame_busy = js::frame_active();
        if frame_busy {
            let now_ms = self.frame_base.elapsed().as_secs_f64() * 1000.0;
            js.run_frame(now_ms);
        }

        // JSブリッジの駆動 (JS→Rust要求の適用 + Rust→JSイベント配送)。
        let applied_this_iter = pump_js(state, js);

        // /api/input の疑似入力をJSフックへ流す (テスト・自動化用)。
        let mut synthetic_input = false;
        while let Some(raw) = state.pending_inputs.pop_front() {
            synthetic_input = true;
            input::handle_synthetic_input(state, js, &raw);
        }

        // レイアウト (JSまたは内蔵グリッド) とper-windowスタイルを必要な時だけ解決する。
        layout_step(state, js);
        style_step(state, js);

        if applied_this_iter {
            state.applied_seq = state.applied_seq.wrapping_add(1);
        }
        // /api/state・/api/config 用スナップショットは変更時+最大250ms間隔で更新する。
        let snapshot_due = applied_this_iter
            || state.applied_seq != self.last_snapshot_seq
            || self.last_snapshot_at.elapsed() >= Duration::from_millis(250);
        if snapshot_due {
            self.last_snapshot_at = std::time::Instant::now();
            self.last_snapshot_seq = state.applied_seq;
            let cfg_path = self.cfg_sig.as_ref().map(|(p, _)| p.display().to_string());
            js::set_state_status(state_status_json(
                state,
                self.config_watch,
                cfg_path.clone(),
            ));
            js::set_config_status(config_snapshot_json(state, cfg_path));
            js::set_ime_status(ime::status_json(state).to_string());
            js::set_layers_status(layer_shell::status_json(state));
        }

        let windows_now = state.space.elements().count();
        state.mark_anim.tick(std::time::Instant::now());
        let time_busy = frame_busy
            || state.overlay.animating
            || state.anim.has_active()
            || state.mark_anim.has_active()
            || !state.windows.closing.is_empty()
            || state.held_hotkey.is_some();

        // 窓の増減・フラグ変更をデバウンスして保存する (クラッシュ耐性)。
        if state.session_dirty && self.last_session_save.elapsed() >= Duration::from_secs(1) {
            session::save(state);
            state.session_dirty = false;
            self.last_session_save = std::time::Instant::now();
        }

        CoreStep {
            synthetic_input,
            time_busy,
            windows_now,
        }
    }
}

/// テンプレートが `ui/index.html` を提供していれば初期オーバーレイとして読み込む。
/// (config.js の `Nexus.setOverlay` は後段の pump で上書きできる)
pub(crate) fn load_template_ui(state: &mut NexusState) {
    if state.overlay.custom.is_some() {
        return;
    }
    let Some(t) = js::active_template() else {
        return;
    };
    let index = t.dir.join("ui").join("index.html");
    if let Ok(html) = std::fs::read_to_string(&index) {
        if !html.is_empty() {
            state
                .ui_engine
                .set_base_url(Some(format!("file://{}", index.display())));
            state.overlay.custom = Some(html);
            state.overlay.dirty = true;
            tracing::info!("template ui loaded: {}", index.display());
        }
    }
}

/// `Nexus.dom.*` の変更要求を UI エンジンへ適用する。適用できたら true。
fn apply_dom(state: &mut NexusState, json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    let op = v.get("op").and_then(|s| s.as_str()).unwrap_or("");
    let sel = v.get("selector").and_then(|s| s.as_str()).unwrap_or("");
    match op {
        "setStyle" => {
            let prop = v.get("prop").and_then(|s| s.as_str()).unwrap_or("");
            let value = v.get("value").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_set_style(sel, prop, value)
        }
        "setText" | "setHtml" => {
            let html = v.get("html").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_set_inner_html(sel, html)
        }
        "setAttribute" => {
            let name = v.get("name").and_then(|s| s.as_str()).unwrap_or("");
            let value = v.get("value").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_set_attribute(sel, name, value)
        }
        "removeAttribute" => {
            let name = v.get("name").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_remove_attribute(sel, name)
        }
        "addClass" => {
            let class = v.get("class").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_add_class(sel, class)
        }
        "removeClass" => {
            let class = v.get("class").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_remove_class(sel, class)
        }
        "toggleClass" => {
            let class = v.get("class").and_then(|s| s.as_str()).unwrap_or("");
            state.ui_engine.dom_toggle_class(sel, class)
        }
        "focus" => {
            let changed = state.ui_engine.dom_focus(sel);
            if changed {
                // 物理クリックと同じく、入力欄なら外部IMEも有効化する。
                state.set_overlay_ime_active(state.ui_engine.wants_keyboard());
                state.redraw_dirty = true;
            }
            changed
        }
        "scrollBy" => {
            let dx = v.get("dx").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let dy = v.get("dy").and_then(|n| n.as_f64()).unwrap_or(0.0);
            state.ui_engine.dom_scroll(sel, dx, dy)
        }
        _ => false,
    }
}

/// JS→Rustの要求 (spawn/config/keybinds等) を1回分適用する。
/// 戻り値は設定が適用されたか (appliedSeqを進める判定に使う)。
fn pump_js(state: &mut NexusState, js: &mut js::NexusJs) -> bool {
    js.pump(|requests| {
        for req in requests {
            match req {
                js::JsRequest::Spawn(cmd) => spawn_client(state, &cmd),
                js::JsRequest::Launch(id) => match js::resolve_app(&id) {
                    Some(argv) => spawn_argv(state, &argv),
                    None => tracing::warn!("launch: unknown app id={id}"),
                },
                js::JsRequest::CloseActive => close_active(state),
                js::JsRequest::Close(id) => close_window_by_id(state, id),
                // Evalはpumpが直接処理する (ここには来ない)
                js::JsRequest::Eval(..) => {}
                js::JsRequest::Focus(id) => focus_window_by_id(state, id),
                js::JsRequest::Blur => deactivate_all(state),
                js::JsRequest::Configure(json) => apply_render_config(state, &json),
                js::JsRequest::Keybinds(json) => {
                    state.keybinds = parse_keybinds(&json);
                    tracing::info!("keybinds registered: {}", state.keybinds.len());
                }
                js::JsRequest::InputPolicy(json) => apply_input_policy(state, &json),
                js::JsRequest::InputCapture(json) => apply_input_capture(state, &json),
                js::JsRequest::WindowRules(json) => match rules::parse_rules(&json) {
                    Ok(rules) => {
                        tracing::info!("window rules registered: {}", rules.len());
                        state.window_rules = rules;
                        state.apply_window_rules_to_all();
                        state.layout_dirty = true;
                        state.redraw_dirty = true;
                    }
                    Err(e) => tracing::warn!("window rules rejected: {e}"),
                },
                js::JsRequest::WindowFlags(json) => match state.wm.patch(&json) {
                    Ok(id) => {
                        tracing::info!("wm: flags updated id={id}");
                        restore_wm_visible(state);
                        state.layout_dirty = true;
                        state.redraw_dirty = true;
                        state.session_dirty = true;
                    }
                    Err(e) => tracing::warn!("wm: invalid window flags: {e}"),
                },
                js::JsRequest::Workspace(index) => {
                    state.wm.set_workspace(index);
                    tracing::info!("wm: workspace -> {index}");
                    restore_wm_visible(state);
                    state.layout_dirty = true;
                    state.redraw_dirty = true;
                    state.session_dirty = true;
                }
                js::JsRequest::SyntheticInput(json) => state.pending_inputs.push_back(json),
                js::JsRequest::ResetAppliedState => reset_applied_state(state),
                js::JsRequest::Dom(json) => {
                    if apply_dom(state, &json) {
                        state.overlay.dirty = true;
                        state.redraw_dirty = true;
                    }
                }
                js::JsRequest::Overlay(html) => {
                    if html.is_empty() {
                        state.overlay.custom = None;
                        tracing::info!("overlay source: built-in default");
                    } else {
                        tracing::info!("overlay source: custom HTML ({} bytes)", html.len());
                        state.overlay.custom = Some(html);
                    }
                    state.overlay.dirty = true;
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
                    update_hit_scene(state);
                    js::set_marks_snapshot(
                        serde_json::to_string(&state.marks_debug()).unwrap_or_else(|_| "[]".into()),
                    );
                    tracing::info!("marks registered: {}", state.marks.len());
                    state.redraw_dirty = true;
                }
            }
        }
    })
}

#[cfg(test)]
mod keybind_tests {
    use super::keybinds::mods_match;
    use super::{parse_keybinds, KeyAction, KeyMods};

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
    fn resize_and_drag_start_use_separate_buttons() {
        let p = crate::InputPolicy::default();
        let mods = KeyMods {
            ctrl: true,
            alt: true,
            ..KeyMods::default()
        };
        assert!(p.is_drag_start(&mods, 0x110));
        assert!(!p.is_resize_start(&mods, 0x110));
        assert!(p.is_resize_start(&mods, 0x111));
        assert!(!p.is_drag_start(&mods, 0x111));
        // 修飾キーが無ければリサイズ開始にならない
        assert!(!p.is_resize_start(&KeyMods::default(), 0x111));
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

#[cfg(test)]
mod cli_tests {
    use super::{parse_cli_args, CliAction};

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn help_and_version() {
        assert_eq!(
            parse_cli_args(args(&["--help"])).unwrap(),
            vec![CliAction::Help]
        );
        assert_eq!(
            parse_cli_args(args(&["-V"])).unwrap(),
            vec![CliAction::Version]
        );
    }

    #[test]
    fn long_and_short_options_map_to_env() {
        let parsed = parse_cli_args(args(&[
            "--backend",
            "drm",
            "-t",
            "standard",
            "-c",
            "/tmp/n.js",
            "--scale",
            "1.5",
            "--refresh",
            "120",
            "--output",
            "HDMI-A-1",
            "--drm-device",
            "/dev/dri/card1",
            "-s",
            "wayland-x",
        ]))
        .unwrap();
        let pairs: Vec<(&str, &str)> = parsed
            .iter()
            .map(|a| match a {
                CliAction::Set { key, value } => (*key, value.as_str()),
                _ => panic!("unexpected {a:?}"),
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("NEXUS_BACKEND", "drm"),
                ("NEXUS_TEMPLATE", "standard"),
                ("NEXUS_CONFIG", "/tmp/n.js"),
                ("NEXUS_SCALE", "1.5"),
                ("NEXUS_REFRESH", "120"),
                ("NEXUS_OUTPUT", "HDMI-A-1"),
                ("NEXUS_DRM_DEVICE", "/dev/dri/card1"),
                ("NEXUS_SOCKET", "wayland-x"),
            ]
        );
    }

    #[test]
    fn missing_value_and_unknown_option_error() {
        assert!(parse_cli_args(args(&["--config"])).is_err());
        assert!(parse_cli_args(args(&["--nope"])).is_err());
    }

    #[test]
    fn double_dash_stops_parsing() {
        assert!(parse_cli_args(args(&["--", "--help"])).unwrap().is_empty());
    }
}

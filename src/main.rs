//! Nexus Compositor (仮称) - Phase 1: 最小Waylandコンポジタ (winit nested)
//!
//! 実行:
//!   nix develop
//!   cargo run
//! 別ターミナル:
//!   WAYLAND_DISPLAY=wayland-nexus-0 alacritty

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    process::Command,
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

    /// graceful shutdown の猶予秒数。
    ///
    /// winitバックエンドは親Wayland compositorの応答を待ってblockする。親が
    /// DPMS offになると応答が来ないため、メインループが `interrupted()` を
    /// 確認できず、SIGTERMを処理できないまま動き続ける (CIのe2eが
    /// 「kill 後の wait」で永久に待つ)。そこで猶予zeit.afterのwatchdogを
    /// 鳴らし、blockしたままでも必ず終了できるようにする。
    const GRACE_SECONDS: i64 = 10;

    extern "C" fn handle(_sig: libc::c_int) {
        INTERRUPTED.store(true, Ordering::Relaxed);
        arm_watchdog(GRACE_SECONDS);
    }

    /// watchdogの期限切れ。メインループがblockしたままなら猶予zeit.afterでも
    /// 抜けられないので、async-signal-safe な `_exit` で強制終了する。
    extern "C" fn handle_alarm(_sig: libc::c_int) {
        unsafe { libc::_exit(0) };
    }

    /// SIGALRMで強制終了するwatchdogを起動する。
    ///
    /// `signal` / `setitimer` はともに async-signal-safe なので、
    /// シグナルハンドラ内から呼んでも安全。
    ///
    /// $1: 強制終了までの秒数
    fn arm_watchdog(seconds: i64) {
        unsafe {
            libc::signal(
                libc::SIGALRM,
                handle_alarm as *const () as libc::sighandler_t,
            );
            let timer = libc::itimerval {
                it_interval: libc::timeval {
                    tv_sec: 0,
                    tv_usec: 0,
                },
                it_value: libc::timeval {
                    tv_sec: seconds,
                    tv_usec: 0,
                },
            };
            libc::setitimer(libc::ITIMER_REAL, &timer, std::ptr::null_mut());
        }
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

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn grace_period_is_long_enough_to_flush_but_bounded() {
            // 猶予zeit.afterは「gracefulに終了できない」場合の保険。
            // 0秒だと即強制終了になり通常の終了経路を壊す。
            // 逆に長すぎると停止判定が遅れる (CIのタイムアウトに間に合わない)。
            //
            // black_box で最適化による定数畳み込みを止め、clippyの
            // `assertions_on_constants` に引っかからないようにする。
            let grace = std::hint::black_box(GRACE_SECONDS);
            assert!(
                (5..=60).contains(&grace),
                "猶予zeit.afterは 5〜60秒の範囲に収める (got={grace})"
            );
        }

        #[test]
        fn watchdog_force_exits_a_blocked_process() {
            // forkした子で「メインループがblockしたままSIGTERMを受けた」状態
            // を再現し、watchdogの期限で強制終了されることを確認する。
            //
            // 子は async-signal-safe な関数 (setitimer / pause / _exit) しか
            // 呼ばないので、multithreadなテストプロセスでも安全。
            let pid = unsafe { libc::fork() };
            assert!(pid >= 0, "fork failed: {}", std::io::Error::last_os_error());
            if pid == 0 {
                // 子: 1秒のwatchdogを起動して永久に待つ。
                arm_watchdog(1);
                loop {
                    unsafe { libc::pause() };
                }
            }
            // 親: 子が強制終了した (exit 0) ことを待つ。
            let mut status: libc::c_int = 0;
            let mut waited_ms = 0;
            loop {
                let r = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
                if r == pid {
                    break;
                }
                assert!(
                    r >= 0,
                    "waitpid failed: {}",
                    std::io::Error::last_os_error()
                );
                assert!(
                    waited_ms < 5000,
                    "watchdog did not force-exit the blocked child within 5s"
                );
                std::thread::sleep(std::time::Duration::from_millis(50));
                waited_ms += 50;
            }
            assert!(
                libc::WIFEXITED(status),
                "child should exit normally via _exit, raw status={status}"
            );
            assert_eq!(libc::WEXITSTATUS(status), 0);
        }
    }
}

mod anim;
mod backend;
#[cfg(feature = "drm")]
mod backend_drm;
mod backend_headless;
mod bridge;
mod caches;
mod cli;
mod config;
mod cursor;
mod decoration;
mod effects;
mod handlers;
mod ime;
mod ime_overlay;
mod input;
mod js;
mod keybinds;
mod layer;
mod layer_shell;
mod layout;
mod notification;
mod output_management;
mod outputs;
mod overlay;
#[cfg(test)]
mod pixel_tests;
mod pointer;
mod privileged;
mod protocols;
mod render;
mod rules;
mod schema;
mod screencopy;
mod session;
mod session_lock;
mod state;
mod stats;
mod surface_tree;
mod tearing;
mod theme;
mod tile;
mod timeline;
mod ui;
mod windows;
mod wm;
mod xwayland;

use caches::{SceneCache, TexCaches};
use cli::apply_cli_args;
use config::{apply_input_capture, apply_input_policy, apply_render_config};
use input::process_winit_event;
use keybinds::{
    parse_keybinds, publish_keyboard_state, reset_applied_state, resolve_hotkey, run_key_action,
    shortcuts_inhibited, HeldHotkey, KeyMods, Keybind, HOTKEY_REPEAT_DELAY, HOTKEY_REPEAT_INTERVAL,
};
use layer::{LayerSpec, LayerState};
use layout::{
    activate_window, activate_window_without_raise, active_output, deactivate_all, layout_step,
    raise_always_on_top, restore_wm_visible, style_step, toplevel_states, window_by_id,
};
use output_management::OutputManagementState;
use overlay::OverlayState;
pub(crate) use pointer::*;
use protocols::Protocols;
pub(crate) use render::NexusRenderElement;
use render::RenderError;
use schema::json_schema;
use stats::{advance_frame_deadline, FrameStats};
use tile::{TileSpec, TileState};
use windows::{
    window_send_close, window_title_appid, window_wl_surface, ClosingFade, StackKey, StackSerial,
    WindowRegistry,
};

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
        find_popup_root_surface, get_popup_toplevel_coords, PopupKind, PopupManager, Space, Window,
    },
    input::{
        keyboard::{FilterResult, XkbConfig},
        pointer::{
            AxisFrame, CursorIcon, CursorImageAttributes, CursorImageStatus, PointerHandle,
            RelativeMotionEvent,
        },
        Seat, SeatHandler, SeatState,
    },
    output::{Mode, Output, PhysicalProperties, Scale as OutputScale, Subpixel, WeakOutput},
    reexports::{
        calloop::{EventLoop, LoopHandle},
        wayland_protocols::{
            wp::presentation_time::server::wp_presentation_feedback,
            xdg::shell::server::xdg_toplevel,
        },
        wayland_server::{
            backend::{ClientData, ClientId, DisconnectReason, GlobalId},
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
        xdg_toplevel_tag::{XdgToplevelTagHandler, XdgToplevelTagManager},
        xwayland_keyboard_grab::{XWaylandKeyboardGrabHandler, XWaylandKeyboardGrabState},
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
};
use smithay::{
    delegate_data_control, delegate_ext_data_control, delegate_input_method_manager,
    delegate_keyboard_shortcuts_inhibit, delegate_pointer_constraints, delegate_pointer_gestures,
    delegate_security_context, delegate_text_input_manager, delegate_virtual_keyboard_manager,
    delegate_xdg_toplevel_tag, delegate_xwayland_keyboard_grab, delegate_xwayland_shell,
};

/// フィールドはOptionにせず省略時は現状維持とする
/// (未知キーは無視されるため将来の拡張と互換)。
#[derive(Debug, Clone, Copy)]
struct RenderFlags {
    /// クライアントカーソル面を描画する。falseなら親カーソルを表示する。
    draw_cursor: bool,
    /// 内蔵HTMLオーバーレイを描画する。
    draw_overlay: bool,
    /// 通知ゾーン (通知が出る場所) の控えめな枠を常時表示する。
    notification_zone_hint: bool,
}

impl RenderFlags {
    fn enabled() -> Self {
        Self {
            draw_cursor: true,
            draw_overlay: true,
            notification_zone_hint: true,
        }
    }
}

json_schema! {
    /// `Nexus.configure()` が受け付けるJSONの形。省略可フィールドのみ。
    ///
    /// 受理キーの正本は [`RenderConfigJson::KEYS`] (検証側 `src/config.rs` が参照)。
    #[derive(Debug, Default, serde::Deserialize)]
    struct RenderConfigJson {
        cursor: Option<bool> => "cursor",
        overlay: Option<bool> => "overlay",
        animations: Option<anim::AnimConfigJson> => "animations",
        effects: Option<effects::EffectsConfigJson> => "effects",
        layout: Option<LayoutPolicyJson> => "layout",
        grid: Option<GridConfigJson> => "grid",
        window: Option<WindowConfigJson> => "window",
        keyboard: Option<KeyboardJson> => "keyboard",
        input: Option<InputDeviceJson> => "input",
        /// `Nexus.configure({notifications:{...}})` の通知設定。
        notifications: Option<NotificationConfigJson> => "notifications",
        /// `Nexus.configure({theme:{...}})` のテーマ patch。
        theme: Option<serde_json::Value> => "theme",
    }
}

json_schema! {
    /// `Nexus.configure({notifications})` が受け付けるJSON。省略キーは現状維持。
    #[derive(Debug, Default, serde::Deserialize)]
    struct NotificationConfigJson {
        /// 通知ゾーン (通知が出る場所) の控えめな枠を常時表示するか。
        zone_hint: Option<bool> => "zoneHint",
    }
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

json_schema! {
    /// `Nexus.configure({keyboard})` が受け付けるJSON。省略キーは現状維持。
    #[derive(Debug, Default, serde::Deserialize)]
    struct KeyboardJson {
        rules: Option<String> => "rules",
        model: Option<String> => "model",
        layout: Option<String> => "layout",
        variant: Option<String> => "variant",
        options: Option<String> => "options",
        repeat_delay: Option<i32> => "repeatDelay",
        repeat_rate: Option<i32> => "repeatRate",
    }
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

json_schema! {
    /// `Nexus.configure({input})` が受け付けるlibinputデバイス設定。
    #[derive(Debug, Default, serde::Deserialize)]
    struct InputDeviceJson {
        tap_to_click: Option<bool> => "tapToClick",
        tap_drag: Option<bool> => "tapDrag",
        tap_drag_lock: Option<bool> => "tapDragLock",
        natural_scroll: Option<bool> => "naturalScroll",
        accel_speed: Option<f64> => "accelSpeed",
        accel_profile: Option<String> => "accelProfile",
        left_handed: Option<bool> => "leftHanded",
        middle_emulation: Option<bool> => "middleEmulation",
    }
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

/// 出力別レイアウトポリシーの上書き (partial)。
/// 指定された項目のみをグローバルポリシーに上書きする。
#[derive(Debug, Clone, Default)]
struct LayoutPolicyOverride {
    gap: Option<i32>,
    margin: Option<i32>,
    preset: Option<String>,
}

impl LayoutPolicyOverride {
    /// 個別の gap/margin/preset へ適用する (compute_rust_grid 用)。
    fn apply_to_gap_margin_preset(
        &self,
        gap: &mut i32,
        margin: &mut i32,
        preset: &mut LayoutPreset,
    ) {
        if let Some(g) = self.gap {
            *gap = g.clamp(0, 128);
        }
        if let Some(m) = self.margin {
            *margin = m.clamp(0, 512);
        }
        if let Some(p) = &self.preset {
            if let Some(pp) = LayoutPreset::parse(p) {
                *preset = pp;
            }
        }
    }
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
/// `per_output` は出力名 -> その出力専用のポリシー上書き。
#[derive(Debug, Clone)]
struct LayoutPolicy {
    gap: i32,
    margin: i32,
    preset: LayoutPreset,
    /// 出力名 -> その出力専用のレイアウト上書き (D-7: 複数モニター運用モデル)。
    per_output: std::collections::BTreeMap<String, LayoutPolicyOverride>,
}

impl Default for LayoutPolicy {
    fn default() -> Self {
        Self {
            gap: 8,
            margin: 0,
            preset: LayoutPreset::Grid,
            per_output: std::collections::BTreeMap::new(),
        }
    }
}

json_schema! {
    #[derive(serde::Deserialize)]
    #[derive(serde::Serialize)]
    #[derive(Debug, Default)]
    struct LayoutPolicyJson {
        gap: Option<i32> => "gap",
        margin: Option<i32> => "margin",
        preset: Option<String> => "preset",
    }
}

/// タイトルバーの高さpx (表示時のみ窓上部に描く。領域確保はしない)。
pub(crate) const TITLEBAR_H: i32 = 28;

impl NexusState {
    /// 指定出力向けの窓装飾設定 (D-7)。
    ///
    /// `output` に対応する per-output 上書きがあれば適用した値を返す。
    /// 未指定の出力はグローバル値。
    pub(crate) fn window_config_for(&self, output: &str) -> (i32, bool) {
        let mut margin = self.window_config.margin;
        let mut titlebar = self.window_config.titlebar;
        if let Some(ov) = self.window_config.per_output.get(output) {
            ov.apply_to_margin_titlebar(&mut margin, &mut titlebar);
        }
        (margin, titlebar)
    }
}

/// 窓装飾設定 (`Nexus.configure({window})`)。
///
/// `per_output` は出力名 → その出力専用の上書き (D-7)。
#[derive(Debug, Clone, Default)]
struct WindowConfig {
    /// 窓周囲の余白px (タイル内に収める。既定0)
    margin: i32,
    /// 窓上部に名前欄 (タイトルバー) を描くか (既定false=描かない)
    titlebar: bool,
    /// 出力名 → その出力専用の上書き (D-7: 複数モニター運用モデル)
    per_output: std::collections::BTreeMap<String, WindowConfigOverride>,
}

/// 出力別窓装飾ポリシーの上書き (partial)。指定項目のみ適用する (D-7)。
#[derive(Debug, Clone, Default)]
struct WindowConfigOverride {
    margin: Option<i32>,
    titlebar: Option<bool>,
}

impl WindowConfigOverride {
    /// 個別の margin/titlebar へ適用する (描画経路用)。
    fn apply_to_margin_titlebar(&self, margin: &mut i32, titlebar: &mut bool) {
        if let Some(m) = self.margin {
            *margin = m.clamp(0, 128);
        }
        if let Some(t) = self.titlebar {
            *titlebar = t;
        }
    }
}

json_schema! {
    #[derive(Debug, Default, serde::Deserialize)]
    struct WindowConfigJson {
        margin: Option<i32> => "margin",
        titlebar: Option<bool> => "titlebar",
    }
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

json_schema! {
    #[derive(Debug, Default, serde::Deserialize)]
    struct InputPolicyJson {
        click_to_focus: Option<bool> => "clickToFocus",
        raise_on_click: Option<bool> => "raiseOnClick",
        blur_on_background_click: Option<bool> => "blurOnBackgroundClick",
        focus_new_windows: Option<bool> => "focusNewWindows",
        drag_button: Option<serde_json::Value> => "dragButton",
        drag_mods: Option<Vec<String>> => "dragMods",
        resize_button: Option<serde_json::Value> => "resizeButton",
        resize_mods: Option<Vec<String>> => "resizeMods",
    }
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

json_schema! {
    #[derive(Debug, Default, serde::Deserialize)]
    struct InputCaptureJson {
        pointer: Option<bool> => "pointer",
        keyboard: Option<bool> => "keyboard",
        axis: Option<bool> => "axis",
        grab_pointer: Option<bool> => "grabPointer",
        grab_keyboard: Option<bool> => "grabKeyboard",
    }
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
///
/// XDG role破棄後、`Space::refresh`がlive windowから除去する前へ、描画に必要な
/// geometry・output・stack位置をsnapshotする。surface treeのcontent自体は
/// wl_surfaceが生きている間だけrendererから取得できる。
#[derive(Clone)]
struct ClosingWindow {
    window: Window,
    surface: WlSurface,
    /// closing fadeの開始時刻と所要時間。
    fade: ClosingFade,
    /// closing開始時のz-index/stack serial。
    stack_key: StackKey,
    /// Space上のwindow geometry origin (global logical)。
    display_origin: Point<f64, Logical>,
    /// 表示矩形サイズ (logical)。
    display_size: (f64, f64),
    /// close開始時の既存アニメーションalpha。
    base_alpha: f32,
    /// rendererがunderlying surfaceを描画するglobal origin。
    underlying_origin: Point<f64, Logical>,
    /// XDG window geometryのlocal origin。popup offset計算用。
    geometry_loc: Point<i32, Logical>,
    /// underlying surface→display logical座標の係数。
    render_scale: (f64, f64),
    /// closing開始時、Windowsが重なっていたoutput。
    outputs: Vec<Output>,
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

/// `Nexus.setLayer` / `Nexus.setLayerFor` のlayer定義JSONを解釈する。
///
/// - `Ok(None)`: layer削除 (空文字 / `null`)
/// - `Ok(Some(spec))`: 有効なlayer定義
/// - `Err(msg)`: 不正な定義 (呼び出し元が警告して無視する)
fn parse_layer_spec(id: &str, json: &str) -> Result<Option<LayerSpec>, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("layer id is empty".into());
    }
    if id.len() > 64 {
        return Err("layer id is too long (max 64)".into());
    }
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(None);
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid layer spec JSON: {e}"))?;
    let serde_json::Value::Object(obj) = value else {
        return Err("layer spec must be an object or null".into());
    };
    let html = match obj.get("html") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return Err("layer html must be a string".into()),
    };
    let anchor = match obj.get("anchor") {
        None | Some(serde_json::Value::Null) => layer::LayerAnchor::Top,
        Some(serde_json::Value::String(s)) => {
            layer::LayerAnchor::parse(s).ok_or_else(|| format!("unknown layer anchor: {s}"))?
        }
        Some(_) => return Err("layer anchor must be a string".into()),
    };
    let size = match obj.get("size") {
        None | Some(serde_json::Value::Null) => 32u32,
        Some(serde_json::Value::Number(n)) => n
            .as_f64()
            .ok_or_else(|| "layer size must be a number".to_string())?
            .round()
            .clamp(0.0, u32::MAX as f64) as u32,
        Some(_) => return Err("layer size must be a number".into()),
    };
    let input = match obj.get("input") {
        None | Some(serde_json::Value::Null) => true,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return Err("layer input must be a boolean".into()),
    };
    let z = match obj.get("z") {
        None | Some(serde_json::Value::Null) => 0i32,
        Some(serde_json::Value::Number(n)) => {
            n.as_f64()
                .ok_or_else(|| "layer z must be a number".to_string())?
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32
        }
        Some(_) => return Err("layer z must be a number".into()),
    };
    let spec = LayerSpec {
        id: id.to_string(),
        html,
        anchor,
        size,
        input,
        z,
    };
    Ok(Some(LayerState::normalize(spec)))
}

/// `Nexus.setTile` / `Nexus.setTileFor` のタイル定義JSONを解釈する。
///
/// - `Ok(None)`: タイル削除 (空文字 / `null`)
/// - `Ok(Some(spec))`: 有効なタイル定義
/// - `Err(msg)`: 不正な定義 (呼び出し元が警告して無視する)
fn parse_tile_spec(id: &str, json: &str) -> Result<Option<TileSpec>, String> {
    let id = id.trim();
    if id.is_empty() {
        return Err("tile id is empty".into());
    }
    if id.len() > 64 {
        return Err("tile id is too long (max 64)".into());
    }
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(None);
    }
    let value: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|e| format!("invalid tile spec JSON: {e}"))?;
    let serde_json::Value::Object(obj) = value else {
        return Err("tile spec must be an object or null".into());
    };
    let html = match obj.get("html") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return Err("tile html must be a string".into()),
    };
    let rect_value = obj.get("rect").cloned().unwrap_or(serde_json::Value::Null);
    let rect = match &rect_value {
        serde_json::Value::Null => return Err("tile rect is required".into()),
        serde_json::Value::Object(r) => {
            let num = |key: &str, default: f64| -> Result<f64, String> {
                match r.get(key) {
                    None | Some(serde_json::Value::Null) => Ok(default),
                    Some(serde_json::Value::Number(n)) => n
                        .as_f64()
                        .ok_or_else(|| format!("tile rect {key} must be a number")),
                    Some(_) => Err(format!("tile rect {key} must be a number")),
                }
            };
            let x = num("x", 0.0)?
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            let y = num("y", 0.0)?
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            let w = num("w", 0.0)?.round().clamp(0.0, u32::MAX as f64) as u32;
            let h = num("h", 0.0)?.round().clamp(0.0, u32::MAX as f64) as u32;
            tile::TileRect::new(x, y, w, h)
        }
        _ => return Err("tile rect must be an object".into()),
    };
    let input = match obj.get("input") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return Err("tile input must be a boolean".into()),
    };
    let z = match obj.get("z") {
        None | Some(serde_json::Value::Null) => 0i32,
        Some(serde_json::Value::Number(n)) => {
            n.as_f64()
                .ok_or_else(|| "tile z must be a number".to_string())?
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32
        }
        Some(_) => return Err("tile z must be a number".into()),
    };
    let spec = TileSpec {
        id: id.to_string(),
        html,
        rect,
        input,
        z,
    };
    Ok(Some(TileState::normalize(spec)))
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

json_schema! {
    #[derive(Debug, Default, serde::Deserialize)]
    struct GridConfigJson {
        show: Option<bool> => "show",
        step: Option<i32> => "step",
        step_x: Option<i32> => "stepX",
        step_y: Option<i32> => "stepY",
        color: Option<String> => "color",
        alpha: Option<f32> => "alpha",
        fill: Option<String> => "fill",
        fill_alpha: Option<f32> => "fillAlpha",
    }
}

/// 方眼テクスチャのキー: (w,h,sx,sy,r,g,b,fr,fg,fb,fa8)
type GridTexKey = (i32, i32, i32, i32, u8, u8, u8, u8, u8, u8, u8);
/// Marks縁テクスチャのキー: (w,h,radius,r,g,b,bw)
type MarkTexKey = (i32, i32, i32, u8, u8, u8, i32);
/// 通知ゾーン枠テクスチャのキー: (w,h,radius,border,r,g,b,alpha)
type ZoneHintTexKey = (i32, i32, i32, i32, u8, u8, u8, u8);

/// 絶対座標のraw sample履歴を分けるキー。
///
/// 物理deviceはlibinputのsysnameで分離し、合成入力は専用namespaceへ置く。
/// 異なるdeviceの座標をdeltaとして比較しないためだけに使う。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum AbsoluteDeviceKey {
    #[cfg(any(feature = "drm", test))]
    Physical(String),
    Synthetic,
}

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
    /// session-lock recovery (owner引き継ぎ) を許す実行ファイル (D-4)。
    ///
    /// 死亡したlock ownerを別clientが引き継ぎ、unlock責任を引き受けるための
    /// 許可リスト。`NEXUS_SESSION_LOCK_RECOVERY_CLIENTS` にcanonical path +
    /// device/inode + metadata を指定する。未設定は空 (= 誰も引き継げない)。
    pub(crate) session_lock_recovery_clients: Arc<Vec<privileged::ExecutableIdentity>>,
    /// idle-inhibit中のsurface
    inhibitors: std::collections::HashSet<WlSurface>,
    /// logind idle inhibit の抑制プロセス (systemd-inhibit)。D-8。
    /// Child を保持してゾンビ化を防ぎ、kill+wait で確実に回収する。
    idle_inhibit_child: Option<std::process::Child>,
    seat: Seat<NexusState>,
    pointer: PointerHandle<NexusState>,
    /// surfaceごとのpointer constraint状態 (pending/active/deactivated)。
    pointer_constraints: ConstraintTracker,
    /// winitのボタンイベントは座標を持たないため、直近のmotion位置を保持
    pointer_pos: Point<f64, Logical>,
    /// device別のraw absolute座標履歴。constraintでlogical位置を保持しても
    /// absolute入力由来のrelative deltaが累積しない。最初のsampleはdelta 0。
    absolute_history: HashMap<AbsoluteDeviceKey, Point<f64, Logical>>,
    /// click-to-focusやSuper+J/Kで操作対象にするウィンドウ
    active_window: Option<Window>,
    /// Ctrl+Alt+左ドラッグ中の窓移動 (タイルスナップ)
    drag: Option<DragMove>,
    /// Ctrl+Alt+右ドラッグ中のフロート窓リサイズ
    resize: Option<ResizeMove>,
    /// JS宣言的キーバインド表 (空ならRust内蔵既定を使う)
    keybinds: Vec<Keybind>,
    /// DRMバックエンドのセッション (VT切替用)
    #[cfg(feature = "drm")]
    pub(crate) drm_session: Option<backend_drm::DrmSession>,
    /// DRM hardware mode set の opt-in (D-1)。
    ///
    /// `NEXUS_DRM_HARDWARE_MODESET=1` のときだけ true。falseのままの
    /// mode変更は `failed` (software fallback) になる。
    pub(crate) drm_hardware_modeset: bool,
    /// 出力transformの変更を実出力へ適用できるbackendか (D-3)。
    ///
    /// headless/winitはsoftware相当なので true。DRMは
    /// `NEXUS_DRM_HARDWARE_TRANSFORM=1` のopt-inが無いと false
    /// (transform変更は `failed` になり、誤ったsuccessを返さない)。
    pub(crate) output_transform_supported: bool,
    /// DRM hardware mode set の保留要求 (D-1)。DRM backendが処理する。
    pub(crate) pending_mode_sets: Vec<output_management::PendingModeSet>,
    /// output-managementでdisableした出力 (D-2)。
    ///
    /// disable済み出力はSpaceからunmap済みだが、output-managementのheadは
    /// 広告したまま (enabled=0) にして、再enableできるようにする。
    pub(crate) disabled_outputs: HashSet<WeakOutput>,
    /// 出力のenable/disableの保留要求 (D-2)。backendが処理する。
    pub(crate) pending_output_toggles: Vec<output_management::PendingOutputToggles>,
    /// 出力のtransform変更の保留要求 (D-3)。backendが処理する。
    pub(crate) pending_output_transforms: Vec<output_management::PendingTransformChanges>,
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
    /// 出力ごとのシーン要素キャッシュ (出力名 → cache)。
    scenes: HashMap<String, SceneCache>,
    /// 出力別 UI scene registry (DOM/hover/focus/scroll/texture)。
    ui_scenes: ui::scene::UiSceneRegistry,
    /// virtual-keyboardのlogical input burstごとのroute state。
    /// protocol timestampで同一入力のrelease/press burstをまとめ、
    /// scene消費とapplication fallbackのrelease漏出を防ぐ。
    virtual_keyboard_routes: input::VirtualKeyboardRouteState,
    /// 開発用インスペクタ HUD 専用エンジン (interactive DOM と分離)。
    hud_engine: ui::blitz::BlitzEngine,
    /// ウィンドウタイトルバー専用エンジン (interactive DOM と分離)。
    titlebar_engine: ui::blitz::BlitzEngine,
    /// オーバーレイ用のプロセス内 text-input-v3 クライアント (外部IME連携)
    ime_overlay: Option<ime_overlay::ImeOverlay>,
    /// オーバーレイIMEを有効化済みか (text-input フォーカスを奪っているか)
    overlay_ime_active: bool,
    /// overlay IME の配送先 scene ID。
    overlay_ime_target: Option<ui::scene::UiImeTarget>,
    /// オーバーレイHTMLの source policy。
    overlay: OverlayState,
    /// 出力別layer (バー/パネル) の source policy。
    layers: LayerState,
    /// カスタムタイル (E-1c) の source policy。
    ///
    /// JS が矩形を指定する HTML scene。出力の detach では破棄しない
    /// (layer scene と同じ source policy の持ち方)。
    tiles: TileState,
    /// テーマ (E-3)。共有テーマ + 出力別 patch。
    ///
    /// config リロードでは破棄しない (テーマ切替は reload 後にも維持する)。
    theme: theme::ThemeState,
    /// 通知 / OSD (E-5)。queue と期限を管理する。
    notifications: notification::NotificationState,
    /// 何らかの視覚変化があり次フレームの描画が必要 (P2: 無変化時は描画スキップ)
    redraw_dirty: bool,
    /// 開発用インスペクタ HUD を表示中か (`NEXUS_INSPECT=1` / `Nexus.setInspect`)
    inspect: bool,
    /// Phase 4: ウィンドウトランジション管理と設定
    anim: anim::AnimManager,
    anim_config: anim::AnimConfig,
    /// 名前付きMarks (タイル基盤等) の位置・サイズ補間 (カメラ移動のアニメ)
    mark_anim: anim::RectAnim,
    /// E-4: アニメーションtimeline (複数sceneを横断する補間)
    timeline: timeline::TimelineManager,
    /// 完了したtimelineのID (JSへ完了通知する)
    timeline_done: Vec<String>,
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
    /// 外部ホスト (`POST /api/rules`) が登録したウィンドウルール。
    /// 設定リロードでは破棄しない。
    bridge_rules: Vec<rules::WindowRule>,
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
    /// libinput deviceのsysname → 対応kernel connector名 (DRMのみ)。
    ///
    /// 実機のabsolute入力検証 (F1) で「deviceがどの出力へ関連付くか」を
    /// 観測するためのread-only情報。関連付けはDeviceRemovedまで不変。
    #[cfg(feature = "drm")]
    input_device_connectors: HashMap<String, String>,
    /// absolute motion/touchを実際に送った物理deviceのsysname集合 (DRMのみ)。
    ///
    /// 実機にabsolute deviceが存在するかを判定する観測用。
    #[cfg(feature = "drm")]
    absolute_input_devices: std::collections::HashSet<String>,
    /// `/api/input` の疑似入力キュー (テスト・自動化用)
    pending_inputs: std::collections::VecDeque<String>,
    /// per-windowスタイルを再解決すべきか (焦点/タイトル/レイアウト変化で立てる)
    style_dirty: bool,
    /// per-window装飾 (`__nexus_on_decoration`) を再解決すべきか。
    ///
    /// focus / hover / レイアウト変化で立てる。
    decoration_dirty: bool,
    /// 現在 pointer が hovering している窓の ID (装飾の hover 連動用)。
    hovered_window: Option<u32>,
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
            let u = crate::outputs::usable_area(state, &o);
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
delegate_xdg_toplevel_tag!(NexusState);
delegate_xwayland_keyboard_grab!(NexusState);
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
/// 内蔵HTMLオーバーレイのHTMLを組み立てる (v1: タスクバー風バー)。
/// `viewport_w` / `viewport_h` はBlitz CSS viewportと同じlogical CSS px。
/// ルートは出力サイズのpx指定が必須 (%は親不定のため潰れる)。
///
/// 窓数と時計は動的なstatusとしてdocument内でin-place更新する。ここでは
/// source HTMLを固定し、毎分の時刻変化でinteractive documentを再生成しない。
fn overlay_html(viewport_w: f64, viewport_h: f64) -> String {
    // 設定JSが失敗した場合、無言フォールバックにならないようエラーを可視化する。
    // 表示するのは「現在の設定エラー」だけ。設定再読込で解消した過去のエラー
    // (履歴) はバナーに出さない。
    let errors = js::current_error_messages();
    let err_html = if errors.is_empty() {
        String::new()
    } else {
        let mut s = String::from(
            "<div style=\"margin:0 12px 12px;padding:8px 14px;background:#3a1414ee;border:1px solid #7a2b2b;border-radius:12px;color:#ffd7d7;font-size:13px\">",
        );
        s.push_str("<div style=\"font-weight:bold;margin-bottom:4px\">config error</div>");
        for e in &errors {
            s.push_str(&format!("<div>{}</div>", html_escape(e)));
        }
        s.push_str("</div>");
        s
    };
    format!(
        r#"<div style="display:flex;flex-direction:column;justify-content:flex-end;width:{}px;height:{}px">{err_html}<div style="display:flex;flex-direction:row;align-items:center;gap:10px;margin:12px;padding:8px 14px;background:#0d1122dd;border-radius:14px;color:#e8ecf8;font-size:14px"><span>⬢ Nexus</span><span id="nexus-window-count">0 window(s)</span><span id="nexus-clock">--:--</span></div></div>"#,
        format_css_px(viewport_w),
        format_css_px(viewport_h),
    )
}

/// 物理pxとoutput scaleから、Blitz CSS viewportへ合うlogical CSS pxを返す。
///
/// Blitzのviewportは `physical / scale` 個のCSS pxを持つ。物理pxをそのまま
/// rootへ渡すとfractional scale時にrootがCSS viewportの奥へ拡大し、clock bar
/// 等が画面外へ切れる。document準備とrenderは同じhelperを使う。
pub(crate) fn default_overlay_html(physical_w: i32, physical_h: i32, scale: f64) -> String {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    overlay_html(
        physical_w.max(1) as f64 / scale,
        physical_h.max(1) as f64 / scale,
    )
}

/// CSS px値を余分な末尾0なしで整形する。
fn format_css_px(value: f64) -> String {
    let mut formatted = format!("{value:.3}");
    while formatted.ends_with('0') {
        formatted.pop();
    }
    if formatted.ends_with('.') {
        formatted.pop();
    }
    formatted
}

#[cfg(test)]
mod default_overlay_tests {
    use super::default_overlay_html;

    #[test]
    fn default_overlay_root_uses_logical_css_viewport_at_fractional_scale() {
        let html = default_overlay_html(1920, 1080, 1.5);
        assert!(
            html.contains("width:1280px;height:720px"),
            "fractional-scale root must match Blitz CSS viewport: {html}"
        );
        assert!(
            !html.contains("width:1920px;height:1080px"),
            "physical CSS px must not be used as the root viewport: {html}"
        );
    }

    #[test]
    fn default_overlay_root_preserves_fractional_css_dimensions() {
        let html = default_overlay_html(1366, 768, 1.25);
        assert!(
            html.contains("width:1092.8px;height:614.4px"),
            "fractional logical dimensions must not be rounded to physical pixels: {html}"
        );
    }

    /// "config error" バナーは「現在の設定エラー」だけを表示する。
    ///
    /// 履歴に残った古い失敗 (設定再読込で解消済み) をバナーに出さない。
    #[test]
    fn default_overlay_banner_uses_current_config_errors_only() {
        let _guard = crate::js::ERROR_STATE_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::js::clear_errors();
        // 実行時エラー (履歴だけ) はバナーに出さない。
        crate::js::record_error("nexus:eval: stale runtime error");
        assert!(!default_overlay_html(800, 600, 1.0).contains("config error"));
        // 現在の設定エラーはバナーに出す。
        crate::js::record_config_error("nexus:config: boom");
        let html = default_overlay_html(800, 600, 1.0);
        assert!(html.contains("config error"), "banner missing: {html}");
        assert!(
            html.contains("nexus:config: boom"),
            "message missing: {html}"
        );
        assert!(
            !html.contains("stale runtime error"),
            "history error must not be shown: {html}"
        );
        // 再読込成功 (=現在エラーのクリア) でバナーは消える。
        crate::js::clear_current_errors();
        assert!(!default_overlay_html(800, 600, 1.0).contains("config error"));
        crate::js::clear_errors();
    }
}

/// 開発用インスペクタ HUD のHTML (`NEXUS_INSPECT=1` / `Nexus.setInspect`)。
///
/// `out_name` / `out_scale` は描画中の出力。出力ごとにHUDを合成するため、
/// アクティブ出力ではなく「今描いている出力」を表示する。
fn inspect_html(state: &NexusState, out_name: &str, out_scale: f64, w: i32, h: i32) -> String {
    let mut rows = String::new();
    let oscale = out_scale;
    rows.push_str(&format!(
        "<div>output {} scale {oscale:.2} size {w}x{h}</div>",
        html_escape(out_name)
    ));
    rows.push_str(&format!(
        "<div>pointer ({:.0}, {:.0})</div>",
        state.pointer_pos.x, state.pointer_pos.y
    ));
    rows.push_str("<div style=\"margin-top:6px;font-weight:bold\">windows</div>");
    for win in state.space.elements() {
        let Some(surf) = window_wl_surface(win) else {
            continue;
        };
        let id = state.windows.window_ids.get(&surf).copied().unwrap_or(0);
        let (title, app) = window_title_appid(win);
        let (lx, ly) = state
            .space
            .element_location(win)
            .map(|p| (p.x, p.y))
            .unwrap_or((0, 0));
        let (dw, dh) = state
            .windows
            .window_display
            .get(&surf)
            .copied()
            .unwrap_or((0, 0));
        rows.push_str(&format!(
            "<div>#{id} [{}] {} @{lx},{ly} {dw}x{dh}</div>",
            html_escape(&app),
            html_escape(&title)
        ));
    }
    rows.push_str("<div style=\"margin-top:6px;font-weight:bold\">marks</div>");
    for m in &state.marks {
        rows.push_str(&format!(
            "<div>{} @{},{} {}x{}</div>",
            html_escape(m.name.as_deref().unwrap_or("-")),
            m.x,
            m.y,
            m.w,
            m.h
        ));
    }
    let errs = js::error_messages();
    if !errs.is_empty() {
        rows.push_str("<div style=\"margin-top:6px;font-weight:bold;color:#ffb4b4\">errors</div>");
        for e in &errs {
            rows.push_str(&format!(
                "<div style=\"color:#ffd7d7\">{}</div>",
                html_escape(e)
            ));
        }
    }
    format!(
        "<div style=\"position:fixed;left:12px;top:12px;padding:10px 14px;background:#000000dd;color:#dcdcdc;font-size:12px;border:1px solid #444;border-radius:10px;max-width:70%\"><div style=\"font-weight:bold;color:#9fe6a0\">INSPECT (Super/Ctrl+Alt+I で切替)</div>{rows}</div>"
    )
}

/// 最小のHTMLエスケープ (overlayのエラー表示用)。
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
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
    // 作業ディレクトリがコンポジタ起動時の場所 (リポジトリ等) になるのを避け、
    // 端末等をホームで開く。HOME未設定なら継承する。
    if let Some(home) = std::env::var_os("HOME") {
        command.current_dir(home);
    }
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
    // sceneごとの画像資源 (DOM走査なので `/api/state` の応答時だけ計算する)。
    let scene_images: std::collections::HashMap<
        crate::ui::scene::SceneRef,
        Vec<serde_json::Value>,
    > = state
        .ui_scenes
        .scene_images()
        .into_iter()
        .map(|(scene_ref, images)| {
            let images: Vec<serde_json::Value> = images
                .iter()
                .map(|image| {
                    serde_json::json!({
                        "url": image.url,
                        "kind": image.kind,
                        "width": image.width,
                        "height": image.height,
                    })
                })
                .collect();
            (scene_ref, images)
        })
        .collect();
    let ui_scenes: Vec<serde_json::Value> = state
        .ui_scenes
        .debug_scenes()
        .into_iter()
        .map(|scene| {
            let scene_ref = crate::ui::scene::SceneRef {
                output: scene.output.clone(),
                layer: scene.layer.clone(),
                decoration: scene.decoration,
                notification: scene.notification.clone(),
                tile: scene.tile.clone(),
            };
            let images = scene_images.get(&scene_ref).cloned().unwrap_or_default();
            serde_json::json!({
                "output": scene.output,
                "sceneId": scene.scene_id,
                "layer": scene.layer,
                "decoration": scene.decoration,
                "notification": scene.notification,
                "tile": scene.tile,
                "focused": scene.focused,
                "hovered": scene.hovered,
                "wantsKeyboard": scene.wants_keyboard,
                "hasDocument": scene.has_document,
                "animating": scene.animating,
                "viewport": {
                    "width": scene.viewport_width,
                    "height": scene.viewport_height,
                    "scale": scene.viewport_scale,
                },
                "focusedTextLen": scene.focused_text_len,
                "images": images,
            })
        })
        .collect();
    let overlay_ime_target = state.overlay_ime_target.map(|target| {
        serde_json::json!({
            "sceneId": target.scene_id.value(),
            "generation": target.generation,
        })
    });
    // 接続中のlibinput device (DRMのみ)。実機のabsolute入力検証 (F1/F3) と
    // device→connector関連付けの観測に使うread-only情報。
    #[cfg(feature = "drm")]
    let input_devices: Vec<serde_json::Value> = state
        .input_devices
        .iter()
        .map(|device| {
            serde_json::json!({
                "name": device.name(),
                "sysname": device.sysname(),
                "connector": state
                    .input_device_connectors
                    .get(device.sysname())
                    .cloned(),
                "absolute": state
                    .absolute_input_devices
                    .contains(device.sysname()),
                "capabilities": input_capability_labels(|cap| device.has_capability(cap)),
            })
        })
        .collect();
    #[cfg(not(feature = "drm"))]
    let input_devices: Vec<serde_json::Value> = Vec::new();
    // 出力別layer (バー/パネル) の source policy と各出力の有効定義。
    let layer_outputs: Vec<serde_json::Value> = state
        .space
        .outputs()
        .map(|output| {
            let name = output.name();
            let layers: Vec<serde_json::Value> = state
                .layers
                .effective_specs(name.as_str())
                .into_iter()
                .map(|spec| {
                    serde_json::json!({
                        "id": spec.id,
                        "anchor": spec.anchor.as_str(),
                        "size": spec.size,
                        "input": spec.input,
                        "z": spec.z,
                    })
                })
                .collect();
            serde_json::json!({
                "output": name,
                "layers": layers,
            })
        })
        .collect();
    let layer_policy = serde_json::json!({
        "global": state.layers.global_ids(),
        "perOutput": state.layers.per_output_ids(),
        "outputs": layer_outputs,
    });
    let overlay_ime_client = state.ime_overlay.as_ref().map(|ime| {
        let debug = ime.debug();
        serde_json::json!({
            "wantActive": debug.want_active,
            "entered": debug.entered,
            "enabled": debug.enabled,
            "composing": debug.composing,
            "commitSerial": debug.commit_serial,
            "target": debug.target.map(|target| serde_json::json!({
                "sceneId": target.scene_id.value(),
                "generation": target.generation,
            })),
            "sessionTarget": debug.session_target.map(|target| serde_json::json!({
                "sceneId": target.scene_id.value(),
                "generation": target.generation,
            })),
            "pendingTarget": debug.pending_target.map(|target| serde_json::json!({
                "sceneId": target.scene_id.value(),
                "generation": target.generation,
            })),
        })
    });
    let overlay_ime_server = {
        use smithay::wayland::text_input::TextInputSeat;

        let dummy_id = state
            .protocols
            .ime_surface
            .as_ref()
            .map(|surface| surface.id());
        let focus = state.seat.text_input().focus();
        let focus_kind = match focus.as_ref() {
            None => "none",
            Some(surface) if dummy_id.as_ref() == Some(&surface.id()) => "overlay",
            Some(_) => "other",
        };
        let mut active_kind = "none";
        state
            .seat
            .text_input()
            .with_active_text_input(|_, surface| {
                active_kind = if dummy_id.as_ref() == Some(&surface.id()) {
                    "overlay"
                } else {
                    "other"
                };
            });
        serde_json::json!({
            "focus": focus_kind,
            "activeTextInput": active_kind,
        })
    };
    let asset_cache = ui::assets::cache_stats();
    let animation = state.animation_stats_json();
    // テーマ (E-3)。global / 出力別patch / 出力ごとの有効テーマを公開する。
    let theme_state = {
        let mut effective = serde_json::Map::new();
        for output in state.space.outputs() {
            effective.insert(
                output.name().to_string(),
                state.theme.effective(output.name().as_str()).to_json(),
            );
        }
        let mut value = state.theme.to_json();
        value["effective"] = serde_json::Value::Object(effective);
        value
    };
    // 窓ごとの装飾定義 (解決済みの `__nexus_on_decoration` 戻り値)。
    let mut decorations: Vec<serde_json::Value> = state
        .windows
        .window_decorations
        .iter()
        .map(|(id, spec)| {
            serde_json::json!({
                "window": id,
                "inset": spec.inset,
                "input": spec.input,
                "htmlLength": spec.html.len(),
            })
        })
        .collect();
    decorations.sort_by_key(|value| value["window"].as_u64().unwrap_or_default());
    // 通知 (E-5)。件数と各通知の要約を公開する。
    let notifications_state = state.notifications.to_json();
    // タイル (E-1c)。source policy と各出力の有効定義を公開する。
    let tile_outputs: Vec<serde_json::Value> = state
        .space
        .outputs()
        .map(|output| {
            let name = output.name();
            let tiles: Vec<serde_json::Value> = state
                .tiles
                .effective_specs(name.as_str())
                .into_iter()
                .map(|spec| {
                    serde_json::json!({
                        "id": spec.id,
                        "rect": {
                            "x": spec.rect.x,
                            "y": spec.rect.y,
                            "w": spec.rect.w,
                            "h": spec.rect.h,
                        },
                        "input": spec.input,
                        "z": spec.z,
                    })
                })
                .collect();
            serde_json::json!({
                "output": name,
                "tiles": tiles,
            })
        })
        .collect();
    let tile_policy = serde_json::json!({
        "global": state.tiles.global_ids(),
        "perOutput": state.tiles.per_output_ids(),
        "outputs": tile_outputs,
    });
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
        "uiScenes": ui_scenes,
        "decorations": decorations,
        "pointer": {
            "x": state.pointer_pos.x,
            "y": state.pointer_pos.y,
        },
        "idleInhibited": !state.inhibitors.is_empty(),
        "overlaySources": {
            "global": state.overlay.custom.is_some(),
            "perOutput": state.overlay.per_output_names(),
        },
        "layerSources": layer_policy,
        "tileSources": tile_policy,
        "overlayIme": {
            "active": state.overlay_ime_active,
            "target": overlay_ime_target,
            "client": overlay_ime_client,
            "server": overlay_ime_server,
        },
        "inputDevices": input_devices,
        "assetCache": {
            "entries": asset_cache.entries,
            "bytes": asset_cache.bytes,
            "hits": asset_cache.hits,
            "misses": asset_cache.misses,
            "evictions": asset_cache.evictions,
            "rejectedLarge": asset_cache.rejected_large,
            "rejectedPixels": asset_cache.rejected_pixels,
            "maxBytes": asset_cache.max_bytes,
            "maxEntries": asset_cache.max_entries,
            "maxFileBytes": asset_cache.max_file_bytes,
            "maxPixels": asset_cache.max_pixels,
        },
        "animation": animation,
        "theme": theme_state,
        "notifications": notifications_state,
        "notificationZone": notification_zone_json(state),
    })
    .to_string()
}

/// 通知ゾーン (通知が出る場所) の公開JSONを作る。
///
/// 出力ごとの矩形 (出力local logical px) と、通知ゾーン表示の有無を返す。
fn notification_zone_json(state: &NexusState) -> serde_json::Value {
    let outputs: Vec<serde_json::Value> = state
        .space
        .outputs()
        .map(|o| {
            let (w, h) = crate::outputs::logical_size(o);
            let rect = crate::notification::notification_zone_rect(w, h);
            serde_json::json!({
                "output": o.name(),
                "x": rect.loc.x,
                "y": rect.loc.y,
                "w": rect.size.w,
                "h": rect.size.h,
            })
        })
        .collect();
    serde_json::json!({
        "outputs": outputs,
        "width": crate::notification::ZONE_WIDTH,
        "height": crate::notification::ZONE_HEIGHT,
        "margin": crate::notification::MARGIN,
        "hint": state.render_flags.notification_zone_hint,
    })
}

/// libinput device capability を表示用ラベルへ変換する。
///
/// `DeviceCapability` は `#[non_exhaustive]` なので、列挙した
/// capabilityだけを静的にラベルへ写す。
#[cfg(feature = "drm")]
fn input_capability_labels<F>(has: F) -> Vec<&'static str>
where
    F: Fn(smithay::reexports::input::DeviceCapability) -> bool,
{
    use smithay::reexports::input::DeviceCapability;
    [
        (DeviceCapability::Keyboard, "keyboard"),
        (DeviceCapability::Pointer, "pointer"),
        (DeviceCapability::Touch, "touch"),
        (DeviceCapability::TabletTool, "tabletTool"),
        (DeviceCapability::TabletPad, "tabletPad"),
        (DeviceCapability::Gesture, "gesture"),
        (DeviceCapability::Switch, "switch"),
    ]
    .into_iter()
    .filter(|(cap, _)| has(*cap))
    .map(|(_, label)| label)
    .collect()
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

/// 外部IME (input-method-v2 / virtual-keyboard-v1) を許す実行ファイル。
///
/// これらグローバルを任意クライアントへ広告すると、キー入力の傍受
/// (input-method の keyboard grab) や任意キー注入 (virtual-keyboard) を
/// 許してしまう。既定では主要IMEのみに制限する。`NEXUS_IME_CLIENTS`
/// (カンマ区切り) で上書き、空文字なら一切許可しない。各項目は起動時に
/// PATH/絶対パスからcanonical path + device/inode + metadataへ解決する。
fn allowed_ime_clients() -> Arc<Vec<privileged::ExecutableIdentity>> {
    let list = std::env::var("NEXUS_IME_CLIENTS")
        .unwrap_or_else(|_| "fcitx5,fcitx,ibus-daemon,ibus".to_string());
    let entries: Vec<String> = list
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let resolved = privileged::resolve_allowlist(&entries);
    for unresolved in &resolved.unresolved {
        tracing::warn!("NEXUS_IME_CLIENTS: unresolved entry {unresolved}");
    }
    Arc::new(resolved.identities)
}

/// 環境変数 `name` がフラグとして有効か。
///
/// 値が `1` または `true` のときだけ有効。変数が「存在する」だけでは
/// 有効にならない (`NEXUS_INSPECT=0` で有効になる 等を避ける)。
pub(crate) fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// 環境変数 `name` のカンマ区切り実行ファイル許可リスト。
///
/// 各項目は起動時にPATH/絶対パスからcanonical path + device/inode + metadataへ
/// 解決する。未設定・空文字は **空リスト** (= 誰も許可しない) とする。
/// 個別の解決失敗はその項目だけを無効化し、他の有効項目は維持する。
fn client_allowlist(name: &str) -> Arc<Vec<privileged::ExecutableIdentity>> {
    let list = std::env::var(name).unwrap_or_default();
    let entries: Vec<String> = list
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let resolved = privileged::resolve_allowlist(&entries);
    for unresolved in &resolved.unresolved {
        tracing::warn!("{name}: unresolved entry {unresolved}");
    }
    Arc::new(resolved.identities)
}

/// グローバル向けの実行ファイル許可リストフィルタ。
///
/// `env_name` に列挙したcanonical path + device/inode + metadataを持つ
/// クライアントだけがグローバルを買える。**未設定なら誰も買えない** (fail-closed)。
///
/// data-control (クリップボードを非フォーカスで読める) や session-lock
/// (画面をロックできる) は、任意のクライアントに晒すと DoS・フィッシングに
/// なる。既定で無効にしておき、必要な場合だけ明示的に許可する。
fn allowlist_client_filter(
    env_name: &'static str,
    display_handle: DisplayHandle,
) -> impl Fn(&Client) -> bool + Send + Sync + 'static {
    let allowed = client_allowlist(env_name);
    if allowed.is_empty() {
        tracing::warn!(
            "{env_name} is not set; the global is disabled for every client (fail-closed)"
        );
    } else {
        tracing::info!("{env_name}: resolved {} executable(s)", allowed.len());
    }
    move |client: &Client| {
        let Ok(creds) = client.get_credentials(&display_handle) else {
            return false;
        };
        let ok = privileged::client_exe_allowed(creds.pid, &allowed);
        if !ok {
            tracing::debug!("{env_name}: denied client pid={}", creds.pid);
        }
        ok
    }
}

/// IME系グローバル (`zwp_input_method_manager_v2` / `zwp_virtual_keyboard_manager_v1`)
/// を広告してよいクライアントかを判定するフィルタを作る。
fn ime_global_filter(
    display_handle: DisplayHandle,
    allowed: Arc<Vec<privileged::ExecutableIdentity>>,
) -> impl Fn(&Client) -> bool + Send + Sync + 'static {
    move |client: &Client| {
        let Ok(creds) = client.get_credentials(&display_handle) else {
            return false;
        };
        let ok = privileged::client_exe_allowed(creds.pid, &allowed);
        if !ok {
            tracing::debug!("ime global denied for client pid={}", creds.pid);
        }
        ok
    }
}

/// キーボードフォーカスだけを変更する。
///
/// session-lock中はlock surface以外へのfocus変更を許可しないため、selection
/// focusを変えずisolate/restoreできる内部helperを分離する。
pub(crate) fn set_keyboard_focus_only(state: &mut NexusState, focus: Option<WlSurface>) {
    state.style_dirty = true;
    state.decoration_dirty = true;
    let serial = SERIAL_COUNTER.next_serial();
    if let Some(kb) = state.seat.get_keyboard() {
        kb.set_focus(state, focus.clone(), serial);
    }
}

/// キーボードフォーカスを変更し、data-device / primary-selection のフォーカスも追従させる。
fn set_keyboard_focus(state: &mut NexusState, focus: Option<WlSurface>) {
    // lock中も通常windowへfocusを奪わせない。lock surfaceだけがkeyboard focusを持てる。
    if state.session_lock.active() && !session_lock::is_lock_surface(state, focus.as_ref()) {
        return;
    }
    set_keyboard_focus_only(state, focus.clone());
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
    /// 出力の `wl_output` global (D-2のdisable/enableで破棄/再生成する)。
    global: GlobalId,
    display_handle: DisplayHandle,
}

impl backend::Backend for WinitBackend {
    fn refresh_hz(&self) -> i32 {
        self.refresh_hz
    }

    /// 出力のenable/disableをsoftware相当で適用する (D-2)。
    ///
    /// winitにはphysical outputの概念がないため、Spaceからのunmap/mapと
    /// `wl_output` globalの破棄/再生成が相当処理になる。
    fn apply_output_toggle(
        &mut self,
        state: &mut NexusState,
        output: &Output,
        enable: bool,
    ) -> backend::OutputToggleResult {
        if output != &self.output {
            return backend::OutputToggleResult::Failed(format!(
                "output {} is not managed by the winit backend",
                output.name()
            ));
        }
        if enable {
            self.global = output.create_global::<NexusState>(&self.display_handle);
            let location = output.current_location();
            output.change_current_state(None, None, None, Some(location));
            state.space.map_output(output, location);
            tracing::info!("winit: output {} enabled", output.name());
        } else {
            state.space.unmap_output(output);
            self.display_handle
                .remove_global::<NexusState>(self.global.clone());
            tracing::info!("winit: output {} disabled", output.name());
        }
        backend::OutputToggleResult::Applied
    }

    /// 毎周のbackend固有処理。output-managementのenable/disable要求を
    /// 処理する (D-2)。
    fn reconcile_outputs(&mut self, state: &mut NexusState) -> bool {
        backend::process_output_toggles(self, state);
        false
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
    if !env_flag("NEXUS_NO_FULLSCREEN") {
        backend
            .window()
            .set_fullscreen(Some(::winit::window::Fullscreen::Borderless(None)));
        tracing::info!("winit fullscreen requested (borderless)");
    }
    tracing::info!("winit size: {:?}", backend.window_size());

    // フラクショナルスケール (物理px ↔ 論理px)。既定1.0。0.5〜4.0に制限。
    let output_scale = std::env::var("NEXUS_SCALE")
        .ok()
        .and_then(|value| outputs::parse_scale(&value))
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
    let output_global = output.create_global::<NexusState>(&display_handle);
    // winitのGL座標補正はrendererのframe transformだけで行う。outputの
    // current_transformはWaylandクライアントへ広告する実際のmonitor transform
    // であり、renderer補正のFlipped180を混在させるとpointer→DOM routingが
    // 180度反転してしまう。
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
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
        let html = default_overlay_html(size.w, size.h, 1.0);
        let rendered = eng
            .ensure_html(&html, size.w as u32, size.h as u32, 1.0)
            .ok()
            .and_then(|_| {
                eng.dom_set_text("#nexus-window-count", "2 window(s)");
                eng.dom_set_text("#nexus-clock", &current_jst_hhmm());
                eng.render_html(&html, size.w as u32, size.h as u32, 1.0)
            });
        match rendered {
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

    // JSの `Nexus.outputs()` が起動直後から出力一覧とscene IDを返すようにする。
    // registryを先に同期し、scene未生成の`sceneId: null`を起動時に公開しない。
    // (JS設定の読み込みは NexusJs::new() 内で行われるため、その前に
    //  出力スナップショットを投入する)
    state.prepare_ui_scenes();
    js::set_outputs(state.output_infos());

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
        global: output_global,
        display_handle: display_handle.clone(),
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
    pub(crate) fn step<F>(
        &mut self,
        state: &mut NexusState,
        js: &mut js::NexusJs,
        mut reconcile_outputs: F,
    ) -> CoreStep
    where
        F: FnMut(&mut NexusState),
    {
        // closing fadeの期限切れは描画バックエンドから独立して回収する。
        // headlessでも必ず実行し、複数出力で片方だけ先に消さない。
        if state.windows.expire_closing(std::time::Instant::now()) {
            state.redraw_dirty = true;
        }

        // 通知のTTL切れも描画バックエンドから独立して回収する (headlessでも動く)。
        let expired_notifications = state.notifications.expire(std::time::Instant::now());
        if !expired_notifications.is_empty() {
            for id in &expired_notifications {
                tracing::info!("notification expired: id={id}");
                js::emit_notification_dismissed(id, "expired");
            }
            js::set_notifications_snapshot(state.notifications.to_json().to_string());
            state.redraw_dirty = true;
        }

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

        // アニメーションtimeline: 予算付きでstyle更新を適用する。
        // (完了したtimelineはJSへ `timeline-done` イベントで通知する)
        let completed = state.tick_timeline(std::time::Instant::now());
        state.timeline_done.extend(completed);
        let timeline_done = std::mem::take(&mut state.timeline_done);
        for id in timeline_done {
            js::emit(serde_json::json!({ "type": "timeline-done", "id": id }));
        }
        // JSからも予算・reduceMotion・easingを観測できるようにする。
        js::set_animation_state(state.animation_stats_json().to_string());

        // 疑似input requestを取得した後にbackend outputをもう一度同期する。
        // producerが「control file/udev stateを更新 → /api/inputをenqueue」した
        // 順では、この線形化点より前へ古いoutput/documentへinputをrouteしない。
        reconcile_outputs(state);

        // JSがoverlay sourceを変更した直後にもregistryへdocument更新を反映する。
        // physical renderは準備済みdocumentだけを描くため、source/size lifecycleを
        // render pathが迂回しない。
        state.prepare_ui_scenes();

        // /api/input の疑似入力をJSフックへ流す (テスト・自動化用)。
        let mut synthetic_input = false;
        while let Some(raw) = state.pending_inputs.pop_front() {
            synthetic_input = true;
            input::handle_synthetic_input(state, js, &raw);
        }

        // レイアウト (JSまたは内蔵グリッド) とper-windowスタイル/装飾を必要な時だけ解決する。
        layout_step(state, js);
        style_step(state, js);
        decoration::decoration_step(state, js);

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
            js::set_tiles_snapshot(js::tile_specs_json(state));
            js::set_notification_zone_snapshot(notification_zone_json(state).to_string());
        }

        let windows_now = state.space.elements().count();
        state.mark_anim.tick(std::time::Instant::now());
        let time_busy = frame_busy
            || state.ui_scenes.any_animating()
            || state.anim.has_active()
            || state.mark_anim.has_active()
            || state.timeline.has_active()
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
                .ui_scenes
                .set_base_url(Some(format!("file://{}", index.display())));
            state.overlay.set_custom(Some(html));
            state.ui_scenes.mark_dirty();
            tracing::info!("template ui loaded: {}", index.display());
        }
    }
}

/// 窓装飾 scene が載っている出力を返す。
///
/// 装飾 scene は窓の出力に居住するため、明示outputが無い DOM / timeline
/// request では窓の位置から出力を解決する。
fn decoration_output(state: &NexusState, window_id: u32) -> Option<Output> {
    let (win, _) = crate::layout::window_by_id(state, window_id)?;
    state.space.outputs_for_element(&win).into_iter().next()
}

/// `Nexus.dom.*` の対象scene出力一式。
///
/// - `decoration` 指定: その窓が載っている出力 (1つ)。
/// - `layer` 指定: そのlayer scene を持つ出力すべて。global layer は
///   全出力に生成されるため、全出力へ適用する (片方だけ更新されるのを
///   避ける)。`output` を明示した場合はその出力だけ。
/// - 其它: focused scene → active output の順 (1つ)。
///
/// 対象sceneが存在しない出力は `apply_dom_mutation_target` が no-op に
/// なるため、戻り値が空でも other output へ適用されることがある。
fn dom_target_outputs(
    state: &NexusState,
    request: &serde_json::Value,
    decoration: Option<u32>,
    layer: Option<&str>,
    tile: Option<&str>,
) -> Vec<Output> {
    // 出力名を明示的に指定された場合、まずシーンから解決し、
    // シーン未作成時はスペースの出力一覧から直接解決する。
    let explicit = request
        .get("output")
        .and_then(|value| value.as_str())
        .and_then(|name| {
            state
                .ui_scenes
                .output_by_name(name)
                .or_else(|| state.space.outputs().find(|o| o.name() == name).cloned())
        });
    if let Some(window_id) = decoration {
        return decoration_output(state, window_id).into_iter().collect();
    }
    if let Some(tile_id) = tile {
        if let Some(output) = explicit {
            return vec![output];
        }
        let outputs = state.ui_scenes.outputs_for_tile(tile_id);
        if !outputs.is_empty() {
            return outputs;
        }
        // タイル scene が無ければ focused → active output を試す
        // (対象sceneが無いので no-op になる)。
        return state
            .ui_scenes
            .focused_output()
            .or_else(|| crate::outputs::focused(state))
            .into_iter()
            .collect();
    }
    if let Some(layer_id) = layer {
        if let Some(output) = explicit {
            return vec![output];
        }
        let outputs = state.ui_scenes.outputs_for_layer(layer_id);
        if !outputs.is_empty() {
            return outputs;
        }
        // layer scene が無ければ focused → active output を試す
        // (対象sceneが無いので no-op になる)。
        return state
            .ui_scenes
            .focused_output()
            .or_else(|| crate::outputs::focused(state))
            .into_iter()
            .collect();
    }
    explicit
        .or_else(|| state.ui_scenes.focused_output())
        .or_else(|| crate::outputs::focused(state))
        .into_iter()
        .collect()
}

/// style update (timeline / DOM) の対象scene種別を解決する。
///
/// `decoration` (window id) が最優先で、次に `tile`、`layer`、無ければ overlay。
fn style_update_target<'a>(
    decoration: Option<u32>,
    tile: Option<&'a str>,
    layer: Option<&'a str>,
) -> crate::ui::scene::SceneTarget<'a> {
    match (decoration, tile, layer) {
        (Some(window_id), _, _) => crate::ui::scene::SceneTarget::Decoration(window_id),
        (None, Some(tile), _) => crate::ui::scene::SceneTarget::Tile(tile),
        (None, None, Some(layer)) => crate::ui::scene::SceneTarget::Layer(layer),
        (None, None, None) => crate::ui::scene::SceneTarget::Overlay,
    }
}

/// timeline の style 更新対象sceneを選ぶ。
///
/// 明示outputがあればそのscene、窓装飾を指定するならその窓の出力、
/// 未指定なら focused scene → active output の順。
fn timeline_target_output(state: &NexusState, update: &timeline::StyleUpdate) -> Option<Output> {
    if let Some(name) = update.output.as_deref() {
        return state.ui_scenes.output_by_name(name);
    }
    if let Some(window_id) = update.decoration {
        return decoration_output(state, window_id);
    }
    state
        .ui_scenes
        .focused_output()
        .or_else(|| crate::outputs::focused(state))
}

/// timeline の style 更新をsceneへ適用する。
fn apply_timeline_update(state: &mut NexusState, update: &timeline::StyleUpdate) -> bool {
    let Some(output) = timeline_target_output(state, update) else {
        return false;
    };
    let target = style_update_target(
        update.decoration,
        update.tile.as_deref(),
        update.layer.as_deref(),
    );
    let changed = state
        .ui_scenes
        .apply_dom_mutation_target(&output, target, |engine| {
            engine.dom_set_style(&update.selector, &update.prop, &update.value)
        });
    if changed {
        state.redraw_dirty = true;
    }
    changed
}

/// `Nexus.timeline({...})` の宣言を適用する。
///
/// reduceMotion 有効時は最終値を即時適用して完了扱いにする。
fn start_timeline(state: &mut NexusState, json: &str) {
    let Ok(spec) = serde_json::from_str::<timeline::TimelineSpec>(json) else {
        tracing::warn!("timeline: invalid spec");
        return;
    };
    let id = spec.id.trim().to_string();
    if id.is_empty() {
        tracing::warn!("timeline: missing id");
        return;
    }
    let default_easing = state.anim_config.easing;
    let tracks: Vec<timeline::TimelineTrack> = spec
        .tracks
        .iter()
        .filter_map(|track| track.to_track(default_easing))
        .collect();
    if tracks.is_empty() {
        tracing::warn!("timeline {id}: no valid tracks");
        // 完了扱いにしてJSのPromiseを解決させる (握りつぶさない)。
        state.timeline.complete_immediately(&id);
        state.timeline_done.push(id);
        return;
    }
    if state.anim_config.reduced_motion {
        // reduceMotion: 補間せず最終値を即時適用する。
        for track in &tracks {
            apply_timeline_update(state, &track.final_update());
        }
        state.timeline.complete_immediately(&id);
        state.timeline_done.push(id);
        return;
    }
    let started = state.timeline.start(&id, tracks, std::time::Instant::now());
    if started {
        tracing::info!(
            "timeline started: id={id} tracks={}",
            state.timeline.active_tracks()
        );
        state.redraw_dirty = true;
    } else {
        tracing::warn!("timeline {id}: rejected");
    }
}

/// `Nexus.dom.*` の変更要求を対象sceneのUIエンジンへ適用する。
fn apply_dom(state: &mut NexusState, json: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    let op = v.get("op").and_then(|s| s.as_str()).unwrap_or("");
    // 窓装飾 scene を対象にする場合は decoration (window id) を指定する。
    let decoration = v
        .get("decoration")
        .and_then(|n| n.as_u64())
        .map(|n| n as u32);
    // 出力別 layer scene を対象にする場合は layer (layer id) を指定する。
    let layer = v
        .get("layer")
        .and_then(|s| s.as_str())
        .filter(|id| !id.is_empty());
    // カスタムタイル scene を対象にする場合は tile (タイル id) を指定する。
    let tile = v
        .get("tile")
        .and_then(|s| s.as_str())
        .filter(|id| !id.is_empty());
    let outputs = dom_target_outputs(state, &v, decoration, layer, tile);
    if outputs.is_empty() {
        return false;
    }
    // source変更直後のDOM requestでも対象sceneの現行documentへ適用する。
    let had_focus = state.ui_scenes.focused_id();
    if decoration.is_none() && layer.is_none() && tile.is_none() {
        state.ensure_ui_scene_document(&outputs[0]);
    }
    if had_focus.is_some() && state.ui_scenes.focused_id().is_none() {
        state.sync_overlay_ime();
    }

    let target = style_update_target(decoration, tile, layer);

    // focus は global focus が一つしか無いため、最初の出力だけを対象にする。
    let targets: &[Output] = if op == "focus" {
        &outputs[..1]
    } else {
        &outputs[..]
    };
    let mut changed = false;
    for output in targets {
        changed |= apply_dom_to_scene(state, output, target, op, &v);
    }
    // mutationでfocused inputが削除・disableされた場合もIME recipientを
    // 更新する。generationはregistryがmutation前後で同期済み。panicを
    // isolateしたmutationでもfocus喪失を検知できるよう、常に同期する。
    state.sync_overlay_ime();
    if changed {
        state.redraw_dirty = true;
    }
    changed
}

/// DOM mutation 1件を対象 scene の engine へ適用する。
fn apply_dom_to_scene(
    state: &mut NexusState,
    output: &Output,
    target: crate::ui::scene::SceneTarget<'_>,
    op: &str,
    v: &serde_json::Value,
) -> bool {
    let sel = v.get("selector").and_then(|s| s.as_str()).unwrap_or("");
    if op == "focus" {
        let result = state.ui_scenes.dom_focus_target(output, target, sel);
        if result.changed {
            // dom_focus_target 側で対象 scene の render がdirty化される。
            state.sync_overlay_ime();
            state.redraw_dirty = true;
        }
        return result.changed;
    }
    state
        .ui_scenes
        .apply_dom_mutation_target(output, target, |engine| apply_dom_op(engine, op, v))
}

/// `Nexus.dom.request` の op を engine へ適用する。
fn apply_dom_op(
    engine: &mut crate::ui::blitz::BlitzEngine,
    op: &str,
    v: &serde_json::Value,
) -> bool {
    let sel = v.get("selector").and_then(|s| s.as_str()).unwrap_or("");
    match op {
        "setStyle" => {
            let prop = v.get("prop").and_then(|s| s.as_str()).unwrap_or("");
            let value = v.get("value").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_set_style(sel, prop, value)
        }
        "setText" => {
            let text = v.get("text").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_set_text(sel, text)
        }
        "setHtml" => {
            let html = v.get("html").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_set_inner_html(sel, html)
        }
        "setAttribute" => {
            let name = v.get("name").and_then(|s| s.as_str()).unwrap_or("");
            let value = v.get("value").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_set_attribute(sel, name, value)
        }
        "removeAttribute" => {
            let name = v.get("name").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_remove_attribute(sel, name)
        }
        "addClass" => {
            let class = v.get("class").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_add_class(sel, class)
        }
        "removeClass" => {
            let class = v.get("class").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_remove_class(sel, class)
        }
        "toggleClass" => {
            let class = v.get("class").and_then(|s| s.as_str()).unwrap_or("");
            engine.dom_toggle_class(sel, class)
        }
        "scrollBy" => {
            let dx = v.get("dx").and_then(|n| n.as_f64()).unwrap_or(0.0);
            let dy = v.get("dy").and_then(|n| n.as_f64()).unwrap_or(0.0);
            engine.dom_scroll(sel, dx, dy)
        }
        _ => false,
    }
}

/// `Nexus.notify(spec)` / `POST /api/notify` の要求を適用する (E-5)。
///
/// 不正な spec は **拒否して前の状態を保つ** (テーマの atomic patch と同じ契約)。
fn apply_notification_request(state: &mut NexusState, json: &str) {
    let value = match serde_json::from_str::<serde_json::Value>(json) {
        Ok(value) => value,
        Err(e) => {
            tracing::warn!("notification rejected: invalid JSON ({e})");
            return;
        }
    };
    let mut spec = match notification::NotificationSpec::from_json(&value) {
        Ok(spec) => spec,
        Err(e) => {
            tracing::warn!("notification rejected: {e}");
            return;
        }
    };
    // 出力未指定の通知は、**追加した時点** のアクティブ出力へ固定する。
    // (毎フレーム解決すると、ポインタ移動で通知が画面間を移動してしまう)
    let active = crate::layout::active_output(state).map(|o| o.name().to_string());
    notification::resolve_target_output(&mut spec, active.as_deref());
    match state.notifications.push(&spec) {
        Ok(outcome) => {
            tracing::info!(
                "notification added: id={} output={:?} priority={}",
                outcome.id,
                spec.output,
                spec.priority
            );
            js::set_notifications_snapshot(state.notifications.to_json().to_string());
            js::emit_notification_added(&outcome.id, spec.output.as_deref(), spec.priority);
            if let Some(dropped) = outcome.dropped.as_deref() {
                // 上限超過で捨てられた通知は消えたのと同じ扱いにする。
                tracing::warn!("notification dropped (limit reached): id={dropped}");
                js::emit_notification_dismissed(dropped, "dropped");
            }
            state.redraw_dirty = true;
        }
        Err(e) => tracing::warn!("notification rejected: {e}"),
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
                js::JsRequest::AppendWindowRules(json) => match rules::parse_rules(&json) {
                    Ok(rules) => {
                        tracing::info!("bridge window rules appended: {}", rules.len());
                        state.bridge_rules.extend(rules);
                        state.apply_window_rules_to_all();
                        state.layout_dirty = true;
                        state.redraw_dirty = true;
                    }
                    Err(e) => tracing::warn!("bridge window rules rejected: {e}"),
                },
                js::JsRequest::ClearBridgeRules => {
                    tracing::info!("bridge window rules cleared");
                    state.bridge_rules.clear();
                    state.apply_window_rules_to_all();
                    state.layout_dirty = true;
                    state.redraw_dirty = true;
                }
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
                js::JsRequest::Timeline(json) => start_timeline(state, &json),
                js::JsRequest::CancelTimeline(id) => {
                    if state.timeline.cancel(&id) {
                        tracing::info!("timeline cancelled: {id}");
                        state.redraw_dirty = true;
                    }
                }
                js::JsRequest::ResetAppliedState => reset_applied_state(state),
                js::JsRequest::Dom(json, reply) => {
                    let changed = apply_dom(state, &json);
                    if changed {
                        state.redraw_dirty = true;
                    }
                    // JS側のPromiseへ適用結果を返す。
                    let _ = reply.send(changed);
                }
                js::JsRequest::Overlay(html) => {
                    if html.is_empty() {
                        state.overlay.set_custom(None);
                        tracing::info!("overlay source: built-in default");
                    } else {
                        tracing::info!("overlay source: custom HTML ({} bytes)", html.len());
                        state.overlay.set_custom(Some(html));
                    }
                    state.ui_scenes.mark_dirty();
                    state.redraw_dirty = true;
                }
                js::JsRequest::OverlayFor(name, html) => {
                    if html.is_empty() {
                        state.overlay.set_for_output(&name, None);
                        tracing::info!("per-output overlay cleared: {name}");
                    } else {
                        tracing::info!("per-output overlay: {name} ({} bytes)", html.len());
                        state.overlay.set_for_output(&name, Some(html));
                    }
                    if let Some(output) = state.ui_scenes.output_by_name(&name) {
                        state.ui_scenes.mark_dirty_output(&output);
                    } else {
                        state.ui_scenes.mark_dirty_output_name(&name);
                    }
                    state.redraw_dirty = true;
                }
                js::JsRequest::Layer(id, spec_json) => {
                    match parse_layer_spec(&id, &spec_json) {
                        Ok(None) => {
                            state.layers.set_global(&id, None);
                            tracing::info!("layer removed: {id}");
                        }
                        Ok(Some(spec)) => {
                            tracing::info!(
                                "layer set: id={} anchor={} size={} input={} z={} ({} bytes)",
                                spec.id,
                                spec.anchor.as_str(),
                                spec.size,
                                spec.input,
                                spec.z,
                                spec.html.len()
                            );
                            state.layers.set_global(&id, Some(spec));
                        }
                        Err(e) => tracing::warn!("layer rejected: {e}"),
                    }
                    state.ui_scenes.mark_dirty();
                    state.redraw_dirty = true;
                }
                js::JsRequest::LayerFor(name, id, spec_json) => {
                    match parse_layer_spec(&id, &spec_json) {
                        Ok(None) => {
                            state.layers.set_for_output(&name, &id, None);
                            tracing::info!("per-output layer cleared: {name} id={id}");
                        }
                        Ok(Some(spec)) => {
                            tracing::info!(
                                "per-output layer set: output={} id={} anchor={} size={} input={} z={}",
                                name,
                                spec.id,
                                spec.anchor.as_str(),
                                spec.size,
                                spec.input,
                                spec.z
                            );
                            state.layers.set_for_output(&name, &id, Some(spec));
                        }
                        Err(e) => tracing::warn!("per-output layer rejected: {e}"),
                    }
                    if let Some(output) = state.ui_scenes.output_by_name(&name) {
                        state.ui_scenes.mark_dirty_output(&output);
                    } else {
                        state.ui_scenes.mark_dirty_output_name(&name);
                    }
                    state.redraw_dirty = true;
                }
                js::JsRequest::Tile(id, spec_json) => {
                    match parse_tile_spec(&id, &spec_json) {
                        Ok(None) => {
                            state.tiles.set_global(&id, None);
                            tracing::info!("tile removed: {id}");
                        }
                        Ok(Some(spec)) => {
                            tracing::info!(
                                "tile set: id={} rect={},{} {}x{} input={} z={} ({} bytes)",
                                spec.id,
                                spec.rect.x,
                                spec.rect.y,
                                spec.rect.w,
                                spec.rect.h,
                                spec.input,
                                spec.z,
                                spec.html.len()
                            );
                            state.tiles.set_global(&id, Some(spec));
                        }
                        Err(e) => tracing::warn!("tile rejected: {e}"),
                    }
                    state.ui_scenes.mark_dirty();
                    state.redraw_dirty = true;
                }
                js::JsRequest::TileFor(name, id, spec_json) => {
                    match parse_tile_spec(&id, &spec_json) {
                        Ok(None) => {
                            state.tiles.set_for_output(&name, &id, None);
                            tracing::info!("per-output tile cleared: {name} id={id}");
                        }
                        Ok(Some(spec)) => {
                            tracing::info!(
                                "per-output tile set: output={} id={} rect={},{} {}x{} input={} z={}",
                                name,
                                spec.id,
                                spec.rect.x,
                                spec.rect.y,
                                spec.rect.w,
                                spec.rect.h,
                                spec.input,
                                spec.z
                            );
                            state.tiles.set_for_output(&name, &id, Some(spec));
                        }
                        Err(e) => tracing::warn!("per-output tile rejected: {e}"),
                    }
                    if let Some(output) = state.ui_scenes.output_by_name(&name) {
                        state.ui_scenes.mark_dirty_output(&output);
                    } else {
                        state.ui_scenes.mark_dirty_output_name(&name);
                    }
                    state.redraw_dirty = true;
                }
                js::JsRequest::Theme(json) => {
                    match serde_json::from_str::<serde_json::Value>(&json) {
                        Ok(patch) => match state.theme.set_global(&patch) {
                            Ok(()) => {
                                state.apply_theme(None);
                                js::set_theme_snapshot(state.theme.to_json().to_string());
                                js::emit_theme_changed("global", &state.theme.to_json());
                                tracing::info!("theme: global theme updated");
                            }
                            Err(e) => tracing::warn!("theme rejected: {e}"),
                        },
                        Err(e) => tracing::warn!("theme rejected: invalid JSON ({e})"),
                    }
                    state.redraw_dirty = true;
                }
                js::JsRequest::ThemeFor(name, json) => {
                    match serde_json::from_str::<serde_json::Value>(&json) {
                        Ok(patch) => match state.theme.set_for_output(&name, &patch) {
                            Ok(()) => {
                                state.apply_theme(Some(&name));
                                js::set_theme_snapshot(state.theme.to_json().to_string());
                                js::emit_theme_changed(&name, &state.theme.to_json());
                                tracing::info!("theme: per-output theme updated: {name}");
                            }
                            Err(e) => tracing::warn!("theme rejected for {name}: {e}"),
                        },
                        Err(e) => {
                            tracing::warn!("theme rejected for {name}: invalid JSON ({e})")
                        }
                    }
                    state.redraw_dirty = true;
                }
                js::JsRequest::Notify(json) => {
                    apply_notification_request(state, &json);
                }
                js::JsRequest::NotifyDismiss(id) => {
                    if state.notifications.dismiss(&id) {
                        tracing::info!("notification dismissed: id={id}");
                        js::set_notifications_snapshot(state.notifications.to_json().to_string());
                        js::emit_notification_dismissed(&id, "dismissed");
                        state.redraw_dirty = true;
                    } else {
                        tracing::warn!("notification dismiss: unknown id={id}");
                    }
                }
                js::JsRequest::ReloadConfig => {}
                js::JsRequest::Inspect(on) => {
                    state.inspect = on;
                    state.redraw_dirty = true;
                    tracing::info!("inspector HUD: {}", if on { "on" } else { "off" });
                }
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

#[cfg(all(test, feature = "drm"))]
mod input_device_tests {
    use super::input_capability_labels;
    use smithay::reexports::input::DeviceCapability;

    #[test]
    fn capability_labels_are_filtered_and_ordered() {
        let labels = input_capability_labels(|cap| {
            matches!(cap, DeviceCapability::Touch | DeviceCapability::Pointer)
        });
        assert_eq!(labels, vec!["pointer", "touch"]);
    }

    #[test]
    fn capability_labels_can_be_empty() {
        assert!(input_capability_labels(|_| false).is_empty());
    }
}

#[cfg(test)]
mod layer_spec_tests {
    use super::parse_layer_spec;
    use crate::layer::LayerAnchor;

    #[test]
    fn empty_and_null_spec_mean_remove() {
        assert!(parse_layer_spec("bar", "").unwrap().is_none());
        assert!(parse_layer_spec("bar", "   ").unwrap().is_none());
        assert!(parse_layer_spec("bar", "null").unwrap().is_none());
    }

    #[test]
    fn defaults_are_applied() {
        let spec = parse_layer_spec("bar", "{}").unwrap().expect("spec");
        assert_eq!(spec.id, "bar");
        assert_eq!(spec.html, "");
        assert_eq!(spec.anchor, LayerAnchor::Top);
        assert_eq!(spec.size, 32);
        assert!(spec.input);
        assert_eq!(spec.z, 0);
    }

    #[test]
    fn full_spec_is_parsed() {
        let spec = parse_layer_spec(
            "dock",
            r#"{"html":"<b>x</b>","anchor":"bottom","size":48,"input":false,"z":-3}"#,
        )
        .unwrap()
        .expect("spec");
        assert_eq!(spec.id, "dock");
        assert_eq!(spec.html, "<b>x</b>");
        assert_eq!(spec.anchor, LayerAnchor::Bottom);
        assert_eq!(spec.size, 48);
        assert!(!spec.input);
        assert_eq!(spec.z, -3);
    }

    #[test]
    fn invalid_spec_is_rejected() {
        assert!(parse_layer_spec("", "{}").is_err());
        assert!(parse_layer_spec("bar", "not json").is_err());
        assert!(parse_layer_spec("bar", "[1,2]").is_err());
        assert!(parse_layer_spec("bar", r#"{"anchor":"center"}"#).is_err());
        assert!(parse_layer_spec("bar", r#"{"html":123}"#).is_err());
        assert!(parse_layer_spec("bar", r#"{"input":"yes"}"#).is_err());
        assert!(parse_layer_spec("bar", r#"{"size":"wide"}"#).is_err());
    }

    #[test]
    fn size_is_clamped_to_the_policy_limit() {
        let spec = parse_layer_spec("bar", r#"{"size":100000}"#)
            .unwrap()
            .expect("spec");
        assert_eq!(spec.size, 512);
    }
}

#[cfg(test)]
mod scene_target_tests {
    use super::style_update_target;
    use crate::ui::scene::SceneTarget;

    #[test]
    fn decoration_target_wins_over_layer_and_overlay() {
        assert!(matches!(
            style_update_target(Some(7), None, None),
            SceneTarget::Decoration(7)
        ));
        assert!(matches!(
            style_update_target(Some(7), None, Some("bar")),
            SceneTarget::Decoration(7)
        ));
        assert!(matches!(
            style_update_target(Some(7), Some("tile"), Some("bar")),
            SceneTarget::Decoration(7)
        ));
    }

    #[test]
    fn tile_target_is_used_without_decoration() {
        assert!(matches!(
            style_update_target(None, Some("tile"), None),
            SceneTarget::Tile("tile")
        ));
        // tile は layer より優先する。
        assert!(matches!(
            style_update_target(None, Some("tile"), Some("bar")),
            SceneTarget::Tile("tile")
        ));
    }

    #[test]
    fn layer_target_is_used_without_decoration() {
        assert!(matches!(
            style_update_target(None, None, Some("bar")),
            SceneTarget::Layer("bar")
        ));
    }

    #[test]
    fn overlay_is_the_default_target() {
        assert!(matches!(
            style_update_target(None, None, None),
            SceneTarget::Overlay
        ));
    }
}

#[cfg(test)]
mod keybind_tests {
    use super::{parse_keybinds, KeyMods};
    use crate::keybinds::{mods_match, KeyAction};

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

/// systemd-logind に idle inhibit (suspend/idle 抑制) を要求する (D-8)。
///
/// `systemd-inhibit --what=idle:sleep --mode=block` をバックグラウンドで
/// 起動し、そのプロセスが生きている間はシステムの idle/suspend を抑制する。
/// 解除は kill + wait で行う (プロセス終了で inhibit も解除される)。
///
/// 戻り値は抑制プロセスの Child (解除時に kill+wait してゾンビ化を防ぐ)。
fn logind_start_idle_inhibit() -> Option<std::process::Child> {
    let child = Command::new("systemd-inhibit")
        .args([
            "--what=idle:sleep",
            "--who=nexus-compositor",
            "--why=idle inhibit (wayland client)",
            "--mode=block",
            "sleep",
            "infinity",
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match child {
        Ok(child) => {
            let pid = child.id();
            tracing::info!("idle inhibit: systemd-inhibit を起動しました (pid={pid})");
            Some(child)
        }
        Err(e) => {
            tracing::warn!("idle inhibit: systemd-inhibit の起動に失敗: {e}");
            None
        }
    }
}

/// idle inhibit 状態を systemd-logind に反映する (D-8)。
///
/// `inhibited=true` で systemd-inhibit (idle:sleep) を起動し、
/// `false` で kill+wait して解除する。Child は `state.idle_inhibit_child`
/// に保持し、ゾンビ化を防ぐ。起動直後に即座に終了した場合 (polkit 拒否等)
/// も try_wait で回収して状態をリセットする。
pub(crate) fn logind_set_idle_inhibited(state: &mut NexusState, inhibited: bool) {
    if inhibited {
        if let Some(mut child) = state.idle_inhibit_child.take() {
            // すでに抑制プロセスを持っている。生存していれば再利用、
            // 終了済みなら回収して再起動する。
            match child.try_wait() {
                Ok(Some(status)) => {
                    tracing::warn!(
                        "idle inhibit: 前回の systemd-inhibit (pid={}) は終了済み: {status}",
                        child.id()
                    );
                    // 回収済み。下で再起動する。
                }
                Ok(None) => {
                    // 生存している。再利用する。
                    state.idle_inhibit_child = Some(child);
                    return;
                }
                Err(e) => {
                    tracing::warn!("idle inhibit: systemd-inhibit の状態確認に失敗: {e}");
                    // 回収できないが捨てて再起動する。
                }
            }
        }
        state.idle_inhibit_child = logind_start_idle_inhibit();
    } else if let Some(mut child) = state.idle_inhibit_child.take() {
        let pid = child.id();
        match child.kill() {
            Ok(()) => match child.wait() {
                Ok(status) => {
                    tracing::info!(
                        "idle inhibit: systemd-inhibit (pid={pid}) を解除しました: {status}"
                    );
                }
                Err(e) => {
                    tracing::warn!("idle inhibit: systemd-inhibit (pid={pid}) の wait に失敗: {e}");
                }
            },
            Err(e) => {
                tracing::warn!("idle inhibit: systemd-inhibit (pid={pid}) の kill に失敗: {e}");
            }
        }
    }
}

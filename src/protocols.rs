//! Waylandプロトコルグローバルの保持用サブステート。
//! MistyState から分離 (挙動は不変)。

use super::*;
use smithay::xwayland::X11Wm;

/// 各プロトコルのマネージャ状態。Dropで対応グローバルが消えるため保持する。
#[allow(dead_code)]
pub(crate) struct Protocols {
    pub(crate) compositor_state: CompositorState,
    pub(crate) xdg_shell_state: XdgShellState,
    pub(crate) xdg_decoration_state: XdgDecorationState,
    pub(crate) shm_state: ShmState,
    pub(crate) dmabuf_state: DmabufState,
    pub(crate) dmabuf_global: Option<DmabufGlobal>,
    pub(crate) popups: PopupManager,
    pub(crate) text_input_state: TextInputManagerState,
    pub(crate) input_method_state: InputMethodManagerState,
    /// fcitx5等の外部IMEは zwp_virtual_keyboard_manager_v1 が無いと
    /// 初期化しないため (fcitx5 issue #260)、許可されたclientに広告する。
    pub(crate) virtual_keyboard_state: VirtualKeyboardManagerState,
    pub(crate) input_popups: ime::InputPopups,
    /// オーバーレイIME用のプロセス内クライアントの ClientId。
    pub(crate) ime_client_id: Option<ClientId>,
    /// そのクライアントが作ったダミー surface (server 側ハンドル)。
    pub(crate) ime_surface: Option<WlSurface>,
    pub(crate) layer_shell_state: WlrLayerShellState,
    pub(crate) fractional_scale_state: FractionalScaleManagerState,
    pub(crate) viewporter_state: ViewporterState,
    pub(crate) activation_state: XdgActivationState,
    pub(crate) xdg_foreign_state: XdgForeignState,
    pub(crate) primary_selection_state: PrimarySelectionState,
    pub(crate) single_pixel_state: SinglePixelBufferState,
    pub(crate) toplevel_icon_manager: XdgToplevelIconManager,
    pub(crate) xdg_toplevel_tag_manager: XdgToplevelTagManager,
    /// wlr-output-management-v1 (マルチモニタ実行時設定)。
    pub(crate) output_management_state: OutputManagementState,
    pub(crate) system_bell_state: XdgSystemBellState,
    pub(crate) presentation_state: PresentationState,
    pub(crate) relative_pointer_state: RelativePointerManagerState,
    pub(crate) pointer_gestures_state: PointerGesturesState,
    pub(crate) pointer_constraints_state: PointerConstraintsState,
    pub(crate) keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub(crate) data_control_state: DataControlState,
    pub(crate) ext_data_control_state: ExtDataControlState,
    pub(crate) tearing_state: tearing::TearingControlState,
    pub(crate) workspace_state: ext_workspace::WorkspaceState,
    pub(crate) screencopy_state: screencopy::ScreencopyState,
    pub(crate) session_lock_state: SessionLockManagerState,
    pub(crate) security_context_state: SecurityContextState,
    pub(crate) idle_inhibit_state: IdleInhibitManagerState,
    pub(crate) idle_notifier_state: IdleNotifierState<MistyState>,
    pub(crate) content_type_state: ContentTypeState,
    pub(crate) cursor_shape_state: CursorShapeManagerState,
    pub(crate) alpha_modifier_state: AlphaModifierState,
    pub(crate) commit_timing_state: CommitTimingManagerState,
    pub(crate) fifo_state: FifoManagerState,
    pub(crate) foreign_toplevel_state: ForeignToplevelListState,
    pub(crate) foreign_handles: HashMap<u32, ForeignToplevelHandle>,
    pub(crate) dialog_state: XdgDialogState,
    pub(crate) output_manager_state: OutputManagerState,
    pub(crate) seat_state: SeatState<MistyState>,
    pub(crate) data_device_state: DataDeviceState,
    /// XWayland shell protocol global (X11 surface と wl_surface の関連付け)。
    pub(crate) xwayland_shell_state: XWaylandShellState,
    /// XWaylandクライアントのキーボードグラブ (wp? X11ゲーム等)。
    pub(crate) xwayland_keyboard_grab_state: XWaylandKeyboardGrabState,
    /// 実行中XWaylandのX11ウィンドウマネージャ (未起動時None)。
    pub(crate) xwm: Option<X11Wm>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MistyState;

    #[test]
    fn protocol_registry_initializes_runtime_maps_empty() {
        let event_loop: EventLoop<MistyState> = EventLoop::try_new().expect("event loop");
        let display: Display<MistyState> = Display::new().expect("display");
        let state = MistyState::new(display.handle(), event_loop.handle());

        assert!(state.protocols.input_popups.is_empty());
        assert!(state.protocols.foreign_handles.is_empty());
        assert!(state.protocols.xwm.is_none());
    }
}

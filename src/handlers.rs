//! 非コアな Wayland ハンドラ実装 (小さいもの)。
//!
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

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

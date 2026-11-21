//! 非コアな Wayland ハンドラ実装 (小さいもの)。
//!
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;

/// インポート済みdmabufフォーマットが現在のrendererで許可されているか。
fn dmabuf_format_supported(
    formats: &FormatSet,
    format: smithay::backend::allocator::Format,
) -> bool {
    formats.contains(&format)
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
        // 要求時点では無条件にactiveにせず、target surfaceへのpointer focusと
        // 有効region内への位置を条件としてpending/activeを判定する。
        let kind = with_pointer_constraint(surface, pointer, |constraint| {
            constraint.map(|constraint| match &*constraint {
                PointerConstraint::Locked(_) => ConstraintKind::Locked,
                PointerConstraint::Confined(_) => ConstraintKind::Confined,
            })
        });
        if let Some(kind) = kind {
            register_constraint(self, surface, kind);
        }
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
        if !dmabuf_format_supported(&self.dmabuf_formats, format) {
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
    fn new_subsurface(&mut self, surface: &WlSurface, parent: &WlSurface) {
        // session-lockはrootだけでなくsubsurface tree全体をレンダリングする。
        // destroy callbackではparent linkが既に外れるため、生成時に所属を保存。
        session_lock::on_subsurface_created(self, surface, parent);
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
        // lock surfaceのcommitを先に記録する。buffer import処理でsurface stateを
        // consumeする前の世代を判定するため。
        session_lock::on_commit(self, surface);
        // pointer constraintのnull-buffer unmapは、rendererがbuffer assignmentを
        // consumeする前に検出する。geometryを使う再評価は後段へ遅延する。
        pointer::on_commit_before_buffer(self, surface);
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
        // Window bboxとconstraint geometryを、新しいrenderer state・layer配置で
        // 再評価する。
        pointer::refresh_window_geometry(self, surface);
        pointer::on_commit_after_geometry(self, surface);
        self.stats.commits += 1;
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        session_lock::on_surface_destroyed(self, surface);
        pointer::on_surface_destroyed(self, surface);
    }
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
        self.overlay.mark_dirty();
        // JSブリッジに通知するためIDを採番
        let wid = self.windows.allocate_id();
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
        pointer::on_target_unavailable(self, &dead);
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
        self.overlay.mark_dirty();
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

/// xdg-toplevel-tag の `XdgToplevel` に対応する窓IDを返す。
fn window_id_for_toplevel(state: &NexusState, toplevel: &xdg_toplevel::XdgToplevel) -> Option<u32> {
    state.space.elements().find_map(|w| {
        let t = w.toplevel()?;
        (t.xdg_toplevel().id() == toplevel.id())
            .then(|| state.windows.window_ids.get(t.wl_surface()).copied())?
    })
}

impl XdgToplevelTagHandler for NexusState {
    fn set_tag(&mut self, toplevel: xdg_toplevel::XdgToplevel, tag: String) {
        tracing::debug!("toplevel tag set: {tag}");
        if let Some(id) = window_id_for_toplevel(self, &toplevel) {
            js::emit_window_tagged(id, &tag);
        }
    }

    fn set_description(&mut self, toplevel: xdg_toplevel::XdgToplevel, description: String) {
        tracing::debug!("toplevel description set");
        if let Some(id) = window_id_for_toplevel(self, &toplevel) {
            js::emit_window_described(id, &description);
        }
    }
}

impl XWaylandKeyboardGrabHandler for NexusState {
    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<WlSurface> {
        // X11ウィンドウ面をそのままキーボードフォーカスに使う。
        Some(surface.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::dmabuf_format_supported;
    use smithay::backend::allocator::{format::FormatSet, Format, Fourcc, Modifier};

    fn format(fourcc: Fourcc) -> Format {
        Format {
            code: fourcc,
            modifier: Modifier::Linear,
        }
    }

    #[test]
    fn dmabuf_format_must_be_in_renderer_set() {
        let xrgb = format(Fourcc::Xrgb8888);
        let argb = format(Fourcc::Argb8888);
        let formats: FormatSet = [xrgb].into_iter().collect();
        assert!(dmabuf_format_supported(&formats, xrgb));
        assert!(!dmabuf_format_supported(&formats, argb));
    }
}

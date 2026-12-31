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

/// closing開始時の表示状態を作る。
///
/// 進行中アニメーションがあれば現在位置・サイズ・alphaをそのまま採る。
/// 無ければSpace上の最終位置と不透明度1.0を使う。
fn closing_visual_snapshot(
    animation: Option<(f64, f64, f64, f64, f32)>,
    fallback_origin: Point<f64, Logical>,
    fallback_size: (f64, f64),
) -> (Point<f64, Logical>, (f64, f64), f32) {
    match animation {
        Some((x, y, width, height, alpha)) => {
            (Point::<f64, Logical>::from((x, y)), (width, height), alpha)
        }
        None => (fallback_origin, fallback_size, 1.0),
    }
}

/// 破棄したrole世代が現在のmetadataを所有するか。
///
/// 同一surfaceへ新しいrole世代がある場合、古いroleのdestroyでは新世代の
/// window ID・foreign handle・style・animationを削除しない。
fn role_owns_metadata<T: PartialEq>(
    registered_generation: Option<&T>,
    destroyed_generation: &T,
    has_live_window: bool,
) -> bool {
    registered_generation == Some(destroyed_generation)
        || (registered_generation.is_none() && has_live_window)
}

/// 同一surfaceへ旧roleが残る状態で新しいtoplevel role向西る場合を拒否する。
fn has_concurrent_toplevel_role(registered_generation: bool, same_surface_live: bool) -> bool {
    registered_generation || same_surface_live
}

impl ForeignToplevelListHandler for MistyState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.protocols.foreign_toplevel_state
    }
}
impl IdleInhibitHandler for MistyState {
    fn inhibit(&mut self, surface: WlSurface) {
        tracing::info!("idle inhibited by a surface");
        self.inhibitors.insert(surface);
        let inhibited = !self.inhibitors.is_empty();
        self.protocols
            .idle_notifier_state
            .set_is_inhibited(inhibited);
        super::logind_set_idle_inhibited(self, inhibited);
    }
    fn uninhibit(&mut self, surface: WlSurface) {
        self.inhibitors.remove(&surface);
        let inhibited = !self.inhibitors.is_empty();
        self.protocols
            .idle_notifier_state
            .set_is_inhibited(inhibited);
        super::logind_set_idle_inhibited(self, inhibited);
    }
}
impl IdleNotifierHandler for MistyState {
    fn idle_notifier_state(&mut self) -> &mut IdleNotifierState<Self> {
        &mut self.protocols.idle_notifier_state
    }
}
impl XdgToplevelIconHandler for MistyState {}
impl smithay::wayland::tablet_manager::TabletSeatHandler for MistyState {}
impl XdgDialogHandler for MistyState {
    fn modal_changed(&mut self, toplevel: ToplevelSurface, is_modal: bool) {
        tracing::info!("dialog modal changed: {is_modal}");
        if is_modal {
            self.auto_float_modal(toplevel.wl_surface());
        }
    }
}
impl XdgSystemBellHandler for MistyState {
    fn ring(&mut self, surface: Option<WlSurface>) {
        tracing::info!("system bell rang (surface present: {})", surface.is_some());
    }
}
impl XdgForeignHandler for MistyState {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.protocols.xdg_foreign_state
    }
}
impl SecurityContextHandler for MistyState {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        // サンドボックス内のクライアントは専用ソケット経由で接続する。
        let handle = self.loop_handle.clone();
        if let Err(e) = handle.insert_source(source, move |stream, _, state: &mut MistyState| {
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
impl XdgActivationHandler for MistyState {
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
            .rev()
            .find(|window| {
                window.alive()
                    && !self.is_closing(window)
                    && window_wl_surface(window).as_ref() == Some(&surface)
            })
            .cloned();
        match win {
            Some(win) => {
                tracing::info!("activation requested, focusing window");
                if activate_window(self, &win) {
                    set_keyboard_focus(self, Some(surface));
                } else {
                    tracing::warn!("activation requested, but stack update was refused");
                }
            }
            None => tracing::warn!("activation requested for unknown surface"),
        }
    }
}
impl ClientDndGrabHandler for MistyState {}
impl ServerDndGrabHandler for MistyState {}
impl OutputHandler for MistyState {
    fn output_bound(&mut self, _output: Output, wl_output: WlOutput) {
        crate::ext_workspace::on_output_bound(self, &wl_output);
    }
}

impl DataDeviceHandler for MistyState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.protocols.data_device_state
    }
}
impl SelectionHandler for MistyState {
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
impl PrimarySelectionHandler for MistyState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.protocols.primary_selection_state
    }
}
impl DataControlHandler for MistyState {
    fn data_control_state(&self) -> &DataControlState {
        &self.protocols.data_control_state
    }
}
impl ExtDataControlHandler for MistyState {
    fn data_control_state(&self) -> &ExtDataControlState {
        &self.protocols.ext_data_control_state
    }
}
impl KeyboardShortcutsInhibitHandler for MistyState {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.protocols.keyboard_shortcuts_inhibit_state
    }
    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        // ユーザー判断を挟まず即座に有効化する (ゲーム/VM/リモートデスクトップ向け)。
        inhibitor.activate();
        tracing::debug!("keyboard shortcuts inhibited");
    }
}

impl PointerConstraintsHandler for MistyState {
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

impl FractionalScaleHandler for MistyState {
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

impl SeatHandler for MistyState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<MistyState> {
        &mut self.protocols.seat_state
    }
    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&Self::KeyboardFocus>) {
        // Smithayはkeyboard内部ロックを保持したままこのcallbackを呼ぶ。
        // ここで `current_focus()` を取得すると同じロックを再入してdeadlockする。
        // text-input routeはSmithayのkeyboard-focus overrideで独立に保持し、
        // 意図的なroute変更だけが `sync_overlay_ime()` から明示的に切り替える。
    }
    fn cursor_image(&mut self, _seat: &Seat<Self>, image: CursorImageStatus) {
        self.cursor_status = image;
        self.redraw_dirty = true;
    }
    fn handle_virtual_keyboard_key_with_timestamp(
        &mut self,
        event: &smithay::input::keyboard::VirtualKeyboardKeyEvent,
        timestamp: u32,
    ) -> bool {
        crate::input::route_virtual_keyboard_key(self, event, timestamp)
    }
}

impl BufferHandler for MistyState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl DmabufHandler for MistyState {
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
        if notifier.successful::<MistyState>().is_err() {
            tracing::warn!("dmabuf import notify failed (client gone?)");
        }
    }
}

impl ShmHandler for MistyState {
    fn shm_state(&self) -> &ShmState {
        &self.protocols.shm_state
    }
}

impl CompositorHandler for MistyState {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.protocols.compositor_state
    }
    fn new_surface(&mut self, surface: &WlSurface) {
        // オーバーレイIME用のダミー surface を捕捉する (text-input フォーカスに使う)。
        if let Some(id) = self.protocols.ime_client_id.as_ref() {
            if surface.client().map(|c| c.id()).as_ref() == Some(id) {
                tracing::debug!("overlay IME: captured dummy surface");
                self.protocols.ime_surface = Some(surface.clone());
                if self.overlay_ime_active {
                    // targetが先にactiveで、dummy surface/TextInput objectが
                    // 後から生成された場合でもserver focusを同期する。
                    self.reconcile_overlay_ime_server_focus();
                }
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
            // Xwayland は `XWaylandClientData` を持つ。HiDPI scaling の
            // per-client scale (X11 client space = logical × scale) は
            // この state に持つため、Xwayland client も解決してやる。
            None => match client.get_data::<smithay::xwayland::XWaylandClientData>() {
                Some(s) => &s.compositor_state,
                None => {
                    tracing::warn!("client without ClientState; using fallback compositor state");
                    &FALLBACK
                }
            },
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
        smithay::backend::renderer::utils::on_commit_buffer_handler::<MistyState>(surface);
        if let Some(previous) = self.windows.pending_canvas_resize.get(surface).copied() {
            let current = pointer::committed_surface_size(surface);
            let target = self.windows.window_sizes.get(surface).copied();
            let resized = match (previous, current) {
                (Some(old), Some(new)) => old != new,
                (None, Some(_)) => true,
                _ => false,
            };
            if resized || (current.is_some() && current == target) {
                self.windows.pending_canvas_resize.remove(surface);
            }
        }
        self.protocols.popups.commit(surface);
        // IME候補ウィンドウの再描画と、消えた候補の掃除。
        if self.protocols.input_popups.contains_key(surface) {
            self.redraw_dirty = true;
        }
        if self.protocols.input_popups.retain(|_, popup| popup.alive()) {
            self.redraw_dirty = true;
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
        // idle inhibit 中の surface が (クライアント切断等で) 破棄されたら
        // inhibitors から除去する。クライアントが destroy リクエストを
        // 送らずに切断した場合、zwp_idle_inhibitor_v1 の Request::Destroy は
        // 呼ばれないため、ここで掃除しないと idleInhibited が true のまま
        // 残る (D-8)。
        if self.inhibitors.remove(surface) {
            let inhibited = !self.inhibitors.is_empty();
            self.protocols
                .idle_notifier_state
                .set_is_inhibited(inhibited);
            super::logind_set_idle_inhibited(self, inhibited);
            tracing::info!(
                "idle inhibit: surface 破棄により解除 (残り {})",
                self.inhibitors.len()
            );
        }
    }
}

impl XdgShellHandler for MistyState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.protocols.xdg_shell_state
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        // 同一wl_surfaceに旧roleが残ったまま新しいtoplevel role向西る場合、
        // どちらのWindow世代もmapすると旧role破棄時に新世代まで巻き込む。
        // 同一surfaceのrole再利用は旧role破棄後に許可する。
        if has_concurrent_toplevel_role(
            self.windows
                .window_generations
                .contains_key(surface.wl_surface()),
            self.space.elements().any(|window| {
                window
                    .toplevel()
                    .is_some_and(|candidate| candidate.wl_surface() == surface.wl_surface())
            }),
        ) {
            tracing::error!("rejecting concurrent toplevel role on an already mapped surface");
            return;
        }
        let window = Window::new_wayland_window(surface.clone());
        let focus_new = self.input_policy.focus_new_windows;
        // 仮配置 (次回layout_stepで正規位置・サイズに直す)
        if !self.map_window(
            window.clone(),
            Point::<i32, Logical>::from((100, 100)),
            false,
        ) {
            // mapを拒否したwindowをclientへ成功Hintせず、古いclosing fadeも
            // 消さない。serial枯渇時は次回mapを同じ状態から再試行できる。
            return;
        }
        // 同じwl_surfaceへ新しいroleのmapが成功した後だけ、古いclosing fadeを
        // 取り消す。map失敗時にlive/closing双方を消さない。
        if self
            .windows
            .cancel_closing_for_surface(surface.wl_surface())
        {
            self.redraw_dirty = true;
        }
        // mapは既にwindowをstack topへ移す。activation状態を先に変更すると
        // configureが送信できないため、状態更新とconfigureを明示的に行う。
        if focus_new {
            let activation_configured = activate_window_without_raise(self, &window);
            if !activation_configured {
                surface.send_configure();
            }
            set_keyboard_focus(self, Some(surface.wl_surface().clone()));
            raise_always_on_top(self);
        } else {
            surface.send_configure();
        }
        self.windows
            .window_generations
            .insert(surface.wl_surface().clone(), surface.xdg_toplevel().id());
        tracing::info!("new toplevel mapped");
        self.layout_dirty = true;
        self.ui_scenes.mark_dirty();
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
            .new_toplevel::<MistyState>("", "");
        self.protocols.foreign_handles.insert(wid, handle);
        self.style_dirty = true;
        self.decoration_dirty = true;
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
        let Some(seat) = Seat::<MistyState>::from_resource(&seat) else {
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
        let destroyed_generation = surface.xdg_toplevel().id();
        let registered_generation = self.windows.window_generations.get(&dead).cloned();

        // 破棄fadeは、XDG toplevel resourceの世代でlive Windowを特定する。
        // `ToplevelSurface`のPartialEqはwl_surfaceだけを見るため、surface比較
        // だけで旧role破棄を新roleへ適用すると新世代まで巻き込む。
        let gone: Vec<Window> = self
            .space
            .elements()
            .filter(|window| {
                window
                    .toplevel()
                    .is_some_and(|candidate| candidate.xdg_toplevel().id() == destroyed_generation)
            })
            .cloned()
            .collect();
        // metadata cleanupも、このroleが所有する世代だけを対象にする。
        let owns_metadata = role_owns_metadata(
            registered_generation.as_ref(),
            &destroyed_generation,
            !gone.is_empty(),
        );
        let cached_display_size = owns_metadata
            .then(|| self.windows.window_display.get(&dead).copied())
            .flatten();
        let cached_canvas_size = owns_metadata
            .then(|| self.windows.window_sizes.get(&dead).copied())
            .flatten();
        let closing_app_id = if owns_metadata {
            Self::surface_title_appid(&dead).1
        } else {
            String::new()
        };
        if owns_metadata {
            pointer::on_target_unavailable(self, &dead);
        }

        // 破棄フェードアウト: アニメ有効時はclosing snapshotを作り、dead roleは
        // Spaceから直ちに外す。Space::refreshまで残すと、同じdispatch内の
        // xdg_activationでdead windowを再focusできてしまう。
        let now = std::time::Instant::now();
        let mut lost_active = false;
        for window in &gone {
            let was_active = self.active_window.as_ref() == Some(window);
            let wid = owns_metadata
                .then(|| self.windows.window_ids.get(&dead).copied())
                .flatten();
            let close_spec = wid.and_then(|id| self.windows.close_transitions.get(&id).copied());
            let (fade_ms, fade_easing) = if self.anim_config.animations_enabled() {
                match close_spec {
                    Some(spec) if spec.fade && spec.duration_ms > 0 => {
                        (spec.duration_ms, spec.easing)
                    }
                    Some(_) => (0, crate::anim::Easing::Linear),
                    None => (self.anim_config.duration_ms, crate::anim::Easing::Linear),
                }
            } else {
                (0, crate::anim::Easing::Linear)
            };
            // 既存アニメーションの現在位置・サイズ・alphaを先にsampleする。
            // close開始時にtargetへ戻すと、位置/サイズ/不透明度がjumpする。
            let animation = wid.and_then(|id| self.anim.sample(id, now));
            let geometry = window.geometry();
            let space_origin = self
                .space
                .element_location(window)
                .map(|point| point.to_f64())
                .unwrap_or_else(|| geometry.loc.to_f64());
            let cached_size = cached_display_size
                .or(cached_canvas_size)
                .unwrap_or((geometry.size.w, geometry.size.h));
            let (display_origin, display_size, base_alpha) = closing_visual_snapshot(
                animation,
                space_origin,
                (cached_size.0 as f64, cached_size.1 as f64),
            );

            if fade_ms > 0 {
                // stack keyはmapped windowの必須不変条件。欠落時は新しい
                // serialを採番せず、closingを最前面へ移動させない。
                if let Some(stack_key) = self.windows.stack_key(window) {
                    // live windowと同じConstraintGeometryで、closing用のunderlying
                    // originと光学ズーム係数をsnapshotする。role破棄後は
                    // `Window::geometry()`がresetされるため、ここでのみ計算する。
                    let render_geometry = pointer::window_geometry_for_display(
                        self,
                        window,
                        &dead,
                        display_origin,
                        display_size,
                    );
                    let (underlying_origin, render_scale) = render_geometry
                        .map(|snapshot| (snapshot.render_origin(), snapshot.render_scale()))
                        .unwrap_or_else(|| (display_origin - geometry.loc.to_f64(), (1.0, 1.0)));
                    let outputs = self.space.outputs_for_element(window);
                    self.windows.push_closing(ClosingWindow {
                        window: (*window).clone(),
                        surface: dead.clone(),
                        fade: ClosingFade::new_eased(now, fade_ms, fade_easing),
                        stack_key,
                        display_origin,
                        display_size,
                        base_alpha,
                        underlying_origin,
                        geometry_loc: geometry.loc,
                        render_scale,
                        outputs,
                    });
                    tracing::info!(
                        "toplevel destroyed, closing fade started (app_id={closing_app_id})"
                    );
                } else {
                    tracing::error!("toplevel destroyed without a stack key; closing fade skipped");
                }
            }

            // closing snapshotは独立して残すため、dead roleは即時unmapする。
            self.unmap_window(window);
            if let Some(wid) = wid {
                self.anim.remove(wid);
            }
            if was_active {
                self.active_window = None;
                lost_active = true;
            }
        }

        if owns_metadata {
            let wid = self.windows.window_ids.remove(&dead);
            if let Some(wid) = wid {
                js::emit_window_closed(wid);
                self.anim.remove(wid);
                self.windows.hidden_windows.remove(&wid);
                self.windows.hidden_by_wm.remove(&wid);
                self.windows.window_styles.remove(&wid);
                self.windows.pinned_outputs.remove(&wid);
                self.windows.consume_close_keys.remove(&wid);
                // 閉じた窓の装飾 scene (DOM / texture / focus / hover) は破棄する。
                self.windows.window_decorations.remove(&wid);
                self.windows.window_clips.remove(&wid);
                self.windows.noninteractive_windows.remove(&wid);
                self.windows.close_transitions.remove(&wid);
                self.ui_scenes.detach_window_decorations(wid);
                if self.hovered_window == Some(wid) {
                    self.hovered_window = None;
                }
                self.wm.forget(wid);
                if let Some(handle) = self.protocols.foreign_handles.remove(&wid) {
                    self.protocols
                        .foreign_toplevel_state
                        .remove_toplevel(&handle);
                }
            }
            if self
                .windows
                .window_generations
                .get(&dead)
                .is_some_and(|generation| generation == &destroyed_generation)
            {
                self.windows.window_generations.remove(&dead);
            }
            self.windows.window_sizes.remove(&dead);
            self.windows.window_display.remove(&dead);
            self.windows.window_procs.remove(&dead);
            self.windows.window_argv.remove(&dead);
            self.windows.window_states.remove(&dead);
            self.windows.pending_configures.remove(&dead);
            self.windows.pending_canvas_resize.remove(&dead);
            self.session_dirty = true;
        }
        // ドラッグ/リサイズ中のWindowが破棄されたなら中断する。surfaceだけで
        // 判定すると同一surfaceの新role世代まで巻き込む。
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| gone.iter().any(|window| &drag.window == window))
        {
            self.drag = None;
        }
        if self
            .resize
            .as_ref()
            .is_some_and(|resize| gone.iter().any(|window| &resize.window == window))
        {
            self.resize = None;
        }

        // 閉じた窓がアクティブだった場合、最前面の残存窓へフォーカスを移す
        if lost_active {
            let next = self
                .space
                .elements()
                .rev()
                .find(|candidate| candidate.alive() && !self.is_closing(candidate))
                .cloned();
            match next {
                Some(next) => {
                    let surf = window_wl_surface(&next);
                    // fallback windowは既に残存live windowのstack top。
                    // closing windowの旧slotより上へ移動させないため、
                    // activation/focusだけ更新してraiseしない。
                    activate_window_without_raise(self, &next);
                    set_keyboard_focus(self, surf);
                }
                None => set_keyboard_focus(self, None),
            }
        }
        self.layout_dirty = true;
        self.decoration_dirty = true;
        self.ui_scenes.mark_dirty();
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        let generation = surface.xdg_toplevel().id();
        if self
            .windows
            .window_generations
            .get(surface.wl_surface())
            .is_some_and(|current| current == &generation)
        {
            self.sync_foreign_info(&surface);
        }
    }

    fn title_changed(&mut self, surface: ToplevelSurface) {
        let generation = surface.xdg_toplevel().id();
        if self
            .windows
            .window_generations
            .get(surface.wl_surface())
            .is_some_and(|current| current == &generation)
        {
            self.sync_foreign_info(&surface);
        }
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
impl XdgDecorationHandler for MistyState {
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
fn window_id_for_toplevel(state: &MistyState, toplevel: &xdg_toplevel::XdgToplevel) -> Option<u32> {
    state.space.elements().find_map(|w| {
        let t = w.toplevel()?;
        (t.xdg_toplevel().id() == toplevel.id())
            .then(|| state.windows.window_ids.get(t.wl_surface()).copied())?
    })
}

impl XdgToplevelTagHandler for MistyState {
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

impl XWaylandKeyboardGrabHandler for MistyState {
    fn keyboard_focus_for_xsurface(&self, surface: &WlSurface) -> Option<WlSurface> {
        // X11ウィンドウ面をそのままキーボードフォーカスに使う。
        Some(surface.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        closing_visual_snapshot, dmabuf_format_supported, has_concurrent_toplevel_role,
        role_owns_metadata,
    };
    use smithay::{
        backend::allocator::{format::FormatSet, Format, Fourcc, Modifier},
        utils::{Logical, Point},
    };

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

    #[test]
    fn concurrent_toplevel_role_on_the_same_surface_is_rejected() {
        assert!(has_concurrent_toplevel_role(true, false));
        assert!(has_concurrent_toplevel_role(false, true));
        assert!(!has_concurrent_toplevel_role(false, false));
    }

    #[test]
    fn old_role_generation_does_not_own_new_role_metadata() {
        assert!(role_owns_metadata(Some(&7), &7, true));
        assert!(!role_owns_metadata(Some(&8), &7, true));
        assert!(role_owns_metadata(None, &7, true));
        assert!(!role_owns_metadata(None, &7, false));
    }

    #[test]
    fn closing_snapshot_preserves_the_current_animation_state() {
        let fallback = Point::<f64, Logical>::from((900.0, 900.0));
        let (origin, size, alpha) = closing_visual_snapshot(
            Some((25.0, 50.0, 300.0, 200.0, 0.4)),
            fallback,
            (800.0, 600.0),
        );
        assert_eq!(origin, Point::from((25.0, 50.0)));
        assert_eq!(size, (300.0, 200.0));
        assert_eq!(alpha, 0.4);
    }
}

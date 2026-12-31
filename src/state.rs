//! MistyState のメソッド実装。
//!
//! main.rs から分離した純粋な移動 (挙動は不変)。
//! struct 定義は main.rs (crate root) に残す (フィールド可視性のため)。

use super::*;

/// CSS injected for the accessibility high-contrast preference.
///
/// It always exposes `--misty-high-contrast` (0 or 1) so templates can react
/// with CSS, and in high-contrast mode overrides the standard theme variables
/// with maximum-contrast colors.
pub(crate) fn accessibility_css(high_contrast: bool) -> &'static str {
    if high_contrast {
        "<style>html{--misty-high-contrast:1;--misty-accent:#ffff00;--misty-text:#ffffff;--misty-muted:#ffffff;--misty-background:#000000;--misty-panel:#000000;--misty-panel-alt:#000000;--misty-border:#ffffff;}</style>"
    } else {
        "<style>html{--misty-high-contrast:0;}</style>"
    }
}

/// window rule の `fullscreen` を適用する。既に同じ状態なら何もしない。
fn apply_rule_fullscreen(state: &mut MistyState, id: u32, fullscreen: bool) {
    let Some((window, _surface)) = crate::layout::window_by_id(state, id) else {
        return;
    };
    let (_, current) = crate::windows::window_toplevel_states(&window);
    if current == fullscreen {
        return;
    }
    if let Some(tl) = window.toplevel() {
        let (w, h) = state
            .windows
            .pinned_outputs
            .get(&id)
            .and_then(|name| {
                state
                    .space
                    .outputs()
                    .find(|o| o.name() == name.as_str())
                    .map(crate::outputs::logical_size)
            })
            .or_else(|| {
                crate::layout::active_output(state).map(|o| crate::outputs::logical_size(&o))
            })
            .unwrap_or((1920, 1080));
        use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel;
        tl.with_pending_state(|s| {
            if fullscreen {
                s.states.set(xdg_toplevel::State::Fullscreen);
                s.size = Some((w.max(1), h.max(1)).into());
            } else {
                s.states.unset(xdg_toplevel::State::Fullscreen);
            }
        });
        tl.send_configure();
        state.layout_dirty = true;
        tracing::info!("window rule: resize fullscreen={fullscreen} ({w}x{h})");
    } else if let Some(x11) = window.x11_surface() {
        let _ = x11.set_fullscreen(fullscreen);
        state.layout_dirty = true;
    }
}

impl MistyState {
    /// アニメーションtimelineを1フレーム進める。
    ///
    /// 1フレームの更新予算 (`anim_config.frame_budget_ms`) を超えた分は
    /// 次回フレームへ回される。戻り値は完了したtimelineのID一覧。
    pub(crate) fn tick_timeline(&mut self, now: std::time::Instant) -> Vec<String> {
        let budget_ms = self.anim_config.frame_budget_ms;
        // timelineを一時的に外して借用する。style更新の適用クロージャが
        // `self` を可変借用するため、フィールドを直接貸すと二重借用になる。
        let mut timeline = std::mem::take(&mut self.timeline);
        let completed = timeline.tick(now, budget_ms, |update| apply_timeline_update(self, update));
        self.timeline = timeline;
        completed
    }

    /// 完了したウィンドウトランジションを回収し、遅延configureを確定する。
    pub(crate) fn sync_window_transitions(&mut self, now: std::time::Instant) {
        let finished = self.anim.take_finished(now);
        for (id, kind) in finished {
            let surface = self
                .windows
                .window_ids
                .iter()
                .find_map(|(surface, wid)| (*wid == id).then(|| surface.clone()));
            if let Some(surface) = surface {
                if let Some(buf) = self.windows.pending_configures.remove(&surface) {
                    let win = self
                        .space
                        .elements()
                        .find(|w| window_wl_surface(w).as_ref() == Some(&surface))
                        .cloned();
                    if let Some(win) = win {
                        crate::layout::send_window_configure(self, &win, &surface, buf);
                        self.redraw_dirty = true;
                    }
                }
            }
            js::emit_window_transition_done(id, kind.as_str());
        }
    }

    /// アニメーション統計 (観測用JSON)。
    pub(crate) fn animation_stats_json(&self) -> serde_json::Value {
        self.timeline.stats_json(
            self.anim_config.frame_budget_ms,
            self.anim_config.reduced_motion,
            self.anim_config.easing,
        )
    }

    /// windowをSpaceへmapし、stack serialを更新する。
    ///
    /// `Space::map_element`は既存windowの再mapでもstack topへ移動するため、
    /// serialも必ず新しい値へ更新する。
    pub(crate) fn map_window<P>(&mut self, window: Window, location: P, activate: bool) -> bool
    where
        P: Into<Point<i32, Logical>>,
    {
        // serialが枯渇した时不変条件を守るため、Spaceをmutateする前に採番する。
        let Some(_key) = self.windows.note_stack_change(&window) else {
            tracing::error!("stack serial exhausted; refusing to map window");
            return false;
        };
        self.space.map_element(window.clone(), location, activate);
        self.redraw_dirty = true;
        true
    }

    /// mapped windowをstack topへraiseし、serialを更新する。
    /// unmapped windowへのraiseはSmithay側ticketもserialも消費しない。
    ///
    /// activation stateはraiseと分離する。`Space::raise_element(.., true)`は
    /// XDGのActivated stateを先に変更し、opaque configureが送信できないため、
    /// この経路では常に`false`を渡す。
    pub(crate) fn raise_window(&mut self, window: &Window) -> bool {
        let mapped = self.space.elements().any(|element| element == window);
        if !mapped {
            return false;
        }
        let Some(_key) = self.windows.note_stack_change(window) else {
            tracing::error!("stack serial exhausted; refusing to raise window");
            return false;
        };
        self.space.raise_element(window, false);
        self.redraw_dirty = true;
        true
    }

    /// windowをSpaceからunmapし、live stack serialを削除する。
    pub(crate) fn unmap_window(&mut self, window: &Window) {
        let was_mapped = self.space.elements().any(|element| element == window);
        self.space.unmap_elem(window);
        self.windows.remove_stack_serial(window);
        if was_mapped {
            self.redraw_dirty = true;
        }
    }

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
    pub(crate) fn surface_pid(&self, surface: &WlSurface) -> i32 {
        self.display_handle
            .get_client(surface.id())
            .ok()
            .and_then(|c| c.get_credentials(&self.display_handle).ok())
            .map(|cred| cred.pid)
            .unwrap_or(0)
    }

    /// `/proc/{pid}/cmdline` をNUL分割したargv。取得できなければ `cmd` を単一要素。
    pub(crate) fn argv_for_pid(pid: i32, cmd: &str) -> Vec<String> {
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
    pub(crate) fn surface_argv(&self, surface: &WlSurface, cmd: &str) -> Vec<String> {
        Self::argv_for_pid(self.surface_pid(surface), cmd)
    }

    /// pidから実行ファイル名を得る (X11クライアントのcmd用)。
    pub(crate) fn cmd_for_pid(pid: i32) -> String {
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
        let id = self.windows.allocate_id();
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
            .new_toplevel::<MistyState>(&title, &app_id);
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
                self.unmap_window(&w);
                self.redraw_dirty = true;
            }
            return;
        };
        if let Some(id) = self.windows.window_ids.remove(&surface) {
            self.windows.hidden_windows.remove(&id);
            self.windows.hidden_by_wm.remove(&id);
            self.windows.window_styles.remove(&id);
            self.windows.pinned_outputs.remove(&id);
            self.windows.consume_close_keys.remove(&id);
            // 閉じた窓の装飾 scene (DOM / texture / focus / hover) は破棄する。
            self.windows.window_decorations.remove(&id);
            self.windows.window_clips.remove(&id);
            self.windows.noninteractive_windows.remove(&id);
            self.windows.close_transitions.remove(&id);
            self.ui_scenes.detach_window_decorations(id);
            if self.hovered_window == Some(id) {
                self.hovered_window = None;
            }
            self.anim.remove(id);
            self.wm.forget(id);
            if let Some(handle) = self.protocols.foreign_handles.remove(&id) {
                self.protocols
                    .foreign_toplevel_state
                    .remove_toplevel(&handle);
            }
            js::emit_window_closed(id);
            self.session_dirty = true;
            self.decoration_dirty = true;
        }
        self.windows.window_sizes.remove(&surface);
        self.windows.window_display.remove(&surface);
        self.windows.window_procs.remove(&surface);
        self.windows.window_argv.remove(&surface);
        self.windows.window_states.remove(&surface);
        self.windows.pending_configures.remove(&surface);
        self.windows.pending_canvas_resize.remove(&surface);
        if self.active_window.as_ref() == Some(&win) {
            self.active_window = None;
            set_keyboard_focus(self, None);
        }
        crate::pointer::on_target_unavailable(self, &surface);
        self.unmap_window(&win);
        self.layout_dirty = true;
        self.redraw_dirty = true;
        tracing::info!("xwayland: window xid={x11_id} removed");
    }

    /// surfaceの所有クライアントのpidと実行コマンド名を返す。
    /// 取得失敗時 (既に死んだ等) は (0, "")。同一マシン前提 (/proc読み)。
    pub(crate) fn surface_pid_cmd(&self, surface: &WlSurface) -> (i32, String) {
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
    pub(crate) fn apply_window_rules(&mut self, surface: &WlSurface) {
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
        let mut output: Option<Option<String>> = None;
        let mut fullscreen: Option<bool> = None;
        let mut consume_close: Option<bool> = None;
        for rule in self
            .session_rules
            .iter()
            .chain(self.window_rules.iter())
            .chain(self.bridge_rules.iter())
        {
            if rule.matches(&app_id, &title, &cmd) {
                rule.apply(&mut flags, default);
                if let Some(o) = rule.output() {
                    output = Some(o.map(str::to_string));
                }
                if let Some(f) = rule.fullscreen() {
                    fullscreen = Some(f);
                }
                if let Some(c) = rule.consume_close_keys() {
                    consume_close = Some(c);
                }
                matched = true;
            }
        }
        // 出力固定と close ショートカット消費は window rule を唯一の情報源として
        // 毎回同期する (ルール削除・変更時も解除される)。
        let pin_changed = match output.flatten() {
            Some(name) => {
                if self.windows.pinned_outputs.get(&id).map(String::as_str) != Some(&name) {
                    self.windows.pinned_outputs.insert(id, name);
                    true
                } else {
                    false
                }
            }
            None => self.windows.pinned_outputs.remove(&id).is_some(),
        };
        let consume_changed = if consume_close.unwrap_or(false) {
            self.windows.consume_close_keys.insert(id)
        } else {
            self.windows.consume_close_keys.remove(&id)
        };
        if pin_changed || consume_changed {
            matched = true;
        }
        if let Some(fullscreen) = fullscreen {
            apply_rule_fullscreen(self, id, fullscreen);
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
    pub(crate) fn apply_window_rules_to_all(&mut self) {
        let surfaces: Vec<WlSurface> = self.windows.window_ids.keys().cloned().collect();
        for surface in surfaces {
            self.apply_window_rules(&surface);
        }
    }

    /// モーダルダイアログを自動でフロート表示する。
    pub(crate) fn auto_float_modal(&mut self, surface: &WlSurface) {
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
    pub(crate) fn sync_foreign_info(&mut self, surface: &ToplevelSurface) {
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
    pub(crate) fn output_infos(&self) -> Vec<js::OutputInfo> {
        crate::outputs::infos(self)
    }

    /// XWaylandの状態を `/api/xwayland` 用JSONへ。外部ランチャーが
    /// DISPLAY/XAUTHORITY を再利用できるように公開する。
    ///
    /// HiDPI scaling の実効値 (client scale / DPI / ポリシー) も公開し、
    /// 実機検証で客观的に確認できるようにする。
    pub(crate) fn xwayland_status_json(&self) -> String {
        match &self.xwayland {
            Some(x) => serde_json::json!({
                "running": true,
                "display": x.display,
                "displayString": x.display_string(),
                "xauthority": x.xauthority.as_ref().map(|p| p.display().to_string()),
                "hidpi": x.hidpi_mode.as_str(),
                "clientScale": x.client_scale,
                "dpi": x.dpi,
            })
            .to_string(),
            None => r#"{"running":false}"#.to_string(),
        }
    }

    /// closing中 (破棄フェードアウト中) かを判定する。
    ///
    /// role再利用時に同じwl_surfaceへ新しいWindow roleを生成できる
    /// ため、surfaceではなくWindow identityで判定する。
    pub(crate) fn is_closing(&self, window: &Window) -> bool {
        self.windows.is_closing(window)
    }

    /// 観測用にMarks表をJSON化する。
    pub(crate) fn marks_debug(&self) -> Vec<serde_json::Value> {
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

    pub(crate) fn new(
        mut display_handle: DisplayHandle,
        loop_handle: LoopHandle<'static, MistyState>,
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
        let mut seat = seat_state.new_wl_seat(&display_handle, "misty-seat-0");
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
        // data-control はクリップボードを非フォーカスで読めるため、実行
        // ファイルのcanonical path + device/inode + metadata許可リスト制
        // (未設定なら誰も使えない = fail-closed)。
        let data_control_state = DataControlState::new::<Self, _>(
            &display_handle,
            Some(&primary_selection_state),
            allowlist_client_filter("MISTY_DATA_CONTROL_CLIENTS", display_handle.clone()),
        );
        // ext-data-control-v1 (wlr-data-control-v1の後継)
        let ext_data_control_state = ExtDataControlState::new::<Self, _>(
            &display_handle,
            Some(&primary_selection_state),
            allowlist_client_filter("MISTY_DATA_CONTROL_CLIENTS", display_handle.clone()),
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
            input_popups: Default::default(),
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
            workspace_state: ext_workspace::WorkspaceState::new(&display_handle),
            screencopy_state: screencopy::ScreencopyState::new(&display_handle),
            // 任意クライアントがロック画面を出せる (DoS/フィッシング)。
            // 実行ファイルのcanonical path + device/inode + metadata許可リスト制
            // (未設定なら誰も使えない = fail-closed)。
            session_lock_state: SessionLockManagerState::new::<Self, _>(
                &display_handle,
                allowlist_client_filter("MISTY_SESSION_LOCK_CLIENTS", display_handle.clone()),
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
            xdg_toplevel_tag_manager: XdgToplevelTagManager::new::<Self>(&display_handle),
            output_management_state: OutputManagementState::new(&display_handle),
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
            xwayland_keyboard_grab_state: XWaylandKeyboardGrabState::new::<Self>(&display_handle),
            xwm: None,
        };
        let mut windows = WindowRegistry::default();
        windows.next_window_id = 1;
        windows.next_stack_serial = StackSerial {
            epoch: 0,
            sequence: 1,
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
            session_lock_recovery_clients: client_allowlist("MISTY_SESSION_LOCK_RECOVERY_CLIENTS"),
            inhibitors: std::collections::HashSet::new(),
            idle_inhibit_child: None,
            seat,
            pointer,
            pointer_constraints: ConstraintTracker::default(),
            pointer_pos: Point::from((0.0, 0.0)),
            absolute_history: HashMap::new(),
            active_window: None,
            drag: None,
            resize: None,
            keybinds: Vec::new(),
            #[cfg(feature = "drm")]
            drm_session: None,
            drm_hardware_modeset: false,
            output_transform_supported: true,
            pending_mode_sets: Vec::new(),
            disabled_outputs: HashSet::new(),
            pending_output_toggles: Vec::new(),
            pending_output_transforms: Vec::new(),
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
            scenes: HashMap::new(),
            ui_scenes: ui::scene::UiSceneRegistry::default(),
            virtual_keyboard_routes: Default::default(),
            hud_engine: ui::blitz::BlitzEngine::new(),
            titlebar_engine: ui::blitz::BlitzEngine::new(),
            ime_overlay,
            overlay_ime_active: false,
            overlay_ime_target: None,
            overlay: OverlayState::default(),
            layers: LayerState::default(),
            tiles: crate::tile::TileState::default(),
            theme: crate::theme::ThemeState::default(),
            redraw_dirty: true,
            // 開発用インスペクタ HUD (env で既定ON)。
            inspect: crate::env_flag("MISTY_INSPECT"),
            anim: anim::AnimManager::new(),
            anim_config: anim::AnimConfig {
                // 環境変数の reduceMotion は設定ファイルより先に効く
                // (テンプレート/JSから設定する前でも安全側になる)。
                reduced_motion: crate::env_flag("MISTY_REDUCE_MOTION"),
                ..anim::AnimConfig::default()
            },
            mark_anim: anim::RectAnim::new(),
            timeline: crate::timeline::TimelineManager::new(),
            timeline_done: Vec::new(),
            effects: effects::EffectsCache::new(),
            effects_config: effects::EffectsConfig::default(),
            layout_policy: LayoutPolicy::default(),
            window_config: WindowConfig::default(),
            input_policy: InputPolicy::default(),
            wm: wm::WmState::default(),
            window_rules: Vec::new(),
            bridge_rules: Vec::new(),
            session_rules: Vec::new(),
            session_dirty: false,
            input_capture: InputCapture::default(),
            keyboard_config,
            input_device_config: InputDeviceConfig::default(),
            #[cfg(feature = "drm")]
            input_devices: Vec::new(),
            #[cfg(feature = "drm")]
            input_device_connectors: HashMap::new(),
            #[cfg(feature = "drm")]
            absolute_input_devices: std::collections::HashSet::new(),
            pending_inputs: std::collections::VecDeque::new(),
            pending_scene_events: Vec::new(),
            style_dirty: true,
            decoration_dirty: true,
            hovered_window: None,
            high_contrast: crate::env_flag("MISTY_HIGH_CONTRAST"),
            marks: Vec::new(),
            grid_config: GridConfig::default(),
            running: Arc::new(AtomicBool::new(true)),
            refresh_hz: 60,
            socket_name: OsString::new(),
            xwayland: None,
            children: Vec::new(),
        }
    }

    /// 指定出力の有効テーマ (global + その出力の patch) をsceneへ適用する。
    ///
    /// custom property は document ごとに解決されるため、出力ごとに独立した
    /// document を持つ scene model が per-output テーマの土台になる。
    /// 戻り値は「どこかの scene でテーマが変化したか」。
    pub(crate) fn apply_theme_to_output(&mut self, output: &Output) -> bool {
        let css = format!(
            "{}{}",
            self.theme.effective(output.name().as_str()).css_variables(),
            accessibility_css(self.high_contrast)
        );
        let changed = self.ui_scenes.set_theme_css_for_output(output, &css);
        if changed {
            self.redraw_dirty = true;
        }
        changed
    }

    /// テーマ変更を全sceneへ反映する。
    ///
    /// global テーマを変えた場合は全出力へ、per-output パッチを変えた場合は
    /// その出力のみへ適用する。
    ///
    /// global を変更しても **per-output パッチは上書きしない**。
    /// 各 scene には「その出力の有効テーマ (global + その出力のpatch)」
    /// を適用する (出力名は scene ごとに独立に持つ)。
    pub(crate) fn apply_theme(&mut self, scope: Option<&str>) -> bool {
        let mut changed = false;
        match scope {
            // 出力別パッチ: その出力だけへ適用する。
            Some(name) => {
                let css = format!(
                    "{}{}",
                    self.theme.effective(name).css_variables(),
                    accessibility_css(self.high_contrast)
                );
                changed |= self.ui_scenes.set_theme_css_for_output_name(name, &css);
            }
            // global テーマ: 全 scene へ、その出力の有効テーマを適用する。
            None => {
                let mut css_by_output = std::collections::BTreeMap::new();
                for output in self.space.outputs() {
                    css_by_output.insert(
                        output.name().to_string(),
                        format!(
                            "{}{}",
                            self.theme.effective(output.name().as_str()).css_variables(),
                            accessibility_css(self.high_contrast)
                        ),
                    );
                }
                // 出力名が未知の scene (切断済みなど) には global を当てる。
                let fallback = format!(
                    "{}{}",
                    self.theme.global().css_variables(),
                    accessibility_css(self.high_contrast)
                );
                changed |= self
                    .ui_scenes
                    .set_theme_css_by_output(&css_by_output, &fallback);
            }
        }
        if changed {
            self.redraw_dirty = true;
        }
        changed
    }

    /// 指定出力のscene documentを現在のsource/sizeへ準備する。
    ///
    /// 戻り値はdocumentが差し替えられたか。差し替え時はscene-local DOM state
    /// が破棄されるため、focused scene のglobal focusも解除される。
    pub(crate) fn ensure_ui_scene_document(&mut self, output: &Output) -> bool {
        // テーマの custom property を先に適用する (document 生成より前)。
        self.apply_theme_to_output(output);
        // overlay sceneは出力transform適用前のmodeサイズをcanonical viewportとする。
        // DRM compositorがscene全体を後でtransformするため、prepare/render/hit testを
        // 同じ座標系へ揃える。
        let physical = crate::outputs::overlay_physical_size(output);
        let source = self
            .overlay
            .source_for_output(&output.name())
            .map(str::to_owned);
        let scale = crate::outputs::scale(output);
        let html = source.unwrap_or_else(|| default_overlay_html(physical.w, physical.h, scale));
        let changed = self.ui_scenes.ensure_document(
            output,
            &html,
            physical.w.max(1) as u32,
            physical.h.max(1) as u32,
            scale,
        );
        if changed {
            if let Some(scene) = self.ui_scenes.scene_mut(output) {
                scene.render.dirty = true;
            }
            self.redraw_dirty = true;
        }
        changed
    }

    /// 指定出力のlayer sceneを現在のsource/矩形へ準備する。
    ///
    /// policyに無いlayer sceneは破棄し、在るlayerはdocumentとviewportを揃える。
    /// 出力のdetachではpolicyを保持するため、replugで同じlayerが再適用される。
    pub(crate) fn ensure_layer_scenes(&mut self, output: &Output) -> bool {
        let specs = self.layers.effective_specs(output.name().as_str());
        let mut changed = false;

        // テーマの custom property を先に適用する (document 生成より前)。
        self.apply_theme_to_output(output);

        // policyに無いlayer sceneを破棄する。
        let existing: Vec<String> = self
            .ui_scenes
            .layer_scenes(output)
            .into_iter()
            .map(|(id, _)| id.to_string())
            .collect();
        for id in existing {
            if !specs.iter().any(|spec| spec.id == id) {
                if let Some(scene_id) = self.ui_scenes.detach_layer(output, &id) {
                    tracing::info!(
                        "ui layer scene detached: output={} layer={} scene={}",
                        output.name(),
                        id,
                        scene_id.value()
                    );
                }
                changed = true;
            }
        }

        let physical = crate::outputs::overlay_physical_size(output);
        let scale = crate::outputs::scale(output);
        for spec in specs {
            let Some(rect) = crate::layer::layer_rect(&spec, physical, scale) else {
                continue;
            };
            let changed_doc = self
                .ui_scenes
                .ensure_layer_document(output, &spec.id, &spec.html, rect, scale, spec.input);
            changed |= changed_doc;
        }
        if changed {
            self.redraw_dirty = true;
        }
        changed
    }

    /// タイル scene (E-1c) を現在の定義/矩形へ準備する。
    ///
    /// - policy に無いタイル scene は破棄し、在るタイルは document と
    ///   viewport を揃える。
    /// - 出力の detach では policy を保持するため、replug で同じタイルが
    ///   再適用される (layer scene と同じ扱い)。
    /// - タイルは窓より背面に描画される (z-order:
    ///   `background → tile → decoration → window → layer → overlay`)。
    pub(crate) fn ensure_tile_scenes(&mut self, output: &Output) -> bool {
        let specs = self.tiles.effective_specs(output.name().as_str());
        let mut changed = false;

        // テーマの custom property を先に適用する (document 生成より前)。
        self.apply_theme_to_output(output);

        // policy に無いタイル scene を破棄する。
        let existing: Vec<String> = self
            .ui_scenes
            .tile_scenes(output)
            .into_iter()
            .map(|(id, _)| id.to_string())
            .collect();
        for id in existing {
            if !specs.iter().any(|spec| spec.id == id) {
                if let Some(scene_id) = self.ui_scenes.detach_tile(output, &id) {
                    tracing::info!(
                        "ui tile scene detached: output={} tile={} scene={}",
                        output.name(),
                        id,
                        scene_id.value()
                    );
                }
                changed = true;
            }
        }

        let physical = crate::outputs::overlay_physical_size(output);
        let scale = crate::outputs::scale(output);
        for spec in specs {
            let Some(rect) = crate::tile::tile_rect(&spec, physical, scale) else {
                // 出力から1画面以上外れたタイルは scene を作らない。
                continue;
            };
            changed |= self
                .ui_scenes
                .ensure_tile_document(output, &spec.id, &spec.html, rect, scale, spec.input);
        }
        if changed {
            self.redraw_dirty = true;
        }
        changed
    }

    /// live出力と UI scene registry を同期し、各sceneのdocumentを準備する。
    ///
    /// headless backend は physical render を行わないため、同じ処理でDOM APIと
    /// pointer/keyboard routingを検証できる。sourceまたはsizeが変わると旧
    /// documentは破棄され、focused scene のglobal focusとIMEも解除される。
    pub(crate) fn prepare_ui_scenes(&mut self) {
        let outputs: Vec<Output> = self.space.outputs().cloned().collect();
        // 出力集合の変化を overlay source policy へ通知する。detach済み出力の
        // per-output sourceは保持し、replugで同じ出力名へ戻ったときに再適用
        // する (scene/DOM/textureの破棄はregistryが担当)。
        let live_names: Vec<String> = outputs.iter().map(|o| o.name()).collect();
        // detach済み出力のper-output sourceを保持する。保持対象は出力の
        // 插抜以外では変化しないため、集合が変わった時だけログへ残す
        // (毎ループで書くとログが膨れ上がる)。
        if let Some(retained_sources) = self.overlay.on_outputs_changed(&live_names) {
            if !retained_sources.is_empty() {
                tracing::debug!(
                    "overlay source policy: retaining per-output sources for detached outputs: {}",
                    retained_sources.join(", ")
                );
            }
        }
        let had_focus = self.ui_scenes.focused_id();
        let scene_count = self.ui_scenes.scene_count();
        let detached = self.ui_scenes.sync_outputs(&outputs);
        let scene_set_changed = self.ui_scenes.scene_count() != scene_count || !detached.is_empty();
        if scene_set_changed {
            js::set_outputs(self.output_infos());
        }
        for result in detached {
            tracing::info!(
                "ui scene detached: output={} scene={} layer={:?} decoration={:?} tile={:?} focused={} hovered={}",
                result.output_name,
                result.scene_id.value(),
                result.layer,
                result.decoration,
                result.tile,
                result.was_focused,
                result.was_hovered
            );
        }

        for output in &outputs {
            self.ensure_ui_scene_document(output);
            self.ensure_layer_scenes(output);
            self.ensure_tile_scenes(output);
        }

        self.ui_scenes.reconcile_focus();
        if had_focus.is_some() && self.ui_scenes.focused_id().is_none() {
            self.sync_overlay_ime();
        } else {
            // appのkeyboard focus変更でtext-input focusが奪われた場合も、
            // overlay activeなら次のinput dispatch前にdummyへ戻す。
            self.reconcile_overlay_ime_server_focus();
        }
    }

    /// focused scene の text input 状態と overlay IME を同期する。
    ///
    /// global keyboard/IME focus は常に scene 一つだけで、target scene が
    /// 変わるとIMEをdisable→enableして変換途中状態をリセットする。
    pub(crate) fn reconcile_overlay_ime_server_focus(&mut self) {
        let active = self.overlay_ime_active;
        self.reconcile_overlay_ime_server_focus_for(active);
    }

    /// overlay desired stateに合わせてserver-side text-input focusを同期する。
    ///
    /// keyboard focusそのものはapp surfaceへ残し、text-input focusだけを内部
    /// dummy clientへrouteする。遷移では旧clientへleaveを送り、active text-input
    /// objectをclearして、IMEをdeactivateしてから新しいclientへenterする。
    fn reconcile_overlay_ime_server_focus_for(&mut self, active: bool) {
        use smithay::wayland::text_input::TextInputSeat;

        let keyboard_focus = self
            .seat
            .get_keyboard()
            .and_then(|keyboard| keyboard.current_focus());
        let text_input = self.seat.text_input().clone();
        let desired = if active {
            let Some(surface) = self.protocols.ime_surface.clone() else {
                // 内部text-input clientがまだsurfaceを作っていない間は、既存
                // appのtext-input focusを奪わない。keyboard focus overrideも
                // 無効のまま通常のapp text-input focusを保持する。
                self.seat.set_keyboard_focus_override(None);
                return;
            };
            // keyboard focusとtext-input focusのrouteを分離する。override中は
            // appのkeyboard focus移動がtext-input sessionをleave/enterしない。
            self.seat.set_keyboard_focus_override(Some(surface.clone()));
            Some(surface)
        } else {
            self.seat.set_keyboard_focus_override(None);
            keyboard_focus
        };

        let current = text_input.focus();
        let unchanged = match (&current, &desired) {
            (Some(current), Some(desired)) => current.id() == desired.id(),
            (None, None) => true,
            _ => false,
        };
        if unchanged {
            return;
        }

        let seat = self.seat.clone();
        seat.set_text_input_focus_with_enter_leave(self, desired);
    }

    pub(crate) fn sync_overlay_ime(&mut self) {
        let focused = self.ui_scenes.focused_info();
        let target = self.ui_scenes.focused_ime_target();
        let old_target = self.overlay_ime_target;
        let active = target.is_some();
        let active_changed = active != self.overlay_ime_active;
        let target_changed = old_target != target;

        let context = focused
            .as_ref()
            .filter(|info| Some(info.target) == target)
            .map(|info| (info.caret, info.surrounding.clone()));
        let caret = context.as_ref().and_then(|(caret, _)| {
            let caret = (*caret)?;
            let output = self.ui_scenes.focused_output()?;
            Some(crate::outputs::overlay_rect_to_global(self, &output, caret))
        });
        let surrounding = context.and_then(|(_, surrounding)| surrounding);

        // server-side focusを先にordered protocol transitionさせる。内部clientは実際の
        // `enter` 受信後だけenable requestを送り、server focusとenabled stateを
        // 分離しない。
        self.reconcile_overlay_ime_server_focus_for(active);

        if let Some(ime) = self.ime_overlay.as_mut() {
            ime.set_target(target, caret, surrounding);
        }
        self.overlay_ime_target = target;
        self.overlay_ime_active = active;

        if active_changed || target_changed {
            tracing::debug!(
                "overlay IME: set_active={active} target={target:?} (surface={})",
                self.protocols.ime_surface.is_some()
            );
        }
    }

    /// オーバーレイIMEが有効なとき、カーソル矩形の変化をIMEへ再送する。
    /// (入力・変換の進行で候補ウィンドウ位置を追従させる)
    pub(crate) fn refresh_overlay_ime_cursor(&mut self) {
        if !self.overlay_ime_active {
            return;
        }
        let Some(info) = self.ui_scenes.focused_info() else {
            return;
        };
        if self.overlay_ime_target != Some(info.target) {
            return;
        }
        let caret = info.caret.and_then(|caret| {
            let output = self.ui_scenes.focused_output()?;
            Some(crate::outputs::overlay_rect_to_global(self, &output, caret))
        });
        if let Some(ime) = self.ime_overlay.as_mut() {
            ime.update_cursor(caret);
            ime.update_surrounding(info.surrounding.clone());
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

#[cfg(test)]
mod tests {
    use super::MistyState;

    #[test]
    fn argv_falls_back_to_command_for_invalid_pid() {
        assert_eq!(
            MistyState::argv_for_pid(0, "fallback"),
            vec!["fallback".to_string()]
        );
        assert_eq!(
            MistyState::argv_for_pid(-1, "fallback"),
            vec!["fallback".to_string()]
        );
        assert!(MistyState::argv_for_pid(0, "").is_empty());
    }

    #[test]
    fn current_process_metadata_is_readable() {
        let pid = std::process::id() as i32;
        let argv = MistyState::argv_for_pid(pid, "fallback");
        assert!(!argv.is_empty());
        assert_ne!(argv, vec!["fallback".to_string()]);
        assert!(!MistyState::cmd_for_pid(pid).is_empty());
        assert!(MistyState::cmd_for_pid(0).is_empty());
    }
}

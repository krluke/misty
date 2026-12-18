//! 画面を持たない headless バックエンド。
//!
//! 仮想出力を1つ作り、WaylandソケットとHTTPブリッジを公開するが描画は行わない。
//! CI/VM や、表示環境の無い場所で JS/API/レイアウトの回帰を確認する用途。
//! バックエンド非依存の毎周処理は winit/DRM と同じ `CoreLoop` を共有する。
//!
//! 有効化: `MISTY_BACKEND=headless misty-compositor`

use super::*;

use std::path::PathBuf;

use anyhow::Result;

use smithay::reexports::{calloop::EventLoop, wayland_server::backend::GlobalId};

/// `WxH` を仮想出力サイズへ変換する。
fn parse_headless_size(value: &str) -> Option<(i32, i32)> {
    let (w, h) = value.split_once(['x', 'X'])?;
    let w = w.trim().parse::<i32>().ok()?;
    let h = h.trim().parse::<i32>().ok()?;
    Some((w.clamp(1, 16384), h.clamp(1, 16384)))
}

/// 仮想出力のサイズ (`MISTY_HEADLESS_SIZE=WxH`、既定 `1280x800`)。
fn headless_size() -> (i32, i32) {
    std::env::var("MISTY_HEADLESS_SIZE")
        .ok()
        .and_then(|v| parse_headless_size(&v))
        .unwrap_or((1280, 800))
}

/// 仮想出力の個数を1..8へ制限して解釈する。
fn parse_headless_output_count(value: &str) -> Option<usize> {
    value.parse::<usize>().ok().map(|n| n.clamp(1, 8))
}

/// 仮想出力の個数 (`MISTY_HEADLESS_OUTPUTS`、既定1、最大8)。マルチ出力検証用。
fn headless_output_count() -> usize {
    std::env::var("MISTY_HEADLESS_OUTPUTS")
        .ok()
        .and_then(|v| parse_headless_output_count(&v))
        .unwrap_or(1)
}

/// headless hotplug regression control file。
///
/// ファイルには希望する仮想出力数 (0..=8) を書く。指定しない場合は
/// runtime hotplug notificationを無効にする。headless backend専用のtest hook。
fn headless_hotplug_control_path() -> Option<PathBuf> {
    std::env::var_os("MISTY_HEADLESS_HOTPLUG_CONTROL")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// hotplug control fileの出力数。0..=8へ制限する。
fn parse_headless_hotplug_count(value: &str) -> Option<usize> {
    value.trim().parse::<usize>().ok().map(|count| count.min(8))
}

/// headless resize regression control file。
///
/// ファイルには `WxH` を書く。output-management外のresizeがheadのmode、
/// current_mode、position、serial、manager.doneへ反映されることを検証する。
fn headless_resize_control_path() -> Option<PathBuf> {
    std::env::var_os("MISTY_HEADLESS_RESIZE_CONTROL")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// 仮想出力のscaleを共通サポート範囲へ制限して解釈する。
fn parse_headless_scale(value: &str) -> Option<f64> {
    outputs::parse_scale(value)
}

/// 仮想出力のrefreshを24..360Hzへ制限して解釈する。
fn parse_headless_refresh(value: &str) -> Option<i32> {
    value.parse::<i32>().ok().map(|r| r.clamp(24, 360))
}

/// headlessのsession-lock protocol simulatorを有効にするか。
///
/// headlessにはphysical outputがないため、既定ではpresentをsimulationしない。
/// 回帰clientだけが明示的に `1` を指定して、virtual presentを模した状態機械を
/// 検証する。simulation eventはphysical presentの証拠にはしない。
fn parse_headless_session_lock_simulation(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim).map(str::to_ascii_lowercase).as_deref(),
        Some("1" | "true" | "yes" | "on")
    )
}

fn headless_session_lock_simulate_present() -> bool {
    parse_headless_session_lock_simulation(
        std::env::var("MISTY_HEADLESS_SESSION_LOCK_SIMULATE_PRESENT")
            .ok()
            .as_deref(),
    )
}

/// headless仮想出力とwl_output global。
struct HeadlessOutput {
    output: Output,
    global: GlobalId,
}

/// 仮想outputをSpaceへmapし、Output側の現在位置も同期する。
///
/// `Space::map_output` だけでは `Output::current_location` が更新されないため、
/// output-managementのhead位置とSpace layoutがずれないよう両方を更新する。
fn map_headless_output(state: &mut MistyState, output: &Output, logical_x: i32) {
    let location = Point::<i32, Logical>::from((logical_x, 0));
    output.change_current_state(None, None, None, Some(location));
    state.space.map_output(output, (logical_x, 0));
}

/// 仮想outputをlogical幅で左から右へ並べ直す。
fn repack_headless_outputs(state: &mut MistyState, outputs: &[HeadlessOutput]) {
    let mut logical_x = 0;
    for entry in outputs {
        map_headless_output(state, &entry.output, logical_x);
        let (logical_width, _) = crate::outputs::logical_size(&entry.output);
        logical_x = logical_x.saturating_add(logical_width.max(1));
    }
}

/// 仮想outputの代替mode (現在modeの半解像度)。
///
/// `wlr-output-management-v1` の set_mode は出力へ広告済みのmodeしか
/// 選べないため、mode変更要求を回帰検証できるよう代替modeも広告する。
fn headless_alternate_mode(mode: Mode) -> Mode {
    Mode {
        size: Size::new((mode.size.w / 2).max(1), (mode.size.h / 2).max(1)),
        refresh: mode.refresh,
    }
}

/// 仮想outputを作る。
fn create_headless_output(
    display_handle: &DisplayHandle,
    index: usize,
    _size: (i32, i32),
    scale: f64,
    mode: Mode,
) -> HeadlessOutput {
    let output = Output::new(
        format!("misty-headless-{index}"),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Misty".into(),
            model: "Headless".into(),
        },
    );
    let global = output.create_global::<MistyState>(display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Normal),
        Some(OutputScale::Fractional(scale)),
        Some((0, 0).into()),
    );
    output.set_preferred(mode);
    // 代替modeを広告する (mode変更要求の回帰検証用)。
    output.add_mode(headless_alternate_mode(mode));
    HeadlessOutput { output, global }
}

pub(crate) fn run() -> Result<()> {
    let mut event_loop: EventLoop<MistyState> =
        EventLoop::try_new().map_err(|e| anyhow::anyhow!("eventloop: {e:?}"))?;
    let mut display: Display<MistyState> =
        Display::new().map_err(|e| anyhow::anyhow!("display: {e:?}"))?;
    let display_handle = display.handle();

    let socket_name_env =
        std::env::var("MISTY_SOCKET").unwrap_or_else(|_| "wayland-misty-0".to_string());
    let socket = ListeningSocketSource::with_name(&socket_name_env)
        .map_err(|e| anyhow::anyhow!("socket: {e:?}"))?;
    let socket_name = socket.socket_name().to_os_string();

    let output_scale = std::env::var("MISTY_SCALE")
        .ok()
        .and_then(|v| parse_headless_scale(&v))
        .unwrap_or(1.0);
    let refresh_hz = std::env::var("MISTY_REFRESH")
        .ok()
        .and_then(|v| parse_headless_refresh(&v))
        .unwrap_or(60);
    let (w, h) = headless_size();
    let mode = Mode {
        size: (w, h).into(),
        refresh: refresh_hz * 1000,
    };
    // 仮想出力は `MISTY_HEADLESS_OUTPUTS` 個を左から右へ並べる (既定1)。
    let count = headless_output_count();
    let mut outputs = Vec::with_capacity(count);
    for index in 0..count {
        outputs.push(create_headless_output(
            &display_handle,
            index,
            (w, h),
            output_scale,
            mode,
        ));
    }

    let mut state = MistyState::new(display_handle.clone(), event_loop.handle());
    state.socket_name = socket_name.clone();
    state.refresh_hz = refresh_hz;
    // Space上の出力位置はlogical座標。物理mode幅ではなくscale/transformを
    // 反映した論理幅だけ次の出力を進めない。
    repack_headless_outputs(&mut state, &outputs);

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
    tracing::info!(" Misty Compositor (headless backend) 起動");
    tracing::info!(" WAYLAND_DISPLAY={:?}", socket_name);
    tracing::info!(
        " 仮想出力: {}個 {}x{} @ {}Hz (描画なし)",
        count,
        w,
        h,
        refresh_hz
    );
    tracing::info!("==============================================");

    // JSの `Misty.outputs()` が起動直後から出力一覧とscene IDを返すようにする。
    // registryを先に同期し、scene未生成の`sceneId: null`を起動時に公開しない。
    // (JS設定の読み込みは MistyJs::new() 内で行われるため、その前に
    //  出力スナップショットを投入する)
    state.prepare_ui_scenes();
    js::set_outputs(state.output_infos());

    let mut js = js::MistyJs::new();
    if !js.is_enabled() {
        tracing::warn!("running without JS runtime");
    }
    bridge::start();

    // XWaylandは既定で有効 (MISTY_NO_XWAYLAND=1で無効)。描画はされない。
    xwayland::init(&mut state);
    js::set_xwayland_status(state.xwayland_status_json());

    // セッション復元 (オプトイン) は winit/DRM と同様に適用する。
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

    let mut backend = HeadlessBackend {
        refresh_hz,
        session_lock_simulate_present: headless_session_lock_simulate_present(),
        outputs,
        next_output_index: count,
        output_size: (w, h),
        output_scale,
        mode,
        display_handle: display_handle.clone(),
        hotplug_control: headless_hotplug_control_path(),
        resize_control: headless_resize_control_path(),
        last_resize: None,
        last_frame_commit: 0,
    };
    if backend.session_lock_simulate_present {
        tracing::warn!(
            "headless: session-lock presentation simulation enabled; this is not physical present evidence"
        );
    }
    crate::backend::run_loop(
        &mut backend,
        &mut event_loop,
        &mut display,
        &mut state,
        &mut js,
    )?;

    tracing::info!("Misty Compositor (headless) 終了");
    Ok(())
}

/// 描画を行わないバックエンド。入力ソースも持たないため、`run_loop` の
/// 毎周処理 (JS/レイアウト/API) だけが回る。
struct HeadlessBackend {
    refresh_hz: i32,
    /// 明示指定時だけsession-lockのvirtual presentをsimulateする。
    /// 既定はfalseで、physical presentを模擬しないheadlessは期限でfinishedへ
    /// 終端する。
    session_lock_simulate_present: bool,
    /// 現在存在する仮想出力。
    outputs: Vec<HeadlessOutput>,
    /// 次に作る出力の連番。remove後の再追加でもhead identityを区別する。
    next_output_index: usize,
    output_size: (i32, i32),
    output_scale: f64,
    mode: Mode,
    display_handle: DisplayHandle,
    /// 任意output数の変更を要求するtest-only control file。
    hotplug_control: Option<PathBuf>,
    /// 出力mode/サイズの変更を要求するtest-only control file。
    resize_control: Option<PathBuf>,
    /// 最後に適用したresizeサイズ。
    last_resize: Option<(i32, i32)>,
    /// 最後にframe callbackを配送したときの `stats.commits`。
    /// headlessは描画しないが、clientのcommitを契機にframe callbackを返す。
    last_frame_commit: u64,
}

impl HeadlessBackend {
    /// control fileの希望出力数を読み取る。
    fn requested_output_count(&self) -> Option<usize> {
        let path = self.hotplug_control.as_ref()?;
        let value = std::fs::read_to_string(path).ok()?;
        parse_headless_hotplug_count(&value)
    }

    /// resize control fileの希望サイズを読み取る。
    fn requested_resize(&self) -> Option<(i32, i32)> {
        let path = self.resize_control.as_ref()?;
        let value = std::fs::read_to_string(path).ok()?;
        parse_headless_size(&value)
    }

    /// 仮想出力をcontrol fileのWxHへ変更し、output-managementへ通知する。
    fn reconcile_resize(&mut self, state: &mut MistyState) -> bool {
        let Some((width, height)) = self.requested_resize() else {
            return false;
        };
        if self.last_resize == Some((width, height)) {
            return false;
        }
        self.last_resize = Some((width, height));
        self.output_size = (width, height);
        self.mode.size = Size::<i32, Physical>::from((width, height));

        let Some(first) = self.outputs.first() else {
            // outputが0個の間にresize指定がある場合、次回の追加modeへ反映する。
            return false;
        };
        first
            .output
            .change_current_state(Some(self.mode), None, None, None);
        first.output.set_preferred(self.mode);
        crate::layer_shell::arrange_output(&first.output);
        repack_headless_outputs(state, &self.outputs);
        crate::output_management::notify_output_state_changed(state);
        state.layout_dirty = true;
        state.redraw_dirty = true;
        true
    }

    /// 仮想出力数をcontrol fileへ合わせて変更する。
    fn reconcile_hotplug(&mut self, state: &mut MistyState) -> bool {
        let Some(desired) = self.requested_output_count() else {
            return false;
        };
        if desired == self.outputs.len() {
            return false;
        }

        while self.outputs.len() > desired {
            let Some(removed) = self.outputs.pop() else {
                break;
            };
            state.space.unmap_output(&removed.output);
            self.display_handle
                .remove_global::<MistyState>(removed.global);
            // 消えた出力のdisable状態も破棄する (物理的に存在しない出力は
            // 再enableの対象にならない)。
            state.disabled_outputs.remove(&removed.output.downgrade());
            tracing::info!("headless: output {} disconnected", removed.output.name());
        }
        while self.outputs.len() < desired {
            let index = self.next_output_index;
            self.next_output_index = self.next_output_index.saturating_add(1);
            let entry = create_headless_output(
                &self.display_handle,
                index,
                self.output_size,
                self.output_scale,
                self.mode,
            );
            tracing::info!("headless: output {} connected", entry.output.name());
            self.outputs.push(entry);
        }

        // 出力位置をlogical幅で左から右へ並べ直す。
        repack_headless_outputs(state, &self.outputs);

        crate::output_management::notify_output_hotplug(state);
        // scene registryの同期後に共通prepare pathが出力一覧とscene IDを
        // まとめて公開する。ここでは旧scene IDのスナップショットを送らない。
        state.layout_dirty = true;
        state.redraw_dirty = true;
        true
    }
}

impl crate::backend::Backend for HeadlessBackend {
    fn refresh_hz(&self) -> i32 {
        self.refresh_hz
    }

    /// 出力のenable/disableをsoftware相当で適用する (D-2)。
    ///
    /// headlessにはphysical outputがないため、Spaceからのunmap/mapと
    /// `wl_output` globalの破棄/再生成が相当処理になる。
    fn apply_output_toggle(
        &mut self,
        state: &mut MistyState,
        output: &Output,
        enable: bool,
    ) -> crate::backend::OutputToggleResult {
        let Some(entry) = self
            .outputs
            .iter_mut()
            .find(|entry| entry.output == *output)
        else {
            return crate::backend::OutputToggleResult::Failed(format!(
                "output {} is not managed by the headless backend",
                output.name()
            ));
        };
        let display_handle = self.display_handle.clone();
        if enable {
            // globalを作り直してSpaceへmapし直す。位置はdisable前の位置を
            // 維持する (configurationでposition指定があればそちらが優先)。
            entry.global = output.create_global::<MistyState>(&display_handle);
            let location = output.current_location();
            output.change_current_state(None, None, None, Some(location));
            state.space.map_output(output, location);
            // `map_output` は末尾へ積むので、disable前の並びへ戻す
            // (出力の並びは focused() のフォールバックや /api/outputs に出る)。
            let order: Vec<Output> = self
                .outputs
                .iter()
                .map(|entry| entry.output.clone())
                .collect();
            crate::output_management::set_space_output_order(state, &order);
            tracing::info!("headless: output {} enabled", output.name());
        } else {
            state.space.unmap_output(output);
            display_handle.remove_global::<MistyState>(entry.global.clone());
            tracing::info!("headless: output {} disabled", output.name());
        }
        crate::backend::OutputToggleResult::Applied
    }

    /// 出力のtransform変更をsoftware相当で適用する (D-3)。
    ///
    /// headlessにはphysical displayがないため、出力のtransform stateだけを
    /// 書き換える。座標系 (logical size / pointer routing / IME caret) は
    /// `outputs::logical_size` 等が `Output::current_transform` から導出する
    /// ため、stateの更新だけで整合する。
    fn apply_output_transform(
        &mut self,
        state: &mut MistyState,
        output: &Output,
        transform: Transform,
    ) -> crate::backend::OutputTransformResult {
        if !self.outputs.iter().any(|entry| entry.output == *output) {
            return crate::backend::OutputTransformResult::Failed(format!(
                "output {} is not managed by the headless backend",
                output.name()
            ));
        }
        output.change_current_state(None, Some(transform), None, None);
        // transformで論理サイズが変わるため、layer-shellの再配置と
        // layoutの更新が必要。
        crate::layer_shell::arrange_output(output);
        state.layout_dirty = true;
        state.redraw_dirty = true;
        tracing::info!(
            "headless: output {} transform set to {:?}",
            output.name(),
            transform
        );
        crate::backend::OutputTransformResult::Applied
    }

    fn reconcile_outputs(&mut self, state: &mut MistyState) -> bool {
        // 仮想出力のresize/hotplugを入力処理より先に反映し、その後に共通loopが
        // scene registryを同期する。
        let resized = self.reconcile_resize(state);
        let hotplugged = self.reconcile_hotplug(state);
        // output-managementのenable/disable要求を処理する (D-2)。
        crate::backend::process_output_toggles(self, state);
        // output-managementのtransform変更要求を処理する (D-3)。
        crate::backend::process_output_transforms(self, state);
        resized || hotplugged
    }

    fn update(&mut self, state: &mut MistyState, _had_input: bool, _needs_redraw: bool) -> bool {
        // headlessにはphysical displayがないため、既定ではpresentをsimulation
        // しない。protocol lifecycleの回帰clientだけが明示的なsimulationを
        // opt-inする。physical presentを保証するbackendはDRMのvblankだけであり、
        // Winitのswap submitやheadless defaultを`locked`の根拠にしない。
        if state.session_lock.active() {
            let outputs: Vec<Output> = state.space.outputs().cloned().collect();
            if self.session_lock_simulate_present {
                for output in &outputs {
                    if let Some(tag) = state.session_lock.present_tag(output) {
                        session_lock::record_presented(state, output, tag);
                    }
                }
            }
            // present不能在検証するため、decision処理は常に行う。
            session_lock::maybe_confirm_lock(state);
            if self.session_lock_simulate_present {
                for output in outputs {
                    session_lock::send_frames(state, &output, state.clock.now());
                }
            }
        } else if state.stats.commits != self.last_frame_commit {
            // 描画しないheadlessでも、commitしたclientにはframe callbackを返す。
            // 外部のlayer-shell client (通知デーモン等) はこれを受けて次の描画や
            // surfaceの破棄を進めるため、返さないと通知のクリック処理などが完了しない。
            self.last_frame_commit = state.stats.commits;
            let time = state.clock.now();
            let outputs: Vec<Output> = state.space.outputs().cloned().collect();
            for output in &outputs {
                let windows: Vec<_> = state
                    .space
                    .elements_for_output(output)
                    .filter(|window| !state.is_closing(window))
                    .cloned()
                    .collect();
                for window in &windows {
                    window.send_frame(output, time, None, |_, _| Some(output.clone()));
                }
                crate::layer_shell::send_frames(output, time);
            }
        }
        true
    }

    fn renders(&self) -> bool {
        false
    }

    fn render(
        &mut self,
        _state: &mut MistyState,
        _structural: bool,
        _pointer_moved: bool,
        _last_pointer: Point<f64, Logical>,
    ) -> Result<crate::backend::RenderOutcome, RenderError> {
        Ok(crate::backend::RenderOutcome::skipped())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_headless_hotplug_count, parse_headless_output_count, parse_headless_refresh,
        parse_headless_scale, parse_headless_session_lock_simulation, parse_headless_size,
    };

    #[test]
    fn headless_size_is_parsed_and_bounded() {
        assert_eq!(parse_headless_size(" 1920 x 1080 "), Some((1920, 1080)));
        assert_eq!(parse_headless_size("0x99999"), Some((1, 16384)));
        assert_eq!(parse_headless_size("invalid"), None);
    }

    #[test]
    fn headless_output_count_is_bounded() {
        assert_eq!(parse_headless_output_count("0"), Some(1));
        assert_eq!(parse_headless_output_count("3"), Some(3));
        assert_eq!(parse_headless_output_count("99"), Some(8));
        assert_eq!(parse_headless_output_count("bad"), None);
    }

    #[test]
    fn headless_hotplug_count_allows_zero_and_is_bounded() {
        assert_eq!(parse_headless_hotplug_count("0"), Some(0));
        assert_eq!(parse_headless_hotplug_count("2\n"), Some(2));
        assert_eq!(parse_headless_hotplug_count("99"), Some(8));
        assert_eq!(parse_headless_hotplug_count("bad"), None);
    }

    #[test]
    fn headless_scale_and_refresh_are_bounded() {
        assert_eq!(parse_headless_scale("1.5"), Some(1.5));
        assert_eq!(parse_headless_scale("0.1"), Some(0.5));
        assert_eq!(parse_headless_scale("10"), Some(4.0));
        assert_eq!(parse_headless_scale("NaN"), None);
        assert_eq!(parse_headless_refresh("1"), Some(24));
        assert_eq!(parse_headless_refresh("144"), Some(144));
        assert_eq!(parse_headless_refresh("1000"), Some(360));
    }

    #[test]
    fn headless_session_lock_presentation_simulation_is_explicit_opt_in() {
        assert!(!parse_headless_session_lock_simulation(None));
        assert!(parse_headless_session_lock_simulation(Some("1")));
        assert!(parse_headless_session_lock_simulation(Some("true")));
        assert!(parse_headless_session_lock_simulation(Some("on")));
        assert!(!parse_headless_session_lock_simulation(Some("0")));
        assert!(!parse_headless_session_lock_simulation(Some("false")));
        assert!(!parse_headless_session_lock_simulation(Some("off")));
    }
}

//! バックエンド抽象化 (Phase 2)。
//!
//! winit/DRM/headless で異なる「入力の取り込み」と「1フレームの描画」だけを
//! `Backend` trait に閉じ込め、フレームペーシング・アイドル判定・エラー時の
//! バックオフ・セッション保存などの毎周処理は `run_loop` に共通化する。
//! これにより新バックエンド追加時も挙動が揃う。

use super::*;

use smithay::reexports::calloop::generic::Generic;
use smithay::reexports::calloop::{Interest, Mode, PostAction};
use std::os::fd::AsFd;
use std::time::Instant;

/// 1フレーム描画した結果。`queued` が true のとき実際にpresentされた。
/// `full`/`rects`/`area` は統計用のdamage (DRMは実damage、winitは0)。
pub(crate) struct RenderOutcome {
    pub queued: bool,
    pub full: bool,
    pub rects: u32,
    pub area: u64,
}

impl RenderOutcome {
    /// presentしなかった (バッファ枯渇等)。エラー扱いにはしない。
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    pub(crate) fn skipped() -> Self {
        Self {
            queued: false,
            full: false,
            rects: 0,
            area: 0,
        }
    }
}

/// 出力切替 (enable/disable) の結果 (D-2)。
pub(crate) enum OutputToggleResult {
    /// 切替が完了した。
    Applied,
    /// まだ完了できない (pending frameの完了待ち等)。次の周回で再試行する。
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    Deferred,
    /// 切替に失敗した。backendは状態を元へ戻し、output-managementは
    /// `failed` を返す (誤ったsuccessは返さない)。
    Failed(String),
}

/// 出力transform変更の結果 (D-3)。
pub(crate) enum OutputTransformResult {
    /// transformの変更が完了した。
    Applied,
    /// 変更に失敗した。backendは状態を元へ戻し、output-managementは
    /// `failed` を返す (誤ったsuccessは返さない)。
    Failed(String),
}

/// output-managementの保留enable/disable要求を処理する (D-2)。
///
/// backend固有の切替 (`wl_output` globalの破棄/再生成、DRMのconnector停止/
/// 再接続) を呼び、成功/失敗をoutput-managementへ返す。timeoutは `failed`。
///
/// 途中で失敗した場合は、適用済みのtoggleを逆方向で元へ戻す (best effort)。
pub(crate) fn process_output_toggles<B: Backend>(backend: &mut B, state: &mut MistyState) {
    let now = Instant::now();
    // 期限切れの要求を先に片付ける (queueに残り続けない)。
    let mut expired = Vec::new();
    state.pending_output_toggles.retain(|request| {
        if now > request.deadline {
            expired.push(request.clone());
            false
        } else {
            true
        }
    });
    for request in expired {
        tracing::warn!("output-management: output toggle timed out");
        // timeout前に適用済みのtoggleを元へ戻す (状態復元)。
        revert_output_toggles(backend, state, &request.applied);
        request.config.failed();
    }

    let Some(request) = state.pending_output_toggles.first().cloned() else {
        return;
    };
    for (index, toggle) in request.toggles.iter().enumerate() {
        let Some(output) = crate::output_management::output_by_name(state, &toggle.output) else {
            tracing::warn!(
                "output-management: output {} disappeared before the toggle",
                toggle.output
            );
            revert_output_toggles(backend, state, &request.toggles[..index]);
            state.pending_output_toggles.remove(0);
            request.config.failed();
            return;
        };
        match backend.apply_output_toggle(state, &output, toggle.enable) {
            OutputToggleResult::Applied => {
                // disable状態を反映する (known output集合とmanagerの
                // enabled stateの基準)。
                let weak = output.downgrade();
                if toggle.enable {
                    state.disabled_outputs.remove(&weak);
                } else {
                    state.disabled_outputs.insert(weak);
                }
                // 適用済みとして記録する (timeout時の状態復元用)。
                if let Some(pending) = state.pending_output_toggles.first_mut() {
                    pending.applied.push(toggle.clone());
                }
            }
            OutputToggleResult::Deferred => {
                // まだ完了できない。requestはqueueに残し、次の周回で再試行する。
                return;
            }
            OutputToggleResult::Failed(reason) => {
                tracing::warn!("output-management: output toggle failed: {reason}");
                revert_output_toggles(backend, state, &request.toggles[..index]);
                state.pending_output_toggles.remove(0);
                request.config.failed();
                return;
            }
        }
    }
    state.pending_output_toggles.remove(0);
    crate::output_management::complete_output_toggles(state, &request, true);
}

/// 適用済みのtoggleを逆方向で元へ戻す (best effort)。
///
/// timeout や失敗で応答が `failed` になるとき、途中まで適用されたtoggleを
/// 元へ戻して、状態が変わらないことを保証する。
pub(crate) fn revert_output_toggles<B: Backend>(
    backend: &mut B,
    state: &mut MistyState,
    toggles: &[crate::output_management::OutputToggle],
) {
    for toggle in toggles.iter().rev() {
        let Some(output) = crate::output_management::output_by_name(state, &toggle.output) else {
            continue;
        };
        let weak = output.downgrade();
        match backend.apply_output_toggle(state, &output, !toggle.enable) {
            OutputToggleResult::Applied => {
                if toggle.enable {
                    state.disabled_outputs.insert(weak);
                } else {
                    state.disabled_outputs.remove(&weak);
                }
            }
            OutputToggleResult::Deferred => {}
            OutputToggleResult::Failed(reason) => {
                tracing::warn!(
                    "output-management: failed to revert the toggle of {}: {reason}",
                    toggle.output
                );
            }
        }
    }
}

/// output-managementの保留transform変更要求を処理する (D-3)。
///
/// backend固有のtransform適用 (DRMのatomic commit、headless/winitのsoftware
/// 相当) を呼び、成功/失敗をoutput-managementへ返す。timeoutは `failed`。
///
/// 途中で失敗した場合は、適用済みの変更を元へ戻す (best effort)。
pub(crate) fn process_output_transforms<B: Backend>(backend: &mut B, state: &mut MistyState) {
    let now = Instant::now();
    // 期限切れの要求を先に片付ける (queueに残り続けない)。
    let mut expired = Vec::new();
    state.pending_output_transforms.retain(|request| {
        if now > request.deadline {
            expired.push(request.clone());
            false
        } else {
            true
        }
    });
    for request in expired {
        tracing::warn!("output-management: output transform change timed out");
        // timeout前に適用済みの変更を元へ戻す (状態復元)。
        revert_output_transforms(backend, state, &request.applied);
        request.config.failed();
    }

    let Some(request) = state.pending_output_transforms.first().cloned() else {
        return;
    };
    for change in request.changes.iter() {
        let Some(output) = crate::output_management::output_by_name(state, &change.output) else {
            tracing::warn!(
                "output-management: output {} disappeared before the transform change",
                change.output
            );
            revert_output_transforms(backend, state, &request.applied);
            state.pending_output_transforms.remove(0);
            request.config.failed();
            return;
        };
        // 復元用に変更前のtransformを覚えておく。
        let previous = output.current_transform();
        match backend.apply_output_transform(state, &output, change.transform) {
            OutputTransformResult::Applied => {
                // 適用済みとして記録する (timeout時の状態復元用)。
                if let Some(pending) = state.pending_output_transforms.first_mut() {
                    pending
                        .applied
                        .push(crate::output_management::AppliedTransform {
                            output: change.output.clone(),
                            previous,
                        });
                }
            }
            OutputTransformResult::Failed(reason) => {
                tracing::warn!("output-management: output transform change failed: {reason}");
                revert_output_transforms(backend, state, &request.applied);
                state.pending_output_transforms.remove(0);
                request.config.failed();
                return;
            }
        }
    }
    state.pending_output_transforms.remove(0);
    crate::output_management::complete_output_transforms(state, &request, true);
}

/// 適用済みのtransform変更を元へ戻す (best effort)。
///
/// timeout や失敗で応答が `failed` になるとき、途中まで適用された変更を
/// 元へ戻して、状態が変わらないことを保証する。
pub(crate) fn revert_output_transforms<B: Backend>(
    backend: &mut B,
    state: &mut MistyState,
    changes: &[crate::output_management::AppliedTransform],
) {
    for change in changes.iter().rev() {
        let Some(output) = crate::output_management::output_by_name(state, &change.output) else {
            continue;
        };
        match backend.apply_output_transform(state, &output, change.previous) {
            OutputTransformResult::Applied => {}
            OutputTransformResult::Failed(reason) => {
                tracing::warn!(
                    "output-management: failed to revert the transform of {}: {reason}",
                    change.output
                );
            }
        }
    }
}

/// バックエンドが提供する描画・入力のプリミティブ。
pub(crate) trait Backend {
    fn refresh_hz(&self) -> i32;
    /// 描画を行うバックエンドか。false (headless) なら毎周の描画判定を省く。
    fn renders(&self) -> bool {
        true
    }

    /// クライアントの新規commitを、次回のframe deadlineを待たずに即描画して
    /// よいか。DRMでは前フレームのpage flip (vblank acknowledgement) が完了
    /// していれば即commit可能。未完了のままqueueすると次vblankまで描画が
    /// 遅延し、WebKit等のframe callback駆動アニメーションが20fps程度に
    /// 落ちるため、vblank完了直後のcommitは立即描画する。
    fn ready_for_immediate_client_commit(&self) -> bool {
        false
    }

    /// scene document準備前に、backend固有の出力集合を同期する。
    ///
    /// DRM/headlessのhotplug・resizeをここで確定し、共通loopがscene registryを
    /// 更新してから入力を取り込むようにする。出力集合かmodeが変化した場合に
    /// `true` を返し、共通loopがscene registryの再同期を必要とする。
    fn reconcile_outputs(&mut self, _state: &mut MistyState) -> bool {
        false
    }

    /// calloopのdispatch前に、別ループ系のイベントを処理する (winit)。
    ///
    /// この時点ではscene documentが準備済み。Winitのresizeはイベント処理中にも
    /// sceneを再準備し、後続の同一event batchにあるinputへ古いdocumentを
    /// 渡さない。
    fn pre_dispatch(&mut self, _state: &mut MistyState, _js: &mut js::MistyJs) {}

    /// calloopのdispatch後にバックエンド固有イベントを処理する (libinput/session)。
    /// 戻り値は実入力があったか (DPMS復帰判定に使う)。
    fn post_dispatch(&mut self, _state: &mut MistyState, _js: &mut js::MistyJs) -> bool {
        false
    }

    /// 毎周呼ばれる状態更新 (DRMのDPMS)。描画可能ならtrue。
    fn update(&mut self, _state: &mut MistyState, _had_input: bool, _needs_redraw: bool) -> bool {
        true
    }

    /// output-managementのenable/disable要求を適用する (D-2)。
    ///
    /// 出力の `wl_output` globalの破棄/再生成と、DRMのconnector停止/再接続は
    /// backend固有の状態を持つため、backendが実行する。software相当の
    /// headless/winitではSpaceからのunmap/map だけでよい。
    ///
    /// 失敗時は `Failed` を返す。backendは状態を元へ戻したうえで
    /// output-managementへ `failed` を返させる (誤ったsuccessを出さない)。
    fn apply_output_toggle(
        &mut self,
        _state: &mut MistyState,
        _output: &Output,
        _enable: bool,
    ) -> OutputToggleResult {
        OutputToggleResult::Failed("output enable/disable is not supported by this backend".into())
    }

    /// output-managementのtransform変更要求を適用する (D-3)。
    ///
    /// `wl_output.transform` は出力のmonitor transformを保持するため、transformの
    /// 変更は出力の描画内容を回転させることを意味する。DRM backendではkernelの
    /// atomic commit (plane rotation) が必要で、opt-in
    /// (`MISTY_DRM_HARDWARE_TRANSFORM=1`) が無い場合は `Failed` を返す
    /// (誤ったsuccessを出さない)。
    ///
    /// software相当のheadless/winitでは出力のtransform stateを書き換えるだけで
    /// よい (座標系は `outputs::logical_size` 等がtransformから導出する)。
    fn apply_output_transform(
        &mut self,
        _state: &mut MistyState,
        _output: &Output,
        _transform: Transform,
    ) -> OutputTransformResult {
        OutputTransformResult::Failed(
            "output transform change is not supported by this backend".into(),
        )
    }

    /// winit用の推定damage記録。DRMはrender内で実damageを記録する。
    fn note_estimated_damage(
        &mut self,
        _state: &mut MistyState,
        _full: bool,
        _pointer_moved: bool,
    ) {
    }

    /// アイドル時のdispatchタイムアウト (既定50ms)。
    fn idle_timeout(&self) -> Duration {
        Duration::from_millis(50)
    }

    /// 1フレーム描画する。`Err` はバックオフ対象の描画失敗。
    fn render(
        &mut self,
        state: &mut MistyState,
        structural: bool,
        pointer_moved: bool,
        last_pointer: Point<f64, Logical>,
    ) -> Result<RenderOutcome, RenderError>;

    /// 終了時のフック。
    fn finish(&mut self, _state: &MistyState) {}
}

/// バックエンド非依存のメインループ。
///
/// 入力取り込み (`pre/post_dispatch`) → Waylandクライアント処理 → `CoreLoop` →
/// 描画判定/ペーシング → 描画、を1周分回す。描画の実体だけが `Backend` に委譲される。
pub(crate) fn run_loop<B: Backend>(
    backend: &mut B,
    event_loop: &mut EventLoop<MistyState>,
    display: &mut Display<MistyState>,
    state: &mut MistyState,
    js: &mut js::MistyJs,
) -> anyhow::Result<()> {
    let frame_interval = Duration::from_micros(1_000_000 / backend.refresh_hz().max(1) as u64);
    let mut core_loop = CoreLoop::new();
    let mut last_commits_seen = 0u64;
    let mut last_pointer_seen = Point::<f64, Logical>::from((0.0, 0.0));
    let mut last_windows_seen = 0usize;
    let mut idle_frames: u32 = 0;
    let mut was_structural_busy = true;
    let mut was_time_busy = true;
    let mut next_frame_deadline = Instant::now();
    let mut consecutive_render_errors: u32 = 0;
    let mut render_suspended_until = Instant::now();
    let mut last_render_error_log = Instant::now() - Duration::from_secs(2);

    // Waylandクライアントからのcommit/requestでcalloopを即時起床させる。
    // displayのevent-loop fdを監視しないと、クライアントcommitが次の
    // dispatch timeout (最大50ms) まで処理されず、frame callback駆動の
    // アニメーションが20fps程度に制限される。
    let wayland_poll_fd = display
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| anyhow::anyhow!("wayland display fd clone: {e}"))?;
    event_loop
        .handle()
        .insert_source(
            Generic::new(wayland_poll_fd, Interest::READ, Mode::Level),
            |_, _, _| Ok(PostAction::Continue),
        )
        .map_err(|e| anyhow::anyhow!("wayland display event source: {e}"))?;

    crate::load_template_ui(state);

    while state.running.load(Ordering::SeqCst) && !signals::interrupted() {
        // backend固有のhotplug/resizeを先に反映し、その後にscene registryを
        // 同期する。こうすると出力detachがWayland/libinput inputより先に確定し、
        // 消えたoutputへ同じ周でkey/pointerをrouteしない。
        backend.reconcile_outputs(state);
        if !state.running.load(Ordering::SeqCst) {
            break;
        }
        // 初周の入力からoverlay routingへ入できるよう、documentをinput dispatchより
        // 先に準備する。headlessも同じ共有経路でDOM/input stateを準備する。
        state.prepare_ui_scenes();
        // Winitの入力はprepare後に取り込む。resize eventはpre_dispatch内でも
        // 再prepareされるため、後続inputは更新済みdocumentを見る。
        backend.pre_dispatch(state, js);

        // 待機はsleepではなくdispatchのタイムアウトで行う。
        // アイドル時は長め、通常時は出力refresh間隔に合わせる。
        let timeout = if idle_frames > 60 {
            backend.idle_timeout()
        } else {
            frame_interval
        };
        event_loop.dispatch(Some(timeout), state)?;
        display.dispatch_clients(state)?;
        display.flush_clients()?;
        // オーバーレイの外部IMEイベント (commit/preedit) を取り込む。
        let ime_events = if state.session_lock.active() {
            Vec::new()
        } else {
            state
                .ime_overlay
                .as_mut()
                .map(|ime| ime.pump())
                .unwrap_or_default()
        };
        if !ime_events.is_empty() {
            let mut accepted = false;
            for tagged in ime_events {
                tracing::debug!("overlay IME event: {tagged:?}");
                if state
                    .ui_scenes
                    .handle_ime(tagged.target, tagged.event.clone())
                {
                    // 既存ログ契約は「適用済みevent」を明示する。stale eventは
                    // 別messageでdropとして区別する。
                    tracing::debug!("overlay IME apply: {:?}", tagged.event);
                    accepted = true;
                } else {
                    tracing::debug!("overlay IME drop stale event: {tagged:?}");
                }
            }
            if accepted {
                state.redraw_dirty = true;
                // 変換の進行でカーソルが動くため候補位置を追従させる。
                state.refresh_overlay_ime_cursor();
            }
        }
        state.space.refresh();
        // `Space::refresh`はdead roleを暗黙に除去するため、live stack serialも
        // 同じ境界でreconcileする。closing窓は破棄時にserialをsnapshot済み。
        let live_windows = state.space.elements().cloned().collect::<Vec<_>>();
        if state.windows.reconcile_stack_keys(live_windows.iter()) {
            state.redraw_dirty = true;
        }
        session_lock::check_client_alive(state);
        session_lock::refresh_outputs(state);
        state.protocols.popups.cleanup();
        if state
            .protocols
            .input_popups
            .retain(|_, popup| popup.alive())
        {
            state.redraw_dirty = true;
        }
        state.reap_children();

        // バックエンド固有入力の取り込み (libinput/session等)。
        // DRMのpending vblank evidenceもここでdrainする。lock deadline判定より
        // 先に最終black frameのpresent evidenceを取り込み、境界直前のvblankを
        //誤ってfinished扱いしない。
        // dispatch後のudev/headless control変更を、libinput/疑似inputの
        // ちょうど手前で再度反映する。出力detachやresizeイベントが
        // client dispatch後に到着しても、inputは古いoutput/viewportを
        // 参照しない。
        // Wayland client dispatchでoutput-managementのscale/transform_positionが
        // 変更された可能性があるため、backend inputの直前にもscene documentを
        // 再確認する。`reconcile_outputs`がfalseでも、document側のviewport
        // signature比較で変更を検知して更新できる。
        backend.reconcile_outputs(state);
        state.prepare_ui_scenes();
        let had_input = backend.post_dispatch(state, js);
        session_lock::maybe_confirm_lock(state);

        // JS bridgeから積まれた疑似inputを処理する前にも出力境界を再確認する。
        // headless controlと/api/inputが同じ周に届いても、scene registryの
        // 世代を先に確定する。
        // backend input処理中や直後にhotplug/resizeが到着した場合も、疑似input
        // をrouteする前にscene registryとviewportを確定する。
        backend.reconcile_outputs(state);
        state.prepare_ui_scenes();

        // バックエンド非依存の毎周処理を一括実行する。
        let core = core_loop.step(state, js, |state| {
            backend.reconcile_outputs(state);
        });
        let had_input = had_input || core.synthetic_input;

        let commits_changed = state.stats.commits != last_commits_seen;
        let pointer_moved = state.pointer_pos != last_pointer_seen;
        let mut structural = state.redraw_dirty
            || core.windows_now != last_windows_seen
            || core.structural_busy
            || was_structural_busy;
        // 窓アニメーション終了直後の最終配置も1フレーム描く (部分damageは
        // render側が前回との旧新矩形差分で出す)。全画面damageは要求しない。
        let mut needs_redraw =
            structural || core.time_busy || was_time_busy || commits_changed || pointer_moved;
        if !backend.renders() {
            // headless等: 描画しないのでdirtyを消費してアイドルへ落とす。
            state.redraw_dirty = false;
            needs_redraw = false;
        }

        // DPMS等の状態更新は描画の有無に関わらず毎周行う。
        let can_render = backend.update(state, had_input, needs_redraw);
        // DPMS復帰など update が全画面再描画を要求した場合、同周で描く。
        if state.redraw_dirty && backend.renders() {
            structural = true;
            needs_redraw = true;
        }
        backend.note_estimated_damage(state, structural || commits_changed, pointer_moved);

        let now = Instant::now();
        let mut rendered = false;
        let immediate_client_commit =
            commits_changed && backend.ready_for_immediate_client_commit();
        if needs_redraw
            && can_render
            && now >= render_suspended_until
            && (now >= next_frame_deadline || immediate_client_commit)
        {
            if now >= next_frame_deadline {
                next_frame_deadline =
                    advance_frame_deadline(next_frame_deadline, now, frame_interval);
            } else {
                // deadlineより早くクライアントcommitへ応答した場合も、次の
                // Misty主導アニメーションの基準は今からinterval後に置く。
                next_frame_deadline = now + frame_interval;
            }
            let frame_started = Instant::now();
            match backend.render(state, structural, pointer_moved, last_pointer_seen) {
                Ok(out) => {
                    if out.queued {
                        rendered = true;
                        if out.full || out.rects > 0 {
                            state.note_damage(out.full, out.rects, out.area);
                        }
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
                }
                Err(e) => {
                    consecutive_render_errors = consecutive_render_errors.saturating_add(1);
                    if last_render_error_log.elapsed() >= Duration::from_secs(2) {
                        tracing::warn!(
                            "render failing ({} consecutive): {e:?} — protocol side keeps running",
                            consecutive_render_errors
                        );
                        last_render_error_log = Instant::now();
                    }
                    let _context_lost = matches!(e, RenderError::ContextLost(_));
                    if consecutive_render_errors >= 10 {
                        render_suspended_until = Instant::now() + Duration::from_secs(2);
                    } else {
                        render_suspended_until = Instant::now()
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
            state.stats.frames_skipped = state.stats.frames_skipped.saturating_add(1);
            js::set_frame_stats(state.frame_stats_json());
        }
        was_structural_busy = core.structural_busy;
        was_time_busy = core.time_busy;
        // frame pacingで描画を見送った場合は「見た」ことにしない。
        if rendered || !needs_redraw {
            last_commits_seen = state.stats.commits;
            last_pointer_seen = state.pointer_pos;
            last_windows_seen = core.windows_now;
        }
        // DRM vblank acknowledgement等でpost_dispatchが完了させたframe callbackや
        // その他の送信イベントを、次のdispatch timeoutを待たずにクライアントへ
        // 送り出す。これが遅れるとWebKitの次フレーム描画開始が丸ごと遅れる。
        display.flush_clients()?;
    }

    session::save(state);
    backend.finish(state);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{revert_output_toggles, Backend, OutputToggleResult, RenderOutcome};
    use crate::output_management::OutputToggle;
    use crate::MistyState;
    use smithay::{
        output::{Output, PhysicalProperties, Subpixel},
        reexports::{calloop::EventLoop, wayland_server::Display},
        utils::Point,
    };

    #[test]
    fn skipped_render_has_no_damage_or_present() {
        let out = RenderOutcome::skipped();
        assert!(!out.queued);
        assert!(!out.full);
        assert_eq!(out.rects, 0);
        assert_eq!(out.area, 0);
    }

    /// 出力を1つ作る (テスト用)。
    fn test_output() -> Output {
        Output::new(
            "test-output".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        )
    }

    /// toggleの適用内容を記録するだけのbackend (D-2のテスト用)。
    struct RecordingBackend {
        applied: Vec<(String, bool)>,
    }

    impl Backend for RecordingBackend {
        fn refresh_hz(&self) -> i32 {
            60
        }

        fn apply_output_toggle(
            &mut self,
            _state: &mut MistyState,
            output: &Output,
            enable: bool,
        ) -> OutputToggleResult {
            self.applied.push((output.name().to_string(), enable));
            OutputToggleResult::Applied
        }

        fn render(
            &mut self,
            _state: &mut MistyState,
            _structural: bool,
            _pointer_moved: bool,
            _last_pointer: Point<f64, smithay::utils::Logical>,
        ) -> Result<RenderOutcome, super::RenderError> {
            Ok(RenderOutcome::skipped())
        }
    }

    /// timeout/失敗時は、適用済みのtoggleを逆方向で元へ戻す (D-2)。
    ///
    /// 1つのconfigurationで複数出力を切り替えるため、途中まで適用されて
    /// 応答が `failed` になった場合、適用済みの分だけ戻さないと出力が
    /// disableされたまま残る (誤った状態になる)。
    #[test]
    fn reverting_applied_toggles_restores_the_previous_state() {
        let event_loop: EventLoop<MistyState> = EventLoop::try_new().expect("event loop");
        let display: Display<MistyState> = Display::new().expect("display");
        let mut state = MistyState::new(display.handle(), event_loop.handle());
        let output = test_output();
        state.space.map_output(&output, (0, 0));
        let mut backend = RecordingBackend {
            applied: Vec::new(),
        };

        // disableを適用した状態。
        let weak = output.downgrade();
        state.disabled_outputs.insert(weak.clone());
        let toggles = vec![OutputToggle {
            output: output.name().to_string(),
            enable: false,
        }];

        revert_output_toggles(&mut backend, &mut state, &toggles);

        // 逆方向 (enable) でbackendへ委譲され、disable状態も解除される。
        assert_eq!(backend.applied.len(), 1);
        assert!(backend.applied[0].1);
        assert!(!state.disabled_outputs.contains(&weak));
    }

    /// 適用済みのtoggleが無い場合は、backendを呼ばない (無害なno-op)。
    #[test]
    fn reverting_nothing_does_not_touch_the_backend() {
        let event_loop: EventLoop<MistyState> = EventLoop::try_new().expect("event loop");
        let display: Display<MistyState> = Display::new().expect("display");
        let mut state = MistyState::new(display.handle(), event_loop.handle());
        let mut backend = RecordingBackend {
            applied: Vec::new(),
        };
        revert_output_toggles(&mut backend, &mut state, &[]);
        assert!(backend.applied.is_empty());
    }
}

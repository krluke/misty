//! 画面を持たない headless バックエンド。
//!
//! 仮想出力を1つ作り、WaylandソケットとHTTPブリッジを公開するが描画は行わない。
//! CI/VM や、表示環境の無い場所で JS/API/レイアウトの回帰を確認する用途。
//! バックエンド非依存の毎周処理は winit/DRM と同じ `CoreLoop` を共有する。
//!
//! 有効化: `NEXUS_BACKEND=headless nexus-compositor`

use super::*;

use anyhow::Result;

use smithay::reexports::calloop::EventLoop;

/// `WxH` を仮想出力サイズへ変換する。
fn parse_headless_size(value: &str) -> Option<(i32, i32)> {
    let (w, h) = value.split_once(['x', 'X'])?;
    let w = w.trim().parse::<i32>().ok()?;
    let h = h.trim().parse::<i32>().ok()?;
    Some((w.clamp(1, 16384), h.clamp(1, 16384)))
}

/// 仮想出力のサイズ (`NEXUS_HEADLESS_SIZE=WxH`、既定 `1280x800`)。
fn headless_size() -> (i32, i32) {
    std::env::var("NEXUS_HEADLESS_SIZE")
        .ok()
        .and_then(|v| parse_headless_size(&v))
        .unwrap_or((1280, 800))
}

/// 仮想出力の個数を1..8へ制限して解釈する。
fn parse_headless_output_count(value: &str) -> Option<usize> {
    value.parse::<usize>().ok().map(|n| n.clamp(1, 8))
}

/// 仮想出力の個数 (`NEXUS_HEADLESS_OUTPUTS`、既定1、最大8)。マルチ出力検証用。
fn headless_output_count() -> usize {
    std::env::var("NEXUS_HEADLESS_OUTPUTS")
        .ok()
        .and_then(|v| parse_headless_output_count(&v))
        .unwrap_or(1)
}

/// 仮想出力のscaleを0.5..4.0へ制限して解釈する。
fn parse_headless_scale(value: &str) -> Option<f64> {
    value
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite())
        .map(|s| s.clamp(0.5, 4.0))
}

/// 仮想出力のrefreshを24..360Hzへ制限して解釈する。
fn parse_headless_refresh(value: &str) -> Option<i32> {
    value.parse::<i32>().ok().map(|r| r.clamp(24, 360))
}

pub(crate) fn run() -> Result<()> {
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

    let output_scale = std::env::var("NEXUS_SCALE")
        .ok()
        .and_then(|v| parse_headless_scale(&v))
        .unwrap_or(1.0);
    let refresh_hz = std::env::var("NEXUS_REFRESH")
        .ok()
        .and_then(|v| parse_headless_refresh(&v))
        .unwrap_or(60);
    let (w, h) = headless_size();
    let mode = Mode {
        size: (w, h).into(),
        refresh: refresh_hz * 1000,
    };
    // 仮想出力は `NEXUS_HEADLESS_OUTPUTS` 個を左から右へ並べる (既定1)。
    let count = headless_output_count();
    let mut outputs = Vec::with_capacity(count);
    for i in 0..count {
        let output = Output::new(
            format!("nexus-headless-{i}"),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Nexus".into(),
                model: "Headless".into(),
            },
        );
        let _global = output.create_global::<NexusState>(&display_handle);
        let x = i as i32 * w;
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(output_scale)),
            Some((x, 0).into()),
        );
        output.set_preferred(mode);
        outputs.push(output);
    }

    let mut state = NexusState::new(display_handle.clone(), event_loop.handle());
    state.socket_name = socket_name.clone();
    state.refresh_hz = refresh_hz;
    for (i, output) in outputs.iter().enumerate() {
        state.space.map_output(output, (i as i32 * w, 0));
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
    tracing::info!(" Nexus Compositor (headless backend) 起動");
    tracing::info!(" WAYLAND_DISPLAY={:?}", socket_name);
    tracing::info!(
        " 仮想出力: {}個 {}x{} @ {}Hz (描画なし)",
        count,
        w,
        h,
        refresh_hz
    );
    tracing::info!("==============================================");

    // JSの `Nexus.outputs()` が起動直後から出力一覧を返すようにする。
    // (JS設定の読み込みは NexusJs::new() 内で行われるため、その前に
    //  出力スナップショットを投入する)
    js::set_outputs(state.output_infos());

    let mut js = js::NexusJs::new();
    if !js.is_enabled() {
        tracing::warn!("running without JS runtime");
    }
    bridge::start();

    // XWaylandは既定で有効 (NEXUS_NO_XWAYLAND=1で無効)。描画はされない。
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

    let mut backend = HeadlessBackend { refresh_hz };
    crate::backend::run_loop(
        &mut backend,
        &mut event_loop,
        &mut display,
        &mut state,
        &mut js,
    )?;

    tracing::info!("Nexus Compositor (headless) 終了");
    Ok(())
}

/// 描画を行わないバックエンド。入力ソースも持たないため、`run_loop` の
/// 毎周処理 (JS/レイアウト/API) だけが回る。
struct HeadlessBackend {
    refresh_hz: i32,
}

impl crate::backend::Backend for HeadlessBackend {
    fn refresh_hz(&self) -> i32 {
        self.refresh_hz
    }

    fn renders(&self) -> bool {
        false
    }

    fn render(
        &mut self,
        _state: &mut NexusState,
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
        parse_headless_output_count, parse_headless_refresh, parse_headless_scale,
        parse_headless_size,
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
    fn headless_scale_and_refresh_are_bounded() {
        assert_eq!(parse_headless_scale("1.5"), Some(1.5));
        assert_eq!(parse_headless_scale("0.1"), Some(0.5));
        assert_eq!(parse_headless_scale("10"), Some(4.0));
        assert_eq!(parse_headless_scale("NaN"), None);
        assert_eq!(parse_headless_refresh("1"), Some(24));
        assert_eq!(parse_headless_refresh("144"), Some(144));
        assert_eq!(parse_headless_refresh("1000"), Some(360));
    }
}

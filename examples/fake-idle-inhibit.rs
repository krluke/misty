//! テスト用の zwp_idle_inhibit_manager_v1 クライアント (D-8)。
//!
//! `zwp_idle_inhibitor_v1` を要求して保持し、プロセスが生きている限り
//! compositor 側の idle inhibit を維持する。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-nexus-0 cargo run --example fake-idle-inhibit
//!
//! 環境変数:
//!   FAKE_IDLE_INHIBIT_HOLD_SECS  inhibitor を保持する秒数 (0=SIGINTまで無限)。
//!                                既定 30。0 より大きい場合は保持後に自動終了。

use std::time::Duration;

use wayland_client::{
    protocol::{wl_compositor, wl_registry, wl_surface},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::wp::idle_inhibit::zv1::client::{
    zwp_idle_inhibit_manager_v1::ZwpIdleInhibitManagerV1, zwp_idle_inhibitor_v1::ZwpIdleInhibitorV1,
};

#[derive(Default)]
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    idle_inhibit_manager: Option<ZwpIdleInhibitManagerV1>,
    /// inhibitor をプロセス生存中は保持する (drop で inhibit 解除)。
    _inhibitor: Option<ZwpIdleInhibitorV1>,
}

impl Dispatch<wl_compositor::WlCompositor, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &wl_compositor::WlCompositor,
        _event: <wl_compositor::WlCompositor as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &wl_surface::WlSurface,
        _event: <wl_surface::WlSurface as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpIdleInhibitManagerV1, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpIdleInhibitManagerV1,
        _event: <ZwpIdleInhibitManagerV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwpIdleInhibitorV1, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpIdleInhibitorV1,
        _event: <ZwpIdleInhibitorV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };

        match interface.as_str() {
            "wl_compositor" if state.compositor.is_none() => {
                state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                    name,
                    version.min(5),
                    qh,
                    (),
                ));
            }
            "zwp_idle_inhibit_manager_v1" if state.idle_inhibit_manager.is_none() => {
                state.idle_inhibit_manager = Some(registry.bind::<ZwpIdleInhibitManagerV1, _, _>(
                    name,
                    version.min(1),
                    qh,
                    (),
                ));
            }
            _ => {}
        }
    }
}

fn hold_secs() -> u64 {
    std::env::var("FAKE_IDLE_INHIBIT_HOLD_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(30)
}

fn run() -> Result<(), String> {
    let conn =
        Connection::connect_to_env().map_err(|error| format!("connect to Wayland: {error}"))?;

    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());
    let mut state = State::default();

    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("registry roundtrip failed: {error}"))?;

    let Some(compositor) = state.compositor.clone() else {
        return Err("wl_compositor is not advertised".to_string());
    };
    let Some(manager) = state.idle_inhibit_manager.clone() else {
        return Err("zwp_idle_inhibit_manager_v1 is not advertised".to_string());
    };

    let surface = compositor.create_surface(&qh, ());
    let inhibitor = manager.create_inhibitor(&surface, &qh, ());
    state._inhibitor = Some(inhibitor);

    // roundtrip で inhibitor 作成を確定させる。
    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("inhibitor roundtrip failed: {error}"))?;

    println!("fake-idle-inhibit: inhibitor を作成しました (idle inhibit 要求中)");

    let secs = hold_secs();
    if secs == 0 {
        println!("fake-idle-inhibit: SIGINT まで idle inhibit を保持します");
        loop {
            queue
                .blocking_dispatch(&mut state)
                .map_err(|error| format!("dispatch failed: {error}"))?;
        }
    }
    println!("fake-idle-inhibit: {secs} 秒間 idle inhibit を保持します");
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    while std::time::Instant::now() < deadline {
        queue
            .roundtrip(&mut state)
            .map_err(|error| format!("dispatch failed: {error}"))?;
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("fake-idle-inhibit: 保持期間が終了しました (inhibitor を破棄)");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("fake-idle-inhibit: {error}");
        std::process::exit(1);
    }
}

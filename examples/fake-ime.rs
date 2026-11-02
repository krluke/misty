//! テスト用の最小 IME (zwp_input_method_v2 クライアント)。
//!
//! オーバーレイIME連携 (プロセス内 text-input-v3 クライアント) の検証用。
//! コンポジタの input-method グローバルへ接続し、`activate` → `done` を受けたら
//! 確定文字列を commit する。fcitx5 等の実IMEの代わりに使う。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-nexus-0 cargo run --example fake-ime
//!
//! 既定の確定文字列は `テスト`。`FAKE_IME_COMMIT` で変更できる。

use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};

struct State {
    seat: Option<wl_seat::WlSeat>,
    pending_manager: Option<ZwpInputMethodManagerV2>,
    im: Option<ZwpInputMethodV2>,
    /// 受信した done の回数 (commit の serial に使う)。
    done_count: u32,
    active: bool,
    sent: bool,
}

impl State {
    fn try_create(&mut self, qh: &QueueHandle<Self>) {
        if self.im.is_some() {
            return;
        }
        if let (Some(manager), Some(seat)) = (&self.pending_manager, &self.seat) {
            self.im = Some(manager.get_input_method(seat, qh, ()));
            eprintln!("fake-ime: input method created");
        }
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
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_seat" => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "zwp_input_method_manager_v2" => {
                    state.pending_manager = Some(registry.bind::<ZwpInputMethodManagerV2, _, _>(
                        name,
                        version.min(1),
                        qh,
                        (),
                    ));
                }
                _ => return,
            }
            state.try_create(qh);
        }
    }
}

impl Dispatch<ZwpInputMethodV2, ()> for State {
    fn event(
        state: &mut Self,
        proxy: &ZwpInputMethodV2,
        event: zwp_input_method_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_v2::Event::Activate => {
                eprintln!("fake-ime: activate");
                state.active = true;
            }
            zwp_input_method_v2::Event::Deactivate => {
                eprintln!("fake-ime: deactivate");
                state.active = false;
                state.sent = false;
            }
            zwp_input_method_v2::Event::SurroundingText { text, .. } => {
                eprintln!("fake-ime: surrounding_text {text:?}");
            }
            zwp_input_method_v2::Event::Done => {
                state.done_count = state.done_count.wrapping_add(1);
                if state.active && !state.sent {
                    let text =
                        std::env::var("FAKE_IME_COMMIT").unwrap_or_else(|_| "テスト".to_string());
                    eprintln!("fake-ime: commit {text:?} (serial={})", state.done_count);
                    proxy.commit_string(text);
                    proxy.commit(state.done_count);
                    state.sent = true;
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore ZwpInputMethodManagerV2);

fn main() {
    let conn = Connection::connect_to_env().expect("connect to compositor");
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let display = conn.display();
    display.get_registry(&qh, ());
    let mut state = State {
        seat: None,
        pending_manager: None,
        im: None,
        done_count: 0,
        active: false,
        sent: false,
    };
    eprintln!("fake-ime: ready");
    loop {
        queue.blocking_dispatch(&mut state).expect("dispatch");
    }
}

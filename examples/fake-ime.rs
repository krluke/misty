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

use std::{fs, path::PathBuf};

use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_input_method_v2::client::{
    zwp_input_method_keyboard_grab_v2,
    zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
    zwp_input_method_v2::{self, ZwpInputMethodV2},
};

struct State {
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    pending_manager: Option<ZwpInputMethodManagerV2>,
    im: Option<ZwpInputMethodV2>,
    /// 受信した done の回数 (commit の serial に使う)。
    done_count: u32,
    active: bool,
    sent: bool,
    /// 受信した surrounding text。regression testで stale payloadの
    /// commitを観測できるようにする。
    surrounding_texts: Vec<String>,
    /// 受信順を保ったイベント列。transactionごとの因果関係を検証する。
    events: Vec<String>,
    /// 既にactiveなIMEが存在したため、このinstanceはinertになったか。
    unavailable: bool,
    /// keyboard grabを要求したか。
    grab_requested: bool,
    /// grab object。生成されたproxyを保持し、server-side lifecycleを観測可能にする。
    keyboard_grab: Option<zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2>,
    /// unavailableイベント後にinert grabをreleaseする。
    release_grab_after_unavailable: bool,
    /// unavailableイベント受信後、main loopでrelease，等待したか。
    grab_release_pending: bool,
    /// release requestとroundtrip完了まで確認できたか。
    grab_released: bool,
    /// 任意のJSON state path。
    state_path: Option<PathBuf>,
}

impl State {
    fn try_create(&mut self, qh: &QueueHandle<Self>) {
        if self.im.is_some() {
            return;
        }
        if let (Some(manager), Some(seat)) = (&self.pending_manager, &self.seat) {
            let im = manager.get_input_method(seat, qh, ());
            if std::env::var_os("FAKE_IME_GRAB_KEYBOARD").is_some() && self.keyboard.is_some() {
                let grab = im.grab_keyboard(qh, ());
                self.keyboard_grab = Some(grab);
                self.grab_requested = true;
                self.events.push("grab-requested".to_string());
            }
            self.im = Some(im);
            eprintln!("fake-ime: input method created");
            self.write_state();
        }
    }

    fn write_state(&self) {
        let Some(path) = self.state_path.as_ref() else {
            return;
        };
        let value = serde_json::json!({
            "doneCount": self.done_count,
            "surroundingTexts": self.surrounding_texts,
            "events": self.events,
            "active": self.active,
            "unavailable": self.unavailable,
            "grabRequested": self.grab_requested,
            "grabReleased": self.grab_released,
        });
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&value).unwrap_or_else(|_| b"{}".to_vec());
        if fs::write(&temporary, bytes).is_err() || fs::rename(&temporary, path).is_err() {
            let _ = fs::remove_file(&temporary);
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
                    let seat = registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ());
                    if state.keyboard.is_none() {
                        state.keyboard = Some(seat.get_keyboard(qh, ()));
                    }
                    state.seat = Some(seat);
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
                state.events.push("activate".to_string());
                state.write_state();
            }
            zwp_input_method_v2::Event::Deactivate => {
                eprintln!("fake-ime: deactivate");
                state.active = false;
                state.sent = false;
                state.events.push("deactivate".to_string());
                state.write_state();
            }
            zwp_input_method_v2::Event::Unavailable => {
                eprintln!("fake-ime: unavailable");
                state.unavailable = true;
                state.events.push("unavailable".to_string());
                if state.release_grab_after_unavailable && state.keyboard_grab.is_some() {
                    state.grab_release_pending = true;
                }
                state.write_state();
            }
            zwp_input_method_v2::Event::SurroundingText { text, .. } => {
                eprintln!("fake-ime: surrounding_text {text:?}");
                state.events.push(format!("surrounding:{text}"));
                state.surrounding_texts.push(text);
                state.write_state();
            }
            zwp_input_method_v2::Event::Done => {
                state.done_count = state.done_count.wrapping_add(1);
                state.events.push(format!("done:{}", state.done_count));
                if state.active && !state.sent {
                    let text =
                        std::env::var("FAKE_IME_COMMIT").unwrap_or_else(|_| "テスト".to_string());
                    eprintln!("fake-ime: commit {text:?} (serial={})", state.done_count);
                    state
                        .events
                        .push(format!("ime-commit:{text}:{}", state.done_count));
                    proxy.commit_string(text);
                    proxy.commit(state.done_count);
                    state.sent = true;
                }
                state.write_state();
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_keyboard::WlKeyboard);
delegate_noop!(State: ignore ZwpInputMethodManagerV2);
delegate_noop!(State: ignore zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2);

fn main() {
    let conn = Connection::connect_to_env().expect("connect to compositor");
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let display = conn.display();
    display.get_registry(&qh, ());
    let mut state = State {
        seat: None,
        keyboard: None,
        pending_manager: None,
        im: None,
        done_count: 0,
        active: false,
        sent: false,
        surrounding_texts: Vec::new(),
        events: Vec::new(),
        unavailable: false,
        grab_requested: false,
        keyboard_grab: None,
        release_grab_after_unavailable: std::env::var_os("FAKE_IME_RELEASE_GRAB_AFTER_UNAVAILABLE")
            .is_some(),
        grab_release_pending: false,
        grab_released: false,
        state_path: std::env::var_os("FAKE_IME_STATE").map(PathBuf::from),
    };
    state.write_state();
    eprintln!("fake-ime: ready");
    loop {
        queue.blocking_dispatch(&mut state).expect("dispatch");
        if state.grab_release_pending {
            let Some(grab) = state.keyboard_grab.take() else {
                state.grab_release_pending = false;
                continue;
            };
            grab.release();
            conn.flush().expect("flush keyboard grab release");
            // release requestの順序より後にserver syncを置く。roundtrip完了時は
            // server-side destructor callbackまで処理済みで、active grabへの
            // 影響をAPI stateから安全に観測できる。
            queue
                .roundtrip(&mut state)
                .expect("roundtrip keyboard grab release");
            state.grab_release_pending = false;
            state.grab_released = true;
            state.events.push("grab-released".to_string());
            state.write_state();
        }
    }
}

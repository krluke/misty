//! text-input-v3 focus lifecycle regression client.
//!
//! Creates two text-input objects and two XDG toplevels in one Wayland
//! connection, then records the `enter`/`leave` events received by each
//! text-input object. The first `enter` queues (but does not commit) stale
//! surrounding text; the second `enter` commits a fresh marker, allowing the
//! E2E test to verify that a leave/enter transition discarded the queued
//! state and that the new transaction reached the IME.

use std::{
    fs,
    os::fd::{AsFd, AsRawFd},
    path::PathBuf,
};

use wayland_client::{
    delegate_noop,
    protocol::{wl_compositor, wl_registry, wl_seat, wl_surface},
    Connection, Dispatch, Proxy, QueueHandle,
};
use wayland_protocols::{
    wp::text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3,
        zwp_text_input_v3::ZwpTextInputV3,
    },
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};

const DEFAULT_STATE_PATH: &str = "/tmp/fake-text-input-lifecycle.state";
const STALE_SURROUNDING_TEXT: &str = "stale-pending-surrounding";
const REENTER_SURROUNDING_TEXT: &str = "reenter-pending-surrounding";
const REPLACEMENT_SURROUNDING_TEXT: &str = "replacement-pending-surrounding";

#[derive(Clone)]
struct WindowState {
    surface: wl_surface::WlSurface,
    xdg_surface: xdg_surface::XdgSurface,
    _toplevel: xdg_toplevel::XdgToplevel,
    configured: bool,
}

struct ClientState {
    compositor: Option<wl_compositor::WlCompositor>,
    seat: Option<wl_seat::WlSeat>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    text_inputs: Vec<ZwpTextInputV3>,
    windows: Vec<WindowState>,
    enter_counts: Vec<u32>,
    leave_counts: Vec<u32>,
    events: Vec<String>,
    pending_sent: bool,
    committed_after_reenter: bool,
    replacement_created: bool,
    replacement_commit_requested: bool,
    replacement_enter_count: u32,
    control_path: Option<PathBuf>,
    state_path: PathBuf,
}

impl ClientState {
    fn new() -> Self {
        let state_path = std::env::var_os("FAKE_TEXT_INPUT_LIFECYCLE_STATE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_STATE_PATH));
        Self {
            compositor: None,
            seat: None,
            wm_base: None,
            text_input_manager: None,
            text_inputs: Vec::new(),
            windows: Vec::new(),
            enter_counts: Vec::new(),
            leave_counts: Vec::new(),
            events: Vec::new(),
            pending_sent: false,
            committed_after_reenter: false,
            replacement_created: false,
            replacement_commit_requested: false,
            replacement_enter_count: 0,
            control_path: std::env::var_os("FAKE_TEXT_INPUT_LIFECYCLE_CONTROL").map(PathBuf::from),
            state_path,
        }
    }

    fn try_create(&mut self, qh: &QueueHandle<Self>) {
        if self.text_inputs.is_empty() {
            let (Some(manager), Some(seat)) =
                (self.text_input_manager.as_ref(), self.seat.as_ref())
            else {
                return;
            };
            for _ in 0..2 {
                self.text_inputs.push(manager.get_text_input(seat, qh, ()));
                self.enter_counts.push(0);
                self.leave_counts.push(0);
            }
            self.write_state();
        }

        if self.windows.len() < 2 {
            let (Some(compositor), Some(wm_base)) =
                (self.compositor.as_ref(), self.wm_base.as_ref())
            else {
                return;
            };
            for index in 0..2 {
                let surface = compositor.create_surface(qh, ());
                let xdg = wm_base.get_xdg_surface(&surface, qh, ());
                let toplevel = xdg.get_toplevel(qh, ());
                toplevel.set_title(format!("fake text input lifecycle {index}"));
                toplevel.set_app_id(format!("misty.fake.text-input-lifecycle.{index}"));
                // The compositor maps an XDG toplevel when the role is created.
                // The initial empty commit is still required by the protocol.
                surface.commit();
                self.windows.push(WindowState {
                    surface,
                    xdg_surface: xdg,
                    _toplevel: toplevel,
                    configured: false,
                });
            }
            self.write_state();
        }
    }

    /// active text-input objectを破棄し、同じfocused clientで代替objectを作る。
    ///
    /// server-side active objectを破棄した後は新しいobjectが再度enable/commit
    /// できる必要がある。control fileはE2Eが最初のcommit処理完了を待ってから
    /// 作成する。
    fn try_replace_active(&mut self, qh: &QueueHandle<Self>) {
        if self.replacement_created {
            return;
        }
        let Some(path) = self.control_path.as_ref() else {
            return;
        };
        let Ok(control) = fs::read_to_string(path) else {
            return;
        };
        if control.trim() != "destroy-and-replace" {
            return;
        }
        let (Some(manager), Some(seat)) = (
            self.text_input_manager.as_ref().cloned(),
            self.seat.as_ref().cloned(),
        ) else {
            return;
        };
        if self.text_inputs.is_empty() {
            return;
        }

        // index 0は二回目のenterでenable+commitしたactive object。
        self.text_inputs[0].destroy();
        let replacement = manager.get_text_input(&seat, qh, ());
        self.text_inputs.push(replacement);
        self.enter_counts.push(0);
        self.leave_counts.push(0);
        self.replacement_created = true;
        self.write_state();
    }

    fn write_state(&self) {
        // Readiness is monotonic: creating the replacement object must not
        // make the already-ready initial fixture appear unready again.
        let initial_objects_ready = self.text_inputs.len() == 2
            || (self.replacement_created && self.text_inputs.len() == 3);
        let ready = initial_objects_ready
            && self.windows.len() == 2
            && self.windows.iter().all(|window| window.configured);
        let value = serde_json::json!({
            "ready": ready,
            "enterCounts": self.enter_counts,
            "leaveCounts": self.leave_counts,
            "events": self.events,
            "pendingSent": self.pending_sent,
            "committedAfterReenter": self.committed_after_reenter,
            "replacementCreated": self.replacement_created,
            "replacementCommitRequested": self.replacement_commit_requested,
            "replacementEnterCount": self.replacement_enter_count,
            "configured": self.windows.iter().map(|window| window.configured).collect::<Vec<_>>(),
        });
        let temporary = self
            .state_path
            .with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&value).unwrap_or_else(|_| b"{}".to_vec());
        if fs::write(&temporary, bytes).is_err()
            || fs::rename(&temporary, &self.state_path).is_err()
        {
            let _ = fs::remove_file(&temporary);
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for ClientState {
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
                "wl_compositor" => {
                    state.compositor = Some(registry.bind::<wl_compositor::WlCompositor, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "wl_seat" => {
                    state.seat =
                        Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                        name,
                        version.min(6),
                        qh,
                        (),
                    ));
                }
                "zwp_text_input_manager_v3" => {
                    state.text_input_manager = Some(registry.bind::<ZwpTextInputManagerV3, _, _>(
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

impl Dispatch<xdg_surface::XdgSurface, ()> for ClientState {
    fn event(
        state: &mut Self,
        xdg: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg.ack_configure(serial);
            if let Some(window) = state
                .windows
                .iter_mut()
                .find(|window| window.xdg_surface.id() == xdg.id())
            {
                window.configured = true;
                window.surface.commit();
            }
            state.write_state();
        }
    }
}

impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for ClientState {
    fn event(
        state: &mut Self,
        text_input: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(index) = state
            .text_inputs
            .iter()
            .position(|candidate| candidate.id() == text_input.id())
        else {
            return;
        };
        match event {
            zwp_text_input_v3::Event::Enter { .. } => {
                state.enter_counts[index] += 1;
                state.events.push(format!(
                    "text-input-{index}:enter:{}",
                    state.enter_counts[index]
                ));
                let enter_count = state.enter_counts[index];
                if state.replacement_created && index + 1 == state.text_inputs.len() {
                    // active object破棄後に作った代替objectは、server-side active
                    // stateがclearされていれば再度enable+commitできる。
                    state.replacement_enter_count = enter_count;
                    text_input.enable();
                    text_input.set_surrounding_text(REPLACEMENT_SURROUNDING_TEXT.to_string(), 0, 0);
                    text_input.commit();
                    state.replacement_commit_requested = true;
                    state.write_state();
                    return;
                }
                if index == 0 && enter_count == 1 {
                    // Queue state without committing it. A leave must discard
                    // this state before the next focus session.
                    text_input.enable();
                    text_input.set_surrounding_text(STALE_SURROUNDING_TEXT.to_string(), 0, 0);
                    text_input.set_cursor_rectangle(0, 0, 1, 1);
                    state.pending_sent = true;
                } else if index == 0 && enter_count == 2 {
                    // Re-enter with a fresh enable and a unique marker. The
                    // stale surrounding text must not be inherited from
                    // session one, while the marker proves this exact commit
                    // reached the IME.
                    text_input.enable();
                    text_input.set_surrounding_text(REENTER_SURROUNDING_TEXT.to_string(), 0, 0);
                    text_input.commit();
                    state.committed_after_reenter = true;
                }
                state.write_state();
            }
            zwp_text_input_v3::Event::Leave { .. } => {
                state.leave_counts[index] += 1;
                state.events.push(format!(
                    "text-input-{index}:leave:{}",
                    state.leave_counts[index]
                ));
                state.write_state();
            }
            _ => {}
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for ClientState {
    fn event(
        _state: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

delegate_noop!(ClientState: ignore wl_compositor::WlCompositor);
delegate_noop!(ClientState: ignore wl_seat::WlSeat);
delegate_noop!(ClientState: ignore wl_surface::WlSurface);
delegate_noop!(ClientState: ignore xdg_toplevel::XdgToplevel);
delegate_noop!(ClientState: ignore ZwpTextInputManagerV3);

fn main() {
    let connection = Connection::connect_to_env().expect("connect to compositor");
    let mut queue = connection.new_event_queue::<ClientState>();
    let qh = queue.handle();
    let mut state = ClientState::new();
    connection.display().get_registry(&qh, ());
    queue.roundtrip(&mut state).expect("registry roundtrip");
    state.try_create(&qh);
    state.write_state();

    let queue_fd = queue.as_fd().as_raw_fd();
    loop {
        let mut pollfd = libc::pollfd {
            fd: queue_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pollfd, 1, 100) } > 0;
        if ready {
            if let Err(error) = queue.blocking_dispatch(&mut state) {
                eprintln!("fake-text-input-lifecycle: dispatch failed: {error}");
                break;
            }
        } else {
            let _ = queue.dispatch_pending(&mut state);
        }
        state.try_replace_active(&qh);
        if let Err(error) = connection.flush() {
            eprintln!("fake-text-input-lifecycle: flush failed: {error}");
            break;
        }
    }
}

//! Regression client for invalid XDG role requests.
//!
//! Each invalid request needs its own Wayland connection: an XDG protocol
//! error is fatal and terminates the connection that sent it.  The client
//! therefore runs two independent scenarios.  Both scenarios create one
//! `wl_surface`, one `xdg_surface`, and one live `xdg_toplevel` before
//! sending the invalid request:
//!
//! 1. `xdg_wm_base.get_xdg_surface` is sent again for the role-bearing
//!    `wl_surface`.  The expected error is `xdg_wm_base.error.role`.
//! 2. `xdg_surface.get_toplevel` is sent again while the first toplevel role
//!    is alive.  The expected error is
//!    `xdg_surface.error.already_constructed`.
//!
//! A JSON state file records the exact protocol error observed for each
//! scenario.  The process succeeds only when both expected errors terminate
//! their respective connections.

use std::{
    env, fs, io,
    os::fd::AsRawFd,
    time::{Duration, Instant},
};

use serde::Serialize;
use wayland_client::{
    backend::protocol::ProtocolError,
    delegate_noop,
    protocol::{wl_compositor, wl_registry, wl_surface},
    Connection, Dispatch, EventQueue, Proxy, QueueHandle,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

const DEFAULT_STATE_PATH: &str = "/tmp/fake-invalid-xdg-role.state";
const ERROR_TIMEOUT: Duration = Duration::from_secs(5);

const XDG_WM_BASE_ROLE: u32 = xdg_wm_base::Error::Role as u32;
const XDG_SURFACE_ALREADY_CONSTRUCTED: u32 = xdg_surface::Error::AlreadyConstructed as u32;

#[derive(Default)]
struct ClientState {
    compositor: Option<wl_compositor::WlCompositor>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
}

#[derive(Clone, Copy)]
enum InvalidRequest {
    DuplicateXdgSurface,
    DuplicateToplevel,
}

impl InvalidRequest {
    fn expected_interface(self) -> &'static str {
        match self {
            Self::DuplicateXdgSurface => "xdg_wm_base",
            Self::DuplicateToplevel => "xdg_surface",
        }
    }

    fn expected_code(self) -> u32 {
        match self {
            Self::DuplicateXdgSurface => XDG_WM_BASE_ROLE,
            Self::DuplicateToplevel => XDG_SURFACE_ALREADY_CONSTRUCTED,
        }
    }

    fn expected_name(self) -> &'static str {
        match self {
            Self::DuplicateXdgSurface => "xdg_wm_base.error.role",
            Self::DuplicateToplevel => "xdg_surface.error.already_constructed",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct ScenarioReport {
    observed: bool,
    disconnected: bool,
    expected_error: bool,
    error_code: Option<u32>,
    error_interface: Option<String>,
    error_message: Option<String>,
    failure: Option<String>,
}

impl ScenarioReport {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            observed: false,
            disconnected: false,
            expected_error: false,
            error_code: None,
            error_interface: None,
            error_message: None,
            failure: Some(message.into()),
        }
    }

    fn succeeded(&self) -> bool {
        self.observed && self.disconnected && self.expected_error && self.failure.is_none()
    }
}

#[derive(Clone, Debug, Serialize)]
struct LegalRoleRecreationReport {
    observed: bool,
    recreated: bool,
    failure: Option<String>,
}

impl LegalRoleRecreationReport {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            observed: false,
            recreated: false,
            failure: Some(message.into()),
        }
    }

    fn succeeded(&self) -> bool {
        self.observed && self.recreated && self.failure.is_none()
    }
}

#[derive(Clone, Debug, Serialize)]
struct Report {
    status: String,
    duplicate_xdg_surface: ScenarioReport,
    duplicate_toplevel: ScenarioReport,
    legal_role_recreation: LegalRoleRecreationReport,
    failure: Option<String>,
}

impl Report {
    fn new() -> Self {
        Self {
            status: "running".to_string(),
            duplicate_xdg_surface: ScenarioReport::failed("not run"),
            duplicate_toplevel: ScenarioReport::failed("not run"),
            legal_role_recreation: LegalRoleRecreationReport::failed("not run"),
            failure: None,
        }
    }

    fn succeeded(&self) -> bool {
        self.duplicate_xdg_surface.succeeded()
            && self.duplicate_toplevel.succeeded()
            && self.legal_role_recreation.succeeded()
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
                    version.min(4),
                    qh,
                    (),
                ));
            }
            "xdg_wm_base" if state.wm_base.is_none() => {
                state.wm_base = Some(registry.bind::<xdg_wm_base::XdgWmBase, _, _>(
                    name,
                    version.min(6),
                    qh,
                    (),
                ));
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
delegate_noop!(ClientState: ignore wl_surface::WlSurface);
delegate_noop!(ClientState: ignore xdg_surface::XdgSurface);
delegate_noop!(ClientState: ignore xdg_toplevel::XdgToplevel);

fn poll_timeout_ms(duration: Duration) -> i32 {
    let milliseconds = duration.as_millis();
    if milliseconds == 0 {
        return 0;
    }
    milliseconds
        .saturating_add(99)
        .saturating_div(100)
        .min(i32::MAX as u128) as i32
}

fn wait_for_protocol_error(
    conn: &Connection,
    queue: &mut EventQueue<ClientState>,
    state: &mut ClientState,
    deadline: Instant,
) -> Result<ProtocolError, String> {
    loop {
        if let Some(error) = conn.protocol_error() {
            return Ok(error);
        }

        if let Err(error) = queue.dispatch_pending(state) {
            if let Some(protocol_error) = conn.protocol_error() {
                return Ok(protocol_error);
            }
            return Err(format!(
                "connection ended without a protocol error: {error}"
            ));
        }

        if let Some(error) = conn.protocol_error() {
            return Ok(error);
        }

        if let Err(error) = conn.flush() {
            if let Some(protocol_error) = conn.protocol_error() {
                return Ok(protocol_error);
            }
            return Err(format!(
                "connection flush failed without a protocol error: {error}"
            ));
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("timed out waiting for the fatal protocol error".to_string());
        }

        let read_result = {
            let Some(guard) = queue.prepare_read() else {
                continue;
            };
            let mut poll_fd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: poll_fd points at one valid pollfd for the duration of the
            // call, and guard keeps the connection fd alive for that duration.
            let result = unsafe { libc::poll(&mut poll_fd, 1, poll_timeout_ms(remaining)) };
            if result == 0 {
                continue;
            }
            if result < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(format!("poll failed: {error}"));
            }
            if poll_fd.revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP) == 0 {
                continue;
            }
            guard.read()
        };

        if let Err(error) = read_result {
            if let Some(protocol_error) = conn.protocol_error() {
                return Ok(protocol_error);
            }
            return Err(format!(
                "connection ended without a protocol error: {error}"
            ));
        }
    }
}

fn exercise(request: InvalidRequest) -> ScenarioReport {
    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(error) => return ScenarioReport::failed(format!("connect failed: {error}")),
    };
    let mut queue = conn.new_event_queue::<ClientState>();
    let qh = queue.handle();
    let mut state = ClientState::default();
    conn.display().get_registry(&qh, ());

    if let Err(error) = queue.roundtrip(&mut state) {
        return ScenarioReport::failed(format!("registry roundtrip failed: {error}"));
    }

    let Some(compositor) = state.compositor.clone() else {
        return ScenarioReport::failed("wl_compositor was not advertised".to_string());
    };
    let Some(wm_base) = state.wm_base.clone() else {
        return ScenarioReport::failed("xdg_wm_base was not advertised".to_string());
    };

    // Both scenarios start with exactly one wl_surface, one xdg_surface, and
    // one live xdg_toplevel role.
    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let first_toplevel = xdg_surface.get_toplevel(&qh, ());
    first_toplevel.set_title("fake-invalid-xdg-role".to_string());

    match request {
        InvalidRequest::DuplicateXdgSurface => {
            let _second_xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
        }
        InvalidRequest::DuplicateToplevel => {
            let _second_toplevel = xdg_surface.get_toplevel(&qh, ());
        }
    }

    let protocol_error = match wait_for_protocol_error(
        &conn,
        &mut queue,
        &mut state,
        Instant::now() + ERROR_TIMEOUT,
    ) {
        Ok(error) => error,
        Err(error) => return ScenarioReport::failed(error),
    };

    // A protocol error is fatal in Wayland: wayland-client records it only
    // after the server has terminated this client connection.
    let expected_error = protocol_error.object_interface == request.expected_interface()
        && protocol_error.code == request.expected_code();
    let failure = (!expected_error).then(|| {
        format!(
            "expected {}, got {} (code {})",
            request.expected_name(),
            protocol_error.object_interface,
            protocol_error.code
        )
    });

    ScenarioReport {
        observed: true,
        disconnected: true,
        expected_error,
        error_code: Some(protocol_error.code),
        error_interface: Some(protocol_error.object_interface),
        error_message: Some(protocol_error.message),
        failure,
    }
}

fn exercise_legal_role_recreation() -> LegalRoleRecreationReport {
    let conn = match Connection::connect_to_env() {
        Ok(conn) => conn,
        Err(error) => return LegalRoleRecreationReport::failed(format!("connect failed: {error}")),
    };
    let mut queue = conn.new_event_queue::<ClientState>();
    let qh = queue.handle();
    let mut state = ClientState::default();
    conn.display().get_registry(&qh, ());

    if let Err(error) = queue.roundtrip(&mut state) {
        return LegalRoleRecreationReport::failed(format!("registry roundtrip failed: {error}"));
    }
    let Some(compositor) = state.compositor.clone() else {
        return LegalRoleRecreationReport::failed("wl_compositor was not advertised".to_string());
    };
    let Some(wm_base) = state.wm_base.clone() else {
        return LegalRoleRecreationReport::failed("xdg_wm_base was not advertised".to_string());
    };

    let surface = compositor.create_surface(&qh, ());
    let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
    let first_toplevel = xdg_surface.get_toplevel(&qh, ());
    // Destroying the role object releases the xdg_surface's active-role
    // guard. The wl_surface keeps the xdg_toplevel role, so recreating the
    // same role object is legal.
    first_toplevel.destroy();
    let second_toplevel = xdg_surface.get_toplevel(&qh, ());
    second_toplevel.set_title("legal-role-recreation".to_string());

    match queue.roundtrip(&mut state) {
        Ok(_) => LegalRoleRecreationReport {
            observed: true,
            recreated: second_toplevel.is_alive(),
            failure: None,
        },
        Err(error) => {
            let detail = conn
                .protocol_error()
                .map(|error| format!("{} (code {})", error.message, error.code))
                .unwrap_or_else(|| error.to_string());
            LegalRoleRecreationReport::failed(format!("recreating the same role failed: {detail}"))
        }
    }
}

fn state_path() -> String {
    env::var("FAKE_INVALID_XDG_ROLE_STATE").unwrap_or_else(|_| DEFAULT_STATE_PATH.to_string())
}

fn write_report(path: &str, report: &Report) -> Result<(), String> {
    let temporary = format!("{path}.{}.tmp", std::process::id());
    let bytes = serde_json::to_vec_pretty(report)
        .map_err(|error| format!("failed to serialize state: {error}"))?;
    fs::write(&temporary, bytes)
        .map_err(|error| format!("failed to write state {temporary}: {error}"))?;
    fs::rename(&temporary, path).map_err(|error| format!("failed to replace state {path}: {error}"))
}

fn main() {
    let path = state_path();
    let mut report = Report::new();

    report.duplicate_xdg_surface = exercise(InvalidRequest::DuplicateXdgSurface);
    if let Err(error) = write_report(&path, &report) {
        eprintln!("fake-invalid-xdg-role: {error}");
        std::process::exit(1);
    }

    report.duplicate_toplevel = exercise(InvalidRequest::DuplicateToplevel);
    report.legal_role_recreation = exercise_legal_role_recreation();
    if report.succeeded() {
        report.status = "ok".to_string();
    } else {
        report.status = "failed".to_string();
        report.failure =
            Some("one or more invalid XDG role requests were not rejected".to_string());
    }

    if let Err(error) = write_report(&path, &report) {
        eprintln!("fake-invalid-xdg-role: {error}");
        std::process::exit(1);
    }

    if !report.succeeded() {
        eprintln!(
            "fake-invalid-xdg-role: failed: duplicate_xdg_surface={:?}, duplicate_toplevel={:?}, legal_role_recreation={:?}",
            report.duplicate_xdg_surface,
            report.duplicate_toplevel,
            report.legal_role_recreation
        );
        std::process::exit(1);
    }

    eprintln!(
        "fake-invalid-xdg-role: observed {} and {}",
        InvalidRequest::DuplicateXdgSurface.expected_name(),
        InvalidRequest::DuplicateToplevel.expected_name()
    );
}

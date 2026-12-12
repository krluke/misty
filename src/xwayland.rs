//! XWayland統合 (X11クライアント対応)。
//!
//! `Xwayland` を起動し、Smithay の `X11Wm` をX11ウィンドウマネージャとして
//! 接続する。X11窓は `Window::new_x11_window` として Wayland 窓と同じ
//! `Space` に載せ、ID・フォーカス・レイアウトを共通化する。
//!
//! `NEXUS_NO_XWAYLAND=1` または `Xwayland` がPATHに無い場合は無効化される。

use std::{io::Read, path::PathBuf, process::Stdio};

use smithay::{
    utils::{Logical, Rectangle},
    wayland::selection::{
        data_device::{
            clear_data_device_selection, current_data_device_selection_userdata,
            request_data_device_client_selection, set_data_device_selection,
        },
        primary_selection::{
            clear_primary_selection, current_primary_selection_userdata,
            request_primary_client_selection, set_primary_selection,
        },
        SelectionTarget,
    },
    xwayland::{
        xwm::{settings::Value, Reorder, ResizeEdge, WmWindowProperty, X11Surface, XwmId},
        X11Wm, XWayland, XWaylandClientData, XWaylandEvent, XwmHandler,
    },
};
use tracing::{error, info, warn};

use super::*;
use crate::windows::window_toplevel_states;

/// XWayland HiDPI scaling のポリシー。
///
/// - [`HidpiMode::Auto`] (既定): 出力scaleが1より大きいときだけHiDPIを有効にする。
/// - [`HidpiMode::On`]: 常にHiDPIを有効にする (scale 1 なら実効値は1で不変)。
/// - [`HidpiMode::Off`]: 常に無効 (client scale は1のまま)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HidpiMode {
    Auto,
    On,
    Off,
}

impl HidpiMode {
    /// `NEXUS_XWAYLAND_HIDPI` の値を解釈する。未知の値と空文字は `Auto`。
    pub(crate) fn parse(value: &str) -> HidpiMode {
        match value.trim().to_ascii_lowercase().as_str() {
            "on" | "1" | "true" | "yes" | "always" => HidpiMode::On,
            "off" | "0" | "false" | "no" | "never" => HidpiMode::Off,
            _ => HidpiMode::Auto,
        }
    }

    /// JSON公開用の名前。
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            HidpiMode::Auto => "auto",
            HidpiMode::On => "on",
            HidpiMode::Off => "off",
        }
    }
}

/// `NEXUS_XWAYLAND_HIDPI` を読む (未設定・空文字は `Auto`)。
pub(crate) fn hidpi_mode() -> HidpiMode {
    std::env::var("NEXUS_XWAYLAND_HIDPI")
        .map(|v| HidpiMode::parse(&v))
        .unwrap_or(HidpiMode::Auto)
}

/// X11 clientの座標空間倍率を求める (mutter と同じ Model B)。
///
/// X11 client space = logical × scale となる倍率を返す。出力scaleは
/// mutter と同じく切り上げ整数へ丸める (mutter MR 3567)。scale 1以下なら1。
pub(crate) fn xwayland_client_scale(scales: &[f64]) -> f64 {
    scales
        .iter()
        .copied()
        .filter(|s| s.is_finite() && *s > 0.0)
        .fold(1.0f64, |acc, s| acc.max(s.ceil()))
}

/// ポリシーと出力scaleから実効的なclient scaleを決める。
pub(crate) fn effective_client_scale(mode: HidpiMode, scales: &[f64]) -> f64 {
    match mode {
        HidpiMode::Off => 1.0,
        HidpiMode::Auto | HidpiMode::On => xwayland_client_scale(scales),
    }
}

/// X11 client へ通知する UI scale factor (gtk の window scale factor)。
///
/// mutter と同じ Model B では client space が physical px になるため、
/// client は「1 device px = 1/scale logical px」として描画する。GTK3 は
/// `Gdk/WindowScalingFactor` を見て描画 device scale を変える。
pub(crate) fn xwayland_window_scale_factor(client_scale: f64) -> i32 {
    let scale = if client_scale.is_finite() && client_scale > 0.0 {
        client_scale.round()
    } else {
        1.0
    };
    (scale as i32).clamp(1, 16)
}

/// X11 screenのDPI (96 × client scale)。
///
/// Xwayland は `mmWidth = width_px * 25.4 / dpi` で物理サイズを算出するため、
/// client space が physical px のとき DPI も 같이倍にしないと
/// 「画面は2倍px・物理サイズは同じ」という矛盾した値になる。
pub(crate) fn xwayland_dpi(client_scale: f64) -> u32 {
    96 * xwayland_window_scale_factor(client_scale) as u32
}

/// 基準 (unscaled) DPI。XSettings の `Gdk/UnscaledDPI` として通知する。
///
/// GTK3 は `Gdk/UnscaledDPI` (あれば `Xft/DPI` より優先) と
/// `Gdk/WindowScalingFactor` を掛け合わせて実効DPIを決める。GNOME の
/// gsd-xsettings と同じく、ここは 96 のままにして 「描画倍率」だけを
/// scale 相当にする。scaled DPI も併せて通知すると GTK3 が二重に
/// スケールしてしまう (DPI 2倍 × device scale 2倍 = 4倍)。
const XWAYLAND_UNSCALED_DPI: u32 = 96;

/// XSettings で通知する DPI / scaling factor。
///
/// GNOME の gsd-xsettings と同じ組み合わせにする:
///
/// - `Xft/DPI`: **スケール済み** DPI (1024分の1dpi単位)。`Xft.dpi` (ドット) は
///   XSettings の名前としては使われない (libXft が読むのは X *resource* 名で
///   `Xft/DPI` ではない)。DPI を使う非GTK toolkit 向け。libXft は X
///   resource が無ければ X server の DPI (`-dpi` と同じ値) を使う。
/// - `Gdk/UnscaledDPI`: **基準** DPI (1024分の1dpi単位)。GTK3 が
///   `Xft/DPI` の代わりに使う値。96 のままにして二重スケールを防ぐ。
/// - `Gdk/WindowScalingFactor`: GTK3 の描画 device scale (整数)。
pub(crate) fn xwayland_xsettings(client_scale: f64) -> Vec<(String, i32)> {
    let dpi = xwayland_dpi(client_scale);
    let factor = xwayland_window_scale_factor(client_scale);
    vec![
        ("Xft/DPI".to_string(), dpi as i32 * 1024),
        (
            "Gdk/UnscaledDPI".to_string(),
            XWAYLAND_UNSCALED_DPI as i32 * 1024,
        ),
        ("Gdk/WindowScalingFactor".to_string(), factor),
    ]
}

/// 実行中XWaylandの情報。子プロセスへ DISPLAY/XAUTHORITY を渡すために保持する。
pub(crate) struct XWaylandInfo {
    pub(crate) display: u32,
    pub(crate) xauthority: Option<PathBuf>,
    /// X11 clientの座標空間倍率 (logical × scale)。
    pub(crate) client_scale: f64,
    /// X11 screenのDPI (96 × client_scale)。
    pub(crate) dpi: u32,
    /// HiDPI scalingポリシー。
    pub(crate) hidpi_mode: HidpiMode,
    /// XwaylandのWayland接続。client scaleのlive更新に使う。
    pub(crate) client: Client,
}

impl XWaylandInfo {
    pub(crate) fn display_string(&self) -> String {
        format!(":{}", self.display)
    }
}

/// XWaylandを起動するか (バイナリ有無と環境変数で判定)。
pub(crate) fn enabled() -> bool {
    if std::env::var("NEXUS_NO_XWAYLAND")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        return false;
    }
    binary_on_path("Xwayland")
}

fn binary_on_path(name: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|p| {
                let cand = p.join(name);
                cand.is_file()
            })
        })
        .unwrap_or(false)
}

/// lockファイルの中身 (XサーバのPID) を読む。
fn lock_pid(lock: &std::path::Path) -> Option<i32> {
    std::fs::read_to_string(lock)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .filter(|p| *p > 0)
}

/// PIDが生きているか (signal 0)。
fn pid_alive(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// そのディスプレイ番号が使用中か。死んだXサーバの残骸 (lock/socket) は掃除する。
fn display_in_use(n: u32) -> bool {
    let lock = PathBuf::from(format!("/tmp/.X{n}-lock"));
    let sock = PathBuf::from(format!("/tmp/.X11-unix/X{n}"));
    // 生きたXサーバならソケットへ接続できる。これが最も確実な判定。
    if sock.exists() {
        match std::os::unix::net::UnixStream::connect(&sock) {
            Ok(_) => return true,
            Err(_) => {
                // 誰もlistenしていない残骸ソケット。lockごと掃除して再利用する。
                let _ = std::fs::remove_file(&sock);
                let _ = std::fs::remove_file(&lock);
                return false;
            }
        }
    }
    // ソケットが無くlockだけある場合: 起動途中か残骸かをPIDで判定する。
    if lock.exists() {
        if lock_pid(&lock).map(pid_alive).unwrap_or(false) {
            return true;
        }
        let _ = std::fs::remove_file(&lock);
    }
    false
}

/// 未使用のX11ディスプレイ番号を探す。
fn pick_display() -> u32 {
    for n in 1..64u32 {
        if !display_in_use(n) {
            return n;
        }
    }
    0
}

/// MIT-MAGIC-COOKIE-1 の16バイトを /dev/urandom から生成してhexで返す。
fn random_cookie_hex() -> std::io::Result<String> {
    let mut buf = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buf)?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// `xauth` で XAUTHORITY ファイルを作る。xauthが無ければNone。
fn write_xauth(display: u32, cookie: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("nexus-xauth-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let status = std::process::Command::new("xauth")
        .arg("-f")
        .arg(&path)
        .arg("add")
        .arg(format!(":{}", display))
        .arg("MIT-MAGIC-COOKIE-1")
        .arg(cookie)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    match status {
        Ok(s) if s.success() => Some(path),
        _ => {
            warn!("xwayland: xauth unavailable; X11 clients may fail to authenticate");
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

/// 現在の出力scale一覧を取得する。
fn output_scales(state: &NexusState) -> Vec<f64> {
    state.space.outputs().map(crate::outputs::scale).collect()
}

/// XWaylandを起動し、calloopへ登録する。失敗しても合成は継続する。
pub(crate) fn init(state: &mut NexusState) {
    if !enabled() {
        info!("xwayland: disabled (set NEXUS_NO_XWAYLAND=1 to silence)");
        return;
    }
    let display_num = pick_display();
    if display_num == 0 {
        warn!("xwayland: no free display number found");
        return;
    }
    let cookie = match random_cookie_hex() {
        Ok(c) => c,
        Err(e) => {
            warn!("xwayland: cookie generation failed: {e}");
            return;
        }
    };
    let xauthority = write_xauth(display_num, &cookie);
    let mut envs: Vec<(String, String)> = Vec::new();
    if let Some(auth) = xauthority.as_ref() {
        envs.push(("XAUTHORITY".into(), auth.display().to_string()));
    }
    // HiDPI: X11 client space = logical × scale にする (mutter と同じ Model B)。
    // client scale は出力の最大scaleを切り上げた整数で、Xwayland には
    // `-dpi` で 96 × scale を渡して物理サイズと整合させる。
    let hidpi_mode = hidpi_mode();
    let client_scale = effective_client_scale(hidpi_mode, &output_scales(state));
    let dpi = xwayland_dpi(client_scale);
    let args: Vec<String> = vec!["-dpi".into(), dpi.to_string()];
    let dh = state.display_handle.clone();
    let handle = state.loop_handle.clone();
    let (xwayland, client) = match XWayland::spawn(
        &dh,
        Some(display_num),
        envs,
        args,
        client_scale,
        true,
        Stdio::null(),
        Stdio::null(),
        |_| {},
    ) {
        Ok(v) => v,
        Err(e) => {
            warn!("xwayland: spawn failed: {e}");
            return;
        }
    };
    info!(
        "xwayland: spawned on DISPLAY=:{} (hidpi={} client_scale={} dpi={})",
        display_num,
        hidpi_mode.as_str(),
        client_scale,
        dpi
    );
    state.xwayland = Some(XWaylandInfo {
        display: display_num,
        xauthority,
        client_scale,
        dpi,
        hidpi_mode,
        client: client.clone(),
    });
    let ret = handle.insert_source(
        xwayland,
        move |event, _, data: &mut NexusState| match event {
            XWaylandEvent::Ready {
                x11_socket,
                display_number,
            } => match X11Wm::start_wm(data.loop_handle.clone(), x11_socket, client.clone()) {
                Ok(wm) => {
                    data.protocols.xwm = Some(wm);
                    // XSettings で DPI / UI scaling factor を通知する。
                    // (Xwaylandの `-dpi` は起動時固定なので、実行中の変更は
                    //  XSettings でLive更新する)
                    apply_xsettings(data, client_scale);
                    info!("xwayland: X11 window manager ready (display :{display_number})");
                }
                Err(e) => error!("xwayland: failed to start X11 WM: {e}"),
            },
            XWaylandEvent::Error => error!("xwayland: server exited during startup"),
        },
    );
    if let Err(e) = ret {
        error!("xwayland: failed to register event source: {e}");
    }
}

/// X11 clientへXSettings (DPI / UI scaling factor) を通知する。
///
/// `Xft/DPI` はスケール済みDPI、`Gdk/UnscaledDPI` は基準DPI、
/// `Gdk/WindowScalingFactor` はGTK3の描画倍率を決める。Xwaylandの `-dpi` は
/// spawn時固定なので、出力scale変更時はこの쪽でLive更新する。
fn apply_xsettings(state: &mut NexusState, client_scale: f64) {
    let Some(wm) = state.protocols.xwm.as_mut() else {
        return;
    };
    let settings = xwayland_xsettings(client_scale)
        .into_iter()
        .map(|(name, value)| (name, Value::Integer(value)));
    if let Err(e) = wm.set_xsettings(settings) {
        warn!("xwayland: failed to update XSettings: {e:?}");
    }
}

/// 出力scale変更に追随して、X11 clientの座標空間倍率とDPIを更新する。
///
/// - client scale は compositor 側 per-client state にLive反映される。
/// - 既存のX11窓は論理サイズ不変のまま、X px換算のconfigureを送り直す。
/// - DPI / UI scaling factor はXSettingsでLive更新する。
pub(crate) fn sync_client_scale(state: &mut NexusState) {
    let Some((mode, current)) = state
        .xwayland
        .as_ref()
        .map(|x| (x.hidpi_mode, x.client_scale))
    else {
        return;
    };
    let target = effective_client_scale(mode, &output_scales(state));
    let dpi = xwayland_dpi(target);
    if (target - current).abs() < f64::EPSILON
        && dpi == state.xwayland.as_ref().map(|x| x.dpi).unwrap_or(0)
    {
        return;
    }

    // per-client scale を更新する。X11Wm / X11Surface は同じ Arc を共有して
    // いるため、以降は新しい倍率で座標変換される。
    let client = state.xwayland.as_ref().map(|x| x.client.clone());
    if let Some(client) = client {
        if let Some(data) = client.get_data::<XWaylandClientData>() {
            data.compositor_state.set_client_scale(target);
        }
    }

    // 既存のX11窓を論理サイズ不変で再configureする。
    if let Some(wm) = state.protocols.xwm.as_mut() {
        let geometries: Vec<(X11Surface, Rectangle<i32, Logical>)> =
            wm.windows().map(|w| (w.clone(), w.geometry())).collect();
        for (window, geometry) in geometries {
            if let Err(e) = window.configure(Some(geometry)) {
                warn!("xwayland: reconfigure after scale change failed: {e:?}");
            }
        }
    }

    apply_xsettings(state, target);

    // client scale が変わったので、出力の logical size / position を
    // Xwayland client へ送り直す。出力scaleの変更は client scale 更新より
    // 前に行われているため、ここでは明示的に再publishする。
    // (Smithayは per-client scale の変化を検知して xdg_output を更新する)
    for output in state.space.outputs() {
        output.change_current_state(None, None, None, None);
    }

    if let Some(info) = state.xwayland.as_mut() {
        info.client_scale = target;
        info.dpi = dpi;
    }
    state.redraw_dirty = true;
    info!(
        "xwayland: client scale updated (scale={} dpi={})",
        target, dpi
    );
}

/// managed X11 window のmapを、Spaceへのmap・X11へのacknowledge・台帳登録の
/// 順に実行する。acknowledgeに失敗した場合はrollbackし、途中までreflectした
/// Space/台帳の状態を残さない。
fn x11_map_transaction<S, E>(
    state: &mut S,
    map: impl FnOnce(&mut S) -> bool,
    acknowledge: impl FnOnce(&mut S) -> Result<(), E>,
    register: impl FnOnce(&mut S),
    rollback: impl FnOnce(&mut S),
) -> Result<bool, E> {
    if !map(state) {
        return Ok(false);
    }
    match acknowledge(state) {
        Ok(()) => {
            register(state);
            Ok(true)
        }
        Err(error) => {
            rollback(state);
            Err(error)
        }
    }
}

/// X11 surface を Space に載せてからmapをacknowledgeする。
/// 既にSpaceにある場合は再mapせず、同じtransactionでacknowledgeする。
impl NexusState {
    pub(crate) fn x11_map(&mut self, x11: &X11Surface) -> bool {
        let xid = x11.window_id();
        let existing = self
            .space
            .elements()
            .find(|w| {
                w.x11_surface()
                    .map(|x| x.window_id() == xid)
                    .unwrap_or(false)
            })
            .cloned();
        let was_mapped = existing.is_some();
        let win = existing.unwrap_or_else(|| Window::new_x11_window(x11.clone()));
        let loc = x11.geometry().loc;
        let win_to_map = win.clone();

        let result = x11_map_transaction(
            self,
            |state| was_mapped || state.map_window(win_to_map.clone(), loc, false),
            |_| x11.set_mapped(true),
            |state| {
                state.register_x11_window(&win, x11);
            },
            |state| {
                // registrationはacknowledge成功後なので、rollbackでは新規
                // Space elementとstack serialだけを戻す。既存windowは壊さない。
                if !was_mapped {
                    state.unmap_window(&win);
                }
            },
        );

        match result {
            Ok(true) => {}
            Ok(false) => {
                warn!("xwayland: map refused for xid={xid}");
                return false;
            }
            Err(e) => {
                warn!("xwayland: set_mapped failed; rolled back xid={xid}: {e:?}");
                return false;
            }
        }

        if !was_mapped {
            self.layout_dirty = true;
            self.redraw_dirty = true;
            info!("xwayland: mapped xid={xid}");
        }
        true
    }

    /// wl_surface が関連付いた X11 窓を台帳へ登録する。
    pub(crate) fn x11_associate(&mut self, x11: &X11Surface) {
        let win = self
            .space
            .elements()
            .find(|w| {
                w.x11_surface()
                    .map(|x| x.window_id() == x11.window_id())
                    .unwrap_or(false)
            })
            .cloned();
        if let Some(win) = win {
            self.register_x11_window(&win, x11);
        }
    }

    /// override-redirect 窓を Space に載せる (管理はしない)。
    pub(crate) fn x11_map_unmanaged(&mut self, x11: &X11Surface) {
        if self.space.elements().any(|w| {
            w.x11_surface()
                .map(|x| x.window_id() == x11.window_id())
                .unwrap_or(false)
        }) {
            return;
        }
        let win = Window::new_x11_window(x11.clone());
        let loc = x11.geometry().loc;
        if !self.map_window(win, loc, false) {
            warn!(
                "xwayland: unmanaged map refused for xid={}",
                x11.window_id()
            );
            return;
        }
        self.redraw_dirty = true;
    }

    fn x11_set_minimized(&mut self, x11_id: u32, minimized: bool) {
        let Some((_, surface)) = self.x11_find_window(x11_id) else {
            return;
        };
        let Some(id) = self.windows.window_ids.get(&surface).copied() else {
            return;
        };
        let json = format!(r#"{{"id":{id},"minimized":{minimized}}}"#);
        if let Err(e) = self.wm.patch(&json) {
            warn!("xwayland: minimize patch failed: {e}");
            return;
        }
        restore_wm_visible(self);
        self.layout_dirty = true;
        self.redraw_dirty = true;
        self.session_dirty = true;
    }
}

impl XwmHandler for NexusState {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        // 生成後は `disconnected` でも X11Wm を保持するためここは None にならない
        // (生成前はハンドラが登録されておらず呼ばれない)。
        self.protocols.xwm.as_mut().unwrap_or_else(|| {
            // 万一 None でも abort させず、recoverable に失敗させる手段が無いため
            // ここは論理的に到達不能。到達したらバグとして明示する。
            unreachable!("XwmHandler invoked before X11Wm initialization")
        })
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if window.is_override_redirect() {
            let _ = window.set_mapped(true);
            self.x11_map_unmanaged(&window);
            return;
        }
        let _ = self.x11_map(&window);
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_map_unmanaged(&window);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.unregister_x11_window(window.window_id());
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.unregister_x11_window(window.window_id());
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let geom = window.geometry();
        let rect = Rectangle::new(
            Point::from((x.unwrap_or(geom.loc.x), y.unwrap_or(geom.loc.y))),
            Size::from((
                w.map(|v| v as i32).unwrap_or(geom.size.w),
                h.map(|v| v as i32).unwrap_or(geom.size.h),
            )),
        );
        if let Err(e) = window.configure(Some(rect)) {
            warn!("xwayland: configure_request failed: {e:?}");
        }
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        geometry: Rectangle<i32, Logical>,
        _above: Option<u32>,
    ) {
        // override-redirect は自分で位置を決めるため追従する。
        if window.is_override_redirect() {
            let found = self
                .space
                .elements()
                .find(|w| {
                    w.x11_surface()
                        .map(|x| x.window_id() == window.window_id())
                        .unwrap_or(false)
                })
                .cloned();
            if let Some(w) = found {
                if !self.map_window(w, geometry.loc, false) {
                    warn!(
                        "xwayland: configure map refused for xid={}",
                        window.window_id()
                    );
                    return;
                }
                self.redraw_dirty = true;
            }
        }
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        _window: X11Surface,
        _button: u32,
        _resize_edge: ResizeEdge,
    ) {
    }

    fn move_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32) {}

    fn maximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_maximized(true);
        self.layout_dirty = true;
        self.redraw_dirty = true;
    }

    fn unmaximize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_maximized(false);
        self.layout_dirty = true;
        self.redraw_dirty = true;
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(true);
        self.layout_dirty = true;
        self.redraw_dirty = true;
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(false);
        self.layout_dirty = true;
        self.redraw_dirty = true;
    }

    fn minimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_set_minimized(window.window_id(), true);
    }

    fn unminimize_request(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x11_set_minimized(window.window_id(), false);
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        let Some((win, surface)) = self.x11_find_window(window.window_id()) else {
            return;
        };
        let Some(id) = self.windows.window_ids.get(&surface).copied() else {
            return;
        };
        match property {
            WmWindowProperty::Pid => {
                // _NET_WM_PID はmap後に設定されることが多いため後追いで反映する。
                let pid = window
                    .pid()
                    .map(|p| p as i32)
                    .or_else(|| window.get_client_pid().ok().map(|p| p as i32))
                    .unwrap_or(0);
                if pid <= 0 {
                    return;
                }
                let cmd = NexusState::cmd_for_pid(pid);
                self.windows
                    .window_procs
                    .insert(surface.clone(), (pid, cmd.clone()));
                self.windows
                    .window_argv
                    .insert(surface.clone(), NexusState::argv_for_pid(pid, &cmd));
                self.session_dirty = true;
                tracing::debug!("xwayland: pid updated id={id} pid={pid}");
            }
            WmWindowProperty::Title | WmWindowProperty::Class => {
                let (title, app_id) = window_title_appid(&win);
                if let Some(handle) = self.protocols.foreign_handles.get(&id) {
                    handle.send_title(&title);
                    handle.send_app_id(&app_id);
                }
                let (maximized, fullscreen) = window_toplevel_states(&win);
                js::emit_window_updated(id, &title, &app_id, maximized, fullscreen);
                self.apply_window_rules(&surface);
                self.style_dirty = true;
                self.decoration_dirty = true;
                self.redraw_dirty = true;
                self.session_dirty = true;
            }
            _ => {}
        }
    }

    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        // X11クライアントの読み取り要求を許可し、send_selectionでWayland側の
        // 選択データ (クリップボード/Primary) を流す。
        true
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: std::os::unix::io::OwnedFd,
    ) {
        // Wayland→X: Waylandクライアントに要求mimeでfdへ書き出させる。
        let seat = self.seat.clone();
        let result: Result<(), String> = match selection {
            SelectionTarget::Clipboard => {
                request_data_device_client_selection(&seat, mime_type, fd)
                    .map_err(|e| e.to_string())
            }
            SelectionTarget::Primary => {
                request_primary_client_selection(&seat, mime_type, fd).map_err(|e| e.to_string())
            }
        };
        match result {
            Ok(()) => tracing::debug!(?selection, "xwayland: served wayland selection to X11"),
            Err(e) => tracing::warn!("xwayland: selection transfer failed: {e}"),
        }
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        // X→Wayland: X11クライアントが選択を所有したら、コンポジタ提供の
        // 選択としてWayland側へ公開する。データ本体はsend_selection時に
        // X11WmがX11から転送する。
        let dh = self.display_handle.clone();
        let seat = self.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                set_data_device_selection(&dh, &seat, mime_types, selection)
            }
            SelectionTarget::Primary => set_primary_selection(&dh, &seat, mime_types, selection),
        }
        tracing::debug!(?selection, "xwayland: exposed X11 selection to wayland");
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        // 現在Wayland側へ公開しているのがこのX11選択のときだけ解除する
        // (Waylandクライアントが選択を奪った後に消さない)。
        let dh = self.display_handle.clone();
        let seat = self.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&seat)
                    .map(|d| *d == selection)
                    .unwrap_or(false)
                {
                    clear_data_device_selection(&dh, &seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&seat)
                    .map(|d| *d == selection)
                    .unwrap_or(false)
                {
                    clear_primary_selection(&dh, &seat);
                }
            }
        }
    }

    fn disconnected(&mut self, _xwm: XwmId) {
        warn!("xwayland: WM disconnected");
        // X11Wm は破棄せず保持する。`XwmHandler::xwm_state` は `&mut X11Wm` を
        // 返す必要があり、ここで None に戻すと遅延コールバックで panic し得るため。
        // XWayland は1セッションに1回のみで再接続しないので実害はない。
    }
}

impl XWaylandShellHandler for NexusState {
    fn xwayland_shell_state(
        &mut self,
    ) -> &mut smithay::wayland::xwayland_shell::XWaylandShellState {
        &mut self.protocols.xwayland_shell_state
    }

    fn surface_associated(&mut self, _xwm: XwmId, _wl_surface: WlSurface, surface: X11Surface) {
        self.x11_associate(&surface);
    }
}

delegate_xwayland_shell!(NexusState);

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct TransactionState {
        events: Vec<&'static str>,
    }

    #[test]
    fn x11_map_transaction_commits_in_order() {
        let mut state = TransactionState::default();
        let result = x11_map_transaction(
            &mut state,
            |state| {
                state.events.push("map");
                true
            },
            |state| {
                state.events.push("acknowledge");
                Ok::<(), ()>(())
            },
            |state| state.events.push("register"),
            |state| state.events.push("rollback"),
        );

        assert_eq!(result, Ok(true));
        assert_eq!(state.events, ["map", "acknowledge", "register"]);
    }

    #[test]
    fn x11_map_transaction_rolls_back_failed_acknowledgement() {
        let mut state = TransactionState::default();
        let result = x11_map_transaction(
            &mut state,
            |state| {
                state.events.push("map");
                true
            },
            |state| {
                state.events.push("acknowledge");
                Err::<(), _>(())
            },
            |state| state.events.push("register"),
            |state| state.events.push("rollback"),
        );

        assert_eq!(result, Err(()));
        assert_eq!(state.events, ["map", "acknowledge", "rollback"]);
    }

    #[test]
    fn x11_map_transaction_does_not_acknowledge_refused_map() {
        let mut state = TransactionState::default();
        let result = x11_map_transaction(
            &mut state,
            |state| {
                state.events.push("map");
                false
            },
            |state| {
                state.events.push("acknowledge");
                Ok::<(), ()>(())
            },
            |state| state.events.push("register"),
            |state| state.events.push("rollback"),
        );

        assert_eq!(result, Ok(false));
        assert_eq!(state.events, ["map"]);
    }

    #[test]
    fn lock_pid_parses_and_filters() {
        let dir = std::env::temp_dir().join(format!("nexus-lock-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(".X1-lock");
        std::fs::write(&p, "  1234\n").unwrap();
        assert_eq!(lock_pid(&p), Some(1234));
        std::fs::write(&p, "0").unwrap();
        assert_eq!(lock_pid(&p), None);
        std::fs::write(&p, "garbage").unwrap();
        assert_eq!(lock_pid(&p), None);
        assert_eq!(lock_pid(&dir.join("missing")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pid_alive_detects_current_process() {
        assert!(pid_alive(std::process::id() as i32));
    }

    #[test]
    fn hidpi_mode_parse_accepts_documented_values() {
        assert_eq!(HidpiMode::parse("on"), HidpiMode::On);
        assert_eq!(HidpiMode::parse("1"), HidpiMode::On);
        assert_eq!(HidpiMode::parse("true"), HidpiMode::On);
        assert_eq!(HidpiMode::parse("YES"), HidpiMode::On);
        assert_eq!(HidpiMode::parse("always"), HidpiMode::On);
        assert_eq!(HidpiMode::parse("off"), HidpiMode::Off);
        assert_eq!(HidpiMode::parse("0"), HidpiMode::Off);
        assert_eq!(HidpiMode::parse("false"), HidpiMode::Off);
        assert_eq!(HidpiMode::parse("NO"), HidpiMode::Off);
        assert_eq!(HidpiMode::parse("never"), HidpiMode::Off);
    }

    #[test]
    fn hidpi_mode_parse_falls_back_to_auto() {
        // 未設定相当 (空文字) と未知の値は auto。
        assert_eq!(HidpiMode::parse(""), HidpiMode::Auto);
        assert_eq!(HidpiMode::parse("   "), HidpiMode::Auto);
        assert_eq!(HidpiMode::parse("auto"), HidpiMode::Auto);
        assert_eq!(HidpiMode::parse("bogus"), HidpiMode::Auto);
        assert_eq!(HidpiMode::parse("2"), HidpiMode::Auto);
    }

    #[test]
    fn hidpi_mode_parse_ignores_surrounding_whitespace_and_case() {
        assert_eq!(HidpiMode::parse("  On  "), HidpiMode::On);
        assert_eq!(HidpiMode::parse("\tOFF\n"), HidpiMode::Off);
        assert_eq!(HidpiMode::parse("Auto"), HidpiMode::Auto);
    }

    #[test]
    fn hidpi_mode_as_str_is_stable() {
        assert_eq!(HidpiMode::Auto.as_str(), "auto");
        assert_eq!(HidpiMode::On.as_str(), "on");
        assert_eq!(HidpiMode::Off.as_str(), "off");
    }

    #[test]
    fn client_scale_uses_ceiling_of_max_output_scale() {
        // mutter と同じ: 出力scaleは切り上げ整数にして最大値を取る。
        assert_eq!(xwayland_client_scale(&[1.0]), 1.0);
        assert_eq!(xwayland_client_scale(&[1.5]), 2.0);
        assert_eq!(xwayland_client_scale(&[2.0]), 2.0);
        assert_eq!(xwayland_client_scale(&[1.25, 2.0]), 2.0);
        assert_eq!(xwayland_client_scale(&[1.0, 3.0]), 3.0);
    }

    #[test]
    fn client_scale_ignores_invalid_and_non_positive_scales() {
        assert_eq!(xwayland_client_scale(&[]), 1.0);
        assert_eq!(xwayland_client_scale(&[0.0]), 1.0);
        assert_eq!(xwayland_client_scale(&[-2.0]), 1.0);
        assert_eq!(xwayland_client_scale(&[f64::NAN]), 1.0);
        assert_eq!(xwayland_client_scale(&[f64::INFINITY]), 1.0);
        // 不正値だけなら既定の 1 へ戻る。
        assert_eq!(xwayland_client_scale(&[f64::NAN, 2.0]), 2.0);
    }

    #[test]
    fn effective_client_scale_respects_hidpi_policy() {
        // off は出力scaleに関係なく常に 1。
        assert_eq!(effective_client_scale(HidpiMode::Off, &[2.0]), 1.0);
        assert_eq!(effective_client_scale(HidpiMode::Off, &[1.0]), 1.0);
        // auto / on は出力scaleに従う (scale 1 なら 1 のまま = 挙動不変)。
        assert_eq!(effective_client_scale(HidpiMode::Auto, &[1.0]), 1.0);
        assert_eq!(effective_client_scale(HidpiMode::Auto, &[2.0]), 2.0);
        assert_eq!(effective_client_scale(HidpiMode::On, &[1.0]), 1.0);
        assert_eq!(effective_client_scale(HidpiMode::On, &[1.5]), 2.0);
        assert_eq!(effective_client_scale(HidpiMode::Auto, &[]), 1.0);
    }

    #[test]
    fn dpi_scales_with_client_scale() {
        assert_eq!(xwayland_dpi(1.0), 96);
        assert_eq!(xwayland_dpi(2.0), 192);
        assert_eq!(xwayland_dpi(3.0), 288);
    }

    #[test]
    fn dpi_falls_back_to_96_for_invalid_client_scale() {
        assert_eq!(xwayland_dpi(0.0), 96);
        assert_eq!(xwayland_dpi(-1.0), 96);
        assert_eq!(xwayland_dpi(f64::NAN), 96);
        assert_eq!(xwayland_dpi(f64::INFINITY), 96);
    }

    #[test]
    fn dpi_is_clamped_to_a_sane_range() {
        // 巨大値は 16x まで (Xwayland の dpi 引数は現実的な範囲に制限する)。
        assert_eq!(xwayland_dpi(1_000_000.0), 96 * 16);
    }

    #[test]
    fn window_scale_factor_follows_the_client_scale() {
        assert_eq!(xwayland_window_scale_factor(1.0), 1);
        assert_eq!(xwayland_window_scale_factor(2.0), 2);
        assert_eq!(xwayland_window_scale_factor(3.0), 3);
        // 0以下・NaN・Inf は 1 へ落とす。
        assert_eq!(xwayland_window_scale_factor(0.0), 1);
        assert_eq!(xwayland_window_scale_factor(-2.0), 1);
        assert_eq!(xwayland_window_scale_factor(f64::NAN), 1);
        assert_eq!(xwayland_window_scale_factor(f64::INFINITY), 1);
        // 巨大値は 16 まで。
        assert_eq!(xwayland_window_scale_factor(1_000_000.0), 16);
    }

    #[test]
    fn xsettings_use_the_gnome_dpi_and_scaling_convention() {
        // GNOME の gsd-xsettings と同じ組み合わせ:
        //   Xft/DPI              = スケール済みDPI (1024分の1dpi単位)
        //   Gdk/UnscaledDPI      = 基準DPI (1024分の1dpi単位)
        //   Gdk/WindowScalingFactor = 描画倍率
        let settings = xwayland_xsettings(2.0);
        let get = |name: &str| {
            settings
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or_else(|| panic!("missing xsetting: {name}"))
        };
        assert_eq!(get("Xft/DPI"), 96 * 2 * 1024);
        assert_eq!(get("Gdk/UnscaledDPI"), 96 * 1024);
        assert_eq!(get("Gdk/WindowScalingFactor"), 2);
    }

    #[test]
    fn xsettings_keep_the_unscaled_dpi_at_96_to_avoid_gtk3_double_scaling() {
        // GTK3 は Gdk/UnscaledDPI (あれば Xft/DPI より優先) と
        // Gdk/WindowScalingFactor を掛け合わせる。UnscaledDPI をスケール済みの
        // 値にしてしまうと 2x x 2x = 4x に二重スケールする。
        for scale in [1.0, 2.0, 3.0] {
            let settings = xwayland_xsettings(scale);
            let unscaled = settings
                .iter()
                .find(|(n, _)| n == "Gdk/UnscaledDPI")
                .map(|(_, v)| *v)
                .unwrap();
            assert_eq!(unscaled, 96 * 1024, "scale={scale}");
            let scaled = settings
                .iter()
                .find(|(n, _)| n == "Xft/DPI")
                .map(|(_, v)| *v)
                .unwrap();
            assert_eq!(scaled, 96 * scale as i32 * 1024, "scale={scale}");
        }
    }

    #[test]
    fn xsettings_scale_1_keeps_the_unscaled_behaviour() {
        let settings = xwayland_xsettings(1.0);
        let get = |name: &str| {
            settings
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| *v)
                .unwrap_or_else(|| panic!("missing xsetting: {name}"))
        };
        assert_eq!(get("Xft/DPI"), 96 * 1024);
        assert_eq!(get("Gdk/UnscaledDPI"), 96 * 1024);
        assert_eq!(get("Gdk/WindowScalingFactor"), 1);
    }

    #[test]
    fn xsettings_do_not_use_the_nonstandard_xft_dot_dpi_name() {
        // `Xft.dpi` (ドット) は XSettings の名前としては使われない。
        // libXft が読むのは X *resource* 名で，那是 Xwayland の `-dpi` と
        // 同じ値になる。
        let settings = xwayland_xsettings(2.0);
        assert!(!settings.iter().any(|(name, _)| name == "Xft.dpi"));
    }
}

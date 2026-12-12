//! ext-session-lock-v1 の recovery client (D-4)。
//!
//! 死亡したlock owner (client) のunlock責任を引き継ぎ、recovery UIを
//! lock surfaceへ描画する。`ext-session-lock-v1` に `authenticate` requestは
//! 無い (wayland-protocols 0.32) ので、認証は **client責務** であり、成功の
//! 合図は `unlock_and_destroy` のみ。ここではtokenを定数時間比較して検証する。
//!
//! 環境変数:
//!
//! - `NEXUS_RECOVERY_TOKEN`: 期待するtoken (テスト/E2E用)。
//! - `NEXUS_RECOVERY_TOKEN_FILE`: tokenファイル (既定 `~/.config/nexus/recovery.token`)。
//! - `NEXUS_RECOVERY_STATE`: 実行結果の状態ファイル (E2E用)。
//! - `NEXUS_RECOVERY_SCRIPT`: `unlock` / `wrong` / `hold` (自動操作)。
//! - `NEXUS_RECOVERY_FONT`: text描画用のTrueType font path。
//! - `NEXUS_RECOVERY_TIMEOUT_SECONDS`: 応答待ちの上限 (既定 120秒)。
//!
//! `NEXUS_RECOVERY_SCRIPT=unlock` / `wrong` は keyboard入力を介さずに
//! 認証結果だけを検証する (E2E用)。未指定時はkeyboardからtokenを入力する。

use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::io::{AsFd, OwnedFd},
    path::PathBuf,
    time::{Duration, Instant},
};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use wayland_client::{
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_output, wl_registry, wl_seat,
        wl_shm, wl_shm_pool, wl_surface,
    },
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum,
};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1::{self, ExtSessionLockManagerV1},
    ext_session_lock_surface_v1::{self, ExtSessionLockSurfaceV1},
    ext_session_lock_v1::{self, ExtSessionLockV1},
};
use xkbcommon::xkb::{
    keysym_to_utf32,
    keysyms::{
        KEY_Alt_L, KEY_Alt_R, KEY_BackSpace, KEY_Caps_Lock, KEY_Control_L, KEY_Control_R,
        KEY_Escape, KEY_Hyper_L, KEY_Hyper_R, KEY_KP_Enter, KEY_Meta_L, KEY_Meta_R, KEY_Return,
        KEY_Shift_L, KEY_Shift_Lock, KEY_Shift_R, KEY_Super_L, KEY_Super_R,
    },
    Context, KeyDirection, Keycode, Keymap, State as XkbState, CONTEXT_NO_FLAGS,
    KEYMAP_COMPILE_NO_FLAGS, KEYMAP_FORMAT_TEXT_V1,
};

/// tokenファイルの既定path (HOME相対)。
const DEFAULT_TOKEN_FILE: &str = ".config/nexus/recovery.token";
/// SHM bufferへ書き込むchunk size。
const SHM_CHUNK_SIZE: usize = 1 << 20;

/// recovery UIの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Script {
    /// keyboardからtokenを入力する (既定)。
    Interactive,
    /// 正しいtokenを入力してunlockする。
    Unlock,
    /// 誤ったtokenを入力して認証失敗を確認する。
    Wrong,
    /// unlockせず保持し続ける。
    Hold,
}

impl Script {
    fn from_env() -> Self {
        match env::var("NEXUS_RECOVERY_SCRIPT")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "unlock" => Script::Unlock,
            "wrong" => Script::Wrong,
            "hold" => Script::Hold,
            _ => Script::Interactive,
        }
    }
}

/// lock surfaceごとの描画状態。
struct LockSurface {
    surface: wl_surface::WlSurface,
    lock_surface: ExtSessionLockSurfaceV1,
    /// configureで通知された寸法。
    size: (u32, u32),
    /// 未ackのconfigure serial。
    pending_serial: Option<u32>,
    /// 描画済みbuffer (再描画時に上書きする)。
    buffer: Option<wl_buffer::WlBuffer>,
    /// bufferの実体 (unlink済みfdの寿命を保つ)。
    file: Option<fs::File>,
    pool: Option<wl_shm_pool::WlShmPool>,
}

/// client状態。
struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    shm_formats: Vec<wl_shm::Format>,
    outputs: Vec<wl_output::WlOutput>,
    manager: Option<ExtSessionLockManagerV1>,
    /// seat (`wl_seat`)。keyboardはglobalではないのでseat経由で取得する。
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    lock: Option<ExtSessionLockV1>,
    surfaces: Vec<LockSurface>,
    /// `locked` eventを受けたか。
    locked: bool,
    /// `finished` eventを受けたか。
    finished: bool,
    /// keymap (keyboard eventの解釈用)。
    keymap: Option<Keymap>,
    /// keymap を受け取って **解釈** できたか。
    ///
    /// `wl_keyboard` は global ではないので `wl_seat.get_keyboard` 経由で取得
    /// する。keymap が取れなければ key event を解釈できず、対話モードの
    /// token 入力ができない。
    keymap_ready: bool,
    /// keyboard state。
    key_state: Option<XkbState>,
    /// 入力中のtoken。
    ///
    /// **token の実文字だけ** を保持する。Enter/Backspace/Esc は文字ではなく
    /// 操作なので、ここには積まない (文字数が嘘になるのを防ぐ)。
    typed: String,
    /// 最後に解釈したkeyの操作 (診断用)。
    ///
    /// `char:<c>` / `backspace` / `enter` / `escape` / 空文字。
    /// 実機で「Enter と Backspace が文字扱いされる」等の症状が出たときに、
    /// **どの key がどう解釈されたか** を状態ファイルから追えるようにする。
    last_action: String,
    /// 最後に解釈したkeyの wl_keyboard keycode (診断用)。
    last_keycode: u32,
    /// 解釈できたkey event の総数 (診断用)。
    key_events: usize,
    /// Enter が押された (認証を試行する)。
    pending_enter: bool,
    /// Esc が押された (入力をキャンセルする)。
    pending_escape: bool,
    /// 認証結果のメッセージ。
    status: String,
    /// 認証に失敗したか。
    rejected: bool,
    /// unlockしたか。
    unlocked: bool,
    /// 再描画が必要か。
    dirty: bool,
    /// 描画用のfont。
    font: Option<FontVec>,
    script: Script,
    token: Option<String>,
}

impl State {
    fn new() -> Self {
        Self {
            compositor: None,
            shm: None,
            shm_formats: Vec::new(),
            outputs: Vec::new(),
            manager: None,
            seat: None,
            keyboard: None,
            lock: None,
            surfaces: Vec::new(),
            locked: false,
            finished: false,
            keymap: None,
            keymap_ready: false,
            key_state: None,
            typed: String::new(),
            last_action: String::new(),
            last_keycode: 0,
            key_events: 0,
            pending_enter: false,
            pending_escape: false,
            status: String::new(),
            rejected: false,
            unlocked: false,
            dirty: false,
            font: load_font(),
            script: Script::from_env(),
            token: load_token(),
        }
    }

    /// 使えるSHM formatを返す (XRGB优先)。
    fn preferred_shm_format(&self) -> Option<wl_shm::Format> {
        if self.shm_formats.contains(&wl_shm::Format::Xrgb8888) {
            Some(wl_shm::Format::Xrgb8888)
        } else if self.shm_formats.contains(&wl_shm::Format::Argb8888) {
            Some(wl_shm::Format::Argb8888)
        } else {
            None
        }
    }
}

/// tokenを読み込む (env → tokenファイル)。
fn load_token() -> Option<String> {
    if let Ok(value) = env::var("NEXUS_RECOVERY_TOKEN") {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return Some(value);
        }
    }
    let path = match env::var("NEXUS_RECOVERY_TOKEN_FILE") {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value),
        _ => {
            let home = env::var("HOME").ok()?;
            PathBuf::from(home).join(DEFAULT_TOKEN_FILE)
        }
    };
    let value = fs::read_to_string(path).ok()?;
    let value = value.trim().to_string();
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

/// text描画用のfontを読み込む。
///
/// `NEXUS_RECOVERY_FONT` → `fc-match` の順で探す。fontが見つからない場合
/// はtextなしのUI (パネルと入力dotだけ) へfallbackする。
fn load_font() -> Option<FontVec> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(path) = env::var("NEXUS_RECOVERY_FONT") {
        if !path.trim().is_empty() {
            candidates.push(PathBuf::from(path));
        }
    }
    if let Ok(output) = std::process::Command::new("fc-match")
        .args(["-f", "%{file}", "sans-serif"])
        .output()
    {
        if output.status.success() {
            let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !path.is_empty() {
                candidates.push(PathBuf::from(path));
            }
        }
    }
    for path in candidates {
        if let Ok(data) = fs::read(&path) {
            if let Ok(font) = FontVec::try_from_vec(data) {
                return Some(font);
            }
        }
    }
    None
}

/// 定数時間比較 (tokenの比較をside-channelから守る)。
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

/// RGBAの描画canvas。
struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        let size = (width as usize) * (height as usize) * 4;
        Self {
            width,
            height,
            pixels: vec![0; size],
        }
    }

    /// 1点をRGBAで上書きする。
    fn set(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let offset = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.pixels[offset..offset + 4].copy_from_slice(&color);
    }

    /// 1点を半透明で合成する。
    fn blend(&mut self, x: i32, y: i32, color: [u8; 4], coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let alpha = (coverage.clamp(0.0, 1.0) * (color[3] as f32 / 255.0)).clamp(0.0, 1.0);
        if alpha <= 0.0 {
            return;
        }
        let offset = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        for (channel, src) in color.iter().take(3).enumerate() {
            let dst = self.pixels[offset + channel] as f32;
            let src = *src as f32;
            let value = src * alpha + dst * (1.0 - alpha);
            self.pixels[offset + channel] = value.round().clamp(0.0, 255.0) as u8;
        }
        self.pixels[offset + 3] = 255;
    }

    /// 矩形を塗りつぶす。
    fn fill_rect(&mut self, x: i32, y: i32, width: i32, height: i32, color: [u8; 4]) {
        for py in y..y + height {
            for px in x..x + width {
                self.set(px, py, color);
            }
        }
    }

    /// 矩形の枠線を描く。
    fn stroke_rect(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        thickness: i32,
        color: [u8; 4],
    ) {
        for offset in 0..thickness {
            self.fill_rect(x + offset, y + offset, width - offset * 2, 1, color);
            self.fill_rect(
                x + offset,
                y + height - 1 - offset,
                width - offset * 2,
                1,
                color,
            );
            self.fill_rect(x + offset, y + offset, 1, height - offset * 2, color);
            self.fill_rect(
                x + width - 1 - offset,
                y + offset,
                1,
                height - offset * 2,
                color,
            );
        }
    }

    /// 円を描く (入力欄のmasked dot用)。
    fn fill_circle(&mut self, cx: i32, cy: i32, radius: i32, color: [u8; 4]) {
        for py in cy - radius..=cy + radius {
            for px in cx - radius..=cx + radius {
                let dx = (px - cx) as f32;
                let dy = (py - cy) as f32;
                if dx * dx + dy * dy <= (radius as f32) * (radius as f32) {
                    self.set(px, py, color);
                }
            }
        }
    }

    /// textを描く (左上 anchor)。fontが無ければ何も描かない。
    fn draw_text(
        &mut self,
        font: Option<&FontVec>,
        x: f32,
        y: f32,
        size: f32,
        text: &str,
        color: [u8; 4],
    ) {
        let Some(font) = font else {
            return;
        };
        let scaled = font.as_scaled(PxScale::from(size));
        let mut pen_x = x;
        for ch in text.chars() {
            let glyph_id = scaled.glyph_id(ch);
            let advance = scaled.h_advance(glyph_id);
            if let Some(outlined) = scaled.outline_glyph(glyph_id.with_scale(scaled.scale())) {
                let bounds = outlined.px_bounds();
                let min_x = bounds.min.x.round() as i32;
                let min_y = bounds.min.y.round() as i32;
                outlined.draw(|gx, gy, coverage| {
                    self.blend(
                        pen_x.round() as i32 + min_x + gx as i32,
                        y.round() as i32 + min_y + gy as i32,
                        color,
                        coverage,
                    );
                });
            }
            pen_x += advance;
        }
    }

    /// SHM bufferへ書き出す (XRGB8888 / ARGB8888)。
    fn write_to(&self, file: &mut fs::File, format: wl_shm::Format) -> io::Result<()> {
        let stride = self.width as usize * 4;
        let mut chunk = Vec::with_capacity(stride.min(SHM_CHUNK_SIZE));
        for row in 0..self.height as usize {
            chunk.clear();
            for column in 0..self.width as usize {
                let offset = (row * self.width as usize + column) * 4;
                let (r, g, b, a) = (
                    self.pixels[offset],
                    self.pixels[offset + 1],
                    self.pixels[offset + 2],
                    self.pixels[offset + 3],
                );
                match format {
                    wl_shm::Format::Argb8888 => chunk.extend_from_slice(&[b, g, r, a]),
                    _ => chunk.extend_from_slice(&[b, g, r, 0]),
                }
            }
            file.write_all(&chunk)?;
        }
        Ok(())
    }
}

/// recovery UIを描画する。
fn render_recovery_ui(canvas: &mut Canvas, state: &State) {
    let width = canvas.width as i32;
    let height = canvas.height as i32;
    // 背景 (深い青灰色)。
    canvas.fill_rect(0, 0, width, height, [15, 17, 21, 255]);

    let panel_width = (width * 3 / 4).clamp(320, 720);
    let panel_height = (height * 3 / 5).clamp(220, 420);
    let panel_x = (width - panel_width) / 2;
    let panel_y = (height - panel_height) / 2;
    canvas.fill_rect(
        panel_x,
        panel_y,
        panel_width,
        panel_height,
        [24, 28, 34, 255],
    );
    canvas.stroke_rect(
        panel_x,
        panel_y,
        panel_width,
        panel_height,
        2,
        [56, 66, 80, 255],
    );

    let font = state.font.as_ref();
    let title_size = (panel_height as f32 * 0.09).clamp(18.0, 34.0);
    let body_size = (panel_height as f32 * 0.055).clamp(12.0, 20.0);
    let mut cursor_y = panel_y as f32 + title_size * 1.6;

    canvas.draw_text(
        font,
        panel_x as f32 + 32.0,
        cursor_y,
        title_size,
        "NEXUS SESSION LOCKED",
        [235, 238, 243, 255],
    );
    cursor_y += title_size * 1.5;
    canvas.draw_text(
        font,
        panel_x as f32 + 32.0,
        cursor_y,
        body_size,
        "Recovery unlock: enter the recovery token",
        [150, 160, 174, 255],
    );
    cursor_y += body_size * 2.0;

    // 入力欄。
    let field_height = (body_size * 2.2).round() as i32;
    let field_width = panel_width - 64;
    canvas.fill_rect(
        panel_x + 32,
        cursor_y as i32,
        field_width,
        field_height,
        [12, 14, 18, 255],
    );
    canvas.stroke_rect(
        panel_x + 32,
        cursor_y as i32,
        field_width,
        field_height,
        1,
        [70, 82, 98, 255],
    );

    // typed文字はmasked dotで描画する (tokenを画面へ漏らさない)。
    let dot_radius = (body_size * 0.18).round().max(2.0) as i32;
    let dot_step = (dot_radius * 2 + 6).max(6);
    let dot_y = cursor_y as i32 + field_height / 2;
    for index in 0..state.typed.chars().count() {
        let dot_x = panel_x + 32 + 18 + index as i32 * dot_step;
        if dot_x + dot_radius >= panel_x + 32 + field_width {
            break;
        }
        canvas.fill_circle(dot_x, dot_y, dot_radius, [210, 220, 235, 255]);
    }
    cursor_y += field_height as f32 + body_size * 1.6;

    // 認証結果。
    let status_color = if state.rejected {
        [235, 110, 110, 255]
    } else if state.unlocked {
        [120, 210, 140, 255]
    } else {
        [150, 160, 174, 255]
    };
    let status = if state.status.is_empty() {
        "Enter: unlock    Esc: cancel"
    } else {
        state.status.as_str()
    };
    canvas.draw_text(
        font,
        panel_x as f32 + 32.0,
        cursor_y,
        body_size,
        status,
        status_color,
    );
    cursor_y += body_size * 1.6;
    canvas.draw_text(
        font,
        panel_x as f32 + 32.0,
        cursor_y,
        body_size * 0.85,
        "The session stays locked until this client sends unlock_and_destroy.",
        [110, 120, 134, 255],
    );
}

/// SHM fileを作る (unlink済みのfdを返す)。
fn create_shm_file(size: usize) -> io::Result<fs::File> {
    let path = env::temp_dir().join(format!(
        "nexus-session-recovery-{}-{}.shm",
        std::process::id(),
        Instant::now().elapsed().as_nanos()
    ));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)?;
    file.set_len(size as u64)?;
    // ディレクトリentryを消してもfdは有効なまま。
    let _ = fs::remove_file(&path);
    Ok(file)
}

/// lock surfaceのbufferを描画してcommitする。
///
/// 寸法はconfigureで通知されたものを使い、pool/fileは寸法が同じ間は
/// 再利用する (key入力ごとの再描画でpoolを作り直さない)。
fn render_and_commit(state: &mut State, qh: &QueueHandle<State>) -> Result<(), String> {
    let shm = state
        .shm
        .clone()
        .ok_or("wl_shm disappeared before rendering")?;
    let format = state
        .preferred_shm_format()
        .ok_or("no supported wl_shm format")?;

    for index in 0..state.surfaces.len() {
        let (width, height) = state.surfaces[index].size;
        if width == 0 || height == 0 {
            continue;
        }
        let stride = width as usize * 4;
        let size = stride * height as usize;

        let mut canvas = Canvas::new(width, height);
        render_recovery_ui(&mut canvas, state);

        // pool/fileは寸法が変わらない限り再利用する。
        let needs_pool = match (&state.surfaces[index].pool, &state.surfaces[index].file) {
            (Some(pool), Some(file)) => {
                let current = file.metadata().map(|meta| meta.len() as usize).unwrap_or(0);
                !pool.is_alive() || current != size
            }
            _ => true,
        };
        if needs_pool {
            if let Some(pool) = state.surfaces[index].pool.take() {
                pool.destroy();
            }
            let file =
                create_shm_file(size).map_err(|error| format!("create SHM file: {error}"))?;
            file.set_len(size as u64)
                .map_err(|error| format!("resize SHM file: {error}"))?;
            let pool = shm.create_pool(file.as_fd(), size as i32, qh, ());
            if !pool.is_alive() {
                return Err("failed to create wl_shm_pool".to_string());
            }
            state.surfaces[index].file = Some(file);
            state.surfaces[index].pool = Some(pool);
        }

        let (file, pool) = {
            let surface = &mut state.surfaces[index];
            let file = surface
                .file
                .as_mut()
                .ok_or("SHM file disappeared before rendering")?;
            let pool = surface
                .pool
                .clone()
                .ok_or("SHM pool disappeared before rendering")?;
            (file, pool)
        };
        file.seek(io::SeekFrom::Start(0))
            .map_err(|error| format!("seek SHM file: {error}"))?;
        canvas
            .write_to(file, format)
            .map_err(|error| format!("write SHM buffer: {error}"))?;

        let buffer = pool.create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            format,
            qh,
            (),
        );
        if !buffer.is_alive() {
            return Err("failed to create wl_buffer".to_string());
        }

        let surface = &mut state.surfaces[index];
        surface.buffer = Some(buffer.clone());
        surface.surface.attach(Some(&buffer), 0, 0);
        surface
            .surface
            .damage_buffer(0, 0, width as i32, height as i32);
        surface.surface.commit();
    }
    Ok(())
}

/// lock surfaceを作る (全出力分)。
fn create_lock_surfaces(
    state: &mut State,
    lock: &ExtSessionLockV1,
    qh: &QueueHandle<State>,
) -> Result<(), String> {
    let compositor = state
        .compositor
        .clone()
        .ok_or("wl_compositor disappeared before lock surface creation")?;
    let outputs = state.outputs.clone();
    for (index, output) in outputs.iter().enumerate() {
        let surface = compositor.create_surface(qh, ());
        if !surface.is_alive() {
            return Err(format!("failed to create wl_surface for output {index}"));
        }
        let lock_surface = lock.get_lock_surface(&surface, output, qh, ());
        if !lock_surface.is_alive() {
            return Err(format!("failed to create lock surface for output {index}"));
        }
        state.surfaces.push(LockSurface {
            surface,
            lock_surface,
            size: (0, 0),
            pending_serial: None,
            buffer: None,
            file: None,
            pool: None,
        });
    }
    Ok(())
}

/// compositor が送ってきた keymap fd を読む。
///
/// compositor は keymap を sealed memfd で配る。SCM_RIGHTS で受け取ったfdは
/// **sender と同じ open file description** を共有するため、file offset も
/// 共有される。先に別のclientがkeymapを読んでいると offset が末尾にある
/// ので、0 へ seek してから event の `size` バイトだけ読む (mmap と同じ
/// 扱いにする)。seek せず読むと **keymapが空** になって、key event を
/// 解釈できなくなる。
fn read_keymap(fd: OwnedFd, size: u32) -> Option<String> {
    let mut file = fs::File::from(fd);
    if file.seek(SeekFrom::Start(0)).is_err() {
        return None;
    }
    let mut map = String::new();
    let mut limited = file.take(size as u64);
    limited.read_to_string(&mut map).ok()?;
    Some(map)
}

/// key event の解釈結果。
///
/// **Enter / Backspace / Esc は「文字」ではない** ので、token の入力バッファへ
/// 文字として積んではいけない (文字数が嘘になる。画面のマスキングdotの数も
/// 合わなくなる)。操作として別立てで扱う。
#[derive(Debug, PartialEq, Eq)]
enum KeyAction {
    /// 通常の文字 (token の1文字分)。
    Char(char),
    /// Backspace (直前の1文字を削除する)。
    Backspace,
    /// Enter (認証を試行する)。
    Enter,
    /// Esc (入力をキャンセルする)。
    Escape,
}

impl KeyAction {
    /// 診断用の名前 (状態ファイルの `last_action=` に出る)。
    fn label(&self) -> String {
        match self {
            KeyAction::Char(ch) => format!("char:{ch}"),
            KeyAction::Backspace => "backspace".to_string(),
            KeyAction::Enter => "enter".to_string(),
            KeyAction::Escape => "escape".to_string(),
        }
    }
}

/// 修飾キー (Shift / Ctrl / Alt / Super / CapsLock) の keysym 一覧。
///
/// xkbcommon の keysym 定数は `KEY_Shift_L` のように **キャメルケース** な
/// 名前なので、pattern として使うと clippy の `non_upper_case_globals` に
/// 引っかかる。値の一覧として持つ。
const MODIFIER_KEYSYMS: [u32; 14] = [
    KEY_Shift_L,
    KEY_Shift_R,
    KEY_Shift_Lock,
    KEY_Control_L,
    KEY_Control_R,
    KEY_Caps_Lock,
    KEY_Alt_L,
    KEY_Alt_R,
    KEY_Super_L,
    KEY_Super_R,
    KEY_Hyper_L,
    KEY_Hyper_R,
    KEY_Meta_L,
    KEY_Meta_R,
];

/// 修飾キー (Shift / Ctrl / Alt / Super / CapsLock) の keysym かどうか。
///
/// 修飾キーは **文字ではなく修飾状態** なので文字にはしない。
/// また、**押されている間** 次のキーへ影響するため、key event ごとに
/// 押して離してはいけない (離すと Shift+letter が小文字になる)。
fn is_modifier_keysym(sym: u32) -> bool {
    MODIFIER_KEYSYMS.contains(&sym)
}

/// keymapからkeypressを文字/操作へ変換する。
///
/// **`wl_keyboard.key` は evdev keycode** (xkb keycode ではない)。
/// Wayland protocol の `wl_keyboard.keymap` は
/// 「to determine the xkb keycode, clients must add 8 to the key event
/// keycode」と明記しており、compositor も同じ規約で key event を送る
/// (物理キーボード: xkb keycode − 8、virtual-keyboard: evdev keycode のまま)。
///
/// ここで +8 を忘れると、**keymap の別のキーへ解決される**:
///
/// - Backspace (evdev 14) → xkb 14 = `5` キー → 文字 `5` として数えられる
/// - Enter (evdev 28)    → xkb 28 = `t` キー → 文字 `t` として数えられる
/// - `d` (evdev 32)      → xkb 32 = `o` キー → 別の文字になる
///
/// つまり「Enter と Backspace が文字としてカウントされる」だけでなく
/// **入力したtokenの中身も全部化成している** (入力欄は ● でマスクされる
/// ため気付きにくい)。
///
/// **修飾キーは押したまま保持する。** Shift を押して離してから文字を
/// 押すと `xkb_state` の修飾状態も解除済みのため、Shift+letter が
/// 小文字のままになる (大文字を入力できない)。修飾キーは release event
/// で離す (`release_key`)。
fn resolve_key(state: &mut State, key: u32) -> Option<KeyAction> {
    let keymap = state.keymap.as_ref()?;
    let key_state = state.key_state.as_mut()?;
    // evdev keycode → xkb keycode (protocol 規定の +8)。
    let keycode = Keycode::new(key.saturating_add(8));
    key_state.update_key(keycode, KeyDirection::Down);
    let sym = key_state.key_get_one_sym(keycode);
    if is_modifier_keysym(sym.raw()) {
        // 修飾キーは **保持** する (release event まで押したまま)。
        // 文字としては数えない。
        return None;
    }
    key_state.update_key(keycode, KeyDirection::Up);
    if sym.raw() == KEY_Return || sym.raw() == KEY_KP_Enter {
        return Some(KeyAction::Enter);
    }
    if sym.raw() == KEY_BackSpace {
        return Some(KeyAction::Backspace);
    }
    if sym.raw() == KEY_Escape {
        return Some(KeyAction::Escape);
    }
    let _ = keymap;
    let codepoint = keysym_to_utf32(sym);
    if codepoint == 0 {
        return None;
    }
    char::from_u32(codepoint).map(KeyAction::Char)
}

/// key event の **release** を keymap state へ反映する。
///
/// 修飾キー (Shift 等) は press 側で保持しているため、release イベントで
/// 離さないと **以降のキーへ影響し続ける** (CapsLock や Shift の押しっぱなし)。
fn release_key(state: &mut State, key: u32) {
    let Some(key_state) = state.key_state.as_mut() else {
        return;
    };
    let keycode = Keycode::new(key.saturating_add(8));
    key_state.update_key(keycode, KeyDirection::Up);
}

/// key action を入力バッファへ適用する。
///
/// - 通常の文字は末尾へ追加する。
/// - Backspace は直前の1文字を **削除する** (消えないと typo を修正できない)。
/// - Enter / Escape は文字として数えない (バッファに挟まない)。
///
/// 戻り値は「バッファが変化したか」。
fn apply_key_action(typed: &mut String, action: &KeyAction) -> bool {
    match action {
        KeyAction::Char(ch) => {
            typed.push(*ch);
            true
        }
        KeyAction::Backspace => typed.pop().is_some(),
        KeyAction::Enter | KeyAction::Escape => false,
    }
}

/// `wl_keyboard` の Key event を入力バッファへ反映する。
///
/// keymap が未準備、または対応する keysym を持たないキーは無視する。
/// 戻り値は「キーが認識されたか」 (状態ファイルを更新すべきか)。
///
/// `Enter` / `Backspace` / `Esc` は **文字として数えない** ことを
/// ここが唯一の入口として保証する (key event → バッファ の経路)。
fn handle_key_event(state: &mut State, key: u32) -> bool {
    let Some(action) = resolve_key(state, key) else {
        return false;
    };
    match &action {
        // 文字と Backspace は入力バッファへ即反映する。
        KeyAction::Char(_) | KeyAction::Backspace => {
            apply_key_action(&mut state.typed, &action);
            state.dirty = true;
        }
        // Enter / Esc は文字数を増やさない。main loop が処理する
        // (unlock には queue が必要なので、ここでは処理できない)。
        KeyAction::Enter => state.pending_enter = true,
        KeyAction::Escape => state.pending_escape = true,
    }
    state.last_action = action.label();
    state.last_keycode = key;
    state.key_events += 1;
    true
}

/// 入力されたtokenを検証する。
fn verify_token(state: &mut State) -> bool {
    let Some(expected) = state.token.clone() else {
        state.rejected = true;
        state.status = "No recovery token is configured".to_string();
        return false;
    };
    if constant_time_eq(state.typed.as_bytes(), expected.as_bytes()) {
        state.rejected = false;
        state.status = "Authentication accepted".to_string();
        true
    } else {
        state.rejected = true;
        state.status = "Authentication failed".to_string();
        state.typed.clear();
        false
    }
}

/// 実行結果の状態ファイルを書く。
fn write_state(path: &str, status: &str, state: &State) {
    let Ok(mut file) = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(path)
    else {
        return;
    };
    let _ = writeln!(file, "status={status}");
    let _ = writeln!(file, "locked={}", state.locked);
    let _ = writeln!(file, "finished={}", state.finished);
    let _ = writeln!(file, "rejected={}", state.rejected);
    let _ = writeln!(file, "unlocked={}", state.unlocked);
    let _ = writeln!(file, "surfaces={}", state.surfaces.len());
    let _ = writeln!(file, "keymap={}", state.keymap_ready);
    let _ = writeln!(file, "typed={}", state.typed.chars().count());
    // 入力モデルの識別子。Enter/Backspace/Esc を文字として数えない実装
    // (action ベース) だけが `action` を出力する。実機で「古い binary が
    // 動いている」のか判定する時に使う。
    let _ = writeln!(file, "input_model=action");
    let _ = writeln!(file, "last_action={}", state.last_action);
    let _ = writeln!(file, "last_keycode={}", state.last_keycode);
    let _ = writeln!(file, "key_events={}", state.key_events);
}

/// 状態ファイルpath。
fn state_path() -> String {
    env::var("NEXUS_RECOVERY_STATE").unwrap_or_else(|_| "/tmp/nexus-session-recovery.state".into())
}

fn main() {
    let code = match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("session recovery client error: {error}");
            1
        }
    };
    std::process::exit(code);
}

fn run() -> Result<i32, String> {
    let timeout = env::var("NEXUS_RECOVERY_TIMEOUT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(120);
    let conn = Connection::connect_to_env().map_err(|error| format!("connect: {error}"))?;
    let mut state = State::new();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());

    queue
        .roundtrip(&mut state)
        .map_err(|error| format!("registry roundtrip failed: {error}"))?;

    let manager = state
        .manager
        .clone()
        .ok_or("ext_session_lock_manager_v1 is not advertised (allowlist?)")?;
    if state.outputs.is_empty() {
        return Err("no output is advertised".to_string());
    }
    if state.shm.is_none() {
        return Err("wl_shm is not advertised".to_string());
    }

    // lockを要求し、各出力のlock surfaceを作る。
    let lock = manager.lock(&qh, ());
    if !lock.is_alive() {
        return Err("ext_session_lock_v1.lock request failed".to_string());
    }
    state.lock = Some(lock.clone());
    create_lock_surfaces(&mut state, &lock, &qh)?;

    // configureを待ってackし、recovery UIを描画する。
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut rendered = false;
    while Instant::now() < deadline {
        queue
            .roundtrip(&mut state)
            .map_err(|error| format!("roundtrip failed: {error}"))?;
        if state.finished {
            write_state(&state_path(), "denied", &state);
            eprintln!("session lock recovery was denied by the compositor");
            return Ok(2);
        }
        let configured = state
            .surfaces
            .iter()
            .all(|surface| surface.pending_serial.is_some() && surface.size.0 > 0);
        if configured && !rendered {
            // configureをackして描画する。
            for index in 0..state.surfaces.len() {
                if let Some(serial) = state.surfaces[index].pending_serial.take() {
                    state.surfaces[index].lock_surface.ack_configure(serial);
                }
            }
            render_and_commit(&mut state, &qh)?;
            rendered = true;
        }
        if state.locked && rendered {
            break;
        }
    }
    if !state.locked {
        write_state(&state_path(), "timeout", &state);
        eprintln!("timed out waiting for the locked event");
        return Ok(3);
    }
    write_state(&state_path(), "locked", &state);
    eprintln!("session lock recovery owner is active (locked)");

    match state.script {
        Script::Unlock => {
            let token = state.token.clone().unwrap_or_default();
            state.typed = token;
            if verify_token(&mut state) {
                unlock(&mut state, &qh, &mut queue)?;
                write_state(&state_path(), "unlocked", &state);
                return Ok(0);
            }
            write_state(&state_path(), "rejected", &state);
            return Ok(4);
        }
        Script::Wrong => {
            state.typed = "definitely-not-the-token".to_string();
            if verify_token(&mut state) {
                write_state(&state_path(), "unexpected-success", &state);
                return Ok(5);
            }
            write_state(&state_path(), "rejected", &state);
            return Ok(0);
        }
        Script::Hold => {
            // unlockしない。timeoutまで保持する (手動確認用)。
            wait_for_timeout(&mut queue, &mut state, deadline);
            write_state(&state_path(), "held", &state);
            return Ok(0);
        }
        Script::Interactive => {}
    }

    // keyboard入力を待つ。
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if rx.recv_timeout(Duration::from_secs(timeout)).is_err() {
            eprintln!("session recovery client timed out");
            std::process::exit(6);
        }
    });

    while !state.unlocked {
        queue
            .blocking_dispatch(&mut state)
            .map_err(|error| format!("dispatch failed: {error}"))?;
        if state.unlocked {
            break;
        }
        // Enter は認証を試行する (文字数には数えない)。
        if state.pending_enter {
            state.pending_enter = false;
            if verify_token(&mut state) {
                unlock(&mut state, &qh, &mut queue)?;
                break;
            }
            state.dirty = true;
            // 認証失敗を状態ファイルへ反映する (typed はクリアされる)。
            write_state(&state_path(), "rejected", &state);
        }
        // Esc は入力をキャンセルする (文字数には数えない)。
        if state.pending_escape {
            state.pending_escape = false;
            state.status = "Cancelled".to_string();
            state.dirty = true;
            write_state(&state_path(), "cancelled", &state);
        }
        if state.dirty {
            state.dirty = false;
            render_and_commit(&mut state, &qh)?;
        }
    }
    let _ = tx.send(());
    write_state(&state_path(), "unlocked", &state);
    eprintln!("session unlocked by the recovery client");
    Ok(0)
}

/// `unlock_and_destroy` を送る (認証成功の合図)。
///
/// protocol上、unlock直後にexitするclientは **wl_display.sync** でserverが
/// requestを処理した事を確認してから切断する必要がある
/// (ext-session-lock-v1のunlock_and_destroy説明を参照)。flushだけだと、serverが
/// 切断を先に処理して「lockedのまま維持」になる。
fn unlock(
    state: &mut State,
    qh: &QueueHandle<State>,
    queue: &mut EventQueue<State>,
) -> Result<(), String> {
    let lock = state
        .lock
        .clone()
        .ok_or("session lock object disappeared before unlock")?;
    lock.unlock_and_destroy();
    queue
        .roundtrip(state)
        .map_err(|error| format!("unlock roundtrip failed: {error}"))?;
    state.unlocked = true;
    state.typed.clear();
    let _ = qh;
    Ok(())
}

/// timeoutまでイベントを待ち受ける (unlockしないスクリプト用)。
fn wait_for_timeout(queue: &mut EventQueue<State>, state: &mut State, deadline: Instant) {
    while Instant::now() < deadline {
        if queue.blocking_dispatch(state).is_err() {
            break;
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => match interface.as_str() {
                "wl_compositor" => {
                    if state.compositor.is_none() {
                        state.compositor =
                            Some(registry.bind::<wl_compositor::WlCompositor, (), Self>(
                                name,
                                version.min(6),
                                qh,
                                (),
                            ));
                    }
                }
                "wl_shm" => {
                    if state.shm.is_none() {
                        state.shm = Some(registry.bind::<wl_shm::WlShm, (), Self>(
                            name,
                            version.min(1),
                            qh,
                            (),
                        ));
                    }
                }
                "wl_output" => {
                    let output = registry.bind::<wl_output::WlOutput, (), Self>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    );
                    state.outputs.push(output);
                }
                "wl_seat" => {
                    // `wl_keyboard` は global ではない。`wl_seat.get_keyboard`
                    // 経由で取得するSeatから取り出す。
                    if state.seat.is_none() {
                        let seat = registry.bind::<wl_seat::WlSeat, (), Self>(
                            name,
                            version.min(5),
                            qh,
                            (),
                        );
                        if state.keyboard.is_none() {
                            state.keyboard = Some(seat.get_keyboard(qh, ()));
                        }
                        state.seat = Some(seat);
                    }
                }
                "ext_session_lock_manager_v1" => {
                    state.manager =
                        Some(registry.bind::<ExtSessionLockManagerV1, (), Self>(name, 1, qh, ()));
                }
                _ => {}
            },
            wl_registry::Event::GlobalRemove { .. } => {
                // global removalはsession recoveryのscope外。出力は残す
                // (lock surfaceはregistry上のoutput objectを参照し続ける)。
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _state: &mut Self,
        _seat: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // seat の capability は使わない (keyboardは `get_keyboard` で取得済み)。
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(
        state: &mut Self,
        _shm: &wl_shm::WlShm,
        event: wl_shm::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format {
            format: WEnum::Value(format),
        } = event
        {
            state.shm_formats.push(format);
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        _state: &mut Self,
        _output: &wl_output::WlOutput,
        _event: wl_output::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for State {
    fn event(
        _state: &mut Self,
        _compositor: &wl_compositor::WlCompositor,
        _event: wl_compositor::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _keyboard: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Keymap { format, fd, size } => {
                if format != WEnum::Value(wl_keyboard::KeymapFormat::XkbV1) {
                    return;
                }
                let context = Context::new(CONTEXT_NO_FLAGS);
                let Some(map) = read_keymap(fd, size) else {
                    eprintln!("recovery: failed to read the keymap");
                    return;
                };
                let Some(keymap) = Keymap::new_from_string(
                    &context,
                    map,
                    KEYMAP_FORMAT_TEXT_V1,
                    KEYMAP_COMPILE_NO_FLAGS,
                ) else {
                    eprintln!("recovery: failed to compile the received keymap");
                    return;
                };
                state.key_state = Some(XkbState::new(&keymap));
                state.keymap = Some(keymap);
                state.keymap_ready = true;
                // keymap を受け取ったことを状態ファイルへ反映する。
                // (keymap event は `locked` event より先に届く場合がある)
                let status = if state.locked { "locked" } else { "waiting" };
                write_state(&state_path(), status, state);
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                if key_state != WEnum::Value(wl_keyboard::KeyState::Pressed) {
                    // release は keymap state (修飾キーの保持) へ反映する。
                    // 文字数には数えない。
                    release_key(state, key);
                    return;
                }
                // 入力バッファへの反映は handle_key_event が一括で行う。
                if !handle_key_event(state, key) {
                    return;
                }
                // 入力の進捗 (typed=<実文字数>) と、直前に解釈したkeyの操作を
                // 状態ファイルへ反映する。目視確認スクリプトが進捗を表示し、
                // 実機では「Enter/Backspace が文字扱いされるか」をここから
                // 確認できるようにする。
                let status = if state.locked { "locked" } else { "waiting" };
                write_state(&state_path(), status, state);
                eprintln!(
                    "recovery: key code={} action={} typed={}",
                    key,
                    state.last_action,
                    state.typed.chars().count()
                );
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        _state: &mut Self,
        _surface: &wl_surface::WlSurface,
        _event: wl_surface::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for State {
    fn event(
        _state: &mut Self,
        _pool: &wl_shm_pool::WlShmPool,
        _event: wl_shm_pool::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        _state: &mut Self,
        _buffer: &wl_buffer::WlBuffer,
        _event: wl_buffer::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for State {
    fn event(
        _state: &mut Self,
        _callback: &wl_callback::WlCallback,
        _event: wl_callback::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockManagerV1, ()> for State {
    fn event(
        _state: &mut Self,
        _manager: &ExtSessionLockManagerV1,
        _event: ext_session_lock_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtSessionLockV1, ()> for State {
    fn event(
        state: &mut Self,
        _lock: &ExtSessionLockV1,
        event: ext_session_lock_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_session_lock_v1::Event::Locked => {
                state.locked = true;
            }
            ext_session_lock_v1::Event::Finished => {
                state.finished = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtSessionLockSurfaceV1, ()> for State {
    fn event(
        state: &mut Self,
        lock_surface: &ExtSessionLockSurfaceV1,
        event: ext_session_lock_surface_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let ext_session_lock_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } = event
        {
            let id = lock_surface.id();
            for surface in state.surfaces.iter_mut() {
                if surface.lock_surface.id() == id {
                    surface.pending_serial = Some(serial);
                    surface.size = (width, height);
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::io::{FromRawFd, IntoRawFd};

    /// SCM_RIGHTS で受け取ったfdは sender と同じ open file description を
    /// 共有するため、file offset も共有される。先に別のclientがkeymapを
    /// 読んでいた場合、seek しなければ **空** になる。
    #[test]
    fn keymap_fd_is_read_from_the_beginning_even_after_another_reader() {
        let content = "xkb_keymap {\n  xkb_keycodes \"minimal\" { };\n};\n";
        let path = std::env::temp_dir().join(format!(
            "nexus-recovery-keymap-{}-{}.xkb",
            std::process::id(),
            content.len()
        ));
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let size = content.len() as u32;

        // 1つ目を「別のclientが読んだ」状態にする (offset が末尾へ)。
        let first = file.try_clone().unwrap();
        let mut sink = String::new();
        let mut first = first;
        first.read_to_string(&mut sink).unwrap();
        assert_eq!(sink, content);

        // 共有された open file description なので offset は末尾のまま。
        let fd = unsafe { OwnedFd::from_raw_fd(file.into_raw_fd()) };
        let map = read_keymap(fd, size).expect("the keymap must be readable");
        assert_eq!(map, content);

        let _ = std::fs::remove_file(&path);
    }

    /// seek しない実装 (offset 共有を考慮しない) は空文字を返す。
    /// 回帰として、read_keymap が常に先頭から読むことを確認する。
    #[test]
    fn keymap_fd_read_returns_the_whole_content() {
        let content = "xkb_keymap { xkb_keycodes \"minimal\" { <ESC> = 9; }; };";
        let path = std::env::temp_dir().join(format!(
            "nexus-recovery-keymap-full-{}-{}.xkb",
            std::process::id(),
            content.len()
        ));
        std::fs::write(&path, content).unwrap();
        let file = std::fs::File::open(&path).unwrap();
        let fd = unsafe { OwnedFd::from_raw_fd(file.into_raw_fd()) };
        let map = read_keymap(fd, content.len() as u32).expect("the keymap must be readable");
        assert_eq!(map, content);
        let _ = std::fs::remove_file(&path);
    }

    /// 実際に必要なキーだけを持つ最小のkeymap。
    ///
    /// wl_keyboard の keycode (= evdev keycode + 8) に対応するキーを
    /// 4つだけ定義する。システム依存の xkb data を使わずに済む。
    const MINIMAL_KEYMAP: &str = r#"xkb_keymap {
    xkb_keycodes "minimal" {
        <ESC>  = 9;
        <BKSP> = 22;
        <RTRN> = 36;
        <KPE>  = 96;
        <AE01> = 38;
    };
    xkb_types "minimal" {
        virtual_modifiers NumLock;
        type "ONE_LEVEL" {
            modifiers = None;
            level_name[Level1] = "Any";
        };
    };
    xkb_compat "minimal" { };
    xkb_symbols "minimal" {
        key <ESC>  { [ Escape ] };
        key <BKSP> { [ BackSpace ] };
        key <RTRN> { [ Return ] };
        key <KPE>  { [ KP_Enter ] };
        key <AE01> { [ a ] };
    };
};"#;

    /// 最小のkeymap をセットした State を作る。
    fn state_with_minimal_keymap() -> State {
        let ctx = Context::new(CONTEXT_NO_FLAGS);
        let keymap = Keymap::new_from_string(
            &ctx,
            MINIMAL_KEYMAP.to_string(),
            KEYMAP_FORMAT_TEXT_V1,
            KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("the minimal keymap must compile");
        let mut state = State::new();
        state.key_state = Some(XkbState::new(&keymap));
        state.keymap = Some(keymap);
        state.keymap_ready = true;
        state
    }

    /// 実際の US keymap をセットした State を作る。
    ///
    /// 最小 keymap には大文字⇔小文字の変換がないため、修飾キー (Shift)
    /// の検証には US keymap を使う。
    fn state_with_us_keymap() -> State {
        let ctx = Context::new(CONTEXT_NO_FLAGS);
        let keymap =
            Keymap::new_from_names(&ctx, "", "pc105", "us", "", None, KEYMAP_COMPILE_NO_FLAGS)
                .expect("the us keymap must compile");
        let mut state = State::new();
        state.key_state = Some(XkbState::new(&keymap));
        state.keymap = Some(keymap);
        state.keymap_ready = true;
        state
    }

    /// `wl_keyboard` の keycode から **特殊キーが操作として解釈される** こと。
    ///
    /// `wl_keyboard.key` は **evdev keycode** (xkb keycode ではない)。
    /// client は protocol 規定どおり +8 して xkb keycode へ変換する。
    /// 変換し忘れると Backspace が `5` キー、Enter が `t` キーへ解決され、
    /// **文字として数えられる** (=all token が化ける)。
    ///
    /// 実際に使うkeymap を通して検証する。
    #[test]
    fn special_keycodes_resolve_to_actions_not_characters() {
        let mut state = state_with_minimal_keymap();

        // Enter (evdev KEY_ENTER=28)。
        assert_eq!(
            resolve_key(&mut state, 28),
            Some(KeyAction::Enter),
            "Enter must resolve to the Enter action"
        );
        // Backspace (evdev KEY_BACKSPACE=14)。
        assert_eq!(
            resolve_key(&mut state, 14),
            Some(KeyAction::Backspace),
            "Backspace must resolve to the Backspace action"
        );
        // Escape (evdev KEY_ESC=1)。
        assert_eq!(
            resolve_key(&mut state, 1),
            Some(KeyAction::Escape),
            "Escape must resolve to the Escape action"
        );
        // 通常の文字 (evdev KEY_A=30) は文字のまま。
        assert_eq!(
            resolve_key(&mut state, 30),
            Some(KeyAction::Char('a')),
            "a normal key must resolve to a character"
        );
        // テンキーの Enter (evdev KEY_KPENTER=88) も Enter として扱う
        // (Enter が効かない原因になる)。
        assert_eq!(
            resolve_key(&mut state, 88),
            Some(KeyAction::Enter),
            "keypad Enter must resolve to the Enter action"
        );
    }

    /// `wl_keyboard.key` は **evdev keycode** であること (protocol 規定)。
    ///
    /// ここを間違えると keymap の別のキーへ解決され、Enter/Backspace が
    /// 文字として数えられる (token も全部化ける)。
    /// evdev → xkb の +8 変換が正しく行われていることを、
    /// **実際の US keymap** で確認する。
    #[test]
    fn evdev_keycodes_are_offset_by_eight_to_xkb_keycodes() {
        let ctx = Context::new(CONTEXT_NO_FLAGS);
        let keymap =
            Keymap::new_from_names(&ctx, "", "pc105", "us", "", None, KEYMAP_COMPILE_NO_FLAGS)
                .expect("the us keymap must compile");
        let mut state = State::new();
        state.key_state = Some(XkbState::new(&keymap));
        state.keymap = Some(keymap);

        // Enter (evdev 28) が文字 `t` ではなく Enter へ解決される。
        assert_eq!(resolve_key(&mut state, 28), Some(KeyAction::Enter));
        // Backspace (evdev 14) が文字 `5` ではなく Backspace へ解決される。
        assert_eq!(resolve_key(&mut state, 14), Some(KeyAction::Backspace));
        // `d` (evdev 32) が文字 `o` ではなく `d` へ解決される。
        assert_eq!(resolve_key(&mut state, 32), Some(KeyAction::Char('d')));
        // `a` (evdev 30) が文字 `u` ではなく `a` へ解決される。
        assert_eq!(resolve_key(&mut state, 30), Some(KeyAction::Char('a')));
        // `s` (evdev 31) が文字 `i` ではなく `s` へ解決される。
        assert_eq!(resolve_key(&mut state, 31), Some(KeyAction::Char('s')));
    }

    /// **修飾キー (Shift 等) は文字として数えず、保持する** こと。
    ///
    /// Shift を press して release する度に keymap state を press/release
    /// すると、Shift+letter は小文字のままになる (大文字を入力できない)。
    /// token に大文字が含まれると認証できなくなるので、
    /// **press で保持 → release で離す** が必要。
    ///
    /// 実際に使う US keymap を通して検証する。
    #[test]
    fn modifier_keys_are_held_and_not_counted_as_characters() {
        let ctx = Context::new(CONTEXT_NO_FLAGS);
        let keymap =
            Keymap::new_from_names(&ctx, "", "pc105", "us", "", None, KEYMAP_COMPILE_NO_FLAGS)
                .expect("the us keymap must compile");
        let mut state = State::new();
        state.key_state = Some(XkbState::new(&keymap));
        state.keymap = Some(keymap);

        // Shift_L (evdev 42) は文字ではない (None が返る)。
        assert_eq!(resolve_key(&mut state, 42), None);
        // Shift を保持したまま `x` (evdev 45) を押す → 大文字 `X`。
        assert_eq!(resolve_key(&mut state, 45), Some(KeyAction::Char('X')));
        // Shift を離す (release event 相当)。
        release_key(&mut state, 42);
        // 離した後は小文字に戻る (Shift が押しっぱなしにならない)。
        assert_eq!(resolve_key(&mut state, 45), Some(KeyAction::Char('x')));
    }

    /// 修飾キーを含む文字列が、**入力されたとおり** バッファへ
    /// 積まれること。
    ///
    /// 実 token には大文字や記号が含まれる。修飾キーの保持が壊れると
    /// 大文字が小文字になり、token が一致しない。
    #[test]
    fn uppercase_characters_are_typed_correctly() {
        let mut state = state_with_us_keymap();

        // "AbC-1" を入力する。
        for (key, shift) in [
            (30u32, true), // A (Shift_L を押してから)
            (48, false),   // b
            (46, true),    // C
            (12, false),   // -
            (2, false),    // 1
        ] {
            if shift {
                assert_eq!(
                    resolve_key(&mut state, 42),
                    None,
                    "Shift must not be a character"
                );
            }
            let action = resolve_key(&mut state, key).expect("the key must resolve");
            apply_key_action(&mut state.typed, &action);
            if shift {
                release_key(&mut state, 42);
            }
        }
        assert_eq!(state.typed, "AbC-1");
    }

    /// `wl_keyboard` の Key event が **文字数に数えない** こと。
    ///
    /// これは key event → バッファ の経路全体を検証する (resolve_key だけを
    /// 見るテストと重複するが、event handler が别的実装に置き換わっても
    /// 回帰を検出できるようにする)。
    #[test]
    fn key_events_are_applied_as_actions() {
        let mut state = state_with_minimal_keymap();

        // 'a' を打つ → 1文字入る (evdev KEY_A=30)。
        assert!(handle_key_event(&mut state, 30));
        assert_eq!(state.typed, "a");
        assert_eq!(state.last_action, "char:a");
        assert_eq!(state.key_events, 1);

        // Backspace → 1文字消える (文字数は増えない)。evdev KEY_BACKSPACE=14。
        assert!(handle_key_event(&mut state, 14));
        assert_eq!(state.typed, "");
        assert_eq!(state.last_action, "backspace");
        assert_eq!(state.key_events, 2);

        // 'b' 'c' → 2文字。
        assert!(handle_key_event(&mut state, 30));
        assert!(handle_key_event(&mut state, 30));
        assert_eq!(state.typed.chars().count(), 2);

        // Enter → 文字数は変わらず、認証のトリガだけ立てる。evdev KEY_ENTER=28。
        assert!(handle_key_event(&mut state, 28));
        assert_eq!(state.typed.chars().count(), 2);
        assert_eq!(state.last_action, "enter");
        assert!(state.pending_enter);
        assert!(!state.pending_escape);

        // Esc → 文字数は変わらず、キャンセルだけ立てる。evdev KEY_ESC=1。
        assert!(handle_key_event(&mut state, 1));
        assert_eq!(state.typed.chars().count(), 2);
        assert_eq!(state.last_action, "escape");
        assert!(state.pending_escape);
    }

    /// Enter / Backspace / Esc は **文字として数えない**。
    ///
    /// 文字として積むと、入力文字数が嘘になる (typed= の値と画面のマスキング
    /// dot の数が合わなくなる) ので、操作として別立てで扱う。
    #[test]
    fn special_keys_are_not_counted_as_characters() {
        let mut typed = String::new();
        for ch in "abc".chars() {
            assert!(apply_key_action(&mut typed, &KeyAction::Char(ch)));
        }
        assert_eq!(typed, "abc");
        assert_eq!(typed.chars().count(), 3);

        // Enter / Escape はバッファを変えない (文字数が増えない)。
        assert!(!apply_key_action(&mut typed, &KeyAction::Enter));
        assert!(!apply_key_action(&mut typed, &KeyAction::Escape));
        assert_eq!(typed, "abc");
        assert_eq!(typed.chars().count(), 3);
    }

    /// Backspace は直前の1文字を **削除する**。
    ///
    /// 削除しない実装では typo を修正できず、入力文字数も合わなくなる。
    #[test]
    fn backspace_removes_the_last_character() {
        let mut typed = String::new();
        for ch in "abc".chars() {
            apply_key_action(&mut typed, &KeyAction::Char(ch));
        }
        assert!(apply_key_action(&mut typed, &KeyAction::Backspace));
        assert_eq!(typed, "ab");
        assert_eq!(typed.chars().count(), 2);

        // 続けて打てば「abd」になる (Backspace が削除しない実装では
        // 「abcd」のまま)。
        apply_key_action(&mut typed, &KeyAction::Char('d'));
        assert_eq!(typed, "abd");

        // 空バッファでの Backspace は何も変えない (panic しない)。
        let mut empty = String::new();
        assert!(!apply_key_action(&mut empty, &KeyAction::Backspace));
        assert!(empty.is_empty());
    }
}

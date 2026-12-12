//! テスト用の最小 IME (zwp_input_method_v2 クライアント)。
//!
//! オーバーレイIME連携 (プロセス内 text-input-v3 クライアント) の検証用。
//! コンポジタの input-method グローバルへ接続し、`activate` → `done` を受けたら
//! 確定文字列を commit する。fcitx5 等の実IMEの代わりに使う。
//!
//! `FAKE_IME_VIRTUAL_KEYBOARD=1` を指定すると、実IMEと同じ
//! `zwp_input_method_keyboard_grab_v2` → `zwp_virtual_keyboard_v1` の経路を
//! 再現する。control fileには1行のJSON objectを書き込み、`id`を増加させる。
//! 対応commandは `mode` (english/japanese), `virtual-a`, `virtual-release-a`,
//! `shift-a`, `virtual-a-burst`, `virtual-a-multiple-release`,
//! `virtual-a-repeat`, `virtual-a-fcitx-repeat`, `virtual-a-ime-consumed`,
//! `japanese-commit`, `virtual-type` (US layoutで文字列を入力), `virtual-keys`
//! (evdev keycode列を入力)。
//!
//! `virtual-type` / `virtual-keys` は **key event と同じ evdev keycode** を
//! `zwp_virtual_keyboard_v1.key` へ送る。compositor はそれをそのまま
//! `wl_keyboard.key` へ流す (evdev keycode のまま) ので、key を受け取る側の
//! client は protocol 規定どおり **+8** して xkb keycode へ変換しなければ
//! ならない。session-lock recovery の E2E (対話モードの token 入力) は
//! この経路を使う。
//!
//! 使い方:
//!   WAYLAND_DISPLAY=wayland-nexus-0 cargo run --example fake-ime
//!
//! 既定の確定文字列は `テスト`。`FAKE_IME_COMMIT` で変更できる。

use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Seek, SeekFrom, Write},
    os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{delegate_noop, Connection, Dispatch, QueueHandle};
use wayland_protocols_misc::{
    zwp_input_method_v2::client::{
        zwp_input_method_keyboard_grab_v2,
        zwp_input_method_manager_v2::ZwpInputMethodManagerV2,
        zwp_input_method_v2::{self, ZwpInputMethodV2},
    },
    zwp_virtual_keyboard_v1::client::{
        zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
        zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    },
};
use xkbcommon::xkb;

const DEFAULT_COMMIT: &str = "テスト";
const DEFAULT_JAPANESE_COMMIT: &str = "日";
const EVDEV_KEY_A: u32 = 30;
const EVDEV_KEY_SHIFT_L: u32 = 42;

/// US layout の英数字記号 → evdev keycode (+ Shift が必要ならtrue)。
///
/// `zwp_virtual_keyboard_v1.key` は evdev keycode を受け取る。実キーボードの
/// key event と同じ keycode を送ることで、受け取る client の keymap 解決
/// (evdev → xkb の +8 変換) をそのまま検証できる。
///
/// **evdev keycode はアルファベット順ではない。** Linux の
/// `input-event-codes.h` は QWERTY 配列順に並んでいる:
/// `KEY_Q=16, KEY_W=17, KEY_E=18, ... KEY_A=30, KEY_S=31, ...`。
/// アルファベット順 (A=30, B=31, ...) と平方米的すると別のキーへ送って
/// しまい、受け取った client は **別の文字** として解決する。
const US_LETTER_KEYS: [(char, u32); 26] = [
    ('a', 30),
    ('b', 48),
    ('c', 46),
    ('d', 32),
    ('e', 18),
    ('f', 33),
    ('g', 34),
    ('h', 35),
    ('i', 23),
    ('j', 36),
    ('k', 37),
    ('l', 38),
    ('m', 50),
    ('n', 49),
    ('o', 24),
    ('p', 25),
    ('q', 16),
    ('r', 19),
    ('s', 31),
    ('t', 20),
    ('u', 22),
    ('v', 47),
    ('w', 17),
    ('x', 45),
    ('y', 21),
    ('z', 44),
];

/// US layout の数字記号 → evdev keycode。
const US_SYMBOL_KEYS: [(char, u32); 21] = [
    ('1', 2),
    ('2', 3),
    ('3', 4),
    ('4', 5),
    ('5', 6),
    ('6', 7),
    ('7', 8),
    ('8', 9),
    ('9', 10),
    ('0', 11),
    ('-', 12),
    ('=', 13),
    ('[', 26),
    (']', 27),
    (';', 39),
    ('\'', 40),
    ('`', 41),
    ('\\', 43),
    (',', 51),
    ('.', 52),
    ('/', 53),
];

/// US layout の英数字記号 → evdev keycode (+ Shift が必要ならtrue)。
fn us_layout_key(ch: char) -> Option<(u32, bool)> {
    if ch == ' ' {
        return Some((57, false));
    }
    if let Some((_, key)) = US_SYMBOL_KEYS.iter().find(|(symbol, _)| *symbol == ch) {
        return Some((*key, false));
    }
    if let Some((_, key)) = US_LETTER_KEYS.iter().find(|(letter, _)| *letter == ch) {
        return Some((*key, false));
    }
    // 大文字は小文字と同じ keycode + Shift。
    let lower = ch.to_ascii_lowercase();
    if ch.is_ascii_uppercase() {
        if let Some((_, key)) = US_LETTER_KEYS.iter().find(|(letter, _)| *letter == lower) {
            return Some((*key, true));
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImeMode {
    English,
    Japanese,
}

impl ImeMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::English => "english",
            Self::Japanese => "japanese",
        }
    }
}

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
    /// input-method grabのkeymap eventを受け取ったか。
    grab_keymap_ready: bool,
    /// virtual keyboard managerへ接続したか。
    pending_virtual_manager: Option<ZwpVirtualKeyboardManagerV1>,
    /// virtual keyboard object。
    virtual_keyboard: Option<ZwpVirtualKeyboardV1>,
    /// keymap requestで渡すfdを、request送信後も保持する。
    virtual_keymap_file: Option<File>,
    /// virtual keymap requestを送信したか。
    virtual_keyboard_ready: bool,
    /// physical keyをvirtual keyとして返す現在のmode。
    mode: ImeMode,
    /// `done` 受領時に自動commitするか。
    auto_commit: bool,
    /// input-method grabで押下中なraw evdev keycode。
    grab_pressed_keys: HashSet<u32>,
    grab_key_presses: u32,
    grab_key_releases: u32,
    virtual_key_presses: u32,
    virtual_key_releases: u32,
    /// 送ったvirtual keyの観測列。
    virtual_keys: Vec<serde_json::Value>,
    /// control commandへ割り当てる単調増加protocol timestamp。
    virtual_time: u32,
    /// 確定文字列の観測列。
    commits: Vec<String>,
    /// control fileの最後のid。
    control_id: Option<u64>,
    /// control file path。
    control_path: Option<PathBuf>,
    /// 任意のJSON state path。
    state_path: Option<PathBuf>,
}

impl State {
    fn try_create(&mut self, qh: &QueueHandle<Self>) {
        if self.im.is_none() {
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

        if self.virtual_keyboard.is_none() {
            if let (Some(manager), Some(seat)) = (&self.pending_virtual_manager, &self.seat) {
                if std::env::var_os("FAKE_IME_VIRTUAL_KEYBOARD").is_none() {
                    return;
                }
                let virtual_keyboard = manager.create_virtual_keyboard(seat, qh, ());
                match create_virtual_keymap_file() {
                    Ok((file, size)) => {
                        virtual_keyboard.keymap(
                            wl_keyboard::KeymapFormat::XkbV1 as u32,
                            file.as_fd(),
                            size,
                        );
                        self.virtual_keymap_file = Some(file);
                        self.virtual_keyboard = Some(virtual_keyboard);
                        self.virtual_keyboard_ready = true;
                        self.events.push("virtual-keyboard-created".to_string());
                        eprintln!("fake-ime: virtual keyboard created");
                        self.write_state();
                    }
                    Err(error) => {
                        eprintln!("fake-ime: failed to create virtual keymap: {error}");
                    }
                }
            }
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
            "grabKeymapReady": self.grab_keymap_ready,
            "virtualKeyboardReady": self.virtual_keyboard_ready,
            "mode": self.mode.as_str(),
            "grabKeyPresses": self.grab_key_presses,
            "grabKeyReleases": self.grab_key_releases,
            "virtualKeyPresses": self.virtual_key_presses,
            "virtualKeyReleases": self.virtual_key_releases,
            "virtualKeys": self.virtual_keys,
            "commits": self.commits,
        });
        let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&value).unwrap_or_else(|_| b"{}".to_vec());
        if fs::write(&temporary, bytes).is_err() || fs::rename(&temporary, path).is_err() {
            let _ = fs::remove_file(&temporary);
        }
    }

    fn send_virtual_key(&mut self, key: u32, state: u32, time: u32) {
        let Some(virtual_keyboard) = self.virtual_keyboard.as_ref() else {
            return;
        };
        virtual_keyboard.key(time, key, state);
        if state == 1 {
            self.virtual_key_presses = self.virtual_key_presses.wrapping_add(1);
        } else {
            self.virtual_key_releases = self.virtual_key_releases.wrapping_add(1);
        }
        self.virtual_keys.push(serde_json::json!({
            "key": key,
            "state": state,
            "time": time,
        }));
    }

    /// control commandへ単調増加timestampを割り当てる。
    fn reserve_virtual_time(&mut self, span: u32) -> u32 {
        let now = now_millis();
        let base = now.max(self.virtual_time.saturating_add(1));
        self.virtual_time = base.saturating_add(span);
        base
    }

    fn send_virtual_sequence(&mut self, sequence: &[(u32, u32)]) {
        let base = self.reserve_virtual_time(sequence.len() as u32);
        for (index, (key, state)) in sequence.iter().enumerate() {
            self.send_virtual_key(*key, *state, base + index as u32);
        }
        self.write_state();
    }

    /// 明示timestamp付きvirtual key列を送る。
    ///
    /// 同じtimestampのrelease/pressは、実IMEのlogical input burstを再現する。
    fn send_virtual_sequence_at(&mut self, sequence: &[(u32, u32, u32)]) {
        for (key, state, timestamp) in sequence {
            self.send_virtual_key(*key, *state, *timestamp);
        }
        self.write_state();
    }

    fn commit_japanese(&mut self) {
        if !self.active || self.done_count == 0 {
            return;
        }
        let Some(im) = self.im.as_ref() else {
            return;
        };
        let text = std::env::var("FAKE_IME_JAPANESE_COMMIT")
            .unwrap_or_else(|_| DEFAULT_JAPANESE_COMMIT.to_string());
        let serial = self.done_count;
        eprintln!("fake-ime: japanese commit {text:?} (serial={serial})");
        im.commit_string(text.clone());
        im.commit(serial);
        self.commits.push(text.clone());
        self.events.push(format!("ime-commit:{text}:{serial}"));
        self.write_state();
    }

    fn handle_grab_key(&mut self, key: u32, state: wl_keyboard::KeyState, time: u32) {
        match state {
            wl_keyboard::KeyState::Pressed => {
                self.grab_key_presses = self.grab_key_presses.wrapping_add(1);
                let first_press = self.grab_pressed_keys.insert(key);
                self.events.push(format!("grab-key:press:{key}"));
                match self.mode {
                    ImeMode::English => self.send_virtual_key(key, 1, time),
                    ImeMode::Japanese if first_press => self.commit_japanese(),
                    ImeMode::Japanese => {}
                }
            }
            wl_keyboard::KeyState::Released => {
                self.grab_key_releases = self.grab_key_releases.wrapping_add(1);
                self.grab_pressed_keys.remove(&key);
                self.events.push(format!("grab-key:release:{key}"));
                if self.mode == ImeMode::English {
                    self.send_virtual_key(key, 0, time);
                }
            }
            _ => return,
        }
        self.write_state();
    }

    fn process_control(&mut self) {
        let Some(path) = self.control_path.as_ref() else {
            return;
        };
        let Ok(contents) = fs::read_to_string(path) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&contents) else {
            return;
        };
        let Some(id) = value.get("id").and_then(serde_json::Value::as_u64) else {
            return;
        };
        if self.control_id.is_some_and(|last| id <= last) {
            return;
        }
        self.control_id = Some(id);
        let command = value
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        self.events.push(format!("control:{command}:{id}"));
        match command {
            "mode" => {
                self.mode = match value.get("mode").and_then(serde_json::Value::as_str) {
                    Some("japanese") => ImeMode::Japanese,
                    _ => ImeMode::English,
                };
            }
            "virtual-a" => {
                self.send_virtual_sequence(&[(EVDEV_KEY_A, 1), (EVDEV_KEY_A, 0)]);
            }
            "virtual-release-a" => {
                self.send_virtual_sequence(&[(EVDEV_KEY_A, 0)]);
            }
            "virtual-a-burst" => {
                // Fcitx 5.1.23と同じlogical inputのrelease/press burst。
                // 最初のpressだけを有効pressとし、異なるtimestampの2つ目release
                // をfinal release、3つ目を余分なreleaseとして再現する。
                let base = self.reserve_virtual_time(3);
                self.send_virtual_sequence_at(&[
                    (EVDEV_KEY_A, 1, base),
                    (EVDEV_KEY_A, 0, base),
                    (EVDEV_KEY_A, 1, base),
                    (EVDEV_KEY_A, 0, base + 1),
                    (EVDEV_KEY_A, 0, base + 2),
                ]);
            }
            "virtual-a-multiple-release" => {
                let base = self.reserve_virtual_time(4);
                self.send_virtual_sequence_at(&[
                    (EVDEV_KEY_A, 1, base),
                    (EVDEV_KEY_A, 0, base + 1),
                    (EVDEV_KEY_A, 0, base + 2),
                    (EVDEV_KEY_A, 0, base + 3),
                ]);
            }
            "virtual-a-repeat" => {
                // timestampが進む別pressは通常repeatとして区別する。
                let base = self.reserve_virtual_time(4);
                self.send_virtual_sequence_at(&[
                    (EVDEV_KEY_A, 1, base),
                    (EVDEV_KEY_A, 1, base + 1),
                    (EVDEV_KEY_A, 1, base + 2),
                    (EVDEV_KEY_A, 0, base + 3),
                ]);
            }
            "virtual-a-fcitx-repeat" => {
                // Fcitx 5.1.23のauto-repeat実装をそのまま再現する。
                // 最初のpressのtimestampをrepeat tickが使い回し、
                // tick毎に release(t) -> press(t) の対を送り、最後に
                // 物理releaseを別timestampで送る。
                let base = self.reserve_virtual_time(2);
                let mut sequence = vec![(EVDEV_KEY_A, 1, base)];
                for _ in 0..3 {
                    sequence.push((EVDEV_KEY_A, 0, base));
                    sequence.push((EVDEV_KEY_A, 1, base));
                }
                sequence.push((EVDEV_KEY_A, 0, base + 1));
                self.send_virtual_sequence_at(&sequence);
            }
            "virtual-a-ime-consumed" => {
                // IMEがkeyを消費した経路 (日本語preedit中のrepeat)。
                // Fcitx 5.1.23はrepeat tickで releaseだけを送り、pressは
                // 送らない。このreleaseがapplicationへ漏らさないことを確認する。
                let base = self.reserve_virtual_time(3);
                self.send_virtual_sequence_at(&[
                    (EVDEV_KEY_A, 0, base),
                    (EVDEV_KEY_A, 0, base),
                    (EVDEV_KEY_A, 0, base),
                ]);
            }
            "shift-a" => {
                self.send_virtual_sequence(&[
                    (EVDEV_KEY_SHIFT_L, 1),
                    (EVDEV_KEY_A, 1),
                    (EVDEV_KEY_A, 0),
                    (EVDEV_KEY_SHIFT_L, 0),
                ]);
            }
            "japanese-commit" => self.commit_japanese(),
            "virtual-type" => {
                // US layoutで文字列を入力する (key eventと同じevdev keycode)。
                let text = value
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let mut sequence: Vec<(u32, u32)> = Vec::new();
                let mut supported = true;
                for ch in text.chars() {
                    match us_layout_key(ch) {
                        Some((key, shift)) => {
                            if shift {
                                sequence.push((EVDEV_KEY_SHIFT_L, 1));
                            }
                            sequence.push((key, 1));
                            sequence.push((key, 0));
                            if shift {
                                sequence.push((EVDEV_KEY_SHIFT_L, 0));
                            }
                        }
                        None => {
                            supported = false;
                            break;
                        }
                    }
                }
                if supported {
                    self.send_virtual_sequence(&sequence);
                } else {
                    eprintln!("fake-ime: virtual-type got an unsupported character");
                    self.events.push("virtual-type-unsupported".to_string());
                }
            }
            "virtual-keys" => {
                // evdev keycode列をそのまま入力する (Enter / Backspace 等の
                // 特殊キーも含む)。
                let keys: Vec<u32> = value
                    .get("keys")
                    .and_then(serde_json::Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(serde_json::Value::as_u64)
                            .map(|key| key as u32)
                            .collect()
                    })
                    .unwrap_or_default();
                let mut sequence: Vec<(u32, u32)> = Vec::new();
                for key in keys {
                    sequence.push((key, 1));
                    sequence.push((key, 0));
                }
                self.send_virtual_sequence(&sequence);
            }
            _ => {}
        }
        self.write_state();
    }
}

/// Build a deterministic US keymap and expose it through a seekable memfd.
///
/// The virtual-keyboard protocol expects an XKB text keymap whose final byte
/// is NUL. Keeping the file open also keeps the descriptor valid until the
/// Wayland connection has flushed the request.
fn create_virtual_keymap_file() -> std::io::Result<(File, u32)> {
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let keymap = xkb::Keymap::new_from_names(
        &context,
        "",
        "pc105",
        "us",
        "",
        None,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )
    .ok_or_else(|| std::io::Error::other("failed to compile test XKB keymap"))?;
    let mut bytes = keymap
        .get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)
        .into_bytes();
    bytes.push(0);

    let fd = unsafe { libc::memfd_create(c"nexus-fake-ime-keymap".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut file = unsafe { File::from(OwnedFd::from_raw_fd(fd)) };
    file.write_all(&bytes)?;
    file.seek(SeekFrom::Start(0))?;
    Ok((file, bytes.len() as u32))
}

fn now_millis() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u32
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
                "zwp_virtual_keyboard_manager_v1" => {
                    state.pending_virtual_manager =
                        Some(registry.bind::<ZwpVirtualKeyboardManagerV1, _, _>(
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
                if state.active && !state.sent && state.auto_commit {
                    let text = std::env::var("FAKE_IME_COMMIT")
                        .unwrap_or_else(|_| DEFAULT_COMMIT.to_string());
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

impl Dispatch<zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2,
        event: zwp_input_method_keyboard_grab_v2::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_input_method_keyboard_grab_v2::Event::Keymap { .. } => {
                state.grab_keymap_ready = true;
                state.events.push("grab-keymap".to_string());
                state.write_state();
            }
            zwp_input_method_keyboard_grab_v2::Event::Key {
                key,
                state: key_state,
                time,
                ..
            } => {
                let key_state = match key_state {
                    wayland_client::WEnum::Value(value) => value,
                    wayland_client::WEnum::Unknown(_) => return,
                };
                state.handle_grab_key(key, key_state, time);
            }
            zwp_input_method_keyboard_grab_v2::Event::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                state.events.push(format!(
                    "grab-modifiers:{mods_depressed}:{mods_latched}:{mods_locked}:{group}"
                ));
                state.write_state();
            }
            zwp_input_method_keyboard_grab_v2::Event::RepeatInfo { rate, delay } => {
                state.events.push(format!("grab-repeat:{rate}:{delay}"));
                state.write_state();
            }
            _ => {}
        }
    }
}

delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ignore wl_keyboard::WlKeyboard);
delegate_noop!(State: ignore ZwpInputMethodManagerV2);
delegate_noop!(State: ignore ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ignore ZwpVirtualKeyboardV1);

fn main() {
    let conn = Connection::connect_to_env().expect("connect to compositor");
    let mut queue = conn.new_event_queue::<State>();
    let qh = queue.handle();
    let display = conn.display();
    display.get_registry(&qh, ());
    let virtual_keyboard_enabled = std::env::var_os("FAKE_IME_VIRTUAL_KEYBOARD").is_some();
    let auto_commit = std::env::var("FAKE_IME_AUTO_COMMIT")
        .map(|value| value != "0")
        .unwrap_or(true);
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
        grab_keymap_ready: false,
        pending_virtual_manager: None,
        virtual_keyboard: None,
        virtual_keymap_file: None,
        virtual_keyboard_ready: false,
        mode: ImeMode::English,
        auto_commit,
        grab_pressed_keys: HashSet::new(),
        grab_key_presses: 0,
        grab_key_releases: 0,
        virtual_key_presses: 0,
        virtual_key_releases: 0,
        virtual_keys: Vec::new(),
        virtual_time: 0,
        commits: Vec::new(),
        control_id: None,
        control_path: std::env::var_os("FAKE_IME_CONTROL").map(PathBuf::from),
        state_path: std::env::var_os("FAKE_IME_STATE").map(PathBuf::from),
    };
    if virtual_keyboard_enabled {
        eprintln!("fake-ime: virtual keyboard mode enabled");
    }
    state.write_state();
    eprintln!("fake-ime: ready");

    let queue_fd = queue.as_fd().as_raw_fd();
    loop {
        let mut pollfd = libc::pollfd {
            fd: queue_fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pollfd, 1, 50) } > 0;
        if ready {
            queue
                .blocking_dispatch(&mut state)
                .expect("dispatch fake-ime events");
        } else {
            queue
                .dispatch_pending(&mut state)
                .expect("dispatch pending fake-ime events");
        }

        state.process_control();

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
        conn.flush().expect("flush fake-ime requests");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// US layout の keycode が **実際の evdev keycode** であること。
    ///
    /// evdev keycode はアルファベット順 **ではなく** QWERTY 配列順
    /// (`input-event-codes.h`: KEY_Q=16, KEY_W=17, KEY_E=18, ...,
    /// KEY_A=30, KEY_S=31, ...) である。ここを混同すると別のキーを
    /// 送ってしまい、受け取った client は別の文字として解決する。
    #[test]
    fn us_layout_keycodes_match_linux_evdev_codes() {
        // QWERTY 順の evdev keycode (Linux input-event-codes.h)。
        let expected = [
            ('a', 30),
            ('b', 48),
            ('c', 46),
            ('d', 32),
            ('e', 18),
            ('f', 33),
            ('g', 34),
            ('h', 35),
            ('i', 23),
            ('j', 36),
            ('k', 37),
            ('l', 38),
            ('m', 50),
            ('n', 49),
            ('o', 24),
            ('p', 25),
            ('q', 16),
            ('r', 19),
            ('s', 31),
            ('t', 20),
            ('u', 22),
            ('v', 47),
            ('w', 17),
            ('x', 45),
            ('y', 21),
            ('z', 44),
        ];
        for (letter, keycode) in expected {
            assert_eq!(
                us_layout_key(letter),
                Some((keycode, false)),
                "lowercase {letter} must use evdev keycode {keycode}"
            );
            assert_eq!(
                us_layout_key(letter.to_ascii_uppercase()),
                Some((keycode, true)),
                "uppercase {} must use evdev keycode {keycode} + shift",
                letter.to_ascii_uppercase()
            );
        }
        // 記号・数字。
        assert_eq!(us_layout_key(' '), Some((57, false)));
        assert_eq!(us_layout_key('-'), Some((12, false)));
        assert_eq!(us_layout_key('0'), Some((11, false)));
        assert_eq!(us_layout_key('1'), Some((2, false)));
        assert_eq!(us_layout_key('9'), Some((10, false)));
        assert_eq!(us_layout_key('/'), Some((53, false)));
        assert_eq!(us_layout_key('\\'), Some((43, false)));
        // 非対応文字は None (黙って別のキーを送らない)。
        assert_eq!(us_layout_key('あ'), None);
        assert_eq!(us_layout_key('!'), None);
    }

    /// `us_layout_key` が返した evdev keycode が、**受け取る側の client が
    /// 解釈する文字と一致する** こと (round trip)。
    ///
    /// 受け取る client は protocol 規定どおり evdev keycode に **+8** して
    /// xkb keycode へ変換し、keymap 其它の修飾キー状態から keysym を解く。
    /// ここに **evdev → xkb の +8** と **Shift の保持** の両方が要る。
    #[test]
    fn typed_characters_round_trip_through_the_xkb_keymap() {
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let keymap = xkb::Keymap::new_from_names(
            &context,
            "",
            "pc105",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .expect("the us keymap must compile");
        let mut state = xkb::State::new(&keymap);
        let shift = xkb::Keycode::new(EVDEV_KEY_SHIFT_L + 8);

        for ch in "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-".chars() {
            let (evdev, needs_shift) = us_layout_key(ch).expect("the character must be supported");
            if needs_shift {
                state.update_key(shift, xkb::KeyDirection::Down);
            }
            let keycode = xkb::Keycode::new(evdev + 8);
            state.update_key(keycode, xkb::KeyDirection::Down);
            let sym = state.key_get_one_sym(keycode);
            state.update_key(keycode, xkb::KeyDirection::Up);
            if needs_shift {
                state.update_key(shift, xkb::KeyDirection::Up);
            }
            let codepoint = xkb::keysym_to_utf32(sym);
            assert_eq!(
                char::from_u32(codepoint),
                Some(ch),
                "the client must resolve evdev keycode {evdev} back to {ch:?}"
            );
        }
    }
}

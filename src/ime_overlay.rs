//! オーバーレイ用のプロセス内 `zwp_text_input_v3` クライアント。
//!
//! 内蔵オーバーレイ (Blitz) は Wayland クライアントではないため、
//! 外部IME (fcitx5/ibus) の変換結果を通常の text-input 経路では受け取れない
//! (compositor は commit_string を「フォーカス中の text-input リソース」へ
//! 直接転送するだけで、そのリソースが無いと破棄される)。
//!
//! そこで compositor 自身が socketpair + `wayland-client` で自分に接続し、
//! 本物の `zwp_text_input_v3` クライアントとして振る舞う。オーバーレイの
//! `<input>` がフォーカスされたら `enable` + `set_cursor_rectangle` を送り、
//! IME からの `commit_string` / `preedit_string` を受信して
//! `UiEngine::handle_ime` へ渡す。
//!
//! 詳細とスコープは `docs/ime.md` を参照。

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;

use wayland_client::protocol::{
    wl_compositor::WlCompositor, wl_registry, wl_seat::WlSeat, wl_surface::WlSurface,
};
use wayland_client::{delegate_noop, Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3,
    zwp_text_input_v3::ZwpTextInputV3,
};

use crate::ui::UiImeEvent;

/// オーバーレイのIMEクライアント。`NexusState` が1つ保持する。
pub struct ImeOverlay {
    conn: Connection,
    queue: EventQueue<ImeState>,
    state: ImeState,
}

/// クライアント接続の内部状態 (Dispatch の受け先)。
#[derive(Default)]
struct ImeState {
    globals: HashMap<u32, (String, u32)>,
    by_name: HashMap<String, (u32, u32)>,
    registry: Option<wl_registry::WlRegistry>,
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    text_input_manager: Option<ZwpTextInputManagerV3>,
    text_input: Option<ZwpTextInputV3>,
    surface: Option<WlSurface>,
    /// オーバーレイの入力欄がフォーカス中か (enable を送るべきか)。
    want_active: bool,
    /// enable を送信済みか。
    enabled: bool,
    /// 直近のカーソル矩形 (logical px)。
    cursor_rect: Option<(i32, i32, i32, i32)>,
    /// 最後に IME へ送ったカーソル矩形。同じ矩形の再送は IME が
    /// preedit を再送出してループするため抑止する。
    last_cursor: Option<(i32, i32, i32, i32)>,
    /// 直近の入力欄の内容 (surrounding text 用)。
    /// `(text, cursor_bytes, anchor_bytes)`。
    surrounding: Option<(String, usize, usize)>,
    /// 最後に IME へ送った周辺テキスト (同一なら再送しない)。
    last_surrounding: Option<(String, usize, usize)>,
    /// IME が変換中 (preedit 表示中) か。変換中は周辺テキストを送らない。
    composing: bool,
    /// 適用待ちの IME イベント。
    events: Vec<UiImeEvent>,
    /// `commit` 前の受信バッファ (`done` で確定するまで保持)。
    pending: PendingInput,
}

/// text-input-v3 の commit 前イベントを集約し、`done` で確定する純粋な状態機械。
///
/// preedit / commit / delete_surrounding を `done` まで保持し、
/// 確定時に意味順 (delete → preedit → commit) の [`UiImeEvent`] 列へ変換する。
#[derive(Default, Debug)]
struct PendingInput {
    preedit: Option<(String, Option<(usize, usize)>)>,
    commit: Option<String>,
    delete: Option<(usize, usize)>,
}

impl PendingInput {
    fn set_preedit(&mut self, text: String, cursor: Option<(usize, usize)>) {
        self.preedit = Some((text, cursor));
    }

    fn set_commit(&mut self, text: String) {
        self.commit = Some(text);
    }

    fn set_delete(&mut self, before: usize, after: usize) {
        self.delete = Some((before, after));
    }

    /// `done` で確定する。返り値は (イベント列, 変換中フラグの更新)。
    /// 変換中フラグは `None` なら据え置き。
    fn take_done(&mut self) -> (Vec<UiImeEvent>, Option<bool>) {
        let mut events = Vec::new();
        if let Some((before, after)) = self.delete.take() {
            events.push(UiImeEvent::DeleteSurrounding { before, after });
        }
        let mut composing = None;
        if let Some((text, cursor)) = self.preedit.take() {
            composing = Some(!text.is_empty());
            events.push(UiImeEvent::Preedit { text, cursor });
        }
        if let Some(text) = self.commit.take() {
            // commit は preedit より後。変換終了として扱う。
            composing = Some(false);
            events.push(UiImeEvent::Commit(text));
        }
        (events, composing)
    }
}

impl ImeOverlay {
    /// 与えられたクライアント側ソケットで接続し、`wl_registry` を取得する。
    pub fn new(client_stream: UnixStream) -> Option<Self> {
        let conn = Connection::from_socket(client_stream).ok()?;
        let queue = conn.new_event_queue::<ImeState>();
        let mut me = Self {
            conn,
            queue,
            state: ImeState::default(),
        };
        let display = me.conn.display();
        let qh = me.queue.handle();
        me.state.registry = Some(display.get_registry(&qh, ()));
        let _ = me.conn.flush();
        Some(me)
    }

    /// ソケットから受信可能なイベントを処理し、適用すべき IME イベントを返す。
    ///
    /// メインループの毎周から非ブロッキングに呼ぶ。
    pub fn pump(&mut self) -> Vec<UiImeEvent> {
        if let Err(e) = self.conn.flush() {
            tracing::debug!("overlay IME flush: {e:?}");
        }
        if let Some(guard) = self.conn.prepare_read() {
            let fd = guard.connection_fd();
            let mut pfd = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = unsafe { libc::poll(&mut pfd, 1, 0) } > 0;
            if ready {
                if let Err(e) = guard.read() {
                    tracing::debug!("overlay IME read: {e:?}");
                }
            } else {
                drop(guard);
            }
        }
        if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
            tracing::debug!("overlay IME dispatch: {e:?}");
        }
        self.bind_globals();
        std::mem::take(&mut self.state.events)
    }

    /// グローバルが揃っていれば compositor / text-input を bind して surface を作る。
    fn bind_globals(&mut self) {
        let qh = self.queue.handle();
        if self.state.compositor.is_none() {
            if let Some(&(name, ver)) = self.state.by_name.get("wl_compositor") {
                if let Some(reg) = self.state.registry.clone() {
                    let c = reg.bind::<WlCompositor, _, _>(name, ver.min(4), &qh, ());
                    self.state.compositor = Some(c);
                }
            }
        }
        if self.state.seat.is_none() {
            if let Some(&(name, ver)) = self.state.by_name.get("wl_seat") {
                if let Some(reg) = self.state.registry.clone() {
                    let s = reg.bind::<WlSeat, _, _>(name, ver.min(5), &qh, ());
                    self.state.seat = Some(s);
                }
            }
        }
        if self.state.text_input_manager.is_none() {
            if let Some(&(name, ver)) = self.state.by_name.get("zwp_text_input_manager_v3") {
                if let Some(reg) = self.state.registry.clone() {
                    let m = reg.bind::<ZwpTextInputManagerV3, _, _>(name, ver.min(1), &qh, ());
                    self.state.text_input_manager = Some(m);
                }
            }
        }
        if self.state.text_input.is_none() {
            if let (Some(comp), Some(seat), Some(mgr)) = (
                self.state.compositor.as_ref(),
                self.state.seat.as_ref(),
                self.state.text_input_manager.as_ref(),
            ) {
                let surface = comp.create_surface(&qh, ());
                let ti = mgr.get_text_input(seat, &qh, ());
                tracing::info!("overlay IME: text-input client ready");
                self.state.surface = Some(surface);
                self.state.text_input = Some(ti);
                // bind 前に有効化要求が来ていたら反映する。
                if self.state.want_active {
                    self.send_enable();
                }
            }
        }
    }

    /// オーバーレイ入力欄のフォーカス状態を反映する。
    ///
    /// `rect` は CSS px のカーソル矩形 `(x, y, w, h)`、
    /// `text` は周辺テキスト `(text, cursor_bytes, anchor_bytes)`。
    pub fn set_active(
        &mut self,
        active: bool,
        rect: Option<(f32, f32, f32, f32)>,
        text: Option<(String, usize, usize)>,
    ) {
        self.state.cursor_rect = rect.map(round_rect);
        self.state.surrounding = text;
        if self.state.want_active == active && self.state.enabled == active {
            // 同じ状態の再通知。`enable` を再送すると変換がリセットされるため、
            // カーソル/周辺テキストだけ更新する。
            if active {
                self.commit_cursor();
                self.commit_surrounding();
            }
            return;
        }
        self.state.want_active = active;
        if self.state.text_input.is_none() {
            return;
        }
        if active {
            self.send_enable();
        } else {
            self.send_disable();
        }
    }

    /// カーソル矩形だけ更新する (有効中は set_cursor_rectangle を再送)。
    pub fn update_cursor(&mut self, rect: Option<(f32, f32, f32, f32)>) {
        self.state.cursor_rect = rect.map(round_rect);
        self.commit_cursor();
    }

    /// 周辺テキストだけ更新する (有効中・未変換中のみ、変化時のみ再送)。
    pub fn update_surrounding(&mut self, text: Option<(String, usize, usize)>) {
        self.state.surrounding = text;
        self.commit_surrounding();
    }

    fn commit_cursor(&mut self) {
        if !self.state.enabled {
            return;
        }
        // 同じ矩形を再送すると fcitx が preedit を再送出して
        // ループするため、変化したときだけ送る。
        if self.state.last_cursor == self.state.cursor_rect {
            return;
        }
        let Some(ti) = self.state.text_input.clone() else {
            return;
        };
        if let Some((x, y, w, h)) = self.state.cursor_rect {
            ti.set_cursor_rectangle(x, y, w, h);
        }
        self.state.last_cursor = self.state.cursor_rect;
        ti.commit();
        let _ = self.conn.flush();
    }

    fn commit_surrounding(&mut self) {
        if !self.state.enabled || self.state.composing {
            return;
        }
        if self.state.last_surrounding == self.state.surrounding {
            return;
        }
        let Some(ti) = self.state.text_input.clone() else {
            return;
        };
        if let Some((text, cursor, anchor)) = self.state.surrounding.clone() {
            ti.set_surrounding_text(text, cursor as i32, anchor as i32);
            ti.commit();
            let _ = self.conn.flush();
        }
        self.state.last_surrounding = self.state.surrounding.clone();
    }

    fn send_enable(&mut self) {
        let Some(ti) = self.state.text_input.clone() else {
            return;
        };
        ti.enable();
        if let Some((x, y, w, h)) = self.state.cursor_rect {
            ti.set_cursor_rectangle(x, y, w, h);
        }
        if let Some((text, cursor, anchor)) = self.state.surrounding.clone() {
            ti.set_surrounding_text(text, cursor as i32, anchor as i32);
        }
        ti.commit();
        self.state.enabled = true;
        self.state.composing = false;
        self.state.last_cursor = self.state.cursor_rect;
        self.state.last_surrounding = self.state.surrounding.clone();
        self.state.events.push(UiImeEvent::Enabled);
        let _ = self.conn.flush();
    }

    fn send_disable(&mut self) {
        let Some(ti) = self.state.text_input.clone() else {
            return;
        };
        ti.disable();
        ti.commit();
        self.state.enabled = false;
        self.state.composing = false;
        // 次回の enable で同じ値を送り直せるようにする。
        self.state.last_cursor = None;
        self.state.last_surrounding = None;
        self.state.events.push(UiImeEvent::Disabled);
        let _ = self.conn.flush();
    }
}

/// カーソル矩形の丸め (`f32` CSS px → `i32`)。
fn round_rect((x, y, w, h): (f32, f32, f32, f32)) -> (i32, i32, i32, i32) {
    (
        x.round() as i32,
        y.round() as i32,
        w.round() as i32,
        h.round() as i32,
    )
}

impl Dispatch<wl_registry::WlRegistry, ()> for ImeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } => {
                state.by_name.insert(interface.clone(), (name, version));
                state.globals.insert(name, (interface, version));
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some((iface, _)) = state.globals.remove(&name) {
                    state.by_name.remove(&iface);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for ImeState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        use zwp_text_input_v3::Event;
        tracing::debug!("overlay IME: event {event:?}");
        match event {
            Event::Enter { .. } => {
                // IME が後から接続した場合に備えて有効化し直す。
                if state.want_active && !state.enabled {
                    state.events.push(UiImeEvent::Enabled);
                }
            }
            Event::Leave { .. } => {}
            Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                let cursor = if cursor_begin >= 0 && cursor_end >= 0 {
                    Some((cursor_begin as usize, cursor_end as usize))
                } else {
                    None
                };
                state.pending.set_preedit(text.unwrap_or_default(), cursor);
            }
            Event::CommitString { text } => {
                state.pending.set_commit(text.unwrap_or_default());
            }
            Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                state
                    .pending
                    .set_delete(before_length as usize, after_length as usize);
            }
            Event::Done { .. } => {
                let (events, composing) = state.pending.take_done();
                if let Some(composing) = composing {
                    // 空 preedit は変換終了とみなす (周辺テキスト送信を再開する)。
                    state.composing = composing;
                }
                state.events.extend(events);
            }
            _ => {}
        }
    }
}

delegate_noop!(ImeState: ignore WlCompositor);
delegate_noop!(ImeState: ignore WlSurface);
delegate_noop!(ImeState: ignore WlSeat);
delegate_noop!(ImeState: ignore ZwpTextInputManagerV3);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_then_done_sets_composing() {
        let mut p = PendingInput::default();
        p.set_preedit("にほんご".into(), Some((3, 3)));
        let (events, composing) = p.take_done();
        assert_eq!(
            events,
            vec![UiImeEvent::Preedit {
                text: "にほんご".into(),
                cursor: Some((3, 3)),
            }]
        );
        assert_eq!(composing, Some(true));
        // 確定後は空
        let (events, composing) = p.take_done();
        assert!(events.is_empty());
        assert_eq!(composing, None);
    }

    #[test]
    fn commit_clears_composing() {
        let mut p = PendingInput::default();
        p.set_preedit("ほん".into(), None);
        p.set_commit("本".into());
        let (events, composing) = p.take_done();
        assert_eq!(
            events,
            vec![
                UiImeEvent::Preedit {
                    text: "ほん".into(),
                    cursor: None
                },
                UiImeEvent::Commit("本".into()),
            ]
        );
        assert_eq!(composing, Some(false), "commit ends composition");
    }

    #[test]
    fn empty_preedit_ends_composition() {
        let mut p = PendingInput::default();
        p.set_preedit(String::new(), None);
        let (events, composing) = p.take_done();
        assert_eq!(
            events,
            vec![UiImeEvent::Preedit {
                text: String::new(),
                cursor: None
            }]
        );
        assert_eq!(composing, Some(false));
    }

    #[test]
    fn delete_surrounding_precedes_preedit() {
        let mut p = PendingInput::default();
        p.set_delete(2, 1);
        p.set_preedit("あ".into(), None);
        let (events, _) = p.take_done();
        assert_eq!(
            events,
            vec![
                UiImeEvent::DeleteSurrounding {
                    before: 2,
                    after: 1
                },
                UiImeEvent::Preedit {
                    text: "あ".into(),
                    cursor: None
                },
            ]
        );
    }
}

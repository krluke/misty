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

use std::collections::{HashMap, VecDeque};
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

use crate::ui::scene::UiImeTarget;
use crate::ui::UiImeEvent;

/// オーバーレイのIMEクライアント。`MistyState` が1つ保持する。
pub struct ImeOverlay {
    conn: Connection,
    queue: EventQueue<ImeState>,
    state: ImeState,
}

/// `/api/state` へ公開するoverlay IME clientの診断状態。
#[derive(Debug, Clone)]
pub(crate) struct ImeOverlayDebug {
    pub(crate) want_active: bool,
    pub(crate) entered: bool,
    pub(crate) enabled: bool,
    pub(crate) composing: bool,
    pub(crate) commit_serial: u32,
    pub(crate) target: Option<UiImeTarget>,
    pub(crate) session_target: Option<UiImeTarget>,
    pub(crate) pending_target: Option<UiImeTarget>,
}

/// 受信時のfocus targetを保持したIME event。
///
/// 配送時に現在targetで再taggingしない。focus切替後に届いた古いeventも
/// 元のtargetのままdropできるようにする。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaggedUiImeEvent {
    pub(crate) target: UiImeTarget,
    pub(crate) event: UiImeEvent,
}

/// text-input commit requestのserialと、そのrequest時点で有効だったtarget。
///
/// `done.serial`は「clientが発行したcommit request数」を表す。serialをtarget
/// epochへ対応させることで、focus切替後に届いた古いtransactionを新しいsceneへ
///誤って適用しない。
#[derive(Debug, Clone)]
struct CommitEpoch {
    serial: u32,
    target: Option<UiImeTarget>,
}

/// 保持するcommit epoch履歴の上限。
///
/// 履歴外serialはunknownとしてpayload自体は評価する。既知epochだけpast
/// targetとの照合に使うため、履歴を永久保存する必要はない。
const COMMIT_EPOCH_HISTORY: usize = 256;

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
    /// server から text-input `enter` を受け取り、request送信可能か。
    ///
    /// text-input-v3は `leave` 後のrequestを無視し、次の `enter` まで
    /// 状態を更新してはいけない。内部clientは実際のserver focusを追跡する。
    entered: bool,
    /// 次の `enter` / target設定後に enable を再送する必要があるか。
    needs_enable: bool,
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
    /// 現在のoverlay IME target。
    target: Option<UiImeTarget>,
    /// 現在のIME sessionが確立したtarget。
    ///
    /// focus target切替直後は旧sessionを保持する。unknown serialのpayloadを
    /// 新しいtargetへ誤って関連付けず、既知commit epochで新sessionが確立する
    /// まで古いtargetとしてdropできるようにする。
    session_target: Option<UiImeTarget>,
    /// 適用待ちの IME イベント。受信時のtargetを保持する。
    events: Vec<TaggedUiImeEvent>,
    /// `commit` 前の受信バッファ (`done` で確定するまで保持)。
    pending: PendingInput,
    /// 発行済みcommit requestのserial。
    commit_serial: u32,
    /// serialごとのtarget epoch。
    commit_epochs: VecDeque<CommitEpoch>,
}

/// text-input-v3 の commit 前イベントを集約し、`done` で確定する純粋な状態機械。
///
/// preedit / commit / delete_surrounding を `done` まで保持し、確定時に
/// protocol指定順 (既存preedit clear → delete → commit → 新preedit) の
/// [`UiImeEvent`] 列へ変換する。
#[derive(Default, Debug)]
struct PendingInput {
    preedit: Option<(String, Option<(usize, usize)>)>,
    commit: Option<String>,
    delete: Option<(usize, usize)>,
    /// このpartial transactionを受け取ったtarget。
    receipt_target: Option<UiImeTarget>,
}

impl PendingInput {
    /// 新しいtargetのpartial transactionを開始する。
    ///
    /// targetが変わった場合は古いpartial payloadを捨てる。
    fn begin_target(&mut self, target: UiImeTarget) {
        if self.receipt_target != Some(target) {
            self.preedit = None;
            self.commit = None;
            self.delete = None;
            self.receipt_target = Some(target);
        }
    }

    fn reset(&mut self) {
        self.preedit = None;
        self.commit = None;
        self.delete = None;
        self.receipt_target = None;
    }

    fn set_preedit(&mut self, text: String, cursor: Option<(usize, usize)>) {
        self.preedit = Some((text, cursor));
    }

    fn set_commit(&mut self, text: String) {
        self.commit = Some(text);
    }

    fn set_delete(&mut self, before: usize, after: usize) {
        self.delete = Some((before, after));
    }

    /// `done` で確定する。返り値は (イベント列, 最終的な変換中フラグ)。
    ///
    /// text-input-v3のdone順序は「既存preeditをcursorへ戻す → surrounding
    /// textを削除 → commitを挿入 → 新しいpreeditを挿入」である。旧preeditを
    /// 先にclearしないままcommitすると、変換文字と確定文字が混在する。
    fn take_done(&mut self, was_composing: bool) -> (Vec<UiImeEvent>, bool) {
        let mut events = Vec::new();
        let new_preedit = self.preedit.take();

        if was_composing {
            // 旧preeditを確定textへ置換する前に、 composing textをundoして
            // cursor位置を戻す。
            events.push(UiImeEvent::Preedit {
                text: String::new(),
                cursor: None,
            });
        }
        if let Some((before, after)) = self.delete.take() {
            events.push(UiImeEvent::DeleteSurrounding { before, after });
        }
        if let Some(text) = self.commit.take() {
            events.push(UiImeEvent::Commit(text));
        }
        // 最終stateが新しいpreeditを持つ場合だけ composing とする。commitが
        // 同じtransactionに含まれていても、後続のnew preeditがあれば継続する。
        let composing = new_preedit
            .as_ref()
            .is_some_and(|(text, _)| !text.is_empty());
        if let Some((text, cursor)) = new_preedit {
            if !text.is_empty() {
                events.push(UiImeEvent::Preedit { text, cursor });
            }
        }
        self.receipt_target = None;
        (events, composing)
    }
}

impl ImeState {
    /// server-side text-input focusに入った状態へ同期する。
    fn on_enter(&mut self) {
        // text-input-v3はleave後のrequestを無視する。server focusを
        // 再確立したら、desired targetがあればenableを-requestし直す。
        self.entered = true;
        self.needs_enable = self.want_active;
    }

    /// server-side text-input focusから外れた状態へ同期する。
    fn on_leave(&mut self) {
        // leaveでserver focusを失った。pending/queued transactionを
        // 破棄し、次のenterまでrequestを送らない。
        self.entered = false;
        self.enabled = false;
        self.needs_enable = false;
        self.events.clear();
        self.pending.reset();
        self.composing = false;
        self.last_cursor = None;
        self.last_surrounding = None;
        // 新しいenter sessionで古いserialがvalidに見えるのを防ぐ。
        self.commit_epochs.clear();
        self.session_target = None;
    }

    /// commit requestを1回記録し、serial→target epochを保存する。
    fn note_commit_request(&mut self) -> u32 {
        let serial = self.commit_serial.saturating_add(1);
        self.commit_serial = serial;
        self.commit_epochs.push_back(CommitEpoch {
            serial,
            target: self.target,
        });
        while self.commit_epochs.len() > COMMIT_EPOCH_HISTORY {
            self.commit_epochs.pop_front();
        }
        serial
    }

    /// text-input commit requestを1回発行し、serial→target epochを記録する。
    fn commit_text_input(&mut self, text_input: &ZwpTextInputV3) {
        self.note_commit_request();
        text_input.commit();
    }

    /// 現在のpartial transactionへ割り当てるtarget。
    ///
    /// target切替直後は確立済みsessionのtargetを使う。unknown serialで
    /// 到着したlate payloadを新targetへ流さないための境界である。
    fn receipt_target(&self) -> Option<UiImeTarget> {
        self.session_target.or(self.target)
    }

    /// target切替時のpartial/queued stateを破棄する。
    fn invalidate_transaction(&mut self) {
        self.events.clear();
        self.pending.reset();
        self.composing = false;
        self.last_cursor = None;
        self.last_surrounding = None;
        self.enabled = false;
        self.needs_enable = false;
    }

    /// `done.serial`に対応する既知のtarget epochを返す。
    ///
    /// `serial=0`と履歴外serialはunknownとして`None`を返す。protocol上、
    /// serial mismatchの`done`でもpayloadは通常の順序で評価・適用しなければ
    /// ならないため、unknownをdrop根拠にはしない。
    fn commit_epoch(&self, serial: u32) -> Option<&CommitEpoch> {
        if serial == 0 || serial > self.commit_serial {
            return None;
        }
        self.commit_epochs
            .iter()
            .find(|epoch| epoch.serial == serial)
    }

    /// text-input protocol eventを純粋な状態機械へ渡す。
    fn on_text_input_event(&mut self, event: zwp_text_input_v3::Event) {
        use zwp_text_input_v3::Event;
        tracing::debug!("overlay IME: event {event:?}");
        match event {
            Event::Enter { .. } => {
                self.on_enter();
            }
            Event::Leave { .. } => {
                self.on_leave();
            }
            Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                let Some(target) = self.receipt_target() else {
                    return;
                };
                self.pending.begin_target(target);
                let cursor = if cursor_begin >= 0 && cursor_end >= 0 {
                    Some((cursor_begin as usize, cursor_end as usize))
                } else {
                    None
                };
                self.pending.set_preedit(text.unwrap_or_default(), cursor);
            }
            Event::CommitString { text } => {
                let Some(target) = self.receipt_target() else {
                    return;
                };
                self.pending.begin_target(target);
                self.pending.set_commit(text.unwrap_or_default());
            }
            Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                let Some(target) = self.receipt_target() else {
                    return;
                };
                self.pending.begin_target(target);
                self.pending
                    .set_delete(before_length as usize, after_length as usize);
            }
            Event::Done { serial } => {
                // 既知commit epochはtransactionのtargetを確定できる。
                // unknown serialでは、受信時点で確立していたsession targetを
                // 使う。target切替直後に届いたlate payloadは、既知epochで
                // 新しいsessionを確立するまで旧targetのままdropする。
                let epoch_target = self.commit_epoch(serial).and_then(|epoch| epoch.target);
                let Some(transaction_target) = epoch_target.or(self.pending.receipt_target) else {
                    // payloadを伴わない既知epochのDoneもsession boundaryとして
                    // 扱う。Bへのenable commitのDoneだけでB sessionを確立し、
                    // その後のserial 0/unknown payloadを同じsessionへ適用できる。
                    if let Some(target) = epoch_target {
                        if self.target == Some(target) {
                            self.session_target = Some(target);
                        }
                    }
                    return;
                };
                if self.target != Some(transaction_target) {
                    self.pending.reset();
                    return;
                }
                if epoch_target.is_some() {
                    self.session_target = Some(transaction_target);
                }

                let (events, composing) = self.pending.take_done(self.composing);
                // 最終stateがnew preeditを持つ場合だけ composing とする。
                self.composing = composing;
                self.events
                    .extend(events.into_iter().map(|event| TaggedUiImeEvent {
                        target: transaction_target,
                        event,
                    }));
            }
            _ => {}
        }
    }
}

impl ImeOverlay {
    /// `/api/state` 用の診断スナップショットを返す。
    pub fn debug(&self) -> ImeOverlayDebug {
        ImeOverlayDebug {
            want_active: self.state.want_active,
            entered: self.state.entered,
            enabled: self.state.enabled,
            composing: self.state.composing,
            commit_serial: self.state.commit_serial,
            target: self.state.target,
            session_target: self.state.session_target,
            pending_target: self.state.pending.receipt_target,
        }
    }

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
    pub fn pump(&mut self) -> Vec<TaggedUiImeEvent> {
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
        // `enter` を受け取った後のみrequest可能。IMEが後から起動した場合も
        // input-method managerのenterで同じ再同期経路を通る。
        if self.state.entered && self.state.want_active && self.state.needs_enable {
            self.send_enable();
        }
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
                // text-input object生成時点ではserverからのenterをまだ受信して
                // いない場合がある。enter受信後にenableする。
                if self.state.want_active && self.state.entered {
                    self.state.needs_enable = true;
                }
            }
        }
    }

    /// overlay IME targetとfocus状態を反映する。
    ///
    /// targetが変わるときは旧targetのdisableを送った後、partial transactionと
    /// queued eventを全消去してから新targetのenableを送る。受信済みeventは
    /// 配送時の現在targetではなく、旧target付きのままdropされる。
    pub fn set_target(
        &mut self,
        target: Option<UiImeTarget>,
        rect: Option<(f32, f32, f32, f32)>,
        text: Option<(String, usize, usize)>,
    ) {
        self.state.cursor_rect = rect.map(round_rect);
        self.state.surrounding = text;
        if self.state.target == target {
            if target.is_some() {
                // IMEが後から再接続した場合、enable requestがdiscardされて
                // いても次のenterで再送される。ここでは状態だけ同期する。
                self.state.want_active = true;
                self.commit_cursor();
                self.commit_surrounding();
            }
            return;
        }

        // 新しいtargetを確立するまでは、unknown serialで到着するlate
        // payloadを旧sessionへ関連付ける。既知commit epochが届けば
        // Done処理で新session targetへ更新される。
        if self.state.session_target.is_none() {
            self.state.session_target = self.state.target;
        }

        // server-side focusを離す場合は `leave` がactive text-inputを解除し、
        // IMEもdeactivateする。focusを移した後にqueued `disable`を送ると
        // serverへ拒否されるため送らない。別targetへの切替ではdummy focusを
        // 維持したまま、同一client内でdisable→enableする。
        if self.state.enabled && target.is_some() {
            self.send_disable();
        }
        self.state.invalidate_transaction();
        self.state.target = target;
        self.state.want_active = target.is_some();
        self.state.enabled = false;
        self.state.needs_enable = target.is_some();
        if target.is_some() && self.state.entered {
            self.send_enable();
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
        self.state.commit_text_input(&ti);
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
            self.state.commit_text_input(&ti);
            let _ = self.conn.flush();
        }
        self.state.last_surrounding = self.state.surrounding.clone();
    }

    fn send_enable(&mut self) {
        if !self.state.entered {
            return;
        }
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
        self.state.commit_text_input(&ti);
        self.state.enabled = true;
        self.state.needs_enable = false;
        self.state.composing = false;
        self.state.last_cursor = self.state.cursor_rect;
        self.state.last_surrounding = self.state.surrounding.clone();
        if let Some(target) = self.state.target {
            self.state.events.push(TaggedUiImeEvent {
                target,
                event: UiImeEvent::Enabled,
            });
        }
        let _ = self.conn.flush();
    }

    fn send_disable(&mut self) {
        if !self.state.entered {
            return;
        }
        let Some(ti) = self.state.text_input.clone() else {
            return;
        };
        ti.disable();
        self.state.commit_text_input(&ti);
        self.state.enabled = false;
        self.state.composing = false;
        // 次回の enable で同じ値を送り直せるようにする。
        self.state.last_cursor = None;
        self.state.last_surrounding = None;
        if let Some(target) = self.state.target {
            self.state.events.push(TaggedUiImeEvent {
                target,
                event: UiImeEvent::Disabled,
            });
        }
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
        state.on_text_input_event(event);
    }
}

delegate_noop!(ImeState: ignore WlCompositor);
delegate_noop!(ImeState: ignore WlSurface);
delegate_noop!(ImeState: ignore WlSeat);
delegate_noop!(ImeState: ignore ZwpTextInputManagerV3);

#[cfg(test)]
mod tests {
    use super::*;

    fn target(scene_id: u64, generation: u64) -> UiImeTarget {
        UiImeTarget {
            scene_id: crate::ui::scene::SceneId::test(scene_id),
            generation,
        }
    }

    #[test]
    fn done_tags_event_with_matching_commit_epoch() {
        let mut state = ImeState::default();
        let target = target(1, 7);
        state.target = Some(target);
        let serial = state.note_commit_request();

        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("あ".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial });

        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target,
                event: UiImeEvent::Commit("あ".into()),
            }]
        );
        assert_eq!(state.pending.receipt_target, None);
    }

    #[test]
    fn done_serial_zero_applies_pending_transaction() {
        let mut state = ImeState {
            target: Some(target(1, 7)),
            ..Default::default()
        };
        state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("serial-zero".into()),
        });

        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: 0 });

        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: target(1, 7),
                event: UiImeEvent::Commit("serial-zero".into()),
            }]
        );
        assert_eq!(state.pending.receipt_target, None);
    }

    #[test]
    fn stale_done_serial_cannot_enter_new_target() {
        let mut state = ImeState::default();
        let old_target = target(1, 7);
        state.target = Some(old_target);
        let old_serial = state.note_commit_request();

        state.invalidate_transaction();
        let new_target = target(2, 8);
        state.target = Some(new_target);
        let new_serial = state.note_commit_request();

        // target切替後に届いたpayloadを古いcommit serialで完了させる。
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("stale".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: old_serial });
        assert!(state.events.is_empty());
        assert_eq!(state.pending.receipt_target, None);

        // 新しいtargetのserialなら受信できる。
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("new".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: new_serial });
        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: new_target,
                event: UiImeEvent::Commit("new".into()),
            }]
        );
    }

    #[test]
    fn unknown_serial_cannot_cross_focus_target_boundary() {
        let mut state = ImeState::default();
        let old_target = target(1, 7);
        state.target = Some(old_target);
        state.session_target = Some(old_target);
        state.note_commit_request();

        // A -> B boundaryを跨ぐunknown/serial-zero payloadは、既知のB epochで
        // sessionが確立するまで旧targetのtransactionとしてdropする。
        state.invalidate_transaction();
        let new_target = target(2, 8);
        state.target = Some(new_target);
        let new_serial = state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("late-old-payload".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: 0 });
        assert!(state.events.is_empty());

        // 既知epochでB sessionを確立すると、通常のtransactionをBへ適用できる。
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("new-payload".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: new_serial });
        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: new_target,
                event: UiImeEvent::Commit("new-payload".into()),
            }]
        );
        assert_eq!(state.session_target, Some(new_target));

        // session確立後のunknown serialは従来どおり現在targetへ適用する。
        state.events.clear();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("unknown-in-session".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: 0 });
        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: new_target,
                event: UiImeEvent::Commit("unknown-in-session".into()),
            }]
        );
    }

    #[test]
    fn known_empty_done_establishes_new_session_for_unknown_payload() {
        let mut state = ImeState::default();
        let old_target = target(1, 7);
        state.target = Some(old_target);
        state.session_target = Some(old_target);
        state.note_commit_request();

        state.invalidate_transaction();
        let new_target = target(2, 8);
        state.target = Some(new_target);
        let new_serial = state.note_commit_request();

        // enable commitに対応するDoneにはpayloadがない。ここだけでB sessionを
        // 確立し、そのsession内のserial 0 payloadをBへ適用できる。
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: new_serial });
        assert_eq!(state.session_target, Some(new_target));

        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("new-session".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: 0 });
        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: new_target,
                event: UiImeEvent::Commit("new-session".into()),
            }]
        );
    }

    #[test]
    fn unknown_done_serial_applies_pending_transaction() {
        let mut state = ImeState {
            target: Some(target(1, 7)),
            ..Default::default()
        };
        let serial = state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("unknown-serial".into()),
        });

        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: serial + 1 });

        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: target(1, 7),
                event: UiImeEvent::Commit("unknown-serial".into()),
            }]
        );
        assert_eq!(state.pending.receipt_target, None);
    }

    #[test]
    fn target_change_clears_pending_and_queued_events() {
        let mut state = ImeState::default();
        let old_target = target(1, 7);
        state.target = Some(old_target);
        state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("pending".into()),
        });
        state.events.push(TaggedUiImeEvent {
            target: old_target,
            event: UiImeEvent::Enabled,
        });

        state.invalidate_transaction();

        assert!(state.events.is_empty());
        assert_eq!(state.pending.receipt_target, None);
        assert_eq!(state.pending.commit, None);
        assert!(!state.composing);
    }

    #[test]
    fn preedit_then_done_sets_composing() {
        let mut p = PendingInput::default();
        p.set_preedit("にほんご".into(), Some((3, 3)));
        let (events, composing) = p.take_done(false);
        assert_eq!(
            events,
            vec![UiImeEvent::Preedit {
                text: "にほんご".into(),
                cursor: Some((3, 3)),
            }]
        );
        assert!(composing);
        // 確定後は空
        let (events, composing) = p.take_done(false);
        assert!(events.is_empty());
        assert!(!composing);
    }

    #[test]
    fn commit_clears_existing_composition_before_commit() {
        let mut p = PendingInput::default();
        p.set_commit("本".into());
        let (events, composing) = p.take_done(true);
        assert_eq!(
            events,
            vec![
                UiImeEvent::Preedit {
                    text: String::new(),
                    cursor: None,
                },
                UiImeEvent::Commit("本".into()),
            ]
        );
        assert!(!composing, "commit ends composition");
    }

    #[test]
    fn done_applies_clear_delete_commit_then_new_preedit() {
        let mut p = PendingInput::default();
        p.set_delete(2, 1);
        p.set_commit("本".into());
        p.set_preedit("ほん".into(), Some((2, 2)));
        let (events, composing) = p.take_done(true);
        assert_eq!(
            events,
            vec![
                UiImeEvent::Preedit {
                    text: String::new(),
                    cursor: None,
                },
                UiImeEvent::DeleteSurrounding {
                    before: 2,
                    after: 1,
                },
                UiImeEvent::Commit("本".into()),
                UiImeEvent::Preedit {
                    text: "ほん".into(),
                    cursor: Some((2, 2)),
                },
            ]
        );
        assert!(composing, "the final preedit keeps composition active");
    }

    #[test]
    fn preedit_done_then_commit_done_removes_old_preedit() {
        let mut state = ImeState {
            target: Some(target(1, 7)),
            ..Default::default()
        };

        let preedit_serial = state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::PreeditString {
            text: Some("ほん".into()),
            cursor_begin: 6,
            cursor_end: 6,
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done {
            serial: preedit_serial,
        });
        assert_eq!(
            state.events,
            vec![TaggedUiImeEvent {
                target: target(1, 7),
                event: UiImeEvent::Preedit {
                    text: "ほん".into(),
                    cursor: Some((6, 6)),
                },
            }]
        );
        assert!(state.composing);

        state.events.clear();
        let commit_serial = state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("本".into()),
        });
        state.on_text_input_event(zwp_text_input_v3::Event::Done {
            serial: commit_serial,
        });
        assert_eq!(
            state.events,
            vec![
                TaggedUiImeEvent {
                    target: target(1, 7),
                    event: UiImeEvent::Preedit {
                        text: String::new(),
                        cursor: None,
                    },
                },
                TaggedUiImeEvent {
                    target: target(1, 7),
                    event: UiImeEvent::Commit("本".into()),
                },
            ]
        );
        assert!(!state.composing);
    }

    #[test]
    fn empty_preedit_ends_composition() {
        let mut p = PendingInput::default();
        p.set_preedit(String::new(), None);
        let (events, composing) = p.take_done(true);
        assert_eq!(
            events,
            vec![UiImeEvent::Preedit {
                text: String::new(),
                cursor: None
            }]
        );
        assert!(!composing);
    }

    #[test]
    fn delete_surrounding_precedes_preedit() {
        let mut p = PendingInput::default();
        p.set_delete(2, 1);
        p.set_preedit("あ".into(), None);
        let (events, _) = p.take_done(false);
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

    #[test]
    fn serial_zero_preserves_visible_composition_without_pending_changes() {
        let mut state = ImeState {
            target: Some(target(1, 7)),
            composing: true,
            ..Default::default()
        };
        state.on_text_input_event(zwp_text_input_v3::Event::Done { serial: 0 });
        assert!(state.events.is_empty());
        assert!(state.composing);
    }

    #[test]
    fn leave_discards_state_and_enter_requests_reenable() {
        let mut state = ImeState {
            target: Some(target(1, 7)),
            want_active: true,
            entered: true,
            enabled: true,
            composing: true,
            ..Default::default()
        };
        state.note_commit_request();
        state.on_text_input_event(zwp_text_input_v3::Event::CommitString {
            text: Some("stale".into()),
        });
        state.events.push(TaggedUiImeEvent {
            target: target(1, 7),
            event: UiImeEvent::Enabled,
        });

        state.on_leave();
        assert!(!state.entered);
        assert!(!state.enabled);
        assert!(!state.composing);
        assert!(state.events.is_empty());
        assert_eq!(state.pending.receipt_target, None);
        assert!(state.commit_epochs.is_empty());

        state.on_enter();
        assert!(state.entered);
        assert!(state.needs_enable);
    }
}

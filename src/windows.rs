//! ウィンドウ台帳 (surface→ID/サイズ等のメタデータと表示ライフサイクル)。
//! MistyState から分離 (挙動は不変)。

use super::*;
use smithay::desktop::space::SpaceElement;
use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
};

/// Space内の窓の安定な描画順キー。
///
/// `z_index`はShell/Top等のクラス、`serial`はmap/raiseごとに採番する
/// append-onlyな順序値。closing窓も破棄時のserialを保持することで、
/// live窓とclosing窓を同じstack slotへ統合できる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct StackKey {
    pub(crate) z_index: u8,
    pub(crate) serial: StackSerial,
    /// 同一serial内に置く修復slotの順序。
    ///
    /// 通常map/raiseのslotは0。台帳修復でserialを消費せずanchorの直後へ
    /// 挿入する場合だけ1以上を使い、完全なkeyの一意性を保つ。
    pub(crate) repair_slot: u32,
}

impl StackKey {
    fn new(z_index: u8, serial: StackSerial) -> Self {
        Self {
            z_index,
            serial,
            repair_slot: 0,
        }
    }

    /// このkeyの直後へ、同じserial内の修復slotを挿入する。
    fn repaired_after(self) -> Option<Self> {
        self.repair_slot.checked_add(1).map(|repair_slot| Self {
            z_index: self.z_index,
            serial: self.serial,
            repair_slot,
        })
    }
}

/// stack serialの世代と世代内番号。
///
/// 世代内番号が飽和したら次の世代へ繰り上げる。これにより、u64境界を
/// 超えても順序値を重複させずにmap/raiseの新しい位置へ進められる。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub(crate) struct StackSerial {
    pub(crate) epoch: u64,
    pub(crate) sequence: u64,
}

/// stack orderの不変条件違反。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackMergeError {
    DuplicateKey(StackKey),
}

/// live要素とclosing要素を統合した順序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackEntry<L, C> {
    Live(L),
    Closing(C),
}

/// live/closingをstack keyの昇順へ統合する。
///
/// key重複は順序を黙って壊すため、明示的なエラーとして拒否する。
pub(crate) fn merge_stack_order<L, C>(
    live: impl IntoIterator<Item = (StackKey, L)>,
    closing: impl IntoIterator<Item = (StackKey, C)>,
) -> Result<Vec<StackEntry<L, C>>, StackMergeError> {
    let mut entries = Vec::new();
    entries.extend(
        live.into_iter()
            .map(|(key, value)| (key, StackEntry::Live(value))),
    );
    entries.extend(
        closing
            .into_iter()
            .map(|(key, value)| (key, StackEntry::Closing(value))),
    );

    let mut seen = HashSet::with_capacity(entries.len());
    for (key, _) in &entries {
        if !seen.insert(*key) {
            return Err(StackMergeError::DuplicateKey(*key));
        }
    }
    entries.sort_by_key(|(key, _)| *key);
    Ok(entries.into_iter().map(|(_, entry)| entry).collect())
}

/// stack keyが衝突してもlive contentを落とさず、無関係なclosing fadeを保持する。
///
/// liveは同一keyでもすべて描画し、closing側だけを衝突相手として隔離する。
/// closing同士の衝突では先着1件を保持し、後続をconflictとして報告する。
/// strictな`merge_stack_order`は不変条件違反の検出用に残す。
pub(crate) fn merge_stack_order_preserving_content<L, C>(
    live: impl IntoIterator<Item = (StackKey, L)>,
    closing: impl IntoIterator<Item = (StackKey, C)>,
) -> (Vec<StackEntry<L, C>>, Vec<StackKey>) {
    let live_entries = live
        .into_iter()
        .map(|(key, value)| (key, StackEntry::Live(value)))
        .collect::<Vec<_>>();
    let mut live_counts = HashMap::new();
    for (key, _) in &live_entries {
        *live_counts.entry(*key).or_insert(0usize) += 1;
    }

    let mut conflicts = HashSet::new();
    for (key, count) in &live_counts {
        if *count > 1 {
            conflicts.insert(*key);
        }
    }

    let mut closing_seen = HashSet::new();
    let mut entries = live_entries;
    for (key, value) in closing {
        if live_counts.contains_key(&key) || !closing_seen.insert(key) {
            conflicts.insert(key);
            continue;
        }
        entries.push((key, StackEntry::Closing(value)));
    }

    // equal keyのliveはSpace順を維持するためstable sortを使う。
    entries.sort_by_key(|(key, _)| *key);
    let mut conflict_keys = conflicts.into_iter().collect::<Vec<_>>();
    conflict_keys.sort_unstable();
    (
        entries.into_iter().map(|(_, entry)| entry).collect(),
        conflict_keys,
    )
}

/// stack keyを修復できないlive windowをSpace順へfallbackで挿入する。
///
/// closingのkey順序は維持しつつ、欠落windowのcontentを不可視化しない。
/// 連続する欠落windowは1つのrunとして扱い、Space内の順序を保つ。
pub(crate) fn insert_missing_stack_entries<L, C>(
    ordered: &mut Vec<StackEntry<L, C>>,
    space_live: &[L],
    missing: &[L],
) where
    L: Clone + PartialEq,
{
    let is_missing = |item: &L| missing.iter().any(|candidate| candidate == item);
    let live_position = |entries: &[StackEntry<L, C>], target: &L| {
        entries
            .iter()
            .position(|entry| matches!(entry, StackEntry::Live(value) if value == target))
    };

    let mut index = 0;
    while index < space_live.len() {
        if !is_missing(&space_live[index]) {
            index += 1;
            continue;
        }
        let start = index;
        while index < space_live.len() && is_missing(&space_live[index]) {
            index += 1;
        }
        let end = index;

        let next = space_live[end..]
            .iter()
            .find(|item| !is_missing(item))
            .and_then(|item| live_position(ordered, item));
        // closing slotを既知liveへ追い越さないよう、missing runは区間内の
        // closing entriesより後・次のknown liveより前へ置く。末尾区間では
        // closing entriesの最後より後へ置く。
        let insert_at = next.unwrap_or(ordered.len());
        let fallback = space_live[start..end]
            .iter()
            .cloned()
            .map(StackEntry::Live)
            .collect::<Vec<_>>();
        ordered.splice(insert_at..insert_at, fallback);
    }
}

/// live/closingの重複を正規化し、欠落live keyを順序を保って修復する。
///
/// `slots`はSpaceのbottom-to-top順。`closing`は破棄時のslotを保持する
/// closing windowのkey。戻り値はkeyが変更されたか。
///
/// 修復で新しいtail serialを採ると、欠落windowがclosing anchorを追い越す。
/// そこで既知のanchor serial内のrepair slotを使い、closing keyと既知live
/// keyの前後関係を維持する。厳密には挿入できない場合だけkeyを欠落まま
/// 残し、rendererのSpace順fallbackへ委ねる。
fn repair_stack_slots<T, F>(
    slots: &mut [(T, u8, Option<StackKey>)],
    closing: &[StackKey],
    allocate: &mut F,
) -> bool
where
    F: FnMut() -> Option<StackSerial>,
{
    let mut changed = false;

    let mut closing_keys = closing.to_vec();
    closing_keys.sort_unstable();
    closing_keys.dedup();
    let closing_set = closing_keys.iter().copied().collect::<HashSet<_>>();

    // live keyの重複を数え、closingと衝突するliveは全て修復対象にする。
    let mut live_counts = HashMap::<StackKey, usize>::new();
    for (_, _, key) in slots.iter() {
        if let Some(key) = key {
            *live_counts.entry(*key).or_insert(0) += 1;
        }
    }
    let mut seen_live = HashMap::<StackKey, usize>::new();
    for slot in slots.iter_mut() {
        let Some(key) = slot.2 else {
            continue;
        };
        let occurrence = seen_live.entry(key).or_insert(0);
        *occurrence += 1;
        let duplicate = live_counts.get(&key).copied().unwrap_or(0) > 1;
        if closing_set.contains(&key) || (duplicate && *occurrence > 1) {
            slot.2 = None;
            changed = true;
        }
    }

    let mut used = HashSet::<StackKey>::new();
    used.extend(closing_set.iter().copied());
    used.extend(slots.iter().filter_map(|(_, _, key)| *key));

    for index in 0..slots.len() {
        if slots[index].2.is_some() {
            continue;
        }
        let z_index = slots[index].1;

        // 同じz classで、前後の既知liveをanchorにする。
        let previous = (0..index)
            .rev()
            .find(|candidate| slots[*candidate].1 == z_index && slots[*candidate].2.is_some())
            .and_then(|candidate| slots[candidate].2);
        let next = ((index + 1)..slots.len())
            .find(|candidate| slots[*candidate].1 == z_index && slots[*candidate].2.is_some())
            .and_then(|candidate| slots[candidate].2);

        // previousより後・nextより前のclosingはmissing liveより前に置く。
        // previousがない場合はnextより前のclosingをanchorにする。
        let mut lower = previous;
        for key in closing_keys
            .iter()
            .filter(|key| key.z_index == z_index)
            .filter(|key| match previous {
                Some(previous) => {
                    **key >= previous && next.map(|next| **key < next).unwrap_or(true)
                }
                None => next.map(|next| **key < next).unwrap_or(true),
            })
        {
            if lower.map(|lower| *key > lower).unwrap_or(true) {
                lower = Some(*key);
            }
        }

        let repaired = if let Some(lower) = lower {
            let mut candidate = lower.repaired_after();
            loop {
                let Some(current) = candidate else {
                    break None;
                };
                if used.contains(&current) {
                    candidate = current.repaired_after();
                    continue;
                }
                if next.map(|next| current >= next).unwrap_or(false) {
                    // 次のknown liveより前へ置けない場合はtail serialも使わない。
                    // fresh tailはclosing/known liveの順序を壊すため採番しない。
                    break None;
                }
                break Some(current);
            }
        } else if next.is_none() {
            // anchorが全くない末尾missingだけが新しいserialを採れる。
            allocate().map(|serial| StackKey::new(z_index, serial))
        } else {
            None
        };

        if let Some(repaired) = repaired {
            slots[index].2 = Some(repaired);
            used.insert(repaired);
            changed = true;
        }
    }

    changed
}

/// closing fadeの開始時刻と所要時間。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ClosingFade {
    start: std::time::Instant,
    duration_ms: u64,
    easing: crate::anim::Easing,
}

impl ClosingFade {
    pub(crate) fn new_eased(
        start: std::time::Instant,
        duration_ms: u64,
        easing: crate::anim::Easing,
    ) -> Self {
        Self {
            start,
            duration_ms,
            easing,
        }
    }

    /// 期限が到来したか。描画backendから独立したcore loopから使う。
    pub(crate) fn expired(self, now: std::time::Instant) -> bool {
        now.saturating_duration_since(self.start).as_millis() >= self.duration_ms.max(1) as u128
    }

    /// close開始時のalphaから、現在のfade alphaを返す。
    pub(crate) fn alpha(self, base_alpha: f32, now: std::time::Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.start).as_millis() as f32;
        let total = self.duration_ms.max(1) as f32;
        let progress = self.easing.apply((elapsed / total).clamp(0.0, 1.0));
        base_alpha * (1.0 - progress).clamp(0.0, 1.0)
    }
}

/// 窓ごとの装飾定義 (`__misty_on_decoration` の解決結果)。
///
/// HTML は窓の周囲 (inset) に敷く frame で、window より背面へ描画する。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DecorationSpec {
    /// 装飾 HTML。空文字なら装飾しない。
    pub(crate) html: String,
    /// 窓の周囲へ出す余白 (logical px)。
    pub(crate) inset: i32,
    /// pointer 入力を受け付けるか (既定 false = client へ素通し)。
    pub(crate) input: bool,
}

impl DecorationSpec {
    /// 装飾として有効か (HTML が空でない)。
    pub(crate) fn enabled(&self) -> bool {
        !self.html.trim().is_empty()
    }
}

/// ウィンドウに適用するクリップ矩形 (グローバル論理px)。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClipRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl ClipRect {
    pub(crate) fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x as f64
            && y >= self.y as f64
            && x < (self.x + self.w.max(1)) as f64
            && y < (self.y + self.h.max(1)) as f64
    }
}

/// ウィンドウの識別・サイズ・状態・スタイル・隠蔽/破棄フェードをまとめる。
#[derive(Default)]
pub(crate) struct WindowRegistry {
    pub(crate) next_window_id: u32,
    pub(crate) window_ids: HashMap<WlSurface, u32>,
    /// XDG toplevelのresource世代 ID。同一wl_surfaceの旧role破棄を
    /// 新しいrole世代と混同しないために使う。
    pub(crate) window_generations:
        HashMap<WlSurface, smithay::reexports::wayland_server::backend::ObjectId>,
    pub(crate) window_sizes: HashMap<WlSurface, (i32, i32)>,
    pub(crate) window_display: HashMap<WlSurface, (i32, i32)>,
    pub(crate) window_procs: HashMap<WlSurface, (i32, String)>,
    /// 復元用の起動argv (`/proc/pid/cmdline`。取得失敗時はcmdを1要素で保持)
    pub(crate) window_argv: HashMap<WlSurface, Vec<String>>,
    pub(crate) hidden_windows: HashMap<u32, (Window, i32, i32)>,
    /// ネイティブ指定 (最小化/別WS) で隠したID (JS由来のhiddenと区別する)
    pub(crate) hidden_by_wm: std::collections::HashSet<u32>,
    pub(crate) window_styles: HashMap<u32, WindowStyle>,
    /// 出力固定 (窓ID → 出力名)。window rule の `output` が設定する。
    pub(crate) pinned_outputs: HashMap<u32, String>,
    /// close ショートカット (Ctrl+W等) を消費する窓ID。window rule の
    /// `consumeCloseKeys` が設定する。
    pub(crate) consume_close_keys: std::collections::HashSet<u32>,
    /// 窓ごとの装飾 scene 定義 (`__misty_on_decoration` の解決結果)。
    pub(crate) window_decorations: HashMap<u32, DecorationSpec>,
    /// 窓ごとのクリップ矩形 (グローバル論理px)。未登録はクリップなし。
    pub(crate) window_clips: HashMap<u32, ClipRect>,
    /// 表示専用 (ポインタ非interactive) の窓ID。
    pub(crate) noninteractive_windows: std::collections::HashSet<u32>,
    /// ズームアニメーション完了まで遅延した configure サイズ (surface→(w,h))。
    pub(crate) pending_configures: HashMap<WlSurface, (i32, i32)>,
    /// resize configure 送信後、クライアントが新しいバッファをcommitするまでの
    /// 旧バッファサイズ。一時的に表示矩形へスケールして描画するために使う。
    pub(crate) pending_canvas_resize: HashMap<WlSurface, Option<(i32, i32)>>,
    /// `__misty_on_transition("close", win)` の解決結果。
    pub(crate) close_transitions: HashMap<u32, crate::anim::CloseSpec>,
    pub(crate) closing: Vec<ClosingWindow>,
    pub(crate) window_states: HashMap<WlSurface, (bool, bool)>,
    /// 次に採番するSpace stack serial。
    pub(crate) next_stack_serial: StackSerial,
    /// 全stack serialを採番し終えたか。
    stack_serial_exhausted: bool,
    /// live windowのstack key。
    pub(crate) stack_keys: HashMap<Window, StackKey>,
    /// live/closingのstack構成が変化した回数。scene cacheの無効化に使う。
    pub(crate) stack_revision: u64,
}

impl WindowRegistry {
    /// 次のウィンドウIDを採番する。
    pub(crate) fn allocate_id(&mut self) -> u32 {
        let id = self.next_window_id;
        self.next_window_id = self.next_window_id.saturating_add(1);
        id
    }

    /// map/raise後の新しいstack serialを採番する。
    ///
    /// 世代内番号の飽和は次世代へ繰り上げる。全体の世代・番号を同時に
    /// 使い切った場合は新規map/raiseを拒否し、重複keyを作らない。
    fn allocate_stack_serial(&mut self) -> Option<StackSerial> {
        loop {
            if self.stack_serial_exhausted {
                return None;
            }

            let serial = self.next_stack_serial;
            if serial.epoch == u64::MAX && serial.sequence == u64::MAX {
                self.stack_serial_exhausted = true;
            } else if serial.sequence == u64::MAX {
                self.next_stack_serial = StackSerial {
                    epoch: serial.epoch + 1,
                    sequence: 0,
                };
            } else {
                self.next_stack_serial = StackSerial {
                    epoch: serial.epoch,
                    sequence: serial.sequence + 1,
                };
            }

            // 異常な台帳状態 即使に同じserialが存在しても新しいkeyを返さない。
            let used_by_live = self.stack_keys.values().any(|used| used.serial == serial);
            let used_by_closing = self
                .closing
                .iter()
                .any(|closing| closing.stack_key.serial == serial);
            if !used_by_live && !used_by_closing {
                return Some(serial);
            }
        }
    }

    /// windowをmap/raiseした後のstack keyを返す。
    pub(crate) fn note_stack_change(&mut self, window: &Window) -> Option<StackKey> {
        let serial = self.allocate_stack_serial()?;
        let key = StackKey::new(window.z_index(), serial);
        self.stack_keys.insert(window.clone(), key);
        self.bump_stack_revision();
        Some(key)
    }

    /// 現在のwindowのstack keyを返す。
    ///
    /// mapped windowのkeyは必須の不変条件であり、欠落時は新しいserialを
    /// 採番しない。欠落を「最前面」と誤解してclosing窓を移動させないため、
    /// 呼び出し側はNoneを明示的に扱う。z classはstyle変更へ追従する。
    pub(crate) fn stack_key(&self, window: &Window) -> Option<StackKey> {
        self.stack_keys.get(window).copied().map(|key| StackKey {
            z_index: window.z_index(),
            serial: key.serial,
            repair_slot: key.repair_slot,
        })
    }

    /// live windowとしてSpaceから外れたserialを削除する。
    pub(crate) fn remove_stack_serial(&mut self, window: &Window) {
        if self.stack_keys.remove(window).is_some() {
            self.bump_stack_revision();
        }
    }

    /// `Space::refresh`等で暗黙に消えたwindowのserialを回収し、live keyの
    /// 欠落・重複をclosing slotを壊さない順序へ修復する。
    pub(crate) fn reconcile_stack_keys<'a>(
        &mut self,
        windows: impl Iterator<Item = &'a Window>,
    ) -> bool {
        let live = windows.cloned().collect::<Vec<_>>();
        let mut changed = false;

        // Spaceから消えたwindowのserialを回収する。
        let before = self.stack_keys.len();
        self.stack_keys.retain(|window, _| live.contains(window));
        changed |= before != self.stack_keys.len();

        let mut slots = live
            .iter()
            .map(|window| (window.clone(), window.z_index(), self.stack_key(window)))
            .collect::<Vec<_>>();
        let closing_keys = self
            .closing
            .iter()
            .map(|closing| closing.stack_key)
            .collect::<Vec<_>>();
        let mut reserved = slots
            .iter()
            .filter_map(|(_, _, key)| key.map(|key| key.serial))
            .chain(closing_keys.iter().map(|key| key.serial))
            .collect::<HashSet<_>>();
        let mut allocate = || loop {
            let candidate = self.allocate_stack_serial()?;
            if reserved.insert(candidate) {
                return Some(candidate);
            }
        };
        if repair_stack_slots(&mut slots, &closing_keys, &mut allocate) {
            changed = true;
            tracing::error!("live stack key was missing or duplicated; repaired in place");
        }
        if slots.iter().any(|(_, _, key)| key.is_none()) {
            tracing::error!(
                "mapped live window has no order-preserving stack key; using Space-order fallback"
            );
        }
        for (window, _, key) in slots {
            if let Some(key) = key {
                if self.stack_keys.get(&window) != Some(&key) {
                    self.stack_keys.insert(window, key);
                }
            }
        }

        // liveと重なるclosingは古いconflictだけを隔離する。同じclosing keyが
        // 複数ある場合も先着1件以外を削除し、無関係なclosing fadeは残す。
        let live_keys = live
            .iter()
            .filter_map(|window| self.stack_key(window))
            .collect::<HashSet<_>>();
        let mut closing_seen = HashSet::new();
        let closing_before = self.closing.len();
        self.closing.retain(|closing| {
            let key = closing.stack_key;
            if live_keys.contains(&key) {
                return false;
            }
            closing_seen.insert(key)
        });
        changed |= closing_before != self.closing.len();

        if changed {
            self.bump_stack_revision();
        }
        changed
    }

    /// closing windowを追加する。
    pub(crate) fn push_closing(&mut self, closing: ClosingWindow) {
        self.closing.push(closing);
        self.bump_stack_revision();
    }

    /// 期限切れのclosing windowを全出力共通で回収する。
    pub(crate) fn expire_closing(&mut self, now: std::time::Instant) -> bool {
        let before = self.closing.len();
        self.closing.retain(|closing| !closing.fade.expired(now));
        let changed = before != self.closing.len();
        if changed {
            self.bump_stack_revision();
        }
        changed
    }

    /// 同じwl_surfaceへ新しいroleが割り当てられた場合、古いclosing fadeを
    /// 取り消す。同じcontentをlive/closingの二重描画にしない。
    pub(crate) fn cancel_closing_for_surface(&mut self, surface: &WlSurface) -> bool {
        let before = self.closing.len();
        self.closing.retain(|closing| &closing.surface != surface);
        let changed = before != self.closing.len();
        if changed {
            self.bump_stack_revision();
        }
        changed
    }

    /// 指定windowがclosing中か。
    pub(crate) fn is_closing(&self, window: &Window) -> bool {
        self.closing.iter().any(|closing| &closing.window == window)
    }

    /// stack構成のrevisionを返す。
    pub(crate) fn stack_revision(&self) -> u64 {
        self.stack_revision
    }

    fn bump_stack_revision(&mut self) {
        self.stack_revision = self.stack_revision.wrapping_add(1);
    }
}

/// 窓に対応する `wl_surface`。X11 (XWayland) 窓はXWaylandが作った面を返す。
/// 面がまだ関連付いていない (map前) 場合は None。
pub(crate) fn window_wl_surface(win: &Window) -> Option<WlSurface> {
    win.toplevel()
        .map(|t| t.wl_surface().clone())
        .or_else(|| win.x11_surface().and_then(|x| x.wl_surface()))
}

/// 窓の (title, appId)。X11窓は title/class を返す。
pub(crate) fn window_title_appid(win: &Window) -> (String, String) {
    if let Some(tl) = win.toplevel() {
        MistyState::surface_title_appid(tl.wl_surface())
    } else if let Some(x) = win.x11_surface() {
        (x.title(), x.class())
    } else {
        (String::new(), String::new())
    }
}

/// 窓の (maximized, fullscreen)。X11窓も同じ意味で返す。
pub(crate) fn window_toplevel_states(win: &Window) -> (bool, bool) {
    if let Some(tl) = win.toplevel() {
        crate::layout::toplevel_states(tl)
    } else if let Some(x) = win.x11_surface() {
        (x.is_maximized(), x.is_fullscreen())
    } else {
        (false, false)
    }
}

/// 窓を閉じる要求を送る。X11窓は WM_DELETE_WINDOW を送る。
pub(crate) fn window_send_close(win: &Window) {
    if let Some(tl) = win.toplevel() {
        tl.send_close();
    } else if let Some(x) = win.x11_surface() {
        if let Err(e) = x.close() {
            tracing::warn!("x11 close failed: {e:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        insert_missing_stack_entries, merge_stack_order, merge_stack_order_preserving_content,
        repair_stack_slots, ClosingFade, StackEntry, StackKey, StackMergeError, StackSerial,
        WindowRegistry,
    };

    fn key(z_index: u8, serial: u64) -> StackKey {
        StackKey {
            z_index,
            serial: StackSerial {
                epoch: 0,
                sequence: serial,
            },
            repair_slot: 0,
        }
    }

    fn labels(
        entries: Result<Vec<StackEntry<&'static str, &'static str>>, StackMergeError>,
    ) -> Vec<&'static str> {
        entries
            .expect("unique stack keys")
            .into_iter()
            .map(|entry| match entry {
                StackEntry::Live(value) => value,
                StackEntry::Closing(value) => value,
            })
            .collect()
    }

    #[test]
    fn closing_window_keeps_its_original_stack_slot() {
        let live = vec![(key(30, 1), "A"), (key(30, 3), "C")];
        let closing = vec![(key(30, 2), "B")];
        assert_eq!(labels(merge_stack_order(live, closing)), ["A", "B", "C"]);
    }

    #[test]
    fn new_or_raised_window_stays_above_a_closing_window() {
        let live = vec![(key(30, 1), "A"), (key(30, 4), "D")];
        let closing = vec![(key(30, 2), "B")];
        assert_eq!(labels(merge_stack_order(live, closing)), ["A", "B", "D"]);
    }

    #[test]
    fn simultaneously_closing_windows_keep_their_relative_order() {
        let live = vec![(key(30, 1), "anchor")];
        let closing = vec![(key(30, 3), "B"), (key(30, 2), "A")];
        assert_eq!(
            labels(merge_stack_order(live, closing)),
            ["anchor", "A", "B"]
        );
    }

    #[test]
    fn z_index_class_precedes_stack_serial() {
        let live = vec![(key(40, 1), "top"), (key(30, 9), "shell")];
        let closing = vec![(key(30, 5), "closing-shell")];
        assert_eq!(
            labels(merge_stack_order(live, closing)),
            ["closing-shell", "shell", "top"]
        );
    }

    #[test]
    fn duplicate_stack_keys_are_rejected_explicitly() {
        let live = vec![(key(30, 1), "A")];
        let closing = vec![(key(30, 1), "B")];
        assert_eq!(
            merge_stack_order(live, closing),
            Err(StackMergeError::DuplicateKey(key(30, 1)))
        );
    }

    #[test]
    fn duplicate_conflict_keeps_unrelated_closing_fades() {
        let live = vec![(key(30, 1), "A"), (key(30, 2), "E")];
        let closing = vec![
            (key(30, 1), "conflicting-closing"),
            (key(30, 3), "unrelated-closing"),
        ];
        let (entries, conflicts) = merge_stack_order_preserving_content(live, closing);
        assert_eq!(conflicts, vec![key(30, 1)]);
        let labels = entries
            .into_iter()
            .map(|entry| match entry {
                StackEntry::Live(value) => value,
                StackEntry::Closing(value) => value,
            })
            .collect::<Vec<_>>();
        assert_eq!(labels, ["A", "E", "unrelated-closing"]);
    }

    #[test]
    fn missing_live_key_repair_preserves_closing_slot() {
        let mut slots = vec![("A", 30, Some(key(30, 1))), ("C", 30, None)];
        let closing = vec![key(30, 2)];
        let changed = repair_stack_slots(&mut slots, &closing, &mut || {
            panic!("anchored repair must not consume a fresh tail serial")
        });
        assert!(changed);
        let live = slots
            .iter()
            .filter_map(|(label, _, key)| key.map(|key| (key, *label)))
            .collect::<Vec<_>>();
        assert_eq!(
            labels(merge_stack_order(live, vec![(key(30, 2), "B")])),
            ["A", "B", "C"]
        );
    }

    #[test]
    fn missing_live_key_repair_stays_before_next_live() {
        let mut slots = vec![
            ("A", 30, Some(key(30, 1))),
            ("C", 30, None),
            ("D", 30, Some(key(30, 4))),
        ];
        let closing = vec![key(30, 2)];
        let changed = repair_stack_slots(&mut slots, &closing, &mut || {
            panic!("anchored repair must not consume a fresh tail serial")
        });
        assert!(changed);
        let live = slots
            .iter()
            .filter_map(|(label, _, key)| key.map(|key| (key, *label)))
            .collect::<Vec<_>>();
        assert_eq!(
            labels(merge_stack_order(live, vec![(key(30, 2), "B")])),
            ["A", "B", "C", "D"]
        );
    }

    #[test]
    fn duplicate_live_key_repair_does_not_cross_closing_slot() {
        let mut slots = vec![
            ("A", 30, Some(key(30, 1))),
            ("E", 30, Some(key(30, 1))),
            ("C", 30, Some(key(30, 3))),
        ];
        let closing = vec![key(30, 2)];
        let changed = repair_stack_slots(&mut slots, &closing, &mut || {
            panic!("anchored repair must not consume a fresh tail serial")
        });
        assert!(changed);
        let live = slots
            .iter()
            .filter_map(|(label, _, key)| key.map(|key| (key, *label)))
            .collect::<Vec<_>>();
        assert_eq!(
            labels(merge_stack_order(live, vec![(key(30, 2), "B")])),
            ["A", "B", "E", "C"]
        );
    }

    #[test]
    fn live_closing_key_conflict_is_repaired_on_live_side() {
        let mut slots = vec![("A", 30, Some(key(30, 1))), ("C", 30, Some(key(30, 3)))];
        let closing = vec![key(30, 1)];
        let changed = repair_stack_slots(&mut slots, &closing, &mut || {
            panic!("anchored repair must not consume a fresh tail serial")
        });
        assert!(changed);
        let live = slots
            .iter()
            .filter_map(|(label, _, key)| key.map(|key| (key, *label)))
            .collect::<Vec<_>>();
        assert_eq!(
            labels(merge_stack_order(live, vec![(key(30, 1), "B")])),
            ["B", "A", "C"]
        );
    }

    #[test]
    fn duplicate_live_keys_keep_all_live_content() {
        let live = vec![(key(30, 1), "A"), (key(30, 1), "E")];
        let closing = vec![
            (key(30, 1), "conflicting-closing"),
            (key(30, 3), "unrelated-closing"),
        ];
        let (entries, conflicts) = merge_stack_order_preserving_content(live, closing);
        assert_eq!(conflicts, vec![key(30, 1)]);
        let labels = entries
            .into_iter()
            .map(|entry| match entry {
                StackEntry::Live(value) => value,
                StackEntry::Closing(value) => value,
            })
            .collect::<Vec<_>>();
        assert_eq!(labels, ["A", "E", "unrelated-closing"]);
    }

    #[test]
    fn duplicate_closing_conflict_keeps_only_one_closing_fade() {
        let live = vec![(key(30, 1), "A")];
        let closing = vec![(key(30, 2), "first"), (key(30, 2), "duplicate")];
        let (entries, conflicts) = merge_stack_order_preserving_content(live, closing);
        assert_eq!(conflicts, vec![key(30, 2)]);
        let labels = entries
            .into_iter()
            .map(|entry| match entry {
                StackEntry::Live(value) => value,
                StackEntry::Closing(value) => value,
            })
            .collect::<Vec<_>>();
        assert_eq!(labels, ["A", "first"]);
    }

    #[test]
    fn missing_live_key_uses_space_order_without_dropping_content() {
        let mut entries = vec![
            StackEntry::Live("A"),
            StackEntry::Closing("closing"),
            StackEntry::Live("C"),
        ];
        insert_missing_stack_entries(&mut entries, &["A", "B", "C"], &["B"]);
        let labels = entries
            .into_iter()
            .map(|entry| match entry {
                StackEntry::Live(value) => value,
                StackEntry::Closing(value) => value,
            })
            .collect::<Vec<_>>();
        assert_eq!(labels, ["A", "closing", "B", "C"]);
    }

    #[test]
    fn stack_serial_rolls_over_to_a_new_epoch_without_duplicate_order() {
        let mut registry = WindowRegistry {
            next_stack_serial: StackSerial {
                epoch: 0,
                sequence: u64::MAX,
            },
            ..Default::default()
        };
        let last = registry
            .allocate_stack_serial()
            .expect("last serial in epoch");
        let next = registry
            .allocate_stack_serial()
            .expect("first serial in next epoch");
        assert!(last < next);
        assert_eq!(last.sequence, u64::MAX);
        assert_eq!(next.epoch, 1);
        assert_eq!(next.sequence, 0);
    }

    #[test]
    fn final_stack_serial_is_not_reused() {
        let mut registry = WindowRegistry {
            next_stack_serial: StackSerial {
                epoch: u64::MAX,
                sequence: u64::MAX,
            },
            ..Default::default()
        };
        assert!(registry.allocate_stack_serial().is_some());
        assert!(registry.allocate_stack_serial().is_none());
    }

    #[test]
    fn closing_deadline_is_global_and_independent_of_rendering() {
        let start = std::time::Instant::now();
        let fade = ClosingFade::new_eased(start, 100, crate::anim::Easing::Linear);
        assert!(!fade.expired(start + std::time::Duration::from_millis(99)));
        assert!(fade.expired(start + std::time::Duration::from_millis(100)));
    }

    #[test]
    fn closing_alpha_continues_from_the_mid_animation_snapshot() {
        let start = std::time::Instant::now();
        let fade = ClosingFade::new_eased(start, 1000, crate::anim::Easing::Linear);
        let early = fade.alpha(0.4, start + std::time::Duration::from_millis(100));
        let late = fade.alpha(0.4, start + std::time::Duration::from_millis(200));
        assert!(early < 0.4);
        assert!(late < early);
        assert!(fade.alpha(0.4, start + std::time::Duration::from_millis(1000)) >= 0.0);
    }

    #[test]
    fn window_ids_are_allocated_in_order() {
        let mut registry = WindowRegistry {
            next_window_id: 1,
            ..Default::default()
        };
        assert_eq!(registry.allocate_id(), 1);
        assert_eq!(registry.allocate_id(), 2);
        assert_eq!(registry.next_window_id, 3);
    }

    #[test]
    fn clip_rect_contains_uses_half_open_bounds() {
        let clip = crate::windows::ClipRect {
            x: 10,
            y: 20,
            w: 100,
            h: 50,
        };
        assert!(clip.contains(10.0, 20.0));
        assert!(clip.contains(109.9, 69.9));
        assert!(!clip.contains(110.0, 20.0));
        assert!(!clip.contains(10.0, 70.0));
    }

    #[test]
    fn closing_fade_supports_easing_and_delayed_configure_flush() {
        let start = std::time::Instant::now();
        let fade = ClosingFade::new_eased(
            start,
            100,
            crate::anim::Easing::parse("cubic-bezier(0.22,0.8,0.26,1)"),
        );
        let quarter = fade.alpha(1.0, start + std::time::Duration::from_millis(25));
        let half = fade.alpha(1.0, start + std::time::Duration::from_millis(50));
        assert!(quarter < 1.0 && half < quarter);
        assert!(fade.alpha(1.0, start + std::time::Duration::from_millis(100)) <= 1e-4);
    }

    #[test]
    fn window_id_allocation_saturates_instead_of_panicking() {
        let mut registry = WindowRegistry {
            next_window_id: u32::MAX,
            ..Default::default()
        };
        assert_eq!(registry.allocate_id(), u32::MAX);
        assert_eq!(registry.next_window_id, u32::MAX);
    }
}

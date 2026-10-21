//! ウィンドウ台帳 (surface→ID/サイズ等のメタデータと表示ライフサイクル)。
//! NexusState から分離 (挙動は不変)。

use super::*;

/// ウィンドウの識別・サイズ・状態・スタイル・隠蔽/破棄フェードをまとめる。
#[derive(Default)]
pub(crate) struct WindowRegistry {
    pub(crate) next_window_id: u32,
    pub(crate) window_ids: HashMap<WlSurface, u32>,
    pub(crate) window_sizes: HashMap<WlSurface, (i32, i32)>,
    pub(crate) window_display: HashMap<WlSurface, (i32, i32)>,
    pub(crate) window_procs: HashMap<WlSurface, (i32, String)>,
    pub(crate) hidden_windows: HashMap<u32, (Window, i32, i32)>,
    /// ネイティブ指定 (最小化/別WS) で隠したID (JS由来のhiddenと区別する)
    pub(crate) hidden_by_wm: std::collections::HashSet<u32>,
    pub(crate) window_styles: HashMap<u32, WindowStyle>,
    pub(crate) closing: Vec<ClosingWindow>,
    pub(crate) window_states: HashMap<WlSurface, (bool, bool)>,
}

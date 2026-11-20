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
    /// 復元用の起動argv (`/proc/pid/cmdline`。取得失敗時はcmdを1要素で保持)
    pub(crate) window_argv: HashMap<WlSurface, Vec<String>>,
    pub(crate) hidden_windows: HashMap<u32, (Window, i32, i32)>,
    /// ネイティブ指定 (最小化/別WS) で隠したID (JS由来のhiddenと区別する)
    pub(crate) hidden_by_wm: std::collections::HashSet<u32>,
    pub(crate) window_styles: HashMap<u32, WindowStyle>,
    pub(crate) closing: Vec<ClosingWindow>,
    pub(crate) window_states: HashMap<WlSurface, (bool, bool)>,
}

impl WindowRegistry {
    /// 次のウィンドウIDを採番する。
    pub(crate) fn allocate_id(&mut self) -> u32 {
        let id = self.next_window_id;
        self.next_window_id = self.next_window_id.saturating_add(1);
        id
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
        NexusState::surface_title_appid(tl.wl_surface())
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
    use super::WindowRegistry;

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
    fn window_id_allocation_saturates_instead_of_panicking() {
        let mut registry = WindowRegistry {
            next_window_id: u32::MAX,
            ..Default::default()
        };
        assert_eq!(registry.allocate_id(), u32::MAX);
        assert_eq!(registry.next_window_id, u32::MAX);
    }
}

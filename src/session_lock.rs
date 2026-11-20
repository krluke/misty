//! ext-session-lock-v1 (ロック画面)。ロック中はロック面だけを描画し、
//! コンポジタのホットキーを抑止して入力をロック面へ集中させる。

use std::time::Duration;

use smithay::{
    backend::renderer::{
        element::{
            surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement},
            Kind,
        },
        gles::GlesRenderer,
    },
    output::Output,
    reexports::wayland_server::protocol::wl_output::WlOutput,
    utils::Scale,
    wayland::session_lock::{
        LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker,
    },
};

use crate::NexusState;

/// ロック画面の状態。
#[derive(Debug, Default)]
pub struct LockState {
    /// ロック中か。
    pub locked: bool,
    /// 出力ごとのロック面。
    pub surfaces: Vec<LockSurface>,
}

impl SessionLockHandler for NexusState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.protocols.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        tracing::info!("session locked");
        self.session_lock.locked = true;
        confirmation.lock();
        // カーソルを隠し、以後の入力はロック面のみへ流す。
        self.cursor_status = smithay::input::pointer::CursorImageStatus::Hidden;
        self.redraw_dirty = true;
    }

    fn unlock(&mut self) {
        tracing::info!("session unlocked");
        self.session_lock.locked = false;
        self.session_lock.surfaces.clear();
        self.cursor_status = smithay::input::pointer::CursorImageStatus::default_named();
        self.redraw_dirty = true;
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        if let Some(out) = smithay::output::Output::from_resource(&output) {
            if let Some(mode) = out.current_mode() {
                surface.with_pending_state(|state| {
                    state.size = Some((mode.size.w as u32, mode.size.h as u32).into());
                });
            }
        }
        surface.send_configure();
        self.session_lock.surfaces.retain(|s| s != &surface);
        self.session_lock.surfaces.push(surface.clone());
        crate::set_keyboard_focus(self, Some(surface.wl_surface().clone()));
        self.redraw_dirty = true;
    }
}

/// ロック面の描画要素 (出力全体)。各面は出力サイズで (0,0) に描く。
pub fn render_surfaces(
    state: &NexusState,
    renderer: &mut GlesRenderer,
    scale: Scale<f64>,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    let mut out = Vec::new();
    for surface in &state.session_lock.surfaces {
        if !surface.alive() {
            continue;
        }
        out.extend(render_elements_from_surface_tree::<
            _,
            WaylandSurfaceRenderElement<GlesRenderer>,
        >(
            renderer,
            surface.wl_surface(),
            (0, 0),
            scale,
            1.0,
            Kind::Unspecified,
        ));
    }
    out
}

/// ロック面へframeコールバックを送る。
pub fn send_frames<T: Into<Duration>>(state: &NexusState, output: &Output, time: T) {
    let time = time.into();
    for surface in &state.session_lock.surfaces {
        if surface.alive() {
            smithay::desktop::utils::send_frames_surface_tree(
                surface.wl_surface(),
                output,
                time,
                None,
                |_, _| Some(output.clone()),
            );
        }
    }
}

/// ロック面のうちカーソル下にあるもの (全画面なので通常は先頭)。
pub fn target_surface(state: &NexusState) -> Option<LockSurface> {
    state
        .session_lock
        .surfaces
        .iter()
        .find(|s| s.alive())
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::LockState;

    #[test]
    fn lock_state_starts_unlocked_without_surfaces() {
        let state = LockState::default();
        assert!(!state.locked);
        assert!(state.surfaces.is_empty());
    }
}

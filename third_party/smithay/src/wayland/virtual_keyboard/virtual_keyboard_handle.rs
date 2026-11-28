use std::os::unix::io::OwnedFd;
use std::{
    fmt,
    sync::{Arc, Mutex},
};

use tracing::debug;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::Error::NoKeymap;
use wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::{
    self, ZwpVirtualKeyboardV1,
};
use wayland_server::{
    backend::ClientId,
    protocol::wl_keyboard::{KeyState as WlKeyState, KeymapFormat},
    Client, DataInit, Dispatch, DisplayHandle, Resource,
};
use xkbcommon::xkb;

use crate::input::keyboard::{
    KeyboardTarget, Keycode, KeymapFile, Keysym, ModifiersState, VirtualKeyboardKeyEvent,
};
use crate::{
    backend::input::KeyState,
    input::{Seat, SeatHandler},
    utils::SERIAL_COUNTER,
    wayland::seat::{keyboard::for_each_focused_kbds, WaylandFocus},
};

use super::VirtualKeyboardManagerState;

#[derive(Debug, Default)]
pub(crate) struct VirtualKeyboard {
    state: Option<VirtualKeyboardState>,
}

struct VirtualKeyboardState {
    keymap: KeymapFile,
    mods: ModifiersState,
    state: xkb::State,
}

impl fmt::Debug for VirtualKeyboardState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VirtualKeyboardState")
            .field("keymap", &self.keymap)
            .field("mods", &self.mods)
            .field("state", &self.state.get_raw_ptr())
            .finish()
    }
}

/// Resolve a virtual-keyboard key event using the client's keymap.
///
/// The pressed-key state is updated before resolving the keysym, matching the
/// physical-keyboard path in [`KeyboardHandle::input`]. This makes modifier
/// keys and keys pressed while a modifier is held resolve consistently.
fn virtual_key_event(
    vk_state: &mut VirtualKeyboardState,
    raw_keycode: u32,
    state: KeyState,
) -> VirtualKeyboardKeyEvent {
    let keycode = Keycode::new(raw_keycode.saturating_add(8));

    let keycode_is_valid = {
        let keymap = vk_state.state.get_keymap();
        keycode >= keymap.min_keycode() && keycode <= keymap.max_keycode()
    };
    if keycode_is_valid {
        let direction = match state {
            KeyState::Pressed => xkb::KeyDirection::Down,
            KeyState::Released => xkb::KeyDirection::Up,
        };
        vk_state.state.update_key(keycode, direction);
        vk_state.mods.update_with(&vk_state.state);
    }

    let keysym = vk_state.state.key_get_one_sym(keycode);
    let raw_keysym = raw_latin_sym_or_raw_current_sym(&vk_state.state, keycode);

    VirtualKeyboardKeyEvent {
        raw_keycode,
        keycode,
        keysym,
        raw_keysym,
        state,
        modifiers: vk_state.mods,
    }
}

/// Return the unmodified current-layout keysym, preferring an ASCII key from
/// another layout when the current layout has no ASCII representation.
fn raw_latin_sym_or_raw_current_sym(state: &xkb::State, keycode: Keycode) -> Option<Keysym> {
    let keymap = state.get_keymap();
    let effective_layout = state.key_get_layout(keycode);
    let raw_syms = keymap.key_get_syms_by_level(keycode, effective_layout, 0);
    let base_sym = *raw_syms.first()?;

    if base_sym.key_char().map(|ch| ch.is_ascii()).unwrap_or(true) {
        return Some(base_sym);
    }

    for layout in 0..keymap.num_layouts() {
        if layout == effective_layout {
            continue;
        }
        if let Some(keysym) = keymap
            .key_get_syms_by_level(keycode, layout, 0)
            .first()
            .copied()
        {
            if keysym
                .key_char()
                .map(|ch| ch.is_ascii() && !ch.is_ascii_control())
                .unwrap_or(false)
            {
                return Some(keysym);
            }
        }
    }

    Some(base_sym)
}

// This is OK because all parts of `xkb` will remain on the
// same thread
unsafe impl Send for VirtualKeyboard {}

/// Handle to a virtual keyboard instance
#[derive(Debug, Clone, Default)]
pub(crate) struct VirtualKeyboardHandle {
    pub(crate) inner: Arc<Mutex<VirtualKeyboard>>,
}

/// User data of ZwpVirtualKeyboardV1 object
pub struct VirtualKeyboardUserData<D: SeatHandler> {
    pub(super) handle: VirtualKeyboardHandle,
    pub(crate) seat: Seat<D>,
}

impl<D: SeatHandler> fmt::Debug for VirtualKeyboardUserData<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VirtualKeyboardUserData")
            .field("handle", &self.handle)
            .field("seat", &self.seat.arc)
            .finish()
    }
}

impl<D> Dispatch<ZwpVirtualKeyboardV1, VirtualKeyboardUserData<D>, D> for VirtualKeyboardManagerState
where
    D: Dispatch<ZwpVirtualKeyboardV1, VirtualKeyboardUserData<D>>,
    D: SeatHandler + 'static,
    <D as SeatHandler>::KeyboardFocus: WaylandFocus,
{
    fn request(
        user_data: &mut D,
        _client: &Client,
        virtual_keyboard: &ZwpVirtualKeyboardV1,
        request: zwp_virtual_keyboard_v1::Request,
        data: &VirtualKeyboardUserData<D>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, D>,
    ) {
        match request {
            zwp_virtual_keyboard_v1::Request::Keymap { format, fd, size } => {
                update_keymap(data, format, fd, size as usize);
            }
            zwp_virtual_keyboard_v1::Request::Key { time, key, state } => {
                // The virtual-keyboard protocol uses Linux evdev keycodes.
                // Smithay's keyboard model uses XKB keycodes, which are offset
                // by eight.
                let key_state = if state == 1 {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                };

                // Ensure keymap was initialized.
                let mut virtual_data = data.handle.inner.lock().unwrap();
                let vk_state = match virtual_data.state.as_mut() {
                    Some(vk_state) => vk_state,
                    None => {
                        virtual_keyboard.post_error(NoKeymap, "`key` sent before keymap.");
                        return;
                    }
                };

                let event = virtual_key_event(vk_state, key, key_state);
                tracing::debug!(
                    raw_keycode = event.raw_keycode,
                    keycode = event.keycode.raw(),
                    keysym = ?event.keysym,
                    raw_keysym = ?event.raw_keysym,
                    state = ?event.state,
                    modifiers = ?event.modifiers,
                    timestamp = time,
                    "virtual keyboard key event"
                );

                // Ensure virtual keyboard's keymap is active.
                let keyboard_handle = data.seat.get_keyboard().unwrap();
                let mut internal = keyboard_handle.arc.internal.lock().unwrap();
                let focus = internal.focus.as_mut().map(|(focus, _)| focus);
                keyboard_handle.send_keymap(user_data, &focus, &vk_state.keymap, vk_state.mods);
                drop(internal);
                drop(virtual_data);

                // A compositor-owned input surface can consume the event before
                // it reaches the regular wl_keyboard focus. Do not send it to
                // both destinations. The timestamp-aware hook delegates to the
                // original hook by default, preserving existing users.
                if user_data.handle_virtual_keyboard_key_with_timestamp(&event, time) {
                    return;
                }

                let mut internal = keyboard_handle.arc.internal.lock().unwrap();
                let focus = internal.focus.as_mut().map(|(focus, _)| focus);
                if let Some(wl_surface) = focus.and_then(|f| f.wl_surface()) {
                    for_each_focused_kbds(&data.seat, &wl_surface, |kbd| {
                        // This should be wl_keyboard::KeyState, but the protocol does not state
                        // the parameter is an enum.
                        let key_state = if state == 1 {
                            WlKeyState::Pressed
                        } else {
                            WlKeyState::Released
                        };

                        kbd.key(SERIAL_COUNTER.next_serial().0, time, key, key_state);
                    });
                }
            }
            zwp_virtual_keyboard_v1::Request::Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
            } => {
                // Ensure keymap was initialized.
                let mut virtual_data = data.handle.inner.lock().unwrap();
                let state = match virtual_data.state.as_mut() {
                    Some(state) => state,
                    None => {
                        virtual_keyboard.post_error(NoKeymap, "`modifiers` sent before keymap.");
                        return;
                    }
                };

                // Update virtual keyboard's modifier state.
                state
                    .state
                    .update_mask(mods_depressed, mods_latched, mods_locked, 0, 0, group);
                state.mods.update_with(&state.state);

                // Ensure virtual keyboard's keymap is active.
                let keyboard_handle = data.seat.get_keyboard().unwrap();
                let mut internal = keyboard_handle.arc.internal.lock().unwrap();
                let focus = internal.focus.as_mut().map(|(focus, _)| focus);
                let keymap_changed =
                    keyboard_handle.send_keymap(user_data, &focus, &state.keymap, state.mods);

                // Report modifiers change to all keyboards.
                if !keymap_changed {
                    if let Some(focus) = focus {
                        focus.modifiers(&data.seat, user_data, state.mods, SERIAL_COUNTER.next_serial());
                    }
                }
            }
            zwp_virtual_keyboard_v1::Request::Destroy => {
                // Nothing to do
            }
            _ => unreachable!(),
        }
    }

    fn destroyed(
        _state: &mut D,
        _client: ClientId,
        _virtual_keyboard: &ZwpVirtualKeyboardV1,
        _data: &VirtualKeyboardUserData<D>,
    ) {
    }
}

/// Handle the zwp_virtual_keyboard_v1::keymap request.
///
/// The `true` returns when keymap was properly loaded.
fn update_keymap<D>(data: &VirtualKeyboardUserData<D>, format: u32, fd: OwnedFd, size: usize)
where
    D: SeatHandler + 'static,
{
    // Only libxkbcommon compatible keymaps are supported.
    if format != KeymapFormat::XkbV1 as u32 {
        debug!("Unsupported keymap format: {format:?}");
        return;
    }

    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    // SAFETY: we can map the keymap into the memory.
    let new_keymap = match unsafe {
        xkb::Keymap::new_from_fd(
            &context,
            fd,
            size,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
    } {
        Ok(Some(new_keymap)) => new_keymap,
        Ok(None) => {
            debug!("Invalid libxkbcommon keymap");
            return;
        }
        Err(err) => {
            debug!("Could not map the keymap: {err:?}");
            return;
        }
    };

    // Store active virtual keyboard map.
    let mut inner = data.handle.inner.lock().unwrap();
    let mods = inner.state.take().map(|state| state.mods).unwrap_or_default();
    inner.state = Some(VirtualKeyboardState {
        mods,
        keymap: KeymapFile::new(&new_keymap),
        state: xkb::State::new(&new_keymap),
    });
}

#[cfg(test)]
mod tests {
    use super::{virtual_key_event, VirtualKeyboardState};
    use crate::{
        backend::input::KeyState,
        input::keyboard::{KeymapFile, Keysym},
    };
    use xkbcommon::xkb;

    fn test_state() -> VirtualKeyboardState {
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
        .expect("compile test keymap");
        VirtualKeyboardState {
            keymap: KeymapFile::new(&keymap),
            mods: Default::default(),
            state: xkb::State::new(&keymap),
        }
    }

    #[test]
    fn key_event_uses_evdev_offset_and_resolves_modifiers() {
        let mut state = test_state();

        let a = virtual_key_event(&mut state, 30, KeyState::Pressed);
        assert_eq!(a.raw_keycode, 30);
        assert_eq!(a.keycode.raw(), 38);
        assert_eq!(a.keysym, Keysym::new(xkb::keysyms::KEY_a));
        assert_eq!(a.raw_keysym, Some(Keysym::new(xkb::keysyms::KEY_a)));
        assert!(!a.modifiers.shift);

        let shift = virtual_key_event(&mut state, 42, KeyState::Pressed);
        assert_eq!(shift.keycode.raw(), 50);
        assert_eq!(shift.keysym, Keysym::new(xkb::keysyms::KEY_Shift_L));
        assert!(shift.modifiers.shift);

        let shifted_a = virtual_key_event(&mut state, 30, KeyState::Pressed);
        assert_eq!(shifted_a.keysym, Keysym::new(xkb::keysyms::KEY_A));
        assert_eq!(shifted_a.raw_keysym, Some(Keysym::new(xkb::keysyms::KEY_a)));
        assert!(shifted_a.modifiers.shift);

        let shifted_release = virtual_key_event(&mut state, 30, KeyState::Released);
        assert_eq!(shifted_release.keysym, Keysym::new(xkb::keysyms::KEY_A));
        assert!(shifted_release.modifiers.shift);

        let shift_release = virtual_key_event(&mut state, 42, KeyState::Released);
        assert_eq!(shift_release.keysym, Keysym::new(xkb::keysyms::KEY_Shift_L));
        assert!(!shift_release.modifiers.shift);
    }
}

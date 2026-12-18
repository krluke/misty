# Smithay 0.7.0 local patch

This directory contains the crates.io source of Smithay 0.7.0, with Misty
patches in three areas: xdg-shell protocol validation, ordered text-input /
input-method lifecycle support for internal overlay routing, and a virtual-
keyboard event hook for compositor-specific key routing.

## Upstream origin

- Crate: <https://crates.io/crates/smithay/0.7.0>
- Repository: <https://github.com/Smithay/smithay>
- Upstream commit recorded by crates.io: `a166cf4c94b5aedc332a65aa1dd753e8148829c3`
- crates.io archive SHA-256: `740cea6927892bc182d5bf70c8f79806c8bc9f68f2fb96e55a30be171b63af98`
- License: MIT; the upstream `LICENSE.txt` is preserved unchanged.

The crates.io archive was extracted without modification. The upstream `.github/`
directory and crate-local `Cargo.lock` are omitted because they are not needed
to build the vendored dependency; the upstream examples and benches are
retained because the normalized `Cargo.toml` declares those targets.

## Local patch

The upstream source is otherwise unchanged.

- `src/wayland/shell/xdg/handlers/wm_base.rs`: `xdg_wm_base.get_xdg_surface`
  now checks the `wl_surface` compositor role before creating the
  `xdg_surface`. A surface with any existing role is rejected with
  `xdg_wm_base.error.role`.
- `src/wayland/shell/xdg/handlers/surface.rs`: `xdg_surface.get_toplevel` and
  `xdg_surface.get_popup` now reject a second live role object with
  `xdg_surface.error.already_constructed`. The check returns before changing
  the active-role state, so the existing role remains marked active. The
  existing role-object destroy handlers still clear that state, allowing the
  same role to be legally recreated after the previous role object is
  destroyed.
- `src/wayland/text_input/mod.rs`, `text_input_handle.rs`: adds the seat-bound
  `TextInputSeat::set_text_input_focus_with_enter_leave` and
  `set_keyboard_focus_override` APIs. The transition deactivates the input
  method, leaves every text-input object which received `enter`, clears the
  active text-input object and pending state, changes the focus, and enters the
  new client. Focus sessions are tracked by a generation as well as surface
  identity. Requests received after `leave` are rejected, and a callback which
  re-enters the transition cannot interleave a second event sequence.
- `src/wayland/seat/keyboard.rs`: honors the keyboard-focus override while
  Misty routes text input to its internal overlay client. Ordinary keyboard
  focus may remain on an application surface; an explicit text-input focus
  transition still runs in protocol order.
- `src/wayland/input_method/input_method_handle.rs`,
  `input_method_keyboard_grab.rs`: only one input method may drive a seat. A
  newcomer receives `unavailable` and remains inert. Its keyboard-grab
  resource is isolated from the active input method, so destroying or releasing
  it cannot release the active grab. A grab is unset only when the destroyed
  resource is the current owner.
- `src/input/mod.rs`, `src/input/keyboard/mod.rs`,
  `src/wayland/virtual_keyboard/virtual_keyboard_handle.rs`: virtual-keyboard
  events are exposed through the default
  `SeatHandler::handle_virtual_keyboard_key` hook. The hook receives the raw
  Linux evdev code, the corresponding XKB keycode, the keysym and modifiers
  resolved after keymap state updates, and the press/release state. Returning
  `true` suppresses the normal application `wl_keyboard` delivery. A second
  default hook, `SeatHandler::handle_virtual_keyboard_key_with_timestamp`, also
  receives the protocol timestamp. Its default implementation delegates to the
  original hook, so existing Smithay users remain source-compatible and keep
  receiving events through that hook. The virtual-keyboard handler logs the
  timestamp as well.

The text-input focus transition is an ordered protocol transition, not an
atomic operation: deactivate, leave / active-object clear, focus change, and
enter. The public API obtains both handles from the same seat so text-input and
input-method state from different seats cannot be mixed.

These patches do not change the `LayerMap` rounding order. The F5
fractional-scale maximum-1px limitation therefore remains unchanged.

The root `Cargo.toml` selects this copy with
`[patch.crates-io] smithay = { path = "third_party/smithay" }`.

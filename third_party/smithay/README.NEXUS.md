# Smithay 0.7.0 local patch

This directory contains the crates.io source of Smithay 0.7.0, with a small
xdg-shell protocol-validation patch applied by Nexus.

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

The root `Cargo.toml` selects this copy with
`[patch.crates-io] smithay = { path = "third_party/smithay" }`.

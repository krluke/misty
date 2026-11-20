//! zwlr-output-management-v1 (wlr-protocols)。
//!
//! マルチモニタの実行時設定。head/mode の広告 (読み出し) と、
//! configuration の apply/test (位置/スケール/回転/有効・無効/モード) に対応する。
//!
//! 制限:
//! - global は version 1 を広告する (make/model/serial/adaptive-sync は未提供)。
//! - `set_mode`/`set_custom_mode` はコンポジタ状態と wl_output イベントのみ更新し、
//!   DRM のハードウェアモード切替までは配線していない。
//! - 設定変更後の能動的な再広告 (hotplug ブロードキャスト) は未対応。
//!   クライアントは再 bind で最新状態を取得する。

use std::sync::{Arc, Mutex};

use smithay::{
    output::{Mode, Output, Scale, WeakOutput},
    reexports::{
        wayland_protocols_wlr::output_management::v1::server::{
            zwlr_output_configuration_head_v1::{self, ZwlrOutputConfigurationHeadV1},
            zwlr_output_configuration_v1::{self, ZwlrOutputConfigurationV1},
            zwlr_output_head_v1::{self, ZwlrOutputHeadV1},
            zwlr_output_manager_v1::{self, ZwlrOutputManagerV1},
            zwlr_output_mode_v1::{self, ZwlrOutputModeV1},
        },
        wayland_server::{
            backend::GlobalId, protocol::wl_output::Transform as WlTransform, Client, DataInit,
            Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Logical, Physical, Point, Size, Transform, SERIAL_COUNTER},
};

use crate::NexusState;

const VERSION: u32 = 1;

/// グローバル保持用 (Dropで global が消えるため Protocols が保持する)。
#[derive(Debug)]
pub struct OutputManagementState {
    #[allow(dead_code)]
    global: GlobalId,
}

impl OutputManagementState {
    pub fn new(display: &DisplayHandle) -> Self {
        let global = display.create_global::<NexusState, ZwlrOutputManagerV1, _>(VERSION, ());
        Self { global }
    }
}

/// `zwlr_output_head_v1` のオブジェクトデータ (どの出力か)。
struct HeadData {
    output: WeakOutput,
}

/// `zwlr_output_mode_v1` のオブジェクトデータ。
struct ModeData {
    mode: Mode,
}

/// 1つの head に対する構成設定 (未設定は現状維持)。
#[derive(Default, Clone)]
struct HeadSettings {
    mode: Option<Mode>,
    position: Option<(i32, i32)>,
    transform: Option<Transform>,
    scale: Option<f64>,
}

/// custom modeの不正な寸法を最小1pxへ補正する。
fn custom_mode(width: i32, height: i32, refresh: i32) -> Mode {
    Mode {
        size: Size::<i32, Physical>::from((width.max(1), height.max(1))),
        refresh,
    }
}

/// wl_output.transform → smithay Transform。
fn wl_to_transform(t: WlTransform) -> Transform {
    match t {
        WlTransform::Normal => Transform::Normal,
        WlTransform::_90 => Transform::_90,
        WlTransform::_180 => Transform::_180,
        WlTransform::_270 => Transform::_270,
        WlTransform::Flipped => Transform::Flipped,
        WlTransform::Flipped90 => Transform::Flipped90,
        WlTransform::Flipped180 => Transform::Flipped180,
        WlTransform::Flipped270 => Transform::Flipped270,
        _ => Transform::Normal,
    }
}

/// 1つの configuration オブジェクトが保持する設定。
#[derive(Default)]
struct ConfigState {
    enabled: Vec<(WeakOutput, HeadSettings)>,
    disabled: Vec<WeakOutput>,
}

/// `zwlr_output_configuration_v1` のオブジェクトデータ。
struct ConfigData {
    shared: Arc<Mutex<ConfigState>>,
}

/// `zwlr_output_configuration_head_v1` のオブジェクトデータ。
struct ConfigHeadData {
    shared: Arc<Mutex<ConfigState>>,
    /// `ConfigState::enabled` のどの要素を更新するか。
    index: usize,
}

/// 1つの出力の head/mode を広告する。
fn advertise_output(
    client: &Client,
    dh: &DisplayHandle,
    manager: &ZwlrOutputManagerV1,
    output: &Output,
) {
    let Ok(head) = client.create_resource::<ZwlrOutputHeadV1, HeadData, NexusState>(
        dh,
        VERSION,
        HeadData {
            output: output.downgrade(),
        },
    ) else {
        return;
    };
    manager.head(&head);

    head.name(output.name());
    head.description(output.description());
    let phys = output.physical_properties();
    if phys.size.w > 0 && phys.size.h > 0 {
        head.physical_size(phys.size.w, phys.size.h);
    }

    let current = output.current_mode();
    let preferred = output.preferred_mode();
    let mut current_res = None;
    for mode in output.modes() {
        let Ok(mres) = client.create_resource::<ZwlrOutputModeV1, ModeData, NexusState>(
            dh,
            VERSION,
            ModeData { mode },
        ) else {
            continue;
        };
        head.mode(&mres);
        mres.size(mode.size.w, mode.size.h);
        mres.refresh(mode.refresh);
        if Some(mode) == preferred {
            mres.preferred();
        }
        if Some(mode) == current {
            current_res = Some(mres);
        }
    }
    head.enabled(1);
    if let Some(m) = current_res {
        head.current_mode(&m);
    }
    let loc = output.current_location();
    head.position(loc.x, loc.y);
    head.transform(output.current_transform().into());
    head.scale(output.current_scale().fractional_scale());
}

impl GlobalDispatch<ZwlrOutputManagerV1, ()> for NexusState {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<ZwlrOutputManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let outputs: Vec<Output> = state.space.outputs().cloned().collect();
        for output in &outputs {
            advertise_output(client, dh, &manager, output);
        }
        let serial: u32 = SERIAL_COUNTER.next_serial().into();
        manager.done(serial);
    }
}

impl Dispatch<ZwlrOutputManagerV1, ()> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputManagerV1,
        request: zwlr_output_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_manager_v1::Request::CreateConfiguration { id, serial: _ } => {
                let shared = Arc::new(Mutex::new(ConfigState::default()));
                data_init.init(id, ConfigData { shared });
            }
            zwlr_output_manager_v1::Request::Stop => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputHeadV1, HeadData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputHeadV1,
        request: zwlr_output_head_v1::Request,
        _data: &HeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // release は version 3 以降。version 1 では届かない。
        if let zwlr_output_head_v1::Request::Release = request {}
    }
}

impl Dispatch<ZwlrOutputModeV1, ModeData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputModeV1,
        request: zwlr_output_mode_v1::Request,
        _data: &ModeData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_output_mode_v1::Request::Release = request {}
    }
}

impl Dispatch<ZwlrOutputConfigurationV1, ConfigData> for NexusState {
    fn request(
        state: &mut Self,
        _client: &Client,
        config: &ZwlrOutputConfigurationV1,
        request: zwlr_output_configuration_v1::Request,
        data: &ConfigData,
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_configuration_v1::Request::EnableHead { id, head } => {
                let Some(head_data) = head.data::<HeadData>() else {
                    return;
                };
                let output = head_data.output.clone();
                let index = match data.shared.lock() {
                    Ok(mut s) => {
                        s.enabled.push((output.clone(), HeadSettings::default()));
                        s.enabled.len() - 1
                    }
                    Err(_) => return,
                };
                data_init.init(
                    id,
                    ConfigHeadData {
                        shared: data.shared.clone(),
                        index,
                    },
                );
            }
            zwlr_output_configuration_v1::Request::DisableHead { head } => {
                if let Some(head_data) = head.data::<HeadData>() {
                    if let Ok(mut s) = data.shared.lock() {
                        s.disabled.push(head_data.output.clone());
                    }
                }
            }
            zwlr_output_configuration_v1::Request::Apply => {
                apply_configuration(state, &data.shared, false, config);
            }
            zwlr_output_configuration_v1::Request::Test => {
                apply_configuration(state, &data.shared, true, config);
            }
            zwlr_output_configuration_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZwlrOutputConfigurationHeadV1, ConfigHeadData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZwlrOutputConfigurationHeadV1,
        request: zwlr_output_configuration_head_v1::Request,
        data: &ConfigHeadData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_output_configuration_head_v1::Request::SetMode { mode } => {
                if let Some(md) = mode.data::<ModeData>() {
                    let mode = md.mode;
                    update_settings(data, |s| s.mode = Some(mode));
                }
            }
            zwlr_output_configuration_head_v1::Request::SetCustomMode {
                width,
                height,
                refresh,
            } => {
                let mode = custom_mode(width, height, refresh);
                update_settings(data, |s| s.mode = Some(mode));
            }
            zwlr_output_configuration_head_v1::Request::SetPosition { x, y } => {
                update_settings(data, |s| s.position = Some((x, y)));
            }
            zwlr_output_configuration_head_v1::Request::SetTransform { transform } => {
                let t = transform
                    .into_result()
                    .map(wl_to_transform)
                    .unwrap_or(Transform::Normal);
                update_settings(data, |s| s.transform = Some(t));
            }
            zwlr_output_configuration_head_v1::Request::SetScale { scale } if scale > 0.0 => {
                update_settings(data, |s| s.scale = Some(scale));
            }
            _ => {}
        }
    }
}

fn update_settings(data: &ConfigHeadData, f: impl FnOnce(&mut HeadSettings)) {
    if let Ok(mut s) = data.shared.lock() {
        if let Some(entry) = s.enabled.get_mut(data.index) {
            f(&mut entry.1);
        }
    }
}

/// configuration を検証 (test) または適用 (apply) する。
fn apply_configuration(
    state: &mut NexusState,
    shared: &Arc<Mutex<ConfigState>>,
    test: bool,
    config: &ZwlrOutputConfigurationV1,
) {
    let Ok(s) = shared.lock() else {
        config.failed();
        return;
    };
    // 出力が消えていたら失敗させる。
    if s.enabled.iter().any(|(w, _)| w.upgrade().is_none()) {
        config.failed();
        return;
    }
    if test {
        config.succeeded();
        return;
    }
    let enabled = s.enabled.clone();
    let disabled = s.disabled.clone();
    drop(s);

    for (weak, settings) in &enabled {
        let Some(output) = weak.upgrade() else {
            config.failed();
            return;
        };
        let scale = settings.scale.filter(|v| *v > 0.0).map(Scale::Fractional);
        let loc: Option<Point<i32, Logical>> = settings.position.map(Point::from);
        output.change_current_state(settings.mode, settings.transform, scale, loc);
        state
            .space
            .map_output(&output, loc.unwrap_or_else(|| output.current_location()));
    }
    for weak in &disabled {
        if let Some(output) = weak.upgrade() {
            state.space.unmap_output(&output);
        }
    }
    // 無効化した出力のオーバーレイ状態を捨てる。
    let live: Vec<String> = state.space.outputs().map(|o| o.name()).collect();
    state.overlay.prune(&live);
    state.layout_dirty = true;
    state.redraw_dirty = true;
    config.succeeded();
}

#[cfg(test)]
mod tests {
    use super::{custom_mode, wl_to_transform};
    use smithay::{
        reexports::wayland_server::protocol::wl_output::Transform as WlTransform, utils::Transform,
    };

    #[test]
    fn wayland_transforms_map_to_smithay() {
        assert_eq!(wl_to_transform(WlTransform::Normal), Transform::Normal);
        assert_eq!(wl_to_transform(WlTransform::_90), Transform::_90);
        assert_eq!(wl_to_transform(WlTransform::_180), Transform::_180);
        assert_eq!(wl_to_transform(WlTransform::_270), Transform::_270);
        assert_eq!(wl_to_transform(WlTransform::Flipped), Transform::Flipped);
        assert_eq!(
            wl_to_transform(WlTransform::Flipped90),
            Transform::Flipped90
        );
        assert_eq!(
            wl_to_transform(WlTransform::Flipped180),
            Transform::Flipped180
        );
        assert_eq!(
            wl_to_transform(WlTransform::Flipped270),
            Transform::Flipped270
        );
    }

    #[test]
    fn custom_mode_clamps_dimensions_to_one_pixel() {
        let mode = custom_mode(0, -10, 60_000);
        assert_eq!((mode.size.w, mode.size.h), (1, 1));
        assert_eq!(mode.refresh, 60_000);
    }
}

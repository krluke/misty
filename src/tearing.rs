//! wp-tearing-control-v1 (staging)。クライアントが「ティアリング許容」を
//! ヒントとして表明するためのプロトコル。winitバックエンドは vsync 固定のため
//! ヒントは受理するが描画には反映しない (受理しないとゲーム等が初期化に失敗する)。

use std::sync::atomic::{AtomicBool, Ordering};

use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::{
    wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
    wp_tearing_control_v1::{self, WpTearingControlV1},
};
use smithay::reexports::wayland_server::{
    backend::GlobalId, protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle,
    GlobalDispatch, New, WEnum,
};

use crate::NexusState;

/// ティアリング制御オブジェクトのユーザーデータ。
#[derive(Debug)]
pub struct TearingControlUserData {
    /// 対象サーフェス。
    #[allow(dead_code)]
    pub surface: WlSurface,
    /// 現在のヒントが `async` か。
    pub is_async: AtomicBool,
}

/// tearing-control グローバル。
#[derive(Debug, Clone)]
pub struct TearingControlState {
    global: GlobalId,
}

impl TearingControlState {
    /// グローバルを登録する。
    pub fn new(display: &DisplayHandle) -> Self {
        let global = display.create_global::<NexusState, WpTearingControlManagerV1, _>(1, ());
        Self { global }
    }

    /// グローバルID。
    #[allow(dead_code)]
    pub fn global(&self) -> GlobalId {
        self.global.clone()
    }
}

impl GlobalDispatch<WpTearingControlManagerV1, ()> for NexusState {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WpTearingControlManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpTearingControlManagerV1, ()> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _manager: &WpTearingControlManagerV1,
        request: wp_tearing_control_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } = request {
            data_init.init(
                id,
                TearingControlUserData {
                    surface,
                    is_async: AtomicBool::new(false),
                },
            );
        }
    }
}

/// presentation hintがasync (vsync無効) 指定かを判定する。
fn presentation_hint_is_async(hint: WEnum<wp_tearing_control_v1::PresentationHint>) -> bool {
    matches!(
        hint,
        WEnum::Value(wp_tearing_control_v1::PresentationHint::Async)
    )
}

impl Dispatch<WpTearingControlV1, TearingControlUserData> for NexusState {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _control: &WpTearingControlV1,
        request: wp_tearing_control_v1::Request,
        data: &TearingControlUserData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_tearing_control_v1::Request::SetPresentationHint { hint } = request {
            // vsync=0, async=1。winitはvsync固定なのでヒントは保存のみ。
            let is_async = presentation_hint_is_async(hint);
            data.is_async.store(is_async, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::presentation_hint_is_async;
    use smithay::{
        reexports::wayland_protocols::wp::tearing_control::v1::server::wp_tearing_control_v1::PresentationHint,
        reexports::wayland_server::WEnum,
    };

    #[test]
    fn only_async_presentation_hint_sets_async_flag() {
        assert!(presentation_hint_is_async(WEnum::Value(
            PresentationHint::Async
        )));
        assert!(!presentation_hint_is_async(WEnum::Value(
            PresentationHint::Vsync
        )));
        assert!(!presentation_hint_is_async(WEnum::Unknown(99)));
    }
}

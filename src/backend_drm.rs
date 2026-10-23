//! 実機DRM/GBM/libinput/sessionバックエンドの足場。
//!
//! `--features drm` でのみコンパイルされる。既定 (winit) ビルドには含まれない。
//! 現状はバックエンド選択と前提チェックのみで、描画ループは未実装
//! (実DRM seat/出力が無い環境では検証できないため)。実装時はSmithayの
//! `backend::drm::output::DrmOutputManager` + `GpuManager<GbmGlesBackend>` +
//! `LibinputInputBackend` を組み合わせ、`NexusState` の描画を共有する。
//!
//! 有効化: `NEXUS_BACKEND=drm cargo run --features drm`

use anyhow::{anyhow, Result};

/// DRMバックエンドで起動する。現状は前提確認のみ (未実装)。
pub(crate) fn run() -> Result<()> {
    // 前提: libseatセッション / DRMノード / libinput。ここでは存在だけ確認する。
    let has_drm = std::path::Path::new("/dev/dri").exists();
    if !has_drm {
        return Err(anyhow!(
            "DRM backend requested but /dev/dri is unavailable (seat/DRM環境が必要)"
        ));
    }
    Err(anyhow!(
        "DRM backend is not implemented yet (scaffold only); use the winit backend (NEXUS_BACKEND unset)"
    ))
}

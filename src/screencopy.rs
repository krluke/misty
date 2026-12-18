//! zwlr-screencopy-v1 (wlr-protocols)。出力フレームをクライアントの
//! wl_shm バッファへコピーする。描画直後のフレームバッファを読み出して
//! 転送するため、シーンを二度描画しない。
//!
//! 制限:
//! - wl_shm (Xrgb8888/Argb8888) のみ対応。dmabuf コピーは未対応。
//! - カーソルは常に含まれる (`overlay_cursor` は v3 で非推奨)。
//! - 出力は scale=1 を前提とする (winit バックエンド)。

use std::time::{SystemTime, UNIX_EPOCH};

/// 保留中のキャプチャ要求の上限。描画前に無制限に溜まると資源枯渇するため。
const MAX_SCREENCOPY_PENDING: usize = 64;

use smithay::{
    backend::renderer::{
        gles::{GlesRenderer, GlesTarget},
        ExportMem, Texture, TextureMapping,
    },
    output::Output,
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, Flags, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            backend::GlobalId,
            protocol::{wl_buffer::WlBuffer, wl_shm},
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Buffer as BufferCoord, Rectangle},
    wayland::shm::with_buffer_contents_mut,
};

use crate::MistyState;

/// コピー待ちのフレーム。
pub struct PendingFrame {
    /// クライアント側のフレームオブジェクト。
    pub frame: ZwlrScreencopyFrameV1,
    /// `copy` で指定されたバッファ (未指定なら待機)。
    pub buffer: Option<WlBuffer>,
    /// コピー範囲 (バッファ座標)。
    pub region: Rectangle<i32, BufferCoord>,
    /// `copy_with_damage` で要求されたか (ready前にdamageを送る)。
    pub with_damage: bool,
    /// 要求された出力名。複数出力あるとき、その出力の描画内容的ち返す。
    pub output: String,
}

/// screencopy グローバル。
#[derive(Debug, Clone)]
pub struct ScreencopyState {
    #[allow(dead_code)]
    global: GlobalId,
}

impl ScreencopyState {
    /// グローバルを登録する (version 3)。
    pub fn new(display: &DisplayHandle) -> Self {
        let global = display.create_global::<MistyState, ZwlrScreencopyManagerV1, _>(3, ());
        Self { global }
    }
}

/// 出力の描画サイズ (物理px)。
///
/// `mode.size` は既に物理px (描画バッファと同じ大きさ) なので、
/// 整数 scale を掛けてはならない。fractional scale (1.5) のとき
/// 整数化すると 2 倍になり、クライアント (grim 等) に実バッファの
/// 2 倍サイズを案内して範囲外読み出しになる。
fn output_size(output: &Output) -> Option<(u32, u32)> {
    let mode = output.current_mode()?;
    Some((mode.size.w.max(1) as u32, mode.size.h.max(1) as u32))
}

fn send_buffer_info(frame: &ZwlrScreencopyFrameV1, width: u32, height: u32) {
    let stride = width.saturating_mul(4);
    frame.buffer(wl_shm::Format::Xrgb8888, width, height, stride);
    if frame.version() >= 3 {
        frame.buffer_done();
    }
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for MistyState {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for MistyState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _manager: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                overlay_cursor: _,
                output,
            } => {
                let frame = data_init.init(frame, ());
                let Some(output) = Output::from_resource(&output) else {
                    frame.failed();
                    return;
                };
                let Some((width, height)) = output_size(&output) else {
                    frame.failed();
                    return;
                };
                if state.screencopy_frames.len() >= MAX_SCREENCOPY_PENDING {
                    frame.failed();
                    return;
                }
                send_buffer_info(&frame, width, height);
                state.screencopy_frames.push(PendingFrame {
                    frame,
                    buffer: None,
                    region: Rectangle::from_size((width as i32, height as i32).into()),
                    with_damage: false,
                    output: output.name().to_string(),
                });
            }
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                overlay_cursor: _,
                output,
                x,
                y,
                width,
                height,
            } => {
                let frame = data_init.init(frame, ());
                let Some(output) = Output::from_resource(&output) else {
                    frame.failed();
                    return;
                };
                let Some((out_w, out_h)) = output_size(&output) else {
                    frame.failed();
                    return;
                };
                let region = clamp_region(x, y, width, height, out_w, out_h);
                if region.size.w <= 0 || region.size.h <= 0 {
                    frame.failed();
                    return;
                }
                if state.screencopy_frames.len() >= MAX_SCREENCOPY_PENDING {
                    frame.failed();
                    return;
                }
                send_buffer_info(&frame, region.size.w as u32, region.size.h as u32);
                state.screencopy_frames.push(PendingFrame {
                    frame,
                    buffer: None,
                    region,
                    with_damage: false,
                    output: output.name().to_string(),
                });
            }
            zwlr_screencopy_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

fn clamp_region(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    out_w: u32,
    out_h: u32,
) -> Rectangle<i32, BufferCoord> {
    if width <= 0 || height <= 0 {
        return Rectangle::from_size((0, 0).into());
    }
    let x0 = x.max(0).min(out_w as i32);
    let y0 = y.max(0).min(out_h as i32);
    let x1 = (x.saturating_add(width)).max(0).min(out_w as i32);
    let y1 = (y.saturating_add(height)).max(0).min(out_h as i32);
    Rectangle::new((x0, y0).into(), ((x1 - x0).max(0), (y1 - y0).max(0)).into())
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for MistyState {
    fn request(
        state: &mut Self,
        _client: &Client,
        frame: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let (buffer, with_damage) = match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => (buffer, false),
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => (buffer, true),
            zwlr_screencopy_frame_v1::Request::Destroy => {
                state
                    .screencopy_frames
                    .retain(|p| p.frame.id() != frame.id());
                return;
            }
            _ => return,
        };
        let Some(pending) = state
            .screencopy_frames
            .iter_mut()
            .find(|p| p.frame.id() == frame.id())
        else {
            return;
        };
        if pending.buffer.is_some() {
            frame.post_error(
                zwlr_screencopy_frame_v1::Error::AlreadyUsed,
                "frame already has a buffer",
            );
            return;
        }
        pending.buffer = Some(buffer);
        pending.with_damage = with_damage;
        // 次の描画でコピーする。
        state.redraw_dirty = true;
    }
}

/// 要求された出力が、今描画中の出力と一致するか。
///
/// 複数出力あるとき、screencopy の要求は指定された出力の絵を返す必要が
/// ある ( Grim の `-o` 等)。一致判定だけ󰁉ここへ切り出す。
fn output_matches(requested: &str, current: &str) -> bool {
    requested == current
}

/// 描画後に呼び、待機中の screencopy を処理する。
///
/// `framebuffer` は直前に描画したフレームバッファ。読み出しは描画内容を
/// 変更しない。失敗したフレームには `failed` を送る。
/// `output_name` は今描画した出力名。要求された出力が一致するフレームだけを
/// 返す (複数出力時、`-o` で指定した出力の絵が返る)。
/// 戻り値は読み出し (copy_framebuffer) を実行したかどうか。
pub fn capture_pending(
    state: &mut MistyState,
    renderer: &mut GlesRenderer,
    framebuffer: &GlesTarget<'_>,
    output_name: &str,
) -> bool {
    if state.screencopy_frames.is_empty() {
        return false;
    }
    let mut captured = false;
    let pending = std::mem::take(&mut state.screencopy_frames);
    let mut keep = Vec::new();
    for mut item in pending {
        // 別出力の要求は、その出力が描画された時点で返す。
        if !output_matches(&item.output, output_name) {
            keep.push(item);
            continue;
        }
        tracing::debug!(
            "screencopy capture: output={} region={}x{}+{}+{} fb={}x{}",
            output_name,
            item.region.size.w,
            item.region.size.h,
            item.region.loc.x,
            item.region.loc.y,
            framebuffer.size().w,
            framebuffer.size().h
        );
        if !item.frame.is_alive() {
            continue;
        }
        let Some(buffer) = item.buffer.take() else {
            keep.push(item);
            continue;
        };
        captured = true;
        match copy_frame(renderer, framebuffer, &item.region, &buffer) {
            Ok(()) => {
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap_or_default();
                item.frame.flags(Flags::YInvert);
                // copy_with_damageではready前にdamageイベントが必要。
                // フレーム間の差分は追跡していないため全領域を返す。
                if item.with_damage && item.frame.version() >= 2 {
                    item.frame.damage(
                        0,
                        0,
                        item.region.size.w.max(0) as u32,
                        item.region.size.h.max(0) as u32,
                    );
                }
                item.frame.ready(
                    (now.as_secs() >> 32) as u32,
                    now.as_secs() as u32,
                    now.subsec_nanos(),
                );
            }
            Err(err) => {
                tracing::warn!("screencopy failed: {err}");
                item.frame.failed();
            }
        }
    }
    state.screencopy_frames = keep;
    captured
}

/// wlr-screencopyのregionは左上原点、glReadPixelsは左下原点。
/// framebuffer高さを使ってyを変換する。
///
/// region の座標加算と framebuffer 高さの減算は checked 演算で行う。
/// 巨大・負の値でも panic や wrap-around を起こさず、frame だけを失敗させる。
fn gl_read_region(
    region: Rectangle<i32, BufferCoord>,
    framebuffer_height: i32,
) -> Result<Rectangle<i32, BufferCoord>, String> {
    let bottom = region
        .loc
        .y
        .checked_add(region.size.h)
        .ok_or_else(|| "region y overflow".to_string())?;
    let gl_y = framebuffer_height
        .checked_sub(bottom)
        .ok_or_else(|| "region y outside framebuffer".to_string())?;
    Ok(Rectangle::new((region.loc.x, gl_y).into(), region.size))
}

/// wl_shm バッファ内の画像領域を安全に検証する。
///
/// `offset` と `stride` はクライアント指定の i32 で、負値や巨大値があり得る。
/// 負値・乗算/加算 overflow・バッファ外アクセスをここで拒否する。
/// 戻り値は `(開始バイト, 画像領域のバイト数)`。
fn checked_buffer_span(
    stride: i32,
    height: usize,
    offset: i32,
    buf_len: usize,
) -> Result<(usize, usize), String> {
    if stride < 0 {
        return Err("invalid negative stride".to_string());
    }
    if offset < 0 {
        return Err("invalid negative offset".to_string());
    }
    let span = (stride as usize)
        .checked_mul(height)
        .ok_or_else(|| "buffer size overflow".to_string())?;
    let start = offset as usize;
    let needed = start
        .checked_add(span)
        .ok_or_else(|| "buffer range overflow".to_string())?;
    if needed > buf_len {
        return Err("buffer overflow".to_string());
    }
    Ok((start, span))
}

/// マッピングの行を宛先のwl_shmバッファへコピーする。
/// `reverse` のとき行順を反転する (マッピングが上端起点のとき、
/// `Flags::YInvert` を付けて送る下端起点バッファへ詰め直すため)。
/// 行ごとの `copy_from_slice` なので、余分な領域全体コピーを作らない。
///
/// 添字計算は checked 演算で行う。呼び出し側が検査し忘れても、不正な
/// stride/offset から UB が発生しないようにする。
fn copy_rows(
    src: &[u8],
    dst: &mut [u8],
    src_stride: usize,
    dst_stride: usize,
    height: usize,
    reverse: bool,
) -> Result<(), String> {
    if height == 0 {
        return Err("empty copy".to_string());
    }
    let src_span = src_stride
        .checked_mul(height)
        .ok_or_else(|| "source size overflow".to_string())?;
    let dst_span = dst_stride
        .checked_mul(height)
        .ok_or_else(|| "destination size overflow".to_string())?;
    if src.len() < src_span {
        return Err("short source mapping".to_string());
    }
    if dst.len() < dst_span {
        return Err("short destination buffer".to_string());
    }
    for row in 0..height {
        let src_row = if reverse { height - 1 - row } else { row };
        let src_start = src_row
            .checked_mul(src_stride)
            .ok_or_else(|| "source row offset overflow".to_string())?;
        let src_end = src_start
            .checked_add(src_stride)
            .ok_or_else(|| "source row end overflow".to_string())?;
        let dst_start = row
            .checked_mul(dst_stride)
            .ok_or_else(|| "destination row offset overflow".to_string())?;
        let dst_end = dst_start
            .checked_add(src_stride)
            .ok_or_else(|| "destination row end overflow".to_string())?;
        dst[dst_start..dst_end].copy_from_slice(&src[src_start..src_end]);
    }
    Ok(())
}

fn copy_frame(
    renderer: &mut GlesRenderer,
    framebuffer: &GlesTarget<'_>,
    region: &Rectangle<i32, BufferCoord>,
    buffer: &WlBuffer,
) -> Result<(), String> {
    let fb_size = framebuffer.size();
    if region.loc.x < 0 || region.loc.y < 0 || region.size.w <= 0 || region.size.h <= 0 {
        return Err(format!(
            "invalid region origin {}x{} size {}x{}",
            region.loc.x, region.loc.y, region.size.w, region.size.h
        ));
    }
    // 描画バッファを超える範囲は読めない (範囲外読み出しは未定義値になる)。
    let right = region
        .loc
        .x
        .checked_add(region.size.w)
        .ok_or_else(|| "region x overflow".to_string())?;
    let bottom = region
        .loc
        .y
        .checked_add(region.size.h)
        .ok_or_else(|| "region y overflow".to_string())?;
    if right > fb_size.w || bottom > fb_size.h {
        return Err(format!(
            "region {}x{}+{}+{} exceeds framebuffer {}x{}",
            region.size.w, region.size.h, region.loc.x, region.loc.y, fb_size.w, fb_size.h
        ));
    }
    let fb_height = fb_size.h;
    let read_region = gl_read_region(*region, fb_height)?;
    let mapping = renderer
        .copy_framebuffer(
            framebuffer,
            read_region,
            smithay::backend::allocator::Fourcc::Xrgb8888,
        )
        .map_err(|e| format!("copy_framebuffer: {e}"))?;
    // マッピングが上端起点 (`flipped()==true`) なら行を反転し、
    // 下端起点バッファ + YInvertとして送る (wlrootsと同じ流儀)。
    let reverse = mapping.flipped();
    let src = renderer
        .map_texture(&mapping)
        .map_err(|e| format!("map_texture: {e}"))?;
    let width = usize::try_from(region.size.w).map_err(|_| "invalid region width".to_string())?;
    let height = usize::try_from(region.size.h).map_err(|_| "invalid region height".to_string())?;
    let src_stride = width
        .checked_mul(4)
        .ok_or_else(|| "source stride overflow".to_string())?;
    let src_span = src_stride
        .checked_mul(height)
        .ok_or_else(|| "source size overflow".to_string())?;

    with_buffer_contents_mut(buffer, |ptr, len, data| -> Result<(), String> {
        if data.width < region.size.w || data.height < region.size.h {
            return Err("buffer too small".to_string());
        }
        if !matches!(
            data.format,
            wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888
        ) {
            return Err("unsupported buffer format".to_string());
        }
        let (start, dst_span) = checked_buffer_span(data.stride, height, data.offset, len)?;
        let dst_stride = data.stride as usize;
        if dst_stride < src_stride {
            return Err("invalid stride".to_string());
        }
        if src.len() < src_span {
            return Err("short source mapping".to_string());
        }
        let base = unsafe { ptr.add(start) };
        // 安全性: `checked_buffer_span` が start + dst_stride * height <= len を
        // 保証しているため、base から dst_span バイトは有効な初期化済みメモリ。
        let dst = unsafe { std::slice::from_raw_parts_mut(base, dst_span) };
        copy_rows(src, dst, src_stride, dst_stride, height, reverse)
    })
    .map_err(|e| format!("shm access: {e:?}"))?
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::checked_buffer_span;
    use super::gl_read_region;
    use super::output_matches;
    use super::output_size;
    use smithay::output::{Mode, Output, PhysicalProperties, Scale as OutputScale};
    use smithay::utils::{Buffer as BufferCoord, Rectangle, Transform};

    #[test]
    fn capture_size_is_physical_not_scaled() {
        // fractional scale でも告知するサイズは物理px (描画バッファと同じ)。
        // 整数 scale を掛けると 2 倍になり、範囲外読み出しになる。
        let output = Output::new(
            "test".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: smithay::output::Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        let mode = Mode {
            size: (1920, 1080).into(),
            refresh: 60000,
        };
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(1.5)),
            Some((0, 0).into()),
        );
        assert_eq!(output_size(&output), Some((1920, 1080)));

        output.change_current_state(None, None, Some(OutputScale::Fractional(2.0)), None);
        assert_eq!(output_size(&output), Some((1920, 1080)));
    }

    #[test]
    fn capture_is_routed_to_the_requested_output() {
        // 複数出力時、要求された出力の絵だけが返る (他出力は保留のまま)。
        assert!(output_matches("HDMI-A-1", "HDMI-A-1"));
        assert!(!output_matches("HDMI-A-1", "eDP-1"));
        assert!(!output_matches("eDP-1", "HDMI-A-1"));
    }

    #[test]
    fn gl_region_converts_top_left_to_bottom_left() {
        // 800px高のoutputで上から128..256を読む → GLでは544..672
        let r: Rectangle<i32, BufferCoord> = Rectangle::new((10, 128).into(), (192, 128).into());
        let g = gl_read_region(r, 800).expect("valid region");
        assert_eq!(g.loc.x, 10);
        assert_eq!(g.loc.y, 544);
        assert_eq!(g.size.w, 192);
        assert_eq!(g.size.h, 128);
    }

    #[test]
    fn gl_region_full_frame_is_unchanged() {
        let r: Rectangle<i32, BufferCoord> = Rectangle::new((0, 0).into(), (1280, 800).into());
        let g = gl_read_region(r, 800).expect("valid region");
        assert_eq!(g.loc.y, 0);
    }

    #[test]
    fn gl_region_rejects_coordinate_overflow() {
        let r: Rectangle<i32, BufferCoord> = Rectangle::new((0, i32::MAX).into(), (1, 2).into());
        assert!(gl_read_region(r, i32::MAX).is_err());
    }

    #[test]
    fn copy_rows_reverses_when_flipped() {
        use super::copy_rows;
        // 1px/行、4バイト/px x 高さ2。reverse で行順が入れ替わる。
        let src: [u8; 8] = [3, 3, 3, 3, 1, 1, 1, 1];
        let mut out = [0u8; 8];
        copy_rows(&src, &mut out, 4, 4, 2, true).expect("copy");
        assert_eq!(out, [1, 1, 1, 1, 3, 3, 3, 3]);
    }

    #[test]
    fn copy_rows_keeps_order_and_pads_stride() {
        use super::copy_rows;
        // 1px/行, 宛先stride=8 (4バイトのパディング) で先頭4バイトのみ書く。
        let src: [u8; 8] = [1, 1, 1, 1, 2, 2, 2, 2];
        let mut out = [0u8; 16];
        copy_rows(&src, &mut out, 4, 8, 2, false).expect("copy");
        assert_eq!(&out[0..4], &[1, 1, 1, 1]);
        assert_eq!(&out[8..12], &[2, 2, 2, 2]);
        assert_eq!(&out[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn buffer_span_rejects_negative_client_values() {
        assert!(checked_buffer_span(-1, 1, 0, 4096).is_err());
        assert!(checked_buffer_span(4, 1, -1, 4096).is_err());
    }

    #[test]
    fn buffer_span_rejects_out_of_bounds_and_overflow() {
        assert!(checked_buffer_span(4, 2, 0, 7).is_err());
        assert!(checked_buffer_span(4, usize::MAX, 0, usize::MAX).is_err());
        assert!(checked_buffer_span(1, usize::MAX, 1, usize::MAX).is_err());
    }

    #[test]
    fn buffer_span_accepts_exact_fit() {
        assert_eq!(checked_buffer_span(8, 2, 16, 32), Ok((16, 16)));
    }
}

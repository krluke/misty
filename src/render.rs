//! 描画パイプライン: シーン描画・グリッド/マーク/オーバーレイ/カーソル
//! 描画・スクリーンコピー用オフスクリーン経路。
//! main.rs から分離しただけの純粋な移動 (挙動は不変)。

use super::*;
use crate::ui::UiEngine as _;
use crate::windows::StackEntry;
use smithay::desktop::WindowSurface;

/// render()の失敗理由。ContextLostはバックエンド再作成で回復する可能性がある。
pub(crate) enum RenderError {
    /// EGLコンテキスト/サーフェス喪失 (再作成で回復する可能性あり)
    ContextLost(anyhow::Error),
    /// その他 (bind/draw等のプログラミング由来エラー)
    Other(anyhow::Error),
}

/// screencopy用logical sceneのtransform。
///
/// `wl_output.transform` はmonitorの向きであり、Wayland clientは
/// screencopy bufferをこのtransformで正規化する。従ってcompositor内侧の
/// sceneはtransform前 (logical) の座標系で焼く。
fn winit_logical_transform(_output: &Output) -> Transform {
    Transform::Normal
}

/// 最終Winit framebufferへ描く時のtransform。
///
/// monitor transformを適用した後、Winit/EGLのY反転だけを補正する。
/// この補正はrenderer内だけに留め、`Output::current_transform` へ混ぜない。
fn winit_framebuffer_transform(output: &Output) -> Transform {
    output.current_transform() + Transform::Flipped180
}

/// capture済みoffscreen textureをwindowへblitする時のtexture transform。
///
/// monitor transformはframe levelで適用するため、ここは常にNormalのままに
/// する。90/270度でtexture transformを付けると`render_texture_at`の
/// destination sizeが入れ替わり、window framebuffer外へclipされる。
fn winit_capture_texture_transform() -> Transform {
    Transform::Normal
}

impl std::fmt::Debug for RenderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RenderError::ContextLost(e) => write!(f, "ContextLost({e:?})"),
            RenderError::Other(e) => write!(f, "Other({e:?})"),
        }
    }
}

/// セッションロック中の描画。黒背景の上に各出力のロック面を描くだけ。
fn render_locked(
    state: &mut MistyState,
    backend: &mut smithay::backend::winit::WinitGraphicsBackend<GlesRenderer>,
    output: &Output,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Bind, Frame, Offscreen, Renderer, Texture};
    use smithay::utils::{Buffer, Physical, Size};

    let size: Size<i32, Physical> = backend.window_size();
    let scale = Scale::from(outputs::scale(output));
    let logical_transform = winit_logical_transform(output);
    let framebuffer_transform = winit_framebuffer_transform(output);
    let full = Rectangle::from_size(size);

    {
        let (renderer, mut framebuffer) = backend
            .bind()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("bind: {e:?}")))?;
        let elems: Vec<MistyRenderElement> =
            session_lock::render_surfaces(state, renderer, scale, output)
                .into_iter()
                .map(MistyRenderElement::Surface)
                .collect();

        // Winitのスワップチェーンは内容を保持せず、そのframebufferを直接
        // readするとsurfaceを壊す。lock frameもscreencopyで返せるよう、
        // offscreenへ描いてからそこをcopyし、windowへblitする。
        let buf_size: Size<i32, Buffer> = (size.w, size.h).into();
        let mut texture = match state.tex.screencopy_tex.take() {
            Some(texture) if texture.size() == buf_size => texture,
            _ => renderer
                .create_buffer(Fourcc::Xrgb8888, buf_size)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("offscreen create: {e:?}")))?,
        };
        {
            let mut offscreen = renderer
                .bind(&mut texture)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("offscreen bind: {e:?}")))?;
            {
                let mut frame = renderer
                    .render(&mut offscreen, size, logical_transform)
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
                frame
                    .clear([0.0, 0.0, 0.0, 1.0].into(), &[full])
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("clear: {e:?}")))?;
                for elem in elems.iter() {
                    elem.draw(&mut frame, &[full], scale)
                        .map_err(|e| RenderError::Other(anyhow::anyhow!("locked draw: {e:?}")))?;
                }
                let _syncpoint = frame
                    .finish()
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
            }
            let _ = screencopy::capture_pending(state, renderer, &offscreen, &output.name());
        }

        // monitor transformとWinit/EGLのY反転はframe levelで適用する。
        // texture側へ同じtransformを渡すと90/270度でdestination sizeが
        // 入れ替わり、window framebuffer外へclipされる。
        let mut frame = renderer
            .render(&mut framebuffer, size, framebuffer_transform)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("window render start: {e:?}")))?;
        frame
            .render_texture_at(
                &texture,
                (0, 0).into(),
                1,
                Scale::from(1.0),
                winit_capture_texture_transform(),
                &[full],
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("window blit: {e:?}")))?;
        let _syncpoint = frame
            .finish()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("window finish: {e:?}")))?;
        state.tex.screencopy_tex = Some(texture);
    }
    let full_damage = [full];
    match backend.submit(Some(&full_damage)) {
        Ok(()) => {}
        Err(smithay::backend::SwapBuffersError::ContextLost(e)) => {
            return Err(RenderError::ContextLost(anyhow::anyhow!("submit: {e}")));
        }
        Err(e) => return Err(RenderError::Other(anyhow::anyhow!("submit: {e:?}"))),
    }
    // Winitのswap_buffers成功はdisplay pipelineへのsubmitであり、scan-out完了
    // を保証しない。物理present通知がないbackendで`locked`を送ると、旧normal
    // contentがまだ画面に残っている可能性がある。present evidenceを追加しない
    // ことでrequestをpendingに保ち、期限内に確定できなければ`finished`へ
    // 終端させる。
    backend.window().set_cursor_visible(false);
    Ok(())
}

/// 出力のmodeからpresentation feedback用のrefreshを作る。
///
/// output-managementでは `refresh = 0` (unspecified) が正当なため、
/// 0を固定.refreshへ変換してゼロ除算しない。
fn presentation_refresh(output: &Output) -> Refresh {
    output
        .current_mode()
        .and_then(|mode| {
            if mode.refresh > 0 {
                Some(Refresh::Fixed(Duration::from_secs_f64(
                    1_000f64 / mode.refresh as f64,
                )))
            } else {
                None
            }
        })
        .unwrap_or(Refresh::Unknown)
}

/// 描画内容の変化検出用の高速ハッシュ (FNV-1a)。
/// オーバーレイHTMLの内容+サイズのハッシュ (再レンダリング判定用)。
fn overlay_html_hash(html: &str, size: smithay::utils::Size<i32, smithay::utils::Physical>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    html.hash(&mut h);
    size.w.hash(&mut h);
    size.h.hash(&mut h);
    h.finish()
}

/// 出力1つ分のオーバーレイを更新する。
///
/// - `ov` は出力ごとの状態 (テクスチャ/ハッシュ/アニメ)。
/// - 返す `Some(pixmap)` は新しいテクスチャとして取り込むべき画像。
/// - `None` は既存テクスチャを継続する (再描画不要)。
///
/// 出力ごとに独立した状態を持つため、異なる解像度の出力が複数ある場合も
/// 「毎回HTMLを再描画する」「アニメ判定が出力間で混ざる」ことがない。
///
/// 注: 画面全体のクロスフェードは行わない。差替えは即時反映され、
/// アニメーションはCSS側の `transition`/`@keyframes` に任せる。
/// (Rust側で全画面をブレンドすると、時計更新のような些細なHTML差替えでも
///  全画面フェードになり重すぎる。Blitz移行時に実装が外れていたのと同じ。)
fn update_output_overlay(
    ov: &mut overlay::OutputOverlay,
    ui: &mut ui::blitz::BlitzEngine,
    html: &str,
    size: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale: f64,
    periodic: bool,
    hud_present: bool,
) -> Option<tiny_skia::Pixmap> {
    let hash = overlay_html_hash(html, size);
    let content_changed = hash != ov.html_hash;
    // HUD はポインタ位置等で毎フレーム変わるため、inspect 中は常に再描画する。
    let due = ov.dirty || ov.tex.is_none() || content_changed || hud_present || periodic;
    if !due {
        return None;
    }

    // 1) registry が準備した document を描画する。render中にHTML/viewportを
    // 置換しないため、source/size変更とfocus/IME解除を必ずregistryが観測する。
    let Some(pixmap) = ui.render_current() else {
        tracing::warn!("overlay render failed");
        return None;
    };
    let sig = content_sig(pixmap.data());
    let width = pixmap.width() as usize;
    let height = pixmap.height() as usize;
    let diff = match ov.last_pixels.as_deref() {
        Some(previous) => pixel_diff_bbox(previous, pixmap.data(), width, height),
        None => {
            if width > 0 && height > 0 {
                Some((0, 0, width as i32, height as i32))
            } else {
                None
            }
        }
    };
    ov.html_hash = hash;
    // アニメ検出: フレーム間で内容が変わっていればアニメ扱い (連続描画)。
    // HUDは別engineで描画するため、interactive DOMのdocumentを奪わない。
    let changed = sig != ov.framesig;
    ov.animating = hud_present || changed;
    ov.framesig = sig;
    ov.dirty = ov.animating;
    if diff.is_some() {
        ov.last_pixels = Some(pixmap.data().to_vec());
        ov.last_diff = diff;
    } else {
        ov.last_diff = None;
    }
    // Periodic wakeups and no-op dirty marks that produce identical pixels do not
    // need a texture re-import. The cached texture is still valid (when disabled,
    // callers reset `last_pixels` so re-enabling starts with a full diff).
    if !hud_present && diff.is_none() {
        return None;
    }
    tracing::debug!(
        "overlay render: size={}x{} scale={} pixmap={}x{} diff={:?} html={:?}",
        size.w,
        size.h,
        scale,
        pixmap.width(),
        pixmap.height(),
        ov.last_diff,
        &html[..html.len().min(120)]
    );
    Some(pixmap)
}

/// Bounding box of differing RGBA pixels between two frames.
///
/// Returns `None` when the frames are identical. A size mismatch conservatively
/// returns the full frame rectangle.
pub(crate) fn pixel_diff_bbox(
    previous: &[u8],
    current: &[u8],
    width: usize,
    height: usize,
) -> Option<(i32, i32, i32, i32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let row_bytes = width.saturating_mul(4);
    if previous.len() != row_bytes.saturating_mul(height)
        || current.len() != row_bytes.saturating_mul(height)
    {
        return Some((0, 0, width as i32, height as i32));
    }
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    let mut changed = false;
    for y in 0..height {
        let row = y * row_bytes;
        if previous[row..row + row_bytes] == current[row..row + row_bytes] {
            continue;
        }
        for x in 0..width {
            let offset = row + x * 4;
            if previous[offset..offset + 4] != current[offset..offset + 4] {
                changed = true;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if !changed {
        return None;
    }
    Some((
        min_x as i32,
        min_y as i32,
        (max_x - min_x + 1) as i32,
        (max_y - min_y + 1) as i32,
    ))
}

fn rect_covers(outer: &Rectangle<i32, Physical>, inner: &Rectangle<i32, Physical>) -> bool {
    inner.size.w > 0
        && inner.size.h > 0
        && outer.loc.x <= inner.loc.x
        && outer.loc.y <= inner.loc.y
        && outer.loc.x + outer.size.w >= inner.loc.x + inner.size.w
        && outer.loc.y + outer.size.h >= inner.loc.y + inner.size.h
}

/// Compute which elements are still visible when opaque upper elements fully
/// cover lower elements. Returns a `true` (keep) flag per element.
fn visible_element_mask(
    geometries: &[Rectangle<i32, Physical>],
    opaque: &[Vec<Rectangle<i32, Physical>>],
    alpha: &[f32],
) -> Vec<bool> {
    let mut keep = vec![true; geometries.len()];
    let mut occluders: Vec<Rectangle<i32, Physical>> = Vec::new();
    for index in (0..geometries.len()).rev() {
        let geometry = geometries[index];
        let covered = occluders.iter().any(|rect| rect_covers(rect, &geometry));
        keep[index] = !covered;
        if !covered && alpha.get(index).copied().unwrap_or(1.0) >= 0.999 {
            if let Some(regions) = opaque.get(index) {
                occluders.extend(
                    regions
                        .iter()
                        .copied()
                        .filter(|rect| rect.size.w > 0 && rect.size.h > 0),
                );
            }
        }
    }
    keep
}

/// premultiplied RGBA8 を source-over で `dst` に重ねる (インスペクタ HUD 合成用)。
fn blend_premul_over(dst: &mut [u8], src: &[u8]) {
    let n = dst.len().min(src.len());
    let mut i = 0;
    while i + 3 < n {
        let a = src[i + 3] as u32;
        if a > 0 {
            let inv = 255 - a;
            for c in 0..3 {
                dst[i + c] = (src[i + c] as u32 + dst[i + c] as u32 * inv / 255).min(255) as u8;
            }
            dst[i + 3] = (a + dst[i + 3] as u32 * inv / 255).min(255) as u8;
        }
        i += 4;
    }
}

fn content_sig(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in data {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 物理pxサイズのテクスチャを 1:1 で出力へ描画する。
///
/// 出力の fractional scale を掛けると「既に物理pxで描画済みの画像」が
/// scale 倍に拡大され、画面外へはみ出す (フラクショナルスケール時に
/// オーバーレイ/方眼が huge になる)。ここではスケールせず 1:1 で描く。
fn draw_physical_texture(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    tex: &GlesTexture,
    damage: &[Rectangle<i32, Physical>],
    alpha: f32,
    transform: Transform,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Frame, Texture};
    // 出力原点 (0,0) から描画する。出力サイズと一致する的前提下では
    // 出力絶対damageとdest-relative damageは同じだが、サイズ不一致でも
    // 崩れないように変換する。
    let dest = texture_at_dest(tex.size(), (0, 0), Scale::from(1.0), transform);
    let rel = dest_relative_damage(damage, dest);
    frame
        .render_texture_at(
            tex,
            (0, 0).into(),
            1,
            Scale::from(1.0),
            transform,
            &rel,
            &[],
            alpha,
        )
        .map_err(|e| RenderError::Other(anyhow::anyhow!("texture draw: {e:?}")))
}

/// カーソルをscene textureへ焼き込むか、HW cursorとして別群人へ渡すか。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
enum CursorCompositing {
    /// winitの直接描画・screencopy처럼、同じtargetへ合成する。
    Scene,
    /// DRMのretained scene textureとHW cursor planeへ分離する。
    Separate,
}

impl CursorCompositing {
    fn draws_in_scene(self) -> bool {
        matches!(self, Self::Scene)
    }
}

/// DRM cursorはHW cursor planeへだけ渡し、retained sceneへは焼かない。
///
/// ただし回転出力 (D-3) ではHW cursor planeがカーソル画像を回転しないため、
/// sceneへ焼いてrendererの回転に載せる (位置はdisplay spaceで計算される)。
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
fn drm_cursor_compositing(output: &Output) -> CursorCompositing {
    if output.current_transform() == Transform::Normal {
        CursorCompositing::Separate
    } else {
        CursorCompositing::Scene
    }
}

/// 出力絶対damageを、要素の dest-relative damageへ変換する。
///
/// Smithayの `RenderElement::draw` / `render_texture_from_to` は
/// **dest原点基準** のdamageを期待する (upstream の `OutputDamageTracker` も
/// 描画前に `d.loc -= element_geometry.loc` を行う)。出力絶対座標のまま
/// 渡すと、要素位置ぶんずれて描画される:
///
/// - 更新領域が背景のまま残り、窓の一部が背景色へ点滅する
/// - 内容が別位置へ二重描画される
///
/// destと交差しないdamageはdropsする (要素外の領域は要素が担当しない)。
/// 出力全体damage (loc=(0,0)) の場合は destサイズでclipされるため、
/// 従来と同じ「要素全域を描画する」結果になる。
fn dest_relative_damage(
    damage: &[Rectangle<i32, Physical>],
    dest: Rectangle<i32, Physical>,
) -> Vec<Rectangle<i32, Physical>> {
    let mut out = Vec::with_capacity(damage.len());
    for rect in damage {
        let Some(mut hit) = rect.intersection(dest) else {
            continue;
        };
        hit.loc -= dest.loc;
        out.push(hit);
    }
    out
}

/// `render_texture_at` が描画する dest 矩形 (出力local物理px) を計算する。
///
/// `render_texture_at` は dest原点基準のdamageを要求するため、描画位置と
/// サイズが分かっていないと dest-relative へ変換できない。
/// `render_texture_at` と同じ計算式 (texture.size を texture_scale で logical
/// にしてから output_scale で physical へ) を使う。
///
/// `transform` はテクスチャの向き。90/270度では dest 寸法も入れ替わる。
fn texture_at_dest(
    tex_size: Size<i32, smithay::utils::Buffer>,
    pos: (i32, i32),
    output_scale: Scale<f64>,
    transform: Transform,
) -> Rectangle<i32, Physical> {
    let logical = tex_size.to_logical(1, transform);
    Rectangle::new(
        Point::from(pos),
        logical.to_physical_precise_round(output_scale),
    )
}

/// 通常フレームの描画内容を `frame` へ書き込む。
///
/// ウィンドウへの直接描画と screencopy 用オフスクリーン描画の両方から
/// 呼ぶため、対象のフレームバッファには依存しない。
#[allow(clippy::too_many_arguments)]
fn draw_main_scene(
    frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    damage: &[Rectangle<i32, Physical>],
    scale: Scale<f64>,
    grid_draw: Option<&(GlesTexture, f32)>,
    elements: &[MistyRenderElement],
    // 出力別layer (バー/パネル) のテクスチャと出力local物理座標。
    // 古い順 (背面) → 新しい順 (前面)。
    layer_draws: &[(GlesTexture, i32, i32)],
    overlay: Option<&GlesTexture>,
    mark_draws: &[(GlesTexture, i32, i32)],
    cursor_elements: &[MistyRenderElement],
    cursor: &[MistyRenderElement],
    cursor_compositing: CursorCompositing,
    // overlay (source space) → display space のtransform (D-3)。
    //
    // overlay DOMはtransform前のmodeサイズ (source space) で焼かれるため、
    // 回転出力ではこのtransformでdisplay spaceへ移して描く。
    overlay_transform: Transform,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Frame, Texture};

    frame
        .clear([0.05, 0.06, 0.12, 1.0].into(), damage)
        .map_err(|e| RenderError::Other(anyhow::anyhow!("clear: {e:?}")))?;

    // 方眼グリッド (背景。Marks・窓より背面に敷く)
    // gridはdisplay spaceサイズで生成済みなので回転不要。
    if let Some((tex, alpha)) = grid_draw {
        draw_physical_texture(frame, tex, damage, *alpha, Transform::Normal)?;
    }

    for elem in elements.iter() {
        elem.draw(frame, damage, scale)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("draw: {e:?}")))?;
    }

    // 出力別layer (窓の上・オーバーレイの下。z-order: background → window → layer → overlay)
    // layerテクスチャはlayer矩形の物理pxサイズで生成済みなので等倍描画する。
    for (tex, x, y) in layer_draws {
        let dest = texture_at_dest(tex.size(), (*x, *y), Scale::from(1.0), Transform::Normal);
        let rel = dest_relative_damage(damage, dest);
        frame
            .render_texture_at(
                tex,
                (*x, *y).into(),
                1,
                Scale::from(1.0),
                Transform::Normal,
                &rel,
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("layer draw: {e:?}")))?;
    }

    // 内蔵HTMLオーバーレイ (窓・layerの上、Marks・カーソルの下)
    //
    // overlayはsource space (transform前のmodeサイズ) で焼かれているため、
    // 回転出力では `overlay_transform` でdisplay spaceへ移して描く (D-3)。
    if let Some(tex) = overlay {
        draw_physical_texture(frame, tex, damage, 1.0, overlay_transform)?;
    }

    // Marks縁 (注釈。オーバーレイの上・カーソルの下)
    for (tex, x, y) in mark_draws {
        let dest = texture_at_dest(tex.size(), (*x, *y), scale, Transform::Normal);
        let rel = dest_relative_damage(damage, dest);
        frame
            .render_texture_at(
                tex,
                (*x, *y).into(),
                1,
                scale,
                Transform::Normal,
                &rel,
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("mark draw: {e:?}")))?;
    }

    // カーソル下の要素 (Top/Overlayレイヤー・IME候補)
    for elem in cursor_elements.iter() {
        elem.draw(frame, damage, scale)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("cursor draw: {e:?}")))?;
    }

    // カーソル (全レイヤーの最前面。何にも隠れない)
    // DRMではHW cursor planeへ別途渡すため、retained sceneには焼かない。
    if cursor_compositing.draws_in_scene() {
        for elem in cursor.iter() {
            elem.draw(frame, damage, scale)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("cursor draw: {e:?}")))?;
        }
    }

    Ok(())
}

/// 窓装飾 scene の描画結果。
struct DecorationTexture {
    /// GPU texture (scene-local DOMを焼いたもの)。
    texture: GlesTexture,
    /// テクスチャの物理pxサイズ。
    size: Size<i32, Physical>,
    /// このフレームでテクスチャを 새로importしたか。
    ///
    /// importしたときは描画結果が変わるため、damage矩形が必要。
    imported: bool,
}

/// 窓装飾 scene をテクスチャ化する。
///
/// scene-local DOM を現在の viewport で描画し、GPU texture として返す。
/// 戻り値は (texture, 物理pxサイズ, テクスチャを更新したか)。
fn render_decoration_texture(
    state: &mut MistyState,
    renderer: &mut GlesRenderer,
    output: &Output,
    window_id: u32,
    html: &str,
    scale: Scale<f64>,
) -> Option<DecorationTexture> {
    let mut scene = match state.ui_scenes.take_decoration_scene(output, window_id) {
        Some(scene) => scene,
        None => {
            state.ui_scenes.attach_decoration(output, window_id);
            state.ui_scenes.take_decoration_scene(output, window_id)?
        }
    };
    let mut ov = std::mem::take(&mut scene.render);
    ov.frame += 1;
    let rect = scene.rect;
    let size = Size::<i32, Physical>::from((rect.size.w.max(1), rect.size.h.max(1)));
    let periodic = ov.frame.is_multiple_of(60);
    let new_pixmap = update_output_overlay(
        &mut ov,
        &mut scene.engine,
        html,
        size,
        scale.x,
        periodic,
        false,
    );
    let mut imported = false;
    if let Some(pixmap) = new_pixmap {
        let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
        match renderer.import_memory(pixmap.data(), Fourcc::Abgr8888, (pw, ph).into(), false) {
            Ok(tex) => {
                ov.tex = Some(tex);
                imported = true;
                state.stats.overlay_ms += scene.engine.last_render_ms();
                state.stats.overlay_renders += 1;
            }
            Err(e) => tracing::warn!("decoration texture import failed: {e:?}"),
        }
    }
    let result = ov.tex.clone().map(|texture| DecorationTexture {
        texture,
        size: Size::<i32, Physical>::from((size.w, size.h)),
        imported,
    });
    scene.render = ov;
    state.ui_scenes.put_decoration_scene(scene);
    result
}

/// 物理pxサイズのテクスチャを 1:1 で描画する要素を作る。
///
/// `scene_element_layout` と同じく「論理サイズ = 物理px / scale」「src は
/// テクスチャ全体」とすることで、fractional scale でも拡大縮小しない。
fn physical_texture_element(
    renderer: &mut GlesRenderer,
    texture: GlesTexture,
    size: Size<i32, Physical>,
    position: Point<i32, Physical>,
    scale: Scale<f64>,
    alpha: f32,
) -> TextureRenderElement<GlesTexture> {
    let (logical, src) = scene_element_layout(size, scale.x);
    let buffer = TextureBuffer::from_texture(renderer, texture, 1, Transform::Normal, None);
    TextureRenderElement::from_texture_buffer(
        position.to_f64(),
        &buffer,
        Some(alpha),
        Some(src),
        Some(logical),
        Kind::Unspecified,
    )
}

/// タイル scene (E-1c) のテクスチャ (出力local物理pxの矩形つき)。
type TileTexture = (GlesTexture, Rectangle<i32, Physical>);

/// タイル scene (E-1c) をテクスチャ化する。
///
/// 戻り値は (texture, 描画矩形) の列表と、テクスチャが差し替わった矩形
/// (出力local物理px) の列表。
///
/// タイルは **窓より背面** に描画するため、要素化は window loop より前に
/// 行う (marks 塗り → タイル → 窓装飾 → 窓 の順)。
fn render_tile_textures(
    state: &mut MistyState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scale: Scale<f64>,
) -> (Vec<TileTexture>, Vec<Rectangle<i32, Physical>>) {
    let mut textures = Vec::new();
    let mut damage = Vec::new();
    let specs = state.tiles.effective_specs(output.name().as_str());
    for spec in specs {
        let Some(mut scene) = state.ui_scenes.take_tile_scene(output, &spec.id) else {
            // scene はまだ用意されていない (prepare_ui_scenes の前)。
            // 次フレームで registry が用意する。
            continue;
        };
        let mut ov = std::mem::take(&mut scene.render);
        ov.frame += 1;
        let rect = scene.rect;
        let size = Size::<i32, Physical>::from((rect.size.w.max(1), rect.size.h.max(1)));
        let periodic = ov.frame.is_multiple_of(60);
        // タイルはオーバーレイとは独立して常に描画する。
        let new_pixmap = update_output_overlay(
            &mut ov,
            &mut scene.engine,
            &spec.html,
            size,
            scale.x,
            periodic,
            false,
        );
        let mut imported = false;
        if let Some(pixmap) = new_pixmap {
            let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
            match renderer.import_memory(pixmap.data(), Fourcc::Abgr8888, (pw, ph).into(), false) {
                Ok(tex) => {
                    ov.tex = Some(tex);
                    imported = true;
                    state.stats.overlay_ms += scene.engine.last_render_ms();
                    state.stats.overlay_renders += 1;
                }
                Err(e) => tracing::warn!("tile texture import failed: {e:?}"),
            }
        }
        if let Some(tex) = ov.tex.clone() {
            if imported {
                // テクスチャが差し替わったので、この矩形を再描画領域として
                // 明示する (commit差分がないため要素単位のdamage収集では
                // 検出できない)。
                damage.push(rect);
            }
            textures.push((tex, rect));
        }
        scene.render = ov;
        state.ui_scenes.put_tile_scene(scene);
    }
    (textures, damage)
}

/// ウィンドウに属する描画要素の可視境界 (物理px)。
pub(crate) fn union_element_bounds(
    elements: &[MistyRenderElement],
    scale: Scale<f64>,
) -> Option<Rectangle<i32, Physical>> {
    let mut union: Option<Rectangle<i32, Physical>> = None;
    for element in elements {
        let bounds = element.geometry(scale);
        if bounds.size.w <= 0 || bounds.size.h <= 0 {
            continue;
        }
        union = Some(match union {
            None => bounds,
            Some(current) => {
                let x0 = current.loc.x.min(bounds.loc.x);
                let y0 = current.loc.y.min(bounds.loc.y);
                let x1 = (current.loc.x + current.size.w).max(bounds.loc.x + bounds.size.w);
                let y1 = (current.loc.y + current.size.h).max(bounds.loc.y + bounds.size.h);
                Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
            }
        });
    }
    union
}

/// 前回との差分から、ウィンドウアニメーションの旧新矩形を集める。
pub(crate) fn window_animation_damage(
    previous: &HashMap<u32, caches::WindowDrawState>,
    current: &HashMap<u32, caches::WindowDrawState>,
) -> Vec<Rectangle<i32, Physical>> {
    let mut damage = Vec::new();
    let mut push = |rect: Rectangle<i32, Physical>| {
        if rect.size.w > 0 && rect.size.h > 0 {
            damage.push(rect);
        }
    };
    for (id, now) in current {
        match previous.get(id) {
            Some(before) if before.bounds != now.bounds => {
                push(before.bounds);
                push(now.bounds);
            }
            Some(before) if before.surface_bounds != now.surface_bounds => {
                push(before.bounds);
                push(now.bounds);
            }
            Some(before) if before.alpha_bits != now.alpha_bits => push(now.bounds),
            Some(_) => {}
            None => push(now.bounds),
        }
    }
    for (id, before) in previous {
        if !current.contains_key(id) {
            push(before.bounds);
        }
    }
    damage
}

/// 1フレームぶんの描画データ (フレームバッファに依存しない)。
/// winit と DRM の両バックエンドが `draw_main_scene` で共有する。
struct Prepared {
    full: Rectangle<i32, Physical>,
    scale: Scale<f64>,
    /// この出力専用のシーン要素キャッシュ。
    scene_cache: SceneCache,
    grid_draw: Option<(GlesTexture, f32)>,
    overlay: Option<GlesTexture>,
    /// 出力別layer (バー/パネル) のテクスチャと出力local物理座標。
    /// 古い順 (背面) → 新しい順 (前面)。
    layer_draws: Vec<(GlesTexture, i32, i32)>,
    mark_draws: Vec<(GlesTexture, i32, i32)>,
    /// 窓装飾テクスチャの再importで書き換わる矩形 (出力local物理px)。
    ///
    /// 装飾要素は commit 差分を持たないため、要素単位のdamage収集では
    /// 検出できない。再描画領域を明示してDRMの部分更新へ渡す。
    /// (winitは全描画のため未使用)
    #[allow(dead_code)]
    decoration_damage: Vec<Rectangle<i32, Physical>>,
    /// Localized damage for the main HTML overlay and layer textures (R-1).
    #[allow(dead_code)]
    overlay_damage: Vec<Rectangle<i32, Physical>>,
    /// Old/new bounds of windows whose geometry or alpha changed this frame.
    #[allow(dead_code)]
    animation_damage: Vec<Rectangle<i32, Physical>>,
    /// Top/OverlayレイヤーとIME候補 (カーソルの背面)。
    cursor_elements: Vec<MistyRenderElement>,
    /// カーソル要素 (最前面)。DRMではHWカーソル面へ渡す。
    cursor: Vec<MistyRenderElement>,
    needs_capture: bool,
    /// DRMバックエンドの部分再描画判定で使う (winitは全描画のため未使用)。
    #[allow(dead_code)]
    overlay_changed: bool,
    cursor_visible: bool,
    frame_windows: Vec<Window>,
}

/// シーン (窓・Marks・レイヤー・オーバーレイ・カーソル) を構築する。
/// テクスチャ生成のみ `renderer` を使い、出力先フレームバッファには依存しない。
/// グローバル論理座標のMarkを出力ローカル物理座標へ変換する。
///
/// border insetも論理pxなので、同じscaleで物理pxへ変換する。負の出力local座標は
/// そのまま保持し、出力境界をまたぐMarkをclipする。
fn mark_physical_geometry(
    x: i32,
    y: i32,
    border_width: i32,
    output_origin: Point<f64, Logical>,
    scale: Scale<f64>,
) -> (Point<i32, Physical>, i32) {
    let local = Point::<f64, Logical>::from((x as f64, y as f64)) - output_origin;
    let position = local.to_physical_precise_round(scale);
    let inset = ((border_width as f64 * scale.x).round() as i32).max(0);
    (position, inset)
}

/// windowのsurface tree群をMistyのbottom-to-top描画順で返す。
///
/// Smithayの`Window::render_elements`はXDG/X11のroot、popup、subsurfaceを
/// 一つのfront-to-back groupとして返す。group境界で一度だけ反転することで、
/// X11 fallbackとpopup階層を含め、window間の既存z-orderは維持する。
fn render_window_tree(
    renderer: &mut GlesRenderer,
    window: &Window,
    location: Point<i32, Physical>,
    scale: Scale<f64>,
    alpha: f32,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    let group: Vec<WaylandSurfaceRenderElement<GlesRenderer>> =
        window.render_elements(renderer, location, scale, alpha);
    crate::surface_tree::bottom_to_top(group)
}

/// closing windowのsurface treeを描画する。
///
/// XDG role破棄後、`Window::geometry()`はresetされるため、破棄時にsnapshotした
/// geometry originをpopup offset計算へ使う。root/popupそれぞれのtreeを
/// bottom-to-topへ正規化しつつ、popup間z-orderは維持する。
fn render_closing_window_tree(
    renderer: &mut GlesRenderer,
    closing: &ClosingWindow,
    location: Point<i32, Physical>,
    scale: Scale<f64>,
    alpha: f32,
) -> Vec<WaylandSurfaceRenderElement<GlesRenderer>> {
    match closing.window.underlying_surface() {
        WindowSurface::Wayland(surface) => {
            let mut out = Vec::new();
            out.extend(crate::surface_tree::render_elements_bottom_to_top::<
                _,
                WaylandSurfaceRenderElement<GlesRenderer>,
            >(
                renderer, surface.wl_surface(), location, scale, alpha
            ));
            let mut popups =
                PopupManager::popups_for_surface(surface.wl_surface()).collect::<Vec<_>>();
            popups.reverse();
            for (popup, popup_offset) in popups {
                let offset = (closing.geometry_loc + popup_offset - popup.geometry().loc)
                    .to_physical_precise_round(scale);
                out.extend(crate::surface_tree::render_elements_bottom_to_top::<
                    _,
                    WaylandSurfaceRenderElement<GlesRenderer>,
                >(
                    renderer,
                    popup.wl_surface(),
                    location + offset,
                    scale,
                    alpha,
                ));
            }
            out
        }
        _ => {
            let group: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = closing
                .window
                .render_elements(renderer, location, scale, alpha);
            crate::surface_tree::bottom_to_top(group)
        }
    }
}

/// closing windowが表示対象のoutputへ重なっているか判定する。
fn closing_overlaps_output(state: &MistyState, closing: &ClosingWindow, output: &Output) -> bool {
    if closing.outputs.iter().any(|candidate| candidate == output) {
        return true;
    }
    let display_rect = Rectangle::new(
        closing.display_origin,
        Size::from((closing.display_size.0, closing.display_size.1)),
    );
    state
        .space
        .output_geometry(output)
        .map(|geometry| geometry.to_f64().intersection(display_rect).is_some())
        .unwrap_or(false)
}

fn prepare_scene(
    state: &mut MistyState,
    renderer: &mut GlesRenderer,
    output: &Output,
    size: Size<i32, Physical>,
) -> Prepared {
    let scale = Scale::from(outputs::scale(output));
    let out_name = output.name().to_string();
    let output_origin = crate::outputs::origin(state, output);
    // キャッシュは出力単位。構築中はmapから取り出し、描画完了後に戻す。
    let mut scene_cache = state.scenes.remove(&out_name).unwrap_or_default();

    // カーソルの描画先 (クライアント面 or 名前付きテーマ)
    enum CursorDraw {
        ClientSurface(WlSurface, Point<i32, Physical>),
        Named(CursorIcon, Point<i32, Physical>),
    }
    let mut cursor_draw: Option<CursorDraw> = None;
    let mut cursor_hidden = false;
    let pointer_on_output = state
        .space
        .output_geometry(output)
        .map(|geometry| geometry.to_f64().contains(state.pointer_pos))
        .unwrap_or(true);
    let pointer_local = crate::outputs::local_point(state.pointer_pos, output_origin);
    if state.render_flags.draw_cursor && pointer_on_output {
        // 死亡カーソル面は破棄して既定に戻す
        if let CursorImageStatus::Surface(surface) = &state.cursor_status {
            if !surface.alive() {
                state.cursor_status = CursorImageStatus::default_named();
            }
        }
        match state.cursor_status.clone() {
            CursorImageStatus::Surface(surface) => {
                let hotspot = with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<Mutex<CursorImageAttributes>>()
                        .map(|attrs| attrs.lock().unwrap_or_else(|e| e.into_inner()).hotspot)
                })
                .unwrap_or_else(|| (0, 0).into());
                let pos = (pointer_local - hotspot.to_f64()).to_physical_precise_round(scale);
                cursor_draw = Some(CursorDraw::ClientSurface(surface, pos));
            }
            CursorImageStatus::Named(icon) => {
                // hotspotはtexture解決時に判明するため位置は描画側で補正する。
                // ここではポインタ位置のみ渡す。
                let pos = pointer_local.to_physical_precise_round(scale);
                cursor_draw = Some(CursorDraw::Named(icon, pos));
            }
            CursorImageStatus::Hidden => cursor_hidden = true,
        }
    }

    // 内蔵HTMLオーバーレイ: 出力ごとに独立したsceneで描画する。
    // (DOM/hover/focus/texture/アニメ判定をscene内で分離する)
    let transform = output.current_transform();
    let ov_scale = outputs::scale(output);
    // overlay DOMはsource space (transform前のmodeサイズ) のまま焼く (D-3)。
    // 描画時に `transform` でdisplay spaceへ移す。
    let overlay_size = crate::outputs::overlay_physical_size(output);

    // この出力に描くHTML: 出力専用 → 全出力共通 → 内蔵既定 の順。
    let html: String = state
        .overlay
        .source_for_output(&out_name)
        .map(str::to_owned)
        .unwrap_or_else(|| default_overlay_html(overlay_size.w, overlay_size.h, ov_scale));
    // インスペクタ HUD は出力ごとに出力名・scale を出す。
    let hud: Option<String> = if state.inspect {
        Some(inspect_html(
            state,
            &out_name,
            ov_scale,
            overlay_size.w,
            overlay_size.h,
        ))
    } else {
        None
    };

    // sceneを取り出して更新する (registryの借用とrendererの可変借用を分離する)。
    let mut ui_scene = match state.ui_scenes.take_scene(output) {
        Some(scene) => scene,
        None => {
            state.ui_scenes.attach(output);
            state
                .ui_scenes
                .take_scene(output)
                .expect("newly attached ui scene")
        }
    };
    let mut ov = std::mem::take(&mut ui_scene.render);
    ov.frame += 1;
    let mut new_overlay: Option<tiny_skia::Pixmap> = None;
    if state.render_flags.draw_overlay {
        // 既定オーバーレイの時計更新のため、一定フレームごとに再描画する。
        let periodic = ov.frame.is_multiple_of(60);
        new_overlay = update_output_overlay(
            &mut ov,
            &mut ui_scene.engine,
            &html,
            overlay_size,
            ov_scale,
            periodic,
            hud.is_some(),
        );
        // 開発用インスペクタ HUD を上に合成する (テンプレUIは消さない)。
        // HUDは独立engineで描画し、interactive DOMのdocumentを奪わない。
        if let Some(h) = hud.as_deref() {
            if let Some(pm) = new_overlay.as_mut() {
                if let Some(hud_pixmap) = state.hud_engine.render_html(
                    h,
                    overlay_size.w as u32,
                    overlay_size.h as u32,
                    ov_scale,
                ) {
                    blend_premul_over(pm.data_mut(), hud_pixmap.data());
                }
            }
        }
    } else {
        // オーバーレイ無効化中は古いテクスチャを破棄する。
        ov.tex = None;
        ov.last_pixels = None;
        ov.last_diff = None;
    }

    // この出力で扱うウィンドウ一覧 (描画・frame callback・presentationで共用)。
    // 全窓を各出力へ描くことはせず、Spaceの出力関連付けに従う。
    let frame_windows: Vec<Window> = state
        .space
        .elements_for_output(output)
        .filter(|window| !state.is_closing(window))
        .cloned()
        .collect();

    // ポインタ移動だけのフレームではシーン要素を再利用する。
    // 見た目が変わり得る要因 (commit・dirty・アニメ・フェード・長押しrepeat) が
    // 無い時のみキャッシュを使い、それ以外は必ず再構築する。
    let scene_key = caches::SceneKey {
        w: size.w,
        h: size.h,
        commits: state.stats.commits,
        windows: frame_windows.len(),
        stack_revision: state.windows.stack_revision(),
        scale: outputs::scale(output),
        transform,
        origin_x: output_origin.x,
        origin_y: output_origin.y,
    };
    // 時間依存の見た目 (アニメ/フェード/長押しrepeat) を含むフレームは
    // キャッシュ不可。redraw_dirty だけなら構築結果は最終状態なので再利用できる。
    let scene_time_dependent = state.anim.has_active()
        || state.mark_anim.has_active()
        || !state.windows.closing.is_empty()
        || state.held_hotkey.is_some();
    // 窓装飾 scene のテクスチャは cache 内の要素として作られる。内容が変わって
    // いる (document 差し替え / CSSアニメ / DOM更新) ときは cache を再利用して
    // いると古いテクスチャのままになるため、再構築させる。
    let decoration_needs_render = state.ui_scenes.decoration_needs_render(output);
    // タイル scene (E-1c) も同じ扱い (document 差し替え / CSSアニメ / DOM更新)。
    let tile_needs_render = state.ui_scenes.tile_needs_render(output);
    let reuse_scene = !state.redraw_dirty
        && !scene_time_dependent
        && !decoration_needs_render
        && !tile_needs_render
        && scene_cache.key == Some(scene_key);
    if reuse_scene {
        scene_cache.hits += 1;
    }

    // 窓装飾テクスチャの再importで書き換わる矩形 (出力local物理px)。
    let mut decoration_damage: Vec<Rectangle<i32, Physical>> = Vec::new();
    // ウィンドウアニメーションの旧新描画矩形 (部分damage)。
    let mut animation_damage: Vec<Rectangle<i32, Physical>> = Vec::new();

    // 先にエレメントを集める (rendererの可変借用が必要なためrender()の前に行う)
    // Phase 4: 進行中トランジションがあれば補間位置・alphaで描画する
    // Phase 4.2: 各窓の背後にシャドウ、非アクティブ窓の前面にディムを重ねる
    let now = std::time::Instant::now();
    // 名前付きMarksの補間矩形 (カメラ移動・ズーム時のタイル基盤アニメ)。
    // 補間中でない/名前なしは目標矩形を使う。端を丸めて幅を導出し、
    // 隣接タイルの継ぎ目を揃える。
    let round_rect = |x: f64, y: f64, w: f64, h: f64| -> (i32, i32, i32, i32) {
        let x0 = x.round() as i32;
        let y0 = y.round() as i32;
        (
            x0,
            y0,
            ((x + w).round() as i32 - x0).max(1),
            ((y + h).round() as i32 - y0).max(1),
        )
    };
    let mark_rect: std::collections::HashMap<usize, (i32, i32, i32, i32)> = state
        .marks
        .iter()
        .enumerate()
        .filter_map(|(i, m)| {
            let name = m.name.as_deref()?;
            state
                .mark_anim
                .sample(name, now)
                .map(|(x, y, w, h)| (i, round_rect(x, y, w, h)))
        })
        .collect();
    // Marksアニメ品質: High は補間サイズで角丸テクスチャを毎フレーム生成する
    let high_marks = state.anim_config.marks == anim::MarkQuality::High;
    if !reuse_scene {
        scene_cache.misses += 1;
        // High用の使い捨て角丸塗りは毎フレーム作り直す
        if high_marks {
            state.effects.clear_anim_fills();
        }
        let active_surface = frame_windows
            .iter()
            .find(|window| {
                state
                    .active_window
                    .as_ref()
                    .is_some_and(|active| active == *window)
            })
            .and_then(crate::windows::window_wl_surface);
        let previous_window_draw = scene_cache.window_draw.clone();
        let mut window_draw: HashMap<u32, caches::WindowDrawState> = HashMap::new();
        let mut elements: Vec<MistyRenderElement> = Vec::new();
        // live/closingを同じstack keyで統合する。closingは破棄時のslotを保持し、
        // その間にmap/raiseされたlive windowだけがclosingより前へ出る。
        // 欠落keyはinvariant違反として明示し、最前面serialを補って順序を壊さない。
        let mut live_stack = Vec::new();
        let mut missing_live = Vec::new();
        for window in &frame_windows {
            match state.windows.stack_key(window) {
                Some(key) => live_stack.push((key, window.clone())),
                None => {
                    tracing::error!("live window has no stack key; using Space-order fallback");
                    missing_live.push(window.clone());
                }
            }
        }
        let closing_stack: Vec<(crate::windows::StackKey, ClosingWindow)> = state
            .windows
            .closing
            .iter()
            .filter(|closing| closing_overlaps_output(state, closing, output))
            .map(|closing| (closing.stack_key, closing.clone()))
            .collect();
        // strict mergeは不変条件違反の検出に使う。描画fusionではconflictだけを
        // 隔離し、live contentと無関係なclosing fadeを落さない。
        if let Err(error) =
            crate::windows::merge_stack_order(live_stack.clone(), closing_stack.clone())
        {
            tracing::error!("stack order invariant violated: {error:?}");
        }
        let (mut ordered_windows, conflicts) =
            crate::windows::merge_stack_order_preserving_content(live_stack, closing_stack);
        for conflict in conflicts {
            tracing::error!("stack key conflict isolated during frame: {conflict:?}");
        }
        if !missing_live.is_empty() {
            crate::windows::insert_missing_stack_entries(
                &mut ordered_windows,
                &frame_windows,
                &missing_live,
            );
        }
        // Marks塗りテクスチャを用意 (要素化より前に必要。初回フレーム取りこぼし防止)
        for (i, m) in state.marks.iter().enumerate() {
            if let Some((color, _)) = m.fill {
                let (_, _, mw, mh) = mark_rect.get(&i).copied().unwrap_or((m.x, m.y, m.w, m.h));
                match m.radius.filter(|r| *r > 0) {
                    // High: サイズが変化している間だけ補間サイズで角丸を生成する
                    // (平行移動はサイズ不変なので通常キャッシュを等倍描画)。
                    Some(r) if high_marks && (mw, mh) != (m.w, m.h) => state
                        .effects
                        .ensure_anim_round_fill(renderer, mw, mh, r, color),
                    Some(r) => state
                        .effects
                        .ensure_round_fill(renderer, m.w, m.h, r, color),
                    None => state.effects.ensure_fill(renderer, color),
                }
            }
        }
        // Marks塗りは全窓の背後に描く (配置基盤タイル等。窓を覆わない)
        for (i, m) in state.marks.iter().enumerate() {
            let Some((color, alpha)) = m.fill else {
                continue;
            };
            // 補間中は補間矩形で位置・サイズを描く (カメラ移動のアニメ)
            let (mx, my, mw, mh) = mark_rect.get(&i).copied().unwrap_or((m.x, m.y, m.w, m.h));
            // radius指定時は窓と同じ角丸形状で塗る (タイルとウィンドウの形を一致させる)。
            // High はサイズ変化中だけ補間サイズのテクスチャを等倍で描く (滲みなし)。
            let buf = match m.radius.filter(|r| *r > 0) {
                Some(r) if high_marks && (mw, mh) != (m.w, m.h) => {
                    state.effects.anim_round_fill_buffer(mw, mh, r, color)
                }
                Some(r) => state.effects.round_fill_buffer(m.w, m.h, r, color),
                None => state.effects.fill_buffer(color),
            };
            let Some(buf) = buf else {
                continue;
            };
            let (pos, _) = mark_physical_geometry(mx, my, 0, output_origin, scale);
            elements.push(MistyRenderElement::Cursor(
                TextureRenderElement::from_texture_buffer(
                    pos.to_f64(),
                    buf,
                    Some(alpha),
                    None,
                    Some((mw, mh).into()),
                    Kind::Unspecified,
                ),
            ));
        }
        // レイヤー面 (Background/Bottom) は通常窓より背面に描く。
        elements.extend(
            layer_shell::render_layers(
                output,
                renderer,
                scale,
                &[WlrLayer::Background, WlrLayer::Bottom],
            )
            .into_iter()
            .map(MistyRenderElement::Surface),
        );
        // タイル scene (E-1c) は **窓より背面** に描く。
        // (z-order: background → tile → decoration → window → layer → overlay)
        let (tile_textures, tile_damage) = render_tile_textures(state, renderer, output, scale);
        for (tex, rect) in tile_textures {
            elements.push(MistyRenderElement::Cursor(physical_texture_element(
                renderer, tex, rect.size, rect.loc, scale, 1.0,
            )));
        }
        decoration_damage.extend(tile_damage);
        for entry in &ordered_windows {
            let window = match entry {
                StackEntry::Live(window) => window,
                StackEntry::Closing(closing) => {
                    let alpha = closing.fade.alpha(closing.base_alpha, now);
                    if alpha > 0.0 {
                        let local =
                            crate::outputs::local_point(closing.underlying_origin, output_origin);
                        let phys = local.to_physical_precise_round(scale);
                        let (fx, fy) = closing.render_scale;
                        let scaled = (fx - 1.0).abs() > 0.001 || (fy - 1.0).abs() > 0.001;
                        for element in
                            render_closing_window_tree(renderer, closing, phys, scale, alpha)
                        {
                            if scaled {
                                elements
                                    .push(MistyRenderElement::ScaledSurface(element, phys, fx, fy));
                            } else {
                                elements.push(MistyRenderElement::Surface(element));
                            }
                        }
                    }
                    continue;
                }
            };
            let Some(loc) = state.space.element_location(window) else {
                continue;
            };
            let window_elem_start = elements.len();
            let surface_opt = crate::windows::window_wl_surface(window);
            let wid = surface_opt
                .as_ref()
                .and_then(|s| state.windows.window_ids.get(s).copied());
            let is_active = surface_opt.as_ref() == active_surface.as_ref();
            // per-windowスタイル (未定義の窓は全体設定へフォールバック)
            let wcfg = wid
                .and_then(|id| state.windows.window_styles.get(&id).copied())
                .unwrap_or(WindowStyle {
                    effects: state.effects_config,
                    titlebar: state.window_config_for(output.name().as_str()).1,
                });
            // 表示サイズ (装飾用) とcanvasサイズ (configure済み)。不一致時は
            // 光学スケール描画する (ズームアウトで内容ごと縮小)。
            // アニメ中は補間された位置・サイズを使う (ズーム=サイズ補間)。
            let (draw_global, gw, gh, alpha) = match wid.and_then(|id| state.anim.sample(id, now)) {
                Some((fx, fy, fw, fh, a)) => (
                    Point::<f64, Logical>::from((fx, fy)),
                    (fw.round() as i32).max(0),
                    (fh.round() as i32).max(0),
                    a,
                ),
                None => {
                    let (gw, gh) = surface_opt
                        .as_ref()
                        .and_then(|s| {
                            state
                                .windows
                                .window_display
                                .get(s)
                                .copied()
                                .or_else(|| state.windows.window_sizes.get(s).copied())
                        })
                        .unwrap_or((0, 0));
                    (loc.to_f64(), gw, gh, 1.0)
                }
            };
            // Space上の窓位置はグローバル。出力のフレームバッファへ描く時は
            // output-localへ移す。underlying surfaceの描画原点はpointer hit-testと
            // 同じwindow geometry変換から求める。
            let display_loc =
                crate::outputs::local_point(draw_global, output_origin).to_i32_round::<i32>();
            let display_phys = display_loc.to_physical_precise_round(scale);
            let surface_geometry = surface_opt.as_ref().and_then(|surface| {
                crate::pointer::window_geometry_for_display(
                    state,
                    window,
                    surface,
                    draw_global,
                    (gw as f64, gh as f64),
                )
            });
            let (surface_phys, fx, fy) = if let Some(geometry) = surface_geometry {
                let origin = crate::outputs::local_point(geometry.render_origin(), output_origin)
                    .to_i32_round::<i32>();
                let (fx, fy) = geometry.render_scale();
                (origin.to_physical_precise_round(scale), fx, fy)
            } else {
                let (bw, bh) = surface_opt
                    .as_ref()
                    .and_then(|s| state.windows.window_sizes.get(s).copied())
                    .unwrap_or((gw.max(1), gh.max(1)));
                (
                    display_phys,
                    gw as f64 / bw.max(1) as f64,
                    gh as f64 / bh.max(1) as f64,
                )
            };
            let scaled = (fx - 1.0).abs() > 0.001 || (fy - 1.0).abs() > 0.001;
            // 窓装飾 scene (HTML/CSS frame)。window より背面へ描画する
            // (z-order: background → decoration → window → layer → overlay)。
            //
            // 装飾 scene を持つ窓では server-side の dim / titlebar / border を
            // 無効化する (shadow は従来どおり server-side が残す)。
            let decoration = wid.and_then(|id| state.windows.window_decorations.get(&id).cloned());
            let has_decoration = decoration.as_ref().is_some_and(|spec| spec.enabled());
            let clip_phys = wid
                .and_then(|id| state.windows.window_clips.get(&id).copied())
                .map(|clip| {
                    let local = crate::outputs::local_point(
                        Point::<f64, Logical>::from((clip.x as f64, clip.y as f64)),
                        output_origin,
                    );
                    let pos: Point<i32, Physical> = local.to_physical_precise_round(scale);
                    let size = Size::<i32, Physical>::from((
                        ((clip.w as f64) * scale.x).round().max(0.0) as i32,
                        ((clip.h as f64) * scale.y).round().max(0.0) as i32,
                    ));
                    Rectangle::new(pos, size)
                });
            let wrap_clipped = |elem: MistyRenderElement| match clip_phys {
                Some(clip) if clip.size.w > 0 && clip.size.h > 0 => {
                    MistyRenderElement::Clipped(Box::new(elem), clip)
                }
                _ => elem,
            };
            let mut surface_bounds: Option<Rectangle<i32, Physical>> = None;
            // シャドウ (窓の背後。色・ブラー・オフセットはJS設定可)
            //
            // 動的品質: アニメーション中はshadowを簡略化する (描画負荷を
            // アニメーションへ回す)。予算超過時も同様に落とす。
            let shadows_enabled = wcfg.effects.shadows_active()
                && gw > 0
                && gh > 0
                && state.timeline.quality() == timeline::AnimQuality::Full;
            if shadows_enabled {
                let cfg = wcfg.effects;
                if let Some((buf, pad)) = state.effects.shadow_for(renderer, gw, gh, &cfg) {
                    let (ox, oy) = cfg.shadow_offset;
                    let shadow_pos: Point<i32, Physical> = (display_loc.to_f64()
                        - Point::<i32, Logical>::from((pad - ox, pad - oy)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(MistyRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            shadow_pos.to_f64(),
                            buf,
                            Some(cfg.shadow_opacity * alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            // 窓装飾 scene (window の背後。shadow の前面・window の背面)。
            if let (Some(spec), Some(window_id)) = (decoration.as_ref(), wid) {
                if spec.enabled() && gw > 0 && gh > 0 {
                    let inset_phys = ((spec.inset as f64) * scale.x).round() as i32;
                    let dec_pos = Point::<i32, Physical>::from((
                        display_phys.x - inset_phys,
                        display_phys.y - inset_phys,
                    ));
                    if let Some(dec) = render_decoration_texture(
                        state, renderer, output, window_id, &spec.html, scale,
                    ) {
                        if dec.imported {
                            // テクスチャが差し替わったので、この矩形を
                            // 再描画領域として明示する (commit差分がないため
                            // 要素単位のdamage収集では検出できない)。
                            decoration_damage.push(Rectangle::new(dec_pos, dec.size));
                        }
                        elements.push(MistyRenderElement::Cursor(physical_texture_element(
                            renderer,
                            dec.texture,
                            dec.size,
                            dec_pos,
                            scale,
                            alpha,
                        )));
                    }
                }
            }
            if scaled {
                // 光学ズーム: 各要素をunderlying surface原点基準で表示サイズへ
                // スケールする。
                for elem in render_window_tree(renderer, window, surface_phys, scale, alpha) {
                    let wrapped = wrap_clipped(MistyRenderElement::ScaledSurface(
                        elem,
                        surface_phys,
                        fx,
                        fy,
                    ));
                    let geom = wrapped.geometry(scale);
                    if geom.size.w > 0 && geom.size.h > 0 {
                        surface_bounds = Some(match surface_bounds {
                            Some(cur) => union_physical_rect(cur, geom),
                            None => geom,
                        });
                    }
                    elements.push(wrapped);
                }
            } else {
                for elem in render_window_tree(renderer, window, surface_phys, scale, alpha) {
                    let wrapped = wrap_clipped(MistyRenderElement::Surface(elem));
                    let geom = wrapped.geometry(scale);
                    if geom.size.w > 0 && geom.size.h > 0 {
                        surface_bounds = Some(match surface_bounds {
                            Some(cur) => union_physical_rect(cur, geom),
                            None => geom,
                        });
                    }
                    elements.push(wrapped);
                }
            }
            // ディム (非アクティブ窓の前面)
            if !has_decoration && wcfg.effects.dim_active() && !is_active && gw > 0 && gh > 0 {
                // 角丸でクリップするため、1x1伸長ではなく窓と同形の黒塗りを使う
                let cfg = wcfg.effects;
                state
                    .effects
                    .ensure_round_fill(renderer, gw, gh, cfg.radius, (0, 0, 0));
                if let Some(buf) = state
                    .effects
                    .round_fill_buffer(gw, gh, cfg.radius, (0, 0, 0))
                {
                    elements.push(MistyRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            display_phys.to_f64(),
                            buf,
                            Some(cfg.dim_strength * alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            // タイトルバー (窓上部の名前欄。既定OFF。領域確保はしない)
            if !has_decoration && wcfg.titlebar && gw > 0 {
                let (t, a) = crate::windows::window_title_appid(window);
                let title = if t.is_empty() { a } else { t };
                let key = (gw, title.clone());
                if !state.tex.title_tex.contains_key(&key) {
                    if state.tex.title_tex.len() > 32 {
                        state.tex.title_tex.clear();
                    }
                    if let Some(pm) = state.titlebar_engine.render_titlebar(gw as u32, &title) {
                        let (pw, ph) = (pm.width() as i32, pm.height() as i32);
                        if let Ok(tex) = renderer.import_memory(
                            pm.data(),
                            Fourcc::Abgr8888,
                            (pw, ph).into(),
                            false,
                        ) {
                            let buf = TextureBuffer::from_texture(
                                renderer,
                                tex,
                                1,
                                Transform::Normal,
                                None,
                            );
                            state.tex.title_tex.insert(key.clone(), buf);
                        }
                    }
                }
                if let Some(buf) = state.tex.title_tex.get(&key) {
                    let tpos: Point<i32, Physical> = (display_loc.to_f64()
                        - Point::<i32, Logical>::from((0, TITLEBAR_H)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(MistyRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            tpos.to_f64(),
                            buf,
                            Some(alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            // アクティブ縁 (選択窓の周囲。幅・色はJS設定可)
            if !has_decoration && wcfg.effects.border_active() && is_active && gw > 0 && gh > 0 {
                let cfg = wcfg.effects;
                if let Some(buf) = state.effects.border_for(renderer, gw, gh, &cfg) {
                    let bw = cfg.border_width;
                    let border_pos: Point<i32, Physical> = (display_loc.to_f64()
                        - Point::<i32, Logical>::from((bw, bw)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(MistyRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            border_pos.to_f64(),
                            buf,
                            Some(alpha),
                            None,
                            None,
                            Kind::Unspecified,
                        ),
                    ));
                }
            }
            // 影・装飾・窓本体・dim・タイトル・縁を同じクリップで包む。
            // 装飾だけクリップ外に残ると、画面端へ抜けるアニメーションや
            // workspace切替で枠線の切れ端が残る。
            if clip_phys.is_some_and(|clip| clip.size.w > 0 && clip.size.h > 0) {
                let raw: Vec<MistyRenderElement> = elements.drain(window_elem_start..).collect();
                elements.extend(raw.into_iter().map(wrap_clipped));
            }
            if let Some(id) = wid {
                if let Some(bounds) = union_element_bounds(&elements[window_elem_start..], scale) {
                    let surface_bounds = surface_bounds
                        .unwrap_or_else(|| Rectangle::new(Point::from((0, 0)), Size::from((0, 0))));
                    window_draw.insert(
                        id,
                        caches::WindowDrawState {
                            bounds,
                            surface_bounds,
                            alpha_bits: alpha.to_bits(),
                        },
                    );
                }
            }
        }
        animation_damage = window_animation_damage(&previous_window_draw, &window_draw);
        scene_cache.window_draw = window_draw;

        // R-6: skip drawing elements completely covered by opaque upper elements.
        let geometries: Vec<Rectangle<i32, Physical>> = elements
            .iter()
            .map(|element| element.geometry(scale))
            .collect();
        let alphas: Vec<f32> = elements.iter().map(|element| element.alpha()).collect();
        let opaque: Vec<Vec<Rectangle<i32, Physical>>> = elements
            .iter()
            .zip(&geometries)
            .map(|(element, geometry)| {
                if element.alpha() < 0.999 {
                    return Vec::new();
                }
                element
                    .opaque_regions(scale)
                    .into_iter()
                    .map(|region| Rectangle::new(geometry.loc + region.loc, region.size))
                    .collect()
            })
            .collect();
        let keep = visible_element_mask(&geometries, &opaque, &alphas);
        let occluded = keep.iter().filter(|visible| !**visible).count();
        state.stats.occluded_elements = occluded;
        if occluded > 0 {
            let mut filtered = Vec::with_capacity(elements.len() - occluded);
            for (element, visible) in elements.into_iter().zip(keep) {
                if visible {
                    filtered.push(element);
                }
            }
            elements = filtered;
        }
        scene_cache.elements = elements;
        scene_cache.key = if scene_time_dependent {
            None
        } else {
            Some(scene_key)
        };
    }
    let scene_elements: &[MistyRenderElement] = &scene_cache.elements;

    // カーソルは別配列に集める。オーバーレイ・方眼・Marksより後 (最前面) に
    // 描画し、何にも隠れないようにする。
    // IME候補ウィンドウは窓・オーバーレイの上、カーソルの下に描く。
    // Top/Overlay レイヤーは窓・HTMLオーバーレイの前面、IME/カーソルの背面。
    let mut cursor_elements: Vec<MistyRenderElement> =
        layer_shell::render_layers(output, renderer, scale, &[WlrLayer::Top, WlrLayer::Overlay])
            .into_iter()
            .map(MistyRenderElement::Surface)
            .collect();
    cursor_elements.extend(ime::render_popups(state, renderer, scale, output));
    // カーソル要素は別配列に集める。DRMバックエンドはHWカーソル面へ渡し、
    // winit等はシーン最前面へ描画する。
    let mut cursor: Vec<MistyRenderElement> = Vec::new();
    match &cursor_draw {
        Some(CursorDraw::ClientSurface(surface, pos)) => {
            cursor.extend(
                crate::surface_tree::render_elements_bottom_to_top::<
                    _,
                    WaylandSurfaceRenderElement<GlesRenderer>,
                >(renderer, surface, *pos, scale, 1.0)
                .into_iter()
                .map(MistyRenderElement::CursorSurface),
            );
        }
        Some(CursorDraw::Named(icon, pos)) => {
            let scale_u32 = output.current_scale().integer_scale().max(1) as u32;
            if let Some((buffer, hotspot)) =
                state
                    .cursor_theme
                    .get_or_load(renderer, icon.name(), scale_u32)
            {
                let pos = *pos - hotspot;
                // メモリ裏付け要素にする。DRMではHWカーソル面へコピーされる。
                if let Ok(el) = smithay::backend::renderer::element::memory::MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    pos.to_f64(),
                    buffer,
                    None,
                    None,
                    None,
                    Kind::Cursor,
                ) {
                    cursor.push(MistyRenderElement::Memory(el));
                }
            }
        }
        None => {}
    }

    // 診断: ウィンドウ数・描画要素数・commit数に変化があれば記録
    let stats = (
        state.space.elements().count(),
        scene_elements.len(),
        state.stats.commits,
    );
    if state.stats.last_frame_stats != Some(stats) {
        state.stats.last_frame_stats = Some(stats);
        tracing::info!(
            "render stats: {} window(s), {} element(s), {} commit(s)",
            stats.0,
            stats.1,
            stats.2
        );
    }

    // 内蔵HTMLオーバーレイのテクスチャ化 (frame生成前にimportを済ませる)
    let mut overlay_changed = false;
    let mut overlay_damage: Vec<Rectangle<i32, Physical>> = Vec::new();
    if let Some(pixmap) = new_overlay {
        let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
        let diff_rect = ov
            .last_diff
            .map(|(x, y, w, h)| Rectangle::new((x, y).into(), (w, h).into()));
        match renderer.import_memory(pixmap.data(), Fourcc::Abgr8888, (pw, ph).into(), false) {
            Ok(tex) => {
                ov.tex = Some(tex);
                if hud.is_none() && transform == Transform::Normal {
                    if let Some(rect) = diff_rect {
                        overlay_damage.push(rect);
                    } else {
                        overlay_changed = true;
                    }
                } else {
                    overlay_changed = true;
                }
                state.stats.overlay_ms = ui_scene.engine.last_render_ms();
                state.stats.overlay_renders += 1;
            }
            Err(e) => tracing::warn!("overlay texture import failed: {e:?}"),
        }
    }
    // この出力のオーバーレイテクスチャ (無ければ描かない)。
    let overlay_tex = ov.tex.clone();
    ui_scene.render = ov;
    state.ui_scenes.put_scene(ui_scene);

    // 出力別layer (バー/パネル) のテクスチャ化。
    // z-orderは registry のlayer順 (古い=背面 → 新しい=前面) に従う。
    let mut layer_draws: Vec<(GlesTexture, i32, i32)> = Vec::new();
    let layer_specs = state.layers.effective_specs(&out_name);
    for spec in layer_specs {
        let Some(mut layer_scene) = state.ui_scenes.take_layer_scene(output, &spec.id) else {
            continue;
        };
        let mut layer_ov = std::mem::take(&mut layer_scene.render);
        layer_ov.frame += 1;
        let rect = layer_scene.rect;
        let mut new_pixmap = None;
        if state.render_flags.draw_overlay {
            let periodic = layer_ov.frame.is_multiple_of(60);
            new_pixmap = update_output_overlay(
                &mut layer_ov,
                &mut layer_scene.engine,
                &spec.html,
                smithay::utils::Size::<i32, Physical>::from((rect.size.w, rect.size.h)),
                ov_scale,
                periodic,
                false,
            );
        } else {
            layer_ov.tex = None;
            layer_ov.last_pixels = None;
            layer_ov.last_diff = None;
        }
        if let Some(pixmap) = new_pixmap {
            let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
            match renderer.import_memory(pixmap.data(), Fourcc::Abgr8888, (pw, ph).into(), false) {
                Ok(tex) => {
                    layer_ov.tex = Some(tex);
                    overlay_damage.push(rect);
                    state.stats.overlay_ms += layer_scene.engine.last_render_ms();
                    state.stats.overlay_renders += 1;
                }
                Err(e) => tracing::warn!("layer texture import failed: {e:?}"),
            }
        }
        if let Some(tex) = layer_ov.tex.clone() {
            layer_draws.push((tex, rect.loc.x, rect.loc.y));
        }
        layer_scene.render = layer_ov;
        state.ui_scenes.put_layer_scene(layer_scene);
    }

    // Marks縁・方眼テクスチャの準備 (frame生成前にimportを済ませる)
    let mut mark_draws: Vec<(GlesTexture, i32, i32)> = Vec::new();
    for (i, m) in state.marks.iter().enumerate() {
        if let Some(((r, g, b), bw)) = m.border {
            let base_radius = m.radius.unwrap_or(8);
            // 補間中は補間矩形で縁も位置・サイズを合わせる (タイル基盤のアニメ)
            let (mx, my, mw, mh) = mark_rect.get(&i).copied().unwrap_or((m.x, m.y, m.w, m.h));
            let (mw, mh) = (mw.max(bw * 2 + 2), mh.max(bw * 2 + 2));
            // Medium: 塗りは目標サイズのテクスチャを縮尺描画するため、縁の角丸も
            // 同じ比率でスケールさせて角を一致させる。Highは等倍描画なので固定。
            let radius = if high_marks {
                base_radius
            } else {
                ((base_radius as f64) * (mw as f64 / m.w.max(1) as f64))
                    .round()
                    .max(1.0) as i32
            };
            let key = (mw, mh, radius, r, g, b, bw);
            if !state.tex.mark_tex.contains_key(&key) {
                if state.tex.mark_tex.len() > 32 {
                    state.tex.mark_tex.clear();
                }
                if let Some(t) = effects::import_border_gl(renderer, mw, mh, radius, bw, (r, g, b))
                {
                    state.tex.mark_tex.insert(key, t);
                }
            }
            if let Some(t) = state.tex.mark_tex.get(&key) {
                let (pos, inset) = mark_physical_geometry(mx, my, bw, output_origin, scale);
                mark_draws.push((t.clone(), pos.x - inset, pos.y - inset));
            }
        }
    }
    let mut grid_draw: Option<(GlesTexture, f32)> = None;
    if state.grid_config.show && state.grid_config.step_x >= 20 && state.grid_config.step_y >= 20 {
        let (r, g, b) = state.grid_config.color;
        let (fr, fg, fb, fa8) = match state.grid_config.fill {
            Some(((fr, fg, fb), fa)) => (fr, fg, fb, (fa.clamp(0.0, 0.5) * 255.0) as u8),
            None => (0, 0, 0, 0),
        };
        // 歩幅は論理px指定。テクスチャは物理pxで生成するため scale を掛けておく
        // (さらに 1:1 で描画するため、論理上の歩幅が保たれる)。
        let step_x = ((state.grid_config.step_x as f64 * ov_scale) as i32).max(20);
        let step_y = ((state.grid_config.step_y as f64 * ov_scale) as i32).max(20);
        let key = (size.w, size.h, step_x, step_y, r, g, b, fr, fg, fb, fa8);
        // 出力ごとにキャッシュする (出力間で毎回作り直さない)。
        let grid_key = output.name().to_string();
        let cached = state.tex.grid_tex.get(&grid_key).map(|(k, _)| *k);
        if cached != Some(key) {
            tracing::info!(
                "grid shown: {}x{} step={}x{}",
                size.w,
                size.h,
                state.grid_config.step_x,
                state.grid_config.step_y
            );
            state.tex.grid_tex.remove(&grid_key);
            if let Some(pm) = effects::grid_pixmap(
                size.w,
                size.h,
                step_x,
                step_y,
                (r, g, b),
                state.grid_config.fill,
            ) {
                match renderer.import_memory(
                    pm.data(),
                    Fourcc::Abgr8888,
                    (size.w, size.h).into(),
                    false,
                ) {
                    Ok(t) => {
                        state.tex.grid_tex.insert(grid_key.clone(), (key, t));
                    }
                    Err(e) => tracing::warn!("grid texture import failed: {e:?}"),
                }
            }
        }
        if let Some((_, t)) = state.tex.grid_tex.get(&grid_key) {
            grid_draw = Some((t.clone(), state.grid_config.alpha));
        }
    } else {
        state.tex.grid_tex.clear();
    }

    // 描画レイヤー状態を公開 (デバッグ・UI診断用)。
    // 内容が変わるまでJSON生成を省略する (毎フレームのformat!/serializeを回避)。
    let debug_sig = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        size.w.hash(&mut h);
        size.h.hash(&mut h);
        state.render_flags.draw_overlay.hash(&mut h);
        state.grid_config.show.hash(&mut h);
        state.render_flags.draw_cursor.hash(&mut h);
        state.window_config.titlebar.hash(&mut h);
        state.window_config.margin.hash(&mut h);
        state.marks.len().hash(&mut h);
        state.effects_config.shadows.hash(&mut h);
        state.effects_config.border_active().hash(&mut h);
        state.mark_anim.total().hash(&mut h);
        state.anim_config.marks.as_str().hash(&mut h);
        state.inspect.hash(&mut h);
        // 出力ごとのscene/オーバーレイ状態 (2画面検証で使う)。
        for scene in state.ui_scenes.debug_scenes() {
            scene.output.hash(&mut h);
            scene.scene_id.hash(&mut h);
            scene.html_hash.hash(&mut h);
            scene.animating.hash(&mut h);
            scene.has_texture.hash(&mut h);
            scene.focused.hash(&mut h);
            scene.hovered.hash(&mut h);
            scene.wants_keyboard.hash(&mut h);
        }
        for m in &state.marks {
            m.x.hash(&mut h);
            m.y.hash(&mut h);
            m.w.hash(&mut h);
            m.h.hash(&mut h);
            m.name.hash(&mut h);
            m.radius.hash(&mut h);
            m.border.hash(&mut h);
            m.fill.map(|(rgb, a)| (rgb, a.to_bits())).hash(&mut h);
        }
        h.finish()
    };
    if state.stats.debug_sig != Some(debug_sig) {
        state.stats.debug_sig = Some(debug_sig);
        // 出力ごとのscene/オーバーレイ状態。
        let scenes = state.ui_scenes.debug_scenes();
        let overlays: Vec<serde_json::Value> = scenes
            .iter()
            .map(|scene| {
                serde_json::json!({
                    "output": scene.output,
                    "sceneId": scene.scene_id,
                    "hash": scene.html_hash,
                    "tex": scene.has_texture,
                    "animating": scene.animating,
                    "frames": scene.frames,
                    "focused": scene.focused,
                    "hovered": scene.hovered,
                    "wantsKeyboard": scene.wants_keyboard,
                    "hasDocument": scene.has_document,
                    "focusedTextLen": scene.focused_text_len,
                })
            })
            .collect();
        let dbg = serde_json::json!({
            "output": { "w": size.w, "h": size.h, "scale": ov_scale },
            "layers": {
                "overlay": state.render_flags.draw_overlay,
                "grid": state.grid_config.show,
                "cursor": state.render_flags.draw_cursor,
                "titlebar": state.window_config.titlebar,
                "window_margin": state.window_config.margin,
                "marks": state.marks.len(),
                "shadows": state.effects_config.shadows,
                "border": state.effects_config.border_active(),
                "mark_anim": state.mark_anim.total(),
                "mark_anim_quality": state.anim_config.marks.as_str(),
            },
            "marks": state.marks_debug(),
            "scenes": overlays.clone(),
            "overlays": overlays,
        });
        js::set_debug_snapshot(dbg.to_string());
    }

    let full = Rectangle::from_size(size);
    // この出力の要求だけを満たすときだけキャプチャ準備をする
    // (他出力の要求で全画面再描画しないため)。
    let needs_capture = state
        .screencopy_frames
        .iter()
        .any(|f| f.buffer.is_some() && f.output == out_name);

    Prepared {
        full,
        scale,
        scene_cache,
        grid_draw,
        overlay: overlay_tex,
        layer_draws,
        mark_draws,
        decoration_damage,
        overlay_damage,
        animation_damage,
        cursor_elements,
        cursor,
        needs_capture,
        overlay_changed,
        cursor_visible: !cursor_hidden && cursor_draw.is_none(),
        frame_windows,
    }
}

/// 2つの物理矩形の外接矩形を返す。
fn union_physical_rect(
    a: Rectangle<i32, Physical>,
    b: Rectangle<i32, Physical>,
) -> Rectangle<i32, Physical> {
    let x0 = a.loc.x.min(b.loc.x);
    let y0 = a.loc.y.min(b.loc.y);
    let x1 = (a.loc.x + a.size.w).max(b.loc.x + b.size.w);
    let y1 = (a.loc.y + a.size.h).max(b.loc.y + b.size.h);
    Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
}

/// 2つの矩形の外接矩形を返す。
#[cfg(all(test, feature = "drm"))]
fn union_rect(
    a: Rectangle<i32, Physical>,
    b: Rectangle<i32, Physical>,
) -> Rectangle<i32, Physical> {
    let x0 = a.loc.x.min(b.loc.x);
    let y0 = a.loc.y.min(b.loc.y);
    let x1 = (a.loc.x + a.size.w).max(b.loc.x + b.size.w);
    let y1 = (a.loc.y + a.size.h).max(b.loc.y + b.size.h);
    Rectangle::new((x0, y0).into(), ((x1 - x0).max(1), (y1 - y0).max(1)).into())
}

/// このフレームで実際に書き込む領域を、バッファageに応じた履歴のunionで求める。
/// 返り値は (書き込み領域, 現在フレームの変化領域)。
#[cfg(all(test, feature = "drm"))]
fn age_damage(
    current: Vec<Rectangle<i32, Physical>>,
    age: u8,
    history: &mut std::collections::VecDeque<Rectangle<i32, Physical>>,
    full: Rectangle<i32, Physical>,
) -> (Vec<Rectangle<i32, Physical>>, Rectangle<i32, Physical>) {
    let current_bbox = current
        .iter()
        .copied()
        .fold(None, |acc, r| Some(acc.map_or(r, |a| union_rect(a, r))))
        .unwrap_or(full);
    history.push_back(current_bbox);
    while history.len() > 8 {
        history.pop_front();
    }
    // age=0 は未使用バッファ、履歴不足時は安全側で全画面。
    if age == 0 || age as usize > history.len() {
        return (vec![full], current_bbox);
    }
    let draw = history
        .iter()
        .rev()
        .take(age as usize)
        .copied()
        .fold(None, |acc, r| Some(acc.map_or(r, |a| union_rect(a, r))))
        .unwrap_or(full);
    (vec![draw], current_bbox)
}

/// サーフェス要素のId→直前描画commitの対応 (部分再描画用)。
/// Id は内部に Atomic を持つが Eq/Hash は安定なのでキーとして使える。
#[cfg(feature = "drm")]
#[allow(clippy::mutable_key_type)]
pub(crate) type SurfaceCommitMap = std::collections::HashMap<
    smithay::backend::renderer::element::Id,
    smithay::backend::renderer::utils::CommitCounter,
>;

/// クライアントサーフェス要素 (Surface/ScaledSurface) のcommit由来damageを
/// 出力座標で集める。合成テクスチャ (Cursor) はIdが毎フレーム変わるため対象外。
/// `commits` は全描画フレームで更新し、次フレームの damage_since が正しく出るようにする。
#[cfg(feature = "drm")]
#[allow(clippy::mutable_key_type)]
fn collect_surface_damage(
    elements: &[MistyRenderElement],
    scale: Scale<f64>,
    commits: &mut SurfaceCommitMap,
) -> Vec<Rectangle<i32, Physical>> {
    let mut out: Vec<Rectangle<i32, Physical>> = Vec::new();
    for e in elements {
        collect_element_surface_damage(e, scale, commits, &mut out);
    }
    out
}

/// 1要素分のサーフェスcommit damageを集める。
///
/// `Clipped` の内側に `ScaledSurface` がある場合も必ず内側を処理する。
/// 以前は clip 付き scaled surface を `_ => {}` で落としていたため、
/// Focus のクリップ内で一時的に光学スケール表示されている間の
/// クライアントcommit damageが丸ごと欠落していた。
#[cfg(feature = "drm")]
#[allow(clippy::mutable_key_type)]
fn collect_element_surface_damage(
    element: &MistyRenderElement,
    scale: Scale<f64>,
    commits: &mut SurfaceCommitMap,
    out: &mut Vec<Rectangle<i32, Physical>>,
) {
    use smithay::backend::renderer::element::Element;
    match element {
        MistyRenderElement::Surface(el) => {
            let id = el.id().clone();
            let last = commits.get(&id).copied();
            let cur = el.current_commit();
            let loc = el.geometry(scale).loc;
            for mut d in el.damage_since(scale, last) {
                // 端の丸め差で1px残らないよう左右上下を1px広げる。
                d.loc += loc;
                d.loc.x -= 1;
                d.loc.y -= 1;
                d.size.w += 2;
                d.size.h += 2;
                out.push(d);
            }
            commits.insert(id, cur);
        }
        MistyRenderElement::ScaledSurface(el, origin, fx, fy) => {
            let id = el.id().clone();
            let cur = el.current_commit();
            // 光学スケール中は旧バッファ表示なので、commit差分が無くても
            // 窓全体を安全側で再描画する。
            out.push(scale_rect_about(*origin, el.geometry(scale), *fx, *fy));
            commits.insert(id, cur);
        }
        MistyRenderElement::Clipped(inner, clip) => {
            let mut inner_damage = Vec::new();
            collect_element_surface_damage(inner, scale, commits, &mut inner_damage);
            for d in inner_damage {
                if let Some(clipped) = intersect_physical(d, *clip) {
                    out.push(clipped);
                }
            }
        }
        MistyRenderElement::Cursor(_)
        | MistyRenderElement::CursorSurface(_)
        | MistyRenderElement::Texture(_)
        | MistyRenderElement::Memory(_) => {}
    }
}

/// damage 矩形へ、要素差分から検出できない更新領域を追加する。
///
/// 窓装飾テクスチャの再importは commit 差分を持たないため、
/// [`collect_surface_damage`] では検出できない。書き換わる矩形を明示して
/// damage へ足すことで、DRMの部分更新でも装飾が新しい内容に追従する。
///
/// 空の矩形は追加しない (出力外へclipされる rectangle を増やすと
/// 部分更新の領域計算が壊れるため)。
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
fn extend_damage(damage: &mut Vec<Rectangle<i32, Physical>>, extra: &[Rectangle<i32, Physical>]) {
    for rect in extra {
        if rect.size.w > 0 && rect.size.h > 0 {
            damage.push(*rect);
        }
    }
}

/// 重なり合う damage 矩形を1つに統合する。
///
/// 描画は damage 矩形ごとに要素を再描画するため、矩形が重なっていると
/// 半透明ウィンドウが同じフレーム内で複数回 alpha 合成され、本来より
/// 不透明になる (例: 移動アニメーションの旧矩形と新矩形、ScaledSurface の
/// 全窓 damage)。統合後の矩形同士は重ならないので、各画素は高々1回だけ
/// 描画される。
#[cfg_attr(not(feature = "drm"), allow(dead_code))]
fn merge_overlapping_damage(damage: &mut Vec<Rectangle<i32, Physical>>) {
    let mut i = 0;
    while i < damage.len() {
        if damage[i].size.w <= 0 || damage[i].size.h <= 0 {
            damage.swap_remove(i);
            continue;
        }
        let mut j = i + 1;
        while j < damage.len() {
            let a = damage[i];
            let b = damage[j];
            if b.size.w <= 0 || b.size.h <= 0 {
                damage.swap_remove(j);
                continue;
            }
            // 境界が接する場合も含めて統合する (余分な結合は描画回数を
            // 増やさないが、矩形数の削減と重なり除去を単純化する)。
            let overlaps = a.loc.x <= b.loc.x + b.size.w
                && b.loc.x <= a.loc.x + a.size.w
                && a.loc.y <= b.loc.y + b.size.h
                && b.loc.y <= a.loc.y + a.size.h;
            if overlaps {
                let x0 = a.loc.x.min(b.loc.x);
                let y0 = a.loc.y.min(b.loc.y);
                let x1 = (a.loc.x + a.size.w).max(b.loc.x + b.size.w);
                let y1 = (a.loc.y + a.size.h).max(b.loc.y + b.size.h);
                damage[i] = Rectangle::new(Point::from((x0, y0)), Size::from((x1 - x0, y1 - y0)));
                damage.swap_remove(j);
                j = i + 1;
            } else {
                j += 1;
            }
        }
        i += 1;
    }
}

/// pending callback batchの解決状態。
#[cfg(feature = "drm")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingBatchState {
    /// present完了を待っている。
    Pending,
    /// vblank acknowledgementで完了した。
    Completed,
    /// presentされないままdiscardした。
    Discarded,
}

/// present完了まで保持するcallback群。
///
/// `complete`はitemsを返すだけでsurface/clientへeventを送らないため、
/// backendがvblank acknowledgementを確定してから明示的にresolveできる。
#[cfg(feature = "drm")]
#[derive(Debug)]
struct PendingBatch<T> {
    items: Vec<T>,
    state: PendingBatchState,
}

#[cfg(feature = "drm")]
impl<T> Default for PendingBatch<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            state: PendingBatchState::Pending,
        }
    }
}

#[cfg(feature = "drm")]
impl<T> PendingBatch<T> {
    fn new(items: Vec<T>) -> Self {
        Self {
            items,
            state: PendingBatchState::Pending,
        }
    }

    #[cfg(test)]
    fn state(&self) -> PendingBatchState {
        self.state
    }

    /// vblank完了としてitemsを取り出す。
    fn complete(&mut self) -> Vec<T> {
        if self.state == PendingBatchState::Pending {
            self.state = PendingBatchState::Completed;
        }
        std::mem::take(&mut self.items)
    }

    /// presentされないままitemsを取り出す。
    fn discard(&mut self) -> Vec<T> {
        if self.state == PendingBatchState::Pending {
            self.state = PendingBatchState::Discarded;
        }
        std::mem::take(&mut self.items)
    }
}

/// DRM frameのpresent完了まで保留するclient callback。
///
/// frame callbackとpresentation feedbackは、queue_frameの受付ではなく
/// vblank acknowledgementまで送らない。queue失敗/output removal時は
/// frame callbackをsurfaceへ戻し、feedbackをdiscardedにする。
#[cfg(feature = "drm")]
#[derive(Debug, Default)]
pub(crate) struct PendingFrameCallbacks {
    frame_callbacks: PendingBatch<(
        WlSurface,
        smithay::reexports::wayland_server::protocol::wl_callback::WlCallback,
    )>,
    presentation_feedbacks:
        PendingBatch<smithay::wayland::presentation::PresentationFeedbackCallback>,
    presentation_seq: Option<u64>,
}

#[cfg(feature = "drm")]
impl PendingFrameCallbacks {
    /// 描画対象window/layerからcallbackを取り出す。
    #[allow(clippy::mutable_key_type)]
    pub(crate) fn capture(windows: &[Window], layers: &[WlSurface]) -> Self {
        use smithay::wayland::compositor::{with_surface_tree_downward, TraversalAction};

        let mut roots: Vec<WlSurface> = Vec::new();
        for window in windows {
            if let Some(surface) = window.wl_surface() {
                roots.push(surface.as_ref().clone());
                roots.extend(
                    PopupManager::popups_for_surface(&surface)
                        .map(|(popup, _)| popup.wl_surface().clone()),
                );
            }
        }
        for surface in layers {
            roots.push(surface.clone());
            roots.extend(
                PopupManager::popups_for_surface(surface)
                    .map(|(popup, _)| popup.wl_surface().clone()),
            );
        }

        let mut frame_callbacks = Vec::new();
        let mut presentation_feedbacks = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for root in roots {
            if !seen.insert(root.id()) {
                continue;
            }
            with_surface_tree_downward(
                &root,
                (),
                |_, _, _| TraversalAction::DoChildren(()),
                |surface, states, _| {
                    let callbacks = std::mem::take(
                        &mut states
                            .cached_state
                            .get::<smithay::wayland::compositor::SurfaceAttributes>()
                            .current()
                            .frame_callbacks,
                    );
                    frame_callbacks.extend(
                        callbacks
                            .into_iter()
                            .map(|callback| (surface.clone(), callback)),
                    );
                    let feedback = std::mem::take(
                        &mut states
                            .cached_state
                            .get::<PresentationFeedbackCachedState>()
                            .current()
                            .callbacks,
                    );
                    presentation_feedbacks.extend(feedback);
                },
                |_, _, _| true,
            );
        }

        Self {
            frame_callbacks: PendingBatch::new(frame_callbacks),
            presentation_feedbacks: PendingBatch::new(presentation_feedbacks),
            presentation_seq: None,
        }
    }

    pub(crate) fn set_presentation_seq(&mut self, seq: u64) {
        self.presentation_seq = Some(seq);
    }

    /// このフレームでクライアントへ返すべきcallbackが残っているか。
    pub(crate) fn has_pending(&self) -> bool {
        !self.frame_callbacks.items.is_empty() || !self.presentation_feedbacks.items.is_empty()
    }

    /// vblank acknowledgement後のcallback完了処理。
    pub(crate) fn complete(mut self, output: &Output, time: impl Into<Duration>) {
        let time = time.into();
        let frame_callbacks = self.frame_callbacks.complete();
        let presentation_feedbacks = self.presentation_feedbacks.complete();
        for (_, callback) in frame_callbacks {
            callback.done(time.as_millis() as u32);
        }
        let refresh = presentation_refresh(output);
        let seq = self.presentation_seq.unwrap_or(0);
        for feedback in presentation_feedbacks {
            feedback.presented(
                output,
                time,
                refresh,
                seq,
                wp_presentation_feedback::Kind::Vsync,
            );
        }
    }
}

#[cfg(feature = "drm")]
impl Drop for PendingFrameCallbacks {
    fn drop(&mut self) {
        // frameはpresentされなかったため、callbackをsurfaceへ戻す。
        for (surface, callback) in self.frame_callbacks.discard().into_iter().rev() {
            if !surface.alive() {
                continue;
            }
            with_states(&surface, |states| {
                states
                    .cached_state
                    .get::<smithay::wayland::compositor::SurfaceAttributes>()
                    .current()
                    .frame_callbacks
                    .insert(0, callback);
            });
        }
        // presentation feedbackには破棄を示すdiscarded eventを送る。
        for feedback in self.presentation_feedbacks.discard() {
            feedback.discarded();
        }
    }
}

/// DRMフレーム描画の結果: (変化領域, HWカーソル面, present待ちcallback)。
#[cfg(feature = "drm")]
pub(crate) type DrmFrameResult = (
    Vec<Rectangle<i32, Physical>>,
    Vec<MistyRenderElement>,
    PendingFrameCallbacks,
);

/// シーンを焼くオフスクリーンテクスチャとそのdamageトラッカー。
/// DRMバックエンドがDrmCompositorの主面要素として使う。
#[cfg(feature = "drm")]
pub(crate) struct DrmScene {
    buffer: smithay::backend::renderer::element::texture::TextureRenderBuffer<GlesTexture>,
    texture: GlesTexture,
    size: Size<i32, Physical>,
}

#[cfg(feature = "drm")]
impl DrmScene {
    pub(crate) fn new(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
    ) -> Result<Self, RenderError> {
        use smithay::backend::renderer::Offscreen;
        tracing::debug!("DrmScene::new size={}x{}", size.w, size.h);
        let buf_size: Size<i32, smithay::utils::Buffer> = (size.w, size.h).into();
        let texture: GlesTexture = renderer
            .create_buffer(Fourcc::Abgr8888, buf_size)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("scene create_buffer: {e:?}")))?;
        let buffer =
            smithay::backend::renderer::element::texture::TextureRenderBuffer::from_texture(
                renderer,
                texture.clone(),
                1,
                Transform::Normal,
                None,
            );
        Ok(Self {
            buffer,
            texture,
            size,
        })
    }

    pub(crate) fn texture(&self) -> GlesTexture {
        self.texture.clone()
    }

    /// scene textureの物理サイズ (display space)。
    ///
    /// transform変更で作り直されるため、damageの全体判定に使う。
    pub(crate) fn size(&self) -> Size<i32, Physical> {
        self.size
    }

    /// DrmCompositorへ渡す主面要素。
    ///
    /// シーンテクスチャは**物理px**で焼いてあるので、要素の論理サイズを
    /// 「物理px / scale」に指定する。Smithayが `logical * scale = 物理px`
    /// として描画するため、結果は 1:1 (拡大も縮小もされない) になる。
    ///
    /// src はテクスチャ全体 (buffer scale = 1 なので物理pxそのまま)。
    ///
    /// src/size を指定しないと、Smithayが `texture.size` を論理扱いして
    /// `scale` 倍に拡大し、画面外 (右下) へはみ出す。
    pub(crate) fn element(&self, scale: f64) -> TextureRenderElement<GlesTexture> {
        let (logical, src) = scene_element_layout(self.size, scale);
        TextureRenderElement::from_texture_render_buffer(
            (0.0, 0.0),
            &self.buffer,
            None,
            Some(src),
            Some(logical),
            Kind::default(),
        )
    }
}

/// 物理pxサイズのシーンを `logical * scale = 物理px` で 1:1 描画するための
/// 要素レイアウト (論理サイズと src) を計算する。
fn scene_element_layout(
    size: smithay::utils::Size<i32, smithay::utils::Physical>,
    scale: f64,
) -> (
    smithay::utils::Size<i32, smithay::utils::Logical>,
    smithay::utils::Rectangle<f64, smithay::utils::Logical>,
) {
    use smithay::utils::{Logical, Rectangle, Size};
    let scale = scale.max(0.1);
    let logical = Size::from((
        (size.w as f64 / scale).round() as i32,
        (size.h as f64 / scale).round() as i32,
    ));
    // src は buffer scale = 1 なので物理px (=テクスチャ全体のまま)。
    let src: Rectangle<f64, Logical> =
        Rectangle::from_size(Size::from((size.w as f64, size.h as f64)));
    (logical, src)
}

/// オフスクリーンのシーンテクスチャへ描画する。`damage` はテクスチャの
/// damageトラッカーへ記録され、次回の `DrmScene::element` に反映される。
#[cfg(feature = "drm")]
fn scene_render<F>(
    renderer: &mut GlesRenderer,
    scene: &mut DrmScene,
    damage: &[Rectangle<i32, Physical>],
    transform: Transform,
    draw: F,
) -> Result<(), RenderError>
where
    F: FnOnce(
        &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        &[Rectangle<i32, Physical>],
    ) -> Result<(), RenderError>,
{
    use smithay::backend::renderer::{Bind, Frame, Renderer};
    let size = scene.size;
    let damage_buf: Vec<Rectangle<i32, smithay::utils::Buffer>> = damage
        .iter()
        .map(|r| Rectangle::new((r.loc.x, r.loc.y).into(), (r.size.w, r.size.h).into()))
        .collect();
    scene.buffer.render().draw(|tex| {
        let mut target = renderer
            .bind(tex)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("scene bind: {e:?}")))?;
        let mut frame = renderer
            .render(&mut target, size, transform)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("scene render: {e:?}")))?;
        draw(&mut frame, damage)?;
        let _sync = frame
            .finish()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("scene finish: {e:?}")))?;
        Ok(damage_buf)
    })
}

/// シーンをオフスクリーンテクスチャへ描画し、変化領域とカーソル要素を返す。
/// 表示は DrmCompositor (呼び出し側) が行い、HWカーソル面も同コンポジタが扱う。
/// 出力transformはDrmCompositor側で適用されるため、ここでは Normal で描く。
#[cfg(feature = "drm")]
#[allow(clippy::too_many_arguments, clippy::mutable_key_type)]
pub(crate) fn render_drm_frame(
    state: &mut MistyState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scene: &mut DrmScene,
    structural: bool,
    surface_commits: &mut SurfaceCommitMap,
) -> Result<DrmFrameResult, RenderError> {
    use smithay::backend::renderer::{Bind, Frame};

    let size = scene.size;
    let scale = Scale::from(outputs::scale(output));
    let full = Rectangle::from_size(size);

    // セッションロック中はロック面のみ (カーソルなし)。
    if state.session_lock.active() {
        let elems: Vec<MistyRenderElement> =
            session_lock::render_surfaces(state, renderer, scale, output)
                .into_iter()
                .map(MistyRenderElement::Surface)
                .collect();
        let damage = vec![full];
        scene_render(
            renderer,
            scene,
            &damage,
            Transform::Normal,
            |frame, damage| {
                frame
                    .clear([0.0, 0.0, 0.0, 1.0].into(), damage)
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("drm locked clear: {e:?}")))?;
                for elem in elems.iter() {
                    elem.draw(frame, damage, scale).map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("drm locked draw: {e:?}"))
                    })?;
                }
                Ok(())
            },
        )?;
        // lock中のscreencopyも、このframeのlock surface contentを返す。
        // ここでcopyしないとrequestがlock解除まで保留され、解除後の通常
        // overlay/画面を返してしまう。
        if !state.screencopy_frames.is_empty() {
            let mut texture = scene.texture();
            let target = renderer.bind(&mut texture);
            if let Ok(target) = target {
                let _ = screencopy::capture_pending(state, renderer, &target, &output.name());
            }
        }
        // frame callbackとpresent acknowledgementは、DRM backendのvblank完了後に送る。
        return Ok((damage, Vec::new(), PendingFrameCallbacks::default()));
    }

    let mut prepared = prepare_scene(state, renderer, output, size);
    // frame callbackとpresentation feedbackはqueue_frame後のvblank完了まで
    // 保留する。callbackをこの時点で送ると、queue失敗やまだpresentしていない
    // frameをclientへ完了扱いとして通知してしまう。
    // damage判定より先に取り出すのは、見た目のdamageが0でもcallback待ちの
    // clientへ次vblankを返すため。
    let callbacks = PendingFrameCallbacks::capture(
        &prepared.frame_windows,
        &layer_shell::frame_surfaces(output),
    );

    // サーフェス内容の変化 (commit) を要素単位で集める。
    let mut content_damage =
        collect_surface_damage(&prepared.scene_cache.elements, scale, surface_commits);
    content_damage.extend(collect_surface_damage(
        &prepared.cursor_elements,
        scale,
        surface_commits,
    ));
    // カーソルはHWカーソル面へ渡すため、シーンのdamageには含めない。

    // 変化が局所化できない場合は全画面。シーンテクスチャは内容を保持するため
    // バッファageによるunionは不要。
    let mut damage: Vec<Rectangle<i32, Physical>> =
        if structural || prepared.needs_capture || prepared.overlay_changed {
            vec![full]
        } else {
            content_damage
        };
    if !prepared.overlay_changed {
        extend_damage(&mut damage, &prepared.overlay_damage);
    }
    // ウィンドウの位置・サイズ・フェード変化は commit 差分を持たないため、
    // 旧新描画矩形を明示して部分更新でも残像なく描き直す。
    extend_damage(&mut damage, &prepared.animation_damage);
    // 窓装飾テクスチャの再importは commit 差分を持たないため、要素単位の
    // damage収集では検出できない。書き換わる矩形を明示して再描画する。
    extend_damage(&mut damage, &prepared.decoration_damage);
    damage.retain_mut(|r| match r.intersection(full) {
        Some(i) => {
            *r = i;
            true
        }
        None => false,
    });
    merge_overlapping_damage(&mut damage);
    // 画面に変化が無くてもframe callback待ちのclientは次vblankで起こす。
    // 1pxだけ再描画扱いにしてqueue_frameを成立させる (内容は同じに戻る)。
    if damage.is_empty() && callbacks.has_pending() && full.size.w > 0 && full.size.h > 0 {
        damage.push(Rectangle::new(
            Point::from((full.loc.x, full.loc.y)),
            Size::from((1, 1)),
        ));
    }

    if !damage.is_empty() {
        let scene_elements = &prepared.scene_cache.elements;
        let grid = prepared.grid_draw.as_ref();
        let layer_draws = &prepared.layer_draws;
        let overlay = prepared.overlay.as_ref();
        let marks = &prepared.mark_draws;
        let cursor_layer = &prepared.cursor_elements;
        let cursor = &prepared.cursor;
        scene_render(
            renderer,
            scene,
            &damage,
            Transform::Normal,
            |frame, damage| {
                draw_main_scene(
                    frame,
                    damage,
                    scale,
                    grid,
                    scene_elements,
                    layer_draws,
                    overlay,
                    marks,
                    cursor_layer,
                    cursor,
                    drm_cursor_compositing(output),
                    output.current_transform(),
                )
            },
        )?;
    }

    if prepared.needs_capture {
        let mut tex = scene.texture();
        let target = renderer.bind(&mut tex);
        if let Ok(target) = target {
            let _ = screencopy::capture_pending(state, renderer, &target, &output.name());
        }
    }

    // 回転出力ではカーソルをsceneへ焼いたので、HW cursor planeには渡さない
    // (二重描画になる)。
    let cursor = std::mem::take(&mut prepared.cursor);
    let hw_cursor = if drm_cursor_compositing(output).draws_in_scene() {
        Vec::new()
    } else {
        cursor
    };
    state
        .scenes
        .insert(output.name().to_string(), prepared.scene_cache);
    Ok((damage, hw_cursor, callbacks))
}

pub(crate) fn render(
    state: &mut MistyState,
    backend: &mut smithay::backend::winit::WinitGraphicsBackend<GlesRenderer>,
    output: &Output,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Bind, Frame, Offscreen, Renderer, Texture};
    use smithay::utils::{Physical, Size};

    // セッションロック中はロック面のみを描画する。
    if state.session_lock.active() {
        return render_locked(state, backend, output);
    }

    let size: Size<i32, Physical> = backend.window_size();
    let _captured;
    let prepared;
    {
        let (renderer, mut framebuffer) = backend
            .bind()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("bind: {e:?}")))?;
        prepared = prepare_scene(state, renderer, output, size);
        let scene_elements = &prepared.scene_cache.elements;
        let full = prepared.full;
        let scale = prepared.scale;
        let logical_transform = winit_logical_transform(output);
        let framebuffer_transform = winit_framebuffer_transform(output);
        let needs_capture = prepared.needs_capture;
        if needs_capture {
            // winit のスワップチェーンは内容を保持しないため、ウィンドウ
            // サーフェスから直接 ReadPixels するとサーフェスが壊れる。
            // いったんオフスクリーンへ描画し、そこからコピーする。
            let buf_size: Size<i32, smithay::utils::Buffer> = (size.w, size.h).into();
            let mut tex = match state.tex.screencopy_tex.take() {
                Some(t) if t.size() == buf_size => t,
                _ => renderer
                    .create_buffer(Fourcc::Xrgb8888, buf_size)
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("offscreen create: {e:?}")))?,
            };
            {
                let mut off_fb = renderer
                    .bind(&mut tex)
                    .map_err(|e| RenderError::Other(anyhow::anyhow!("offscreen bind: {e:?}")))?;
                {
                    let mut frame = renderer
                        .render(&mut off_fb, size, logical_transform)
                        .map_err(|e| {
                            RenderError::Other(anyhow::anyhow!("offscreen render: {e:?}"))
                        })?;
                    draw_main_scene(
                        &mut frame,
                        &[full],
                        scale,
                        prepared.grid_draw.as_ref(),
                        scene_elements,
                        &prepared.layer_draws,
                        prepared.overlay.as_ref(),
                        &prepared.mark_draws,
                        &prepared.cursor_elements,
                        &prepared.cursor,
                        CursorCompositing::Scene,
                        output.current_transform(),
                    )?;
                    let _ = frame.finish().map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("offscreen finish: {e:?}"))
                    })?;
                }
                _captured = screencopy::capture_pending(state, renderer, &off_fb, &output.name());
            }

            // logical sceneをscreencopyへ渡したうえで、monitor transformと
            // Winit/EGLのY反転補正だけを最終framebufferへ適用する。
            // オフスクリーンもウィンドウも物理pxサイズなので、scale倍しない。
            let mut frame = renderer
                .render(&mut framebuffer, size, framebuffer_transform)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
            frame
                .render_texture_at(
                    &tex,
                    (0, 0).into(),
                    1,
                    Scale::from(1.0),
                    winit_capture_texture_transform(),
                    &[full],
                    &[],
                    1.0,
                )
                .map_err(|e| RenderError::Other(anyhow::anyhow!("blit: {e:?}")))?;
            let _syncpoint = frame
                .finish()
                .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
            state.tex.screencopy_tex = Some(tex);
        } else {
            let mut frame = renderer
                .render(&mut framebuffer, size, framebuffer_transform)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
            draw_main_scene(
                &mut frame,
                &[full],
                scale,
                prepared.grid_draw.as_ref(),
                scene_elements,
                &prepared.layer_draws,
                prepared.overlay.as_ref(),
                &prepared.mark_draws,
                &prepared.cursor_elements,
                &prepared.cursor,
                CursorCompositing::Scene,
                output.current_transform(),
            )?;
            // finish()の返すSyncPointは単一バックエンドでは不要なので破棄する
            // (swapが暗黙同期を提供する)
            let _syncpoint = frame
                .finish()
                .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
            _captured = false;
        }
    } // renderer / framebuffer の借用をここで終わらせる
    let full_damage = [Rectangle::from_size(size)];
    match backend.submit(Some(&full_damage)) {
        Ok(()) => {}
        Err(smithay::backend::SwapBuffersError::ContextLost(e)) => {
            return Err(RenderError::ContextLost(anyhow::anyhow!("submit: {e}")));
        }
        Err(e) => {
            return Err(RenderError::Other(anyhow::anyhow!("submit: {e:?}")));
        }
    }

    // frameコールバック
    let time = state.clock.now();
    for window in &prepared.frame_windows {
        window.send_frame(output, time, None, |_, _| Some(output.clone()));
    }
    layer_shell::send_frames(output, time);

    // presentation-time: 描画した面に feedback を返す
    let time = state.clock.now();
    let refresh = presentation_refresh(output);
    for window in &prepared.frame_windows {
        let mut feeds = Vec::new();
        if let Some(surface) = window.wl_surface() {
            let mut collect = |surface: &WlSurface| {
                with_states(surface, |states| {
                    feeds.append(
                        &mut states
                            .cached_state
                            .get::<PresentationFeedbackCachedState>()
                            .current()
                            .callbacks,
                    );
                })
            };
            collect(&surface);
            for (popup, _) in PopupManager::popups_for_surface(&surface) {
                collect(popup.wl_surface());
            }
        }
        for feedback in feeds {
            feedback.presented(
                output,
                time,
                refresh,
                state.stats.presentation_seq,
                wp_presentation_feedback::Kind::Vsync,
            );
        }
    }
    state.stats.presentation_seq += 1;

    backend.window().set_cursor_visible(prepared.cursor_visible);

    state
        .scenes
        .insert(output.name().to_string(), prepared.scene_cache);
    Ok(())
}

#[cfg(test)]
mod overlay_and_occlusion_tests {
    use super::*;
    use crate::overlay::OutputOverlay;
    use crate::ui::blitz::BlitzEngine;
    use crate::ui::UiEngine;
    use smithay::utils::Size;

    #[test]
    fn pixel_diff_bbox_reports_identical_and_changed_regions() {
        let a = vec![0_u8; 8 * 8 * 4];
        assert_eq!(pixel_diff_bbox(&a, &a, 8, 8), None);
        let mut b = a.clone();
        let offset = (2 * 8 + 3) * 4;
        b[offset..offset + 4].copy_from_slice(&[255, 0, 0, 255]);
        assert_eq!(pixel_diff_bbox(&a, &b, 8, 8), Some((3, 2, 1, 1)));
        let mut c = a.clone();
        for y in 1..4 {
            for x in 2..6 {
                let offset = (y * 8 + x) * 4;
                c[offset..offset + 4].fill(9);
            }
        }
        assert_eq!(pixel_diff_bbox(&a, &c, 8, 8), Some((2, 1, 4, 3)));
        assert_eq!(pixel_diff_bbox(&a, &a[..4], 8, 8), Some((0, 0, 8, 8)));
    }

    #[test]
    fn visible_element_mask_skips_fully_covered_lower_elements() {
        let rect = |x, y, w, h| Rectangle::new((x, y).into(), (w, h).into());
        let geometries = vec![
            rect(0, 0, 100, 100), // bottom, covered by middle
            rect(0, 0, 100, 100), // middle, opaque full output
            rect(10, 10, 10, 10), // top, transparent, covered but visible itself
        ];
        let opaque = vec![Vec::new(), vec![rect(0, 0, 100, 100)], Vec::new()];
        assert_eq!(
            visible_element_mask(&geometries, &opaque, &[1.0, 1.0, 1.0]),
            vec![false, true, true]
        );

        // Partial coverage and transparent upper elements do not hide a window.
        let geometries = vec![rect(0, 0, 100, 100), rect(0, 0, 50, 100)];
        let opaque = vec![Vec::new(), vec![rect(0, 0, 50, 100)]];
        assert_eq!(
            visible_element_mask(&geometries, &opaque, &[1.0, 1.0]),
            vec![true, true]
        );
        assert_eq!(
            visible_element_mask(&geometries, &opaque, &[1.0, 0.5]),
            vec![true, true]
        );
    }

    #[test]
    fn unchanged_overlay_frames_do_not_require_texture_reimport() {
        let html = "<style>html,body{margin:0;background:#000}</style><div>static</div>";
        let mut ui = BlitzEngine::new();
        ui.set_html(html, 32, 32, 1.0).expect("set html");
        let mut ov = OutputOverlay::default();
        let size = Size::<i32, Physical>::from((32, 32));
        assert!(update_output_overlay(&mut ov, &mut ui, html, size, 1.0, false, false).is_some());
        assert_eq!(ov.last_diff, Some((0, 0, 32, 32)));
        // Periodic redraw with identical pixels must not re-import the texture.
        assert!(update_output_overlay(&mut ov, &mut ui, html, size, 1.0, true, false).is_none());
        assert!(!ov.dirty);
        // A dirty mark that renders identical pixels is also a no-op.
        ov.dirty = true;
        assert!(update_output_overlay(&mut ov, &mut ui, html, size, 1.0, false, false).is_none());
        // A real visual change reports only the changed rectangle.
        let changed_html = "<style>html,body{margin:0;background:#000}#b{position:absolute;left:8px;top:4px;width:6px;height:5px;background:#f00}</style><div id=b></div>";
        ui.set_html(changed_html, 32, 32, 1.0)
            .expect("set changed html");
        ov.dirty = true;
        assert!(
            update_output_overlay(&mut ov, &mut ui, changed_html, size, 1.0, false, false)
                .is_some()
        );
        assert_eq!(ov.last_diff, Some((8, 4, 6, 5)));
    }
}

#[cfg(all(test, feature = "drm"))]
mod callback_tests {
    use super::{PendingBatch, PendingBatchState};

    #[test]
    fn drm_callbacks_stay_pending_until_vblank_completion() {
        let mut batch = PendingBatch::new(vec![1_u32, 2]);
        assert_eq!(batch.state(), PendingBatchState::Pending);
        assert_eq!(batch.items, vec![1, 2]);

        assert_eq!(batch.complete(), vec![1, 2]);
        assert_eq!(batch.state(), PendingBatchState::Completed);
        assert!(batch.complete().is_empty());

        let mut discarded = PendingBatch::new(vec![3_u32]);
        assert_eq!(discarded.discard(), vec![3]);
        assert_eq!(discarded.state(), PendingBatchState::Discarded);
    }
}

#[cfg(all(test, feature = "drm"))]
mod damage_tests {
    use super::{caches::WindowDrawState, window_animation_damage, HashMap, Physical, Rectangle};

    fn state(x: i32, y: i32, w: i32, h: i32, alpha: f32) -> WindowDrawState {
        WindowDrawState {
            bounds: rect(x, y, w, h),
            surface_bounds: rect(x, y, w, h),
            alpha_bits: alpha.to_bits(),
        }
    }

    #[test]
    fn window_animation_damage_covers_surface_geometry_change_inside_same_bounds() {
        let before = WindowDrawState {
            bounds: rect(0, 0, 200, 200),
            surface_bounds: rect(10, 10, 180, 180),
            alpha_bits: 1.0f32.to_bits(),
        };
        let after = WindowDrawState {
            bounds: rect(0, 0, 200, 200),
            surface_bounds: rect(10, 10, 170, 180),
            alpha_bits: 1.0f32.to_bits(),
        };
        let mut old = HashMap::new();
        old.insert(7, before);
        let mut new = HashMap::new();
        new.insert(7, after);
        let damage = window_animation_damage(&old, &new);
        assert!(damage.contains(&rect(0, 0, 200, 200)));
    }

    #[test]
    fn window_animation_damage_covers_old_and_new_bounds() {
        let mut before = HashMap::new();
        before.insert(1, state(10, 10, 100, 100, 1.0));
        before.insert(2, state(200, 10, 100, 100, 1.0));
        let mut after = HashMap::new();
        after.insert(1, state(50, 30, 100, 100, 1.0));
        after.insert(2, state(200, 10, 100, 100, 1.0));

        let damage = window_animation_damage(&before, &after);
        assert_eq!(damage, vec![rect(10, 10, 100, 100), rect(50, 30, 100, 100)]);
    }

    #[test]
    fn window_animation_damage_handles_fade_and_add_remove() {
        let mut before = HashMap::new();
        before.insert(1, state(10, 10, 100, 100, 1.0));
        before.insert(2, state(200, 10, 100, 100, 1.0));
        let mut after = HashMap::new();
        after.insert(1, state(10, 10, 100, 100, 0.5));
        after.insert(3, state(300, 10, 50, 50, 1.0));

        let damage = window_animation_damage(&before, &after);
        assert_eq!(damage.len(), 3);
        assert!(damage.contains(&rect(10, 10, 100, 100)));
        assert!(damage.contains(&rect(200, 10, 100, 100)));
        assert!(damage.contains(&rect(300, 10, 50, 50)));
    }

    #[test]
    fn window_animation_damage_is_empty_for_static_windows() {
        let mut before = HashMap::new();
        before.insert(1, state(10, 10, 100, 100, 1.0));
        let after = before.clone();
        assert!(window_animation_damage(&before, &after).is_empty());
    }

    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new((x, y).into(), (w, h).into())
    }

    #[test]
    fn age_one_uses_current_only() {
        let full = rect(0, 0, 100, 100);
        let mut history = std::collections::VecDeque::new();
        let (damage, _) = age_damage(vec![rect(10, 10, 20, 20)], 1, &mut history, full);
        assert_eq!(damage, vec![rect(10, 10, 20, 20)]);
    }

    #[test]
    fn age_two_unions_previous_frame() {
        let full = rect(0, 0, 100, 100);
        let mut history = std::collections::VecDeque::new();
        let _ = age_damage(vec![rect(10, 10, 20, 20)], 1, &mut history, full);
        let (damage, _) = age_damage(vec![rect(50, 50, 10, 10)], 2, &mut history, full);
        assert_eq!(damage, vec![rect(10, 10, 50, 50)]);
    }

    #[test]
    fn age_zero_is_full() {
        let full = rect(0, 0, 100, 100);
        let mut history = std::collections::VecDeque::new();
        let (damage, _) = age_damage(vec![rect(10, 10, 20, 20)], 0, &mut history, full);
        assert_eq!(damage, vec![full]);
    }

    #[test]
    fn missing_history_is_full() {
        let full = rect(0, 0, 100, 100);
        let mut history = std::collections::VecDeque::new();
        let (damage, _) = age_damage(vec![rect(10, 10, 20, 20)], 3, &mut history, full);
        assert_eq!(damage, vec![full]);
    }

    /// DRMのシーン要素は `logical * scale = 物理px` で 1:1 描画されなければならない。
    /// (.src を指定しないと Smithay が texture.size を論理扱いして scale 倍になる)
    #[test]
    fn scene_element_layout_is_one_to_one() {
        use smithay::utils::Size;
        let size = Size::<i32, Physical>::from((1920, 1080));
        for scale in [1.0f64, 1.5, 2.0] {
            let (logical, src) = scene_element_layout(size, scale);
            // Smithay が logical*scale した結果が物理pxと一致する。
            assert_eq!((logical.w as f64 * scale).round() as i32, 1920);
            assert_eq!((logical.h as f64 * scale).round() as i32, 1080);
            // src はテクスチャ全体 (物理px)。
            assert_eq!(src.size.w, 1920.0);
            assert_eq!(src.size.h, 1080.0);
            assert_eq!(src.loc.x, 0.0);
            assert_eq!(src.loc.y, 0.0);
        }
    }
}

/// 描画要素のまとめ。ウィンドウ/カーソルの異種 texture を同一配列で扱う。
/// `ScaledSurface` は光学ズーム用: 要素を窓原点基準で表示サイズへ縮小する。
#[allow(clippy::large_enum_variant)]
pub(crate) enum MistyRenderElement {
    Surface(WaylandSurfaceRenderElement<GlesRenderer>),
    ScaledSurface(
        WaylandSurfaceRenderElement<GlesRenderer>,
        Point<i32, Physical>,
        f64,
        f64,
    ),
    /// 名前付きテーマカーソル。HWカーソル面へ割り当て可能。
    Cursor(TextureRenderElement<GlesTexture>),
    /// クライアントが指定したカーソル面。HWカーソル面へ割り当て可能。
    CursorSurface(WaylandSurfaceRenderElement<GlesRenderer>),
    /// 汎用テクスチャ要素 (例: シーンを焼いたオフスクリーンテクスチャ)。
    #[cfg_attr(not(feature = "drm"), allow(dead_code))]
    Texture(TextureRenderElement<GlesTexture>),
    /// メモリ裏付けの要素 (名前付きカーソル)。HWカーソル面へコピー可能。
    Memory(MemoryRenderBufferRenderElement<GlesRenderer>),
    /// 描画・入力判定を矩形 (出力ローカル物理px) へクリップするラッパ。
    Clipped(Box<MistyRenderElement>, Rectangle<i32, Physical>),
}

/// 原点基準で矩形をスケールする (光学ズーム用)。
fn scale_rect_about(
    origin: Point<i32, Physical>,
    rect: Rectangle<i32, Physical>,
    fx: f64,
    fy: f64,
) -> Rectangle<i32, Physical> {
    let loc = Point::<i32, Physical>::from((
        (origin.x as f64 + (rect.loc.x - origin.x) as f64 * fx).round() as i32,
        (origin.y as f64 + (rect.loc.y - origin.y) as f64 * fy).round() as i32,
    ));
    let size = Size::<i32, Physical>::from((
        ((rect.size.w as f64 * fx).round() as i32).max(1),
        ((rect.size.h as f64 * fy).round() as i32).max(1),
    ));
    Rectangle::new(loc, size)
}

fn intersect_physical(
    a: Rectangle<i32, Physical>,
    b: Rectangle<i32, Physical>,
) -> Option<Rectangle<i32, Physical>> {
    let x0 = a.loc.x.max(b.loc.x);
    let y0 = a.loc.y.max(b.loc.y);
    let x1 = (a.loc.x + a.size.w).min(b.loc.x + b.size.w);
    let y1 = (a.loc.y + a.size.h).min(b.loc.y + b.size.h);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some(Rectangle::new(
            Point::from((x0, y0)),
            Size::from((x1 - x0, y1 - y0)),
        ))
    }
}

impl MistyRenderElement {
    fn draw(
        &self,
        frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        damage: &[Rectangle<i32, smithay::utils::Physical>],
        scale: Scale<f64>,
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        // Smithayは dest原点基準のdamageを要求する (出力絶対のまま渡すと
        // 要素位置ぶんずれて描画され、部分更新で背景が点滅する)。
        match self {
            Self::Surface(e) => {
                let geom = e.geometry(scale);
                let rel = dest_relative_damage(damage, geom);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &rel, &[])
            }
            Self::ScaledSurface(e, origin, fx, fy) => {
                let geom = scale_rect_about(*origin, e.geometry(scale), *fx, *fy);
                let rel = dest_relative_damage(damage, geom);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &rel, &[])
            }
            Self::Cursor(e) => {
                let geom = e.geometry(scale);
                let rel = dest_relative_damage(damage, geom);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &rel, &[])
            }
            Self::CursorSurface(e) => {
                let geom = e.geometry(scale);
                let rel = dest_relative_damage(damage, geom);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &rel, &[])
            }
            Self::Texture(e) => {
                let geom = e.geometry(scale);
                let rel = dest_relative_damage(damage, geom);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &rel, &[])
            }
            Self::Memory(e) => {
                let geom = e.geometry(scale);
                let rel = dest_relative_damage(damage, geom);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, &rel, &[])
            }
            Self::Clipped(inner, clip) => {
                let clipped: Vec<Rectangle<i32, Physical>> = damage
                    .iter()
                    .filter_map(|rect| intersect_physical(*rect, *clip))
                    .collect();
                if clipped.is_empty() {
                    Ok(())
                } else {
                    inner.draw(frame, &clipped, scale)
                }
            }
        }
    }
}

// DrmCompositor など汎用の描画経路から使うための Element/RenderElement 実装。
// 既存の描画は固有メソッド `draw` を使っており挙動は変わらない。
impl Element for MistyRenderElement {
    fn id(&self) -> &smithay::backend::renderer::element::Id {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.id(),
            Self::ScaledSurface(e, ..) => e.id(),
            Self::Cursor(e) | Self::Texture(e) => e.id(),
            Self::Memory(e) => e.id(),
            Self::Clipped(inner, _) => inner.id(),
        }
    }

    fn current_commit(&self) -> CommitCounter {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.current_commit(),
            Self::ScaledSurface(e, ..) => e.current_commit(),
            Self::Cursor(e) | Self::Texture(e) => e.current_commit(),
            Self::Memory(e) => e.current_commit(),
            Self::Clipped(inner, _) => inner.current_commit(),
        }
    }

    fn src(&self) -> Rectangle<f64, smithay::utils::Buffer> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.src(),
            Self::ScaledSurface(e, ..) => e.src(),
            Self::Cursor(e) | Self::Texture(e) => e.src(),
            Self::Memory(e) => e.src(),
            Self::Clipped(inner, _) => inner.src(),
        }
    }

    fn transform(&self) -> Transform {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.transform(),
            Self::ScaledSurface(e, ..) => e.transform(),
            Self::Cursor(e) | Self::Texture(e) => e.transform(),
            Self::Memory(e) => e.transform(),
            Self::Clipped(inner, _) => inner.transform(),
        }
    }

    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.geometry(scale),
            Self::ScaledSurface(e, origin, fx, fy) => {
                scale_rect_about(*origin, e.geometry(scale), *fx, *fy)
            }
            Self::Cursor(e) | Self::Texture(e) => e.geometry(scale),
            Self::Memory(e) => e.geometry(scale),
            Self::Clipped(inner, clip) => intersect_physical(inner.geometry(scale), *clip)
                .unwrap_or_else(|| {
                    Rectangle::new(Point::from((clip.loc.x, clip.loc.y)), Size::from((0, 0)))
                }),
        }
    }

    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.damage_since(scale, commit),
            Self::ScaledSurface(e, ..) => e.damage_since(scale, commit),
            Self::Cursor(e) | Self::Texture(e) => e.damage_since(scale, commit),
            Self::Memory(e) => e.damage_since(scale, commit),
            Self::Clipped(inner, _) => inner.damage_since(scale, commit),
        }
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.opaque_regions(scale),
            Self::ScaledSurface(e, _origin, fx, fy) => e
                .opaque_regions(scale)
                .into_iter()
                .map(|region| {
                    let loc = Point::<f64, Physical>::from((
                        region.loc.x as f64 * fx,
                        region.loc.y as f64 * fy,
                    ));
                    let size = Size::<f64, Physical>::from((
                        region.size.w as f64 * fx,
                        region.size.h as f64 * fy,
                    ));
                    Rectangle::new(
                        Point::from((loc.x.round() as i32, loc.y.round() as i32)),
                        Size::from((
                            size.w.round().max(1.0) as i32,
                            size.h.round().max(1.0) as i32,
                        )),
                    )
                })
                .collect(),
            Self::Cursor(e) | Self::Texture(e) => e.opaque_regions(scale),
            Self::Memory(e) => e.opaque_regions(scale),
            Self::Clipped(_, _) => OpaqueRegions::default(),
        }
    }

    fn alpha(&self) -> f32 {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.alpha(),
            Self::ScaledSurface(e, ..) => e.alpha(),
            Self::Cursor(e) | Self::Texture(e) => e.alpha(),
            Self::Memory(e) => e.alpha(),
            Self::Clipped(inner, _) => inner.alpha(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Surface(_) | Self::ScaledSurface(..) => Kind::default(),
            Self::Cursor(e) | Self::Texture(e) => e.kind(),
            Self::Memory(e) => e.kind(),
            Self::Clipped(inner, _) => inner.kind(),
            Self::CursorSurface(_) => Kind::Cursor,
        }
    }
}

impl RenderElement<GlesRenderer> for MistyRenderElement {
    fn draw(
        &self,
        frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        src: Rectangle<f64, smithay::utils::Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        match self {
            Self::Surface(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::ScaledSurface(e, ..) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Cursor(e) | Self::Texture(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::CursorSurface(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Memory(e) => {
                RenderElement::<GlesRenderer>::draw(e, frame, src, dst, damage, opaque_regions)
            }
            Self::Clipped(inner, clip) => {
                let clipped: Vec<Rectangle<i32, Physical>> = damage
                    .iter()
                    .filter_map(|rect| intersect_physical(*rect, *clip))
                    .collect();
                RenderElement::<GlesRenderer>::draw(
                    inner.as_ref(),
                    frame,
                    src,
                    dst,
                    &clipped,
                    opaque_regions,
                )
            }
        }
    }

    fn underlying_storage(&self, renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.underlying_storage(renderer),
            // 光学ズーム中は要素の実geometryと一致しないため直接scanoutさせない。
            Self::ScaledSurface(..) => None,
            // テクスチャ要素はdmabuf/メモリ裏付けがなく直接scanout不可。
            Self::Cursor(_) | Self::Texture(_) => None,
            // メモリ裏付け要素 (名前付きカーソル)。HWカーソル面へコピー可能。
            Self::Memory(e) => e.underlying_storage(renderer),
            // クリップ付き要素は直接scanoutさせない。
            Self::Clipped(_, _) => None,
        }
    }
}

#[cfg(test)]
mod element_tests {
    use super::*;

    #[test]
    fn capture_blit_keeps_quarter_turn_at_frame_level() {
        let output = Output::new(
            "rotated".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            Some(Transform::_90),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );

        // screencopy/off-screen sceneはtransform前のlogical座標を保持する。
        assert_eq!(winit_logical_transform(&output), Transform::Normal);
        // 90度回転はframe transformで適用し、texture transform側では
        // destination sizeを交換しない。
        assert_eq!(
            winit_framebuffer_transform(&output),
            output.current_transform() + Transform::Flipped180
        );
        assert_eq!(winit_capture_texture_transform(), Transform::Normal);
    }

    #[test]
    fn blend_over_premultiplied() {
        // premultiplied: 半透明赤の上書き、不透明青の上書き。
        let mut dst = vec![0u8, 0, 0, 0, 0, 0, 0, 255];
        let src = vec![128u8, 0, 0, 128, 0, 0, 255, 255];
        blend_premul_over(&mut dst, &src);
        assert_eq!(&dst[0..4], &[128, 0, 0, 128], "half red over transparent");
        assert_eq!(&dst[4..8], &[0, 0, 255, 255], "opaque blue over black");
    }

    #[test]
    fn clipped_element_geometry_and_damage_intersect_the_clip() {
        let clip = Rectangle::<i32, Physical>::new(Point::from((100, 50)), Size::from((200, 100)));
        let inside = Rectangle::new(Point::from((150, 40)), Size::from((100, 40)));
        assert_eq!(
            intersect_physical(inside, clip),
            Some(Rectangle::new(
                Point::from((150, 50)),
                Size::from((100, 30))
            ))
        );
        let outside = Rectangle::new(Point::from((0, 0)), Size::from((50, 50)));
        assert_eq!(intersect_physical(outside, clip), None);
    }

    #[test]
    fn mark_geometry_converts_logical_origin_and_border_to_physical() {
        let origin = Point::<f64, Logical>::from((1920.0, 0.0));
        let scale = Scale::from(1.5_f64);
        let (position, inset) = mark_physical_geometry(2000, 10, 2, origin, scale);
        assert_eq!(position, Point::<i32, Physical>::from((120, 15)));
        assert_eq!(inset, 3);
    }

    #[test]
    fn drm_cursor_is_not_baked_into_the_retained_scene() {
        // 半透明cursorをsceneとHW planeの双方へ入れると二重合成され、
        // 50% alphaが約75%になる。DRM境界では片方だけへ渡す。
        let output = Output::new(
            "cursor".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            Some(Transform::Normal),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );
        assert_eq!(drm_cursor_compositing(&output), CursorCompositing::Separate);
        assert!(!drm_cursor_compositing(&output).draws_in_scene());
        assert!(CursorCompositing::Scene.draws_in_scene());
    }

    /// 回転出力ではHW cursor planeが画像を回転しないため、sceneへ焼く (D-3)。
    #[test]
    fn drm_cursor_is_baked_into_the_scene_for_rotated_outputs() {
        let output = Output::new(
            "cursor-rotated".into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "Misty".into(),
                model: "Test".into(),
            },
        );
        output.change_current_state(
            Some(Mode {
                size: (1920, 1080).into(),
                refresh: 60000,
            }),
            Some(Transform::_90),
            Some(OutputScale::Fractional(1.0)),
            Some((0, 0).into()),
        );
        assert_eq!(drm_cursor_compositing(&output), CursorCompositing::Scene);
        assert!(drm_cursor_compositing(&output).draws_in_scene());
    }

    #[test]
    fn scale_rect_about_origin() {
        let origin = Point::<i32, Physical>::from((100, 100));
        let rect = Rectangle::<i32, Physical>::new(Point::from((100, 100)), Size::from((800, 600)));
        let half = scale_rect_about(origin, rect, 0.5, 0.5);
        assert_eq!(half.loc, Point::from((100, 100)));
        assert_eq!(half.size, Size::from((400, 300)));
        let quarter = scale_rect_about(origin, rect, 0.25, 0.25);
        assert_eq!(quarter.size, Size::from((200, 150)));
        // 原点外矩形は原点方向へ寄る
        let off = Rectangle::<i32, Physical>::new(Point::from((500, 100)), Size::from((400, 600)));
        let scaled = scale_rect_about(origin, off, 0.5, 0.5);
        assert_eq!(scaled.loc, Point::from((300, 100)));
    }

    #[test]
    fn decoration_damage_is_added_to_the_frame_damage() {
        // 窓装飾テクスチャの再importは commit 差分を持たないため、要素単位の
        // damage収集では検出できない。矩形を明示的にdamageへ足す。
        let mut damage: Vec<Rectangle<i32, Physical>> = Vec::new();
        let decoration =
            Rectangle::<i32, Physical>::new(Point::from((-6, -6)), Size::from((964, 1080)));
        extend_damage(&mut damage, &[decoration]);
        assert_eq!(damage, vec![decoration]);

        // 既存のdamageへ追加できる。
        let client = Rectangle::<i32, Physical>::new(Point::from((10, 10)), Size::from((100, 100)));
        damage.push(client);
        extend_damage(
            &mut damage,
            &[Rectangle::new(Point::from((0, 0)), Size::from((50, 50)))],
        );
        assert_eq!(damage.len(), 3);
        assert_eq!(damage[1], client);

        // 空の矩形は追加しない (出力外clipで領域計算が壊れるため)。
        let mut empty_damage: Vec<Rectangle<i32, Physical>> = Vec::new();
        extend_damage(
            &mut empty_damage,
            &[Rectangle::new(Point::from((0, 0)), Size::from((0, 10)))],
        );
        assert!(empty_damage.is_empty());
    }

    /// GLES `render_texture_from_to` と同じ計算で、渡したdamageから
    /// 実際に描画される矩形を導出する (dest-relative damage が前提)。
    ///
    /// upstream (`third_party/smithay/src/backend/renderer/gles/mod.rs`) は
    /// damage の loc を dest サイズで constrain してから size をクランプする。
    /// dest は要素の出力絶対矩形なので、damage を出力絶対のままだと
    /// 要素位置ぶんずれて「幅0の矩形」になり、要素が一切描画されない。
    fn gles_draw_rects(
        dest: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
    ) -> Vec<Rectangle<i32, Physical>> {
        let dest_size = dest.size;
        damage
            .iter()
            .map(|rect| {
                // upstream: rect.loc.constrain(Rectangle::from_size(dest_size))
                let loc = rect.loc.constrain(Rectangle::from_size(dest_size));
                // upstream: rect.size.clamp((0,0), dest_size - loc)
                let max = (dest_size.to_point() - loc).to_size();
                let size = rect.size.clamp((0, 0), max);
                Rectangle::new(loc, size)
            })
            .collect()
    }

    #[test]
    fn absolute_damage_collapses_the_gles_draw_rect() {
        // 出力(1920x1080)上、位置(1304,120)の窓 (busy client) を想定。
        let dest =
            Rectangle::<i32, Physical>::new(Point::from((1304, 120)), Size::from((496, 840)));
        // client が.commit した領域は出力絶対座標で (1310,125)-(1350,135)。
        let absolute = [Rectangle::<i32, Physical>::new(
            Point::from((1310, 125)),
            Size::from((40, 10)),
        )];

        // 出力絶対のまま渡すと、GLESの constrain で loc が dest 右端へ
        // 押し付けられ、size は 0 幅になる → 要素が1ピクセルも描画されない。
        // これが「部分更新フレームで内容が背景色へ落ちる」原因。
        let broken = gles_draw_rects(dest, &absolute);
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].size.w, 0, "出力絶対damageは幅0に潰れる");

        // dest-relative へ変換すれば、要素内の正しい位置/サイズで描画される。
        let rel = dest_relative_damage(&absolute, dest);
        let fixed = gles_draw_rects(dest, &rel);
        assert_eq!(fixed.len(), 1);
        assert_eq!(fixed[0].loc, Point::from((6, 5)));
        assert_eq!(fixed[0].size, Size::from((40, 10)));
    }

    #[test]
    fn absolute_damage_matches_relative_damage_only_for_full_output_damage() {
        // A/B 計測 (grim キャプチャ) が pre-fix / post-fix で同一だった理由:
        // screencopy 要求があると `needs_capture` が真になり frame damage が
        // 全画面 (0,0,1920,1080) になる。その場合だけ、出力絶対 damage と
        // dest-relative damage が同じ描画結果になる。
        let dest =
            Rectangle::<i32, Physical>::new(Point::from((1304, 120)), Size::from((496, 840)));
        let full = [Rectangle::<i32, Physical>::new(
            Point::from((0, 0)),
            Size::from((1920, 1080)),
        )];

        // 全画面damage: 出力絶対・dest-relative どちらでも同じ矩形になる。
        let absolute = gles_draw_rects(dest, &full);
        let relative = gles_draw_rects(dest, &dest_relative_damage(&full, dest));
        assert_eq!(absolute, relative);
        assert_eq!(absolute[0].size, dest.size, "全画面damageは要素全域を描く");

        // 部分damage: 出力絶対だと幅0に潰れ、dest-relative なら正しい。
        let partial = [Rectangle::<i32, Physical>::new(
            Point::from((1310, 125)),
            Size::from((40, 10)),
        )];
        assert_eq!(gles_draw_rects(dest, &partial)[0].size.w, 0);
        assert_eq!(
            gles_draw_rects(dest, &dest_relative_damage(&partial, dest))[0].size,
            Size::from((40, 10))
        );
    }

    #[test]
    fn dest_relative_damage_uses_the_element_origin() {
        // Smithayの RenderElement::draw は dest原点基準のdamageを要求する。
        // 出力絶対のまま渡すと要素位置ぶんずれて描画され、部分更新フレームで
        // 更新領域が背景のまま残って点滅する。
        let dest = Rectangle::<i32, Physical>::new(Point::from((900, 100)), Size::from((960, 940)));
        let damage = [Rectangle::<i32, Physical>::new(
            Point::from((910, 120)),
            Size::from((20, 10)),
        )];
        let rel = dest_relative_damage(&damage, dest);
        assert_eq!(rel.len(), 1);
        assert_eq!(rel[0].loc, Point::from((10, 20)));
        assert_eq!(rel[0].size, Size::from((20, 10)));
    }

    #[test]
    fn dest_relative_damage_clips_to_the_element_rect() {
        let dest = Rectangle::<i32, Physical>::new(Point::from((100, 100)), Size::from((200, 200)));
        // 要素の左/上/右/下にはみ出すdamageは要素領域でclipされる。
        let damage = [
            Rectangle::<i32, Physical>::new(Point::from((50, 50)), Size::from((100, 100))),
            Rectangle::<i32, Physical>::new(Point::from((250, 250)), Size::from((100, 100))),
        ];
        let rel = dest_relative_damage(&damage, dest);
        assert_eq!(rel.len(), 2);
        assert_eq!(rel[0].loc, Point::from((0, 0)));
        assert_eq!(rel[0].size, Size::from((50, 50)));
        assert_eq!(rel[1].loc, Point::from((150, 150)));
        assert_eq!(rel[1].size, Size::from((50, 50)));

        // 要素と交差しないdamageはdropsする (要素外は担当しない)。
        let outside = [Rectangle::<i32, Physical>::new(
            Point::from((400, 400)),
            Size::from((10, 10)),
        )];
        assert!(dest_relative_damage(&outside, dest).is_empty());
    }

    #[test]
    fn dest_relative_damage_keeps_full_damage_covering_the_element() {
        // 出力全体damage (loc=(0,0)) は destサイズでclipされ、要素全域を
        // 描画する (従来の全描画と同じ結果になる)。
        let dest = Rectangle::<i32, Physical>::new(Point::from((900, 100)), Size::from((960, 940)));
        let full = [Rectangle::<i32, Physical>::new(
            Point::from((0, 0)),
            Size::from((1920, 1080)),
        )];
        let rel = dest_relative_damage(&full, dest);
        assert_eq!(rel.len(), 1);
        assert_eq!(rel[0].loc, Point::from((0, 0)));
        assert_eq!(rel[0].size, Size::from((960, 940)));
    }

    #[test]
    fn texture_at_dest_matches_the_render_texture_at_geometry() {
        // render_texture_at は dest = (pos, texture.size * output_scale) で
        // 描画する。dest-relative 変換の前提なのでここで一致させる。
        let dest = texture_at_dest(
            Size::<i32, smithay::utils::Buffer>::from((200, 40)),
            (10, 20),
            Scale::from(1.0),
            Transform::Normal,
        );
        assert_eq!(dest.loc, Point::from((10, 20)));
        assert_eq!(dest.size, Size::from((200, 40)));

        let scaled = texture_at_dest(
            Size::<i32, smithay::utils::Buffer>::from((200, 40)),
            (10, 20),
            Scale::from(1.5),
            Transform::Normal,
        );
        assert_eq!(scaled.loc, Point::from((10, 20)));
        assert_eq!(scaled.size, Size::from((300, 60)));

        // 出力scaleは x/y 別々でもそのまま反映する。
        let anisotropic = texture_at_dest(
            Size::<i32, smithay::utils::Buffer>::from((200, 40)),
            (0, 0),
            Scale::from((2.0, 3.0)),
            Transform::Normal,
        );
        assert_eq!(anisotropic.size, Size::from((400, 120)));
    }

    /// 90/270度回転では `render_texture_at` の dest 寸法が入れ替わる (D-3)。
    ///
    /// overlay は source space (modeサイズ) のまま焼かれ、描画時に回転して
    /// display spaceへ移すため、dest-relative damageの前提も回転後の矩形で
    /// なければならない。
    #[test]
    fn texture_at_dest_swaps_dimensions_for_quarter_turn_transforms() {
        let size = Size::<i32, smithay::utils::Buffer>::from((1920, 1080));

        let rotated90 = texture_at_dest(size, (0, 0), Scale::from(1.0), Transform::_90);
        assert_eq!(rotated90.loc, Point::from((0, 0)));
        assert_eq!(rotated90.size, Size::from((1080, 1920)));

        let rotated270 = texture_at_dest(size, (0, 0), Scale::from(1.0), Transform::_270);
        assert_eq!(rotated270.size, Size::from((1080, 1920)));

        // 180度は寸法不変。
        let rotated180 = texture_at_dest(size, (0, 0), Scale::from(1.0), Transform::_180);
        assert_eq!(rotated180.size, Size::from((1920, 1080)));
    }
}

#[cfg(test)]
mod damage_merge_tests {
    use super::*;

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rectangle<i32, Physical> {
        Rectangle::new(Point::from((x, y)), Size::from((w, h)))
    }

    #[test]
    fn merges_overlapping_and_touching_damage() {
        let mut damage = vec![
            rect(0, 0, 100, 100),
            rect(50, 50, 100, 100),
            rect(300, 0, 10, 10),
        ];
        merge_overlapping_damage(&mut damage);
        assert_eq!(damage.len(), 2);
        assert!(damage.contains(&rect(0, 0, 150, 150)));
        assert!(damage.contains(&rect(300, 0, 10, 10)));

        let mut touching = vec![rect(0, 0, 10, 10), rect(10, 0, 10, 10)];
        merge_overlapping_damage(&mut touching);
        assert_eq!(touching, vec![rect(0, 0, 20, 10)]);
    }

    #[test]
    fn merging_iterates_until_bounding_boxes_are_disjoint() {
        let mut damage = vec![rect(0, 0, 10, 10), rect(20, 0, 10, 10), rect(5, 0, 20, 10)];
        merge_overlapping_damage(&mut damage);
        assert_eq!(damage, vec![rect(0, 0, 30, 10)]);
    }
}

//! 描画パイプライン: シーン描画・グリッド/マーク/オーバーレイ/カーソル
//! 描画・スクリーンコピー用オフスクリーン経路。
//! main.rs から分離しただけの純粋な移動 (挙動は不変)。

use super::*;
use crate::ui::UiEngine as _;

/// render()の失敗理由。ContextLostはバックエンド再作成で回復する可能性がある。
pub(crate) enum RenderError {
    /// EGLコンテキスト/サーフェス喪失 (再作成で回復する可能性あり)
    ContextLost(anyhow::Error),
    /// その他 (bind/draw等のプログラミング由来エラー)
    Other(anyhow::Error),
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
    state: &mut NexusState,
    backend: &mut smithay::backend::winit::WinitGraphicsBackend<GlesRenderer>,
    output: &Output,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Frame, Renderer};
    use smithay::utils::{Physical, Size};

    let size: Size<i32, Physical> = backend.window_size();
    let scale = Scale::from(output.current_scale().fractional_scale());
    let transform = output.current_transform();

    {
        let (renderer, mut framebuffer) = backend
            .bind()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("bind: {e:?}")))?;
        let elems: Vec<NexusRenderElement> = session_lock::render_surfaces(state, renderer, scale)
            .into_iter()
            .map(NexusRenderElement::Surface)
            .collect();
        let mut frame = renderer
            .render(&mut framebuffer, size, transform)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
        let full = Rectangle::from_size(size);
        frame
            .clear([0.0, 0.0, 0.0, 1.0].into(), &[full])
            .map_err(|e| RenderError::Other(anyhow::anyhow!("clear: {e:?}")))?;
        for elem in elems.iter() {
            elem.draw(&mut frame, &[full])
                .map_err(|e| RenderError::Other(anyhow::anyhow!("locked draw: {e:?}")))?;
        }
        let _syncpoint = frame
            .finish()
            .map_err(|e| RenderError::Other(anyhow::anyhow!("finish: {e:?}")))?;
    }
    let full_damage = [Rectangle::from_size(size)];
    match backend.submit(Some(&full_damage)) {
        Ok(()) => {}
        Err(smithay::backend::SwapBuffersError::ContextLost(e)) => {
            return Err(RenderError::ContextLost(anyhow::anyhow!("submit: {e}")));
        }
        Err(e) => return Err(RenderError::Other(anyhow::anyhow!("submit: {e:?}"))),
    }
    session_lock::send_frames(state, output, state.clock.now());
    Ok(())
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

/// 2枚のオーバーレイ画像を `t` (0..1) でクロスフェードする。
fn overlay_crossfade(
    prev: &tiny_skia::Pixmap,
    next: &tiny_skia::Pixmap,
    t: f32,
) -> Option<tiny_skia::Pixmap> {
    if prev.width() != next.width() || prev.height() != next.height() {
        return None;
    }
    let mut out = tiny_skia::Pixmap::new(next.width(), next.height())?;
    let base = tiny_skia::PixmapPaint {
        opacity: 1.0,
        blend_mode: tiny_skia::BlendMode::SourceOver,
        quality: tiny_skia::FilterQuality::Bilinear,
    };
    out.draw_pixmap(
        0,
        0,
        prev.as_ref(),
        &base,
        tiny_skia::Transform::default(),
        None,
    );
    let over = tiny_skia::PixmapPaint {
        opacity: t.clamp(0.0, 1.0),
        ..base
    };
    out.draw_pixmap(
        0,
        0,
        next.as_ref(),
        &over,
        tiny_skia::Transform::default(),
        None,
    );
    Some(out)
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
    elements: &[NexusRenderElement],
    overlay: Option<&GlesTexture>,
    mark_draws: &[(GlesTexture, i32, i32)],
    cursor_elements: &[NexusRenderElement],
    cursor: &[NexusRenderElement],
) -> Result<(), RenderError> {
    use smithay::backend::renderer::Frame;

    frame
        .clear([0.05, 0.06, 0.12, 1.0].into(), damage)
        .map_err(|e| RenderError::Other(anyhow::anyhow!("clear: {e:?}")))?;

    // 方眼グリッド (背景。Marks・窓より背面に敷く)
    if let Some((tex, alpha)) = grid_draw {
        frame
            .render_texture_at(
                tex,
                (0, 0).into(),
                1,
                scale,
                Transform::Normal,
                damage,
                &[],
                *alpha,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("grid draw: {e:?}")))?;
    }

    for elem in elements.iter() {
        elem.draw(frame, damage)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("draw: {e:?}")))?;
    }

    // 内蔵HTMLオーバーレイ (窓・方眼の上、Marks・カーソルの下)
    if let Some(tex) = overlay {
        frame
            .render_texture_at(
                tex,
                (0, 0).into(),
                1,
                scale,
                Transform::Normal,
                damage,
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("overlay draw: {e:?}")))?;
    }

    // Marks縁 (注釈。オーバーレイの上・カーソルの下)
    for (tex, x, y) in mark_draws {
        frame
            .render_texture_at(
                tex,
                (*x, *y).into(),
                1,
                scale,
                Transform::Normal,
                damage,
                &[],
                1.0,
            )
            .map_err(|e| RenderError::Other(anyhow::anyhow!("mark draw: {e:?}")))?;
    }

    // カーソル下の要素 (Top/Overlayレイヤー・IME候補)
    for elem in cursor_elements.iter() {
        elem.draw(frame, damage)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("cursor draw: {e:?}")))?;
    }

    // カーソル (全レイヤーの最前面。何にも隠れない)
    for elem in cursor.iter() {
        elem.draw(frame, damage)
            .map_err(|e| RenderError::Other(anyhow::anyhow!("cursor draw: {e:?}")))?;
    }

    Ok(())
}

/// 1フレームぶんの描画データ (フレームバッファに依存しない)。
/// winit と DRM の両バックエンドが `draw_main_scene` で共有する。
struct Prepared {
    full: Rectangle<i32, Physical>,
    scale: Scale<f64>,
    transform: Transform,
    grid_draw: Option<(GlesTexture, f32)>,
    overlay: Option<GlesTexture>,
    mark_draws: Vec<(GlesTexture, i32, i32)>,
    /// Top/OverlayレイヤーとIME候補 (カーソルの背面)。
    cursor_elements: Vec<NexusRenderElement>,
    /// カーソル要素 (最前面)。DRMではHWカーソル面へ渡す。
    cursor: Vec<NexusRenderElement>,
    needs_capture: bool,
    /// DRMバックエンドの部分再描画判定で使う (winitは全描画のため未使用)。
    #[allow(dead_code)]
    overlay_changed: bool,
    cursor_visible: bool,
    frame_windows: Vec<Window>,
}

/// シーン (窓・Marks・レイヤー・オーバーレイ・カーソル) を構築する。
/// テクスチャ生成のみ `renderer` を使い、出力先フレームバッファには依存しない。
fn prepare_scene(
    state: &mut NexusState,
    renderer: &mut GlesRenderer,
    output: &Output,
    size: Size<i32, Physical>,
) -> Prepared {
    let scale = Scale::from(output.current_scale().fractional_scale());
    let transform = output.current_transform();

    // カーソルの描画先 (クライアント面 or 名前付きテーマ)
    enum CursorDraw {
        ClientSurface(WlSurface, Point<i32, Physical>),
        Named(CursorIcon, Point<i32, Physical>),
    }
    let mut cursor_draw: Option<CursorDraw> = None;
    if state.render_flags.draw_cursor {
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
                let pos = (state.pointer_pos - hotspot.to_f64()).to_physical_precise_round(scale);
                cursor_draw = Some(CursorDraw::ClientSurface(surface, pos));
            }
            CursorImageStatus::Named(icon) => {
                // hotspotはtexture解決時に判明するため位置は描画側で補正する。
                // ここではポインタ位置のみ渡す。
                let pos = state.pointer_pos.to_physical_precise_round(scale);
                cursor_draw = Some(CursorDraw::Named(icon, pos));
            }
            CursorImageStatus::Hidden => {}
        }
    }

    // 破棄フェードアウトの期限切れをunmapする (renderer借用前に済ませる)
    {
        let now = std::time::Instant::now();
        let mut kept = Vec::new();
        for c in state.windows.closing.drain(..) {
            if now.duration_since(c.start).as_millis() as u64 >= c.duration_ms.max(1) {
                state.space.unmap_elem(&c.window);
            } else {
                kept.push(c);
            }
        }
        state.windows.closing = kept;
    }

    // 内蔵HTMLオーバーレイ: dirty時・初回・約1秒毎(時計更新)の候補でHTMLを組み立て、
    // 内容ハッシュが変わった時のみ再レンダリングする (カスタムHTMLの無駄な再生成を防止)。
    state.overlay.frame += 1;
    let mut new_overlay: Option<tiny_skia::Pixmap> = None;
    // 出力専用オーバーレイ (指定時はこちらを優先し、既定オーバーレイは描かない)。
    let per_output_html: Option<String> = state
        .overlay
        .per_output
        .get(&output.name())
        .map(|p| p.html.clone())
        .filter(|h| !h.is_empty());
    if state.render_flags.draw_overlay && per_output_html.is_none() {
        // 進行中のクロスフェード (CSS transition) を処理する。
        if let Some((start, ms)) = state.overlay.trans {
            let t = start.elapsed().as_secs_f32() * 1000.0 / ms.max(1) as f32;
            if t >= 1.0 {
                state.overlay.last = state.overlay.next.take();
                state.overlay.prev = None;
                state.overlay.trans = None;
            } else if let (Some(prev), Some(next)) =
                (state.overlay.prev.as_ref(), state.overlay.next.as_ref())
            {
                new_overlay = overlay_crossfade(prev, next, t);
                state.overlay.dirty = true; // 次フレームも継続する
            }
        }

        let due = state.overlay.dirty
            || state.overlay.tex.is_none()
            || state.overlay.frame.is_multiple_of(60)
            || state.inspect;
        if new_overlay.is_none() && due && state.overlay.trans.is_none() {
            // テンプレート/内蔵オーバーレイ (inspect 時もこちらを描く)。
            let base_html: String = match state.overlay.custom.clone() {
                Some(custom) if !custom.is_empty() => custom,
                _ => overlay_html(state.windows.window_ids.len(), size.w, size.h),
            };
            let hash = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                base_html.hash(&mut h);
                size.w.hash(&mut h);
                size.h.hash(&mut h);
                state.inspect.hash(&mut h);
                h.finish()
            };
            if state.overlay.dirty
                || state.overlay.tex.is_none()
                || hash != state.overlay.html_hash
                || state.inspect
            {
                let ov_scale = output.current_scale().fractional_scale();
                if let Some(mut pixmap) =
                    state
                        .ui_engine
                        .render_html(&base_html, size.w as u32, size.h as u32, ov_scale)
                {
                    // 開発用インスペクタはテンプレート UI の上に重ねる (置換しない)。
                    if state.inspect {
                        let hud = inspect_html(state, size.w, size.h);
                        if let Some(hud_pixmap) = state.ui_engine.render_html(
                            &hud,
                            size.w as u32,
                            size.h as u32,
                            ov_scale,
                        ) {
                            blend_premul_over(pixmap.data_mut(), hud_pixmap.data());
                        }
                    }
                    state.overlay.html_hash = hash;
                    state.overlay.last = None;
                    // 描画結果が前フレームと変わっていればアニメ継続とみなす
                    // (CSSアニメ/トランジション/DOM変更をエンジン非依存で検出)。
                    let sig = content_sig(pixmap.data());
                    state.overlay.animating = sig != state.overlay.framesig;
                    state.overlay.framesig = sig;
                    state.stats.overlay_ms = state.ui_engine.last_render_ms();
                    state.stats.overlay_renders += 1;
                    new_overlay = Some(pixmap);
                } else {
                    tracing::warn!("overlay render failed");
                }
            }
            state.overlay.dirty = state.overlay.animating;
        }
    }

    // このフレームで扱うウィンドウ一覧 (描画・frame callback・presentationで共用)
    let frame_windows: Vec<Window> = state.space.elements().cloned().collect();

    // ポインタ移動だけのフレームではシーン要素を再利用する。
    // 見た目が変わり得る要因 (commit・dirty・アニメ・フェード・長押しrepeat) が
    // 無い時のみキャッシュを使い、それ以外は必ず再構築する。
    let scene_key = caches::SceneKey {
        w: size.w,
        h: size.h,
        commits: state.stats.commits,
        windows: frame_windows.len(),
        scale: output.current_scale().fractional_scale(),
        transform,
    };
    // 時間依存の見た目 (アニメ/フェード/長押しrepeat) を含むフレームは
    // キャッシュ不可。redraw_dirty だけなら構築結果は最終状態なので再利用できる。
    let scene_time_dependent = state.anim.has_active()
        || state.mark_anim.has_active()
        || !state.windows.closing.is_empty()
        || state.held_hotkey.is_some();
    let reuse_scene =
        !state.redraw_dirty && !scene_time_dependent && state.scene.key == Some(scene_key);
    if reuse_scene {
        state.scene.hits += 1;
    }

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
        state.scene.misses += 1;
        // High用の使い捨て角丸塗りは毎フレーム作り直す
        if high_marks {
            state.effects.clear_anim_fills();
        }
        let active_surface = state
            .active_window
            .as_ref()
            .and_then(crate::windows::window_wl_surface);
        let mut elements: Vec<NexusRenderElement> = Vec::new();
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
            let pos = Point::<i32, Physical>::from((mx, my));
            elements.push(NexusRenderElement::Cursor(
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
            .map(NexusRenderElement::Surface),
        );
        for window in &frame_windows {
            let Some(loc) = state.space.element_location(window) else {
                continue;
            };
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
                    titlebar: state.window_config.titlebar,
                });
            // 表示サイズ (装飾用) とcanvasサイズ (configure済み)。不一致時は
            // 光学スケール描画する (ズームアウトで内容ごと縮小)。
            // アニメ中は補間された位置・サイズを使う (ズーム=サイズ補間)。
            let (draw_loc, gw, gh, alpha) = match wid.and_then(|id| state.anim.sample(id, now)) {
                Some((fx, fy, fw, fh, a)) => (
                    Point::<f64, Logical>::from((fx, fy)).to_i32_round(),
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
                    (loc, gw, gh, 1.0)
                }
            };
            let (bw, bh) = surface_opt
                .as_ref()
                .and_then(|s| state.windows.window_sizes.get(s).copied())
                .unwrap_or((gw.max(1), gh.max(1)));
            let (fx, fy) = (gw as f64 / bw.max(1) as f64, gh as f64 / bh.max(1) as f64);
            let scaled = (fx - 1.0).abs() > 0.001 || (fy - 1.0).abs() > 0.001;
            // シャドウ (窓の背後。色・ブラー・オフセットはJS設定可)
            if wcfg.effects.shadows_active() && gw > 0 && gh > 0 {
                let cfg = wcfg.effects;
                if let Some((buf, pad)) = state.effects.shadow_for(renderer, gw, gh, &cfg) {
                    let (ox, oy) = cfg.shadow_offset;
                    let shadow_pos: Point<i32, Physical> = (draw_loc.to_f64()
                        - Point::<i32, Logical>::from((pad - ox, pad - oy)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(NexusRenderElement::Cursor(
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
            let phys = draw_loc.to_physical_precise_round(scale);
            if scaled {
                // 光学ズーム: 各要素を窓原点基準で表示サイズへスケールする
                for elem in window.render_elements(renderer, phys, scale, alpha) {
                    elements.push(NexusRenderElement::ScaledSurface(elem, phys, fx, fy));
                }
            } else {
                elements.extend(
                    window
                        .render_elements(renderer, phys, scale, alpha)
                        .into_iter()
                        .map(NexusRenderElement::Surface),
                );
            }
            // ディム (非アクティブ窓の前面)
            if wcfg.effects.dim_active() && !is_active && gw > 0 && gh > 0 {
                // 角丸でクリップするため、1x1伸長ではなく窓と同形の黒塗りを使う
                let cfg = wcfg.effects;
                state
                    .effects
                    .ensure_round_fill(renderer, gw, gh, cfg.radius, (0, 0, 0));
                if let Some(buf) = state
                    .effects
                    .round_fill_buffer(gw, gh, cfg.radius, (0, 0, 0))
                {
                    elements.push(NexusRenderElement::Cursor(
                        TextureRenderElement::from_texture_buffer(
                            phys.to_f64(),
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
            if wcfg.titlebar && gw > 0 {
                let (t, a) = crate::windows::window_title_appid(window);
                let title = if t.is_empty() { a } else { t };
                let key = (gw, title.clone());
                if !state.tex.title_tex.contains_key(&key) {
                    if state.tex.title_tex.len() > 32 {
                        state.tex.title_tex.clear();
                    }
                    if let Some(pm) = state.ui_engine.render_titlebar(gw as u32, &title) {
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
                    let tpos: Point<i32, Physical> = (draw_loc.to_f64()
                        - Point::<i32, Logical>::from((0, TITLEBAR_H)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(NexusRenderElement::Cursor(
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
            if wcfg.effects.border_active() && is_active && gw > 0 && gh > 0 {
                let cfg = wcfg.effects;
                if let Some(buf) = state.effects.border_for(renderer, gw, gh, &cfg) {
                    let bw = cfg.border_width;
                    let border_pos: Point<i32, Physical> = (draw_loc.to_f64()
                        - Point::<i32, Logical>::from((bw, bw)).to_f64())
                    .to_physical_precise_round(scale);
                    elements.push(NexusRenderElement::Cursor(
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
        }

        // 破棄フェードアウト中: 減衰alphaで描画する (失敗時は黙って消える)
        for c in state.windows.closing.clone() {
            let elapsed = now.duration_since(c.start).as_millis() as f32;
            let total = c.duration_ms.max(1) as f32;
            let alpha = (1.0 - elapsed / total).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let Some(loc) = state.space.element_location(&c.window) else {
                continue;
            };
            let phys = loc.to_physical_precise_round(scale);
            elements.extend(
                c.window
                    .render_elements(renderer, phys, scale, alpha)
                    .into_iter()
                    .map(NexusRenderElement::Surface),
            );
        }

        state.scene.elements = elements;
        state.scene.key = if scene_time_dependent {
            None
        } else {
            Some(scene_key)
        };
    }
    let scene_elements: &[NexusRenderElement] = &state.scene.elements;

    // カーソルは別配列に集める。オーバーレイ・方眼・Marksより後 (最前面) に
    // 描画し、何にも隠れないようにする。
    // IME候補ウィンドウは窓・オーバーレイの上、カーソルの下に描く。
    // Top/Overlay レイヤーは窓・HTMLオーバーレイの前面、IME/カーソルの背面。
    let mut cursor_elements: Vec<NexusRenderElement> =
        layer_shell::render_layers(output, renderer, scale, &[WlrLayer::Top, WlrLayer::Overlay])
            .into_iter()
            .map(NexusRenderElement::Surface)
            .collect();
    cursor_elements.extend(ime::render_popups(state, renderer, scale));
    // カーソル要素は別配列に集める。DRMバックエンドはHWカーソル面へ渡し、
    // winit等はシーン最前面へ描画する。
    let mut cursor: Vec<NexusRenderElement> = Vec::new();
    match &cursor_draw {
        Some(CursorDraw::ClientSurface(surface, pos)) => {
            cursor.extend(
                smithay::desktop::space::SurfaceTree::from_surface(surface)
                    .render_elements(renderer, *pos, scale, 1.0)
                    .into_iter()
                    .map(NexusRenderElement::CursorSurface),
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
                    cursor.push(NexusRenderElement::Memory(el));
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
    let mut overlay_changed = new_overlay.is_some();
    // 出力専用オーバーレイのテクスチャ (出力名ごとにキャッシュ)。
    let mut overlay_tex_override: Option<GlesTexture> = None;
    if let Some(html) = per_output_html {
        if state.render_flags.draw_overlay {
            let out_name = output.name();
            let hash = overlay_html_hash(&html, size);
            let need = state
                .overlay
                .per_output
                .get(&out_name)
                .map(|p| p.tex.is_none() || p.hash != hash)
                .unwrap_or(true);
            if need {
                let ov_scale = output.current_scale().fractional_scale();
                if let Some(pixmap) =
                    state
                        .ui_engine
                        .render_html(&html, size.w as u32, size.h as u32, ov_scale)
                {
                    let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
                    match renderer.import_memory(
                        pixmap.data(),
                        Fourcc::Abgr8888,
                        (pw, ph).into(),
                        false,
                    ) {
                        Ok(tex) => {
                            if let Some(p) = state.overlay.per_output.get_mut(&out_name) {
                                p.tex = Some(tex.clone());
                                p.hash = hash;
                                p.size = (pw, ph);
                            }
                            overlay_tex_override = Some(tex);
                            overlay_changed = true;
                        }
                        Err(e) => tracing::warn!("per-output overlay import failed: {e:?}"),
                    }
                }
            } else if let Some(p) = state.overlay.per_output.get(&out_name) {
                overlay_tex_override = p.tex.clone();
            }
        }
    }
    if let Some(pixmap) = new_overlay {
        let (pw, ph) = (pixmap.width() as i32, pixmap.height() as i32);
        match renderer.import_memory(pixmap.data(), Fourcc::Abgr8888, (pw, ph).into(), false) {
            Ok(tex) => {
                state.overlay.tex = Some(tex);
                state.overlay.tex_size = (pw, ph);
            }
            Err(e) => tracing::warn!("overlay texture import failed: {e:?}"),
        }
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
                mark_draws.push((t.clone(), mx - bw, my - bw));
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
        let key = (
            size.w,
            size.h,
            state.grid_config.step_x,
            state.grid_config.step_y,
            r,
            g,
            b,
            fr,
            fg,
            fb,
            fa8,
        );
        if state.tex.grid_tex.as_ref().map(|(k, _)| k) != Some(&key) {
            state.tex.grid_tex = None;
            tracing::info!(
                "grid shown: {}x{} step={}x{}",
                size.w,
                size.h,
                state.grid_config.step_x,
                state.grid_config.step_y
            );
            if let Some(pm) = effects::grid_pixmap(
                size.w,
                size.h,
                state.grid_config.step_x,
                state.grid_config.step_y,
                (r, g, b),
                state.grid_config.fill,
            ) {
                match renderer.import_memory(
                    pm.data(),
                    Fourcc::Abgr8888,
                    (size.w, size.h).into(),
                    false,
                ) {
                    Ok(t) => state.tex.grid_tex = Some((key, t)),
                    Err(e) => tracing::warn!("grid texture import failed: {e:?}"),
                }
            }
        }
        if let Some((_, t)) = &state.tex.grid_tex {
            grid_draw = Some((t.clone(), state.grid_config.alpha));
        }
    } else {
        state.tex.grid_tex = None;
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
        let dbg = serde_json::json!({
            "output": { "w": size.w, "h": size.h },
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
        });
        js::set_debug_snapshot(dbg.to_string());
    }

    let full = Rectangle::from_size(size);
    // オーバーレイ無効化中は古いテクスチャを破棄する
    if !state.render_flags.draw_overlay {
        state.overlay.tex = None;
    }
    // 出力専用オーバーレイがあればそれを、無ければ既定オーバーレイを使う。
    let overlay_tex = overlay_tex_override.or_else(|| state.overlay.tex.clone());
    let needs_capture = state.screencopy_frames.iter().any(|f| f.buffer.is_some());

    Prepared {
        full,
        scale,
        transform,
        grid_draw,
        overlay: overlay_tex,
        mark_draws,
        cursor_elements,
        cursor,
        needs_capture,
        overlay_changed,
        cursor_visible: cursor_draw.is_none(),
        frame_windows,
    }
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
    elements: &[NexusRenderElement],
    scale: Scale<f64>,
    commits: &mut SurfaceCommitMap,
) -> Vec<Rectangle<i32, Physical>> {
    use smithay::backend::renderer::element::Element;
    let mut out: Vec<Rectangle<i32, Physical>> = Vec::new();
    for e in elements {
        match e {
            NexusRenderElement::Surface(el) => {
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
            NexusRenderElement::ScaledSurface(el, origin, fx, fy) => {
                let id = el.id().clone();
                let cur = el.current_commit();
                // アニメ中 (構造的全画面) 以外では現れない。安全側で窓全体を返す。
                out.push(scale_rect_about(*origin, el.geometry(scale), *fx, *fy));
                commits.insert(id, cur);
            }
            NexusRenderElement::Cursor(_)
            | NexusRenderElement::CursorSurface(_)
            | NexusRenderElement::Texture(_)
            | NexusRenderElement::Memory(_) => {}
        }
    }
    out
}

/// DRMフレーム描画の結果: (変化領域, HWカーソル面へ渡すカーソル要素)。
#[cfg(feature = "drm")]
pub(crate) type DrmFrameResult = (Vec<Rectangle<i32, Physical>>, Vec<NexusRenderElement>);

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

    /// DrmCompositorへ渡す主面要素。
    pub(crate) fn element(&self) -> TextureRenderElement<GlesTexture> {
        TextureRenderElement::from_texture_render_buffer(
            (0.0, 0.0),
            &self.buffer,
            None,
            None,
            None,
            Kind::default(),
        )
    }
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
    state: &mut NexusState,
    renderer: &mut GlesRenderer,
    output: &Output,
    scene: &mut DrmScene,
    structural: bool,
    surface_commits: &mut SurfaceCommitMap,
) -> Result<DrmFrameResult, RenderError> {
    use smithay::backend::renderer::{Bind, Frame};

    let size = scene.size;
    let scale = Scale::from(output.current_scale().fractional_scale());
    let full = Rectangle::from_size(size);

    // セッションロック中はロック面のみ (カーソルなし)。
    if state.session_lock.locked {
        let elems: Vec<NexusRenderElement> = session_lock::render_surfaces(state, renderer, scale)
            .into_iter()
            .map(NexusRenderElement::Surface)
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
                    elem.draw(frame, damage).map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("drm locked draw: {e:?}"))
                    })?;
                }
                Ok(())
            },
        )?;
        session_lock::send_frames(state, output, state.clock.now());
        return Ok((damage, Vec::new()));
    }

    let prepared = prepare_scene(state, renderer, output, size);

    // サーフェス内容の変化 (commit) を要素単位で集める。
    let mut content_damage = collect_surface_damage(&state.scene.elements, scale, surface_commits);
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
    damage.retain_mut(|r| match r.intersection(full) {
        Some(i) => {
            *r = i;
            true
        }
        None => false,
    });

    if !damage.is_empty() {
        let scene_elements = &state.scene.elements;
        let grid = prepared.grid_draw.as_ref();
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
                    overlay,
                    marks,
                    cursor_layer,
                    cursor,
                )
            },
        )?;
    }

    if prepared.needs_capture {
        let mut tex = scene.texture();
        let target = renderer.bind(&mut tex);
        if let Ok(target) = target {
            let _ = screencopy::capture_pending(state, renderer, &target);
        }
    }

    let time = state.clock.now();
    for window in &prepared.frame_windows {
        window.send_frame(output, time, None, |_, _| Some(output.clone()));
    }
    layer_shell::send_frames(output, time);

    let refresh = output
        .current_mode()
        .map(|mode| Refresh::Fixed(Duration::from_secs_f64(1_000f64 / mode.refresh as f64)))
        .unwrap_or(Refresh::Unknown);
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

    Ok((damage, prepared.cursor))
}

pub(crate) fn render(
    state: &mut NexusState,
    backend: &mut smithay::backend::winit::WinitGraphicsBackend<GlesRenderer>,
    output: &Output,
) -> Result<(), RenderError> {
    use smithay::backend::renderer::{Bind, Frame, Offscreen, Renderer, Texture};
    use smithay::utils::{Physical, Size};

    // セッションロック中はロック面のみを描画する。
    if state.session_lock.locked {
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
        let scene_elements = &state.scene.elements;
        let full = prepared.full;
        let scale = prepared.scale;
        let transform = prepared.transform;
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
                    let mut frame = renderer.render(&mut off_fb, size, transform).map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("offscreen render: {e:?}"))
                    })?;
                    draw_main_scene(
                        &mut frame,
                        &[full],
                        scale,
                        prepared.grid_draw.as_ref(),
                        scene_elements,
                        prepared.overlay.as_ref(),
                        &prepared.mark_draws,
                        &prepared.cursor_elements,
                        &prepared.cursor,
                    )?;
                    let _ = frame.finish().map_err(|e| {
                        RenderError::Other(anyhow::anyhow!("offscreen finish: {e:?}"))
                    })?;
                }
                _captured = screencopy::capture_pending(state, renderer, &off_fb);
            }

            // オフスクリーン結果 (transform適用済み) をウィンドウへ等倍blitする。
            let mut frame = renderer
                .render(&mut framebuffer, size, Transform::Normal)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
            frame
                .render_texture_at(
                    &tex,
                    (0, 0).into(),
                    1,
                    scale,
                    Transform::Normal,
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
                .render(&mut framebuffer, size, transform)
                .map_err(|e| RenderError::Other(anyhow::anyhow!("render start: {e:?}")))?;
            draw_main_scene(
                &mut frame,
                &[full],
                scale,
                prepared.grid_draw.as_ref(),
                scene_elements,
                prepared.overlay.as_ref(),
                &prepared.mark_draws,
                &prepared.cursor_elements,
                &prepared.cursor,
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
    let refresh = output
        .current_mode()
        .map(|mode| Refresh::Fixed(Duration::from_secs_f64(1_000f64 / mode.refresh as f64)))
        .unwrap_or(Refresh::Unknown);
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

    Ok(())
}

#[cfg(all(test, feature = "drm"))]
mod damage_tests {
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
}

/// 描画要素のまとめ。ウィンドウ/カーソルの異種 texture を同一配列で扱う。
/// `ScaledSurface` は光学ズーム用: 要素を窓原点基準で表示サイズへ縮小する。
#[allow(clippy::large_enum_variant)]
pub(crate) enum NexusRenderElement {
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

impl NexusRenderElement {
    fn draw(
        &self,
        frame: &mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
        damage: &[Rectangle<i32, smithay::utils::Physical>],
    ) -> Result<(), smithay::backend::renderer::gles::GlesError> {
        let scale = Scale::from(1.0_f64);
        match self {
            Self::Surface(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::ScaledSurface(e, origin, fx, fy) => {
                let geom = scale_rect_about(*origin, e.geometry(scale), *fx, *fy);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::Cursor(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::CursorSurface(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::Texture(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
            Self::Memory(e) => {
                let geom = e.geometry(scale);
                <_ as RenderElement<GlesRenderer>>::draw(e, frame, e.src(), geom, damage, &[])
            }
        }
    }
}

// DrmCompositor など汎用の描画経路から使うための Element/RenderElement 実装。
// 既存の描画は固有メソッド `draw` を使っており挙動は変わらない。
impl Element for NexusRenderElement {
    fn id(&self) -> &smithay::backend::renderer::element::Id {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.id(),
            Self::ScaledSurface(e, ..) => e.id(),
            Self::Cursor(e) | Self::Texture(e) => e.id(),
            Self::Memory(e) => e.id(),
        }
    }

    fn current_commit(&self) -> CommitCounter {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.current_commit(),
            Self::ScaledSurface(e, ..) => e.current_commit(),
            Self::Cursor(e) | Self::Texture(e) => e.current_commit(),
            Self::Memory(e) => e.current_commit(),
        }
    }

    fn src(&self) -> Rectangle<f64, smithay::utils::Buffer> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.src(),
            Self::ScaledSurface(e, ..) => e.src(),
            Self::Cursor(e) | Self::Texture(e) => e.src(),
            Self::Memory(e) => e.src(),
        }
    }

    fn transform(&self) -> Transform {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.transform(),
            Self::ScaledSurface(e, ..) => e.transform(),
            Self::Cursor(e) | Self::Texture(e) => e.transform(),
            Self::Memory(e) => e.transform(),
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
        }
    }

    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.opaque_regions(scale),
            Self::ScaledSurface(e, ..) => e.opaque_regions(scale),
            Self::Cursor(e) | Self::Texture(e) => e.opaque_regions(scale),
            Self::Memory(e) => e.opaque_regions(scale),
        }
    }

    fn alpha(&self) -> f32 {
        match self {
            Self::Surface(e) | Self::CursorSurface(e) => e.alpha(),
            Self::ScaledSurface(e, ..) => e.alpha(),
            Self::Cursor(e) | Self::Texture(e) => e.alpha(),
            Self::Memory(e) => e.alpha(),
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Surface(_) | Self::ScaledSurface(..) => Kind::default(),
            Self::Cursor(e) | Self::Texture(e) => e.kind(),
            Self::Memory(e) => e.kind(),
            Self::CursorSurface(_) => Kind::Cursor,
        }
    }
}

impl RenderElement<GlesRenderer> for NexusRenderElement {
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
        }
    }
}

#[cfg(test)]
mod element_tests {
    use super::*;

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
}

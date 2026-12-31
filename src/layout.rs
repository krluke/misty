//! ウィンドウの配置・レイアウト適用 (RustグリッドとJS配置)。
//! main.rs から分離した純粋な移動 (挙動は不変)。

use super::*;
use crate::windows::{window_title_appid, window_toplevel_states, window_wl_surface};

/// 指定ウィンドウだけをActivatedにし、他をDeactivatedにする。
/// 変化があったウィンドウにはconfigureを送り直す。
///
/// stack slotは変更しない。map直後のwindow、closing窓のfocus fallback、
/// hidden windowの復帰처럼、既存の順序を保ってactivationだけを更新したい
/// 経路で使う。戻り値は対象windowのactivation stateが変化したか。
pub(crate) fn activate_window_without_raise(state: &mut MistyState, window: &Window) -> bool {
    let mut target_changed = false;
    for other in state.space.elements().cloned().collect::<Vec<_>>() {
        if other.set_activated(&other == window) {
            target_changed |= &other == window;
            if let Some(tl) = other.toplevel() {
                tl.send_configure();
            }
        }
    }
    state.active_window = Some(window.clone());
    // active が変わると装飾 (`__misty_on_decoration`) の条件も変わる。
    state.decoration_dirty = true;
    // `/api/windows` の active snapshot をactivation直後へ反映する。
    // layout再実行はJSのz指定でraiseをやり直してactivation順序を壊すため、
    // 配置を変えないsnapshot更新だけを行う。
    refresh_snapshot(state);
    target_changed
}

/// 指定ウィンドウをstack topへ上げ、Activated状態を更新する。
/// stack serialの採番に失敗した場合はactivation stateも変更しない。
pub(crate) fn activate_window(state: &mut MistyState, window: &Window) -> bool {
    // raiseとactivationを分離し、状態変更後にconfigureを送れるようにする。
    if !state.raise_window(window) {
        return false;
    }
    activate_window_without_raise(state, window);
    raise_always_on_top(state);
    true
}

/// 常に前面フラグの窓を現在の最前面へ寄せる (ID昇順で重ねる)。
pub(crate) fn raise_always_on_top(state: &mut MistyState) {
    let mut wins: Vec<(u32, Window)> = state
        .space
        .elements()
        .cloned()
        .filter_map(|w| {
            let surface = window_wl_surface(&w)?;
            let id = *state.windows.window_ids.get(&surface)?;
            state.wm.get(id).always_on_top.then_some((id, w))
        })
        .collect();
    if !wins.is_empty() {
        wins.sort_by_key(|(id, _)| *id);
        for (_, w) in wins {
            if !state.raise_window(&w) {
                tracing::warn!("always-on-top: stack update refused");
            }
        }
        state.redraw_dirty = true;
    }
    // 前面化後の並びをヒットテストにも反映する
    update_hit_scene(state);
}

/// 全ウィンドウを非アクティブ化し、キーボードフォーカスを外す (背景クリック時)。
/// `active_window` と実際のフォーカス・Activated状態の乖離を防ぐ。
pub(crate) fn deactivate_all(state: &mut MistyState) {
    for other in state.space.elements().cloned().collect::<Vec<_>>() {
        if other.set_activated(false) {
            if let Some(tl) = other.toplevel() {
                tl.send_configure();
            }
        }
    }
    state.active_window = None;
    set_keyboard_focus(state, None);
}

/// toplevelの最大化/フルスクリーン状態を読む (コミット済み)。
pub(crate) fn toplevel_states(tl: &ToplevelSurface) -> (bool, bool) {
    let cur = tl.current_state();
    (
        cur.states.contains(xdg_toplevel::State::Maximized),
        cur.states.contains(xdg_toplevel::State::Fullscreen),
    )
}

/// 窓の所属出力名。関連付けが無い場合はフォーカス出力名へフォールバックする。
fn output_name_for(state: &MistyState, win: &Window) -> String {
    state
        .space
        .outputs_for_element(win)
        .into_iter()
        .next()
        .map(|o| o.name())
        .unwrap_or_else(|| active_output(state).map(|o| o.name()).unwrap_or_default())
}

/// ID指定で (Window, WlSurface) を解決する。無ければNone。
pub(crate) fn window_by_id(state: &MistyState, id: u32) -> Option<(Window, WlSurface)> {
    let surface = state
        .windows
        .window_ids
        .iter()
        .find_map(|(s, i)| (*i == id).then(|| s.clone()))?;
    let win = state
        .space
        .elements()
        .find(|w| window_wl_surface(w).as_ref() == Some(&surface))
        .cloned()?;
    Some((win, surface))
}

/// 操作対象 (フォーカス) の出力取得。ポインタ直下 > アクティブ窓 > 先頭。
pub(crate) fn active_output(state: &MistyState) -> Option<Output> {
    crate::outputs::focused(state)
}

/// 利用可能領域をプリセットに従って分割する (x,y,w,h の順)。
fn preset_rects(
    n: usize,
    preset: LayoutPreset,
    (ux, uy): (i32, i32),
    (uw, uh): (i32, i32),
    gap: i32,
    margin: i32,
) -> Vec<(i32, i32, i32, i32)> {
    if n == 0 {
        return Vec::new();
    }
    let aw = (uw - margin * 2).max(200);
    let ah = (uh - margin * 2).max(200);
    let ox = ux + margin;
    let oy = uy + margin;
    let mut out = Vec::with_capacity(n);
    match preset {
        LayoutPreset::Columns => {
            let w = ((aw - gap * (n as i32 + 1)) / n as i32).max(100);
            let h = (ah - gap * 2).max(100);
            for i in 0..n {
                out.push((ox + gap + i as i32 * (w + gap), oy + gap, w, h));
            }
        }
        LayoutPreset::Rows => {
            let w = (aw - gap * 2).max(100);
            let h = ((ah - gap * (n as i32 + 1)) / n as i32).max(100);
            for i in 0..n {
                out.push((ox + gap, oy + gap + i as i32 * (h + gap), w, h));
            }
        }
        LayoutPreset::Master => {
            // 先頭を左60%、残りを右側に縦積みする master-stack。
            if n == 1 {
                out.push((
                    ox + gap,
                    oy + gap,
                    (aw - gap * 2).max(100),
                    (ah - gap * 2).max(100),
                ));
            } else {
                let mw = ((aw - gap * 3) * 3 / 5).max(100);
                let rest = n as i32 - 1;
                let sw = (aw - gap * 3 - mw).max(100);
                let sh = ((ah - gap * (rest + 1)) / rest).max(100);
                out.push((ox + gap, oy + gap, mw, (ah - gap * 2).max(100)));
                for i in 0..rest {
                    out.push((ox + gap * 2 + mw, oy + gap + i * (sh + gap), sw, sh));
                }
            }
        }
        LayoutPreset::Grid => {
            let cols = (n as f64).sqrt().ceil() as i32;
            let rows = ((n as i32 + cols - 1) / cols).max(1);
            let cell_w = ((aw - gap * (cols + 1)) / cols).max(100);
            let cell_h = ((ah - gap * (rows + 1)) / rows).max(100);
            for i in 0..n {
                let col = i as i32 % cols;
                let row = i as i32 / cols;
                out.push((
                    ox + gap + col * (cell_w + gap),
                    oy + gap + row * (cell_h + gap),
                    cell_w,
                    cell_h,
                ));
            }
        }
    }
    out
}

/// ウィンドウを配置する出力を決める。
/// 所属出力 (複数ならフォーカス出力優先) > フォーカス出力 > 先頭出力。
fn window_output<'a>(
    state: &MistyState,
    win: &Window,
    outputs: &'a [Output],
) -> Option<&'a Output> {
    let owners = state.space.outputs_for_element(win);
    let focus = active_output(state);
    if let Some(focus) = focus.as_ref() {
        if owners.iter().any(|o| o == focus) {
            return outputs.iter().find(|o| *o == focus);
        }
    }
    owners
        .iter()
        .find_map(|o| outputs.iter().find(|candidate| *candidate == o))
        .or_else(|| {
            focus
                .as_ref()
                .and_then(|f| outputs.iter().find(|o| *o == f))
        })
        .or_else(|| outputs.first())
}

fn placement(id: u32, output: &str, x: i32, y: i32, w: i32, h: i32) -> js::Placement {
    js::Placement {
        id,
        x,
        y,
        w,
        h,
        hidden: false,
        z: None,
        output: Some(output.to_string()),
        buf_w: None,
        buf_h: None,
        min_w: None,
        min_h: None,
        max_w: None,
        max_h: None,
        park: None,
        clip: None,
        interactive: None,
    }
}

/// 内蔵グリッド配置を計算する (JS未定義時のフォールバック)。
/// 出力ごとに独立して配置する (マルチモニタ対応)。
fn compute_rust_grid(state: &MistyState) -> Vec<js::Placement> {
    let outputs: Vec<Output> = state.space.outputs().cloned().collect();
    if outputs.is_empty() {
        return vec![];
    }
    // 可視窓をID昇順で出力へ割り当てる。
    let mut ids: Vec<u32> = state
        .windows
        .window_ids
        .values()
        .copied()
        .filter(|id| !state.windows.hidden_windows.contains_key(id))
        .collect();
    ids.sort_unstable();
    let mut per_output: HashMap<String, Vec<u32>> = HashMap::new();
    for id in ids {
        let Some((win, _)) = window_by_id(state, id) else {
            continue;
        };
        // window rule の `output` が固定した出力を優先する。
        let output = state
            .windows
            .pinned_outputs
            .get(&id)
            .and_then(|name| outputs.iter().find(|o| o.name() == *name))
            .cloned()
            .or_else(|| window_output(state, &win, &outputs).cloned());
        let Some(output) = output else {
            continue;
        };
        per_output.entry(output.name()).or_default().push(id);
    }
    let mut out = Vec::new();
    for output in &outputs {
        // D-7: 出力別レイアウトポリシー上書きを適用する (未指定はグローバル値)。
        let name = output.name();
        let mut effective_gap = state.layout_policy.gap.max(0);
        let mut effective_margin = state.layout_policy.margin.max(0);
        let mut effective_preset = state.layout_policy.preset;
        if let Some(ov) = state.layout_policy.per_output.get(&name) {
            ov.apply_to_gap_margin_preset(
                &mut effective_gap,
                &mut effective_margin,
                &mut effective_preset,
            );
        }
        let (ow, oh) = crate::outputs::logical_size(output);
        if ow <= 0 || oh <= 0 {
            continue;
        }
        // パネル等の排他ゾーンを除いた利用可能領域を通常窓の基準にする。
        let usable = layer_shell::usable_area(output);
        let (ux, uy) = (usable.loc.x, usable.loc.y);
        let (uw, uh) = (usable.size.w, usable.size.h);
        let name = output.name();
        let Some(ids) = per_output.remove(&name) else {
            continue;
        };
        // フルスクリーン窓は出力全体を専有する
        let mut tiled = Vec::new();
        for id in ids {
            let full = window_by_id(state, id)
                .map(|(w, _)| window_toplevel_states(&w).1)
                .unwrap_or(false);
            if full {
                out.push(placement(id, &name, 0, 0, ow, oh));
            } else {
                tiled.push(id);
            }
        }
        // 最大化窓は余白のみ残して出力大に、残りはグリッドに
        let mut grid_ids = Vec::new();
        for id in tiled {
            let (max, _) = window_by_id(state, id)
                .map(|(w, _)| window_toplevel_states(&w))
                .unwrap_or((false, false));
            if max {
                out.push(placement(
                    id,
                    &name,
                    ux + effective_margin,
                    uy + effective_margin,
                    (uw - effective_margin * 2).max(100),
                    (uh - effective_margin * 2).max(100),
                ));
            } else {
                grid_ids.push(id);
            }
        }
        let rects = preset_rects(
            grid_ids.len(),
            effective_preset,
            (ux, uy),
            (uw, uh),
            effective_gap,
            effective_margin,
        );
        out.extend(
            grid_ids
                .into_iter()
                .zip(rects)
                .map(|(id, (x, y, w, h))| placement(id, &name, x, y, w, h)),
        );
    }
    out
}

/// スナップショット (JSのwindows()/outputs()・HTTPが読む) を作り直す。
/// 可視窓 + 除外中(hidden)窓を含み、closing中は含まない。
/// toplevel状態の変化があれば`window-updated`も配送する。
pub(crate) fn refresh_snapshot(state: &mut MistyState) {
    let active_surface = state.active_window.as_ref().and_then(window_wl_surface);
    let mut geoms: Vec<js::WindowGeom> = state
        .space
        .elements()
        .cloned()
        .filter_map(|w| {
            let surface = window_wl_surface(&w)?;
            let id = *state.windows.window_ids.get(&surface)?;
            let loc = state.space.element_location(&w)?;
            // スナップショットは表示サイズ (canvasとは別。ズーム時は縮小表示値)
            let (gw, gh) = state
                .windows
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.windows.window_sizes.get(&surface).copied())
                .unwrap_or((0, 0));
            let (title, app_id) = window_title_appid(&w);
            let (pid, cmd) = state
                .windows
                .window_procs
                .get(&surface)
                .cloned()
                .unwrap_or((0, String::new()));
            let (maximized, fullscreen) = window_toplevel_states(&w);
            let output = output_name_for(state, &w);
            let flags = state.wm.get(id);
            Some(js::WindowGeom {
                id,
                x: loc.x,
                y: loc.y,
                w: gw,
                h: gh,
                active: active_surface.as_ref() == Some(&surface),
                title,
                app_id,
                pid,
                cmd,
                x11: w.x11_surface().is_some(),
                maximized,
                fullscreen,
                hidden: false,
                output,
                hovered: state.hovered_window == Some(id),
                minimized: flags.minimized,
                always_on_top: flags.always_on_top,
                workspace: flags.workspace,
                floating: flags.floating,
                hidden_by: None,
            })
        })
        .collect();
    // 除外中も一覧に含める (JSが復帰指定できるように)
    let mut hidden_ids: Vec<u32> = state.windows.hidden_windows.keys().copied().collect();
    hidden_ids.sort_unstable();
    for id in hidden_ids {
        let Some((win, hx, hy)) = state.windows.hidden_windows.get(&id).cloned() else {
            continue;
        };
        let Some(surface) = window_wl_surface(&win) else {
            continue;
        };
        let (gw, gh) = state
            .windows
            .window_display
            .get(&surface)
            .copied()
            .or_else(|| state.windows.window_sizes.get(&surface).copied())
            .unwrap_or((0, 0));
        let (title, app_id) = window_title_appid(&win);
        let (pid, cmd) = state
            .windows
            .window_procs
            .get(&surface)
            .cloned()
            .unwrap_or((0, String::new()));
        let (maximized, fullscreen) = window_toplevel_states(&win);
        let flags = state.wm.get(id);
        geoms.push(js::WindowGeom {
            id,
            x: hx,
            y: hy,
            w: gw,
            h: gh,
            active: false,
            title,
            app_id,
            pid,
            cmd,
            x11: win.x11_surface().is_some(),
            maximized,
            fullscreen,
            hidden: true,
            output: String::new(),
            hovered: false,
            minimized: flags.minimized,
            always_on_top: flags.always_on_top,
            workspace: flags.workspace,
            floating: flags.floating,
            hidden_by: Some(
                if state.windows.hidden_by_wm.contains(&id) {
                    "wm"
                } else {
                    "js"
                }
                .to_string(),
            ),
        });
    }
    geoms.sort_by_key(|g| g.id);
    // 状態変化の検出・通知
    for g in &geoms {
        let key = (g.maximized, g.fullscreen);
        let surface_opt = state
            .windows
            .window_ids
            .iter()
            .find_map(|(s, i)| (*i == g.id).then(|| s.clone()));
        if let Some(surface) = surface_opt {
            if state.windows.window_states.get(&surface).copied() != Some(key) {
                state.windows.window_states.insert(surface, key);
                js::emit_window_updated(g.id, &g.title, &g.app_id, key.0, key.1);
                state.redraw_dirty = true;
                // タイトル/状態が変わるとスタイル条件 (例: titleに含む文字) も変わる
                state.style_dirty = true;
                state.decoration_dirty = true;
            }
        }
    }
    let out_wh = active_output(state)
        .map(|o| crate::outputs::logical_size(&o))
        .unwrap_or((0, 0));
    js::set_snapshot(geoms, out_wh);
    js::set_outputs(state.output_infos());
    if let Some(o) = active_output(state) {
        let u = layer_shell::usable_area(&o);
        js::set_usable_area((u.loc.x, u.loc.y, u.size.w, u.size.h));
    }
    update_hit_scene(state);
}

/// ネイティブ指定で隠した窓のうち、現在のWSで表示可能なものをspaceへ戻す。
/// WS上で非表示にすべきmapped窓は先に外す (レイアウト入力に旧WSの窓を残さない)。
/// 実際の配置はこの後のレイアウトで決まる。
pub(crate) fn restore_wm_visible(state: &mut MistyState) {
    let ws = state.wm.active_workspace;
    let to_hide: Vec<u32> = state
        .space
        .elements()
        .filter_map(|win| {
            let surface = window_wl_surface(win)?;
            let id = *state.windows.window_ids.get(&surface)?;
            (!state.wm.get(id).visible_in(ws)).then_some(id)
        })
        .collect();
    for id in to_hide {
        if state.windows.hidden_windows.contains_key(&id) {
            continue;
        }
        hide_window(state, id, true, None);
    }
    let ids: Vec<u32> = state
        .windows
        .hidden_by_wm
        .iter()
        .copied()
        .filter(|id| state.wm.get(*id).visible_in(ws))
        .collect();
    for id in ids {
        let Some((win, x, y)) = state.windows.hidden_windows.get(&id).cloned() else {
            // 保存対象がないstale flagは回収する。
            state.windows.hidden_by_wm.remove(&id);
            continue;
        };
        if window_wl_surface(&win).is_none() {
            continue;
        }
        // mapが拒否された場合はhidden recordを消費せず次回layoutで再試行する。
        if !state.map_window(win, Point::<i32, Logical>::from((x, y)), false) {
            tracing::warn!("wm: window id={id} restore refused");
            continue;
        }
        state.windows.hidden_windows.remove(&id);
        state.windows.hidden_by_wm.remove(&id);
        state.layout_dirty = true;
        tracing::info!("wm: window id={id} restored");
    }
}

/// 窓をspaceから外して復帰用に保持する (既に除外中なら何もしない)。
/// `park` は復帰アニメーションの開始位置 (global論理px)。既にhiddenなら
/// 保存座標だけを更新する。
fn hide_window(state: &mut MistyState, id: u32, by_wm: bool, park: Option<(i32, i32)>) {
    if state.windows.hidden_windows.contains_key(&id) {
        if let Some((px, py)) = park {
            if let Some((_, hx, hy)) = state.windows.hidden_windows.get_mut(&id) {
                *hx = px;
                *hy = py;
            }
        }
        return;
    }
    if by_wm {
        state.windows.hidden_by_wm.insert(id);
    } else {
        state.windows.hidden_by_wm.remove(&id);
    }
    let Some((win, surface)) = window_by_id(state, id) else {
        return;
    };
    let loc = state.space.element_location(&win).unwrap_or((0, 0).into());
    let (hx, hy) = park.unwrap_or((loc.x, loc.y));
    let was_active = state.active_window.as_ref() == Some(&win);
    if let Some(surface) = window_wl_surface(&win) {
        crate::pointer::on_target_unavailable(state, &surface);
    }
    state.unmap_window(&win);
    state.windows.window_clips.remove(&id);
    state.windows.pending_configures.remove(&surface);
    state.windows.hidden_windows.insert(id, (win, hx, hy));
    state.anim.remove(id);
    if was_active {
        state.active_window = None;
        set_keyboard_focus(state, None);
    }
    tracing::info!("wm: window id={id} hidden");
}

/// placementの出力を解決する (明示output > pinned output > active出力)。
fn resolve_placement_output(state: &MistyState, p: &js::Placement) -> Option<Output> {
    match &p.output {
        Some(name) => state
            .space
            .outputs()
            .find(|o| &o.name() == name)
            .cloned()
            .or_else(|| {
                tracing::warn!("layout: unknown output '{}', using active", name);
                active_output(state)
            }),
        None => state
            .windows
            .pinned_outputs
            .get(&p.id)
            .and_then(|name| state.space.outputs().find(|o| o.name() == *name).cloned())
            .or_else(|| active_output(state)),
    }
}

/// 対象windowへ指定canvasサイズを即時configureする。
pub(crate) fn send_window_configure(
    state: &mut MistyState,
    win: &Window,
    surface: &WlSurface,
    buf: (i32, i32),
) {
    if state.windows.window_sizes.get(surface).copied() == Some(buf) {
        return;
    }
    if let Some(tl) = win.toplevel() {
        tl.with_pending_state(|s| {
            s.size = Some(buf.into());
        });
        tl.send_configure();
    } else if let Some(x11) = win.x11_surface() {
        let loc = state
            .space
            .element_location(win)
            .unwrap_or_else(|| (0, 0).into());
        let rect = Rectangle::new(Point::from((loc.x, loc.y)), Size::from(buf));
        if let Err(e) = x11.configure(rect) {
            tracing::warn!("layout: x11 configure failed: {e:?}");
        }
    }
    let previous = state.windows.window_sizes.get(surface).copied();
    if previous.is_some_and(|old| old != buf) {
        // クライアントが新サイズをcommitするまで、旧バッファを表示矩形へ
        // スケールして描画する (configure直後に等倍の旧バッファが一瞬
        // 左寄せで露出するのを防ぐ)。
        let actual = crate::pointer::committed_surface_size(surface);
        state
            .windows
            .pending_canvas_resize
            .insert(surface.clone(), actual);
    }
    state.windows.window_sizes.insert(surface.clone(), buf);
}

/// 配置を適用する: 移動 + サイズconfigure + 除外/重ね順 + スナップショット更新。
/// 含まれないウィンドウには触らない。`hidden`で除外、`z`で重ね順指定ができる。
fn apply_placements(
    state: &mut MistyState,
    placements: Vec<js::Placement>,
    remove: Vec<u32>,
    source: &str,
    js: &mut js::MistyJs,
) {
    let mut applied = 0;
    let mut zorder: Vec<(f64, usize, Window)> = Vec::new();
    for (seq, p) in placements.into_iter().enumerate() {
        let flags = state.wm.get(p.id);
        // ネイティブ指定 (最小化/別WS) はレイアウトより優先する
        if !flags.visible_in(state.wm.active_workspace) {
            hide_window(state, p.id, true, None);
            continue;
        }
        // 除外指定: spaceから外して保持する (id対応は維持)
        if p.hidden {
            let park = p.park.map(|pt| {
                let (ox, oy) = resolve_placement_output(state, &p)
                    .as_ref()
                    .and_then(|o| state.space.output_geometry(o))
                    .map(|g| (g.loc.x, g.loc.y))
                    .unwrap_or((0, 0));
                (pt.x + ox, pt.y + oy)
            });
            hide_window(state, p.id, false, park);
            continue;
        }
        // 復帰: 除外ストアにあれば戻す
        let (win, surface) = match window_by_id(state, p.id) {
            Some(found) => found,
            None => match state.windows.hidden_windows.get(&p.id).cloned() {
                Some((w, hx, hy)) => {
                    let s = window_wl_surface(&w);
                    match s {
                        Some(s) => {
                            if !state.map_window(
                                w.clone(),
                                Point::<i32, Logical>::from((hx, hy)),
                                false,
                            ) {
                                tracing::warn!(
                                    "layout: hidden window id={} could not be restored",
                                    p.id
                                );
                                continue;
                            }
                            state.windows.hidden_windows.remove(&p.id);
                            tracing::info!("layout: window id={} unhidden", p.id);
                            (w, s)
                        }
                        None => {
                            tracing::warn!("layout: hidden window id={} lost toplevel", p.id);
                            continue;
                        }
                    }
                }
                None => {
                    tracing::warn!("layout: unknown window id={}", p.id);
                    continue;
                }
            },
        };
        if p.w < 1 || p.h < 1 {
            tracing::warn!("layout: skipping invalid placement (id={})", p.id);
            continue;
        }
        // 出力指定: 名前解決し、その原点相対で配置する (不明/未指定はactive出力)。
        // placement座標はoutput-localなのでglobal位置へ変換する。
        // placementにoutput指定が無くても、window rule が固定した
        // 出力があればそれを優先する。
        let target_output = resolve_placement_output(state, &p);
        let (ox, oy) = target_output
            .as_ref()
            .and_then(|output| state.space.output_geometry(output))
            .map(|geometry| (geometry.loc.x, geometry.loc.y))
            .unwrap_or((0, 0));
        // 出力原点が負のscreen配置もvalidなのでglobal zeroへclampしない。
        let mut x = p.x + ox;
        let mut y = p.y + oy;
        let mut dw = p.w;
        let mut dh = p.h;
        // 窓余白: タイル内に収め、下のタイル基盤を見せる (D-7 出力別上書き対応)
        let output_name_for_cfg = target_output
            .as_ref()
            .map(|o| o.name().to_string())
            .unwrap_or_default();
        let m = state.window_config_for(&output_name_for_cfg).0;
        if m > 0 {
            x += m;
            y += m;
            dw = (dw - m * 2).max(1);
            dh = (dh - m * 2).max(1);
        }
        // フロート指定はタイル配置を上書きする (余白も適用しない)
        if let Some(f) = flags.floating {
            // native floating rectはglobal座標。負のscreen配置も保持する。
            x = f.x;
            y = f.y;
            dw = f.w.max(1);
            dh = f.h.max(1);
        } else {
            // レイアウト契約v2: JSが指定した表示サイズ制約を適用する。
            let min_w = p.min_w.unwrap_or(1).max(1);
            let min_h = p.min_h.unwrap_or(1).max(1);
            let max_w = p.max_w.unwrap_or(i32::MAX).max(min_w);
            let max_h = p.max_h.unwrap_or(i32::MAX).max(min_h);
            dw = dw.clamp(min_w, max_w);
            dh = dh.clamp(min_h, max_h);
        }
        let loc = Point::<i32, Logical>::from((x, y));
        let is_new = !state.windows.window_sizes.contains_key(&surface);
        // 直前の表示サイズ (ズーム=サイズ変化の判定とトランジションの起点に使う)
        let prev_disp = state.windows.window_display.get(&surface).copied();
        let size_changed_display = prev_disp.map(|d| d != (dw, dh)).unwrap_or(false);
        let kind = if is_new {
            "open"
        } else if size_changed_display {
            "zoom"
        } else {
            "move"
        };
        let (title, app_id) = window_title_appid(&win);
        let win_json = serde_json::json!({
            "id": p.id, "x": x, "y": y, "w": dw, "h": dh,
            "title": title, "appId": app_id,
        })
        .to_string();
        let base_cfg = if kind == "zoom" {
            state.anim_config.zoomed()
        } else {
            state.anim_config
        };
        let eff_cfg = match js.request_transition(kind, &win_json) {
            Some(s) => match serde_json::from_str::<anim::TransitionSpec>(&s) {
                Ok(spec) => base_cfg.with_override(&spec),
                Err(e) => {
                    tracing::warn!("transition: invalid JSON, using global: {e}");
                    base_cfg
                }
            },
            None => base_cfg,
        };
        // close時のフェード設定をキャッシュ (toplevel破棄時にJSを呼べないため)。
        if let Some(s) = js.request_transition("close", &win_json) {
            match serde_json::from_str::<anim::TransitionSpec>(&s) {
                Ok(spec) => {
                    let mut close = anim::CloseSpec::from_config(&state.anim_config);
                    if let Some(duration) = spec.duration_ms {
                        close.duration_ms = duration.min(2000);
                    }
                    if let Some(easing) = spec.easing.as_deref() {
                        close.easing = anim::Easing::parse(easing);
                    }
                    if let Some(fade) = spec.fade {
                        close.fade = fade;
                    }
                    state.windows.close_transitions.insert(p.id, close);
                }
                Err(e) => {
                    tracing::warn!("transition close: invalid JSON: {e}");
                }
            }
        } else {
            state.windows.close_transitions.remove(&p.id);
        }
        let now = std::time::Instant::now();
        // 既存トランジションがあれば現在の補間値を起点にする (連続操作でjumpしない)。
        let current_sample = state.anim.sample(p.id, now);
        let from = if let Some(rect) = eff_cfg.from_rect {
            (
                ox + rect.x.round() as i32,
                oy + rect.y.round() as i32,
                rect.w.round().max(1.0) as i32,
                rect.h.round().max(1.0) as i32,
            )
        } else if let Some((sx, sy, sw, sh, _)) = current_sample {
            (
                sx.round() as i32,
                sy.round() as i32,
                sw.round().max(1.0) as i32,
                sh.round().max(1.0) as i32,
            )
        } else if is_new {
            // 新規窓は仮配置(100,100)ではなく画面中心から現れる
            let (cx, cy) = active_output(state)
                .and_then(|o| state.space.output_geometry(&o))
                .map(|g| (g.loc.x + g.size.w / 2, g.loc.y + g.size.h / 2))
                .unwrap_or((x, y));
            (cx - dw / 2, cy - dh / 2, dw, dh)
        } else {
            let (pw, ph) = prev_disp.unwrap_or((dw, dh));
            state
                .space
                .element_location(&win)
                .map(|l| (l.x, l.y, pw, ph))
                .unwrap_or((x, y, dw, dh))
        };
        if state.space.element_location(&win) != Some(loc)
            && !state.map_window(win.clone(), loc, false)
        {
            tracing::warn!("layout: window id={} could not be moved", p.id);
            continue;
        }
        state
            .anim
            .start(p.id, from, (x, y, dw, dh), is_new, &eff_cfg, now);
        let animating = state.anim.is_active(p.id);
        // clip / interactive は出力原点を足した global 座標で保持する。
        if let Some(clip) = p.clip.filter(|c| c.w >= 1 && c.h >= 1) {
            state.windows.window_clips.insert(
                p.id,
                crate::windows::ClipRect {
                    x: clip.x + ox,
                    y: clip.y + oy,
                    w: clip.w,
                    h: clip.h,
                },
            );
        } else {
            state.windows.window_clips.remove(&p.id);
        }
        if let Some(interactive) = p.interactive {
            if interactive {
                state.windows.noninteractive_windows.remove(&p.id);
            } else {
                state.windows.noninteractive_windows.insert(p.id);
            }
        }
        // canvas追従: bufW/bufH指定時はそちらをconfigureし、表示はGPUスケール
        // (光学ズーム。省略時は表示サイズ=canvasで従来通り)。
        // 変化時のみ送る (毎レイアウト送信はクライアント負荷になる)。
        let buf = if flags.floating.is_some() {
            (dw, dh)
        } else {
            match (p.buf_w, p.buf_h) {
                (Some(bw), Some(bh)) => (bw.max(1), bh.max(1)),
                _ => (dw, dh),
            }
        };
        let size_changed = state.windows.window_sizes.get(&surface).copied() != Some(buf);
        if size_changed {
            if animating && eff_cfg.resize_mode == anim::ResizeMode::Defer {
                // ズーム完了まで旧バッファをスケール表示し、configureを遅延する。
                state
                    .windows
                    .pending_configures
                    .insert(surface.clone(), buf);
            } else {
                state.windows.pending_configures.remove(&surface);
                send_window_configure(state, &win, &surface, buf);
            }
        } else {
            state.windows.pending_configures.remove(&surface);
        }
        state
            .windows
            .window_display
            .insert(surface.clone(), (dw, dh));
        if buf != (dw, dh) {
            tracing::info!(
                "layout: optical id={} buf={}x{} disp={}x{}",
                p.id,
                buf.0,
                buf.1,
                dw,
                dh
            );
        }
        if let Some(z) = p.z {
            zorder.push((z, seq, win));
        }
        applied += 1;
    }
    // レイアウト契約v2: 明示削除 (JS側のhide相当)。
    for id in remove {
        hide_window(state, id, false, None);
    }
    // 表示専用になったウィンドウがフォーカス中なら解除する。
    if let Some(active) = state.active_window.clone() {
        if let Some(surface) = window_wl_surface(&active) {
            if let Some(id) = state.windows.window_ids.get(&surface).copied() {
                if state.windows.noninteractive_windows.contains(&id) {
                    deactivate_all(state);
                }
            }
        }
    }
    // 重ね順: z昇順に前面化する (指定がある場合のみ。フォーカスは変えない)
    if !zorder.is_empty() {
        zorder.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        for (_, _, win) in zorder {
            if !state.raise_window(&win) {
                tracing::warn!("layout: stack update refused");
            }
        }
    }
    // JSのz指定より常に前面を優先する
    raise_always_on_top(state);
    refresh_snapshot(state);
    // 出力移動・scale設定変更を wp_fractional_scale_v1 クライアントへ反映する。
    crate::sync_fractional_scales(state);
    state.redraw_dirty = true;
    tracing::info!("layout applied ({source}): {applied} window(s)");
}

/// JSレイアウト応答を解釈する。
/// v1: `[{id,x,y,w,h,...}]`
/// v2: `{"placements":[...],"remove":[id...]}` (`patch`/`updates`/`windows`も許容)
fn parse_layout_output(s: &str) -> Option<(Vec<js::Placement>, Vec<u32>)> {
    let value: serde_json::Value = serde_json::from_str(s).ok()?;
    if value.is_array() {
        return serde_json::from_value(value).ok().map(|p| (p, Vec::new()));
    }
    let obj = value.as_object()?;
    let placements = ["placements", "patch", "updates", "windows"]
        .iter()
        .find_map(|k| obj.get(*k))
        .map(|v| serde_json::from_value::<Vec<js::Placement>>(v.clone()))
        .transpose()
        .ok()?
        .unwrap_or_default();
    let remove = obj
        .get("remove")
        .map(|v| serde_json::from_value::<Vec<u32>>(v.clone()))
        .transpose()
        .ok()?
        .unwrap_or_default();
    Some((placements, remove))
}

/// レイアウトが必要なら実行する。JS設定があればJSに計算させ、
/// 未定義・失敗時は内蔵グリッドにフォールバックする。
pub(crate) fn layout_step(state: &mut MistyState, js: &mut js::MistyJs) {
    if !state.layout_dirty {
        return;
    }
    state.layout_dirty = false;
    // 幾何が変わると active 判定や見た目の条件も変わり得る
    state.style_dirty = true;
    state.decoration_dirty = true;
    if state.space.elements().count() == 0 && state.windows.hidden_windows.is_empty() {
        // 窓が無くても出力サイズは追従させる (JSの初期配置・Marks計算用)
        let out_wh = active_output(state)
            .map(|o| crate::outputs::logical_size(&o))
            .unwrap_or((0, 0));
        js::set_snapshot(vec![], out_wh);
        js::set_outputs(state.output_infos());
        publish_keyboard_state(state);
        return;
    }
    // JSへの入力: [{id,x,y,w,h,active,title,appId,maximized,fullscreen,output}] と
    // {w,h} と [{name,x,y,w,h}]。旧設定と互換のため付加は追加のみとする。
    let active_surface = state.active_window.as_ref().and_then(window_wl_surface);
    let mut entries: Vec<(u32, serde_json::Value)> = state
        .space
        .elements()
        .cloned()
        .filter_map(|w| {
            let surface = window_wl_surface(&w)?;
            let id = *state.windows.window_ids.get(&surface)?;
            let loc = state.space.element_location(&w)?;
            let (gw, gh) = state
                .windows
                .window_display
                .get(&surface)
                .copied()
                .or_else(|| state.windows.window_sizes.get(&surface).copied())
                .unwrap_or((0, 0));
            let (title, app_id) = window_title_appid(&w);
            let (maximized, fullscreen) = window_toplevel_states(&w);
            let output = output_name_for(state, &w);
            let flags = state.wm.get(id);
            Some((
                id,
                serde_json::json!({
                    "id": id,
                    "x": loc.x, "y": loc.y, "w": gw, "h": gh,
                    "active": active_surface.as_ref() == Some(&surface),
                    "title": title, "appId": app_id,
                    "x11": w.x11_surface().is_some(),
                    "maximized": maximized, "fullscreen": fullscreen,
                    "output": output,
                    "minimized": flags.minimized,
                    "alwaysOnTop": flags.always_on_top,
                    "workspace": flags.workspace,
                    "floating": flags.floating,
                    "hidden": false,
                }),
            ))
        })
        .collect();
    // JSが除外した窓 (hidden_windows かつ wm由来でない) もレイアウト入力へ含める。
    // これを渡さないと、JSが一度 hidden を返した窓を再表示できなくなる
    // (spaceから外れると以降の入力に現れないため)。
    for (id, (win, hx, hy)) in state.windows.hidden_windows.clone() {
        if state.windows.hidden_by_wm.contains(&id) {
            continue;
        }
        let Some(surface) = window_wl_surface(&win) else {
            continue;
        };
        let (gw, gh) = state
            .windows
            .window_display
            .get(&surface)
            .copied()
            .or_else(|| state.windows.window_sizes.get(&surface).copied())
            .unwrap_or((0, 0));
        let (title, app_id) = window_title_appid(&win);
        let (maximized, fullscreen) = window_toplevel_states(&win);
        let flags = state.wm.get(id);
        entries.push((
            id,
            serde_json::json!({
                "id": id,
                "x": hx, "y": hy, "w": gw, "h": gh,
                "active": false,
                "title": title, "appId": app_id,
                "x11": win.x11_surface().is_some(),
                "maximized": maximized, "fullscreen": fullscreen,
                "output": "",
                "minimized": flags.minimized,
                "alwaysOnTop": flags.always_on_top,
                "workspace": flags.workspace,
                "floating": flags.floating,
                "hidden": true,
            }),
        ));
    }
    entries.sort_by_key(|(id, _)| *id);
    let wins: Vec<serde_json::Value> = entries.into_iter().map(|(_, v)| v).collect();
    let wins_json = serde_json::to_string(&wins).unwrap_or_else(|_| "[]".into());
    // The focused output carries the same OutputInfo fields as an `outputs`
    // entry, including usableX/Y/W/H, so layouts can avoid exclusive zones
    // (for example a Waybar bar) without an extra Misty.outputs() lookup.
    let output_infos = state.output_infos();
    let out_json = output_infos
        .iter()
        .find(|info| info.active)
        .and_then(|info| serde_json::to_string(info).ok())
        .unwrap_or_else(|| r#"{"w":0,"h":0}"#.into());
    let outputs_json = serde_json::to_string(&output_infos).unwrap_or_else(|_| "[]".into());
    let (placements, remove, source) = js
        .request_layout(&wins_json, &out_json, &outputs_json)
        .and_then(|s| {
            parse_layout_output(&s).or_else(|| {
                tracing::warn!("layout: invalid JSON from JS, using grid");
                None
            })
        })
        .map(|(p, r)| (p, r, "js"))
        .unwrap_or_else(|| (compute_rust_grid(state), Vec::new(), "rust-grid"));
    apply_placements(state, placements, remove, source, js);
}

/// per-windowスタイル (`__misty_on_style`) を解決する。
/// `style_dirty` のときだけ可視窓ぶんJSフックを呼び、結果をキャッシュする。
/// フック未定義の窓はキャッシュに載せず、描画側で全体設定へフォールバックする。
pub(crate) fn style_step(state: &mut MistyState, js: &mut js::MistyJs) {
    if !state.style_dirty {
        return;
    }
    state.style_dirty = false;
    let active_surface = state.active_window.as_ref().and_then(window_wl_surface);
    let mut styles: HashMap<u32, WindowStyle> = HashMap::new();
    for window in state.space.elements().cloned().collect::<Vec<_>>() {
        let Some(surface) = window_wl_surface(&window) else {
            continue;
        };
        let Some(id) = state.windows.window_ids.get(&surface).copied() else {
            continue;
        };
        let (title, app_id) = window_title_appid(&window);
        let (maximized, fullscreen) = window_toplevel_states(&window);
        let active = active_surface.as_ref() == Some(&surface);
        let win_json = serde_json::json!({
            "id": id,
            "title": title,
            "appId": app_id,
            "active": active,
            "maximized": maximized,
            "fullscreen": fullscreen,
        })
        .to_string();
        let Some(spec_json) = js.request_style(&win_json) else {
            continue;
        };
        let spec = match serde_json::from_str::<StyleSpecJson>(&spec_json) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!("style: invalid JSON for id={id}, ignored: {e}");
                continue;
            }
        };
        // D-7: 窓が載っている出力の装飾ポリシーを使う (per-output 上書き対応)。
        let style_output_name = state
            .space
            .outputs_for_element(&window)
            .into_iter()
            .next()
            .map(|o| o.name().to_string())
            .unwrap_or_default();
        let mut style = WindowStyle {
            effects: state.effects_config,
            titlebar: state.window_config_for(&style_output_name).1,
        };
        if let Some(fx) = &spec.effects {
            style.effects.apply_json(fx);
        }
        if let Some(w) = &spec.window {
            if let Some(t) = w.titlebar {
                style.titlebar = t;
            }
        }
        styles.insert(id, style);
    }
    state.windows.window_styles = styles;
    state.redraw_dirty = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn no_overlap(rects: &[(i32, i32, i32, i32)]) -> bool {
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let overlap_x = a.0 < b.0 + b.2 && b.0 < a.0 + a.2;
                let overlap_y = a.1 < b.1 + b.3 && b.1 < a.1 + a.3;
                if overlap_x && overlap_y {
                    return false;
                }
            }
        }
        true
    }

    #[test]
    fn presets_tile_without_overlap() {
        for preset in [
            LayoutPreset::Grid,
            LayoutPreset::Columns,
            LayoutPreset::Rows,
            LayoutPreset::Master,
        ] {
            for n in 1..=9 {
                let rects = preset_rects(n, preset, (0, 0), (1280, 800), 8, 0);
                assert_eq!(rects.len(), n, "{preset:?} n={n}");
                assert!(no_overlap(&rects), "{preset:?} n={n}: {rects:?}");
                assert!(rects.iter().all(|r| r.2 >= 100 && r.3 >= 100));
            }
        }
    }

    #[test]
    fn layout_output_v1_and_v2() {
        let (p, r) = parse_layout_output(r#"[{"id":1,"x":0,"y":0,"w":100,"h":100,"minW":200}]"#)
            .expect("v1");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].min_w, Some(200));
        assert!(r.is_empty());

        let (p, r) = parse_layout_output(
            r#"{"patch":[{"id":2,"x":1,"y":2,"w":3,"h":4,"maxH":500}],"remove":[3,4]}"#,
        )
        .expect("v2");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].max_h, Some(500));
        assert_eq!(r, vec![3, 4]);

        assert!(parse_layout_output("null").is_none());
        assert!(parse_layout_output(r#"{"patch":[{"id":"x"}]}"#).is_none());
    }
}

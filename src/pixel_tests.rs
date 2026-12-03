//! 決定論的なCPU描画 (方眼/角丸縁/HTML) の golden image 回帰テスト。
//!
//! golden はプレマルチプライドRGBA8888の生データ (`tests/golden/*.rgba`)。
//! 初回生成・意図的な見た目変更時は `UPDATE_GOLDEN=1 cargo test golden_` を実行する。

use super::*;

fn check_golden(name: &str, pixmap: &tiny_skia::Pixmap) {
    let got = pixmap.data();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name);
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("golden parent")).expect("create golden dir");
        std::fs::write(&path, got).expect("write golden");
        return;
    }
    let want = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "golden {} が読めません ({e})。UPDATE_GOLDEN=1 cargo test golden_ で生成してください",
            path.display()
        )
    });
    assert_eq!(
        got.len(),
        want.len(),
        "golden {name}: サイズ不一致 ({}x{})",
        pixmap.width(),
        pixmap.height()
    );
    let mut diff = 0usize;
    let mut first: Option<(usize, u8, u8)> = None;
    for (i, (a, b)) in got.iter().zip(want.iter()).enumerate() {
        if a != b {
            diff += 1;
            if first.is_none() {
                first = Some((i, *a, *b));
            }
        }
    }
    assert_eq!(
        diff,
        0,
        "golden {name} 不一致: {diff}/{} bytes (最初の差分 {first:?})",
        got.len()
    );
}

#[test]
fn golden_grid() {
    let pm = effects::grid_pixmap(96, 64, 32, 32, (230, 235, 245), Some(((10, 20, 40), 0.25)))
        .expect("grid pixmap");
    check_golden("grid_96x64_step32.rgba", &pm);
}

#[test]
fn golden_border() {
    let pm = effects::border_pixmap(48, 32, 6, 2, (255, 128, 0)).expect("border pixmap");
    check_golden("border_48x32_r6_w2.rgba", &pm);
}

/// 通知ゾーン枠 (通知ゾーン表示) の golden。
///
/// 通知 toast と同じ 360x64 の角丸枠が、accent 色で低アルファに描かれる。
#[test]
fn golden_notification_zone_frame() {
    let pm = effects::zone_frame_pixmap(360, 64, 10.0, 1.0, (91, 108, 255), 72)
        .expect("notification zone frame pixmap");
    assert_eq!((pm.width(), pm.height()), (360, 64));
    check_golden("notification_zone_frame_360x64.rgba", &pm);
}

#[test]
fn blitz_renders_box_and_image_region() {
    // Blitz (Stylo/Taffy/vello_cpu) で本物のCSSを描画できること。
    let mut eng = ui::blitz::BlitzEngine::new();
    let html = r#"<div style="width:64px;height:48px;background:#203040">
        <div style="width:16px;height:16px;margin:8px;background:#ff8800;border-radius:4px"></div>
    </div>"#;
    let pm = eng.render_html(html, 64, 48, 1.0).expect("blitz render");
    assert_eq!((pm.width(), pm.height()), (64, 48));
    assert!(pm.data().chunks(4).any(|p| p[3] > 0), "non-empty");
    check_golden("blitz_64x48.rgba", &pm);
}

#[test]
fn golden_blitz_image_asset() {
    // `/ui/` 名前空間から読み込んだ画像が正しい位置・寸法で描かれること。
    // (16x16 のテストPNGを 2倍で表示する)
    let mut eng = ui::blitz::BlitzEngine::new();
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("assets");
    eng.set_asset_roots(Some(vec![assets]));
    let html = r#"<style>html,body{margin:0}</style>
        <img src="pixel_16x16.png" style="width:32px;height:32px">"#;
    let pm = eng.render_html(html, 32, 32, 1.0).expect("blitz render");
    assert_eq!((pm.width(), pm.height()), (32, 32));
    check_golden("blitz_image_32x32.rgba", &pm);
}

#[test]
fn golden_blitz_broken_image_keeps_the_scene() {
    // 壊れた画像があっても scene 自体は描画され続ける (周边的描画は残る)。
    let mut eng = ui::blitz::BlitzEngine::new();
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("assets");
    eng.set_asset_roots(Some(vec![assets]));
    let html = r#"<style>html,body{margin:0}</style>
        <div style="width:32px;height:32px;background:#204060"></div>
        <img src="does-not-exist.png" style="width:16px;height:16px">"#;
    let pm = eng.render_html(html, 32, 32, 1.0).expect("blitz render");
    check_golden("blitz_broken_image_32x32.rgba", &pm);
}

/// golden 画像の1ピクセルを取り出す (premultiplied RGBA)。
fn golden_pixel(pm: &tiny_skia::Pixmap, x: u32, y: u32) -> [u8; 4] {
    let data = pm.data();
    let idx = ((y * pm.width() + x) * 4) as usize;
    [data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]
}

/// テーマの CSS custom property が scene 側で解決されること (E-3)。
///
/// `var(--nexus-accent)` などの参照が、注入した custom property の値に
/// なることを確認する (Stylo の var() 解決の回帰)。
#[test]
fn theme_custom_properties_resolve_in_a_scene() {
    let mut eng = ui::blitz::BlitzEngine::new();
    let theme = crate::theme::Theme {
        accent: "#ff0000".to_string(),
        panel: "#00ff00".to_string(),
        ..Default::default()
    };
    assert!(eng.set_theme_css(&theme.css_variables()));
    let html = r#"<style>html,body{margin:0}
        .a{position:absolute;left:0;top:0;width:8px;height:8px;background:var(--nexus-accent)}
        .b{position:absolute;left:8px;top:0;width:8px;height:8px;background:var(--nexus-panel)}
        </style><div class="a"></div><div class="b"></div>"#;
    let pm = eng.render_html(html, 16, 8, 1.0).expect("blitz render");
    assert_eq!((pm.width(), pm.height()), (16, 8));
    assert_eq!(
        golden_pixel(&pm, 4, 4),
        [255, 0, 0, 255],
        "var(--nexus-accent) should resolve to the themed accent"
    );
    assert_eq!(
        golden_pixel(&pm, 12, 4),
        [0, 255, 0, 255],
        "var(--nexus-panel) should resolve to the themed panel color"
    );
}

/// テーマ CSS が変わると document が作り直され、見た目も更新されること。
#[test]
fn theme_change_rebuilds_the_document_and_updates_the_pixels() {
    let mut eng = ui::blitz::BlitzEngine::new();
    let html = r#"<style>html,body{margin:0}
        .a{position:absolute;left:0;top:0;width:8px;height:8px;background:var(--nexus-accent)}
        </style><div class="a"></div>"#;

    let mut theme = crate::theme::Theme::default();
    eng.set_theme_css(&theme.css_variables());
    let pm = eng.render_html(html, 8, 8, 1.0).expect("blitz render");
    assert_eq!(golden_pixel(&pm, 4, 4), [0x5b, 0x6c, 0xff, 255]);

    // テーマを差し替える → 次の描画で新しい色になる。
    theme.accent = "#00ff00".to_string();
    assert!(eng.set_theme_css(&theme.css_variables()));
    let pm = eng.render_html(html, 8, 8, 1.0).expect("blitz render");
    assert_eq!(
        golden_pixel(&pm, 4, 4),
        [0, 255, 0, 255],
        "a theme change must rebuild the document"
    );
}

/// 窓装飾 scene の frame HTML。
const DECORATION_FRAME_HTML: &str = r#"<style>html,body{margin:0;background:transparent}
    .frame{position:absolute;inset:0;border:6px solid #ff8800;border-radius:8px}</style>
    <div class="frame"></div>"#;

#[test]
fn golden_decoration_frame() {
    // 窓装飾 scene は window の周囲 (inset) へ frame を敷く。
    // window 100x60 の周囲 6px → viewport 112x72。
    let mut eng = ui::blitz::BlitzEngine::new();
    let pm = eng
        .render_html(DECORATION_FRAME_HTML, 112, 72, 1.0)
        .expect("blitz render");
    assert_eq!((pm.width(), pm.height()), (112, 72));
    // 縁は描かれる。
    assert_eq!(golden_pixel(&pm, 56, 2), [255, 136, 0, 255]);
    // window の領域は透明 (窓が透ける)。
    assert_eq!(golden_pixel(&pm, 56, 36), [0, 0, 0, 0]);
    check_golden("decoration_frame_112x72.rgba", &pm);
}

#[test]
fn decoration_scene_renders_a_frame_around_the_window() {
    // decoration scene (SceneSlot::Decoration) が scene-local DOM として
    // 描画され、window の内側を覆わないことを確認する。
    use crate::ui::scene::UiSceneRegistry;
    use smithay::output::{Output, PhysicalProperties, Subpixel};

    let out = Output::new(
        "decoration-test".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Nexus".into(),
            model: "Test".into(),
        },
    );
    let mut scenes = UiSceneRegistry::default();
    scenes.attach(&out);
    let rect = smithay::utils::Rectangle::new((-6, -6).into(), (112, 72).into());
    scenes.ensure_decoration_document(
        &out,
        7,
        &crate::ui::scene::DecorationSceneSpec {
            html: DECORATION_FRAME_HTML,
            rect,
            inner: None,
            scale: 1.0,
            accepts_input: false,
        },
    );
    let mut scene = scenes
        .take_decoration_scene(&out, 7)
        .expect("decoration scene");
    let pm = scene.engine.render_current().expect("decoration render");
    assert_eq!((pm.width(), pm.height()), (112, 72));
    // 縁 (scene-local 上端) は描かれる。
    assert_eq!(golden_pixel(&pm, 56, 2), [255, 136, 0, 255]);
    // window 相当の中央は透明。
    assert_eq!(golden_pixel(&pm, 56, 36), [0, 0, 0, 0]);
    scenes.put_decoration_scene(scene);
    // scene は registry に戻っている (texture と DOM state を保持)。
    assert_eq!(scenes.decoration_scenes(&out).len(), 1);
}

#[test]
fn timeline_style_update_reaches_the_scene() {
    // timeline の style 更新が scene の document へ反映され、描画結果に
    // 現れることを確認する (timeline → DOM → 描画 の経路)。
    use crate::anim::Easing;
    use crate::timeline::{TimelineManager, TimelineTrack, TrackSpec};

    let mut eng = ui::blitz::BlitzEngine::new();
    let html = r#"<style>html,body{margin:0}</style>
        <div id="box" style="width:32px;height:32px;background:#ff0000"></div>"#;
    // 初期状態は不透明な赤。
    let pm = eng.render_html(html, 32, 32, 1.0).expect("blitz render");
    assert_eq!(golden_pixel(&pm, 16, 16), [255, 0, 0, 255]);

    let mut manager = TimelineManager::new();
    let t0 = std::time::Instant::now();
    let spec = TrackSpec {
        selector: "#box".to_string(),
        prop: "opacity".to_string(),
        from: 0.0,
        to: 1.0,
        duration_ms: Some(100),
        easing: Some("linear".to_string()),
        ..TrackSpec::default()
    };
    let track = TimelineTrack::from_spec(&spec, Easing::Linear).expect("track");
    manager.start("tl", vec![track], t0);
    // 開始フレーム: opacity 0 が適用され、箱が透明になる。
    manager.tick(t0, 8, |update| {
        eng.dom_set_style(&update.selector, &update.prop, &update.value)
    });
    let pm = eng.render_html(html, 32, 32, 1.0).expect("blitz render");
    assert_eq!(golden_pixel(&pm, 16, 16), [0, 0, 0, 0]);

    // 完了フレーム: 最終値 (opacity 1) が適用され、箱が戻る。
    let end = t0 + std::time::Duration::from_millis(120);
    manager.tick(end, 8, |update| {
        eng.dom_set_style(&update.selector, &update.prop, &update.value)
    });
    let pm = eng.render_html(html, 32, 32, 1.0).expect("blitz render");
    assert_eq!(golden_pixel(&pm, 16, 16), [255, 0, 0, 255]);
}

/// 通知 (E-5) の配置は出力の右下から上へ積み上がる。
#[test]
fn notification_rect_stacks_up_from_the_bottom_right() {
    use crate::notification::notification_rect;
    use smithay::utils::{Physical, Size};

    let output = Size::<i32, Physical>::from((800, 600));
    let rect = notification_rect(360, 64, 0, output, 1.0);
    // 右端から16px、下端から16px。
    assert_eq!(rect.loc.x, 800 - 16 - 360);
    assert_eq!(rect.loc.y, 600 - 16 - 64);
    assert_eq!((rect.size.w, rect.size.h), (360, 64));

    // 2件目は1件目 (高さ64 + gap 8) の上へ積む。
    let rect2 = notification_rect(360, 64, 1, output, 1.0);
    assert_eq!(rect2.loc.x, rect.loc.x);
    assert_eq!(rect2.loc.y, rect.loc.y - (64 + 8));

    // scale 2 の出力では logical px が物理px へ2倍される。
    let rect2x = notification_rect(360, 64, 0, output, 2.0);
    assert_eq!((rect2x.size.w, rect2x.size.h), (720, 128));
    assert_eq!(rect2x.loc.x, 800 - 32 - 720);
    assert_eq!(rect2x.loc.y, 600 - 32 - 128);
}

/// 既定の通知 toast がテーマ変数で描画されること (E-5)。
#[test]
fn notification_toast_uses_the_theme_variables() {
    let mut eng = ui::blitz::BlitzEngine::new();
    let theme = crate::theme::Theme {
        accent: "#ff0000".to_string(),
        panel: "#00ff00".to_string(),
        ..Default::default()
    };
    assert!(eng.set_theme_css(&theme.css_variables()));
    let html = crate::notification::default_toast_html(Some("title"), Some("body"));
    let pm = eng.render_html(&html, 360, 64, 1.0).expect("blitz render");
    assert_eq!((pm.width(), pm.height()), (360, 64));
    // 左端のアクセントバーは var(--nexus-accent) で塗られる。
    assert_eq!(
        golden_pixel(&pm, 15, 32),
        [255, 0, 0, 255],
        "the accent bar should use var(--nexus-accent)"
    );
    check_golden("notification_toast_360x64.rgba", &pm);
}

/// 通知 scene が独立した document として描画されること (E-5)。
///
/// 通知は overlay と同じ engine を共有しないので、通知の document を
/// 差し替えても overlay の document へ影響しない。
#[test]
fn notification_scene_renders_as_its_own_document() {
    use crate::ui::scene::UiSceneRegistry;
    use smithay::output::{Output, PhysicalProperties, Subpixel};

    let out = Output::new(
        "notification-test".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Nexus".into(),
            model: "Test".into(),
        },
    );
    let mut scenes = UiSceneRegistry::default();
    scenes.attach(&out);
    let rect = smithay::utils::Rectangle::new((424, 520).into(), (360, 64).into());
    let html = crate::notification::default_toast_html(Some("hello"), None);
    assert!(scenes.ensure_notification_document(&out, "n1", &html, rect, 1.0));
    // 同じ HTML なら document は作り直さない。
    assert!(!scenes.ensure_notification_document(&out, "n1", &html, rect, 1.0));

    let mut scene = scenes
        .take_notification_scene(&out, "n1")
        .expect("notification scene");
    let pm = scene.engine.render_current().expect("notification render");
    assert_eq!((pm.width(), pm.height()), (360, 64));
    // 既定のアクセント色 (テーマ未設定時) がアクセントバーに出る。
    assert_eq!(golden_pixel(&pm, 15, 32), [0x5b, 0x6c, 0xff, 255]);
    scenes.put_notification_scene(scene);

    // 通知 scene は1件だけ。
    assert_eq!(scenes.notification_scenes(&out).len(), 1);
    // 破棄すると registry から消える (dismiss 後の state 破棄の回帰)。
    assert!(scenes.detach_notification(&out, "n1").is_some());
    assert_eq!(scenes.notification_scenes(&out).len(), 0);
    assert!(scenes.detach_notification(&out, "n1").is_none());
}

/// カスタムタイル (E-1c) の scene が矩形内に HTML を描画すること。
///
/// タイル scene は overlay / 通知と別の document を持つため、タイルの
/// HTML を差し替えても他の scene へ影響しない。
#[test]
fn tile_scene_renders_html_in_its_own_rect() {
    use crate::ui::scene::UiSceneRegistry;
    use smithay::output::{Output, PhysicalProperties, Subpixel};

    let out = Output::new(
        "tile-test".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "Nexus".into(),
            model: "Test".into(),
        },
    );
    let mut scenes = UiSceneRegistry::default();
    scenes.attach(&out);
    let rect = smithay::utils::Rectangle::new((20, 30).into(), (120, 80).into());
    let html = "<style>html,body{margin:0;background:transparent}.box{position:absolute;inset:8px;background:#ff0000}</style><div class=\"box\"></div>";
    assert!(scenes.ensure_tile_document(&out, "tile:0", html, rect, 1.0, false));
    // 同じ HTML なら document は作り直さない。
    assert!(!scenes.ensure_tile_document(&out, "tile:0", html, rect, 1.0, false));

    let mut scene = scenes.take_tile_scene(&out, "tile:0").expect("tile scene");
    let pm = scene.engine.render_current().expect("tile render");
    // viewport はタイル矩形そのもの。
    assert_eq!((pm.width(), pm.height()), (120, 80));
    assert_eq!(golden_pixel(&pm, 20, 40), [255, 0, 0, 255]);
    // 矩形の外周 (inset 8px の外側) は透明。
    assert_eq!(golden_pixel(&pm, 2, 2), [0, 0, 0, 0]);
    check_golden("tile_scene_120x80.rgba", &pm);
    scenes.put_tile_scene(scene);

    // タイル scene は1件だけ。破棄すると registry から消える。
    assert_eq!(scenes.tile_scenes(&out).len(), 1);
    assert!(scenes.detach_tile(&out, "tile:0").is_some());
    assert_eq!(scenes.tile_scenes(&out).len(), 0);
    assert!(scenes.detach_tile(&out, "tile:0").is_none());
}

/// タイル矩形 (E-1c) は出力 local logical px でtaken、scale で物理pxへ変換される。
#[test]
fn tile_rect_uses_output_local_logical_pixels() {
    use crate::tile::{tile_rect, TileRect, TileSpec};
    use smithay::utils::{Physical, Size};

    let spec = TileSpec {
        id: "tile:0".to_string(),
        html: "<b>x</b>".to_string(),
        rect: TileRect::new(100, 200, 400, 300),
        input: false,
        z: 0,
    };
    let physical = Size::<i32, Physical>::from((1920, 1080));
    let rect = tile_rect(&spec, physical, 1.0).expect("tile");
    assert_eq!(rect.loc.x, 100);
    assert_eq!(rect.loc.y, 200);
    assert_eq!((rect.size.w, rect.size.h), (400, 300));

    // scale 2 の出力では logical px が2倍になる。
    let rect2 = tile_rect(&spec, physical, 2.0).expect("tile");
    assert_eq!(rect2.loc.x, 200);
    assert_eq!(rect2.loc.y, 400);
    assert_eq!((rect2.size.w, rect2.size.h), (800, 600));
}

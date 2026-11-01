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

#[test]
fn webui_opacity_zero_is_transparent() {
    let mut ui = webui::WebUi::new();
    let html = r#"<div style="width:32px;height:32px;background:#ffffff;opacity:0"></div>"#;
    let pm = ui.render(html, 32, 32).expect("render");
    assert!(
        pm.data().chunks(4).all(|px| px[3] == 0),
        "opacity:0 should leave nothing"
    );
}

#[test]
fn webui_transform_translate_moves_box() {
    let mut ui = webui::WebUi::new();
    let html = r#"<div style="width:8px;height:8px;background:#ff0000;transform:translate(20px,0)"></div>"#;
    let pm = ui.render(html, 32, 32).expect("render");
    let alpha = |x: u32, y: u32| {
        let i = ((y * pm.width() + x) * 4 + 3) as usize;
        pm.data()[i]
    };
    assert_eq!(alpha(0, 0), 0, "origin should be empty after translate");
    assert!(alpha(20, 4) > 0, "translated box should be drawn");
}

#[test]
fn webui_font_family_falls_back_without_panic() {
    let mut ui = webui::WebUi::new();
    let html =
        r#"<span style="font-family:'NoSuchFontXyz';font-size:14px;color:#ffffff">Hi</span>"#;
    let pm = ui.render(html, 64, 32).expect("render");
    assert!(
        pm.data().chunks(4).any(|px| px[3] > 0),
        "text should still render with fallback font"
    );
}

#[test]
fn golden_webui() {
    let mut ui = webui::WebUi::new();
    let html = r#"<div style="width:64px;height:48px;background:#203040"><div style="width:16px;height:16px;margin:8px;background:#ff8800;border-radius:4px"></div></div>"#;
    let pm = ui.render(html, 64, 48).expect("webui render");
    check_golden("webui_64x48.rgba", &pm);
}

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

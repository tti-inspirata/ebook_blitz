//! `filter: invert()` / `brightness()` are painted as blends, since the Vello backends have
//! no colour filters.

use anyrender::render_to_buffer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::DocumentConfig;
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_paint::paint_scene;
use blitz_traits::shell::{ColorScheme, Viewport};
use std::sync::Arc;

/// Renders `content` on an opaque `#121212` page and returns the pixel at (x, y).
fn pixel(content: &str, x: usize, y: usize) -> [u8; 3] {
    let html =
        format!(r#"<html><body style="margin:0; background:#121212;">{content}</body></html>"#);
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(Viewport::new(100, 100, 1.0, ColorScheme::Light)),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve_at_time_origin();
    let buffer = render_to_buffer::<VelloCpuImageRenderer, _>(
        |scene| paint_scene(scene, doc.as_mut(), 1.0, 100, 100, 0, 0),
        100,
        100,
    );
    let idx = (y * 100 + x) * 4;
    [buffer[idx], buffer[idx + 1], buffer[idx + 2]]
}

fn assert_close(actual: [u8; 3], expected: [u8; 3]) {
    assert!(
        actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2),
        "expected {expected:?}, got {actual:?}"
    );
}

fn filtered_box(filter: &str, background: &str) -> String {
    format!(
        r#"<div style="width:50px; height:50px; filter:{filter}; background:{background};"></div>"#
    )
}

#[test]
fn invert_flips_opaque_colors() {
    assert_close(
        pixel(&filtered_box("invert(100%)", "#000"), 25, 25),
        [255; 3],
    );
    assert_close(
        pixel(&filtered_box("invert(100%)", "#ff2000"), 25, 25),
        [0, 223, 255],
    );
    assert_close(pixel(&filtered_box("invert(25%)", "#000"), 25, 25), [64; 3]);
}

#[test]
fn invert_leaves_transparent_areas_and_the_page_alone() {
    // A black glyph on a transparent SVG, like the Hebrew letters embedded in some books.
    let glyph = r#"<svg width="50" height="50" viewBox="0 0 50 50" style="display:block; filter:invert(100%)">
        <rect x="10" y="10" width="20" height="20" fill="black"/></svg>"#;
    assert_close(pixel(glyph, 20, 20), [255; 3]);
    assert_close(pixel(glyph, 40, 40), [0x12; 3]);
    assert_close(pixel(glyph, 80, 80), [0x12; 3]);
}

#[test]
fn invert_keeps_partial_alpha() {
    // Half-transparent black becomes half-transparent white.
    assert_close(
        pixel(&filtered_box("invert(100%)", "rgba(0,0,0,0.5)"), 25, 25),
        [137; 3],
    );
}

#[test]
fn brightness_darkens_and_chains_with_invert() {
    assert_close(
        pixel(&filtered_box("brightness(70%)", "#c86432"), 25, 25),
        [140, 70, 35],
    );
    assert_close(
        pixel(
            &filtered_box("brightness(50%) invert(100%)", "#fff"),
            25,
            25,
        ),
        [128; 3],
    );
}

#[test]
fn boxes_past_the_layer_limit_are_left_unfiltered() {
    // Each box takes two layers, so the 513th gets the last one: enough to isolate it, but not
    // to blend. It must keep its own color rather than be covered by the blend's.
    let boxes = r#"<div style="float:left; width:4px; height:4px; background:#f00; filter:invert(100%)"></div>"#.repeat(600);
    assert_close(pixel(&boxes, 2, 2), [0, 255, 255]);
    assert_close(pixel(&boxes, 50, 82), [255, 0, 0]);
    assert_close(pixel(&boxes, 98, 94), [255, 0, 0]);
}

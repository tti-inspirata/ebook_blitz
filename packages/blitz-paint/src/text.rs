use anyrender::{AntiAliasing, PaintScene};
use blitz_dom::CopyStyleGetters;
use blitz_dom::{BaseDocument, NodeId, node::TextBrush};
use kurbo::{Affine, Insets, Rect, Vec2};
use parley::{Affinity, Cursor, GlyphRun, Layout, Line, PositionedLayoutItem, Selection};
use peniko::Fill;
use std::collections::HashMap;
use std::sync::Arc;
use style::computed_values::direction::T as Direction;
use style::values::computed::{BorderCornerRadius, BorderStyle, CSSPixelLength};

use crate::color::{Color, ToColorColor as _};
use crate::kurbo_css::{CssBox, Edge, NonUniformRoundedRectRadii};
use crate::render::border::BorderPainter;
use crate::text_decorations::{
    DecorationRunGeometry, DecorationStackEntry, LineDecoration, ResolvedDecoration,
    ResolvedTextShadow, WinAscentCache, draw_line_text_shadows, flush_line_decorations,
    resolve_decoration_entry,
};
use crate::{FONT_EMBOLDEN_ENABLED, SELECTION_COLOR};

/// Outline expansion applied per em when synthesising a bold face, matching the
/// ~0.02 em stem growth browsers use for faux bold.
const FAUX_BOLD_RATIO: f64 = 0.02;

/// Faux-bold outline expansion for a run drawn with `font_size` (user units) under
/// `full_transform` (run transform × glyph transform).
///
/// For hinted runs whose transform is a positive uniform scale without vertical
/// skew, glifo absorbs that scale into the font size and expands the outline in the
/// absorbed (device) space, so the amount must be scaled too. Otherwise a text box
/// laid out at 20× size and shrunk by `transform: scale(0.05)` (InDesign FXL
/// exports) gets a 20× too thick stroke and its glyphs smear into blobs.
fn faux_bold_amount(font_size: f64, full_transform: Affine, hint: bool) -> f64 {
    // Mirrors glifo's `is_positive_uniform_scale_without_vertical_skew` (same tolerance).
    const NEARLY_ZERO: f64 = 1.0 / 4096.0;
    let [a, b, _, d, _, _] = full_transform.as_coeffs();
    let absorbed =
        hint && (a - d).abs() <= NEARLY_ZERO && a > 0.0 && d > 0.0 && b.abs() <= NEARLY_ZERO;
    FAUX_BOLD_RATIO * font_size * if absorbed { d } else { 1.0 }
}

/// One fragment of a non-atomic inline element: the part of it that falls on a
/// single line box. A `<span>` wrapping across three lines has three fragments.
///
/// The rect is the fragment's *content area*, in the inline root's coordinate
/// space: horizontally the union of the fragment's glyph run advances, vertically
/// the union of their fonts' ascent/descent about the baseline (the content area
/// of an inline box is defined by the font, not by the line box).
struct InlineFragment {
    line: usize,
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

/// The fragments of one non-atomic inline element, plus its depth below the
/// inline root so that ancestors can be painted before their descendants.
struct InlineDecorations {
    depth: usize,
    fragments: Vec<InlineFragment>,
}

/// The used width of one border edge, in CSS pixels.
///
/// `border-style: none | hidden` forces a used width of zero regardless of the
/// specified `border-width` (CSS backgrounds-3 §4.2), which stylo's computed
/// value does not do for us.
fn border_edge_width(border: &style::properties::style_structs::Border, edge: Edge) -> f64 {
    let (style, width) = match edge {
        Edge::Top => (border.border_top_style, &border.border_top_width),
        Edge::Right => (border.border_right_style, &border.border_right_width),
        Edge::Bottom => (border.border_bottom_style, &border.border_bottom_width),
        Edge::Left => (border.border_left_style, &border.border_left_width),
    };
    match style {
        BorderStyle::None | BorderStyle::Hidden => 0.0,
        _ => width.0.to_f64_px(),
    }
}

/// Draw the backgrounds and borders of the non-atomic inline elements inside an
/// inline formatting context (e.g. `<span style="border: 1px solid">`).
///
/// These elements have no layout box of their own — they are flattened into the
/// inline root's text layout as style spans — so they are never reached by the
/// block-level paint walk and have to be painted from the text layout instead.
/// Each glyph run carries the node id of the innermost inline element it belongs
/// to (via its brush); walking up to the inline root from there gives every
/// element the run is inside, so nested inlines are painted too.
///
/// Per CSS inline-3 §2.2, an inline box that is split across lines draws its
/// block-start/end (top/bottom) borders on every fragment, but its inline-start
/// and inline-end borders only on the first and last fragment respectively — and
/// likewise for padding. The same rule governs where the background box ends.
///
/// Padding and borders on a non-atomic inline box do not affect layout here
/// (they are not fed back into the line breaking), so they are painted around
/// the text rather than displacing it.
///
/// `containing_width` is the width of the inline root's content box in CSS
/// pixels: the containing block width that percentage paddings resolve against.
pub(crate) fn draw_inline_decorations(
    scene: &mut impl PaintScene,
    layout: &Layout<TextBrush>,
    doc: &BaseDocument,
    transform: Affine,
    inline_root_id: NodeId,
    scale: f64,
    containing_width: f64,
) {
    let mut elements: HashMap<NodeId, InlineDecorations> = HashMap::new();
    // Ancestor path (innermost first) of the item currently being visited.
    let mut chain: Vec<NodeId> = Vec::new();

    for (line_idx, line) in layout.lines().enumerate() {
        for item in line.items() {
            // The node the item belongs to, and the item's content rect. For an
            // atomic inline box the box itself has a layout box (and so paints
            // its own background and border); it contributes to its *ancestors'*
            // fragments, hence starting the walk at its parent.
            let (leaf, x0, x1, y0, y1) = match item {
                PositionedLayoutItem::GlyphRun(glyph_run) => {
                    let metrics = glyph_run.run().font_metrics();
                    let x0 = glyph_run.offset() as f64;
                    let baseline = glyph_run.baseline() as f64;
                    (
                        glyph_run.style().brush.id,
                        x0,
                        x0 + glyph_run.advance() as f64,
                        baseline - metrics.ascent as f64,
                        baseline + metrics.descent as f64,
                    )
                }
                PositionedLayoutItem::InlineBox(inline_box) => {
                    let parent = doc
                        .get_node(NodeId::from_u64(inline_box.id))
                        .and_then(|node| node.parent);
                    let Some(parent) = parent else {
                        continue;
                    };
                    (
                        parent,
                        inline_box.x as f64,
                        (inline_box.x + inline_box.width) as f64,
                        inline_box.y as f64,
                        (inline_box.y + inline_box.height) as f64,
                    )
                }
            };

            // Collect the ancestor path from the leaf up to (but excluding) the
            // inline root. A run belonging directly to the root yields nothing.
            chain.clear();
            let mut id = leaf;
            while id != inline_root_id {
                chain.push(id);
                match doc.get_node(id).and_then(|node| node.parent) {
                    Some(parent) => id = parent,
                    // Detached from the inline root: ignore this item entirely
                    // rather than attributing it to a partial path.
                    None => {
                        chain.clear();
                        break;
                    }
                }
            }

            for (depth, &node_id) in chain.iter().rev().enumerate() {
                let entry = elements
                    .entry(node_id)
                    .or_insert_with(|| InlineDecorations {
                        depth,
                        fragments: Vec::new(),
                    });
                // Items are visited in line order, so an element's fragment for
                // the current line — if it has one — is the one most recently
                // pushed, even when runs of other elements were visited between.
                match entry.fragments.last_mut() {
                    Some(fragment) if fragment.line == line_idx => {
                        fragment.x0 = fragment.x0.min(x0);
                        fragment.x1 = fragment.x1.max(x1);
                        fragment.y0 = fragment.y0.min(y0);
                        fragment.y1 = fragment.y1.max(y1);
                    }
                    _ => entry.fragments.push(InlineFragment {
                        line: line_idx,
                        x0,
                        x1,
                        y0,
                        y1,
                    }),
                }
            }
        }
    }

    // Outermost first, so a nested inline's background paints over its
    // ancestors'. Ties are broken by node id to keep painting deterministic.
    let mut elements: Vec<(NodeId, InlineDecorations)> = elements.into_iter().collect();
    elements.sort_unstable_by_key(|(node_id, decorations)| (decorations.depth, *node_id));

    for (node_id, decorations) in elements {
        let Some(styles) = doc.get_node(node_id).and_then(|node| node.primary_styles()) else {
            continue;
        };

        let current_color = styles.clone_color();
        let bg_color = styles
            .get_background()
            .background_color
            .resolve_to_absolute(&current_color)
            .as_srgb_color();

        let border = styles.get_border();
        let border_widths = [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left]
            .map(|edge| border_edge_width(border, edge) * scale);
        let [bw_top, bw_right, bw_bottom, bw_left] = border_widths;

        let has_background = bg_color != Color::TRANSPARENT;
        let has_border = border_widths.iter().any(|w| *w > 0.0);
        if !has_background && !has_border {
            continue;
        }

        let padding = styles.get_padding();
        let resolve_padding = |value: &style::values::computed::LengthPercentage| -> f64 {
            value
                .resolve(CSSPixelLength::new(containing_width as f32))
                .px() as f64
                * scale
        };
        let pad_top = resolve_padding(&padding.padding_top.0);
        let pad_right = resolve_padding(&padding.padding_right.0);
        let pad_bottom = resolve_padding(&padding.padding_bottom.0);
        let pad_left = resolve_padding(&padding.padding_left.0);

        // Which physical edge is the inline-start one. Only horizontal writing
        // modes reach here; vertical ones would map start/end onto top/bottom.
        let rtl = styles.clone_direction() == Direction::Rtl;

        let fragment_count = decorations.fragments.len();
        for (index, fragment) in decorations.fragments.iter().enumerate() {
            let is_first = index == 0;
            let is_last = index + 1 == fragment_count;
            let (has_left, has_right) = match rtl {
                true => (is_last, is_first),
                false => (is_first, is_last),
            };

            let keep = |value: f64, present: bool| if present { value } else { 0.0 };
            let padding_insets = Insets {
                x0: keep(pad_left, has_left),
                y0: pad_top,
                x1: keep(pad_right, has_right),
                y1: pad_bottom,
            };
            let border_insets = Insets {
                x0: keep(bw_left, has_left),
                y0: bw_top,
                x1: keep(bw_right, has_right),
                y1: bw_bottom,
            };

            let content_box = Rect::new(fragment.x0, fragment.y0, fragment.x1, fragment.y1);
            let padding_box = content_box + padding_insets;
            let border_box = padding_box + border_insets;

            // Radii resolve against the fragment's own border box, as they would
            // for a block box of the same size.
            let resolve_w = CSSPixelLength::new((border_box.width() / scale) as f32);
            let resolve_h = CSSPixelLength::new((border_box.height() / scale) as f32);
            let resolve_radii = |radius: &BorderCornerRadius| -> Vec2 {
                Vec2 {
                    x: scale * radius.0.width.0.resolve(resolve_w).px() as f64,
                    y: scale * radius.0.height.0.resolve(resolve_h).px() as f64,
                }
            };
            let border_radii = NonUniformRoundedRectRadii {
                top_left: resolve_radii(&border.border_top_left_radius),
                top_right: resolve_radii(&border.border_top_right_radius),
                bottom_right: resolve_radii(&border.border_bottom_right_radius),
                bottom_left: resolve_radii(&border.border_bottom_left_radius),
            };

            let css_box = CssBox::new(border_box, border_insets, padding_insets, 0.0, border_radii);

            // The background of an inline box covers its padding box.
            if has_background {
                scene.fill(
                    Fill::NonZero,
                    transform,
                    bg_color,
                    None,
                    &css_box.padding_box_path(),
                    AntiAliasing::Enabled,
                );
            }

            if has_border {
                BorderPainter {
                    frame: &css_box,
                    style: &styles,
                    transform,
                    scale,
                }
                .draw_border(scene);
            }
        }
    }
}

/// Per glyph run values recorded while walking a line, so the line can be painted in
/// passes (shadows beneath, then glyphs) without re-resolving styles.
pub(crate) struct RunRecord {
    pub(crate) fill_color: Color,
    pub(crate) shadows: Option<Arc<[ResolvedTextShadow]>>,
}

/// Reusable scratch storage for drawing text across all inline formatting contexts in a
/// document. The vectors are cleared between uses without releasing their allocations.
#[derive(Default)]
pub(crate) struct DrawTextContext {
    stack: Vec<DecorationStackEntry>,
    path_scratch: Vec<NodeId>,
    deco_boxes: Vec<LineDecoration>,
    run_records: Vec<RunRecord>,
    win_ascent_ratios: WinAscentCache,
}

#[derive(Clone, Copy)]
pub(crate) struct TextPaintOptions {
    pub scale: f64,
    pub brush_override: Option<Color>,
}

pub(crate) fn stroke_text<'a>(
    scene: &mut impl PaintScene,
    lines: impl Iterator<Item = Line<'a, TextBrush>>,
    doc: &BaseDocument,
    transform: Affine,
    options: TextPaintOptions,
    inline_root_id: NodeId,
    context: &mut DrawTextContext,
) {
    let TextPaintOptions {
        scale,
        brush_override,
    } = options;
    let DrawTextContext {
        stack,
        path_scratch,
        deco_boxes,
        run_records,
        win_ascent_ratios,
    } = context;
    stack.clear();
    path_scratch.clear();
    deco_boxes.clear();
    run_records.clear();

    // Persistent stack mirroring the ancestor path (inline root -> current run's
    // node) as we walk the runs. The `text-decoration-*` properties are *not*
    // inherited; instead a decoration set on an ancestor is propagated to the
    // descendant text it wraps. Rather than re-resolving styles for the whole
    // ancestor chain on every run, we cache each node's resolved values here and,
    // for each run, only resolve styles for the nodes newly descended into (popping
    // as we ascend). `path_scratch` is a reusable buffer for the run's node path.
    for line in lines {
        // Decorations accumulated for this line, keyed by decorating box, so each box is
        // painted once (spanning all its runs) using its own font — matching Firefox, which
        // draws one decoration per box rather than one stepped segment per differently-sized
        // run. Clearing preserves the allocation for the next line and inline context.
        deco_boxes.clear();
        run_records.clear();
        let mut line_has_shadows = false;
        // The underline of the text an input method is composing on this line, spanning its runs.
        let mut composing: Option<LineDecoration> = None;

        // Pass 1: resolve styles for every glyph run on the line (recording the values
        // needed to paint it) and accumulate decorations. Painting is deferred so text
        // shadows can be drawn beneath *all* of the line's text and decorations.
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                continue;
            };
            let run = glyph_run.run();
            let font = run.font();
            let font_size = run.font_size();
            let metrics = run.font_metrics();
            let style = glyph_run.style();

            let css_font_size = font_size as f64 / scale;

            // Reconcile the stack with this run's ancestor path. Build the path
            // (inline root -> run node), keep the shared prefix already on the stack,
            // pop the rest, and resolve styles only for the newly-descended nodes.
            path_scratch.clear();
            let mut walk_id = Some(style.brush.id);
            while let Some(node_id) = walk_id {
                path_scratch.push(node_id);
                if node_id == inline_root_id {
                    break;
                }
                walk_id = doc.get_node(node_id).and_then(|node| node.parent);
            }
            path_scratch.reverse();

            let shared = stack
                .iter()
                .zip(path_scratch.iter())
                .take_while(|(entry, node_id)| entry.node_id == **node_id)
                .count();
            stack.truncate(shared);
            for &node_id in &path_scratch[shared..] {
                let entry = resolve_decoration_entry(doc, node_id, stack.last(), scale);
                stack.push(entry);
            }

            // The glyph colour and `text-shadow` come from the run's own node (the stack
            // top): both inherit, so the innermost inline element already carries the
            // right values. Shadows are not part of a `background-clip: text` mask, so
            // they are dropped when the brush is overridden.
            let (fill_color, shadows) = stack
                .last()
                .map(|e| (e.fill_color, e.text_shadows.clone()))
                .unwrap_or((Color::BLACK, None));
            let fill_color = brush_override.unwrap_or(fill_color);
            let shadows = shadows.filter(|_| brush_override.is_none());
            line_has_shadows |= shadows.is_some();
            run_records.push(RunRecord {
                fill_color,
                shadows,
            });

            // Accumulate this run's contribution to each decorating box on its ancestor
            // path. The decoration is drawn once per box after the whole line has been
            // walked (see `flush_line_decorations`), so mixed font sizes within a box
            // produce a single straight line rather than one stepped segment per run.
            let geometry = DecorationRunGeometry {
                baseline: glyph_run.baseline(),
                ascent: metrics.ascent,
                descent: metrics.descent,
                underline_offset: metrics.underline_offset,
                underline_size: metrics.underline_size,
                strikethrough_size: metrics.strikethrough_size,
                font: font.clone(),
                font_size,
                css_font_size,
            };
            let run_node_id = style.brush.id;
            let run_x0 = glyph_run.offset() as f64;
            let run_x1 = run_x0 + glyph_run.advance() as f64;

            for entry in stack.iter() {
                if entry.decoration.is_none() {
                    continue;
                }
                let idx = match deco_boxes.iter().position(|d| d.node_id == entry.node_id) {
                    Some(idx) => idx,
                    None => {
                        deco_boxes.push(LineDecoration {
                            node_id: entry.node_id,
                            deco: entry.decoration.clone().unwrap(),
                            min_x: f64::INFINITY,
                            max_x: f64::NEG_INFINITY,
                            own: None,
                            first: None,
                        });
                        deco_boxes.len() - 1
                    }
                };
                let acc = &mut deco_boxes[idx];
                acc.min_x = acc.min_x.min(run_x0);
                acc.max_x = acc.max_x.max(run_x1);
                if acc.first.is_none() {
                    acc.first = Some(geometry.clone());
                }
                // A run whose innermost node is the box itself is the box's own text, so
                // its font is the one Firefox positions and sizes the decoration with.
                if entry.node_id == run_node_id {
                    acc.own = Some(geometry.clone());
                }
            }

            // A text input's editor underlines the text an input method is composing.
            if style.underline.is_some() {
                let acc = composing.get_or_insert_with(|| LineDecoration {
                    node_id: run_node_id,
                    deco: ResolvedDecoration::composition_underline(fill_color),
                    min_x: f64::INFINITY,
                    max_x: f64::NEG_INFINITY,
                    own: None,
                    first: None,
                });
                acc.min_x = acc.min_x.min(run_x0);
                acc.max_x = acc.max_x.max(run_x1);
                acc.first.get_or_insert(geometry);
            }
        }

        // Pass 2: text shadows, beneath all of the line's text and decorations.
        if line_has_shadows {
            draw_line_text_shadows(
                scene,
                &line,
                run_records,
                deco_boxes,
                win_ascent_ratios,
                transform,
                options,
                inline_root_id,
            );
        }

        // Pass 3: the glyphs themselves.
        for (glyph_run, record) in glyph_runs(&line).zip(run_records.iter()) {
            draw_glyph_run(scene, &glyph_run, record.fill_color, transform);
        }

        // Pass 4: decorations, on top of the glyphs.
        flush_line_decorations(
            scene,
            transform,
            options,
            deco_boxes,
            win_ascent_ratios,
            inline_root_id,
            line.metrics().baseline,
            None,
        );
        if let Some(composing) = composing {
            flush_line_decorations(
                scene,
                transform,
                options,
                std::slice::from_ref(&composing),
                win_ascent_ratios,
                inline_root_id,
                line.metrics().baseline,
                None,
            );
        }
    }
}

/// The glyph runs of a line, in order (matching the order of the recorded `RunRecord`s).
pub(crate) fn glyph_runs<'a, 'b>(
    line: &'b Line<'a, TextBrush>,
) -> impl Iterator<Item = GlyphRun<'a, TextBrush>> + 'b {
    line.items().filter_map(|item| match item {
        PositionedLayoutItem::GlyphRun(glyph_run) => Some(glyph_run),
        PositionedLayoutItem::InlineBox(_) => None,
    })
}

/// Draw a glyph run's glyphs in a single colour.
pub(crate) fn draw_glyph_run(
    scene: &mut impl PaintScene,
    glyph_run: &GlyphRun<'_, TextBrush>,
    color: Color,
    transform: Affine,
) {
    let run = glyph_run.run();
    let font_size = run.font_size();
    // Zero-size text is invisible, but hinting can give its glyphs ink. Fully
    // transparent text is skipped too: backends draw color (emoji) glyphs opaque.
    if font_size <= 0.0 || color.components[3] <= 0.0 {
        return;
    }
    let glyph_xform = run
        .synthesis()
        .skew()
        .map(|angle| Affine::skew(-angle.to_radians().tan() as f64, 0.0));

    let mut embolden = if FONT_EMBOLDEN_ENABLED {
        font_embolden(font_size as f64, color, transform)
    } else {
        kurbo::Vec2::default()
    };
    // Faux bold: when the resolved family has no heavier face than the
    // requested weight, `fontique` asks for synthetic emboldening. CJK
    // families are usually shipped as a single weight, so without this
    // `<b>`/`font-weight: bold` renders identical to body text.
    if run.synthesis().embolden() {
        let full_transform = transform * glyph_xform.unwrap_or(Affine::IDENTITY);
        let amount = faux_bold_amount(font_size as f64, full_transform, !FONT_EMBOLDEN_ENABLED);
        embolden += kurbo::Vec2::new(amount, amount);
    }

    let normalized_coords: &[i16] = bytemuck::cast_slice(run.normalized_coords());
    scene.draw_glyphs(
        run.font(),
        font_size,
        !FONT_EMBOLDEN_ENABLED,
        normalized_coords,
        embolden,
        Fill::NonZero,
        &anyrender::Paint::from(color),
        1.0,
        transform,
        glyph_xform,
        glyph_run.positioned_glyphs().map(|glyph| anyrender::Glyph {
            id: glyph.id as _,
            x: glyph.x,
            y: glyph.y,
        }),
        AntiAliasing::Enabled,
    );
}

/// The layout-space box covered by a glyph run: its advance horizontally and the font's
/// ascent/descent vertically.
pub(crate) fn glyph_run_rect(glyph_run: &GlyphRun<'_, TextBrush>) -> Rect {
    let metrics = glyph_run.run().font_metrics();
    let x0 = glyph_run.offset() as f64;
    let x1 = x0 + glyph_run.advance() as f64;
    let baseline = glyph_run.baseline() as f64;
    let y0 = baseline - metrics.ascent as f64;
    let y1 = baseline + metrics.descent as f64;
    Rect::new(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))
}

/// Draw selection highlight rectangles for the given byte range in a layout.
/// Uses Parley's Selection type for accurate geometry calculation.
pub(crate) fn draw_text_selection(
    scene: &mut impl PaintScene,
    layout: &Layout<TextBrush>,
    transform: Affine,
    selection_start: usize,
    selection_end: usize,
) {
    let anchor = Cursor::from_byte_index(layout, selection_start, Affinity::Downstream);
    let focus = Cursor::from_byte_index(layout, selection_end, Affinity::Downstream);
    let selection = Selection::new(anchor, focus);

    selection.geometry_with(layout, |rect, _line_idx| {
        let rect = kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1);
        scene.fill(
            Fill::NonZero,
            transform,
            SELECTION_COLOR,
            None,
            &rect,
            AntiAliasing::Enabled,
        );
    });
}

/// Approximates macOS font smoothing (stem dilation). CoreGraphics dilates each side by an amount
/// in device pixels that grows with the device ppem up to 0.3px (fitted to Safari's ink at 9-72px
/// and 1x-3x scale), and keeps dilating at large sizes, so there is no ppem cutoff. glifo applies
/// the embolden in user units, so the device amounts are divided by the transform's scale.
fn font_embolden(font_size: f64, color: Color, transform: Affine) -> kurbo::Vec2 {
    const MAX_DEVICE_EMBOLDEN: f64 = 0.3;
    let [a, b, c, d, _, _] = transform.as_coeffs();
    let (scale_x, scale_y) = (a.hypot(b), c.hypot(d));
    let device_ppem = font_size * (a * d - b * c).abs().sqrt();
    if scale_x == 0.0 || scale_y == 0.0 || !device_ppem.is_finite() {
        return kurbo::Vec2::default();
    }
    let fs = device_ppem * embolden_scale(color);
    kurbo::Vec2::new(
        (0.0121 * fs).min(MAX_DEVICE_EMBOLDEN) / scale_x,
        (0.015125 * fs).min(MAX_DEVICE_EMBOLDEN) / scale_y,
    )
}

/// Scales Pathfinder's stem-darkening factors by the text's relative luminance. CoreText
/// dilates light text more than dark text; the points are fitted to Safari's ink for text
/// colours from black to white on black and white backgrounds.
fn embolden_scale(color: Color) -> f64 {
    const POINTS: [(f64, f64); 4] = [(0.1, 0.5), (0.125, 0.72), (0.35, 0.72), (1.0, 1.3)];
    let lum = color.discard_alpha().relative_luminance() as f64;
    let mut prev = POINTS[0];
    if lum <= prev.0 {
        return prev.1;
    }
    for point in &POINTS[1..] {
        if lum <= point.0 {
            return prev.1 + (point.1 - prev.1) * (lum - prev.0) / (point.0 - prev.0);
        }
        prev = *point;
    }
    prev.1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn faux_bold_follows_absorbed_uniform_scale_when_hinted() {
        // #342: 260px bold text inside `transform: scale(0.05)` is drawn ~13px tall;
        // the expansion must be 0.02 em of that, not of 260px.
        let amount = faux_bold_amount(260.0, Affine::scale(0.05), true);
        assert!((amount - 0.26).abs() < 1e-9, "{amount}");
        assert_eq!(faux_bold_amount(16.0, Affine::translate((5.0, 7.0)), true), 0.32);
    }

    #[test]
    fn faux_bold_stays_in_user_units_when_not_absorbed() {
        // Non-uniform scale / rotation / unhinted runs are drawn via the full
        // transform, which already scales the expansion.
        assert_eq!(faux_bold_amount(260.0, Affine::scale_non_uniform(0.05, 0.1), true), 5.2);
        assert_eq!(faux_bold_amount(260.0, Affine::rotate(0.3).then_scale(0.05), true), 5.2);
        assert_eq!(faux_bold_amount(260.0, Affine::scale(0.05), false), 5.2);
    }
}

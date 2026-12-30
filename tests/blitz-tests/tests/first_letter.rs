//! `::first-letter`: the letter gets a box of its own, which can float for a drop cap.

use blitz_dom::{DocumentConfig, Node, qual_name};
use blitz_html::{HtmlDocument, HtmlProvider};
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use std::sync::{Arc, Mutex};

const DROP_CAP: &str = "#t::first-letter { float: left; font-size: 60px; line-height: 1; }";

fn layout(css: &str, content: &str) -> HtmlDocument {
    layout_at(
        Viewport::new(300, 600, 1.0, ColorScheme::Light),
        css,
        content,
    )
}

fn layout_at(viewport: Viewport, css: &str, content: &str) -> HtmlDocument {
    let html = format!(
        "<html><head><style>body {{ margin: 0; font-size: 20px; line-height: 1.5; }} \
         {css}</style></head><body>{content}</body></html>"
    );
    let mut doc = HtmlDocument::from_html(
        &html,
        DocumentConfig {
            viewport: Some(viewport),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve_at_time_origin();
    doc
}

fn target(doc: &HtmlDocument) -> &Node {
    doc.get_node(doc.query_selector("#t").unwrap().unwrap())
        .unwrap()
}

/// The laid out text of `node`, without the placeholders of inline boxes.
fn text(node: &Node) -> String {
    let layout = node.element_data().unwrap().inline_layout_data.as_ref();
    layout.unwrap().text.replace('\u{FFFC}', "")
}

/// The text of the `::first-letter` box of `#t`, and the text left in `#t`.
fn split(doc: &HtmlDocument) -> (Option<String>, String) {
    let root = target(doc);
    let letter = root
        .first_letter()
        .map(|id| text(doc.get_node(id).unwrap()));
    (letter, text(root))
}

const LONG: &str = "Long ago in a faraway land, the text of this paragraph flowed around its \
                    first letter and then went back to the full width of the page below it.";

#[test]
fn floated_letter_leaves_the_text() {
    let doc = layout(DROP_CAP, &format!("<p id=t>\n  {LONG}</p>"));
    let (letter, rest) = split(&doc);
    assert_eq!(letter.as_deref(), Some("L"));
    assert!(rest.starts_with("ong ago"), "{rest}");
}

#[test]
fn lines_wrap_around_the_letter() {
    let doc = layout(DROP_CAP, &format!("<p id=t style='margin:0'>{LONG}</p>"));
    let root = target(&doc);
    let letter = doc.get_node(root.first_letter().unwrap()).unwrap();
    let (location, size) = (letter.final_layout().location, letter.final_layout().size);
    assert_eq!((location.x, location.y), (0.0, 0.0));
    assert_eq!(size.height, 60.0);
    assert!(size.width > 0.0);

    let lines = root.element_data().unwrap().inline_layout_data.as_ref();
    let starts: Vec<f32> = lines
        .unwrap()
        .layout
        .lines()
        .map(|line| line.metrics().inline_min_coord)
        .collect();
    assert!(starts.len() > 3, "{starts:?}");
    for start in &starts[..2] {
        assert!((start - size.width).abs() <= 1.0, "{starts:?}");
    }
    assert_eq!(starts[2], 0.0);
}

#[test]
fn letter_that_does_not_float_stays_in_the_line() {
    let doc = layout(
        "#t::first-letter { font-size: 40px; }",
        "<p id=t>Long ago</p>",
    );
    assert!(target(&doc).first_letter().is_some());
    assert_eq!(text(target(&doc)), "Long ago");
}

#[test]
fn letter_is_found_in_nested_inlines() {
    let doc = layout(DROP_CAP, "<p id=t><a></a> <b><i>Long</i></b> ago</p>");
    assert_eq!(split(&doc), (Some("L".into()), "ong ago".into()));
}

#[test]
fn generated_text_comes_first() {
    let css = format!("{DROP_CAP} #t::before {{ content: 'Not '; }}");
    let doc = layout(&css, "<p id=t>long ago</p>");
    assert_eq!(split(&doc), (Some("N".into()), "ot long ago".into()));
}

#[test]
fn no_letter_after_other_content() {
    for before in [
        "<br>",
        "<img style='width:9px;height:9px'>",
        "<span style='display:inline-block'>1</span>",
    ] {
        let doc = layout(DROP_CAP, &format!("<p id=t>{before}Long ago</p>"));
        let (letter, rest) = split(&doc);
        assert_eq!(letter, None, "{before}");
        assert!(rest.ends_with("Long ago"), "{before}: {rest}");
    }
}

#[test]
fn out_of_flow_content_is_skipped() {
    for style in ["float:right", "position:absolute", "display:none"] {
        let doc = layout(
            DROP_CAP,
            &format!("<p id=t><span style='{style}'>1</span>Long ago</p>"),
        );
        assert_eq!(split(&doc), (Some("L".into()), "ong ago".into()), "{style}");
    }
}

/// A letter exactly two lines tall indents two lines, wherever rounding puts its bottom.
#[test]
fn letter_as_tall_as_two_lines_indents_two_lines() {
    let css = "p { line-height: 1.7; margin: 0 0 14px; } \
               p::first-letter { float: left; font-size: 3.4em; line-height: 1; }";
    let sizes = 14..34;
    let drop_caps: String = sizes
        .clone()
        .map(|size| format!("<p id=t{size} style='font-size:{size}px'>{LONG}</p>"))
        .collect();
    let viewport = Viewport::new(600, 1200, 2.0, ColorScheme::Light);
    let doc = layout_at(viewport, css, &drop_caps);
    for size in sizes {
        let id = doc.query_selector(&format!("#t{size}")).unwrap().unwrap();
        let element = doc.get_node(id).unwrap().element_data().unwrap();
        let layout = &element.inline_layout_data.as_ref().unwrap().layout;
        let indented = layout
            .lines()
            .filter(|line| line.metrics().inline_min_coord > 1.0)
            .count();
        assert_eq!(indented, 2, "font size {size}");
    }
}

/// Only inline roots get a letter box; text beside blocks keeps its letter.
#[test]
fn no_letter_beside_blocks() {
    let doc = layout(DROP_CAP, "<div id=t>Long ago<p>in a land</p></div>");
    assert!(target(&doc).first_letter().is_none());
}

#[test]
fn letter_follows_changes() {
    let css = format!(
        "#t.on::first-letter {}",
        &DROP_CAP[DROP_CAP.find('{').unwrap()..]
    );
    let mut doc = layout(&css, "<p id=t>Long ago</p>");
    let root = target(&doc).id;
    let text_node = target(&doc).children[0];
    assert_eq!(split(&doc), (None, "Long ago".into()));

    let class = qual_name!("class");
    doc.mutate().set_attribute(root, class.clone(), "on");
    doc.resolve_at_time_origin();
    assert_eq!(split(&doc), (Some("L".into()), "ong ago".into()));

    doc.mutate().set_node_text(text_node, "Once");
    doc.resolve_at_time_origin();
    assert_eq!(split(&doc), (Some("O".into()), "nce".into()));

    doc.mutate().clear_attribute(root, class);
    doc.resolve_at_time_origin();
    assert_eq!(split(&doc), (None, "Once".into()));
}

#[test]
fn letter_goes_when_its_block_becomes_inline() {
    for display in ["inline", "contents"] {
        let css = format!("{DROP_CAP} .changed {{ display: {display}; }}");
        let mut doc = layout(&css, &format!("<div>x<div id=t>{LONG}</div>y</div>"));
        assert!(target(&doc).first_letter().is_some());

        let id = target(&doc).id;
        doc.mutate()
            .set_attribute(id, qual_name!("class"), "changed");
        doc.resolve_at_time_origin();
        assert!(target(&doc).first_letter().is_none(), "{display}");
    }
}

#[derive(Default)]
struct RecordingNet(Mutex<Vec<String>>);

impl NetProvider for RecordingNet {
    fn fetch(&self, _doc_id: usize, request: Request, _handler: Box<dyn NetHandler>) {
        self.0.lock().unwrap().push(request.url.to_string());
    }
}

#[test]
fn background_image_is_loaded() {
    let net = Arc::new(RecordingNet::default());
    let mut doc = HtmlDocument::from_html(
        "<style>p::first-letter { background-image: url(letter.png); }</style><p>Long ago</p>",
        DocumentConfig {
            net_provider: Some(net.clone() as _),
            base_url: Some("http://a.test/".to_string()),
            html_parser_provider: Some(Arc::new(HtmlProvider) as _),
            ..Default::default()
        },
    );
    doc.resolve_at_time_origin();
    assert_eq!(*net.0.lock().unwrap(), ["http://a.test/letter.png"]);
}

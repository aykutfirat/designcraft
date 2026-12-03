//! Synthetic pixel regressions for dashed and dotted strokes fitted to their corners, as InDesign
//! prints them (Stroke panel → Corners): a dash or dot centred on every anchor point, each side
//! holding whole pattern periods. No imported artwork is needed.
use designcraft_color::{Color, swatch::Swatch};
use designcraft_compose::Cache;
use designcraft_doc::build::NewDocument;
use designcraft_doc::{CornerAdjust, Document, Item, ItemId, Shape, SpreadRef, Stroke, StrokeType};
use designcraft_geom::{Affine, Rect, shapes};
use designcraft_render::{Placed, RenderOptions, Rendered, Renderer};

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

/// A rectangle `r` with `stroke` on a blue backdrop, one pixel per point.
fn render(r: Rect, stroke: Stroke) -> Rendered {
    let mut d = Document::new(&NewDocument { width: 96.0, height: 96.0, facing_pages: false, ..Default::default() });
    d.swatches.push(Swatch::color("Red", Color::rgb8(255, 0, 0)));
    let id = ItemId(d.alloc());
    let mut item = Item::new(id, d.default_layer(), Shape::Rectangle, shapes::rectangle(r));
    item.stroke = stroke;
    d.insert_item(SpreadRef::Doc(0), item, None).unwrap();
    Renderer::new().render(
        &d,
        &Cache::new(),
        &[Placed { spread: SpreadRef::Doc(0), xf: Affine::IDENTITY }],
        96,
        96,
        Affine::IDENTITY,
        &RenderOptions { paper: false, background: Some(BLUE), ..Default::default() },
    )
}

fn stroke(weight: f64, kind: StrokeType, corner_adjust: CornerAdjust) -> Stroke {
    Stroke { swatch: "Red".into(), weight, kind, corner_adjust, ..Default::default() }
}

/// The pixels 1 to 2 pt (`near`) or 4 to 5 pt (`off`) along each side from each corner of the
/// square (24, 24)–(72, 72), on the stroke's centre line.
fn by_corners(off: bool) -> [(u32, u32); 8] {
    let (a, b) = if off { (28, 67) } else { (25, 70) };
    [(a, 24), (24, a), (b, 24), (72, a), (b, 72), (72, b), (a, 72), (24, b)]
}

#[test]
fn fitted_dashes_centre_on_every_corner() {
    // 6 pt dashes and gaps on 48 pt sides: four periods each, a dash across every corner.
    let dashed = StrokeType::Dashed { pattern: vec![6.0] };
    let square = Rect::new(24.0, 24.0, 72.0, 72.0);
    let img = render(square, stroke(2.0, dashed.clone(), CornerAdjust::DashesAndGaps));
    for (x, y) in by_corners(false) {
        assert_eq!(img.pixel(x, y), RED, "a dash covers the corner near ({x}, {y})");
    }
    for (x, y) in by_corners(true) {
        assert_eq!(img.pixel(x, y), BLUE, "a gap follows the corner's dash at ({x}, {y})");
    }
    // Unadjusted, the pattern runs from the path's start: where it closes, a gap meets the
    // first dash at the starting corner.
    let plain = render(square, stroke(2.0, dashed, CornerAdjust::None));
    assert!(by_corners(false).iter().any(|&(x, y)| plain.pixel(x, y) == BLUE), "the plain pattern leaves a corner bare");
}

#[test]
fn fitted_dots_sit_on_every_corner_three_weights_apart() {
    // 4 pt dots on 50 pt sides: a 12 pt pitch fits four periods of 12.5 pt per side.
    let img = render(Rect::new(24.0, 24.0, 74.0, 74.0), stroke(4.0, StrokeType::Dotted, CornerAdjust::DashesAndGaps));
    for (x, y) in [(24, 24), (73, 24), (73, 73), (24, 73)] {
        assert_eq!(img.pixel(x, y), RED, "a dot on the corner at ({x}, {y})");
    }
    // Dots at 36.5, 49 and 61.5 along the top, gaps between them.
    for x in [36, 48, 61] {
        assert_eq!(img.pixel(x, 24), RED, "a dot at x = {x}");
    }
    for x in [30, 42, 55, 67] {
        assert_eq!(img.pixel(x, 24), BLUE, "a gap at x = {x}");
    }
}

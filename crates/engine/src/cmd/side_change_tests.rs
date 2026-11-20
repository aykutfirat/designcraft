//! Pages that change side in a facing-pages document (`layout.pages.insert`, `.delete`, `.move`,
//! `layout.section` and `layout.documentSetup` with `sideChange: "outerEdge"`): an object across
//! one of a page's left and right edges keeps crossing that same edge (outer stays outer, spine
//! stays spine), mirrored unless it holds a picture or text, and every object stays with its page
//! through any number of inserts and deletes in one session.

use std::sync::Arc;

use designcraft_doc::geom::{Affine, PathData, Point, Rect, SubPath, shapes};
use designcraft_doc::{Content, Document, Graphic, Item, ItemId, PageId, PageSide, Shape, SpreadRef};
use serde_json::{Value, json};

use crate::Session;

/// What a fixture object is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// A shape with no picture or text (a right-angled triangle, so a mirror shows).
    Art,
    /// A group of two such shapes.
    ArtGroup,
    /// A frame holding a placed picture.
    Picture,
    /// A text frame.
    Text,
    /// A group holding a shape and a picture.
    PictureGroup,
}

impl Kind {
    fn mirrors(self) -> bool {
        matches!(self, Kind::Art | Kind::ArtGroup)
    }
}

/// An object of a fixture: where it starts and whether it should follow the outer edge.
#[derive(Clone, Debug)]
struct Obj {
    id: ItemId,
    kind: Kind,
    page: PageId,
    side: PageSide,
    x0: f64,
    x1: f64,
    /// Across (or beyond) exactly one of the page's left and right edges: reflected when the page
    /// changes side.
    follows: bool,
}

/// Where an object is now: its page, the page's side and width, its bounds relative to the
/// page's left edge, whether it is mirrored.
fn place(d: &Document, id: ItemId) -> (PageId, PageSide, f64, f64, f64, bool) {
    let loc = d.find(id).expect("object");
    let sp = d.spread(loc.spread).expect("spread");
    let it = d.item(id).expect("item");
    let b = it.bounds();
    let pi = sp.page_at_x(b.center().x).expect("page");
    let p = &sp.pages[pi];
    let c = it.xf.as_coeffs();
    (p.id, p.side, p.width, b.x0 - p.x, b.x1 - p.x, c[0] * c[3] - c[1] * c[2] < 0.0)
}

fn triangle(r: Rect) -> PathData {
    PathData::single(SubPath::polyline(&[Point::new(r.x0, r.y0), Point::new(r.x1, r.y0), Point::new(r.x0, r.y1)], true))
}

fn shape(d: &mut Document, r: Rect) -> Item {
    let lid = d.default_layer();
    Item::new(ItemId(d.alloc()), lid, Shape::Polygon, triangle(r))
}

fn picture(d: &mut Document, r: Rect) -> Item {
    let lid = d.default_layer();
    let asset = d.add_asset(designcraft_doc::Asset { name: "p.png".into(), mime: "image/png".into(), pixels: Some((10, 10)), ..Default::default() });
    let mut it = Item::new(ItemId(d.alloc()), lid, Shape::Rectangle, shapes::rectangle(r));
    it.content = Content::Graphic(Graphic {
        asset,
        size: (10.0, 10.0),
        xf: Affine::translate((r.x0, r.y0)) * Affine::scale_non_uniform(r.width() / 10.0, r.height() / 10.0),
        clip: None,
        auto_fit: Default::default(),
        fit_align: 4,
        crop: [0.0; 4],
        wrap: Default::default(),
        fill: Default::default(),
    });
    it
}

fn group(d: &mut Document, items: Vec<Item>) -> Item {
    let lid = d.default_layer();
    let mut g = Item::new(ItemId(d.alloc()), lid, Shape::Group, PathData::default());
    g.content = Content::Group { items: items.into_iter().map(Arc::new).collect() };
    g
}

/// Put an object of `kind` on absolute page `abs` at `r` = [x0, y0, x1, y1], x measured from the
/// page's left edge.
fn add(s: &mut Session, abs: usize, r: [f64; 4], kind: Kind, follows: bool) -> Obj {
    let id = s
        .edit(|d, _| {
            let (si, pi) = d.page_loc(abs).expect("page");
            let x = d.spreads[si].pages[pi].x;
            let r = Rect::new(x + r[0], r[1], x + r[2], r[3]);
            let sr = SpreadRef::Doc(si);
            let mid = (r.x0 + r.x1) / 2.0;
            let it = match kind {
                Kind::Text => {
                    let lid = d.default_layer();
                    return Ok(d.add_text_frame(sr, r, lid, "Side note", Default::default()).expect("text").0);
                }
                Kind::Art => shape(d, r),
                Kind::Picture => picture(d, r),
                Kind::ArtGroup => {
                    let a = shape(d, Rect::new(r.x0, r.y0, mid, r.y1));
                    let b = shape(d, Rect::new(mid, r.y0, r.x1, (r.y0 + r.y1) / 2.0));
                    group(d, vec![a, b])
                }
                Kind::PictureGroup => {
                    let a = shape(d, Rect::new(r.x0, r.y0, mid, r.y1));
                    let b = picture(d, Rect::new(mid, r.y0, r.x1, r.y1));
                    group(d, vec![a, b])
                }
            };
            Ok(d.insert_item(sr, it, None).expect("insert"))
        })
        .expect("add");
    let (page, side, _, x0, x1, _) = place(&s.doc().expect("doc").doc, id);
    Obj { id, kind, page, side, x0, x1, follows }
}

/// Every object is on the page it started on; one that follows the outer edge is as far past it
/// as it started (mirrored when it is art and the page changed side); the others kept their place
/// on the page.
fn check(s: &Session, objs: &[Obj], when: &str) {
    let d = &s.doc().expect("doc").doc;
    for o in objs {
        let (page, side, w, x0, x1, mirrored) = place(d, o.id);
        assert_eq!(page, o.page, "{when}: {o:?} left its page");
        let flipped = o.follows && side != o.side;
        let (e0, e1) = if flipped { (w - o.x1, w - o.x0) } else { (o.x0, o.x1) };
        assert!((x0 - e0).abs() < 1e-6 && (x1 - e1).abs() < 1e-6, "{when}: {o:?} on a {side:?} page is at {x0}..{x1}, not {e0}..{e1}");
        assert_eq!(mirrored, flipped && o.kind.mirrors(), "{when}: {o:?} mirrored: {mirrored}");
    }
    d.check().expect("a sound document");
}

/// A doodle-like facing document of nine Letter pages ([1] [2 3] [4 5] [6 7] [8 9]) with art past
/// outer edges (a large shape, small groups at the top corners, the pasteboard), a picture, a text
/// frame and a group holding a picture past outer edges, and objects that must stay put.
fn doodle(rtl: bool) -> (Session, Vec<Obj>) {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 9})).expect("new");
    if rtl {
        s.execute("layout.documentSetup", &json!({"binding": "rightToLeft"})).expect("binding");
    }
    let d = s.doc().expect("doc").doc.clone();
    // The outer side of each page: a right page's outer edge is its right edge.
    let outer = |abs: usize| d.page(abs).expect("page").side;
    let w = d.settings.page_width;
    // [x0, x1] for a span `inside` points on the page and `past` beyond its outer edge.
    let across = |abs: usize, inside: f64, past: f64| if outer(abs) == PageSide::Right { [w - inside, w + past] } else { [-past, inside] };
    let mut objs = vec![];
    let mut put = |s: &mut Session, abs: usize, x: [f64; 2], y: [f64; 2], kind: Kind, follows: bool| {
        objs.push(add(s, abs, [x[0], y[0], x[1], y[1]], kind, follows));
    };
    // A shape 854 wide, 548 past the outer edge (centre off the page).
    put(&mut s, 4, across(4, 306.0, 548.0), [-64.0, 756.0], Kind::Art, true);
    // Groups 294 wide, 147 past the outer edge, across the top edge too.
    put(&mut s, 2, across(2, 147.0, 147.0), [-84.0, 106.0], Kind::ArtGroup, true);
    put(&mut s, 6, across(6, 147.0, 147.0), [-84.0, 106.0], Kind::ArtGroup, true);
    put(&mut s, 3, across(3, 200.0, 100.0), [300.0, 500.0], Kind::Picture, true);
    put(&mut s, 5, across(5, 150.0, 50.0), [100.0, 200.0], Kind::Text, true);
    put(&mut s, 7, across(7, 120.0, 120.0), [600.0, 700.0], Kind::PictureGroup, true);
    // On the pasteboard beyond the outer edge of page 9.
    let beyond = if outer(8) == PageSide::Right { [w + 40.0, w + 90.0] } else { [-90.0, -40.0] };
    put(&mut s, 8, beyond, [300.0, 350.0], Kind::Art, true);
    // Across the spine of page 5 (stays across the spine); a picture across the spine of page 6.
    let spine = |abs: usize, inside: f64, past: f64| if outer(abs) == PageSide::Right { [-past, inside] } else { [w - inside, w + past] };
    put(&mut s, 4, spine(4, 100.0, 40.0), [300.0, 400.0], Kind::ArtGroup, true);
    put(&mut s, 5, spine(5, 80.0, 30.0), [450.0, 520.0], Kind::Picture, true);
    // Wholly on page 5; across its top edge only; across both its left and right edges.
    put(&mut s, 4, [100.0, 300.0], [100.0, 200.0], Kind::Art, false);
    put(&mut s, 4, [200.0, 400.0], [-30.0, 50.0], Kind::Art, false);
    put(&mut s, 4, [-20.0, w + 20.0], [700.0, 720.0], Kind::Art, false);
    (s, objs)
}

fn run(s: &mut Session, cmd: &str, p: Value) {
    s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd} {p}: {e}"));
}

/// The pages each fixture object is on, by id, with their sides.
fn sides(s: &Session, objs: &[Obj]) -> Vec<PageSide> {
    objs.iter().map(|o| place(&s.doc().expect("doc").doc, o.id).1).collect()
}

#[test]
fn one_insert_puts_outer_art_past_the_new_outer_edge() {
    let (mut s, objs) = doodle(false);
    check(&s, &objs, "fixture");
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 1, "sideChange": "outerEdge"}));
    assert!(sides(&s, &objs).iter().zip(&objs).all(|(now, o)| *now != o.side), "every fixture page changed side");
    check(&s, &objs, "after one insert");
    // The big shape hangs off the outer edge of its new left page, not over the spine.
    let (_, side, _, x0, x1, mirrored) = place(&s.doc().unwrap().doc, objs[0].id);
    assert_eq!(side, PageSide::Left);
    assert!((x0 + 548.0).abs() < 1e-6 && (x1 - 306.0).abs() < 1e-6 && mirrored, "{x0}..{x1}");
}

#[test]
fn two_inserts_bring_everything_back_to_its_place() {
    let (mut s, objs) = doodle(false);
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 1, "sideChange": "outerEdge"}));
    check(&s, &objs, "after the first insert");
    run(&mut s, "layout.pages.insert", json!({"after": 2, "count": 1, "sideChange": "outerEdge"}));
    check(&s, &objs, "after the second insert");
    assert!(sides(&s, &objs).iter().zip(&objs).all(|(now, o)| *now == o.side));
}

#[test]
fn a_delete_puts_outer_art_past_the_new_outer_edge() {
    let (mut s, objs) = doodle(false);
    run(&mut s, "layout.pages.delete", json!({"pages": [1], "sideChange": "outerEdge"}));
    check(&s, &objs, "after a delete");
    assert!(sides(&s, &objs).iter().zip(&objs).all(|(now, o)| *now != o.side));
}

#[test]
fn right_to_left_binding_follows_the_outer_edge_too() {
    let (mut s, objs) = doodle(true);
    check(&s, &objs, "fixture");
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 1, "sideChange": "outerEdge"}));
    check(&s, &objs, "after one insert");
    run(&mut s, "layout.pages.delete", json!({"pages": [0, 1, 2], "sideChange": "outerEdge"}));
    check(&s, &objs, "after a delete of three");
}

/// A session of inserts (one and several pages), deletes and a move: every object stays with its
/// page and on the right side of it, and each command undoes as one step.
#[test]
fn a_session_of_inserts_and_deletes_stays_right_and_undoes_per_command() {
    let (mut s, objs) = doodle(false);
    let snap = |s: &Session| objs.iter().map(|o| place(&s.doc().unwrap().doc, o.id)).collect::<Vec<_>>();
    let steps = [
        ("layout.pages.insert", json!({"after": 0, "count": 1, "sideChange": "outerEdge"})),
        // In front of the big shape's page while it is a left page whose art hangs mostly off it.
        ("layout.pages.insert", json!({"after": 4, "count": 1, "sideChange": "outerEdge"})),
        ("layout.pages.insert", json!({"after": 7, "count": 3, "sideChange": "outerEdge"})),
        ("layout.pages.delete", json!({"pages": [1, 5], "sideChange": "outerEdge"})),
        ("layout.pages.delete", json!({"pages": [0], "sideChange": "outerEdge"})),
        ("layout.pages.insert", json!({"after": 1, "count": 2, "sideChange": "outerEdge"})),
        ("layout.pages.move", json!({"from": 1, "to": 0, "sideChange": "outerEdge"})),
        ("layout.pages.insert", json!({"count": 1, "sideChange": "outerEdge"})),
    ];
    let mut before = vec![snap(&s)];
    for (i, (cmd, p)) in steps.iter().enumerate() {
        // Pages that hold fixture objects only.
        let keep: Vec<usize> = {
            let d = &s.doc().unwrap().doc;
            objs.iter().filter_map(|o| (0..d.page_count()).find(|&a| d.page(a).is_some_and(|p| p.id == o.page))).collect()
        };
        if *cmd == "layout.pages.delete" {
            let pages: Vec<usize> = p["pages"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap() as usize).collect();
            assert!(pages.iter().all(|a| !keep.contains(a)), "step {i} would delete a fixture page");
        }
        run(&mut s, cmd, p.clone());
        check(&s, &objs, &format!("after step {i}: {cmd} {p}"));
        before.push(snap(&s));
    }
    for i in (0..steps.len()).rev() {
        run(&mut s, "edit.undo", json!({}));
        let now = snap(&s);
        for (a, b) in now.iter().zip(&before[i]) {
            assert_eq!((a.0, a.1, a.5), (b.0, b.1, b.5), "undo of step {i}");
            assert!((a.3 - b.3).abs() < 1e-6 && (a.4 - b.4).abs() < 1e-6, "undo of step {i}: {a:?} vs {b:?}");
        }
    }
    check(&s, &objs, "after undoing every step");
}

#[test]
fn a_picture_is_moved_not_mirrored() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 3})).unwrap();
    // Page 3 is a right page: a picture 100 past its outer edge.
    let w = s.doc().unwrap().doc.settings.page_width;
    let pic = add(&mut s, 2, [w - 200.0, 100.0, w + 100.0, 300.0], Kind::Picture, true);
    let art = add(&mut s, 2, [w - 200.0, 400.0, w + 100.0, 600.0], Kind::Art, true);
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 1, "sideChange": "outerEdge"}));
    let d = &s.doc().unwrap().doc;
    let (_, side, _, x0, x1, mirrored) = place(d, pic.id);
    assert_eq!((side, mirrored), (PageSide::Left, false));
    assert!((x0 + 100.0).abs() < 1e-6 && (x1 - 200.0).abs() < 1e-6, "{x0}..{x1}");
    // The picture inside its frame moved with it, unflipped.
    let g = d.item(pic.id).unwrap().graphic().unwrap().xf.as_coeffs();
    assert!(g[0] > 0.0);
    assert!(place(d, art.id).5, "art beside it is mirrored");
    check(&s, &[pic, art], "after one insert");
}

/// Without `sideChange` objects keep their place on the page, as InDesign shuffles pages: the
/// large shape then hangs over the spine onto the facing page.
#[test]
fn by_default_objects_keep_their_place_on_the_page() {
    let (mut s, objs) = doodle(false);
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 1}));
    let d = &s.doc().unwrap().doc;
    let it = d.item(objs[0].id).unwrap();
    let loc = d.find(objs[0].id).unwrap();
    let sp = d.spread(loc.spread).unwrap();
    let b = it.bounds();
    let left = sp.pages.iter().find(|p| p.id == objs[0].page).unwrap();
    assert_eq!(left.side, PageSide::Left);
    assert!((b.x0 - left.x - 306.0).abs() < 1e-6, "kept its offset: {b:?}");
}

#[test]
fn a_bad_side_change_is_refused_and_the_capability_is_listed() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 3})).unwrap();
    for cmd in
        ["layout.pages.insert", "layout.pages.delete", "layout.pages.move", "layout.section", "layout.numberingOptions", "layout.documentSetup"]
    {
        let p = json!({"pages": [1], "from": 1, "to": 0, "page": 2, "startNumber": 2, "startPage": 2, "sideChange": "flip"});
        assert!(s.execute(cmd, &p).is_err(), "{cmd}");
        let said = crate::cmd::command_specs().iter().find(|c| c.id == cmd).map(|c| c.params).unwrap_or_default();
        // layout.numberingOptions takes "the settings as layout.section".
        assert!(said.contains("sideChange") || said.contains("settings as layout.section"), "{cmd}: {said}");
    }
    let d = &s.doc().unwrap().doc;
    assert_eq!((d.page_count(), d.page_name(1)), (3, "2".to_string()), "refused commands change nothing");
    let caps = s.execute("app.capabilities", &json!({})).unwrap();
    assert!(caps["capabilities"].as_array().unwrap().iter().any(|v| v == "layout.pages.sideChange"), "{caps}");
}

/// An object hanging mostly off the outer edge of a left page stays with that page when pages are
/// inserted in front of it in its own spread (it moved onto the new page before).
#[test]
fn an_insert_in_front_of_a_left_page_keeps_its_pasteboard_art() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 3})).unwrap();
    // Page 2 is the left page of spread [2 3]; the shape's centre is left of it.
    let o = add(&mut s, 1, [-300.0, 100.0, 100.0, 200.0], Kind::Art, true);
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 2}));
    check(&s, std::slice::from_ref(&o), "after an insert in front of its page");
}

/// A section that renumbers pages, and Document Setup's start page, change pages' sides too.
#[test]
fn a_section_or_start_page_that_changes_sides_follows_the_edges() {
    let (mut s, objs) = doodle(false);
    run(&mut s, "layout.section", json!({"page": 3, "startNumber": 4, "sideChange": "outerEdge"}));
    assert!(sides(&s, &objs).iter().zip(&objs).all(|(now, o)| *now != o.side), "every fixture page changed side");
    check(&s, &objs, "after a section start");
    run(&mut s, "layout.section", json!({"page": 3, "remove": true, "sideChange": "outerEdge"}));
    check(&s, &objs, "after the section went");
    run(&mut s, "layout.numberingOptions", json!({"page": 4, "startNumber": 3, "sideChange": "outerEdge"}));
    check(&s, &objs, "after numbering options");
    run(&mut s, "layout.documentSetup", json!({"startPage": 2, "sideChange": "outerEdge"}));
    check(&s, &objs, "after a start page");
    run(&mut s, "layout.documentSetup", json!({"pages": 12, "binding": "rightToLeft", "sideChange": "outerEdge"}));
    check(&s, &objs, "after more pages bound right to left");
}

/// A mirrored object's text wrap is mirrored with it, and a moved picture's wrap follows its new
/// side: left and right offsets and sides swap, and swap back.
#[test]
fn text_wrap_follows_a_reflected_object() {
    use designcraft_doc::{WrapMode, WrapSide};
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 3})).unwrap();
    let w = s.doc().unwrap().doc.settings.page_width;
    let art = add(&mut s, 2, [w - 200.0, 100.0, w + 100.0, 300.0], Kind::Art, true);
    let pic = add(&mut s, 2, [w - 200.0, 400.0, w + 100.0, 600.0], Kind::Picture, true);
    s.edit(|d, _| {
        for id in [art.id, pic.id] {
            let it = d.item_mut(id).unwrap();
            it.wrap.mode = WrapMode::BoundingBox;
            it.wrap.offsets = [1.0, 2.0, 3.0, 4.0];
            it.wrap.side = WrapSide::LeftSide;
        }
        Ok(())
    })
    .unwrap();
    let wrap = |s: &Session, id: ItemId| {
        let it = s.doc().unwrap().doc.item(id).unwrap().clone();
        (it.wrap.offsets, it.wrap.side)
    };
    run(&mut s, "layout.pages.insert", json!({"after": 0, "count": 1, "sideChange": "outerEdge"}));
    for id in [art.id, pic.id] {
        assert_eq!(wrap(&s, id), ([1.0, 4.0, 3.0, 2.0], WrapSide::RightSide), "{id:?}");
    }
    run(&mut s, "layout.pages.delete", json!({"pages": [1], "sideChange": "outerEdge"}));
    for id in [art.id, pic.id] {
        assert_eq!(wrap(&s, id), ([1.0, 2.0, 3.0, 4.0], WrapSide::LeftSide), "{id:?}");
    }
    check(&s, &[art, pic], "after an insert and a delete");
}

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

/// The page ids of the document, in page order.
fn page_ids(s: &Session) -> Vec<PageId> {
    let d = &s.doc().expect("doc").doc;
    (0..d.page_count()).filter_map(|a| d.page(a).map(|p| p.id)).collect()
}

/// A lone page's art past an edge with no page beside it counts as past an outer edge: it never
/// lands on the page that comes to stand beside it, however many inserts follow.
#[test]
fn a_lone_pages_art_never_lands_on_another_page() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 4})).unwrap();
    let w = s.doc().unwrap().doc.settings.page_width;
    // [1] [2 3] [4]: page 4 is a lone left page, page 1 a lone right page; each object's centre
    // is on the pasteboard past the edge with no page beside it.
    let last = add(&mut s, 3, [w - 100.0, 100.0, w + 300.0, 200.0], Kind::Art, true);
    let first = add(&mut s, 0, [-300.0, 100.0, 100.0, 200.0], Kind::Art, true);
    let at = |s: &Session, o: &Obj| {
        let (page, side, _, x0, x1, mirrored) = place(&s.doc().unwrap().doc, o.id);
        assert_eq!(page, o.page, "{o:?} left its page");
        (side, x0.round(), x1.round(), mirrored)
    };
    run(&mut s, "layout.pages.insert", json!({"after": 0, "sideChange": "outerEdge"}));
    // Page 4 is now the right page of [4 5]: past its outer edge already.
    assert_eq!(at(&s, &last), (PageSide::Right, w - 100.0, w + 300.0, false));
    run(&mut s, "layout.pages.insert", json!({"after": 0, "sideChange": "outerEdge"}));
    // A lone left page again, at the end: past its outer edge.
    assert_eq!(at(&s, &last), (PageSide::Left, -300.0, 100.0, true));
    // A page moved in front of page 1 makes it the left page of [2 3]: past its outer edge
    // already. One more makes it the right page: past its new outer edge.
    run(&mut s, "layout.pages.move", json!({"from": 1, "to": 0, "sideChange": "outerEdge"}));
    assert_eq!(at(&s, &first), (PageSide::Left, -300.0, 100.0, false));
    run(&mut s, "layout.pages.move", json!({"from": 2, "to": 0, "sideChange": "outerEdge"}));
    assert_eq!(at(&s, &first), (PageSide::Right, w - 100.0, w + 300.0, true));
    for k in 0..4 {
        run(&mut s, "layout.pages.insert", json!({"after": k, "sideChange": "outerEdge"}));
        at(&s, &last);
        at(&s, &first);
    }
    s.doc().unwrap().doc.check().expect("a sound document");
}

/// The fixture the review of this change used: the doodle with three more objects past edges,
/// single-sided or with a spread that doesn't shuffle.
fn review_fixture(mode: &str) -> Session {
    let (mut s, _) = doodle(mode == "rtl");
    if mode == "single" {
        run(&mut s, "layout.documentSetup", json!({"facingPages": false}));
    }
    let w = s.doc().unwrap().doc.settings.page_width;
    add(&mut s, 1, [-300.0, 100.0, 100.0, 200.0], Kind::Art, true);
    add(&mut s, 3, [-250.0, 300.0, 50.0, 400.0], Kind::Picture, true);
    add(&mut s, 2, [w - 50.0, 300.0, w + 250.0, 400.0], Kind::Art, true);
    if mode == "keep" {
        s.edit(|d, _| {
            Arc::make_mut(&mut d.spreads[2]).allow_shuffle = false;
            Ok(())
        })
        .unwrap();
    }
    s
}

/// Without `sideChange` the page commands allocate ids exactly as before this change (the
/// numbers are the ones the earlier engine gave), so a document's ids don't drift.
#[test]
fn the_default_path_allocates_ids_as_before() {
    let steps = [
        ("layout.pages.insert", json!({"after": 0, "count": 1})),
        ("layout.pages.insert", json!({"after": 2, "count": 2})),
        ("layout.pages.insert", json!({"after": 3, "count": 1})),
        ("layout.pages.delete", json!({"pages": [1]})),
        ("layout.pages.move", json!({"from": 3, "to": 0})),
        ("layout.section", json!({"page": 3, "startNumber": 4})),
        ("layout.documentSetup", json!({"startPage": 2})),
        ("layout.documentSetup", json!({"pages": 16})),
        ("layout.pages.delete", json!({"pages": [0, 2]})),
    ];
    let was: [(&str, [u64; 10]); 3] = [
        ("ltr", [43, 50, 59, 67, 74, 93, 100, 106, 127, 134]),
        ("rtl", [48, 55, 64, 72, 79, 98, 105, 111, 132, 139]),
        ("single", [52, 63, 77, 91, 103, 127, 139, 151, 188, 202]),
        // With a spread that doesn't shuffle the earlier engine put pages after it in front of it
        // (see `pages_never_jump_a_spread_that_does_not_shuffle`), so one more spread is made.
    ];
    let ltr_spreads: [&[u64]; 10] = [
        &[15, 16, 17, 18, 19],
        &[45, 46, 47, 48, 49, 50],
        &[53, 54, 55, 56, 57, 58, 59],
        &[61, 62, 63, 64, 65, 66, 67],
        &[68, 69, 70, 71, 72, 73, 74],
        &[87, 88, 89, 90, 91, 92, 93],
        &[94, 95, 96, 97, 98, 99, 100],
        &[101, 102, 103, 104, 105, 106],
        &[120, 121, 122, 123, 124, 125, 126, 127],
        &[128, 129, 130, 131, 132, 133, 134],
    ];
    for (mode, next) in was {
        let mut s = review_fixture(mode);
        for i in 0..=steps.len() {
            if i > 0 {
                let (c, p) = &steps[i - 1];
                run(&mut s, c, p.clone());
            }
            let d = serde_json::to_value(&s.doc().unwrap().doc).unwrap();
            assert_eq!(d["nextId"], json!(next[i]), "{mode} after {i} steps");
            if mode == "ltr" {
                let ids: Vec<u64> = d["spreads"].as_array().unwrap().iter().map(|sp| sp["id"].as_u64().unwrap()).collect();
                assert_eq!(ids, ltr_spreads[i], "spread ids after {i} steps");
            }
        }
    }
}

/// Art hanging off the outer side of a spread's first page, centre on the pasteboard, stays with
/// its page when pages are inserted in front of it and deleted again (it moved onto the first
/// new page before, and was deleted with it).
fn art_survives_an_insert_then_delete(setup: Option<Value>) {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 5})).unwrap();
    if let Some(p) = setup {
        run(&mut s, "layout.documentSetup", p);
    }
    let (a, x) = {
        let d = &s.doc().unwrap().doc;
        let a = (1..d.page_count()).find(|&a| d.page_loc(a).is_some_and(|(_, pi)| pi == 0)).expect("a spread's first page");
        let (si, _) = d.page_loc(a).expect("page");
        let p = d.page(a).expect("page");
        let w = d.settings.page_width;
        // Off the side away from the page beside it.
        let leftmost = d.spreads[si].pages.iter().all(|q| q.x >= p.x);
        (a, if leftmost { [-300.0, 100.0] } else { [w - 100.0, w + 300.0] })
    };
    let o = add(&mut s, a, [x[0], 100.0, x[1], 200.0], Kind::Art, false);
    run(&mut s, "layout.pages.insert", json!({"after": a - 1, "count": 2}));
    check(&s, std::slice::from_ref(&o), "after the insert");
    run(&mut s, "layout.pages.delete", json!({"pages": [a, a + 1]}));
    assert!(s.doc().unwrap().doc.item(o.id).is_some(), "the art was deleted with a new page");
    check(&s, std::slice::from_ref(&o), "after the delete");
}

#[test]
fn art_before_a_spreads_first_page_survives_an_insert_then_delete() {
    art_survives_an_insert_then_delete(None);
}

#[test]
fn right_to_left_art_survives_an_insert_then_delete() {
    art_survives_an_insert_then_delete(Some(json!({"binding": "rightToLeft"})));
}

#[test]
fn single_sided_art_survives_an_insert_then_delete() {
    art_survives_an_insert_then_delete(Some(json!({"facingPages": false})));
}

/// `from` and `to` are page indexes even when a spread doesn't shuffle: a page moved out of such
/// a spread leaves it, one moved between its pages joins it, and the page order is the one asked.
#[test]
fn moving_pages_around_a_spread_that_does_not_shuffle() {
    let fixed = || {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 5})).unwrap();
        s.edit(|d, _| {
            Arc::make_mut(&mut d.spreads[1]).allow_shuffle = false;
            Ok(())
        })
        .unwrap();
        let ids = page_ids(&s);
        (s, ids)
    };
    let (mut s, p) = fixed();
    run(&mut s, "layout.pages.move", json!({"from": 4, "to": 0}));
    assert_eq!(page_ids(&s), [p[4], p[0], p[1], p[2], p[3]]);
    s.doc().unwrap().doc.check().expect("sound");
    // Page 3 of the fixed spread [2 3] leaves it for the front.
    let (mut s, p) = fixed();
    let o = add(&mut s, 2, [100.0, 100.0, 200.0, 200.0], Kind::Art, false);
    run(&mut s, "layout.pages.move", json!({"from": 2, "to": 0}));
    assert_eq!(page_ids(&s), [p[2], p[0], p[1], p[3], p[4]]);
    check(&s, std::slice::from_ref(&o), "moved out of the fixed spread");
    // Page 5 goes between the fixed spread's pages and joins it.
    let (mut s, p) = fixed();
    run(&mut s, "layout.pages.move", json!({"from": 4, "to": 2}));
    assert_eq!(page_ids(&s), [p[0], p[1], p[4], p[2], p[3]]);
    let d = &s.doc().unwrap().doc;
    assert_eq!(d.page_loc(2).map(|(si, _)| d.spreads[si].pages.len()), Some(3));
    d.check().expect("sound");
    assert!(s.execute("layout.pages.move", &json!({"from": 5, "to": 0})).is_err());
    // A spread that doesn't shuffle holds at most 10 pages: a page from outside can't join one
    // that is full, and nothing changes; one of its own pages moves within it.
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 12})).unwrap();
    s.edit(|d, _| {
        for k in 0..8 {
            d.page_to_spread(3 + k, 1)?;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(s.doc().unwrap().doc.spreads[1].pages.len(), 10);
    let before = page_ids(&s);
    assert!(s.execute("layout.pages.move", &json!({"from": 11, "to": 5})).is_err());
    assert_eq!(page_ids(&s), before);
    run(&mut s, "layout.pages.move", json!({"from": 3, "to": 5}));
    assert_eq!(s.doc().unwrap().doc.spreads[1].pages.len(), 10);
    assert_eq!(page_ids(&s)[5], before[3]);
}

/// A locked object, or one on a locked layer, is only moved, never mirrored.
#[test]
fn locked_art_is_moved_not_mirrored() {
    for layer in [false, true] {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 3})).unwrap();
        let w = s.doc().unwrap().doc.settings.page_width;
        let o = add(&mut s, 2, [w - 200.0, 100.0, w + 100.0, 300.0], Kind::Art, true);
        s.edit(|d, _| {
            if layer {
                d.layers.iter_mut().for_each(|l| l.locked = true);
            } else if let Some(it) = d.item_mut(o.id) {
                it.locked = true;
            }
            Ok(())
        })
        .unwrap();
        run(&mut s, "layout.pages.insert", json!({"after": 0, "sideChange": "outerEdge"}));
        let (page, side, _, x0, x1, mirrored) = place(&s.doc().unwrap().doc, o.id);
        assert_eq!((page, side, mirrored), (o.page, PageSide::Left, false), "layer locked: {layer}");
        assert!((x0 + 100.0).abs() < 1e-6 && (x1 - 200.0).abs() < 1e-6, "{x0}..{x1}");
    }
}

/// A moved picture's custom wrap path follows the unflipped picture, so its offsets and sides
/// stay as they are too; a mirrored shape's path is mirrored with it and its offsets swap.
#[test]
fn a_custom_wrap_path_and_its_offsets_agree() {
    use designcraft_doc::{WrapMode, WrapSide};
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 3})).unwrap();
    let w = s.doc().unwrap().doc.settings.page_width;
    let pic = add(&mut s, 2, [w - 200.0, 100.0, w + 100.0, 300.0], Kind::Picture, true);
    let art = add(&mut s, 2, [w - 200.0, 400.0, w + 100.0, 600.0], Kind::Art, true);
    s.edit(|d, _| {
        for id in [pic.id, art.id] {
            let it = d.item_mut(id).unwrap();
            it.wrap.mode = WrapMode::BoundingBox;
            it.wrap.offsets = [1.0, 2.0, 3.0, 4.0];
            it.wrap.side = WrapSide::LeftSide;
            it.wrap.path = Some(triangle(Rect::new(0.0, 0.0, 50.0, 50.0)));
        }
        Ok(())
    })
    .unwrap();
    let wrap = |s: &Session, id: ItemId| s.doc().unwrap().doc.item(id).unwrap().wrap.clone();
    let before = wrap(&s, pic.id);
    run(&mut s, "layout.pages.insert", json!({"after": 0, "sideChange": "outerEdge"}));
    assert_eq!(wrap(&s, pic.id), before, "the moved picture's wrap stays");
    let a = wrap(&s, art.id);
    assert_eq!((a.offsets, a.side, a.path.is_some()), ([1.0, 4.0, 3.0, 2.0], WrapSide::RightSide, true));
    check(&s, &[pic, art], "after an insert");
}

/// Pages after a spread that doesn't shuffle stay after it when an insert shifts the pages in
/// front of it by one (the earlier engine paired the page before it with the page after it and
/// put that pair in front of it).
#[test]
fn pages_never_jump_a_spread_that_does_not_shuffle() {
    let mut s = review_fixture("keep");
    let before = page_ids(&s);
    let r = s.execute("layout.pages.insert", &json!({"after": 0, "count": 1})).unwrap();
    let mut want = before.clone();
    let new = page_ids(&s).into_iter().find(|p| !before.contains(p)).expect("a new page");
    want.insert(1, new);
    assert_eq!(page_ids(&s), want, "{r}");
    let d = &s.doc().unwrap().doc;
    assert!(d.spreads.iter().all(|sp| sp.pages.len() <= 2));
    d.check().expect("sound");
}

/// An object across a page's spine edge with its centre on the page is judged by the page's
/// side alone, lone page or not: it stays across the spine edge however the page comes to
/// stand alone or beside another, and comes back to its place when the page does.
#[test]
fn a_spine_object_on_a_page_that_stands_alone_stays_across_the_spine() {
    for (rtl, pages) in [(false, 5), (true, 4)] {
        for ops in [
            vec![json!({"cmd": "layout.pages.insert", "after": 0}), json!({"cmd": "layout.pages.delete", "pages": [1]})],
            vec![json!({"cmd": "layout.pages.insert", "after": 0}), json!({"cmd": "layout.pages.insert", "after": 0})],
        ] {
            let mut s = Session::new();
            s.execute("file.new", &json!({"pages": pages})).unwrap();
            if rtl {
                run(&mut s, "layout.documentSetup", json!({"binding": "rightToLeft"}));
            }
            let last = pages - 1;
            let w = s.doc().unwrap().doc.settings.page_width;
            // The last page sits in a pair; its spine edge is the one against the facing page.
            let spine_left = s.doc().unwrap().doc.page(last).unwrap().side == PageSide::Right;
            let x = if spine_left { [-40.0, 200.0] } else { [w - 200.0, w + 40.0] };
            let o = add(&mut s, last, [x[0], 500.0, x[1], 600.0], Kind::Picture, true);
            for op in &ops {
                let mut p = op.clone();
                let cmd = p["cmd"].as_str().unwrap().to_string();
                p.as_object_mut().unwrap().remove("cmd");
                p["sideChange"] = json!("outerEdge");
                run(&mut s, &cmd, p);
                let (page, side, w, x0, x1, _) = place(&s.doc().unwrap().doc, o.id);
                assert_eq!(page, o.page, "rtl {rtl} {ops:?}: left its page");
                // Across the spine edge of the page's side now: a right page's left edge.
                let spine = if side == PageSide::Right { [-40.0, 200.0] } else { [w - 200.0, w + 40.0] };
                assert_eq!([x0.round(), x1.round()], spine, "rtl {rtl} {ops:?}: {side:?} page");
            }
        }
    }
}

/// A lone page that gains a page beside it without changing side keeps its pasteboard art: art
/// past the edge the new page comes against goes past the page's other edge, so deleting the
/// new page leaves it in place.
#[test]
fn a_lone_page_that_gains_a_neighbour_keeps_its_pasteboard_art() {
    for rtl in [false, true] {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 4})).unwrap();
        if rtl {
            run(&mut s, "layout.documentSetup", json!({"binding": "rightToLeft"}));
        }
        let w = s.doc().unwrap().doc.settings.page_width;
        // [1] [2 3] [4]: the art's centre is on the pasteboard past page 4's spine edge, where
        // page 5 will stand.
        let side = s.doc().unwrap().doc.page(3).unwrap().side;
        let x = if side == PageSide::Left { [w - 100.0, w + 300.0] } else { [-300.0, 100.0] };
        let o = add(&mut s, 3, [x[0], 100.0, x[1], 200.0], Kind::Art, true);
        let r = s.execute("layout.pages.insert", &json!({"sideChange": "outerEdge"})).unwrap();
        assert!(r.get("changedPage").is_none(), "{r}");
        let (page, now, _, x0, x1, mirrored) = place(&s.doc().unwrap().doc, o.id);
        assert_eq!((page, now), (o.page, side), "rtl {rtl}");
        // Past the page's outer edge now, mirrored.
        let outer = if side == PageSide::Left { [-300.0, 100.0] } else { [w - 100.0, w + 300.0] };
        assert_eq!(([x0.round(), x1.round()], mirrored), (outer, true), "rtl {rtl}");
        run(&mut s, "layout.pages.delete", json!({"pages": [4], "sideChange": "outerEdge"}));
        assert_eq!(place(&s.doc().unwrap().doc, o.id).0, o.page, "rtl {rtl}: deleted with page 5");
    }
}

/// A page moved between two pages of a spread that doesn't shuffle has no free edge: its
/// pasteboard objects cannot stay with it, and the command lists them.
#[test]
fn objects_that_cannot_stay_with_their_page_are_reported() {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 5})).unwrap();
    // [1] [2 3 5] [4]: spread 1 doesn't shuffle.
    s.edit(|d, _| {
        d.page_to_spread(4, 1)?;
        Ok(())
    })
    .unwrap();
    let w = s.doc().unwrap().doc.settings.page_width;
    let on_page = add(&mut s, 0, [100.0, 100.0, 200.0, 200.0], Kind::Art, false);
    let off = add(&mut s, 0, [w + 40.0, 100.0, w + 90.0, 200.0], Kind::Art, true);
    let r = s.execute("layout.pages.move", &json!({"from": 0, "to": 1, "sideChange": "outerEdge"})).unwrap();
    assert_eq!(r, json!({"changedPage": [off.id.0]}));
    assert_eq!(place(&s.doc().unwrap().doc, on_page.id).0, on_page.page);
    assert_ne!(place(&s.doc().unwrap().doc, off.id).0, off.page);
    // keepOffset never reports.
    s.execute("edit.undo", &json!({})).unwrap();
    let r = s.execute("layout.pages.move", &json!({"from": 0, "to": 1})).unwrap();
    assert_eq!(r, Value::Null);
}

/// A small fixed-seed random number generator (a linear congruential one).
struct Rng(u64);

impl Rng {
    fn n(&mut self, k: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % k.max(1)
    }
}

/// The page each object belongs to, by id.
fn owners(s: &Session) -> std::collections::BTreeMap<ItemId, PageId> {
    let d = &s.doc().unwrap().doc;
    d.spreads.iter().flat_map(|sp| sp.items.iter().map(|it| (it.id, place(d, it.id).0))).collect()
}

/// Random sessions of page commands with `sideChange: "outerEdge"` on documents with objects
/// past every kind of edge, some locked, some with a spread that doesn't shuffle: no object
/// changes page unless the command lists it in `changedPage` (only a page moved into such a
/// spread), the document stays sound, and undo and redo are exact.
#[test]
fn random_page_sessions_keep_every_object_with_its_page() {
    let mut faults = vec![];
    let mut reported = 0;
    for seed in 0..400u64 {
        let mut r = Rng(seed * 7919 + 13);
        let mut s = Session::new();
        let pages = 1 + r.n(9);
        s.execute("file.new", &json!({"pages": pages})).unwrap();
        if r.n(2) == 1 {
            run(&mut s, "layout.documentSetup", json!({"binding": "rightToLeft"}));
        }
        if r.n(3) == 0 && pages >= 4 {
            let sp = r.n(2) as usize + 1;
            let three = r.n(2) == 1;
            let shuffle = r.n(3) == 0;
            s.edit(|d, _| {
                if three && d.spreads.len() > sp + 1 {
                    let last = d.page_count() - 1;
                    d.page_to_spread(last, sp)?;
                }
                if let Some(x) = d.spreads.get_mut(sp) {
                    Arc::make_mut(x).allow_shuffle = three && shuffle;
                }
                Ok(())
            })
            .unwrap();
        }
        let w = s.doc().unwrap().doc.settings.page_width;
        let n = s.doc().unwrap().doc.page_count();
        for _ in 0..7 {
            let abs = r.n(n as u64) as usize;
            let x = match r.n(7) {
                0 => [-300.0, 100.0],
                1 => [-60.0, 200.0],
                2 => [w - 100.0, w + 300.0],
                3 => [w - 200.0, w + 40.0],
                4 => [-20.0, w + 20.0],
                5 => [-200.0, -50.0],
                _ => [w + 30.0, w + 120.0],
            };
            let kind = [Kind::Art, Kind::Picture, Kind::Text, Kind::ArtGroup, Kind::PictureGroup][r.n(5) as usize];
            let y = 50.0 + r.n(600) as f64;
            add(&mut s, abs, [x[0], y, x[1], y + 40.0], kind, true);
        }
        if r.n(4) == 0 {
            s.edit(|d, _| {
                for sp in &mut d.spreads {
                    for it in &mut Arc::make_mut(sp).items {
                        if it.id.0 % 3 == 0 {
                            Arc::make_mut(it).locked = true;
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
        }
        let start = serde_json::to_value(&s.doc().unwrap().doc).unwrap();
        let mut states = vec![];
        for step in 0..14 {
            let n = s.doc().unwrap().doc.page_count() as u64;
            let (c, mut p) = match r.n(8) {
                0 | 1 => ("layout.pages.insert", json!({"after": r.n(n + 1), "count": 1 + r.n(3)})),
                2 | 3 => {
                    let mut v = vec![r.n(n)];
                    if r.n(2) == 1 {
                        v.push(r.n(n));
                    }
                    ("layout.pages.delete", json!({"pages": v}))
                }
                4 | 5 => ("layout.pages.move", json!({"from": r.n(n + 1), "to": r.n(n + 1)})),
                6 => ("layout.section", json!({"page": 1 + r.n(n), "startNumber": 1 + r.n(4)})),
                _ if r.n(2) == 0 => ("layout.documentSetup", json!({"startPage": 1 + r.n(3)})),
                _ => ("layout.documentSetup", json!({"binding": if r.n(2) == 0 { "rightToLeft" } else { "leftToRight" }})),
            };
            p["sideChange"] = json!("outerEdge");
            let before = owners(&s);
            let Ok(res) = s.execute(c, &p) else { continue };
            if let Err(e) = s.doc().unwrap().doc.check() {
                faults.push(format!("seed {seed} step {step} {c} {p}: unsound {e}"));
            }
            let listed: Vec<u64> =
                res.get("changedPage").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
            reported += listed.len();
            let now = owners(&s);
            let moved: Vec<u64> = before.iter().filter(|(id, pg)| now.get(id).is_some_and(|x| x != *pg)).map(|(id, _)| id.0).collect();
            if moved != listed {
                faults.push(format!("seed {seed} step {step} {c} {p}: changed page {moved:?}, listed {listed:?}"));
            }
            if !listed.is_empty() && c != "layout.pages.move" {
                faults.push(format!("seed {seed} step {step} {c} {p}: {c} listed {listed:?}"));
            }
            states.push(serde_json::to_value(&s.doc().unwrap().doc).unwrap());
        }
        let strip = |mut v: Value| {
            v["nextId"] = json!(0);
            v
        };
        for _ in 0..states.len() {
            s.execute("edit.undo", &json!({})).unwrap();
        }
        if strip(serde_json::to_value(&s.doc().unwrap().doc).unwrap()) != strip(start) {
            faults.push(format!("seed {seed}: undo not exact"));
        }
        for (k, want) in states.into_iter().enumerate() {
            s.execute("edit.redo", &json!({})).unwrap();
            if strip(serde_json::to_value(&s.doc().unwrap().doc).unwrap()) != strip(want) {
                faults.push(format!("seed {seed}: redo {k} differs"));
                break;
            }
        }
    }
    assert!(faults.is_empty(), "{} faults:\n{}", faults.len(), faults.join("\n"));
    // The seeds reach the case that cannot keep its objects (a page moved between two pages of a
    // spread that doesn't shuffle): listed, not silent.
    assert!(reported > 0, "no seed moved a page into a spread that doesn't shuffle");
}

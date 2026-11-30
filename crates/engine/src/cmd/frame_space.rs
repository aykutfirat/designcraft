//! How full each frame is: per text frame on the document's pages, its box, the height its text
//! takes and the white left below its last line, whether its story runs on (threaded) or is
//! overset, and the table rows it holds and keeps together. And Auto-Size on demand: opening a
//! file leaves frames at the sizes it gives them (see [`crate::autosize`]), so a tool that wants
//! the file's own Auto-Size settings applied runs `object.applyAutoSize` and reads the result.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use designcraft_color::{BlendMode, Color};
use designcraft_compose::{ComposedStory, FrameText};
use designcraft_doc::{AutoSize, Document, Effects, Fill, Item, ItemId, Shape, SpreadRef, StoryId};
use designcraft_geom::{Affine, Point, Rect};
use serde_json::{Value, json};

use super::{CommandSpec, bad, cmd, has_doc, ids_param};
use crate::{Result, Session};

/// Pages, ids or source ids one call may name.
const MAX_NAMES: usize = 100_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "layout.frames", "Frame Space", [], None,
            "{pages?: [0-based page], ids?: [frame id], sourceIds?: [IDML Self], all?: false (also graphic frames, shapes and groups: box, fill: {swatch, tint, matchesBehind: true when the fill is the colour of what is painted directly behind the box (the paper, or a plain opaque rectangle covering it), false when not, null when that cannot be told} | null, and for a placed picture picture: {bounds, frame: [w, h], bare: [top, left, bottom, right] | null, covers, coverScale | null, clipped, pageBox}, in the frame's own inner space from its inner box's top-left: bounds is the picture's bounding box; bare, covers and coverScale are measured on the picture's own shape (a turned picture is a parallelogram, not its bounding box) against the frame's outline (the convex hull of its path, so an ellipse frame is covered when the picture covers the ellipse, not its box; rounded corners count as square): bare is the deepest bare gap in from each side (0: that side is covered; a row or column the picture crosses only outside the frame counts as wholly bare; a curved outline is measured pushed out by 0.002 pt, so the measure errs towards bare), covers that nothing of the outline is bare, coverScale the uniform factor at which the picture would just cover it (moved as needed); clipped: a clipping path cuts the picture further, which these do not count; null when the picture has no size)} → {frames: [{id, sourceId?, kind, page, box, story?, storySourceId?, area, columns: [{rect, foot, bottom, inkBottom, free}], lines, empty, lastColumn, contentHeight, contentBottom, inkBottom, pageInkBottom, freeHeight, clearHeight, upright, overset, storyOverset, textEndsHere, threadIndex, threadLength, prev, next, prevSourceId?, nextSourceId?, autoSize, tables: [{table, sourceId?, rect, rows: [row], repeated: [row], first, last, keptTogether: [[first, end]], keepBroken}]}], pages: [{page, size: [w, h], textFrames, emptyFrames: [frame id], maxFree: {frame, sourceId?, freeHeight, clearHeight} | null, totalFree, textBottom}]}; page is the 0-based document page, positions are points from that page's top-left corner; every frame on the pages is measured whatever the call names, so the numbers don't depend on how a frame is named. box is the frame's outer box, area its text area (after insets), columns its text columns: foot (cut at the page's top and bottom: white off the page is no white), bottom of the text set in each, inkBottom of what prints, and the white below the ink (free); lines the lines it holds; empty: it shows nothing (no printing character, table, note or object); lastColumn the column holding its last line with ink; contentHeight the height from the area's top to the bottom of the text in that column (lines, tables, footnotes and anchored objects, empty paragraphs included), contentBottom that bottom on the page, inkBottom the bottom of its last line with ink (or table, note, object), pageInkBottom the lowest ink in page space whatever the frame's turn; freeHeight the white from inkBottom to the column's foot (the whole column when the frame shows nothing); clearHeight that white down to the top of another text frame that shows something or a placed picture that starts in it across the column (stacked frames don't count each other's text as white; shapes and lines don't cut it); upright is false for a rotated or skewed frame, whose heights are then measured in the frame's own space; overset: the story's text runs out past this frame (its last); textEndsHere: the story's last line is in this frame; prev/next the frames before and after it in its thread; autoSize the frame's Auto-Size setting (off, heightOnly, widthOnly, heightAndWidth, heightAndWidthProportionally); a table entry is the part of a table this frame shows: its body and header rows, the header rows printed again (repeated), the row runs kept together by row spans and Keep with Next Row, and keepBroken when a run kept together was parted at this part's foot. Frames on parent pages are not listed (they print with each page's text); hidden objects and those on hidden layers are left out. pages (those holding a frame named) sums each page's upright text frames by clearHeight: maxFree (the frame with the most) and totalFree, leaving out frames that show nothing and are not threaded (emptyFrames lists every frame that shows nothing); textBottom is the lowest ink of the page's text frames (pageInkBottom)",
            has_doc, frames),
        cmd!(
            "object.applyAutoSize",
            "Apply Auto-Size",
            [],
            None,
            "{ids?: [frame id], sourceIds?: [IDML Self], pages?: [0-based page] (default: every text frame with Auto-Size on)} → {resized: [{id, sourceId?, page, from, to}], frames: [layout.frames entries of the frames asked for]}; fits each named frame whose Text Frame Options › Auto-Size is on to its text, as its setting and reference point say (an unthreaded frame or a thread's last), as a text edit would; boxes are page space; a frame with Auto-Size off is reported, not resized (object.textFrameOptions sets it)",
            has_doc,
            apply_auto_size
        ),
    ]
}

/// Where a frame sits: its transform from inner space to page space, its page, its box on the page
/// and the page's height (none off the pages).
struct Placed {
    xf: Affine,
    page: Option<usize>,
    box_: Rect,
    page_h: Option<f64>,
}

fn placed(d: &Document, id: ItemId) -> Option<Placed> {
    let loc = d.find(id)?;
    let it = d.item(id)?;
    let outer = d.parent_xf(&loc);
    let to_spread = outer * d.text_xf(it);
    let spread_box = outer.transform_rect_bbox(it.bounds());
    let SpreadRef::Doc(si) = loc.spread else { return None };
    let sp = d.spreads.get(si)?;
    let Some(pi) = sp.page_at_x(spread_box.center().x) else { return Some(Placed { xf: to_spread, page: None, box_: spread_box, page_h: None }) };
    let origin = sp.pages.get(pi)?.bounds();
    let shift = Affine::translate((-origin.x0, -origin.y0));
    Some(Placed {
        xf: shift * to_spread,
        page: Some(d.first_page_of_spread(si) + pi),
        box_: shift.transform_rect_bbox(spread_box),
        page_h: Some(origin.height()),
    })
}

fn round(v: f64) -> f64 {
    // `+ 0.0` turns a negative zero into zero.
    (v * 1000.0).round() / 1000.0 + 0.0
}

/// A character that prints something: not white space, a control or a marker that holds a place
/// (breaks, the anchors of tables and objects, index and cross-reference marks).
fn prints(c: char) -> bool {
    !(c.is_whitespace()
        || c.is_control()
        || matches!(c, '\u{200B}' | '\u{FEFF}' | '\u{E002}'..='\u{E006}' | '\u{E009}' | '\u{E00B}'..='\u{E00E}' | '\u{E010}'..='\u{E012}'))
}

/// Whether frame `ft` shows nothing: no line with a printing character, no table, note or object.
fn shows_nothing(ft: Option<&FrameText>, text: &str) -> bool {
    ft.is_none_or(|f| {
        f.tables.is_empty()
            && f.notes.is_empty()
            && f.objects.is_empty()
            && !f.lines.iter().any(|l| text.get(l.range.clone()).is_some_and(|t| t.chars().any(prints)))
    })
}

fn r4(r: Rect) -> [f64; 4] {
    [round(r.x0), round(r.y0), round(r.x1), round(r.y1)]
}

/// A transform without rotation or skew (scale and move only, positive scales).
fn upright(xf: &Affine) -> bool {
    let [a, b, c, dd, _, _] = xf.as_coeffs();
    b.abs() < 1e-9 && c.abs() < 1e-9 && a > 0.0 && dd > 0.0
}

/// The objects on the document's pages, in stacking order (groups before their children).
fn page_items(d: &Document) -> Vec<Arc<Item>> {
    fn walk(items: &[Arc<Item>], visible: &dyn Fn(&Item) -> bool, out: &mut Vec<Arc<Item>>) {
        for it in items {
            if !visible(it) {
                continue;
            }
            out.push(it.clone());
            walk(it.children(), visible, out);
        }
    }
    let visible = |it: &Item| !it.hidden && d.layer(it.layer).is_none_or(|l| l.visible);
    let mut out = Vec::new();
    for sp in &d.spreads {
        walk(&sp.items, &visible, &mut out);
    }
    out
}

fn auto_size_name(a: AutoSize) -> &'static str {
    match a {
        AutoSize::Off => "off",
        AutoSize::HeightOnly => "heightOnly",
        AutoSize::WidthOnly => "widthOnly",
        AutoSize::HeightAndWidth => "heightAndWidth",
        AutoSize::HeightAndWidthProportionally => "heightAndWidthProportionally",
    }
}

/// Bottom of what is set in column `col` of `ft` (frame inner space): lines (a table's line by its
/// part's box), footnotes and anchored objects; and the bottom of what of it prints (ink: lines
/// with a printing character, tables, notes, objects; not the empty paragraphs below them).
fn column_bottom(ft: &FrameText, col: u32, text: &str) -> (Option<f64>, Option<f64>) {
    let (mut bottom, mut ink): (Option<f64>, Option<f64>) = (None, None);
    let mut low = |y: f64, inked: bool| {
        if y.is_finite() {
            bottom = Some(bottom.map_or(y, |b: f64| b.max(y)));
            if inked {
                ink = Some(ink.map_or(y, |b: f64| b.max(y)));
            }
        }
    };
    for (li, l) in ft.lines.iter().enumerate() {
        if l.column != col {
            continue;
        }
        match ft.tables.iter().find(|t| t.line == li) {
            Some(t) => low(t.rect.y1, true),
            None => low(l.baseline + l.descent, text.get(l.range.clone()).is_some_and(|t| t.chars().any(prints))),
        }
    }
    for n in ft.notes.iter().filter(|n| n.column == col) {
        low(n.rect.y1, true);
    }
    for o in &ft.objects {
        if ft.lines.get(o.line).is_some_and(|l| l.column == col) {
            low(o.origin.y + o.size.1, true);
        }
    }
    (bottom, ink)
}

/// One text frame's entry.
fn text_entry(d: &Document, it: &Item, sid: StoryId, cs: &ComposedStory, at: &Placed) -> Value {
    let story = d.story(sid);
    let ft = cs.frame(it.id);
    let empty_tables: Vec<designcraft_compose::table::TableFrag> = Vec::new();
    let tf = it.text_frame();
    let up = upright(&at.xf);
    // Page space for an upright frame; its own space otherwise.
    let pt = |x: f64, y: f64| if up { at.xf * Point::new(x, y) } else { Point::new(x, y) };
    let rect = |r: Rect| if up { at.xf.transform_rect_bbox(r) } else { r };
    let area = designcraft_compose::frame_specs(d, sid).into_iter().find(|s| s.id == it.id).map(|s| s.area);
    let cols: Vec<Rect> = match ft {
        Some(f) if !f.columns.is_empty() => f.columns.clone(),
        _ => area.into_iter().collect(),
    };
    let lines = ft.map_or(0, |f| f.lines.len());
    let text = story.map_or("", |s| s.text.as_str());
    // The column holding the last line with ink (the last line when none has ink).
    let last_col = ft
        .and_then(|f| {
            let inked = f
                .lines
                .iter()
                .enumerate()
                .rev()
                .find(|(li, l)| f.tables.iter().any(|t| t.line == *li) || text.get(l.range.clone()).is_some_and(|t| t.chars().any(prints)));
            inked.map(|(_, l)| l).or(f.lines.last())
        })
        .map_or(0, |l| l.column);
    let mut col_out = Vec::new();
    let (mut free, mut content_h, mut content_bottom, mut ink_bottom, mut page_ink) = (None, 0.0, None, None, None);
    for (ci, c) in cols.iter().enumerate() {
        let ci = u32::try_from(ci).unwrap_or(u32::MAX);
        let (bottom, ink) = ft.map_or((None, None), |f| column_bottom(f, ci, text));
        let (top_pg, foot_raw) = (pt(c.x0, c.y0).y, pt(c.x0, c.y1).y);
        // White off the page is no white: an upright column is cut at the page's top and bottom.
        let (top_cut, foot_pg) = match at.page_h {
            Some(h) if up => (top_pg.clamp(0.0, h), foot_raw.clamp(0.0, h)),
            _ => (top_pg, foot_raw),
        };
        let within = |y: f64| y.clamp(top_pg.min(foot_raw), foot_raw.max(top_pg));
        let bottom_pg = bottom.map(|b| within(pt(c.x0, b).y));
        let ink_pg = ink.map(|b| within(pt(c.x0, b).y));
        let col_free = (foot_pg - ink_pg.map_or(top_cut, |b| b.max(top_cut))).max(0.0);
        col_out.push(json!({"rect": r4(rect(*c)), "foot": round(foot_pg), "bottom": bottom_pg.map(round), "inkBottom": ink_pg.map(round), "free": round(col_free)}));
        // The lowest ink on the page, whatever the frame's turn: the inked part's box in page space.
        if let Some(b) = ink {
            let y = at.xf.transform_rect_bbox(Rect::new(c.x0, c.y0, c.x1, b.max(c.y0))).y1;
            page_ink = Some(page_ink.map_or(y, |p: f64| p.max(y)));
        }
        if ci == last_col {
            free = Some(col_free);
            content_h = bottom_pg.map_or(0.0, |b| (b - top_pg).max(0.0));
            content_bottom = bottom_pg;
            ink_bottom = ink_pg;
        }
    }
    let frames = story.map(|s| s.frames.as_slice()).unwrap_or_default();
    let idx = frames.iter().position(|f| *f == it.id);
    let neighbour = |i: Option<usize>| i.and_then(|i| frames.get(i)).copied();
    let prev = neighbour(idx.and_then(|i| i.checked_sub(1)));
    let next = neighbour(idx.map(|i| i + 1));
    let src = |id: Option<ItemId>| id.and_then(|i| d.item(i)).map(|i| i.source_id.as_str()).filter(|s| !s.is_empty());
    let is_last = idx.is_some_and(|i| i + 1 == frames.len());
    let story_overset = cs.overset_at.is_some();
    let text_ends_here = !story_overset && cs.frames.iter().rev().find(|f| !f.lines.is_empty()).is_some_and(|f| f.frame == it.id);
    let tables: Vec<Value> = ft
        .map_or(&empty_tables, |f| &f.tables)
        .iter()
        .map(|t| {
            let table = story.and_then(|s| s.tables.get(&t.table));
            let rows: BTreeSet<usize> = t.cells.iter().filter(|c| !c.repeated).map(|c| c.row).collect();
            let repeated: BTreeSet<usize> = t.cells.iter().filter(|c| c.repeated).map(|c| c.row).collect();
            let groups = table.map(|t| designcraft_compose::table::kept_row_groups(t)).unwrap_or_default();
            let kept: Vec<[usize; 2]> = groups.iter().filter(|(a, e)| (*a..*e).any(|r| rows.contains(&r))).map(|(a, e)| [*a, *e]).collect();
            let broken = !t.last && rows.last().is_some_and(|&r| groups.iter().any(|(a, e)| r >= *a && r + 1 < *e));
            let mut v = json!({"table": t.table, "rect": r4(rect(t.rect)), "rows": rows, "repeated": repeated,
                "first": t.first, "last": t.last, "keptTogether": kept, "keepBroken": broken});
            if let Some(s) = table.map(|t| t.source_id.as_str()).filter(|s| !s.is_empty()) {
                v["sourceId"] = json!(s);
            }
            v
        })
        .collect();
    let mut v = json!({
        "id": it.id.0, "kind": "text", "page": at.page, "box": r4(at.box_), "story": sid.0,
        "area": area.map(|a| r4(rect(a))), "columns": col_out, "lines": lines,
        "contentHeight": round(content_h), "contentBottom": content_bottom.map(round), "inkBottom": ink_bottom.map(round),
        "pageInkBottom": page_ink.map(round), "freeHeight": free.map(round),
        "lastColumn": last_col, "empty": shows_nothing(ft, text),
        "upright": up, "overset": story_overset && is_last, "storyOverset": story_overset, "textEndsHere": text_ends_here,
        "threadIndex": idx, "threadLength": frames.len(), "prev": prev.map(|i| i.0), "next": next.map(|i| i.0),
        "autoSize": tf.map_or("off", |t| auto_size_name(t.options.auto_size)), "tables": tables,
    });
    if !it.source_id.is_empty() {
        v["sourceId"] = json!(it.source_id);
    }
    if let Some(s) = story.map(|s| s.source_id.as_str()).filter(|s| !s.is_empty()) {
        v["storySourceId"] = json!(s);
    }
    if let Some(s) = src(prev) {
        v["prevSourceId"] = json!(s);
    }
    if let Some(s) = src(next) {
        v["nextSourceId"] = json!(s);
    }
    v
}

fn other_entry(d: &Document, it: &Item, at: &Placed) -> Value {
    let kind = if it.is_group() {
        "group"
    } else if it.graphic().is_some() {
        "graphic"
    } else {
        "shape"
    };
    let mut v = json!({"id": it.id.0, "kind": kind, "page": at.page, "box": r4(at.box_), "fill": fill_json(d, it)});
    if !it.source_id.is_empty() {
        v["sourceId"] = json!(it.source_id);
    }
    if let Some(g) = it.graphic() {
        v["picture"] = picture_json(g, it, at);
    }
    v
}

/// A frame's own fill: its swatch, tint (percent) and whether it is the colour of what is painted
/// directly behind it (`matchesBehind`: null when that cannot be told), or null for None.
fn fill_json(d: &Document, it: &Item) -> Value {
    if it.is_group() || it.fill.is_none() {
        return Value::Null;
    }
    json!({"swatch": it.fill.swatch, "tint": round(f64::from(it.fill.tint) * 100.0), "matchesBehind": fill_matches_behind(d, it)})
}

/// The one colour fill `f` paints, if it paints one (not None, not a gradient).
fn solid(d: &Document, f: &Fill) -> Option<Color> {
    if f.is_none() || designcraft_color::swatch::resolve_gradient(&d.swatches, &f.swatch).is_some() {
        return None;
    }
    d.resolve_color(&f.swatch, f.tint)
}

/// Whether top-level frame `it`'s fill paints the colour of what is drawn directly behind its box:
/// the paper when nothing painted before it (its own layer and those below, parent items first,
/// as pages are drawn) reaches into its box, or a plain opaque upright rectangle that covers its
/// box whole. None when that cannot be told: a frame in a group, a gradient or blended fill, or
/// anything else behind it (a picture, text, another shape, a part cover).
fn fill_matches_behind(d: &Document, it: &Item) -> Option<bool> {
    if it.blend != BlendMode::default() {
        return None;
    }
    let own = solid(d, &it.fill)?;
    let SpreadRef::Doc(si) = d.find(it.id)?.spread else { return None };
    let sp = d.spreads.get(si)?;
    let pos = sp.items.iter().position(|x| x.id == it.id)?;
    let frame = it.xf.transform_rect_bbox(it.inner_bounds());
    let pi = sp.page_at_x(frame.center().x)?;
    let page = sp.pages.get(pi)?;
    // What may paint before the frame: (layer rank, order, item, its move onto this page).
    let mut behind: Vec<(usize, usize, &Item, f64)> = Vec::new();
    if page.show_parent_items {
        for (n, (ppi, ppage)) in d.shown_parent_pages(SpreadRef::Doc(si), pi).into_iter().enumerate() {
            let Some(parent) = d.parents.get(ppi) else { continue };
            let Some(ppg) = parent.pages.get(ppage) else { continue };
            for (k, x) in parent.items.iter().enumerate() {
                let elsewhere = parent.pages.len() > 1 && parent.page_at_x(x.bounds().center().x) != Some(ppage);
                if !page.overridden.contains(&x.id) && !elsewhere {
                    behind.push((d.layer_rank(x.layer), n * 1_000_000 + k, x, page.x - ppg.x));
                }
            }
        }
    }
    const OWN: usize = 1_000_000_000;
    for (k, x) in sp.items.iter().enumerate().take(pos) {
        behind.push((d.layer_rank(x.layer), OWN + k, x, 0.0));
    }
    let me = (d.layer_rank(it.layer), OWN + pos);
    behind.retain(|(r, o, x, _)| (*r, *o) < me && !x.hidden && d.layer(x.layer).is_some_and(|l| l.visible));
    behind.sort_by_key(|(r, o, _, _)| (*r, *o));
    let reach = |x: &Item, dx: f64| (Affine::translate((dx, 0.0)) * x.xf).transform_rect_bbox(x.inner_bounds());
    let top = behind.iter().rev().find(|(_, _, x, dx)| {
        let i = reach(x, *dx).inflate(x.stroke.extent(), x.stroke.extent()).intersect(frame);
        i.width() > 1e-6 && i.height() > 1e-6
    });
    let Some(&(_, _, x, dx)) = top else {
        return Some(d.resolve_color(designcraft_color::swatch::PAPER, 1.0).is_some_and(|p| same_colour(&own, &p)));
    };
    let plain = x.shape == Shape::Rectangle
        && !x.is_group()
        && x.graphic().is_none()
        && x.text_frame().is_none()
        && x.stroke.is_none()
        && x.corners.is_none()
        && x.opacity >= 1.0
        && x.blend == BlendMode::default()
        && x.effects == Effects::default()
        && upright(&x.xf);
    let c = reach(x, dx);
    let eps = 1e-6;
    if !plain || c.x0 > frame.x0 + eps || c.y0 > frame.y0 + eps || c.x1 < frame.x1 - eps || c.y1 < frame.y1 - eps {
        return None;
    }
    Some(same_colour(&own, &solid(d, &x.fill)?))
}

/// Two colours that show alike (within one step of 255 per channel).
fn same_colour(a: &Color, b: &Color) -> bool {
    a.to_rgb().iter().zip(b.to_rgb()).all(|(p, q)| (p - q).abs() <= 1.0 / 255.0)
}

/// Where a placed picture sits against its frame, in the frame's own inner space (points from the
/// inner box's top-left, whatever the frame's turn): the picture's bounding box, the frame's inner
/// size, and, measured on the picture's own shape against the frame's outline
/// ([`Graphic::cover_of`]), the deepest bare gap in from each side, whether it covers the frame,
/// and `coverScale`, the uniform factor that would make it just cover (above 1: it leaves something
/// bare; below 1: it is larger than covering needs); `clipped` when a clipping path cuts it
/// further (not counted); `pageBox` is the bounding box of the part shown, in page space.
fn picture_json(g: &designcraft_doc::Graphic, it: &Item, at: &Placed) -> Value {
    let inner = it.inner_bounds();
    let b = g.xf.transform_rect_bbox(Rect::new(0.0, 0.0, g.size.0, g.size.1));
    let rel = Rect::new(b.x0 - inner.x0, b.y0 - inner.y0, b.x1 - inner.x0, b.y1 - inner.y0);
    let (w, h) = (inner.width(), inner.height());
    let cover = g.cover_of(&it.fit_region());
    let shown = g.shown_bounds(inner).map(|r| r4(at.xf.transform_rect_bbox(r)));
    json!({
        "bounds": r4(rel),
        "frame": [round(w), round(h)],
        "bare": cover.map(|c| c.bare.map(round)),
        "covers": cover.is_some_and(|c| c.covers),
        "coverScale": cover.map(|c| (c.scale * 1e6).round() / 1e6),
        "clipped": g.clip_region().is_some(),
        "pageBox": shown,
    })
}

/// Which frames a call names: by page, engine id and IDML `Self` (any of them; none names all).
struct Filter {
    pages: Option<HashSet<usize>>,
    ids: Option<HashSet<ItemId>>,
    sources: Option<HashSet<String>>,
}

impl Filter {
    fn parse(id: &str, p: &Value) -> Result<Filter> {
        let list = |key: &str| -> Result<Option<&Vec<Value>>> {
            match p.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Array(a)) if a.len() <= MAX_NAMES => Ok(Some(a)),
                Some(Value::Array(_)) => Err(bad(id, format!("at most {MAX_NAMES} {key}"))),
                Some(v) => Err(bad(id, format!("{key} is a list, not {v}"))),
            }
        };
        let pages = list("pages")?
            .map(|a| {
                a.iter()
                    .map(|v| v.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(id, format!("a page is a 0-based number, not {v}"))))
                    .collect::<Result<HashSet<usize>>>()
            })
            .transpose()?;
        let ids = match p.get("ids") {
            None | Some(Value::Null) => None,
            Some(_) => Some(ids_param(p, "ids").ok_or_else(|| bad(id, "ids is a list of frame ids"))?.into_iter().collect()),
        };
        let sources = list("sourceIds")?
            .map(|a| {
                a.iter()
                    .map(|v| v.as_str().map(str::to_string).ok_or_else(|| bad(id, format!("a sourceId is a string, not {v}"))))
                    .collect::<Result<HashSet<String>>>()
            })
            .transpose()?;
        Ok(Filter { pages, ids, sources })
    }
    fn names_any(&self) -> bool {
        self.pages.is_some() || self.ids.is_some() || self.sources.is_some()
    }
    fn wants(&self, it: &Item, page: Option<usize>) -> bool {
        if !self.names_any() {
            return true;
        }
        self.pages.as_ref().is_some_and(|ps| page.is_some_and(|p| ps.contains(&p)))
            || self.ids.as_ref().is_some_and(|ids| ids.contains(&it.id))
            || self.sources.as_ref().is_some_and(|s| !it.source_id.is_empty() && s.contains(&it.source_id))
    }
}

/// The report for the frames `filter` names (text frames, or every object with `all`). Every frame
/// on the pages is measured first, so a frame's numbers and a page's sums don't depend on how a call
/// names them.
fn report(s: &mut Session, filter: &Filter, all: bool) -> Result<Value> {
    let st = s.doc()?;
    let doc = st.doc.clone();
    // (entry, named by the call)
    let mut entries: Vec<(Value, bool)> = Vec::new();
    for it in page_items(&doc) {
        let Some(at) = placed(&doc, it.id) else { continue };
        let wanted = filter.wants(&it, at.page);
        match it.text_frame() {
            Some(tf) => {
                if doc.story(tf.story).is_none() {
                    continue;
                }
                let cs = s.cache.get(&doc, tf.story, None);
                entries.push((text_entry(&doc, &it, tf.story, &cs, &at), wanted));
            }
            None => entries.push((other_entry(&doc, &it, &at), wanted && all)),
        }
    }
    let mut values: Vec<Value> = entries.iter().map(|(e, _)| e.clone()).collect();
    clear_heights(&mut values);
    for ((e, _), v) in entries.iter_mut().zip(values) {
        *e = v;
    }
    let mut pages = Vec::new();
    for page in 0..doc.page_count() {
        let size = doc
            .page_loc(page)
            .and_then(|(si, pi)| doc.spreads.get(si)?.pages.get(pi))
            .map(|p| p.bounds())
            .map(|b| [round(b.width()), round(b.height())]);
        let on_page = |e: &Value| e["kind"] == "text" && e["page"].as_u64() == Some(page as u64);
        if filter.names_any() && !entries.iter().any(|(e, w)| *w && on_page(e)) {
            continue;
        }
        let text: Vec<&Value> = entries.iter().map(|(e, _)| e).filter(|e| on_page(e)).collect();
        // A frame that shows nothing and has no thread is left out of the sums (a frame for
        // decoration, or one a template left empty); an empty frame of a thread is white the
        // story could fill. A turned or skewed frame's white doesn't run down the page: left out.
        let counted: Vec<&Value> = text
            .iter()
            .copied()
            .filter(|e| e["upright"] == json!(true) && (e["empty"] != json!(true) || e["threadLength"].as_u64() > Some(1)))
            .collect();
        let free = |e: &Value| e["clearHeight"].as_f64().unwrap_or(0.0);
        let max = counted.iter().copied().max_by(|a, b| free(a).total_cmp(&free(b)));
        let total: f64 = counted.iter().map(|e| free(e)).sum();
        let max = max.map(|e| {
            let mut m = json!({"frame": e["id"], "freeHeight": e["freeHeight"], "clearHeight": e["clearHeight"]});
            if let Some(s) = e.get("sourceId") {
                m["sourceId"] = s.clone();
            }
            m
        });
        let text_bottom = text.iter().filter_map(|e| e["pageInkBottom"].as_f64()).max_by(f64::total_cmp);
        let empty: Vec<&Value> = text.iter().filter(|e| e["empty"] == json!(true)).map(|e| &e["id"]).collect();
        pages.push(json!({"page": page, "size": size, "textFrames": text.len(), "emptyFrames": empty, "maxFree": max,
            "totalFree": round(total), "textBottom": text_bottom.map(round)}));
    }
    let frames: Vec<Value> = entries.into_iter().filter(|(_, w)| *w).map(|(e, _)| e).collect();
    Ok(json!({"frames": frames, "pages": pages}))
}

/// Each upright text frame's `clearHeight`: the white below its last line with ink (the top of its
/// column when it shows nothing) down to its column's foot (cut at the page's bottom) or to the top
/// of something else that prints and starts in that white across the column, whichever comes
/// first: another text frame that shows something, or a placed picture (shapes and lines, often
/// art behind the text, don't cut it). A frame turned or skewed keeps its `freeHeight`.
fn clear_heights(entries: &mut [Value]) {
    let num = |v: &Value| v.as_f64().unwrap_or(f64::NAN);
    let rect = |v: &Value| [num(&v[0]), num(&v[1]), num(&v[2]), num(&v[3])];
    let shown: Vec<(Option<u64>, [f64; 4], u64)> = entries
        .iter()
        .filter(|e| (e["kind"] == "text" && e["empty"] != json!(true)) || e["kind"] == "graphic")
        .map(|e| (e["page"].as_u64(), rect(&e["box"]), e["id"].as_u64().unwrap_or(0)))
        .collect();
    for e in entries.iter_mut().filter(|e| e["kind"] == "text") {
        let free = e["freeHeight"].clone();
        let column = e["lastColumn"].as_u64().and_then(|c| usize::try_from(c).ok()).and_then(|c| e["columns"].get(c)).cloned();
        let col = column.as_ref().map(|c| rect(&c["rect"]));
        let (Some(c), true, Some(page)) = (col, e["upright"] == json!(true), e["page"].as_u64()) else {
            e["clearHeight"] = free;
            continue;
        };
        let id = e["id"].as_u64().unwrap_or(0);
        let foot0 = column.as_ref().and_then(|c| c["foot"].as_f64()).unwrap_or(c[3]);
        let start = e["inkBottom"].as_f64().filter(|_| e["empty"] != json!(true)).unwrap_or(c[1]).max(c[1].max(0.0)).min(foot0);
        let mut foot = foot0;
        for (p, b, other) in &shown {
            if *p == Some(page) && *other != id && b[0] < c[2] - 0.5 && b[2] > c[0] + 0.5 && b[1] >= start - 0.5 && b[1] < foot {
                foot = b[1];
            }
        }
        e["clearHeight"] = json!(round((foot - start).max(0.0)));
    }
}

fn frames(s: &mut Session, p: &Value) -> Result<Value> {
    let filter = Filter::parse("layout.frames", p)?;
    let all = p.get("all").and_then(Value::as_bool).unwrap_or(false);
    report(s, &filter, all)
}

fn apply_auto_size(s: &mut Session, p: &Value) -> Result<Value> {
    const ID: &str = "object.applyAutoSize";
    let filter = Filter::parse(ID, p)?;
    let doc = s.doc()?.doc.clone();
    // Every auto-size frame on the pages that the call names, with its box before.
    let mut todo = Vec::new();
    let mut before = Vec::new();
    for it in page_items(&doc) {
        let Some(tf) = it.text_frame() else { continue };
        let Some(at) = placed(&doc, it.id) else { continue };
        if !filter.wants(&it, at.page) || tf.options.auto_size == AutoSize::Off {
            continue;
        }
        todo.push((it.id, tf.story));
        before.push((it.id, at.box_));
    }
    // Only a fit that moves something is an undo step.
    let mut probe = (*doc).clone();
    if !todo.is_empty() && crate::autosize::fit(&mut probe, todo.clone()) {
        s.edit(|d, _| {
            crate::autosize::fit(d, todo);
            Ok(())
        })?;
    }
    let after = s.doc()?.doc.clone();
    let resized: Vec<Value> = before
        .iter()
        .filter_map(|(id, from)| {
            let now = placed(&after, *id)?;
            let moved = [from.x0 - now.box_.x0, from.y0 - now.box_.y0, from.x1 - now.box_.x1, from.y1 - now.box_.y1];
            if moved.iter().all(|v| v.abs() < 0.001) {
                return None;
            }
            let mut v = json!({"id": id.0, "page": now.page, "from": r4(*from), "to": r4(now.box_)});
            if let Some(src) = after.item(*id).map(|i| i.source_id.as_str()).filter(|s| !s.is_empty()) {
                v["sourceId"] = json!(src);
            }
            Some(v)
        })
        .collect();
    let mut out = report(s, &filter, false)?;
    let frames = out.get_mut("frames").map(Value::take).unwrap_or(Value::Null);
    Ok(json!({"resized": resized, "frames": frames}))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::Session;

    fn f(v: &Value) -> f64 {
        v.as_f64().unwrap_or(f64::NAN)
    }

    fn entry<'a>(out: &'a Value, id: &Value) -> &'a Value {
        out["frames"].as_array().unwrap().iter().find(|e| e["id"] == *id).unwrap()
    }

    /// A frame with a few lines reports the white below its last line: the area's height less the
    /// text's; a frame of a thread whose text runs on says so, and an overset last frame too.
    #[test]
    fn free_height_threads_and_overset() {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 2, "facingPages": false})).unwrap();
        // 12pt type on 14.4pt leading (auto): three paragraphs, three lines.
        let a =
            s.execute("frame.create", &json!({"rect": [72, 72, 400, 372], "content": "text", "text": "One.\nTwo.\nThree.", "caret": false})).unwrap();
        let out = s.execute("layout.frames", &json!({"ids": [a["id"]]})).unwrap();
        let e = entry(&out, &a["id"]);
        assert_eq!((e["page"].clone(), e["kind"].clone(), e["lines"].clone()), (json!(0), json!("text"), json!(3)));
        assert_eq!(e["box"], json!([72.0, 72.0, 400.0, 372.0]));
        let area = e["area"].as_array().unwrap().iter().map(f).collect::<Vec<_>>();
        let (h, free, bottom) = (f(&e["contentHeight"]), f(&e["freeHeight"]), f(&e["contentBottom"]));
        assert!(h > 30.0 && h < 50.0, "three lines: {h}");
        assert!((h + free - (area[3] - area[1])).abs() < 0.01, "content and white make the area: {e}");
        assert!((bottom - (area[1] + h)).abs() < 0.01);
        assert_eq!((e["overset"].clone(), e["textEndsHere"].clone(), e["next"].clone()), (json!(false), json!(true), Value::Null));
        assert_eq!(out["pages"][0]["maxFree"]["frame"], a["id"]);
        assert_eq!(out["pages"].as_array().unwrap().len(), 1, "only the page asked about");

        // Fill it past its foot and thread it on to a frame on page 2.
        let long = "word ".repeat(600);
        s.execute("text.select", &json!({"story": a["story"], "anchor": 0, "focus": 0})).unwrap();
        s.execute("text.insert", &json!({"text": long})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let e = entry(&out, &a["id"]);
        assert_eq!((e["overset"].clone(), e["storyOverset"].clone()), (json!(true), json!(true)), "{e}");
        assert!(f(&e["freeHeight"]) < 15.0, "a full frame has less than a line of white: {e}");
        let (si, pi) = s.doc().unwrap().doc.page_loc(1).unwrap();
        let p1 = s.doc().unwrap().doc.spreads[si].pages[pi].bounds();
        let b = s
            .execute(
                "frame.create",
                &json!({"spread": si, "rect": [p1.x0 + 72.0, p1.y0 + 72.0, p1.x0 + 400.0, p1.y0 + 700.0], "content": "text", "caret": false}),
            )
            .unwrap();
        s.execute("text.thread", &json!({"from": a["id"], "to": b["id"]})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let (ea, eb) = (entry(&out, &a["id"]), entry(&out, &b["id"]));
        assert_eq!((ea["overset"].clone(), ea["next"].clone(), ea["textEndsHere"].clone()), (json!(false), b["id"].clone(), json!(false)));
        assert_eq!(
            (eb["prev"].clone(), eb["page"].clone(), eb["threadIndex"].clone(), eb["threadLength"].clone()),
            (a["id"].clone(), json!(1), json!(1), json!(2))
        );
        assert_eq!(eb["textEndsHere"], json!(true));
        assert!(f(&eb["freeHeight"]) > 50.0, "the rest of the story leaves white in the second frame: {eb}");
        assert_eq!(out["pages"].as_array().unwrap().len(), 2);
        // By page.
        let out = s.execute("layout.frames", &json!({"pages": [1]})).unwrap();
        assert_eq!(out["frames"].as_array().unwrap().len(), 1);
        assert!(s.execute("layout.frames", &json!({"pages": ["x"]})).is_err());
    }

    /// An empty frame is all white; a frame holding a table is measured to the line below it;
    /// `all` lists the other objects with their boxes.
    #[test]
    fn empty_frames_tables_and_other_objects() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let e0 = s.execute("frame.create", &json!({"rect": [72, 72, 300, 172], "content": "text", "text": "", "caret": false})).unwrap();
        let t = s.execute("frame.create", &json!({"rect": [72, 300, 500, 700], "content": "text", "text": "", "caret": false})).unwrap();
        s.execute("text.select", &json!({"story": t["story"], "anchor": 0, "focus": 0})).unwrap();
        let tid = s.execute("table.insert", &json!({"rows": 4, "cols": 2})).unwrap()["table"].clone();
        s.execute("table.setRowHeight", &json!({"story": t["story"], "table": tid, "rows": [0, 3], "height": 30, "mode": "exactly"})).unwrap();
        let g = s.execute("frame.create", &json!({"rect": [320, 72, 500, 172], "content": "graphic"})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let e = entry(&out, &e0["id"]);
        let area = e["area"].as_array().unwrap().iter().map(f).collect::<Vec<_>>();
        assert_eq!((e["lines"].clone(), e["empty"].clone()), (json!(1), json!(true)), "an empty story still sets its one empty line: {e}");
        assert!(f(&e["freeHeight"]) <= area[3] - area[1] + 0.01);
        let et = entry(&out, &t["id"]);
        let tables = et["tables"].as_array().unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(
            (tables[0]["rows"].clone(), tables[0]["first"].clone(), tables[0]["last"].clone()),
            (json!([0, 1, 2, 3]), json!(true), json!(true))
        );
        let tr = tables[0]["rect"].as_array().unwrap().iter().map(f).collect::<Vec<_>>();
        // The empty paragraph after the table's anchor sets one more line below it, as in InDesign.
        assert_eq!(et["lines"], json!(2), "{et}");
        let below = f(&et["contentBottom"]) - tr[3];
        assert!(below > 10.0 && below < 20.0, "one line below the table's foot: {et}");
        // That line has no ink: the white starts at the table's foot.
        assert!((f(&et["inkBottom"]) - tr[3]).abs() < 0.01, "{et}");
        let at = et["area"].as_array().unwrap().iter().map(f).collect::<Vec<_>>();
        assert!((f(&et["freeHeight"]) - (at[3] - f(&et["inkBottom"]))).abs() < 0.01);
        assert!(out["frames"].as_array().unwrap().iter().all(|e| e["id"] != g["id"]), "text frames only by default");
        let out = s.execute("layout.frames", &json!({"all": true})).unwrap();
        let eg = entry(&out, &g["id"]);
        // A frame with no picture placed is reported as a shape; a placed picture makes it "graphic".
        assert_eq!((eg["kind"].clone(), eg["box"].clone()), (json!("shape"), json!([320.0, 72.0, 500.0, 172.0])));
    }

    /// Auto-Size on demand: a frame whose Auto-Size is on but that hasn't been fitted (as a file
    /// opens) is fitted to its text by `object.applyAutoSize`, which says what moved; a frame with
    /// it off is left alone; after it the frame has no white below its text.
    #[test]
    fn apply_auto_size_fits_frames_as_their_setting_says() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let a = s.execute("frame.create", &json!({"rect": [72, 72, 400, 600], "content": "text", "text": "One.\nTwo.", "caret": false})).unwrap();
        let b = s.execute("frame.create", &json!({"rect": [72, 620, 400, 700], "content": "text", "text": "Three.", "caret": false})).unwrap();
        s.execute("object.textFrameOptions", &json!({"ids": [a["id"]], "autoSize": "heightOnly", "autoSizeReference": "topLeft"})).unwrap();
        // Undo the fit the option change made at once, keeping the setting, as an opened file has it.
        s.edit(|d, _| {
            let id = designcraft_doc::ItemId(a["id"].as_u64().unwrap());
            crate::autosize::resize(d, id, designcraft_geom::Rect::new(72.0, 72.0, 400.0, 600.0));
            Ok(())
        })
        .unwrap();
        let before = s.execute("layout.frames", &json!({"ids": [a["id"]]})).unwrap();
        assert!(f(&entry(&before, &a["id"])["freeHeight"]) > 400.0, "{before}");
        assert_eq!(entry(&before, &a["id"])["autoSize"], json!("heightOnly"));

        let out = s.execute("object.applyAutoSize", &json!({})).unwrap();
        let resized = out["resized"].as_array().unwrap();
        assert_eq!(resized.len(), 1, "only the auto-size frame: {out}");
        assert_eq!(resized[0]["id"], a["id"]);
        let (from, to) = (&resized[0]["from"], &resized[0]["to"]);
        assert_eq!((from[1].clone(), to[1].clone()), (json!(72.0), json!(72.0)), "top-left stays");
        assert!(f(&to[3]) < 120.0 && f(&from[3]) > 590.0, "{from} → {to}");
        let e = entry(&out, &a["id"]);
        assert!(f(&e["freeHeight"]) < 0.5, "fitted: {e}");
        assert!(out["frames"].as_array().unwrap().iter().any(|e| e["id"] == b["id"]), "every frame asked about is reported");
        // One undo step; a second run changes nothing.
        let again = s.execute("object.applyAutoSize", &json!({"ids": [a["id"]]})).unwrap();
        assert_eq!(again["resized"], json!([]));
        s.execute("edit.undo", &json!({})).unwrap();
        let undone = s.execute("layout.frames", &json!({"ids": [a["id"]]})).unwrap();
        assert!(f(&entry(&undone, &a["id"])["freeHeight"]) > 400.0);
    }

    /// Another frame's text starting in a frame's white cuts it short (clearHeight); a frame that
    /// shows nothing is flagged and, unthreaded, left out of the page's sums.
    #[test]
    fn stacked_frames_and_empty_frames() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let a = s.execute("frame.create", &json!({"rect": [72, 72, 300, 600], "content": "text", "text": "One.\nTwo.", "caret": false})).unwrap();
        let b = s.execute("frame.create", &json!({"rect": [72, 200, 300, 260], "content": "text", "text": "Below.", "caret": false})).unwrap();
        let e = s.execute("frame.create", &json!({"rect": [320, 72, 540, 700], "content": "text", "text": " \n", "caret": false})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let ea = entry(&out, &a["id"]);
        assert!((f(&ea["clearHeight"]) - (200.0 - f(&ea["inkBottom"]))).abs() < 0.01, "{ea}");
        assert!(f(&ea["freeHeight"]) > 400.0);
        let eb = entry(&out, &b["id"]);
        assert_eq!(eb["clearHeight"], eb["freeHeight"], "nothing below it");
        let ee = entry(&out, &e["id"]);
        assert_eq!((ee["empty"].clone(), ea["empty"].clone()), (json!(true), json!(false)));
        let page = &out["pages"][0];
        assert_eq!(page["emptyFrames"], json!([e["id"]]));
        let want = f(&ea["clearHeight"]) + f(&eb["clearHeight"]);
        assert!((f(&page["totalFree"]) - want).abs() < 0.01, "{page}");
        assert_eq!(page["textBottom"], eb["pageInkBottom"]);
        assert_eq!(eb["pageInkBottom"], eb["inkBottom"], "upright: page space is the frame's");
    }

    /// A frame's numbers and its page's sums are the same whether the call names the page, the
    /// frame's id or its IDML `Self`: everything on the page is measured before the filter.
    #[test]
    fn numbers_do_not_depend_on_how_a_frame_is_named() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        s.execute("frame.create", &json!({"rect": [72, 72, 300, 600], "content": "text", "text": "One.\nTwo.", "caret": false})).unwrap();
        s.execute("frame.create", &json!({"rect": [72, 200, 300, 260], "content": "text", "text": "Below.", "caret": false})).unwrap();
        let b64 = s.execute("file.exportIdml", &json!({})).unwrap()["base64"].as_str().unwrap().to_string();
        s.execute("file.openIdml", &json!({"base64": b64, "name": "again.idml"})).unwrap();
        let all = s.execute("layout.frames", &json!({})).unwrap();
        let tall = all["frames"].as_array().unwrap().iter().find(|e| f(&e["box"][3]) > 590.0).unwrap().clone();
        let src = tall["sourceId"].as_str().unwrap().to_string();
        let by_page = s.execute("layout.frames", &json!({"pages": [0]})).unwrap();
        let by_id = s.execute("layout.frames", &json!({"ids": [tall["id"]]})).unwrap();
        let by_src = s.execute("layout.frames", &json!({"sourceIds": [src]})).unwrap();
        assert_eq!(by_id["frames"].as_array().unwrap().len(), 1);
        assert_eq!(by_src["frames"].as_array().unwrap().len(), 1);
        let clear = f(&tall["clearHeight"]);
        assert!(clear < 150.0, "the frame below cuts its white: {tall}");
        for out in [&by_page, &by_id, &by_src] {
            assert_eq!(entry(out, &tall["id"]), &tall);
            assert_eq!(out["pages"], all["pages"], "{out}");
        }
    }

    /// A frame running past the page's foot has no white below the page: its column's foot is cut
    /// at the page's bottom.
    #[test]
    fn white_stops_at_the_page_bottom() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let page_h = s.doc().unwrap().doc.spreads[0].pages[0].bounds().height();
        let a =
            s.execute("frame.create", &json!({"rect": [72, 600, 300, page_h + 120.0], "content": "text", "text": "One.", "caret": false})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let e = entry(&out, &a["id"]);
        assert_eq!(f(&e["columns"][0]["foot"]), page_h, "{e}");
        let white = page_h - f(&e["inkBottom"]);
        assert!((f(&e["freeHeight"]) - white).abs() < 0.01, "{e}");
        assert!((f(&e["clearHeight"]) - white).abs() < 0.01, "{e}");
        assert!((f(&out["pages"][0]["totalFree"]) - white).abs() < 0.01);
    }

    /// Empty paragraphs after the text set lines but no ink: `contentBottom` is their foot,
    /// `inkBottom` the last line that prints, and the white is measured from the ink.
    #[test]
    fn white_starts_below_the_last_line_with_ink() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let a = s.execute("frame.create", &json!({"rect": [72, 72, 300, 600], "content": "text", "text": "One.\n\n\n", "caret": false})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let e = entry(&out, &a["id"]);
        assert_eq!(e["lines"], json!(4));
        let (bottom, ink) = (f(&e["contentBottom"]), f(&e["inkBottom"]));
        assert!(bottom - ink > 30.0, "three empty lines below the ink: {e}");
        let area = e["area"].as_array().unwrap().iter().map(f).collect::<Vec<_>>();
        assert!((f(&e["freeHeight"]) - (area[3] - ink)).abs() < 0.01, "{e}");
        assert_eq!(e["columns"][0]["inkBottom"], e["inkBottom"]);
    }

    /// A turned frame's ink is measured in page space (its box on the page), and its white, which
    /// doesn't run down the page, is left out of the sums.
    #[test]
    fn a_turned_frame_is_measured_on_the_page() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let a = s.execute("frame.create", &json!({"rect": [72, 72, 300, 600], "content": "text", "text": "One.", "caret": false})).unwrap();
        s.execute("transform.rotate", &json!({"ids": [a["id"]], "angle": 90})).unwrap();
        let out = s.execute("layout.frames", &json!({})).unwrap();
        let e = entry(&out, &a["id"]);
        assert_eq!(e["upright"], json!(false));
        let b = e["box"].as_array().unwrap().iter().map(f).collect::<Vec<_>>();
        let pib = f(&e["pageInkBottom"]);
        assert!(pib > b[1] + 1.0 && pib <= b[3] + 0.01, "inside the frame's box on the page: {e}");
        assert!((pib - f(&e["inkBottom"])).abs() > 1.0, "not the frame's own y: {e}");
        let page = &out["pages"][0];
        assert_eq!((f(&page["textBottom"]), f(&page["totalFree"])), (pib, 0.0), "{page}");
    }

    /// Frames named by the `Self` they were imported with.
    #[test]
    fn frames_are_found_by_their_idml_self() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        s.execute("frame.create", &json!({"rect": [72, 72, 300, 200], "content": "text", "text": "Hello.", "caret": false})).unwrap();
        s.execute("frame.create", &json!({"rect": [72, 300, 300, 400], "content": "text", "text": "Other.", "caret": false})).unwrap();
        let b64 = s.execute("file.exportIdml", &json!({})).unwrap()["base64"].as_str().unwrap().to_string();
        s.execute("file.openIdml", &json!({"base64": b64, "name": "again.idml"})).unwrap();
        let all = s.execute("layout.frames", &json!({})).unwrap();
        let first = &all["frames"][0];
        let src = first["sourceId"].as_str().expect("an imported frame's Self").to_string();
        assert!(first["storySourceId"].as_str().is_some_and(|s| !s.is_empty()));
        let one = s.execute("layout.frames", &json!({"sourceIds": [src]})).unwrap();
        assert_eq!(one["frames"].as_array().unwrap().len(), 1);
        assert_eq!(one["frames"][0]["id"], first["id"]);
    }
}

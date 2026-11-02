//! Embed mode's document side, free of the browser: what a committed edit changed, told by the ids
//! the document was imported with (an IDML `Self`, kept as `source_id`), and commands from the
//! parent page that name objects by those ids.
//!
//! A tool that builds the same IDML again from its template (the Studio's guide pipeline) keeps each
//! edit by the template's frame or story id, so the edit finds its frame again in the next build.
//! Every change is reported as where the target was when the document was opened (`from`) and
//! where it is now, so several drags, an undo or a redo leave the parent with the net edit.

use std::collections::{BTreeMap, BTreeSet};

use designcraft_doc::{Content, Document, Item};
use serde_json::{Value, json};

/// A frame as the parent sees it: its page and its box on that page, in points.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameState {
    pub page: usize,
    pub page_name: String,
    /// x, y, w, h relative to the page's top-left corner.
    pub bounds: [f64; 4],
    pub kind: &'static str,
    pub name: String,
    /// The graphic shown, by asset id, and the graphic's place inside its frame.
    pub graphic: Option<(u64, [f64; 6])>,
    /// Where the graphic sits in its frame: its box as fractions of the frame's own box (x, y, w, h), so a
    /// crop or fit is kept whatever the frame's size and place.
    pub place: Option<[f64; 4]>,
    pub story: Option<String>,
    /// A text frame's inset spacing: top, left, bottom, right.
    pub inset: Option<[f64; 4]>,
}

/// A paragraph's spacing as it prints (its styles and local overrides resolved): space before and after,
/// leading (points; None is auto), tracking (thousandths of an em; None when its runs differ), and its
/// type's point sizes, smallest and largest, so the parent can hold the guide's floors.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Spacing {
    pub space_before: f64,
    pub space_after: f64,
    pub leading: Option<f64>,
    /// Its runs set different leadings (`leading` is then the largest).
    pub leading_mixed: bool,
    pub auto_leading: f64,
    pub tracking: Option<f64>,
    pub size: [f64; 2],
}

/// A story as the parent sees it: its paragraphs' text and spacing.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StoryState {
    pub paragraphs: Vec<String>,
    pub spacing: Vec<Spacing>,
}

/// The document's objects by source id. An id found twice (a copy) is left out: it names no one object.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Snapshot {
    pub frames: BTreeMap<String, FrameState>,
    pub stories: BTreeMap<String, StoryState>,
}

const MAX_DEPTH: usize = 64;

fn walk<'a>(items: &'a [std::sync::Arc<Item>], out: &mut Vec<&'a Item>, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    for it in items {
        out.push(it);
        if let Content::Group { items } = &it.content {
            walk(items, out, depth + 1);
        }
    }
}

pub(crate) fn snapshot(d: &Document) -> Snapshot {
    let mut snap = Snapshot::default();
    let mut twice = BTreeSet::new();
    for (si, sp) in d.spreads.iter().enumerate() {
        let mut all = Vec::new();
        walk(&sp.items, &mut all, 0);
        for it in all {
            if it.source_id.is_empty() {
                continue;
            }
            let b = it.bounds();
            let cx = (b.x0 + b.x1) / 2.0;
            let Some((pi, page)) = sp.pages.iter().enumerate().find(|(_, p)| p.x <= cx && cx <= p.x + p.width) else { continue };
            let abs = d.first_page_of_spread(si).saturating_add(pi);
            let (graphic, place) = match &it.content {
                Content::Graphic(g) => (Some((g.asset.0, g.xf.as_coeffs())), place_of(it, g)),
                _ => (None, None),
            };
            let (story, inset) = match &it.content {
                Content::Text(t) => (d.story(t.story).map(|s| s.source_id.clone()).filter(|s| !s.is_empty()), Some(t.options.inset)),
                _ => (None, None),
            };
            let state = FrameState {
                page: abs,
                page_name: d.page_name(abs),
                bounds: [b.x0 - page.x, b.y0, b.width(), b.height()],
                kind: kind_of(it),
                name: it.name.clone(),
                graphic,
                place,
                story,
                inset,
            };
            if snap.frames.insert(it.source_id.clone(), state).is_some() {
                twice.insert(it.source_id.clone());
            }
        }
    }
    for id in &twice {
        snap.frames.remove(id);
    }
    let mut twice = BTreeSet::new();
    for st in d.stories.values() {
        if st.source_id.is_empty() {
            continue;
        }
        let paragraphs: Vec<String> = st.para_ranges().into_iter().map(|r| st.text.get(r).unwrap_or_default().to_string()).collect();
        let spacing = spacing_of(d, st);
        if snap.stories.insert(st.source_id.clone(), StoryState { paragraphs, spacing }).is_some() {
            twice.insert(st.source_id.clone());
        }
    }
    for id in &twice {
        snap.stories.remove(id);
    }
    snap
}

/// Each paragraph's spacing as it prints: the paragraph style and local overrides, and its runs' leading,
/// tracking and sizes.
fn spacing_of(d: &Document, st: &designcraft_doc::Story) -> Vec<Spacing> {
    let ranges = st.para_ranges();
    let runs: Vec<_> = st.runs().collect();
    st.paras
        .iter()
        .zip(&ranges)
        .map(|(p, r)| {
            let (pp, cp) = d.styles.resolve_para(p);
            let mut leading: Option<Option<f64>> = None;
            let mut leading_mixed = false;
            let mut tracking: Option<Option<f64>> = None;
            let mut size = [f64::INFINITY, 0.0f64];
            for (rr, f) in &runs {
                // The runs of this paragraph (an empty paragraph: the run at its start).
                let touches = if r.is_empty() { rr.start <= r.start && r.start <= rr.end } else { rr.start < r.end && rr.end > r.start };
                if !touches {
                    continue;
                }
                let c = d.styles.resolve_char(&cp, f);
                let lead = match c.leading {
                    designcraft_doc::Leading::Auto => None,
                    designcraft_doc::Leading::Points(v) => Some(v),
                };
                leading = Some(match leading {
                    None => lead,
                    Some(prev) => match (prev, lead) {
                        (a, b) if a != b && !matches!((a, b), (Some(x), Some(y)) if (x - y).abs() < 1e-6) => {
                            leading_mixed = true;
                            match (a, b) {
                                (Some(x), Some(y)) => Some(x.max(y)),
                                (x, y) => x.or(y),
                            }
                        }
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    },
                });
                tracking = Some(match tracking {
                    None => Some(c.tracking),
                    Some(Some(t)) if (t - c.tracking).abs() < 1e-6 => Some(t),
                    _ => None,
                });
                size = [size[0].min(c.size), size[1].max(c.size)];
            }
            if size[1] == 0.0 {
                size = [cp.size, cp.size];
            }
            Spacing {
                space_before: pp.space_before,
                space_after: pp.space_after,
                leading: leading.flatten(),
                leading_mixed,
                auto_leading: pp.auto_leading,
                tracking: tracking.unwrap_or(Some(cp.tracking)),
                size,
            }
        })
        .collect()
}

fn spacing_json(s: &Spacing) -> Value {
    json!({"spaceBefore": round(s.space_before), "spaceAfter": round(s.space_after), "leading": s.leading.map(round), "leadingMixed": s.leading_mixed,
        "autoLeading": s.auto_leading, "tracking": s.tracking.map(round), "size": s.size.map(round)})
}

/// A graphic's box in its frame, as fractions of the frame's own (inner) box.
fn place_of(it: &Item, g: &designcraft_doc::Graphic) -> Option<[f64; 4]> {
    let f = it.inner_bounds();
    if f.width() <= 0.0 || f.height() <= 0.0 {
        return None;
    }
    let r = g.xf.transform_rect_bbox(designcraft_doc::geom::Rect::new(0.0, 0.0, g.size.0, g.size.1));
    Some([(r.x0 - f.x0) / f.width(), (r.y0 - f.y0) / f.height(), r.width() / f.width(), r.height() / f.height()])
}

fn place_json(p: Option<[f64; 4]>) -> Value {
    p.map(|v| json!(v.map(|x| (x * 10000.0).round() / 10000.0))).unwrap_or(Value::Null)
}

/// The picture a frame shows: its file's name, type and pixel size (the bytes go in a message of their own).
pub(crate) fn asset_of(d: &Document, source_id: &str) -> Option<std::sync::Arc<designcraft_doc::Asset>> {
    let mut all = Vec::new();
    for sp in d.spreads.iter() {
        walk(&sp.items, &mut all, 0);
    }
    let mut hits = all.iter().filter(|i| i.source_id == source_id);
    let it = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    match &it.content {
        Content::Graphic(g) => d.assets.get(&g.asset).cloned(),
        _ => None,
    }
}

/// What is selected, by source id and kind; an object made in the editor as `new:<editor id>`.
pub(crate) fn selection(d: &Document, items: &[designcraft_doc::ItemId]) -> Vec<Value> {
    let mut all = Vec::new();
    for sp in d.spreads.iter() {
        walk(&sp.items, &mut all, 0);
    }
    items
        .iter()
        .filter_map(|id| all.iter().find(|i| i.id == *id))
        // An object made in the editor is named `new:<its editor id>`, as the objects report names it.
        .map(|i| json!({"sourceId": if i.source_id.is_empty() { format!("new:{}", i.id.0) } else { i.source_id.clone() }, "kind": kind_of(i), "name": i.name}))
        .collect()
}

fn kind_of(it: &Item) -> &'static str {
    match &it.content {
        Content::Text(_) => "text",
        Content::Graphic(_) => "picture",
        Content::Group { .. } => "group",
        Content::Unassigned => "shape",
    }
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn frame_json(f: &FrameState) -> Value {
    json!({"page": f.page, "pageName": f.page_name, "bounds": f.bounds.map(round)})
}

/// The common start and end of two paragraph lists: (start, before's end, after's end) of what differs.
fn changed_block(a: &[String], b: &[String]) -> Option<(usize, usize, usize)> {
    if a == b {
        return None;
    }
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[start..].iter().rev().zip(b[start..].iter().rev()).take_while(|(x, y)| x == y).count();
    Some((start, a.len().saturating_sub(tail), b.len().saturating_sub(tail)))
}

/// The changed characters of one paragraph: (start, before's end, after's end) as character offsets.
fn changed_chars(a: &str, b: &str) -> [usize; 3] {
    let (ac, bc): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let start = ac.iter().zip(&bc).take_while(|(x, y)| x == y).count();
    let max_tail = ac.len().min(bc.len()).saturating_sub(start);
    let tail = ac.iter().rev().zip(bc.iter().rev()).take(max_tail).take_while(|(x, y)| x == y).count();
    [start, ac.len().saturating_sub(tail), bc.len().saturating_sub(tail)]
}

/// What `now` changed against `last` (the state after the previous edit), each target reported against
/// `base` (the document as opened): `[{kind, sourceId, …, from, to}]`. Kinds: `frame` (moved or resized),
/// `delete`, `picture` (another graphic, or the graphic moved in its frame), `inset` (a text frame's
/// inset spacing), `text` (paragraphs of a story), `spacing` (a paragraph's space before or after,
/// leading or tracking, with its type's sizes). A new object has no source id and is
/// reported as `added`, with no key: nothing in the template names it.
pub(crate) fn changes(base: &Snapshot, last: &Snapshot, now: &Snapshot, added: usize) -> Vec<Value> {
    let mut out = Vec::new();
    for (id, l) in &last.frames {
        let Some(b) = base.frames.get(id) else { continue };
        match now.frames.get(id) {
            None => out.push(json!({"kind": "delete", "sourceId": id, "frameKind": b.kind, "name": b.name, "from": frame_json(b)})),
            Some(n) => {
                if n.bounds.iter().zip(&l.bounds).any(|(x, y)| (x - y).abs() > 0.01) || n.page != l.page {
                    out.push(json!({"kind": "frame", "sourceId": id, "frameKind": b.kind, "name": b.name, "story": b.story, "from": frame_json(b), "to": frame_json(n)}));
                }
                if n.inset != l.inset {
                    out.push(json!({"kind": "inset", "sourceId": id, "story": b.story, "name": b.name, "from": frame_json(b),
                        "insetFrom": b.inset.map(|v| v.map(round)), "insetTo": n.inset.map(|v| v.map(round))}));
                }
                if n.graphic != l.graphic {
                    let replaced = n.graphic.map(|g| g.0) != b.graphic.map(|g| g.0);
                    // This edit put another graphic in the frame (not only moved the one there).
                    let swapped = n.graphic.map(|g| g.0) != l.graphic.map(|g| g.0);
                    out.push(json!({"kind": "picture", "sourceId": id, "name": b.name, "replaced": replaced, "swapped": swapped,
                        "from": frame_json(b), "to": frame_json(n), "placeFrom": place_json(b.place), "place": place_json(n.place)}));
                }
            }
        }
    }
    for (id, n) in &now.frames {
        if !last.frames.contains_key(id) && base.frames.contains_key(id) {
            // Undone delete: the frame is back where it was.
            if let Some(b) = base.frames.get(id) {
                out.push(json!({"kind": "frame", "sourceId": id, "frameKind": b.kind, "name": b.name, "story": b.story, "from": frame_json(b), "to": frame_json(n)}));
            }
        }
    }
    for (id, n) in &now.stories {
        let (Some(l), Some(b)) = (last.stories.get(id), base.stories.get(id)) else { continue };
        if l.paragraphs != n.paragraphs {
            // The paragraphs this edit touched, reported as the document opened had them and as they are now. With
            // as many paragraphs as when opened, that is the touched ones by index (equal again: an undone edit);
            // else the block that differs from the document as opened.
            let (start, before, after) = match changed_block(&l.paragraphs, &n.paragraphs) {
                Some((start, l_end, n_end)) if b.paragraphs.len() == n.paragraphs.len() && l_end == n_end => {
                    (start, b.paragraphs.get(start..n_end).unwrap_or_default(), n.paragraphs.get(start..n_end).unwrap_or_default())
                }
                _ => {
                    let (start, b_end, n_end) = changed_block(&b.paragraphs, &n.paragraphs).unwrap_or((0, 0, 0));
                    (start, b.paragraphs.get(start..b_end).unwrap_or_default(), n.paragraphs.get(start..n_end).unwrap_or_default())
                }
            };
            let range = match (before, after) {
                ([x], [y]) => Some(changed_chars(x, y)),
                _ => None,
            };
            out.push(json!({"kind": "text", "story": id, "paragraph": start, "before": before, "after": after, "range": range,
                "reverted": before == after, "frames": frames_of(now, id)}));
        }
        if l.spacing != n.spacing && b.spacing.len() == n.spacing.len() {
            for (i, (bs, ns)) in b.spacing.iter().zip(&n.spacing).enumerate() {
                // Only a paragraph this edit kept in place (a paragraph removed and one added shift the rest).
                if l.spacing.get(i) != Some(ns) && l.paragraphs.get(i) == n.paragraphs.get(i) {
                    out.push(json!({"kind": "spacing", "story": id, "paragraph": i, "text": b.paragraphs.get(i),
                        "from": spacing_json(bs), "to": spacing_json(ns), "frames": frames_of(now, id)}));
                }
            }
        }
    }
    if added > 0 {
        out.push(json!({"kind": "added", "count": added}));
    }
    out
}

fn frames_of<'a>(s: &'a Snapshot, story: &str) -> Vec<&'a String> {
    s.frames.iter().filter(|(_, f)| f.story.as_deref() == Some(story)).map(|(k, _)| k).collect()
}

/// What the document as opened offers an object made in the editor: its swatches and paragraph styles (the house
/// style's own, ADR 0008), for the parent to hold new objects to.
pub(crate) fn palette(d: &Document) -> Value {
    json!({"swatches": d.swatches.iter().map(|s| &s.name).collect::<Vec<_>>(),
        "paragraphStyles": d.styles.paragraph.iter().map(|s| &s.name).collect::<Vec<_>>()})
}

/// Every object made in the editor (no source id, outside any group), as the parent keeps it: its editor id, kind,
/// page and box on it, fill and stroke swatches, a text frame's paragraphs (style and text) and whether any of its
/// text is formatted locally, a picture frame's picture and its place. Reported whole after each edit.
pub(crate) fn made(d: &Document) -> Vec<Value> {
    let mut out = Vec::new();
    for (si, sp) in d.spreads.iter().enumerate() {
        for it in sp.items.iter().filter(|i| i.source_id.is_empty()) {
            let b = it.bounds();
            let cx = (b.x0 + b.x1) / 2.0;
            let Some((pi, page)) = sp.pages.iter().enumerate().find(|(_, p)| p.x <= cx && cx <= p.x + p.width) else { continue };
            let abs = d.first_page_of_spread(si).saturating_add(pi);
            let bounds = [b.x0 - page.x, b.y0, b.width(), b.height()].map(round);
            let shape = format!("{:?}", it.shape).to_lowercase();
            let fill = (!it.fill.swatch.is_empty()).then_some(&it.fill.swatch);
            let stroke = (!it.stroke.swatch.is_empty()).then_some(&it.stroke.swatch);
            let c = it.xf.as_coeffs();
            let rotated = c[1].abs() > 1e-6 || c[2].abs() > 1e-6;
            let mut v = json!({"id": it.id.0, "kind": kind_of(it), "page": abs, "pageName": d.page_name(abs), "bounds": bounds,
                "shape": shape, "fill": fill, "stroke": {"swatch": stroke, "weight": it.stroke.weight}, "rotated": rotated});
            match &it.content {
                Content::Text(t) => {
                    if let Some(st) = d.story(t.story) {
                        let ranges = st.para_ranges();
                        v["paragraphs"] = json!(
                            st.paras
                                .iter()
                                .zip(&ranges)
                                .map(|(p, r)| json!({"style": p.style, "text": st.text.get(r.clone()).unwrap_or_default()}))
                                .collect::<Vec<_>>()
                        );
                        let local = st.paras.iter().any(|p| !p.para.is_empty() || !p.chars.is_empty())
                            || st.chars.iter().any(|r| {
                                !r.format.over.is_empty() || (r.format.style != designcraft_doc::NO_CHAR_STYLE && !r.format.style.is_empty())
                            });
                        v["localFormatting"] = json!(local);
                        v["inset"] = json!(t.options.inset);
                    }
                }
                Content::Graphic(g) => {
                    if let Some(a) = d.assets.get(&g.asset) {
                        v["asset"] = json!({"name": a.name, "mime": a.mime});
                    }
                    v["place"] = place_json(place_of(it, g));
                }
                _ => {}
            }
            out.push(v);
        }
    }
    out
}

/// Objects in the document with no source id: made in the editor.
#[cfg(test)]
pub(crate) fn unkeyed(d: &Document) -> usize {
    let mut all = Vec::new();
    for sp in d.spreads.iter() {
        walk(&sp.items, &mut all, 0);
    }
    all.iter().filter(|i| i.source_id.is_empty()).count()
}

/// The fonts a document uses that it doesn't have as set, from `font.list`: `[{family, style, resolvedFamily,
/// resolvedStyle, characters}]` (a family missing, or only that style), what the text is drawn in instead.
pub(crate) fn substituted(list: &Value) -> Value {
    Value::Array(
        list.as_array()
            .into_iter()
            .flatten()
            .filter(|f| f["missing"] == true || f["styleMissing"] == true)
            .map(|f| json!({"family": f["family"], "style": f["style"], "resolvedFamily": f["resolvedFamily"], "resolvedStyle": f["resolvedStyle"], "characters": f["characters"]}))
            .collect(),
    )
}

/// Rewrites a command's params from source ids to the document's own: `sourceId` → `id`,
/// `sourceIds` → `ids`, `sourceFrame` → `frame` (File › Place into a frame), `sourceStory` → `story`. An id the document doesn't have (once) is an error.
pub(crate) fn resolve(d: &Document, params: &Value) -> Result<Value, String> {
    let Some(obj) = params.as_object() else { return Ok(params.clone()) };
    let mut out = obj.clone();
    let item = |sid: &str| -> Result<u64, String> {
        let mut all = Vec::new();
        for sp in d.spreads.iter() {
            walk(&sp.items, &mut all, 0);
        }
        let mut hits = all.iter().filter(|i| i.source_id == sid);
        match (hits.next(), hits.next()) {
            (Some(i), None) => Ok(i.id.0),
            (None, _) => Err(format!("no object {sid} in this document")),
            _ => Err(format!("{sid} names more than one object")),
        }
    };
    if let Some(sid) = obj.get("sourceId").and_then(Value::as_str) {
        out.remove("sourceId");
        out.insert("id".into(), json!(item(sid)?));
    }
    if let Some(sid) = obj.get("sourceFrame").and_then(Value::as_str) {
        out.remove("sourceFrame");
        // `new:<id>`: an object made in the editor, by its editor id.
        let id = match sid.strip_prefix("new:").and_then(|n| n.parse::<u64>().ok()) {
            Some(n) => n,
            None => item(sid)?,
        };
        out.insert("frame".into(), json!(id));
    }
    if let Some(list) = obj.get("sourceIds").and_then(Value::as_array) {
        out.remove("sourceIds");
        let ids: Result<Vec<u64>, String> =
            list.iter().map(|v| v.as_str().ok_or_else(|| "sourceIds holds a non-string".to_string()).and_then(item)).collect();
        out.insert("ids".into(), json!(ids?));
    }
    if let Some(sid) = obj.get("sourceStory").and_then(Value::as_str) {
        out.remove("sourceStory");
        let mut hits = d.stories.values().filter(|s| s.source_id == sid);
        let story = match (hits.next(), hits.next()) {
            (Some(s), None) => s.id.0,
            (None, _) => return Err(format!("no story {sid} in this document")),
            _ => return Err(format!("{sid} names more than one story")),
        };
        out.insert("story".into(), json!(story));
    }
    Ok(Value::Object(out))
}

/// One command of an `apply` message: `{command, params?}`.
pub(crate) fn commands(v: &Value) -> Result<Vec<(String, Value)>, String> {
    let list = v.as_array().ok_or("commands must be a list")?;
    if list.len() > 10_000 {
        return Err("too many commands".into());
    }
    list.iter()
        .map(|c| {
            let id = c.get("command").and_then(Value::as_str).ok_or("each command needs `command`")?;
            Ok((id.to_string(), c.get("params").cloned().unwrap_or_else(|| json!({}))))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPREAD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Spread xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0">
  <Spread Self="sp1" PageCount="1" ItemTransform="1 0 0 1 0 0">
    <Page Self="p1" GeometricBounds="0 0 700 500" ItemTransform="1 0 0 1 -250 -350"/>
    <TextFrame Self="tCopy" ParentStory="sCopy" PreviousTextFrame="n" NextTextFrame="n" ItemTransform="1 0 0 1 -200 -300">
      <Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
        <PathPointType Anchor="0 0"/><PathPointType Anchor="0 200"/><PathPointType Anchor="300 200"/><PathPointType Anchor="300 0"/>
      </PathPointArray></GeometryPathType></PathGeometry></Properties>
    </TextFrame>
    <Rectangle Self="rPhoto" ItemTransform="1 0 0 1 -200 0" ContentType="GraphicType">
      <Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
        <PathPointType Anchor="0 0"/><PathPointType Anchor="0 100"/><PathPointType Anchor="150 100"/><PathPointType Anchor="150 0"/>
      </PathPointArray></GeometryPathType></PathGeometry></Properties>
    </Rectangle>
  </Spread>
</idPkg:Spread>"#;

    const STORY: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0">
  <Story Self="sCopy">
    <ParagraphStyleRange AppliedParagraphStyle="ParagraphStyle/$ID/NormalParagraphStyle">
      <CharacterStyleRange AppliedCharacterStyle="CharacterStyle/$ID/[No character style]">
        <Content>Your plan pays 80% after the deductible.</Content><Br/>
        <Content>Call us any time.</Content>
      </CharacterStyleRange>
    </ParagraphStyleRange>
  </Story>
</idPkg:Story>"#;

    const DESIGNMAP: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Document xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0" Self="d" StoryList="sCopy">
<idPkg:Spread src="Spreads/Spread_sp1.xml"/>
<idPkg:Story src="Stories/Story_sCopy.xml"/>
</Document>"#;

    fn idml() -> Vec<u8> {
        use std::io::Write;
        use zip::write::SimpleFileOptions;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        w.start_file("mimetype", stored).unwrap();
        w.write_all(b"application/vnd.adobe.indesign-idml-package").unwrap();
        for (n, c) in [("designmap.xml", DESIGNMAP), ("Spreads/Spread_sp1.xml", SPREAD), ("Stories/Story_sCopy.xml", STORY)] {
            w.start_file(n, SimpleFileOptions::default()).unwrap();
            w.write_all(c.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn session() -> designcraft_engine::Session {
        let mut s = designcraft_engine::Session::new();
        let b64 = designcraft_engine::cmd::base64_encode(&idml());
        s.execute("file.openBytes", &json!({"name": "guide.idml", "base64": b64})).unwrap();
        s
    }

    #[test]
    fn fonts_the_document_lacks_are_reported_with_what_draws_them() {
        let list = json!([
            {"family": "Avenir", "style": "Book Oblique", "missing": false, "styleMissing": true, "resolvedFamily": "Avenir", "resolvedStyle": "Light Oblique", "characters": 44, "source": "added"},
            {"family": "Avenir", "style": "Black", "missing": false, "styleMissing": false, "resolvedFamily": "Avenir", "resolvedStyle": "Black", "characters": 9, "source": "added"},
            {"family": "Nonexistent Sans", "style": "Bold", "missing": true, "styleMissing": false, "resolvedFamily": "Source Sans 3", "resolvedStyle": "Bold", "characters": 3, "source": null},
        ]);
        let out = substituted(&list);
        let names: Vec<_> = out
            .as_array()
            .unwrap()
            .iter()
            .map(|f| {
                format!(
                    "{} {} → {} {}",
                    f["family"].as_str().unwrap(),
                    f["style"].as_str().unwrap(),
                    f["resolvedFamily"].as_str().unwrap(),
                    f["resolvedStyle"].as_str().unwrap()
                )
            })
            .collect();
        assert_eq!(names, ["Avenir Book Oblique → Avenir Light Oblique", "Nonexistent Sans Bold → Source Sans 3 Bold"]);
        assert_eq!(substituted(&json!([])), json!([]));
    }

    #[test]
    fn a_snapshot_names_frames_and_stories_by_their_template_ids() {
        let s = session();
        let snap = snapshot(&s.doc().unwrap().doc);
        assert_eq!(snap.frames.keys().collect::<Vec<_>>(), ["rPhoto", "tCopy"]);
        let t = &snap.frames["tCopy"];
        assert_eq!(t.bounds, [50.0, 50.0, 300.0, 200.0], "page-relative");
        assert_eq!(t.story.as_deref(), Some("sCopy"));
        assert_eq!(snap.stories["sCopy"].paragraphs, ["Your plan pays 80% after the deductible.", "Call us any time."]);
        assert_eq!(unkeyed(&s.doc().unwrap().doc), 0, "every imported frame has its id");
    }

    #[test]
    fn a_move_by_command_is_reported_against_the_frame_as_opened() {
        let mut s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        let p = resolve(&s.doc().unwrap().doc, &json!({"sourceIds": ["rPhoto"], "dx": 20, "dy": -10})).unwrap();
        s.execute("transform.move", &p).unwrap();
        let one = snapshot(&s.doc().unwrap().doc);
        let c = changes(&base, &base, &one, 0);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0]["kind"], "frame");
        assert_eq!(c[0]["sourceId"], "rPhoto");
        assert_eq!(c[0]["from"]["bounds"], json!([50.0, 350.0, 150.0, 100.0]));
        assert_eq!(c[0]["to"]["bounds"], json!([70.0, 340.0, 150.0, 100.0]));
        // A second move: still reported from where it was opened.
        s.execute("transform.move", &p).unwrap();
        let two = snapshot(&s.doc().unwrap().doc);
        let c = changes(&base, &one, &two, 0);
        assert_eq!(c[0]["to"]["bounds"], json!([90.0, 330.0, 150.0, 100.0]));
        assert_eq!(c[0]["from"]["bounds"], json!([50.0, 350.0, 150.0, 100.0]));
    }

    #[test]
    fn a_text_edit_names_its_story_paragraph_and_range() {
        let mut s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        let mut d = (*s.doc().unwrap().doc).clone();
        let sid = *d.stories.keys().next().unwrap();
        let st = d.story_mut(sid).unwrap();
        st.insert(st.text.find("any").unwrap(), "us or write to ");
        let now = snapshot(&d);
        let c = changes(&base, &base, &now, 0);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0]["kind"], "text");
        assert_eq!(c[0]["story"], "sCopy");
        assert_eq!(c[0]["paragraph"], 1);
        assert_eq!(c[0]["before"], json!(["Call us any time."]));
        assert_eq!(c[0]["after"], json!(["Call us us or write to any time."]));
        assert_eq!(c[0]["range"], json!([8, 8, 23]));
        assert_eq!(c[0]["frames"], json!(["tCopy"]));
        assert_eq!(c[0]["reverted"], false);
        // Undone: the same paragraph, as it was.
        let c = changes(&base, &now, &base, 0);
        assert_eq!(c[0]["before"], c[0]["after"]);
        assert_eq!(c[0]["reverted"], true);
        let _ = &mut s;
    }

    #[test]
    fn spacing_and_insets_are_reported_as_they_print() {
        let mut s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        let sp = &base.stories["sCopy"].spacing[1];
        assert_eq!((sp.space_before, sp.space_after, sp.leading, sp.tracking), (0.0, 0.0, None, Some(0.0)), "{sp:?}");
        assert_eq!(sp.size, [12.0, 12.0]);
        let sid = *s.doc().unwrap().doc.stories.keys().next().unwrap();
        let text = s.doc().unwrap().doc.stories[&sid].text.clone();
        let at = text.find("Call").unwrap();
        s.execute("text.select", &json!({"story": sid.0, "anchor": at, "focus": text.len()})).unwrap();
        s.execute("type.para", &json!({"attrs": {"spaceBefore": 6, "spaceAfter": 3}})).unwrap();
        s.execute("type.char", &json!({"attrs": {"leading": {"kind": "points", "value": 16}, "tracking": -10}})).unwrap();
        s.execute("text.exitToFrame", &json!({})).ok();
        let p = resolve(&s.doc().unwrap().doc, &json!({"sourceIds": ["tCopy"], "inset": [4, 6, 4, 6]})).unwrap();
        s.execute("object.textFrameOptions", &p).unwrap();
        let now = snapshot(&s.doc().unwrap().doc);
        let c = changes(&base, &base, &now, 0);
        let spacing: Vec<_> = c.iter().filter(|c| c["kind"] == "spacing").collect();
        assert_eq!(spacing.len(), 1, "{c:?}");
        assert_eq!(spacing[0]["paragraph"], 1);
        assert_eq!(spacing[0]["text"], "Call us any time.");
        assert_eq!(spacing[0]["from"]["spaceBefore"], 0.0);
        assert_eq!(spacing[0]["to"]["spaceBefore"], 6.0);
        assert_eq!(spacing[0]["to"]["spaceAfter"], 3.0);
        assert_eq!(spacing[0]["to"]["leading"], 16.0);
        assert_eq!(spacing[0]["to"]["tracking"], -10.0);
        assert_eq!(spacing[0]["to"]["size"], json!([12.0, 12.0]));
        assert_eq!(spacing[0]["to"]["leadingMixed"], false);
        let inset: Vec<_> = c.iter().filter(|c| c["kind"] == "inset").collect();
        assert_eq!(inset.len(), 1, "{c:?}");
        assert_eq!(inset[0]["sourceId"], "tCopy");
        assert_eq!(inset[0]["insetTo"], json!([4.0, 6.0, 4.0, 6.0]));
        assert_eq!(inset[0]["story"], "sCopy");
    }

    #[test]
    fn leading_set_on_part_of_a_paragraph_is_reported_mixed() {
        let mut s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        let sid = *s.doc().unwrap().doc.stories.keys().next().unwrap();
        s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 4})).unwrap();
        s.execute("type.char", &json!({"attrs": {"leading": {"kind": "points", "value": 9}}})).unwrap();
        let c = changes(&base, &base, &snapshot(&s.doc().unwrap().doc), 0);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0]["paragraph"], 0);
        assert_eq!(c[0]["to"]["leadingMixed"], true);
    }

    fn png() -> Vec<u8> {
        designcraft_render::Rendered { width: 4, height: 2, pixels: vec![200u8; 4 * 2 * 4] }.to_png()
    }

    #[test]
    fn a_picture_placed_into_a_frame_and_moved_in_it_is_reported_with_its_place() {
        let mut s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        assert_eq!(base.frames["rPhoto"].place, None, "an empty frame");
        let b64 = designcraft_engine::cmd::base64_encode(&png());
        let p = resolve(&s.doc().unwrap().doc, &json!({"sourceFrame": "rPhoto", "base64": b64, "name": "beach.png"})).unwrap();
        s.execute("file.place", &p).unwrap();
        let one = snapshot(&s.doc().unwrap().doc);
        let c = changes(&base, &base, &one, 0);
        let pic: Vec<_> = c.iter().filter(|c| c["kind"] == "picture").collect();
        assert_eq!(pic.len(), 1, "{c:?}");
        assert_eq!((pic[0]["replaced"].as_bool(), pic[0]["swapped"].as_bool()), (Some(true), Some(true)));
        assert!(pic[0]["place"].is_array());
        let a = asset_of(&s.doc().unwrap().doc, "rPhoto").unwrap();
        assert_eq!((a.name.as_str(), a.pixels), ("beach.png", Some((4, 2))));
        // The picture moved inside its frame: not swapped, a new place.
        let id = s.doc().unwrap().doc.spreads[0].items.iter().find(|i| i.source_id == "rPhoto").unwrap().id;
        assert_eq!(selection(&s.doc().unwrap().doc, &[id])[0]["kind"], "picture");
        s.execute("object.fit", &json!({"ids": [id.0], "mode": "fitProportionally"})).unwrap();
        let two = snapshot(&s.doc().unwrap().doc);
        let c = changes(&base, &one, &two, 0);
        let pic: Vec<_> = c.iter().filter(|c| c["kind"] == "picture").collect();
        assert_eq!(pic.len(), 1, "{c:?}");
        assert_eq!(pic[0]["swapped"], false);
        let pl: Vec<f64> = pic[0]["place"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        // The 2:1 picture shown whole in the 3:2 frame: as wide as it, less tall.
        assert!((pl[2] - 1.0).abs() < 1e-3 && pl[3] < 1.0, "fits the frame: {pl:?}");
    }

    #[test]
    fn a_paragraph_added_or_removed_is_reported_against_the_paragraphs_as_opened() {
        let s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        let mut d = (*s.doc().unwrap().doc).clone();
        let sid = *d.stories.keys().next().unwrap();
        let st = d.story_mut(sid).unwrap();
        let end = st.text.find('\n').unwrap();
        st.insert(end, "\nA new paragraph.");
        let added = snapshot(&d);
        let c = changes(&base, &base, &added, 0);
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0]["paragraph"], 1);
        assert_eq!(c[0]["before"], json!([]));
        assert_eq!(c[0]["after"], json!(["A new paragraph."]));
        // The first paragraph removed: what is gone, from where.
        let mut d = (*s.doc().unwrap().doc).clone();
        let st = d.story_mut(sid).unwrap();
        let end = st.text.find('\n').unwrap();
        st.delete(0..end + 1);
        let c = changes(&base, &base, &snapshot(&d), 0);
        assert_eq!(c[0]["paragraph"], 0);
        assert_eq!(c[0]["before"], json!(["Your plan pays 80% after the deductible."]));
        assert_eq!(c[0]["after"], json!([]));
    }

    #[test]
    fn objects_made_in_the_editor_are_reported_whole_with_the_palette_as_opened() {
        let mut s = session();
        let pal = palette(&s.doc().unwrap().doc);
        assert!(pal["paragraphStyles"].as_array().unwrap().iter().any(|n| n == "[Basic Paragraph]"), "{pal}");
        assert!(made(&s.doc().unwrap().doc).is_empty());
        let f = s.execute("frame.create", &json!({"rect": [300, 100, 450, 160]})).unwrap()["id"].as_u64().unwrap();
        s.execute("text.placeCaret", &json!({"frame": f, "point": [310, 110]})).unwrap();
        s.execute("text.insert", &json!({"text": "Ask HR", "raw": true})).unwrap();
        let m = made(&s.doc().unwrap().doc);
        assert_eq!(m.len(), 1, "{m:?}");
        assert_eq!(m[0]["kind"], "text");
        assert_eq!(m[0]["bounds"], json!([300.0, 100.0, 150.0, 60.0]), "on its page");
        assert_eq!(m[0]["paragraphs"][0]["text"], "Ask HR");
        assert_eq!(m[0]["localFormatting"], false);
        // A size set on its text by hand is local formatting (the template's styles only).
        let sid = s.doc().unwrap().doc.stories.values().find(|st| st.text == "Ask HR").unwrap().id;
        s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 3})).unwrap();
        s.execute("type.char", &json!({"attrs": {"size": 30}})).unwrap();
        assert_eq!(made(&s.doc().unwrap().doc)[0]["localFormatting"], true);
    }

    #[test]
    fn a_delete_and_an_unknown_id_are_told_apart() {
        let mut s = session();
        let base = snapshot(&s.doc().unwrap().doc);
        let p = resolve(&s.doc().unwrap().doc, &json!({"sourceIds": ["rPhoto"]})).unwrap();
        s.execute("edit.clear", &p).unwrap();
        let now = snapshot(&s.doc().unwrap().doc);
        let c = changes(&base, &base, &now, 0);
        assert_eq!(c[0]["kind"], "delete");
        assert!(resolve(&s.doc().unwrap().doc, &json!({"sourceId": "rPhoto"})).unwrap_err().contains("no object"));
        assert!(commands(&json!([{"params": {}}])).is_err());
        assert_eq!(commands(&json!([{"command": "edit.undo"}])).unwrap(), vec![("edit.undo".to_string(), json!({}))]);
    }
}

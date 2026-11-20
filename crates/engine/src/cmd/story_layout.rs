//! Where a story's text printed: every composed line with its frame, page, column, position and
//! story byte range, the tables it holds, the Keep Options it couldn't honour, and the rectangles
//! of given text ranges. A query for tools that place or check text by what the layout did (an
//! outside build reading positions back instead of matching words in the exported PDF).

use designcraft_compose::{ComposedStory, FrameText};
use designcraft_doc::{Document, ItemId, SpreadRef, StoryId};
use designcraft_geom::{Affine, Point, Rect};
use serde_json::{Value, json};

use super::{CommandSpec, bad, cmd, has_doc};
use crate::{Result, Session};

/// Ranges one call may ask about.
const MAX_RANGES: usize = 10_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(query "story.layout", "Story Layout", [], None,
        "{story? | frame?, lines?: true, cells?: false, ranges?: [[start, end] story bytes]} → {story, length, overset: byte|null, frames: [{id, page}], lines: [{frame, page, column, para, range: [start, end], baseline, rect, slot, hyphenated, brokenWord, keepViolation, table?}], tables: [{table, sourceId?, anchor, frame, page, rect, first, last, cells?: [{row, column, page, rect, repeated?}]}], keepViolations: [{para, reason}], ranges: [{range, rects: [{frame, page, rect}]}]}; page is the 0-based document page, positions are points from that page's top-left corner, rect is a line's ink extent (start to end of its text, ascent to descent), slot the room it was set in (column or wrap segment), table the id of the table a glyph-less table line holds. A table entry is the part of the table one frame column shows (a table split over frames or pages has one per part), sourceId the table's Self in the IDML it was imported from; its cells are the ones that part prints, each once by its top-left grid position (a merged cell's rect covers its span), repeated when it is a header or footer row printed again in a continued part; cells are given only when asked for (`cells: true`)",
        has_doc, run)]
}

/// Where a frame's text lands: its transform from frame inner space to page space, and its page.
struct Placement {
    xf: Affine,
    page: Option<usize>,
}

fn placement(d: &Document, frame: ItemId) -> Option<Placement> {
    let loc = d.find(frame)?;
    let it = d.item(frame)?;
    let to_spread = d.parent_xf(&loc) * d.text_xf(it);
    let SpreadRef::Doc(si) = loc.spread else { return Some(Placement { xf: to_spread, page: None }) };
    let sp = d.spreads.get(si)?;
    let centre = d.parent_xf(&loc).transform_rect_bbox(it.bounds()).center();
    let Some(pi) = sp.page_at_x(centre.x) else { return Some(Placement { xf: to_spread, page: None }) };
    let origin = sp.pages.get(pi)?.bounds();
    Some(Placement { xf: Affine::translate((-origin.x0, -origin.y0)) * to_spread, page: Some(d.first_page_of_spread(si) + pi) })
}

fn r4(r: Rect) -> [f64; 4] {
    let round = |v: f64| (v * 1000.0).round() / 1000.0;
    [round(r.x0), round(r.y0), round(r.x1), round(r.y1)]
}

/// Rectangles of story bytes `start..end` in frame `ft`: one per line it touches (the glyphs in
/// the range), and a table fragment's whole box when its anchor is in the range.
fn range_rects(ft: &FrameText, start: usize, end: usize) -> Vec<Rect> {
    let mut out = Vec::new();
    for l in &ft.lines {
        if l.range.end < start || l.range.start >= end {
            continue;
        }
        let gs: Vec<_> = l.glyphs.iter().filter(|g| g.len > 0 && g.byte >= start && g.byte < end).collect();
        if let (Some(a), Some(b)) = (gs.first(), gs.last()) {
            let (x0, x1) = (a.x.min(b.x + b.adv), a.x.max(b.x + b.adv));
            out.push(Rect::new(x0, l.baseline - l.ascent, x1, l.baseline + l.descent));
        }
    }
    for t in ft.tables.iter().filter(|t| t.anchor >= start && t.anchor < end) {
        out.push(t.rect);
    }
    out
}

/// What [`layout`] reports besides tables and keep violations.
struct Want<'a> {
    lines: bool,
    cells: bool,
    ranges: &'a [(usize, usize)],
}

fn layout(d: &Document, sid: StoryId, cs: &ComposedStory, want: &Want) -> Value {
    let story = d.story(sid);
    let source_of = |table: u64| story.and_then(|st| st.tables.get(&table)).map(|t| t.source_id.as_str()).filter(|s| !s.is_empty());
    let places: Vec<Option<Placement>> = cs.frames.iter().map(|ft| placement(d, ft.frame)).collect();
    let page_of = |i: usize| places.get(i).and_then(|p| p.as_ref()).and_then(|p| p.page);
    let to_page = |i: usize, r: Rect| places.get(i).and_then(|p| p.as_ref()).map_or(r, |p| p.xf.transform_rect_bbox(r));
    let frames: Vec<Value> = cs.frames.iter().enumerate().map(|(i, ft)| json!({"id": ft.frame.0, "page": page_of(i)})).collect();
    let mut line_out = Vec::new();
    let mut tables = Vec::new();
    for (i, ft) in cs.frames.iter().enumerate() {
        for t in &ft.tables {
            let mut v = json!({"table": t.table, "anchor": t.anchor, "frame": ft.frame.0, "page": page_of(i),
                "rect": r4(to_page(i, t.rect)), "first": t.first, "last": t.last});
            if let Some(src) = source_of(t.table) {
                v["sourceId"] = json!(src);
            }
            if want.cells {
                let cells: Vec<Value> = t
                    .cells
                    .iter()
                    .map(|c| {
                        let mut cv = json!({"row": c.row, "column": c.col, "page": page_of(i), "rect": r4(to_page(i, c.rect))});
                        if c.repeated {
                            cv["repeated"] = json!(true);
                        }
                        cv
                    })
                    .collect();
                v["cells"] = json!(cells);
            }
            tables.push(v);
        }
        if !want.lines {
            continue;
        }
        for (li, l) in ft.lines.iter().enumerate() {
            let ink = l.glyphs.iter().filter(|g| g.visible).fold(None::<Rect>, |acc, g| {
                let r = Rect::new(g.x.min(g.x + g.adv), l.baseline - l.ascent, g.x.max(g.x + g.adv), l.baseline + l.descent);
                Some(acc.map_or(r, |a| a.union(r)))
            });
            let slot = Rect::new(l.x0, l.baseline - l.ascent, l.x1, l.baseline + l.descent);
            let baseline = places.get(i).and_then(|p| p.as_ref()).map_or(l.baseline, |p| (p.xf * Point::new(l.x0, l.baseline)).y);
            let mut v = json!({
                "frame": ft.frame.0, "page": page_of(i), "column": l.column, "para": l.para,
                "range": [l.range.start, l.range.end], "baseline": (baseline * 1000.0).round() / 1000.0,
                "rect": ink.map(|r| r4(to_page(i, r))), "slot": r4(to_page(i, slot)),
                "hyphenated": l.hyphenated, "brokenWord": l.broken_word, "keepViolation": l.keep_violation,
            });
            if let Some(t) = ft.tables.iter().find(|t| t.line == li) {
                v["table"] = json!(t.table);
                v["rect"] = json!(r4(to_page(i, t.rect)));
            }
            line_out.push(v);
        }
    }
    let range_out: Vec<Value> = want
        .ranges
        .iter()
        .map(|&(a, b)| {
            let rects: Vec<Value> = cs
                .frames
                .iter()
                .enumerate()
                .flat_map(|(i, ft)| range_rects(ft, a, b).into_iter().map(move |r| (i, ft.frame, r)).collect::<Vec<_>>())
                .map(|(i, frame, r)| json!({"frame": frame.0, "page": page_of(i), "rect": r4(to_page(i, r))}))
                .collect();
            json!({"range": [a, b], "rects": rects})
        })
        .collect();
    let keeps: Vec<Value> = cs.keep_violations.iter().map(|k| json!({"para": k.para, "reason": k.reason.name()})).collect();
    let mut out = json!({
        "story": sid.0, "length": cs.text_len, "overset": cs.overset_at, "frames": frames, "tables": tables,
        "keepViolations": keeps, "ranges": range_out,
    });
    if want.lines {
        out["lines"] = json!(line_out);
    }
    out
}

fn ranges_param(p: &Value) -> Result<Vec<(usize, usize)>> {
    let Some(v) = p.get("ranges") else { return Ok(Vec::new()) };
    let a = v.as_array().ok_or_else(|| bad("story.layout", "`ranges` is a list of [start, end]"))?;
    if a.len() > MAX_RANGES {
        return Err(bad("story.layout", format!("at most {MAX_RANGES} ranges")));
    }
    a.iter()
        .map(|r| {
            let pair = r.as_array().filter(|x| x.len() == 2).and_then(|x| Some((x.first()?.as_u64()?, x.get(1)?.as_u64()?)));
            let (s, e) = pair.ok_or_else(|| bad("story.layout", format!("a range is [start, end] in story bytes, not {r}")))?;
            let (s, e) = (usize::try_from(s).unwrap_or(usize::MAX), usize::try_from(e).unwrap_or(usize::MAX));
            if e < s {
                return Err(bad("story.layout", format!("range [{s}, {e}] ends before it starts")));
            }
            Ok((s, e))
        })
        .collect()
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let sid = super::text::story_of(s, p).ok_or_else(|| bad("story.layout", "no story: give `story` or `frame`"))?;
    let lines = p.get("lines").and_then(Value::as_bool).unwrap_or(true);
    let cells = p.get("cells").and_then(Value::as_bool).unwrap_or(false);
    let ranges = ranges_param(p)?;
    let st = s.doc()?;
    if st.doc.story(sid).is_none() {
        return Err(designcraft_doc::DocError::NoStory(sid).into());
    }
    let cs = s.cache.get(&st.doc, sid, None);
    Ok(layout(&st.doc, sid, &cs, &Want { lines, cells, ranges: &ranges }))
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::Session;

    fn layout(s: &mut Session, p: Value) -> Value {
        s.execute("story.layout", &p).unwrap()
    }

    /// Every printed line of a story threaded over two pages: its frame, page, column, paragraph
    /// and story bytes, in reading order, with positions from its page's top-left corner.
    #[test]
    fn lines_of_a_threaded_story_carry_frame_page_and_range() {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 2, "facingPages": false})).unwrap();
        let text = format!("First paragraph.\n{}", "word ".repeat(80));
        let a = s.execute("frame.create", &json!({"rect": [72, 72, 300, 120], "content": "text", "text": text, "caret": false})).unwrap();
        let pages = s.doc().unwrap().doc.page_count();
        assert_eq!(pages, 2);
        let (si, pi) = s.doc().unwrap().doc.page_loc(1).unwrap();
        let p1 = s.doc().unwrap().doc.spreads[si].pages[pi].bounds();
        let b = s
            .execute(
                "frame.create",
                &json!({"spread": si, "rect": [p1.x0 + 72.0, p1.y0 + 72.0, p1.x0 + 300.0, p1.y0 + 400.0], "content": "text", "caret": false}),
            )
            .unwrap();
        s.execute("text.thread", &json!({"from": a["id"], "to": b["id"]})).unwrap();
        let r = layout(&mut s, json!({"story": a["story"]}));
        assert_eq!(r["story"], a["story"]);
        assert_eq!(r["overset"], Value::Null);
        assert_eq!(r["frames"], json!([{"id": a["id"], "page": 0}, {"id": b["id"], "page": 1}]));
        let lines = r["lines"].as_array().unwrap();
        assert!(lines.len() > 4);
        // Reading order: ranges follow each other; the first line is the first paragraph's.
        assert_eq!((lines[0]["para"].clone(), lines[0]["range"].clone()), (json!(0), json!([0, 16])));
        for w in lines.windows(2) {
            assert!(w[0]["range"][1].as_u64() <= w[1]["range"][0].as_u64(), "{} then {}", w[0]["range"], w[1]["range"]);
        }
        let on = |page: u64| lines.iter().filter(|l| l["page"] == page).count();
        assert!(on(0) >= 2 && on(1) >= 2, "{} and {} lines", on(0), on(1));
        // Page coordinates: the first frame's lines sit inside it, the second's inside it on page 2,
        // both measured from their own page's corner.
        for l in lines {
            let slot = l["slot"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
            let base = l["baseline"].as_f64().unwrap();
            assert!(slot[0] >= 72.0 - 0.01 && slot[2] <= 300.0 + 0.01, "{l}");
            assert!(base > 72.0 && base < if l["page"] == 0 { 120.0 } else { 400.0 }, "{l}");
            assert_eq!(l["frame"], if l["page"] == 0 { a["id"].clone() } else { b["id"].clone() });
        }
    }

    /// Asked ranges come back as rectangles per line they print on; a table's anchor gives the
    /// table's box. Keep violations and broken words are reported with the lines.
    #[test]
    fn ranges_tables_and_faults() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let text = format!("{}\nEnd.", "word ".repeat(60));
        let r = s.execute("frame.create", &json!({"rect": [72, 72, 400, 160], "content": "text", "text": text, "caret": false})).unwrap();
        s.execute("object.textFrameOptions", &json!({"ids": [r["id"]], "columns": 2})).unwrap();
        s.execute("text.select", &json!({"story": r["story"], "anchor": 0, "focus": 0})).unwrap();
        s.execute("type.para", &json!({"keepLinesTogether": true, "keepAllLines": true})).unwrap();
        let out = layout(&mut s, json!({"frame": r["id"], "ranges": [[0, 300], [5, 9]]}));
        assert_eq!(out["keepViolations"], json!([{"para": 0, "reason": "keepAllLines"}]));
        let lines = out["lines"].as_array().unwrap();
        assert!(lines.iter().any(|l| l["column"] == 1) && lines.iter().filter(|l| l["para"] == 0).all(|l| l["keepViolation"] == true));
        let long = out["ranges"][0]["rects"].as_array().unwrap();
        let in_range = lines.iter().filter(|l| l["range"][0].as_u64().unwrap() < 300).count();
        assert_eq!(long.len(), in_range, "one rectangle per line the range prints on");
        let word = out["ranges"][1]["rects"].as_array().unwrap();
        assert_eq!(word.len(), 1);
        let w = word[0]["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
        assert!(w[0] > 72.0 && w[2] - w[0] > 10.0 && w[2] - w[0] < 40.0, "the second word: {w:?}");

        let t = s.execute("frame.create", &json!({"rect": [72, 300, 500, 700], "content": "text", "text": ""})).unwrap();
        s.execute("text.select", &json!({"story": t["story"], "anchor": 0, "focus": 0})).unwrap();
        let tid = s.execute("table.insert", &json!({"rows": 2, "cols": 2})).unwrap()["table"].clone();
        let out = layout(&mut s, json!({"story": t["story"], "ranges": [[0, 1]], "lines": false}));
        assert!(out.get("lines").is_none());
        let tables = out["tables"].as_array().unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!((tables[0]["table"].clone(), tables[0]["page"].clone()), (tid, json!(0)));
        assert_eq!(out["ranges"][0]["rects"][0]["rect"], tables[0]["rect"], "the anchor's range is the table's box");

        assert!(s.execute("story.layout", &json!({"story": t["story"], "ranges": [[5, 2]]})).is_err());
        assert!(s.execute("story.layout", &json!({"story": 99999})).is_err());
    }

    fn rect(v: &Value) -> [f64; 4] {
        let a: Vec<f64> = v.as_array().unwrap().iter().map(|x| x.as_f64().unwrap()).collect();
        [a[0], a[1], a[2], a[3]]
    }

    /// A table threaded over frames on two pages: a table entry per part, each with the cells it
    /// prints (row, column, page, rect in that page's space, inside the part's box), the header row
    /// printed again in the continued part marked repeated, and every body cell printed once.
    #[test]
    fn a_table_split_over_pages_gives_each_part_its_cells() {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 2, "facingPages": false})).unwrap();
        let a = s.execute("frame.create", &json!({"rect": [72, 72, 400, 300], "content": "text", "text": "", "caret": false})).unwrap();
        let (si, pi) = s.doc().unwrap().doc.page_loc(1).unwrap();
        let p1 = s.doc().unwrap().doc.spreads[si].pages[pi].bounds();
        let b = s
            .execute(
                "frame.create",
                &json!({"spread": si, "rect": [p1.x0 + 100.0, p1.y0 + 50.0, p1.x0 + 428.0, p1.y0 + 600.0], "content": "text", "caret": false}),
            )
            .unwrap();
        s.execute("text.thread", &json!({"from": a["id"], "to": b["id"]})).unwrap();
        let story = layout(&mut s, json!({"frame": a["id"], "lines": false}))["story"].clone();
        s.execute("text.select", &json!({"story": story, "anchor": 0, "focus": 0})).unwrap();
        let tid = s.execute("table.insert", &json!({"rows": 10, "cols": 3, "headerRows": 1})).unwrap()["table"].clone();
        s.execute("table.setRowHeight", &json!({"story": story, "table": tid, "rows": [0, 10], "height": 40, "mode": "exactly"})).unwrap();

        let out = layout(&mut s, json!({"story": story, "lines": false, "cells": true}));
        let parts = out["tables"].as_array().unwrap();
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!((parts[0]["page"].clone(), parts[1]["page"].clone()), (json!(0), json!(1)));
        assert_eq!((parts[0]["frame"].clone(), parts[1]["frame"].clone()), (a["id"].clone(), b["id"].clone()));
        assert!(parts.iter().all(|t| t["table"] == tid && t.get("sourceId").is_none()), "a table made here has no source id");
        let mut seen = std::collections::BTreeMap::new();
        for t in parts {
            let bx = rect(&t["rect"]);
            let cells = t["cells"].as_array().unwrap();
            assert!(!cells.is_empty());
            for c in cells {
                assert_eq!(c["page"], t["page"]);
                let r = rect(&c["rect"]);
                assert!(r[0] >= bx[0] - 0.01 && r[2] <= bx[2] + 0.01 && r[1] >= bx[1] - 0.01 && r[3] <= bx[3] + 0.01, "{c} in {bx:?}");
                assert!((r[3] - r[1] - 40.0).abs() < 0.01, "an exact row is 40pt: {c}");
                let (row, col) = (c["row"].as_u64().unwrap(), c["column"].as_u64().unwrap());
                if c.get("repeated").is_some() {
                    assert_eq!((row, c["repeated"].clone(), t["page"].clone()), (0, json!(true), json!(1)), "only the header repeats");
                } else {
                    *seen.entry((row, col)).or_insert(0) += 1;
                }
            }
            // The header leads each part.
            assert_eq!(cells[0]["row"], 0, "{t}");
        }
        assert_eq!(seen.len(), 11 * 3, "every cell of the 11 rows printed");
        assert!(seen.values().all(|n| *n == 1), "each once");
        // Page space: the second part sits in frame B, measured from page 2's corner.
        let second = rect(&parts[1]["cells"][0]["rect"]);
        assert!((second[0] - 100.0).abs() < 1.0 && (second[1] - 50.0).abs() < 8.0, "{second:?}");
        // Cells come only when asked for, so a caller that doesn't ask gets the answer it got before.
        for p in [json!({"story": story, "lines": false}), json!({"story": story, "lines": false, "cells": false})] {
            let out = layout(&mut s, p);
            assert!(out["tables"].as_array().unwrap().iter().all(|t| t.get("cells").is_none()), "{out}");
        }
    }

    /// A table opened from IDML reports the `Self` it was imported with in story.layout, table.get
    /// and document.inspect, and the build says so in app.capabilities.
    #[test]
    fn an_imported_table_reports_its_idml_self() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let t = s.execute("frame.create", &json!({"rect": [72, 72, 500, 500], "content": "text", "text": "", "caret": false})).unwrap();
        s.execute("text.select", &json!({"story": t["story"], "anchor": 0, "focus": 0})).unwrap();
        s.execute("table.insert", &json!({"rows": 2, "cols": 2})).unwrap();
        let b64 = s.execute("file.exportIdml", &json!({})).unwrap()["base64"].as_str().unwrap().to_string();
        s.execute("file.openIdml", &json!({"base64": b64, "name": "again.idml"})).unwrap();
        let ins = s.execute("document.inspect", &json!({})).unwrap();
        let story = ins["stories"].as_array().unwrap().iter().find(|x| !x["tables"].as_array().unwrap().is_empty()).unwrap().clone();
        let table = &story["tables"][0];
        let src = table["sourceId"].as_str().expect("an imported table's Self").to_string();
        assert!(!src.is_empty());
        assert_eq!((table["rows"].clone(), table["columns"].clone()), (json!(2), json!(2)));
        let out = layout(&mut s, json!({"story": story["id"], "lines": false, "cells": true}));
        assert_eq!(out["tables"][0]["sourceId"], json!(src));
        assert_eq!(out["tables"][0]["table"], table["id"]);
        assert_eq!(out["tables"][0]["cells"].as_array().unwrap().len(), 4);
        let got = s.execute("table.get", &json!({"story": story["id"], "table": table["id"]})).unwrap();
        assert_eq!(got["sourceId"], json!(src));

        let caps = s.execute("app.capabilities", &json!({})).unwrap();
        let names: Vec<&str> = caps["capabilities"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
        assert!(names.contains(&"story.layout.cells") && names.contains(&"table.sourceId"), "{names:?}");
        assert!(crate::capabilities::has("table.sourceId") && !crate::capabilities::has("nothing"));
    }
}

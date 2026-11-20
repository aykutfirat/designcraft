//! A copy never takes the IDML `Self` its original was imported with: after paste, Duplicate, a copying
//! move, a duplicated spread or a linked story, each kept `Self` belongs to one object, export writes
//! every `Self` once, and the originals keep theirs through export and import.

use std::collections::{BTreeMap, HashSet};
use std::io::Read;

use designcraft_doc::Document;
use serde_json::{Value, json};

use crate::Session;

/// Every imported `Self` the document holds, with what holds it: items (anchored ones and groups'
/// members too), stories and tables.
fn sources(d: &Document) -> Vec<(String, String)> {
    let mut out = Vec::new();
    fn item(it: &designcraft_doc::Item, out: &mut Vec<(String, String)>) {
        if !it.source_id.is_empty() {
            out.push((it.source_id.clone(), format!("item {}", it.id.0)));
        }
        for c in it.children() {
            item(c, out);
        }
    }
    for sp in d.parents.iter().chain(d.spreads.iter()) {
        for it in &sp.items {
            item(it, &mut out);
        }
    }
    for st in d.stories.values() {
        if !st.source_id.is_empty() {
            out.push((st.source_id.clone(), format!("story {}", st.id.0)));
        }
        for t in st.tables.values() {
            if !t.source_id.is_empty() {
                out.push((t.source_id.clone(), format!("table {} of story {}", t.id, st.id.0)));
            }
        }
        for o in &st.objects {
            item(&o.item, &mut out);
        }
    }
    out
}

/// Kept ids held by more than one object.
fn shared(d: &Document) -> BTreeMap<String, Vec<String>> {
    let mut by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, what) in sources(d) {
        by.entry(id).or_default().push(what);
    }
    by.retain(|_, v| v.len() > 1);
    by
}

fn export(s: &mut Session) -> Vec<u8> {
    let r = s.execute("file.exportIdml", &json!({})).unwrap();
    crate::cmd::base64_decode(r["base64"].as_str().unwrap())
}

/// `Self` ids written more than once in an IDML package.
fn duplicate_selfs(bytes: &[u8]) -> Vec<String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut seen = HashSet::new();
    let mut dups = Vec::new();
    for i in 0..z.len() {
        let mut f = z.by_index(i).unwrap();
        if !f.name().ends_with(".xml") {
            continue;
        }
        let mut xml = String::new();
        f.read_to_string(&mut xml).unwrap();
        for id in xml.split(" Self=\"").skip(1).filter_map(|r| r.split('"').next()) {
            if !seen.insert(id.to_string()) {
                dups.push(id.to_string());
            }
        }
    }
    dups
}

fn reopen(s: &mut Session, bytes: &[u8]) {
    let b64 = crate::cmd::base64_encode(bytes);
    s.execute("file.openIdml", &json!({"base64": b64, "name": "again.idml"})).unwrap();
}

/// A document with two stories (the second holding a table), a rectangle and a group, opened from the
/// IDML DesignCraft wrote for it, so each object carries the `Self` it was imported with.
fn imported() -> Session {
    let mut s = Session::new();
    s.execute("file.new", &json!({"pages": 2, "facingPages": false})).unwrap();
    s.execute("frame.create", &json!({"rect": [72, 72, 500, 200], "content": "text", "text": "First story", "caret": false})).unwrap();
    let t = s.execute("frame.create", &json!({"rect": [72, 300, 500, 600], "content": "text", "text": "", "caret": false})).unwrap();
    s.execute("text.select", &json!({"story": t["story"], "anchor": 0, "focus": 0})).unwrap();
    s.execute("table.insert", &json!({"rows": 2, "cols": 2})).unwrap();
    let a = s.execute("frame.create", &json!({"rect": [10, 10, 40, 40]})).unwrap();
    let b = s.execute("frame.create", &json!({"rect": [50, 10, 80, 40]})).unwrap();
    s.execute("frame.create", &json!({"rect": [90, 10, 120, 40]})).unwrap();
    s.execute("selection.set", &json!({"ids": [a["id"], b["id"]]})).unwrap();
    s.execute("object.group", &json!({})).unwrap();
    let bytes = export(&mut s);
    reopen(&mut s, &bytes);
    let d = &s.doc().unwrap().doc;
    assert!(sources(d).iter().any(|(_, w)| w.starts_with("table")), "the table came back with its Self");
    s
}

fn doc(s: &Session) -> &Document {
    &s.doc().unwrap().doc
}

/// The story holding the table, and every other story.
fn stories(s: &Session) -> (u64, Vec<u64>) {
    let d = doc(s);
    let with = d.stories.values().find(|st| !st.tables.is_empty()).unwrap().id.0;
    (with, d.stories.keys().map(|k| k.0).filter(|k| *k != with).collect())
}

/// Each kept `Self` held once, every `Self` written once, and the originals keeping theirs through
/// export and import.
fn assert_unique_and_kept(s: &mut Session, what: &str, before: &[(String, String)]) {
    let d = doc(s).clone();
    assert!(shared(&d).is_empty(), "{what}: kept ids held twice {:?}", shared(&d));
    for (id, holder) in before {
        assert!(sources(&d).iter().any(|(i, h)| i == id && h == holder), "{what}: {holder} lost {id}");
    }
    let bytes = export(s);
    assert!(duplicate_selfs(&bytes).is_empty(), "{what}: written twice {:?}", duplicate_selfs(&bytes));
    let back = designcraft_idml::import_idml(&bytes).unwrap();
    let again: HashSet<String> = sources(&back).into_iter().map(|(i, _)| i).collect();
    for (id, _) in before {
        assert!(again.contains(id), "{what}: {id} lost through export and import");
    }
    assert!(duplicate_selfs(&designcraft_idml::export_idml(&back)).is_empty(), "{what}: a second export repeats an id");
}

/// The table's story, by its kept id, still holds the kept table after a reimport.
fn table_stays_with_its_story(bytes: &[u8], story_self: &str, table_self: &str) {
    let back = designcraft_idml::import_idml(bytes).unwrap();
    let st = back.stories.values().find(|st| st.source_id == story_self).unwrap();
    assert!(st.tables.values().any(|t| t.source_id == table_self), "the original table keeps {table_self}");
}

#[test]
fn pasting_a_table_into_an_earlier_story_leaves_its_self_with_the_original() {
    let mut s = imported();
    let before = sources(doc(&s));
    let (with, others) = stories(&s);
    let story_self = doc(&s).stories.values().find(|st| st.id.0 == with).unwrap().source_id.clone();
    let table_self = doc(&s).stories.values().find(|st| st.id.0 == with).unwrap().tables.values().next().unwrap().source_id.clone();
    let len = doc(&s).stories.values().find(|st| st.id.0 == with).unwrap().text.len();
    s.execute("text.select", &json!({"story": with, "anchor": 0, "focus": len})).unwrap();
    s.execute("edit.copy", &json!({})).unwrap();
    for to in others.iter().copied().chain([with]) {
        s.execute("text.select", &json!({"story": to, "anchor": 0, "focus": 0})).unwrap();
        s.execute("edit.paste", &json!({})).unwrap();
    }
    assert!(others.iter().any(|o| *o < with), "a story walked before the original got the copy");
    let tables: usize = doc(&s).stories.values().map(|st| st.tables.len()).sum();
    assert!(tables > others.len(), "the copies landed: {tables} tables");
    assert_unique_and_kept(&mut s, "text paste", &before);
    let bytes = export(&mut s);
    table_stays_with_its_story(&bytes, &story_self, &table_self);
}

#[test]
fn every_copy_path_leaves_each_kept_self_with_its_original() {
    let mut s = imported();
    let before = sources(doc(&s));
    let (with, _) = stories(&s);
    let frame = doc(&s).stories.values().find(|st| st.id.0 == with).unwrap().frames[0].0;
    let all: Vec<Value> = doc(&s).spreads[0].items.iter().map(|i| json!(i.id.0)).collect();
    let steps: Vec<(&str, Value)> = vec![
        ("selection.set", json!({"ids": all})),
        ("edit.duplicate", json!({})),
        ("transform.move", json!({"ids": [frame], "copy": true, "toSpread": {"kind": "doc", "index": 1}, "dx": 0, "dy": 0})),
        ("layout.pages.duplicateSpread", json!({"spread": 0, "atEnd": true})),
        ("selection.set", json!({"ids": all})),
        ("edit.copy", json!({})),
        ("edit.paste", json!({"spread": 1})),
        ("story.placeAndLink", json!({"story": with, "rect": [72, 72, 300, 300], "spread": 1})),
    ];
    for (cmd, p) in steps {
        s.execute(cmd, &p).unwrap_or_else(|e| panic!("{cmd}: {e}"));
        if !cmd.starts_with("selection") && cmd != "edit.copy" {
            assert_unique_and_kept(&mut s, cmd, &before);
        }
    }
    // Items copied, then pasted into text: anchored copies.
    s.execute("selection.set", &json!({"ids": [all[2]]})).unwrap();
    s.execute("edit.copy", &json!({})).unwrap();
    let first = *doc(&s).stories.keys().next().unwrap();
    s.execute("text.select", &json!({"story": first.0, "anchor": 0, "focus": 0})).unwrap();
    s.execute("edit.paste", &json!({})).unwrap();
    assert!(doc(&s).stories.values().any(|st| !st.objects.is_empty()), "the item pasted as an anchored object");
    assert_unique_and_kept(&mut s, "paste into text", &before);
}

/// A frame made in a story's text after import (an anchored object) whose id spells a kept `Self` is
/// written under a fresh id.
#[test]
fn a_new_anchored_frame_never_takes_a_kept_self() {
    let mut s = imported();
    let before = sources(doc(&s));
    let (with, others) = stories(&s);
    // New frames until one's id spells a kept id, then anchored into a story.
    let kept: HashSet<String> = before.iter().map(|(i, _)| i.clone()).collect();
    let mut hit = None;
    for _ in 0..512 {
        let f = s.execute("frame.create", &json!({"rect": [10, 10, 20, 20]})).unwrap();
        let id = f["id"].as_u64().unwrap();
        if kept.contains(&format!("u{id:x}")) {
            hit = Some(id);
            break;
        }
    }
    let id = hit.expect("a new frame's id spells a kept Self");
    s.execute("anchored.insert", &json!({"ids": [id], "story": others.first().copied().unwrap_or(with), "pos": 0, "position": "inline"})).unwrap();
    assert_unique_and_kept(&mut s, "anchored frame", &before);
}

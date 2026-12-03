//! Type › Find/Replace Font: the fonts a document uses (missing ones flagged) and replacing one
//! font with another everywhere — local formatting and style definitions.

use std::collections::BTreeMap;
use std::sync::Arc;

use designcraft_doc::{CharAttrs, Document, Story, Styles};
use designcraft_fonts::{FontSource, ScopedFonts};
use serde_json::{Value, json};

use super::{CommandSpec, bad, cmd, has_doc, str_param};
use crate::{Result, Session};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "font.list", "Fonts in Document", [], None, "{pages?: false} → [{family, style, characters, labelCharacters (of them, in list labels: bullets and numbers), missing, styleMissing, source: bundled|installed|document|added (null when missing), matchStatus: exact|styleSubstitute|missing, resolvedFamily, resolvedStyle, replacementFamily, replacementStyle, pages (with pages: true): the document pages its text is placed on, 0-based as preflight's (text on a parent page: every page that shows it; in a cell or a footnote: its frame's page; overset: none)}] (missing first)", has_doc, |s, p| {
            if p.get("pages").and_then(Value::as_bool).unwrap_or(false) {
                return Ok(Value::Array(list_with_pages(s)?));
            }
            Ok(Value::Array(list(&s.doc()?.doc)))
        }),
        cmd!(
            "font.replace",
            "Find/Replace Font…",
            ["Type"],
            None,
            "{family, style?, toFamily, toStyle?, redefineStyles?: true} — replaces the font in text and (by default) in paragraph and character styles; a style is matched by its font with what it inherits through Based On, and every other style and all other text keep the font they had, so a family can be replaced one style at a time in any order",
            has_doc,
            replace
        ),
    ]
}

/// Every story's text, including table cells and footnotes.
pub(super) fn for_each_story(d: &Document, f: &mut dyn FnMut(&Story)) {
    let mut pending: Vec<&Story> = d.stories.values().map(AsRef::as_ref).collect();
    while let Some(st) = pending.pop() {
        f(st);
        pending.extend(st.tables.values().flat_map(|t| t.cells.iter().map(|c| &c.text)));
        pending.extend(st.notes.iter().chain(&st.endnotes).map(|n| &n.text));
    }
}

/// Effective document font use shared by the command layer and preflight.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UsedFont {
    pub family: String,
    pub style: String,
    pub characters: usize,
    /// Of [`Self::characters`], those of list labels (bullets and numbers).
    pub label_characters: usize,
    pub missing: bool,
    pub style_missing: bool,
    pub source: Option<&'static str>,
    pub match_status: &'static str,
    pub resolved_family: String,
    pub resolved_style: String,
    pub replacement_family: String,
    pub replacement_style: String,
}

fn list(d: &Document) -> Vec<Value> {
    used_fonts(d).into_iter().map(|font| json!(font)).collect()
}

/// [`list`], each font with the document pages its text is placed on (`font.list {pages: true}`).
fn list_with_pages(s: &Session) -> Result<Vec<Value>> {
    let d = &s.doc()?.doc;
    let mut pages = font_pages(s, d);
    Ok(used_fonts(d)
        .into_iter()
        .map(|font| {
            let on = pages.remove(&(font.family.clone(), font.style.clone())).unwrap_or_default();
            let mut v = json!(font);
            if let Value::Object(m) = &mut v {
                m.insert("pages".into(), json!(on));
            }
            v
        })
        .collect())
}

/// One stretch of a story's text, or one list label, and the font it asks for.
struct Asked {
    /// Story bytes; a list label's are empty, at the start of its paragraph.
    range: std::ops::Range<usize>,
    /// A list label's text (in a composite font, one character of it).
    label: Option<String>,
    family: String,
    style: String,
}

impl Asked {
    /// The characters set in this font.
    fn text<'a>(&'a self, st: &'a Story) -> &'a str {
        self.label.as_deref().unwrap_or_else(|| st.text.get(self.range.clone()).unwrap_or(""))
    }
}

/// The font each stretch of a story's text asks for, in text order, each paragraph's list label
/// (bullet or number, as layout sets it) first. A composite font gives each character the font
/// its entry names (a character it has no entry for asks for none), and an empty paragraph asks
/// for its font with an empty range at its start.
fn asked_fonts(d: &Document, db: &ScopedFonts<'_>, st: &Story) -> Vec<Asked> {
    let mut out = Vec::new();
    let labels = designcraft_compose::list_labels(d, db, st);
    let mut ask = |range: std::ops::Range<usize>, label: Option<&str>, family: &str, style: &str| {
        let Some(f) = d.styles.composite_font(family) else {
            out.push(Asked { range, label: label.map(str::to_string), family: family.to_string(), style: style.to_string() });
            return;
        };
        let text = label.unwrap_or_else(|| st.text.get(range.clone()).unwrap_or(""));
        for (i, c) in text.char_indices() {
            if let Some(e) = f.entry(c) {
                let range = if label.is_some() { range.clone() } else { range.start + i..range.start + i + c.len_utf8() };
                out.push(Asked { range, label: label.map(|_| c.to_string()), family: e.family.clone(), style: e.style.clone() });
            }
        }
    };
    for (pi, r) in st.para_ranges().iter().enumerate() {
        let Some(para) = st.paras.get(pi) else { continue };
        if let Some(label) = labels.get(pi).and_then(Option::as_ref) {
            ask(r.start..r.start, Some(&label.text), &label.chars.font_family, &label.chars.font_style);
        }
        let (_, base) = d.styles.resolve_para(para);
        for (rr, fmt) in st.runs() {
            let start = rr.start.max(r.start);
            let end = rr.end.min(r.end).max(start);
            if start == end && !(r.is_empty() && rr.contains(&r.start)) {
                continue;
            }
            let p = d.styles.resolve_char(&base, fmt);
            ask(start..end, None, &p.font_family, &p.font_style);
        }
    }
    out
}

/// The document pages (0-based) each font's text is placed on, by family and style as
/// [`asked_fonts`] names them: text in a frame on its frame's pages, in a table cell or a footnote
/// on the pages of the frame that holds it; overset text on none.
fn font_pages(s: &Session, d: &Document) -> BTreeMap<(String, String), Vec<usize>> {
    let mut on: BTreeMap<(String, String), std::collections::BTreeSet<usize>> = BTreeMap::new();
    let mut frame_pages: std::collections::HashMap<designcraft_doc::ItemId, Vec<usize>> = std::collections::HashMap::new();
    let db = designcraft_fonts::FontDb::global().scoped(d.font_scope);
    for st in d.stories.values() {
        let cs = s.cache.get(d, st.id, None);
        let asked = asked_fonts(d, &db, st);
        for f in &cs.frames {
            let pages = frame_pages.entry(f.frame).or_insert_with(|| pages_showing(s, d, f.frame));
            if !pages.is_empty() {
                place(d, &db, st, &asked, f, pages, 0, &mut on);
            }
        }
    }
    on.into_iter().map(|(font, pages)| (font, pages.into_iter().collect())).collect()
}

/// How deep cells and footnotes nest in one another before [`place`] stops following them.
const NESTED_TEXT_DEPTH: usize = 16;

/// Puts `pages` on the fonts of a story's text composed in one frame (`asked`: the story's
/// [`asked_fonts`]), and of the text of the table cells and footnotes placed in it. A list label
/// is on the pages of the frame its paragraph starts in.
#[allow(clippy::too_many_arguments)]
fn place(
    d: &Document,
    db: &ScopedFonts<'_>,
    st: &Story,
    asked: &[Asked],
    f: &designcraft_compose::FrameText,
    pages: &[usize],
    depth: usize,
    on: &mut BTreeMap<(String, String), std::collections::BTreeSet<usize>>,
) {
    if depth > NESTED_TEXT_DEPTH {
        return;
    }
    let shown = &f.range;
    for a in asked {
        let r = &a.range;
        let placed = if r.is_empty() { shown.contains(&r.start) } else { r.start < shown.end && shown.start < r.end };
        if placed {
            on.entry((a.family.clone(), a.style.clone())).or_default().extend(pages.iter().copied());
        }
    }
    for t in &f.tables {
        let Some(table) = st.tables.get(&t.table) else { continue };
        for c in &t.cells {
            let Some(cell) = table.cell(c.row, c.col) else { continue };
            let asked = asked_fonts(d, db, &cell.text);
            for cf in &c.text.frames {
                place(d, db, &cell.text, &asked, cf, pages, depth + 1, on);
            }
        }
    }
    for n in &f.notes {
        let Some(note) = st.notes.get(n.index).filter(|note| note.id == n.id) else { continue };
        let asked = asked_fonts(d, db, &note.text);
        for nf in &n.text.frames {
            place(d, db, &note.text, &asked, nf, pages, depth + 1, on);
        }
    }
}

/// The document pages (0-based) a composed frame shows on: for a frame on a document spread (or
/// anchored in one's text) the page under it, as preflight reports it; for one on a parent spread
/// every page that shows the parent page it sits on and has not overridden it.
fn pages_showing(s: &Session, d: &Document, frame: designcraft_doc::ItemId) -> Vec<usize> {
    let Some((outer, page)) = super::preflight::overset_location(s, frame) else { return Vec::new() };
    if let Some(page) = page {
        return vec![page];
    }
    let Some(loc) = d.find(outer) else { return Vec::new() };
    let designcraft_doc::SpreadRef::Parent(pi) = loc.spread else { return Vec::new() };
    let Some(parent) = d.parents.get(pi) else { return Vec::new() };
    // A parent item belongs to the parent page its top-level item sits on, as export draws it.
    let Some(top) = loc.path.first().and_then(|&i| parent.items.get(i)) else { return Vec::new() };
    let ppage = if parent.pages.len() > 1 { parent.page_at_x(top.bounds().center().x) } else { Some(0) };
    let Some(ppage) = ppage else { return Vec::new() };
    d.pages()
        .filter(|&(abs, si, pg)| {
            pg.show_parent_items
                && !pg.overridden.contains(&top.id)
                && d.shown_parent_pages(designcraft_doc::SpreadRef::Doc(si), abs.saturating_sub(d.first_page_of_spread(si))).contains(&(pi, ppage))
        })
        .map(|(abs, ..)| abs)
        .collect()
}

pub(super) fn used_fonts(d: &Document) -> Vec<UsedFont> {
    let db = designcraft_fonts::FontDb::global().scoped(d.font_scope);
    // (characters, of them in list labels, the distinct characters)
    let mut used: BTreeMap<(String, String), (usize, usize, std::collections::BTreeSet<char>)> = BTreeMap::new();
    for_each_story(d, &mut |st| {
        for a in asked_fonts(d, &db, st) {
            let text = a.text(st);
            let entry = used.entry((a.family.clone(), a.style.clone())).or_default();
            let n = text.chars().count();
            entry.0 += n;
            if a.label.is_some() {
                entry.1 += n;
            }
            entry.2.extend(text.chars());
        }
    });
    let mut out: Vec<UsedFont> = used
        .into_iter()
        .map(|((family, style), (n, labels, characters))| {
            let missing = !db.has_family(&family);
            let style_missing = !missing && !db.has_style(&family, &style);
            let resolved = db.face(&family, &style);
            let characters: Vec<char> = characters.into_iter().filter(|c| !('\u{E000}'..='\u{E1FF}').contains(c)).collect();
            let replacement = db.replacement_face(&family, &style, &characters);
            let source = (!missing).then(|| match db.face(&family, &style).source {
                FontSource::Bundled => "bundled",
                FontSource::Installed(_) => "installed",
                FontSource::Document(_) => "document",
                FontSource::Memory => "added",
            });
            UsedFont {
                family,
                style,
                characters: n,
                label_characters: labels,
                missing,
                style_missing,
                source,
                match_status: if missing {
                    "missing"
                } else if style_missing {
                    "styleSubstitute"
                } else {
                    "exact"
                },
                resolved_family: resolved.family.clone(),
                resolved_style: resolved.style.clone(),
                replacement_family: replacement.family.clone(),
                replacement_style: replacement.style.clone(),
            }
        })
        .collect();
    out.sort_by_key(|font| !(font.missing || font.style_missing));
    out
}

/// Sets a style's own font family and style where given; true when either was set.
fn set_font(a: &mut CharAttrs, family: Option<String>, style: Option<String>) -> bool {
    let changed = family.is_some() || style.is_some();
    if let Some(f) = family {
        a.font_family = Some(f);
    }
    if let Some(s) = style {
        a.font_style = Some(s);
    }
    changed
}

/// The length of a character style's Based On chain (cycle-safe): a style comes after every style
/// it is based on when styles are sorted by it.
fn char_depth(st: &Styles, name: &str) -> usize {
    let mut seen: Vec<&str> = Vec::new();
    let mut cur = st.char_style(name);
    while let Some(cs) = cur {
        if seen.len() >= 32 || seen.contains(&cs.name.as_str()) {
            break;
        }
        seen.push(cs.name.as_str());
        cur = cs.based_on.as_deref().and_then(|b| st.char_style(b));
    }
    seen.len()
}

/// What a font replacement changes: the font it finds and the one it puts in its place.
struct Replacement<'a> {
    family: &'a str,
    /// Only this style of the family, when given.
    style: Option<&'a str>,
    to_family: &'a str,
    to_style: Option<&'a str>,
    db: &'a designcraft_fonts::ScopedFonts<'a>,
}

impl Replacement<'_> {
    /// Is a font with this family and style (None: a character style that leaves it to the
    /// paragraph) the one replaced?
    fn finds(&self, family: &str, style: Option<&str>) -> bool {
        family.eq_ignore_ascii_case(self.family) && self.style.is_none_or(|s| style.is_some_and(|x| x.eq_ignore_ascii_case(s)))
    }

    /// The replacement's style for a replaced style: the one asked for, or the family's nearest.
    fn style_for(&self, style: &str) -> String {
        self.to_style.map_or_else(|| self.db.face(self.to_family, style).style.clone(), str::to_string)
    }

    /// The font a style or run should have: the replacement when it had the replaced font, else
    /// the font it had.
    fn target(&self, family: &str, style: &str) -> (String, String) {
        if self.finds(family, Some(style)) { (self.to_family.to_string(), self.style_for(style)) } else { (family.to_string(), style.to_string()) }
    }

    /// Redefines paragraph and character styles: a style whose font, with what it inherits
    /// through Based On, is the replaced one gets the replacement, and every other style keeps the
    /// font it had. So a style that sets only a font style ("900") is matched by the family its
    /// parent gives it, and a style whose parent is replaced but that had another font keeps it,
    /// whatever order the styles of a family are replaced in. Parents go first, so a style its
    /// parent's change already covers is left as it is. Returns the styles changed.
    fn redefine(&self, st: &mut Styles, was: &Styles) -> usize {
        let mut changed = 0;
        let mut order: Vec<(usize, String)> = was.paragraph.iter().map(|ps| (was.para_chain(&ps.name).len(), ps.name.clone())).collect();
        order.sort_by_key(|(depth, _)| *depth);
        let mut seen = std::collections::BTreeSet::new();
        for (_, name) in order {
            if !seen.insert(name.clone()) {
                continue;
            }
            let old = was.resolve_para_style(&name).1;
            let (family, style) = self.target(&old.font_family, &old.font_style);
            let now = st.resolve_para_style(&name).1;
            let Some(ps) = st.para_mut(&name) else { continue };
            changed +=
                usize::from(set_font(&mut ps.chars, (now.font_family != family).then_some(family), (now.font_style != style).then_some(style)));
        }
        // A character style sets only what its chain sets: one that sets no family or no style
        // takes it from the paragraph, and still does after the replacement.
        let mut order: Vec<(usize, String)> = was.character.iter().map(|cs| (char_depth(was, &cs.name), cs.name.clone())).collect();
        order.sort_by_key(|(depth, _)| *depth);
        let mut seen = std::collections::BTreeSet::new();
        for (_, name) in order {
            if !seen.insert(name.clone()) {
                continue;
            }
            let old = was.char_style_attrs(&name);
            let Some(old_family) = old.font_family.as_deref() else { continue };
            let found = self.finds(old_family, old.font_style.as_deref());
            let family = if found { self.to_family.to_string() } else { old_family.to_string() };
            let style = old.font_style.as_deref().map(|s| if found { self.style_for(s) } else { s.to_string() });
            let now = st.char_style_attrs(&name);
            let family = (now.font_family.as_deref() != Some(family.as_str())).then_some(family);
            let style = style.filter(|s| now.font_style.as_deref() != Some(s.as_str()));
            let Some(cs) = st.char_style_mut(&name) else { continue };
            changed += usize::from(set_font(&mut cs.chars, family, style));
        }
        changed
    }
}

fn replace(s: &mut Session, p: &Value) -> Result<Value> {
    let family = str_param(p, "family").ok_or_else(|| bad("font.replace", "missing family"))?.to_string();
    let style = str_param(p, "style").map(str::to_string);
    let to_family = str_param(p, "toFamily").ok_or_else(|| bad("font.replace", "missing toFamily"))?.to_string();
    let to_style = str_param(p, "toStyle").map(str::to_string);
    let db = designcraft_fonts::FontDb::global().scoped(s.doc()?.doc.font_scope);
    if family.trim().is_empty() || to_family.trim().is_empty() || !db.has_family(&to_family) {
        return Err(bad("font.replace", "Choose an available replacement font family"));
    }
    if let Some(style) = &to_style
        && !db.has_style(&to_family, style)
    {
        return Err(bad("font.replace", "Choose an available replacement font style"));
    }
    let resolved = db.face(&to_family, to_style.as_deref().or(style.as_deref()).unwrap_or("Regular"));
    if resolved.is_placeholder() {
        return Err(bad("font.replace", "A placeholder font cannot replace document text"));
    }
    let to_family = resolved.family.clone();
    let to_style = (to_style.is_some() || style.is_some()).then(|| resolved.style.clone());
    let styles_too = p.get("redefineStyles").and_then(Value::as_bool).unwrap_or(true);
    let rep = Replacement { family: &family, style: style.as_deref(), to_family: &to_family, to_style: to_style.as_deref(), db: &db };
    s.edit(|d, _| {
        let mut changed = 0usize;
        // Text is matched by the font it had with the original styles; the styles are redefined
        // first, so text that takes the replacement from its redefined style needs no override.
        let original_styles = d.styles.clone();
        if styles_too {
            let st = d.styles_mut();
            changed += rep.redefine(st, &original_styles);
            for f in &mut st.composite_fonts {
                for e in &mut f.entries {
                    if rep.finds(&e.family, Some(&e.style)) {
                        e.family.clone_from(&to_family);
                        e.style = db.face(&to_family, to_style.as_deref().unwrap_or(&e.style)).style.clone();
                        changed += 1;
                    }
                }
            }
        }
        let styles = d.styles.clone();
        let ids: Vec<_> = d.stories.keys().copied().collect();
        for sid in ids {
            let Some(st) = d.story_mut(sid) else { continue };
            let mut pending = vec![st];
            while let Some(st) = pending.pop() {
                let mut ranges = Vec::new();
                for (pi, paragraph) in st.para_ranges().iter().enumerate() {
                    let Some(format) = st.paras.get(pi) else { continue };
                    let (_, was_base) = original_styles.resolve_para(format);
                    let (_, now_base) = styles.resolve_para(format);
                    for (run, format) in st.runs() {
                        let start = run.start.max(paragraph.start);
                        // An empty paragraph still uses its paragraph-break character's font.
                        let end = if paragraph.is_empty() && run.contains(&paragraph.start) {
                            st.text.get(start..).and_then(|tail| tail.chars().next()).map_or(start, |c| start.saturating_add(c.len_utf8()))
                        } else {
                            run.end.min(paragraph.end)
                        };
                        if start >= end {
                            continue;
                        }
                        // Text with the replaced font gets the replacement, and other text keeps its
                        // font where a redefined style would change it.
                        let was = original_styles.resolve_char(&was_base, format);
                        let (family, style) = rep.target(&was.font_family, &was.font_style);
                        let now = styles.resolve_char(&now_base, format);
                        let family = (now.font_family != family).then_some(family);
                        let style = (now.font_style != style).then_some(style);
                        if family.is_some() || style.is_some() {
                            ranges.push((start..end, family, style));
                        }
                    }
                }
                for (range, family, style) in ranges {
                    st.format_chars(range, |format| {
                        if let Some(f) = &family {
                            format.over.font_family = Some(f.clone());
                        }
                        if let Some(s) = &style {
                            format.over.font_style = Some(s.clone());
                        }
                    });
                    changed += 1;
                }
                pending.extend(st.tables.values_mut().flat_map(|t| Arc::make_mut(t).cells.iter_mut().map(|c| &mut c.text)));
                pending.extend(st.notes.iter_mut().chain(&mut st.endnotes).map(|n| &mut Arc::make_mut(n).text));
            }
        }
        Ok(json!({"changed": changed}))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_resolves_inherited_family_and_style_and_rejects_missing_targets() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        s.execute("frame.create", &json!({"rect": [0,0,200,200], "content":"text", "text":"Inherited\n\nEnd"})).unwrap();
        let d = Arc::make_mut(&mut s.doc_mut().unwrap().doc);
        let sid = *d.stories.keys().next().unwrap();
        let story = d.story_mut(sid).unwrap();
        for para in &mut story.paras {
            para.chars.font_family = Some("Unavailable Family".into());
        }
        let before = s.execute("font.list", &json!({})).unwrap();
        let style = before[0]["style"].clone();
        assert!(s.execute("font.replace", &json!({"family":"Unavailable Family", "toFamily":"Also Missing"})).is_err());
        assert_eq!(before, s.execute("font.list", &json!({})).unwrap());
        s.execute("font.replace", &json!({"family":"Unavailable Family", "style":style, "toFamily":"Source Sans 3", "toStyle":"Regular"})).unwrap();
        assert!(s.execute("font.list", &json!({})).unwrap().as_array().unwrap().iter().all(|f| f["missing"] == false));
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(before, s.execute("font.list", &json!({})).unwrap());
    }

    #[test]
    fn find_and_replace_font() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let r = s.execute("frame.create", &json!({"rect": [72, 72, 400, 300], "content": "text", "text": "Some text here."})).unwrap();
        let sid = s.doc().unwrap().doc.item(designcraft_doc::ItemId(r["id"].as_u64().unwrap())).unwrap().text_frame().unwrap().story;
        s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 4})).unwrap();
        s.execute("type.char", &json!({"fontFamily": "Nonexistent Sans", "fontStyle": "Bold"})).unwrap();
        let l = s.execute("font.list", &json!({})).unwrap();
        assert_eq!(l[0]["family"], "Nonexistent Sans", "missing fonts first: {l}");
        assert_eq!(l[0]["missing"], true);
        assert_eq!(l[0]["characters"], 4);
        // Replace it with an available family.
        let avail = l.as_array().unwrap().iter().find(|f| f["missing"] == false).unwrap()["family"].as_str().unwrap().to_string();
        let r = s.execute("font.replace", &json!({"family": "Nonexistent Sans", "toFamily": avail, "toStyle": "Regular"})).unwrap();
        assert_eq!(r["changed"], 1);
        let l = s.execute("font.list", &json!({})).unwrap();
        assert!(l.as_array().unwrap().iter().all(|f| f["missing"] == false), "{l}");
        // Style definitions are redefined too.
        s.execute("style.paragraph.create", &json!({"name": "Odd", "chars": {"fontFamily": "Nonexistent Sans"}})).unwrap();
        let r = s.execute("font.replace", &json!({"family": "Nonexistent Sans", "toFamily": avail})).unwrap();
        assert_eq!(r["changed"], 1);
        assert_eq!(s.doc().unwrap().doc.styles.para("Odd").unwrap().chars.font_family.as_deref(), Some(avail.as_str()));
    }

    /// A style that sets only a font style ("900") and takes its family from the style it is
    /// based on is matched by that family; replacing a family one style at a time leaves every
    /// other style on the font it had, so the order of the replacements doesn't matter; and text
    /// that takes the replacement from its redefined style gets no local override.
    #[test]
    fn replacing_a_family_style_by_style_follows_based_on_chains() {
        let run = |order: [(&str, &str); 2]| {
            let mut s = Session::new();
            s.execute("file.new", &json!({})).unwrap();
            for (name, based, chars) in [
                ("Parent", None, json!({"fontFamily": "Missing Slab", "fontStyle": "1000"})),
                ("Child", Some("Parent"), json!({"fontStyle": "900"})),
                ("Grandchild", Some("Child"), json!({"size": 14})),
                ("Renamed", Some("Parent"), json!({"fontFamily": "Missing Slab"})),
            ] {
                s.execute("style.paragraph.create", &json!({"name": name, "basedOn": based, "chars": chars})).unwrap();
            }
            for (name, based, chars) in [
                ("Base", None, json!({"fontFamily": "Missing Slab", "fontStyle": "900"})),
                ("Derived", Some("Base"), json!({"size": 14})),
                ("Light", Some("Base"), json!({"fontStyle": "300"})),
                ("StyleOnly", None, json!({"fontStyle": "900"})),
            ] {
                s.execute("style.character.create", &json!({"name": name, "basedOn": based, "chars": chars})).unwrap();
            }
            let r = s.execute("frame.create", &json!({"rect": [72, 72, 400, 300], "content": "text", "text": "Heading"})).unwrap();
            let sid = s.doc().unwrap().doc.item(designcraft_doc::ItemId(r["id"].as_u64().unwrap())).unwrap().text_frame().unwrap().story;
            s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 7})).unwrap();
            s.execute("style.paragraph.apply", &json!({"name": "Grandchild"})).unwrap();
            for (from, to) in order {
                s.execute("font.replace", &json!({"family": "Missing Slab", "style": from, "toFamily": "Source Serif 4", "toStyle": to})).unwrap();
            }
            let d = &s.doc().unwrap().doc;
            let para = |n: &str| {
                let c = d.styles.resolve_para_style(n).1;
                (c.font_family, c.font_style)
            };
            let chars = |n: &str| {
                let c = d.styles.char_style_attrs(n);
                (c.font_family, c.font_style)
            };
            let serif = |style: &str| ("Source Serif 4".to_string(), style.to_string());
            assert_eq!(para("Parent"), serif("Semibold"));
            assert_eq!(para("Child"), serif("Bold"));
            assert_eq!(para("Grandchild"), serif("Bold"));
            assert_eq!(para("Renamed"), serif("Semibold"));
            let some = |(f, s): (String, String)| (Some(f), Some(s));
            assert_eq!(chars("Base"), some(serif("Bold")));
            assert_eq!(chars("Derived"), some(serif("Bold")));
            // Not replaced: a style of the family nobody asked for, and a style that sets no family.
            assert_eq!(chars("Light"), (Some("Missing Slab".to_string()), Some("300".to_string())));
            assert_eq!(chars("StyleOnly"), (None, Some("900".to_string())));
            // Styles their parent's change covers set no font of their own.
            let own = |c: &CharAttrs| (c.font_family.clone(), c.font_style.clone());
            assert_eq!(own(&d.styles.para("Grandchild").unwrap().chars), (None, None));
            assert_eq!(own(&d.styles.char_style("Derived").unwrap().chars), (None, None));
            // The text takes Source Serif 4 Bold from its style, with no local font.
            let story = d.story(sid).unwrap();
            assert!(story.runs().all(|(_, f)| f.over.font_family.is_none() && f.over.font_style.is_none()));
            let st = s.doc().unwrap();
            let cs = s.cache.get(&st.doc, sid, None);
            let faces: Vec<_> =
                cs.frames.iter().flat_map(|f| &f.lines).flat_map(|l| &l.glyphs).filter(|g| g.visible && g.len > 0).map(|g| g.face.get()).collect();
            assert!(!faces.is_empty() && faces.iter().all(|f| f.family == "Source Serif 4" && f.style == "Bold"));
            d.styles.clone()
        };
        let one = run([("1000", "Semibold"), ("900", "Bold")]);
        let other = run([("900", "Bold"), ("1000", "Semibold")]);
        assert_eq!(
            one.paragraph.iter().map(|p| (&p.name, &p.chars)).collect::<Vec<_>>(),
            other.paragraph.iter().map(|p| (&p.name, &p.chars)).collect::<Vec<_>>()
        );
    }

    /// InDesign names a family installed in several formats `Family (OTF)`; the plain family
    /// stands for it, and a family that isn't available under either name is still missing.
    #[test]
    fn a_family_with_a_format_suffix_uses_the_plain_family() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let r = s.execute("frame.create", &json!({"rect": [72, 72, 400, 300], "content": "text", "text": "Some text here."})).unwrap();
        let sid = s.doc().unwrap().doc.item(designcraft_doc::ItemId(r["id"].as_u64().unwrap())).unwrap().text_frame().unwrap().story;
        s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 15})).unwrap();
        s.execute("type.char", &json!({"fontFamily": "Source Serif 4 (OTF)", "fontStyle": "Bold"})).unwrap();
        let l = s.execute("font.list", &json!({})).unwrap();
        let entry = l.as_array().unwrap().iter().find(|f| f["family"] == "Source Serif 4 (OTF)").unwrap();
        assert_eq!((&entry["missing"], &entry["styleMissing"], &entry["source"]), (&json!(false), &json!(false), &json!("bundled")), "{l}");
        let st = s.doc().unwrap();
        let cs = s.cache.get(&st.doc, sid, None);
        let faces: Vec<_> =
            cs.frames.iter().flat_map(|f| &f.lines).flat_map(|l| &l.glyphs).filter(|g| g.visible && g.len > 0).map(|g| g.face.get()).collect();
        assert!(!faces.is_empty() && faces.iter().all(|f| f.family == "Source Serif 4" && f.style == "Bold"));
        let kinds = |s: &mut Session| {
            s.execute("preflight.run", &json!({})).unwrap()["issues"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["kind"].as_str().unwrap().to_string())
                .collect::<Vec<_>>()
        };
        assert!(!kinds(&mut s).iter().any(|k| k == "missingFont"));

        s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 4})).unwrap();
        s.execute("type.char", &json!({"fontFamily": "Nope (OTF)"})).unwrap();
        let l = s.execute("font.list", &json!({})).unwrap();
        assert_eq!((&l[0]["family"], &l[0]["missing"]), (&json!("Nope (OTF)"), &json!(true)), "{l}");
        assert!(kinds(&mut s).iter().any(|k| k == "missingFont"));
    }

    /// A style name that differs only in spacing (Montilla Design's file sets `Regular ` with a
    /// trailing space) is the face the text is drawn in, not a missing style.
    #[test]
    fn a_style_with_extra_spacing_is_not_missing() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        let r = s.execute("frame.create", &json!({"rect": [72, 72, 400, 300], "content": "text", "text": "Text"})).unwrap();
        let sid = s.doc().unwrap().doc.item(designcraft_doc::ItemId(r["id"].as_u64().unwrap())).unwrap().text_frame().unwrap().story;
        s.execute("text.select", &json!({"story": sid.0, "anchor": 0, "focus": 4})).unwrap();
        s.execute("type.char", &json!({"fontFamily": "Source Serif 4", "fontStyle": "Regular "})).unwrap();
        let l = s.execute("font.list", &json!({})).unwrap();
        let entry = l.as_array().unwrap().iter().find(|f| f["style"] == "Regular ").unwrap();
        assert_eq!((&entry["missing"], &entry["styleMissing"]), (&json!(false), &json!(false)), "{l}");
        s.execute("type.char", &json!({"fontFamily": "Source Serif 4", "fontStyle": "Nope"})).unwrap();
        let l = s.execute("font.list", &json!({})).unwrap();
        assert_eq!(l[0]["styleMissing"], json!(true), "{l}");
    }
}

#[cfg(test)]
mod composite_tests {
    use super::*;
    use designcraft_doc::{
        ParaFormat,
        cjk::{CompositeFont, CompositeFontEntry},
    };

    #[test]
    fn inventory_resolves_composites_in_nested_cell_notes() {
        use designcraft_doc::{StoryId, Table, build::NewDocument};
        let mut d = Document::new(&NewDocument::default());
        d.styles_mut().composite_fonts.push(CompositeFont {
            name: "Mixed".into(),
            entries: vec![
                CompositeFontEntry { family: "Source Serif 4".into(), ..Default::default() },
                CompositeFontEntry { characters: "1".into(), family: "Source Sans 3".into(), ..Default::default() },
            ],
        });
        let mut story = Story::new(StoryId(d.alloc()));
        let mut table = Table::new(1, 1, 1, 0, 0, 100.0);
        let cell = &mut table.cells[0].text;
        cell.insert_note(0, "1", ParaFormat::default());
        Arc::make_mut(&mut cell.notes[0]).text.format_chars(0..1, |f| f.over.font_family = Some("Mixed".into()));
        story.insert_table(0, table);
        d.stories.insert(story.id, Arc::new(story));
        let fonts = list(&d);
        assert!(fonts.iter().any(|f| f["family"] == "Source Sans 3" && f["characters"] == 1));
        assert!(!fonts.iter().any(|f| f["family"] == "Mixed"));
    }

    #[test]
    fn preflight_and_font_list_follow_used_composite_entries_in_notes() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        s.execute("frame.create", &json!({"rect": [20,20,400,600], "content":"text", "text":"Body"})).unwrap();
        let d = Arc::make_mut(&mut s.doc_mut().unwrap().doc);
        d.styles_mut().composite_fonts.push(CompositeFont {
            name: "Mixed".into(),
            entries: vec![
                CompositeFontEntry { family: "Source Serif 4".into(), ..Default::default() },
                CompositeFontEntry { characters: "1".into(), family: "Missing Note Digits".into(), ..Default::default() },
                CompositeFontEntry { characters: "2".into(), family: "Unused Missing Digits".into(), ..Default::default() },
            ],
        });
        let sid = *d.stories.keys().next().unwrap();
        let st = d.story_mut(sid).unwrap();
        st.insert_note(4, "A1", ParaFormat::default());
        Arc::make_mut(&mut st.notes[0]).text.format_chars(0..2, |f| f.over.font_family = Some("CompositeFont/Mixed".into()));
        let list = s.execute("font.list", &json!({})).unwrap();
        assert!(list.as_array().unwrap().iter().any(|f| f["family"] == "Missing Note Digits" && f["characters"] == 1));
        assert!(!list.to_string().contains("Unused Missing Digits"));
        let issues = s.execute("preflight.run", &json!({})).unwrap();
        let fonts: Vec<_> = issues["issues"].as_array().unwrap().iter().filter(|i| i["kind"] == "missingFont").collect();
        assert_eq!(fonts.len(), 1, "{issues}");
        assert!(fonts[0]["message"].as_str().unwrap().contains("Missing Note Digits"));
        s.execute("font.replace", &json!({"family":"Missing Note Digits", "toFamily":"Source Sans 3", "toStyle":"Regular"})).unwrap();
        let issues = s.execute("preflight.run", &json!({})).unwrap();
        assert!(issues["issues"].as_array().unwrap().iter().all(|i| i["kind"] != "missingFont"));
        assert_eq!(s.doc().unwrap().doc.styles.composite_fonts[0].entries[1].characters, "1");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc().unwrap().doc.styles.composite_fonts[0].entries[1].family, "Missing Note Digits");
    }
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    #[test]
    fn inventory_distinguishes_missing_styles_and_replacement_chooses_an_available_style() {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap();
        s.execute("frame.create", &json!({"rect":[20,20,300,400],"content":"text","text":"Body"})).unwrap();
        let d = Arc::make_mut(&mut s.doc_mut().unwrap().doc);
        let sid = *d.stories.keys().next().unwrap();
        d.story_mut(sid).unwrap().format_chars(0..4, |f| {
            f.over.font_family = Some("Source Sans 3".into());
            f.over.font_style = Some("Unavailable Style".into());
        });
        let before = s.execute("font.list", &json!({})).unwrap();
        assert_eq!(before[0]["matchStatus"], "styleSubstitute");
        assert_eq!(before[0]["missing"], false);
        assert_eq!(before[0]["styleMissing"], true);
        assert_eq!(before[0]["resolvedStyle"], "Regular");
        let preflight = s.execute("preflight.run", &json!({})).unwrap();
        assert!(preflight["issues"].as_array().unwrap().iter().any(|i| i["kind"] == "missingFontStyle"));
        s.execute("font.replace", &json!({"family":"Source Sans 3","toFamily":"Source Serif 4"})).unwrap();
        let after = s.execute("font.list", &json!({})).unwrap();
        assert_eq!(after[0]["matchStatus"], "exact");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(before, s.execute("font.list", &json!({})).unwrap());
    }
}

#[cfg(test)]
mod page_tests {
    use super::*;

    fn set_family(s: &mut Session, story: &Value, anchor: usize, focus: usize, family: &str) {
        s.execute("text.select", &json!({"story": story, "anchor": anchor, "focus": focus})).unwrap();
        s.execute("type.char", &json!({"fontFamily": family, "fontStyle": "Bold"})).unwrap();
    }

    /// A report of the fonts a build had to replace needs the pages each one's text is on: a
    /// frame's page, every page that shows a parent page's frame, the page of the frame holding a
    /// table cell, and none for overset text.
    #[test]
    fn font_list_names_the_pages_each_font_is_placed_on() {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 3, "facingPages": false})).unwrap();
        let on = |s: &mut Session, spread: Value, rect: [f64; 4], text: &str| {
            s.execute("frame.create", &json!({"spread": spread, "rect": rect, "content": "text", "text": text, "caret": false})).unwrap()["story"]
                .clone()
        };
        let folio = on(&mut s, json!({"kind": "parent", "index": 0}), [72.0, 700.0, 300.0, 740.0], "Folio");
        set_family(&mut s, &folio, 0, 5, "DC Absent Folio");
        let first = on(&mut s, json!(0), [72.0, 72.0, 400.0, 300.0], "Alpha first page");
        set_family(&mut s, &first, 0, 5, "DC Absent Display");
        let second = on(&mut s, json!(1), [72.0, 72.0, 400.0, 400.0], "Alpha second page");
        set_family(&mut s, &second, 0, 5, "DC Absent Display");
        s.execute("text.select", &json!({"story": second, "anchor": 17, "focus": 17})).unwrap();
        s.execute("table.insert", &json!({"rows": 1, "cols": 2})).unwrap();
        s.execute("text.insert", &json!({"text": "Cell"})).unwrap();
        s.execute("text.move", &json!({"dir": "storyStart"})).unwrap();
        s.execute("text.move", &json!({"dir": "storyEnd", "extend": true})).unwrap();
        s.execute("type.char", &json!({"fontFamily": "DC Absent Cell", "fontStyle": "Bold"})).unwrap();
        let text = "overflowing words ".repeat(100);
        let third = on(&mut s, json!(2), [72.0, 72.0, 140.0, 100.0], &text);
        set_family(&mut s, &third, text.len() - 6, text.len() - 1, "DC Absent Overset");
        // The last page shows no parent, so not the folio.
        s.execute("layout.pages.applyParent", &json!({"pages": [2], "parent": null})).unwrap();

        let fonts = s.execute("font.list", &json!({"pages": true})).unwrap();
        let pages = |family: &str| {
            let font = fonts.as_array().unwrap().iter().find(|f| f["family"] == family).unwrap_or_else(|| panic!("{family}: {fonts}"));
            font["pages"].clone()
        };
        assert_eq!(pages("DC Absent Folio"), json!([0, 1]), "{fonts}");
        assert_eq!(pages("DC Absent Display"), json!([0, 1]), "{fonts}");
        assert_eq!(pages("DC Absent Cell"), json!([1]), "{fonts}");
        assert_eq!(pages("DC Absent Overset"), json!([]), "overset text is on no page: {fonts}");
        let overset = fonts.as_array().unwrap().iter().find(|f| f["family"] == "DC Absent Overset").unwrap();
        assert_eq!(overset["characters"], 5, "{fonts}");
        let body = fonts.as_array().unwrap().iter().find(|f| f["missing"] == false).unwrap();
        assert_eq!(body["pages"], json!([0, 1, 2]), "{fonts}");
        // Without asking, the list is as it was.
        assert!(s.execute("font.list", &json!({})).unwrap().as_array().unwrap().iter().all(|f| f.get("pages").is_none()));
    }

    /// A bullet or number set in a font the text doesn't use is a font of the document too
    /// (InDesign lists a font used only in Bullets and Numbering among the document's fonts, and as
    /// missing): the list counts its characters and names the pages its paragraphs start on, and
    /// preflight reports it missing. An empty paragraph has no bullet.
    #[test]
    fn list_labels_are_fonts_of_the_document() {
        let mut s = Session::new();
        s.execute("file.new", &json!({"pages": 2, "facingPages": false})).unwrap();
        let on = |s: &mut Session, spread: usize, text: &str| {
            let story = s
                .execute("frame.create", &json!({"spread": spread, "rect": [72, 72, 400, 300], "content": "text", "text": text, "caret": false}))
                .unwrap()["story"]
                .clone();
            s.execute("text.select", &json!({"story": story, "anchor": 0, "focus": text.len()})).unwrap();
        };
        on(&mut s, 0, "One\nTwo\n\nThree");
        s.execute("type.para", &json!({"attrs": {"listType": "bullets", "bulletFont": "DC Absent Bullets", "bulletFontStyle": "Light"}})).unwrap();
        s.execute("style.character.create", &json!({"name": "Number", "chars": {"fontFamily": "DC Absent Numbers", "fontStyle": "Bold"}})).unwrap();
        on(&mut s, 1, "Mix\nStir");
        s.execute("type.para", &json!({"attrs": {"listType": "numbers", "numberCharStyle": "Number"}})).unwrap();

        let fonts = s.execute("font.list", &json!({"pages": true})).unwrap();
        let font = |family: &str| {
            fonts.as_array().unwrap().iter().find(|f| f["family"] == family).cloned().unwrap_or_else(|| panic!("{family} not listed: {fonts}"))
        };
        let pp = designcraft_doc::ParaProps::default();
        let bullets = font("DC Absent Bullets");
        assert_eq!((&bullets["style"], &bullets["matchStatus"]), (&json!("Light"), &json!("missing")), "{fonts}");
        assert_eq!(bullets["characters"], 3 * pp.bullet_label().chars().count(), "three bullets, none for the empty paragraph: {fonts}");
        assert_eq!(bullets["pages"], json!([0]), "{fonts}");
        assert_eq!(bullets["labelCharacters"], bullets["characters"], "{fonts}");
        let numbers = font("DC Absent Numbers");
        assert_eq!(numbers["characters"], pp.number_label(1).chars().count() + pp.number_label(2).chars().count(), "{fonts}");
        assert_eq!(numbers["pages"], json!([1]), "{fonts}");
        assert_eq!(numbers["labelCharacters"], numbers["characters"], "{fonts}");
        for f in fonts.as_array().unwrap().iter().filter(|f| !f["family"].as_str().unwrap().starts_with("DC Absent")) {
            assert_eq!(f["labelCharacters"], 0, "the text's own font sets no label: {fonts}");
        }
        // The same fonts without pages, and in preflight.
        assert!(s.execute("font.list", &json!({})).unwrap().as_array().unwrap().iter().any(|f| f["family"] == "DC Absent Bullets"));
        let issues = s.execute("preflight.run", &json!({})).unwrap();
        let missing: Vec<_> = issues["issues"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| i["kind"] == "missingFont")
            .map(|i| i["message"].as_str().unwrap().to_string())
            .collect();
        assert!(missing.iter().any(|m| m.contains("DC Absent Bullets")) && missing.iter().any(|m| m.contains("DC Absent Numbers")), "{missing:?}");
    }
}

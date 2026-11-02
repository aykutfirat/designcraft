//! Embed mode (`?embed=1`): DesignCraft inside another page of the same origin, which owns the
//! document. Messages are `postMessage` objects with a `type`; only the parent window of the same
//! origin is listened to and written to. No network calls are made.
//!
//! From the parent:
//! - `{type: "designcraft:fonts", fonts: [ArrayBuffer]}`: fonts the document uses, added before it opens;
//! - `{type: "designcraft:open", name, bytes: ArrayBuffer}`: open an IDML (or a DesignCraft file);
//! - `{type: "designcraft:apply", commands: [{command, params}]}`: run commands; params may name
//!   objects by the ids the document was imported with (`sourceId`, `sourceIds`, `sourceStory`).
//!
//! To the parent:
//! - `{type: "designcraft:ready"}` once listening; `{type: "designcraft:opened", title, warnings, fonts}`, `fonts` the
//!   document's fonts it doesn't have as set (see [`crate::embed_core::substituted`]), reported instead of opening
//!   Find/Replace Font;
//! - `{type: "designcraft:edit", commands: [{command, params}], changes: [...]}` after each committed
//!   edit (see [`crate::embed_core::changes`]): what it changed, by source id, from the document as opened;
//! - `{type: "designcraft:asset", sourceId, name, mime, bytes: Uint8Array}` before an edit that put another
//!   picture in a template frame (File › Place): the picture itself, for the parent to keep;
//! - an edit's changes include `{kind: "objects", items: [...]}` whenever an object made in the editor changed: every
//!   such object, whole (see [`crate::embed_core::made`]); a new picture's bytes come first as `designcraft:asset`
//!   with `sourceId: "new:<id>"`. `designcraft:opened` carries the document's `palette` (swatches, paragraph styles);
//! - `{type: "designcraft:selection", items: [{sourceId, kind, name}], text: {story, paragraph} | null}` when the
//!   selection or the text caret's paragraph changes;
//! - `{type: "designcraft:applied", results: [...]}`, and `{type: "designcraft:error", message}`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use designcraft_doc::Document;
use designcraft_ui_egui::DesignApp;
use serde_json::{Value, json};
use wasm_bindgen::JsCast as _;

use crate::embed_core::{Snapshot, asset_of, changes, commands, made, palette, resolve, selection, snapshot, substituted};

pub(crate) enum Inbound {
    Open { name: String, bytes: Vec<u8> },
    Apply(Value),
}

pub(crate) type Queue = Rc<RefCell<Vec<Inbound>>>;

/// What embed mode keeps between frames: the document as opened, as after the last edit reported,
/// and how much of the journal has been sent.
pub(crate) struct Embed {
    pub queue: Queue,
    doc: Option<(u64, Arc<Document>)>,
    base: Snapshot,
    last: Snapshot,
    journal: usize,
    selected: (Vec<designcraft_doc::ItemId>, Option<(u64, usize)>),
    /// The objects made in the editor as last reported.
    made: Vec<Value>,
}

fn parent() -> Option<web_sys::Window> {
    let w = web_sys::window()?;
    let p = w.parent().ok().flatten()?;
    Some(p)
}

fn origin() -> String {
    web_sys::window().and_then(|w| w.location().origin().ok()).unwrap_or_default()
}

pub(crate) fn post(msg: &Value) {
    let Some(p) = parent() else { return };
    let Ok(v) = js_sys::JSON::parse(&msg.to_string()) else { return };
    if let Err(e) = p.post_message(&v, &origin()) {
        log::warn!("embed: couldn't post to the parent: {e:?}");
    }
}

/// The picture an object made in the editor shows (by its editor id).
fn new_asset(d: &Document, id: u64) -> Option<Arc<designcraft_doc::Asset>> {
    d.spreads.iter().flat_map(|sp| sp.items.iter()).find(|i| i.id.0 == id).and_then(|i| match &i.content {
        designcraft_doc::Content::Graphic(g) => d.assets.get(&g.asset).cloned(),
        _ => None,
    })
}

/// Posts a picture's bytes to the parent (a structured clone: no JSON for megabytes).
fn post_asset(source_id: &str, a: &designcraft_doc::Asset) {
    let Some(p) = parent() else { return };
    let msg = js_sys::Object::new();
    let set = |k: &str, v: &wasm_bindgen::JsValue| {
        let _ = js_sys::Reflect::set(&msg, &wasm_bindgen::JsValue::from_str(k), v);
    };
    set("type", &"designcraft:asset".into());
    set("sourceId", &source_id.into());
    set("name", &a.name.as_str().into());
    set("mime", &a.mime.as_str().into());
    set("bytes", &js_sys::Uint8Array::from(a.data.as_slice()).into());
    if let Err(e) = p.post_message(&msg, &origin()) {
        log::warn!("embed: couldn't post a picture to the parent: {e:?}");
    }
}

fn bytes_of(v: &wasm_bindgen::JsValue) -> Option<Vec<u8>> {
    if v.is_instance_of::<js_sys::ArrayBuffer>() || v.is_instance_of::<js_sys::Uint8Array>() {
        return Some(js_sys::Uint8Array::new(v).to_vec());
    }
    None
}

fn field(v: &wasm_bindgen::JsValue, k: &str) -> wasm_bindgen::JsValue {
    js_sys::Reflect::get(v, &wasm_bindgen::JsValue::from_str(k)).unwrap_or(wasm_bindgen::JsValue::UNDEFINED)
}

/// Listens for the parent's messages (same origin only) and queues them for the app's next frame.
pub(crate) fn listen(ctx: egui::Context) -> Result<Embed, wasm_bindgen::JsValue> {
    let window = web_sys::window().ok_or_else(|| wasm_bindgen::JsValue::from_str("no window"))?;
    let queue: Queue = Rc::new(RefCell::new(Vec::new()));
    let q = queue.clone();
    let me = origin();
    let cb = wasm_bindgen::closure::Closure::wrap(Box::new(move |e: web_sys::MessageEvent| {
        if e.origin() != me {
            return;
        }
        let data = e.data();
        let ty = field(&data, "type").as_string().unwrap_or_default();
        match ty.as_str() {
            "designcraft:fonts" => {
                let list = js_sys::Array::from(&field(&data, "fonts"));
                let mut faces = 0;
                for f in list.iter() {
                    if let Some(b) = bytes_of(&f) {
                        faces += designcraft_fonts::FontDb::global().add_font(b);
                    }
                }
                post(&json!({"type": "designcraft:fonts", "faces": faces}));
            }
            "designcraft:open" => {
                let name = field(&data, "name").as_string().unwrap_or_else(|| "document.idml".into());
                match bytes_of(&field(&data, "bytes")) {
                    Some(bytes) => q.borrow_mut().push(Inbound::Open { name, bytes }),
                    None => post(&json!({"type": "designcraft:error", "message": "open needs `bytes` (an ArrayBuffer)"})),
                }
            }
            "designcraft:apply" => {
                let json = js_sys::JSON::stringify(&field(&data, "commands")).ok().and_then(|s| s.as_string()).unwrap_or_default();
                match serde_json::from_str::<Value>(&json) {
                    Ok(v) => q.borrow_mut().push(Inbound::Apply(v)),
                    Err(e) => post(&json!({"type": "designcraft:error", "message": format!("apply: {e}")})),
                }
            }
            _ => return,
        }
        ctx.request_repaint();
    }) as Box<dyn FnMut(web_sys::MessageEvent)>);
    window.add_event_listener_with_callback("message", cb.as_ref().unchecked_ref())?;
    cb.forget();
    post(&json!({"type": "designcraft:ready"}));
    Ok(Embed { queue, doc: None, base: Snapshot::default(), last: Snapshot::default(), journal: 0, selected: (Vec::new(), None), made: Vec::new() })
}

impl Embed {
    /// Runs what the parent sent, then reports a committed edit. Called once a frame, after the app's logic.
    pub(crate) fn tick(&mut self, app: &mut DesignApp) {
        let inbound: Vec<Inbound> = self.queue.borrow_mut().drain(..).collect();
        for m in inbound {
            match m {
                Inbound::Open { name, bytes } => {
                    let b64 = designcraft_engine::cmd::base64_encode(&bytes);
                    match app.run("file.openBytes", json!({"name": name, "base64": b64})) {
                        Ok(r) => {
                            self.reset(app);
                            // The parent supplies the document's fonts and says which it lacks (a person in the
                            // embedded editor can't add fonts): no Find/Replace Font on opening.
                            if app.ui.dialog.as_ref().is_some_and(|d| d.id == "findFont") {
                                app.ui.dialog = None;
                            }
                            let fonts = app.session.execute("font.list", &json!({})).map(|l| substituted(&l)).unwrap_or_default();
                            let title = app.session.doc().map(|d| d.title()).unwrap_or_default();
                            post(&json!({"type": "designcraft:opened", "title": title, "warnings": r.get("warnings"), "fonts": fonts,
                                "frames": self.base.frames.len(), "stories": self.base.stories.len(),
                                "palette": app.session.doc().map(|d| palette(&d.doc)).unwrap_or(Value::Null)}));
                        }
                        Err(e) => post(&json!({"type": "designcraft:error", "message": format!("open: {e}")})),
                    }
                }
                Inbound::Apply(v) => {
                    let list = match commands(&v) {
                        Ok(l) => l,
                        Err(e) => {
                            post(&json!({"type": "designcraft:error", "message": e}));
                            continue;
                        }
                    };
                    let mut results = Vec::new();
                    for (id, params) in list {
                        let r = app.session.doc().map_err(|e| e.to_string()).and_then(|st| resolve(&st.doc, &params)).and_then(|p| app.run(&id, p));
                        results.push(match r {
                            Ok(v) => json!({"command": id, "ok": true, "result": v}),
                            Err(e) => json!({"command": id, "ok": false, "error": e}),
                        });
                    }
                    post(&json!({"type": "designcraft:applied", "results": results}));
                }
            }
        }
        self.report(app);
        self.tell_selection(app);
    }

    /// Tells the parent what is selected, by source id, when it changes: the objects, and the text caret's
    /// story and paragraph (where a field the parent inserts with `text.insert` goes).
    fn tell_selection(&mut self, app: &DesignApp) {
        let Ok(st) = app.session.doc() else { return };
        let caret = st.selection.text.filter(|t| t.cell.is_none()).map(|t| (t.story.0, t.focus));
        let now = (st.selection.items.clone(), caret);
        if now == self.selected {
            return;
        }
        self.selected = now;
        // A story made in the editor is named by its first frame, `new:<editor id>`, as the objects report names it.
        let text = caret.and_then(|(sid, at)| {
            let story = st.doc.story(designcraft_doc::StoryId(sid))?;
            let name = if story.source_id.is_empty() { format!("new:{}", story.frames.first()?.0) } else { story.source_id.clone() };
            Some(json!({"story": name, "paragraph": story.para_at(at)}))
        });
        post(&json!({"type": "designcraft:selection", "items": selection(&st.doc, &self.selected.0), "text": text}));
    }

    fn reset(&mut self, app: &DesignApp) {
        let Ok(st) = app.session.doc() else { return };
        self.doc = Some((st.uid, st.doc.clone()));
        self.base = snapshot(&st.doc);
        self.last = self.base.clone();
        self.journal = app.session.journal.len();
        self.made = made(&st.doc);
    }

    /// After a committed edit (the document changed and no drag or typing preview is open), posts what
    /// it changed. Another document (the user opened one) becomes the new base, unreported.
    fn report(&mut self, app: &DesignApp) {
        let Ok(st) = app.session.doc() else { return };
        let Some((uid, doc)) = &self.doc else { return };
        if st.uid != *uid {
            return;
        }
        if Arc::ptr_eq(doc, &st.doc) || st.interaction.is_some() {
            return;
        }
        let now = snapshot(&st.doc);
        let mut found = changes(&self.base, &self.last, &now, 0);
        // Objects made in the editor: all of them, whenever any changed (the parent keeps the whole set).
        let objects = made(&st.doc);
        if objects != self.made {
            for o in &objects {
                let changed_picture = o.get("asset").is_some() && !self.made.iter().any(|m| m["id"] == o["id"] && m["asset"] == o["asset"]);
                if changed_picture {
                    if let Some(a) = o["id"].as_u64().and_then(|id| new_asset(&st.doc, id)) {
                        post_asset(&format!("new:{}", o["id"]), &a);
                    }
                }
            }
            found.push(json!({"kind": "objects", "items": objects}));
            self.made = objects;
        }
        let journal = &app.session.journal;
        let sent: Vec<Value> = journal.get(self.journal..).unwrap_or_default().iter().map(|(c, p)| json!({"command": c, "params": p})).collect();
        self.journal = journal.len();
        self.doc = Some((st.uid, st.doc.clone()));
        self.last = now;
        // A picture placed into a template frame: its bytes first, so the parent has them when the edit comes.
        for c in found.iter().filter(|c| c["kind"] == "picture" && c["swapped"] == true) {
            let Some(sid) = c["sourceId"].as_str() else { continue };
            if let Some(a) = asset_of(&st.doc, sid) {
                post_asset(sid, &a);
            }
        }
        if !found.is_empty() {
            post(&json!({"type": "designcraft:edit", "commands": sent, "changes": found}));
        }
    }
}

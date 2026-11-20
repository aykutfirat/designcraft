//! Copies forget the IDML `Self` ids their originals were imported with.
//!
//! Items, stories and tables carry `source_id`, the `Self` they had in the IDML they came from, so an
//! export writes it back and an outside tool finds the same object again. A copy (paste, Duplicate, a
//! duplicated spread, a linked story) is a new object that never had that id: only the original may be
//! written under it again. These walks clear it from a copy and from everything the copy holds
//! (groups' members, a story's tables and their cells, anchored objects, notes).

use std::sync::Arc;

use crate::item::{Content, Item};
use crate::story::Story;
use crate::table::Table;

/// Nested groups, tables in cells and anchored objects in them are followed this deep.
const MAX_DEPTH: usize = 64;

fn item_has(it: &Item, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    !it.source_id.is_empty() || matches!(&it.content, Content::Group { items } if items.iter().any(|c| item_has(c, depth + 1)))
}

fn story_has(st: &Story, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    !st.source_id.is_empty()
        || st.tables.values().any(|t| table_has(t, depth + 1))
        || st.objects.iter().any(|o| item_has(&o.item, depth + 1))
        || st.notes.iter().chain(st.endnotes.iter()).any(|n| story_has(&n.text, depth + 1))
}

fn table_has(t: &Table, depth: usize) -> bool {
    if depth > MAX_DEPTH {
        return false;
    }
    !t.source_id.is_empty() || t.cells.iter().any(|c| story_has(&c.text, depth + 1))
}

fn forget_item(it: &mut Item, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    it.source_id.clear();
    if let Content::Group { items } = &mut it.content {
        for c in items.iter_mut().filter(|c| item_has(c, depth + 1)) {
            forget_item(Arc::make_mut(c), depth + 1);
        }
    }
}

fn forget_story(st: &mut Story, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    st.source_id.clear();
    for t in st.tables.values_mut().filter(|t| table_has(t, depth + 1)) {
        forget_table(Arc::make_mut(t), depth + 1);
    }
    for o in st.objects.iter_mut().filter(|o| item_has(&o.item, depth + 1)) {
        forget_item(&mut Arc::make_mut(o).item, depth + 1);
    }
    for n in st.notes.iter_mut().chain(st.endnotes.iter_mut()).filter(|n| story_has(&n.text, depth + 1)) {
        forget_story(&mut Arc::make_mut(n).text, depth + 1);
    }
}

fn forget_table(t: &mut Table, depth: usize) {
    if depth > MAX_DEPTH {
        return;
    }
    t.source_id.clear();
    for c in t.cells.iter_mut().filter(|c| story_has(&c.text, depth + 1)) {
        forget_story(&mut c.text, depth + 1);
    }
}

impl Item {
    /// This item is a copy: it and the items it groups forget the `Self` ids they were imported with
    /// (a text frame's story is the caller's, see [`Story::forget_source_ids`]).
    pub fn forget_source_ids(&mut self) {
        forget_item(self, 0);
    }
}

impl Story {
    /// This story is a copy: it, its tables (and their cells) and its anchored objects and notes forget
    /// the `Self` ids they were imported with.
    pub fn forget_source_ids(&mut self) {
        forget_story(self, 0);
    }

    /// Whether this story or anything it holds carries an imported `Self`.
    pub(crate) fn holds_source_ids(&self) -> bool {
        story_has(self, 0)
    }
}

impl Table {
    /// This table is a copy: it and its cells' contents forget the `Self` ids they were imported with.
    pub fn forget_source_ids(&mut self) {
        forget_table(self, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anchored::AnchoredObject;
    use crate::ids::{ItemId, LayerId, StoryId};
    use crate::item::Shape;
    use designcraft_geom::PathData;

    fn rect(id: u64, source: &str) -> Item {
        let mut it = Item::new(ItemId(id), LayerId(1), Shape::Rectangle, PathData::default());
        it.source_id = source.into();
        it
    }

    #[test]
    fn a_copied_story_forgets_every_kept_self_it_holds() {
        let mut st = Story::with_text(StoryId(2), "x", crate::story::ParaFormat::default());
        st.source_id = "u10".into();
        let mut t = Table::new(1, 1, 1, 0, 0, 100.0);
        t.source_id = "u11".into();
        let mut inner = Table::new(1, 1, 1, 0, 0, 50.0);
        inner.source_id = "u12".into();
        if let Some(c) = t.cells.first_mut() {
            c.text.tables.insert(1, Arc::new(inner));
            c.text.objects.push(Arc::new(AnchoredObject::new(rect(5, "u13"), Default::default())));
        }
        st.tables.insert(1, Arc::new(t));
        let mut group = rect(6, "u14");
        group.content = Content::Group { items: vec![Arc::new(rect(7, "u15"))] };
        st.objects.push(Arc::new(AnchoredObject::new(group, Default::default())));
        let original = st.clone();
        st.forget_source_ids();
        let json = serde_json::to_string(&st).unwrap_or_default();
        assert!(!json.contains("sourceId"), "{json}");
        // The original keeps its ids: the copy's tables and objects were cloned, not shared.
        let json = serde_json::to_string(&original).unwrap_or_default();
        for id in ["u10", "u11", "u12", "u13", "u14", "u15"] {
            assert!(json.contains(&format!("\"{id}\"")), "{id} lost from the original");
        }
    }

    #[test]
    fn a_copied_group_forgets_its_members_ids() {
        let mut g = rect(1, "u20");
        g.content = Content::Group { items: vec![Arc::new(rect(2, "u21")), Arc::new(rect(3, ""))] };
        g.forget_source_ids();
        assert!(g.source_id.is_empty());
        assert!(g.children().iter().all(|c| c.source_id.is_empty()));
    }
}

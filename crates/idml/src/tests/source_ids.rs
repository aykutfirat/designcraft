//! Frames and stories keep the `Self` ids of the IDML they came from, through import and export, so
//! a tool that builds the same file again from a template can find the same frame or story.

use designcraft_doc::{Content, ItemId};

use super::*;

fn sources(d: &Document) -> (Vec<String>, Vec<String>) {
    let mut items: Vec<String> = d.spreads.iter().flat_map(|sp| sp.items.iter()).map(|it| it.source_id.clone()).collect();
    items.sort();
    let mut stories: Vec<String> = d.stories.values().map(|s| s.source_id.clone()).collect();
    stories.sort();
    (items, stories)
}

fn selfs(xml: &str) -> Vec<String> {
    xml.split(" Self=\"").skip(1).filter_map(|r| r.split('"').next()).map(str::to_string).collect()
}

#[test]
fn import_keeps_each_frame_and_story_self_id() {
    let d = import_idml_with(&fixture(), &|_| None).unwrap();
    let (items, stories) = sources(&d);
    assert_eq!(items, ["g", "img", "t1", "t2"]);
    assert_eq!(stories, ["s1"]);
    let group = d.spreads[0].items.iter().find(|i| i.source_id == "g").unwrap();
    let Content::Group { items } = &group.content else { panic!("a group") };
    assert_eq!(items[0].source_id, "o", "a grouped item keeps its id too");
    assert_eq!(d.parents[0].items[0].source_id, "mr", "and a parent page's");
}

#[test]
fn export_writes_the_imported_ids_back_and_threads_by_them() {
    let d = import_idml_with(&fixture(), &|_| None).unwrap();
    let bytes = export_idml(&d);
    let spread = zip_text(&bytes, "Spreads/");
    assert!(spread.contains(r#"Self="t1" ParentStory="s1" PreviousTextFrame="n" NextTextFrame="t2""#), "{spread}");
    assert!(spread.contains(r#"Self="t2" ParentStory="s1" PreviousTextFrame="t1" NextTextFrame="n""#));
    assert!(zip_text(&bytes, "designmap.xml").contains(r#"StoryList="s1""#));
    assert!(zip_text(&bytes, "Stories/Story_s1.xml").contains(r#"<Story Self="s1""#));
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    assert_eq!(sources(&back), sources(&d), "a second round trip finds the same ids");
    assert_eq!(back.stories.values().next().unwrap().frames.len(), 2, "the thread survives");
}

#[test]
fn a_copy_or_a_clash_gets_a_fresh_id_and_every_self_stays_unique() {
    let mut d = import_idml_with(&fixture(), &|_| None).unwrap();
    // A copy of t1 (as Duplicate makes one) and an item whose source id is what another object is written as.
    let mut copy = (*d.spreads[0].items[0]).clone();
    copy.id = ItemId(d.alloc());
    let layer_uid = crate::export::uid(d.layers[0].id.0);
    let spread = std::sync::Arc::make_mut(&mut d.spreads[0]);
    spread.items.push(std::sync::Arc::new(copy));
    std::sync::Arc::make_mut(&mut spread.items[1]).source_id = layer_uid.clone();
    let bytes = export_idml(&d);
    let mut all = Vec::new();
    for prefix in ["Spreads/", "MasterSpreads/", "Stories/", "designmap.xml", "Resources/"] {
        all.extend(selfs(&zip_text(&bytes, prefix)));
    }
    let mut seen = std::collections::HashSet::new();
    let dup: Vec<_> = all.iter().filter(|s| !seen.insert(s.as_str())).collect();
    assert!(dup.is_empty(), "duplicate Self ids {dup:?}");
    let spread_xml = zip_text(&bytes, "Spreads/");
    assert_eq!(spread_xml.matches(r#"Self="t1""#).count(), 1, "the copy is written under another id");
    assert!(import_idml_with(&bytes, &|_| None).is_ok());
}

/// A table keeps its `Self` through export too, its rows, columns and cells named from it, so a build
/// that opens and saves the file several times still finds the template's table; a table whose id
/// equals a layer's keeps it too, and the layer (numbered anew on every import) gives way.
#[test]
fn a_table_keeps_its_self_through_export_and_a_clash_gives_way() {
    let story = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0">
<Story Self="s1"><ParagraphStyleRange><CharacterStyleRange>
<Table Self="tbPlans" HeaderRowCount="0" FooterRowCount="0"><Row Self="tbPlansRow0" Name="0"/><Column Self="tbPlansColumn0" Name="0"/><Cell Self="tbPlansi0" Name="0:0"/></Table>
<Table Self="tbClash" HeaderRowCount="0" FooterRowCount="0"><Row Name="0"/><Column Name="0"/><Cell Name="0:0"/></Table>
</CharacterStyleRange></ParagraphStyleRange></Story>
</idPkg:Story>"#;
    let mut d = import_idml_with(&fixture_with_story(story), &|_| None).unwrap();
    let layer_uid = crate::export::uid(d.layers[0].id.0);
    let sid = *d.stories.keys().find(|k| d.stories[k].tables.len() == 2).unwrap();
    let st = d.story_mut(sid).unwrap();
    for t in st.tables.values_mut() {
        if t.source_id == "tbClash" {
            std::sync::Arc::make_mut(t).source_id = layer_uid.clone();
        }
    }
    let bytes = export_idml(&d);
    let story_xml = zip_text(&bytes, "Stories/");
    assert!(story_xml.contains(r#"<Table Self="tbPlans""#) && story_xml.contains(r#"Self="tbPlansRow0""#), "{story_xml}");
    let mut all = Vec::new();
    for prefix in ["Spreads/", "MasterSpreads/", "Stories/", "designmap.xml", "Resources/"] {
        all.extend(selfs(&zip_text(&bytes, prefix)));
    }
    let mut seen = std::collections::HashSet::new();
    let dup: Vec<_> = all.iter().filter(|s| !seen.insert(s.as_str())).collect();
    assert!(dup.is_empty(), "duplicate Self ids {dup:?}");
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    let mut ids: Vec<String> = back.stories.values().flat_map(|s| s.tables.values().map(|t| t.source_id.clone())).collect();
    ids.sort();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&"tbPlans".to_string()) && ids.contains(&layer_uid), "{ids:?}");
    assert!(!zip_text(&bytes, "designmap.xml").contains(&format!(r#"<Layer Self="{layer_uid}""#)), "the layer gave way");
}

/// Every `Self` in an export, from every part of the package.
fn all_selfs(bytes: &[u8]) -> Vec<String> {
    let mut all = Vec::new();
    for prefix in ["Spreads/", "MasterSpreads/", "Stories/", "designmap.xml", "Resources/"] {
        all.extend(selfs(&zip_text(bytes, prefix)));
    }
    all
}

fn duplicates(all: &[String]) -> Vec<&String> {
    let mut seen = std::collections::HashSet::new();
    all.iter().filter(|s| !seen.insert(s.as_str())).collect()
}

/// A story copied with its table (as Duplicate does: the copy's table has the same table id, which is unique
/// only within its story) writes the template's table `Self` once, and its rows, columns and cells once.
#[test]
fn a_copied_table_is_written_under_its_own_id() {
    let story = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0">
<Story Self="s1"><ParagraphStyleRange><CharacterStyleRange>
<Table Self="tbPlans" HeaderRowCount="0" FooterRowCount="0"><Row Self="tbPlansRow0" Name="0"/><Column Self="tbPlansColumn0" Name="0"/><Cell Self="tbPlansi0" Name="0:0"/></Table>
</CharacterStyleRange></ParagraphStyleRange></Story>
</idPkg:Story>"#;
    let mut d = import_idml_with(&fixture_with_story(story), &|_| None).unwrap();
    let original = d.stories.values().find(|s| !s.tables.is_empty()).unwrap();
    let mut copy = (**original).clone();
    copy.id = designcraft_doc::StoryId(d.alloc());
    copy.frames.clear();
    d.stories.insert(copy.id, std::sync::Arc::new(copy));
    let bytes = export_idml(&d);
    let all = all_selfs(&bytes);
    assert!(duplicates(&all).is_empty(), "duplicate Self ids {:?}", duplicates(&all));
    assert_eq!(all.iter().filter(|s| *s == "tbPlans").count(), 1, "the original keeps the template's id");
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    let ids: Vec<String> = back.stories.values().flat_map(|s| s.tables.values().map(|t| t.source_id.clone())).collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids.iter().filter(|s| *s == "tbPlans").count(), 1, "{ids:?}");
}

/// An object made after import whose own id spells a kept `Self` (here a frame copy whose id is the one
/// the story was imported with) is written under a fresh id: the kept one stays its original's.
#[test]
fn a_new_object_never_takes_a_kept_id() {
    let mut d = import_idml_with(&fixture(), &|_| None).unwrap();
    let mut copy = (*d.spreads[0].items[0]).clone();
    copy.id = ItemId(d.alloc());
    copy.source_id = String::new();
    let spelt = crate::export::uid(copy.id.0);
    std::sync::Arc::make_mut(&mut d.spreads[0]).items.push(std::sync::Arc::new(copy));
    let sid = *d.stories.keys().next().unwrap();
    d.story_mut(sid).unwrap().source_id = spelt.clone();
    let bytes = export_idml(&d);
    let all = all_selfs(&bytes);
    assert!(duplicates(&all).is_empty(), "duplicate Self ids {:?}", duplicates(&all));
    assert!(!selfs(&zip_text(&bytes, "Spreads/")).contains(&spelt), "the new frame isn't written as {spelt}");
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    assert!(back.stories.values().any(|s| s.source_id == spelt), "the story keeps {spelt}");
}

/// An anchored object is written as an item too: one made after import whose id spells a kept table's
/// `Self` is written under a fresh id, and one imported keeps its own.
#[test]
fn an_anchored_object_never_takes_a_kept_id_and_keeps_its_own() {
    use designcraft_doc::{AnchorPosition, AnchoredObject, Shape};
    let story = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Story xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0">
<Story Self="s1"><ParagraphStyleRange><CharacterStyleRange><Content>Text </Content>
<Table Self="tbPlans" HeaderRowCount="0" FooterRowCount="0"><Row Self="tbPlansRow0" Name="0"/><Column Self="tbPlansColumn0" Name="0"/><Cell Self="tbPlansi0" Name="0:0"/></Table>
</CharacterStyleRange></ParagraphStyleRange></Story>
</idPkg:Story>"#;
    let mut d = import_idml_with(&fixture_with_story(story), &|_| None).unwrap();
    let lid = d.default_layer();
    let new_id = ItemId(d.alloc());
    let spelt = crate::export::uid(new_id.0);
    let fresh = designcraft_doc::Item::new(
        new_id,
        lid,
        Shape::Rectangle,
        designcraft_geom::shapes::rectangle(designcraft_geom::Rect::new(0.0, 0.0, 10.0, 10.0)),
    );
    let mut kept = designcraft_doc::Item::new(
        ItemId(d.alloc()),
        lid,
        Shape::Oval,
        designcraft_geom::shapes::rectangle(designcraft_geom::Rect::new(0.0, 0.0, 10.0, 10.0)),
    );
    kept.source_id = "ancKept".into();
    let sid = *d.stories.keys().find(|k| !d.stories[k].tables.is_empty()).unwrap();
    {
        let st = d.story_mut(sid).unwrap();
        for t in st.tables.values_mut() {
            std::sync::Arc::make_mut(t).source_id = spelt.clone();
        }
        st.insert_object(0, AnchoredObject::new(fresh, AnchorPosition::default()));
        st.insert_object(0, AnchoredObject::new(kept, AnchorPosition::default()));
    }
    let bytes = export_idml(&d);
    let all = all_selfs(&bytes);
    assert!(duplicates(&all).is_empty(), "duplicate Self ids {:?}", duplicates(&all));
    let story_xml = zip_text(&bytes, "Stories/");
    assert!(story_xml.contains(&format!(r#"<Table Self="{spelt}""#)), "the table keeps {spelt}");
    assert!(story_xml.contains(r#"<Oval Self="ancKept""#), "the imported anchored object keeps its id");
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    let st = back.stories.values().find(|s| !s.tables.is_empty()).unwrap();
    assert_eq!(st.tables.values().next().unwrap().source_id, spelt);
    assert!(st.objects.iter().any(|o| o.item.source_id == "ancKept"));
}

/// An anchored object pasted with its text keeps its item id; each copy is still written under an id of
/// its own, and the original, wherever the copy's story falls in the walk, keeps its imported one.
#[test]
fn anchored_copies_sharing_an_item_id_get_ids_of_their_own() {
    use designcraft_doc::{AnchorPosition, AnchoredObject, Shape};
    let mut d = import_idml_with(&fixture(), &|_| None).unwrap();
    let lid = d.default_layer();
    let mut original = designcraft_doc::Item::new(
        ItemId(d.alloc()),
        lid,
        Shape::Rectangle,
        designcraft_geom::shapes::rectangle(designcraft_geom::Rect::new(0.0, 0.0, 10.0, 10.0)),
    );
    original.source_id = "ancOrig".into();
    let mut copy = original.clone();
    copy.forget_source_ids();
    // The copy sits in the story walked first, the original in a later one.
    let first = *d.stories.keys().next().unwrap();
    let later = designcraft_doc::StoryId(d.alloc());
    let mut st = designcraft_doc::Story::with_text(later, "x", ParaFormat::default());
    st.insert_object(0, AnchoredObject::new(original, AnchorPosition::default()));
    d.stories.insert(later, std::sync::Arc::new(st));
    d.story_mut(first).unwrap().insert_object(0, AnchoredObject::new(copy.clone(), AnchorPosition::default()));
    d.story_mut(first).unwrap().insert_object(0, AnchoredObject::new(copy, AnchorPosition::default()));
    let bytes = export_idml(&d);
    let all = all_selfs(&bytes);
    assert!(duplicates(&all).is_empty(), "duplicate Self ids {:?}", duplicates(&all));
    assert_eq!(all.iter().filter(|s| *s == "ancOrig").count(), 1);
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    let holder = back.stories.values().find(|s| s.objects.iter().any(|o| o.item.source_id == "ancOrig")).unwrap();
    assert_eq!(holder.text, "\u{E00E}x", "the original's story keeps it");
}

/// A frame, story or table whose kept `Self` spells the id DesignCraft gave a layer, spread or page on
/// import (as when a DesignCraft-made IDML is opened again) keeps it; the page and spread give way.
#[test]
fn layers_spreads_and_pages_give_way_to_kept_ids() {
    let mut d = import_idml_with(&fixture(), &|_| None).unwrap();
    let page = crate::export::uid(d.spreads[0].pages[0].id.0);
    let spread = crate::export::uid(d.spreads[0].id.0);
    let sid = *d.stories.keys().next().unwrap();
    d.story_mut(sid).unwrap().source_id = page.clone();
    std::sync::Arc::make_mut(&mut std::sync::Arc::make_mut(&mut d.spreads[0]).items[0]).source_id = spread.clone();
    let bytes = export_idml(&d);
    let all = all_selfs(&bytes);
    assert!(duplicates(&all).is_empty(), "duplicate Self ids {:?}", duplicates(&all));
    let back = import_idml_with(&bytes, &|_| None).unwrap();
    assert!(back.stories.values().any(|s| s.source_id == page), "the story keeps {page}");
    assert!(back.spreads[0].items.iter().any(|i| i.source_id == spread), "the frame keeps {spread}");
    assert_eq!(back.page_count(), d.page_count());
    assert!(back.spreads[0].pages[0].parent.is_some() == d.spreads[0].pages[0].parent.is_some(), "the page keeps its parent");
}

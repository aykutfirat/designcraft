use std::sync::Arc;

use super::*;

use designcraft_color::swatch;
use designcraft_doc::{Content, FirstBaseline, Item, Kerning};
use designcraft_geom::{Affine, Point};

const NS: &str = r#"xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="14.0""#;

const FONTS: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<idPkg:Fonts xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="14.0"><FontFamily Self="di1" Name="DC Test"><Font Self="di1FontnDC Test Bold" FontFamily="DC Test" Name="DC Test Bold" PostScriptName="DCTest-Bold" Status="Installed" FontStyleName="Bold" FontType="OpenTypeCFF"/></FontFamily></idPkg:Fonts>"#;

/// `EPSTextData` in the layout InDesign writes for one run of pasted type.
fn eps_data(font: &str, m: [f64; 6], text: &str) -> Vec<u8> {
    let mut b = vec![0, 1, 0, 2, 2, 1, 0, 0];
    b.extend([font.len() as u8, 0x40, font.len() as u8]);
    b.extend(font.as_bytes());
    for v in m {
        b.extend(v.to_be_bytes());
    }
    b.extend([0u8; 24]);
    b.extend([2, 1, 0, 0]);
    b.extend([text.len() as u8, 0x40, text.len() as u8]);
    b.extend(text.as_bytes());
    b.extend([0, 0, 0, 0x10]);
    b.extend([0u8; 198]);
    b
}

/// The run of 16 pt type at 125% width with its baseline origin at (1000, -500) in its own space,
/// its outlines' box there, and the same outlines half as wide and 0.8 as tall in the item.
const RUN: [f64; 6] = [20.0, 0.0, 0.0, 16.0, 1000.0, -500.0];

fn eps_item(id: &str, data: &[u8]) -> String {
    format!(
        r#"<EPSText Self="{id}" ItemLayer="L1" FillColor="Color/Brand" StrokeWeight="1" ItemTransform="0.9 0 0 0.8 100 200"><Properties><PathBoundingBox Left="10" Top="20" Right="29.5" Bottom="30.4"/><EPSTextData><![CDATA[{}]]></EPSTextData><EPSTextAttributeBounds Top="-512" Left="1001" Bottom="-499" Right="1040"/></Properties><TextWrapPreference TextWrapMode="None"/></EPSText>"#,
        base64_encode(data)
    )
}

/// One page with `items` in a group moved by (-50, -20).
fn import(items: &str) -> Imported {
    let designmap = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Document {NS} Self="d" Name="pasted.indd"><idPkg:Graphic src="Resources/Graphic.xml"/><idPkg:Fonts src="Resources/Fonts.xml"/><Layer Self="L1" Name="Layer 1" Visible="true" Locked="false"/><idPkg:Spread src="Spreads/Spread_sp1.xml"/></Document>"#
    );
    let spread = format!(
        r#"<idPkg:Spread {NS}><Spread Self="sp1" PageCount="1" ItemTransform="1 0 0 1 0 0"><Page Self="p1" GeometricBounds="0 0 300 300" ItemTransform="1 0 0 1 0 0"/><Group Self="g1" ItemLayer="L1" ItemTransform="1 0 0 1 -50 -20">{items}</Group></Spread></idPkg:Spread>"#
    );
    let bytes = zip_files(&[
        ("designmap.xml", &designmap),
        ("Resources/Graphic.xml", GRAPHIC),
        ("Resources/Fonts.xml", FONTS),
        ("Spreads/Spread_sp1.xml", &spread),
    ]);
    import_idml_report(&bytes, &|_| None).unwrap()
}

/// The group's members and their transforms on the spread.
fn members(d: &Document) -> Vec<(Arc<Item>, Affine)> {
    let g = &d.spreads[0].items[0];
    let Content::Group { items } = &g.content else { panic!("not a group: {:?}", g.content) };
    items.iter().map(|it| (it.clone(), g.xf * it.xf)).collect()
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

/// Pasted type (`EPSText`) prints: a text frame holds its run in its font, size and width, filled
/// with the item's fill, with its baseline origin where InDesign prints it, the attribute box
/// mapped onto the path box, then the item's and the group's transforms (measured on InDesign's
/// own PDF). Exported and read back, it stays.
#[test]
fn pasted_type_prints_as_text_where_indesign_puts_it() {
    let im = import(&eps_item("e1", &eps_data("DCTest-Bold", RUN, "Tag 1")));
    assert!(im.warnings.is_empty(), "{:?}", im.warnings);
    let d = im.document;
    let found = members(&d);
    assert_eq!(found.len(), 1, "the pasted type is not imported");
    let (it, xf) = &found[0];
    assert_eq!(it.source_id, "e1");
    assert_eq!((it.fill.swatch.as_str(), it.stroke.swatch.as_str()), (swatch::NONE, swatch::NONE));
    let tf = it.text_frame().unwrap();
    assert!(tf.options.ignore_wrap);
    assert_eq!(tf.options.first_baseline, FirstBaseline::Fixed);
    let story = &d.stories[&tf.story];
    assert_eq!(story.text, "Tag 1");
    assert_eq!(story.frames, vec![it.id]);
    let o = &story.chars[0].format.over;
    assert_eq!((o.font_family.as_deref(), o.font_style.as_deref()), (Some("DC Test"), Some("Bold")));
    assert_eq!((o.size, o.h_scale, o.kerning, o.ligatures), (Some(16.0), Some(1.25), Some(Kerning::None), Some(false)));
    assert_eq!(o.fill.as_deref(), Some("Brand"));
    assert_eq!(story.chars[0].len, story.text.len());
    // Half as wide and 0.8 as tall in the item; the item scales by 0.9 and 0.8.
    let [a, b, c, dd, _, _] = xf.as_coeffs();
    assert!(close(a, 0.45) && close(b, 0.0) && close(c, 0.0) && close(dd, 0.64), "{xf:?}");
    // The origin: in the item 10 + (1000 - 1001) * 0.5 = 9.5 and 20 + (-500 + 512) * 0.8 = 29.6;
    // on the spread 9.5 * 0.9 + 100 - 50 and 29.6 * 0.8 + 200 - 20.
    let want = Point::new(58.55, 203.68);
    let cs = designcraft_compose::compose_story(&d, tf.story, &Default::default());
    let line = cs.frames.first().and_then(|f| f.lines.first()).expect("a line");
    assert_eq!(cs.frames[0].lines.len(), 1, "the run is one line");
    assert_eq!(line.range, 0..story.text.len(), "the whole run is set");
    let first = line.glyphs.first().expect("glyphs");
    let at = *xf * Point::new(first.x, line.baseline);
    assert!((at - want).hypot() < 1e-6, "origin at {at:?}, want {want:?}");

    let bytes = export_idml(&d);
    let back = import_idml_report(&bytes, &|_| None).unwrap();
    let again = members(&back.document);
    let (it2, xf2) = &again[0];
    let tf2 = it2.text_frame().unwrap();
    let story2 = &back.document.stories[&tf2.story];
    assert_eq!(story2.text, "Tag 1");
    assert_eq!(story2.chars[0].format.over.font_family.as_deref(), Some("DC Test"));
    let cs2 = designcraft_compose::compose_story(&back.document, tf2.story, &Default::default());
    let line2 = &cs2.frames[0].lines[0];
    let at2 = *xf2 * Point::new(line2.glyphs[0].x, line2.baseline);
    assert!((at2 - want).hypot() < 1e-6, "read back, origin at {at2:?}");
}

/// Blank pasted type prints nothing and leaves nothing; type in a layout not seen in InDesign's
/// files, or turned, is not drawn and says why; a font missing from the font list is read from
/// its PostScript name.
#[test]
fn pasted_type_that_cannot_be_read_is_named() {
    let blank = eps_item("e1", &eps_data("DCTest-Bold", RUN, " "));
    let mut odd = eps_data("DCTest-Bold", RUN, "Tag");
    odd[3] = 3;
    let odd = eps_item("e2", &odd);
    let turned = eps_item("e3", &eps_data("DCTest-Bold", [0.0, 16.0, -16.0, 0.0, 1000.0, -500.0], "Tag"));
    let mut longer = eps_data("DCTest-Bold", RUN, "Tag");
    longer.push(0);
    let longer = eps_item("e4", &longer);
    let unlisted = eps_item("e5", &eps_data("Other-Black", RUN, "Tag"));
    let im = import(&format!("{blank}{odd}{turned}{longer}{unlisted}"));
    let found = members(&im.document);
    assert_eq!(found.iter().map(|(it, _)| it.source_id.as_str()).collect::<Vec<_>>(), ["e5"]);
    assert_eq!(im.warnings.len(), 4, "{:?}", im.warnings);
    for id in ["e2", "e3", "e4"] {
        assert!(im.warnings.iter().any(|w| w.starts_with(&format!("EPSText {id}:")) && w.ends_with("it is not drawn")), "{id}: {:?}", im.warnings);
    }
    assert!(im.warnings.iter().any(|w| w.starts_with("EPSText e5:") && w.contains("Other-Black")), "{:?}", im.warnings);
    let story = &im.document.stories[&found[0].0.text_frame().unwrap().story];
    let o = &story.chars[0].format.over;
    assert_eq!((o.font_family.as_deref(), o.font_style.as_deref()), (Some("Other"), Some("Black")));
}

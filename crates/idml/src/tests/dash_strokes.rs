use super::*;
use designcraft_doc::{CornerAdjust, StrokeType};

const NS: &str = r#"xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="14.0""#;

/// One page with a square per entry of `strokes`, in order, each carrying those stroke attributes.
fn squares(strokes: &[&str]) -> Document {
    let items: String = strokes
        .iter()
        .enumerate()
        .map(|(i, a)| {
            format!(
                r#"<Rectangle Self="r{i}" ItemLayer="L1" ItemTransform="1 0 0 1 0 0" StrokeColor="Color/Black" {a}><Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray><PathPointType Anchor="10 10"/><PathPointType Anchor="10 50"/><PathPointType Anchor="50 50"/><PathPointType Anchor="50 10"/></PathPointArray></GeometryPathType></PathGeometry></Properties></Rectangle>"#
            )
        })
        .collect();
    let designmap = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Document {NS} Self="d" Name="dashes.indd"><idPkg:Graphic src="Resources/Graphic.xml"/><Layer Self="L1" Name="Layer 1" Visible="true" Locked="false"/><idPkg:Spread src="Spreads/Spread_sp1.xml"/></Document>"#
    );
    let spread = format!(
        r#"<idPkg:Spread {NS}><Spread Self="sp1" PageCount="1" ItemTransform="1 0 0 1 0 0"><Page Self="p1" GeometricBounds="0 0 100 100" ItemTransform="1 0 0 1 0 0"/>{items}</Spread></idPkg:Spread>"#
    );
    let bytes = zip_files(&[("designmap.xml", &designmap), ("Resources/Graphic.xml", GRAPHIC), ("Spreads/Spread_sp1.xml", &spread)]);
    import_idml_with(&bytes, &|_| None).unwrap()
}

fn kinds(d: &Document) -> Vec<(StrokeType, CornerAdjust)> {
    d.spreads[0].items.iter().map(|it| (it.stroke.kind.clone(), it.stroke.corner_adjust)).collect()
}

/// A dashed stroke prints the Stroke panel's dashes and gaps (`StrokeDashAndGap`), a canned
/// type's pattern in stroke weights, or, unset, 12 pt dashes and gaps; dashes and dots fit the
/// corners unless `StrokeCornerAdjustment` says otherwise (the designers' PDFs). Exported and read
/// back, the same.
#[test]
fn dashed_strokes_keep_their_pattern_and_corner_fit() {
    let d = squares(&[
        r#"StrokeWeight="1.75" StrokeType="StrokeStyle/$ID/Dashed" StrokeDashAndGap="3.5""#,
        r#"StrokeWeight="2" StrokeType="StrokeStyle/$ID/Canned Dashed 3x2""#,
        r#"StrokeWeight="1" StrokeType="StrokeStyle/$ID/Canned Dashed 4x4" StrokeCornerAdjustment="Dashes""#,
        r#"StrokeWeight="1" StrokeType="StrokeStyle/$ID/Dashed" StrokeDashAndGap="4 2 1 2" StrokeCornerAdjustment="None""#,
        r#"StrokeWeight="2" StrokeType="StrokeStyle/$ID/Dashed""#,
        r#"StrokeWeight="1" StrokeType="StrokeStyle/$ID/Dashed" StrokeDashAndGap="4 x""#,
        r#"StrokeWeight="1" StrokeType="StrokeStyle/$ID/Canned Dotted""#,
        r#"StrokeWeight="1" StrokeType="StrokeStyle/$ID/Canned Dotted" StrokeCornerAdjustment="Gaps""#,
        r#"StrokeWeight="1" StrokeType="StrokeStyle/$ID/Solid" StrokeCornerAdjustment="Gaps""#,
    ]);
    let dashed = |pattern: &[f64]| StrokeType::Dashed { pattern: pattern.to_vec() };
    let want = vec![
        (dashed(&[3.5]), CornerAdjust::DashesAndGaps),
        (dashed(&[6.0, 4.0]), CornerAdjust::DashesAndGaps),
        (dashed(&[4.0, 4.0]), CornerAdjust::Dashes),
        (dashed(&[4.0, 2.0, 1.0, 2.0]), CornerAdjust::None),
        (dashed(&[12.0]), CornerAdjust::DashesAndGaps),
        (dashed(&[12.0]), CornerAdjust::DashesAndGaps),
        (StrokeType::Dotted, CornerAdjust::DashesAndGaps),
        (StrokeType::Dotted, CornerAdjust::Gaps),
        (StrokeType::Solid, CornerAdjust::None),
    ];
    assert_eq!(kinds(&d), want);
    let bytes = export_idml(&d);
    let spreads = zip_text(&bytes, "Spreads/");
    assert!(spreads.contains(r#"StrokeDashAndGap="3.5""#) && spreads.contains(r#"StrokeCornerAdjustment="None""#), "{spreads}");
    assert_eq!(kinds(&import_idml_with(&bytes, &|_| None).unwrap()), want);
}

//! Pasted smooth shades: an axial shading pasted from another application (a `PastedSmoothShade`
//! in Graphic.xml, its PDF shading stored as binary contents) fills the item as a linear gradient
//! along the shading's axis.

use designcraft_color::{Gradient, GradientKind};
use designcraft_doc::Item;

use super::*;

/// The binary contents of an axial smooth shade: the shading matrix, one sampled function per
/// CMYK component (8 bits a sample), the axis on the shading's x-axis and the extend flags.
fn axial_contents(matrix: [f64; 6], samples: [&[u8]; 4], axis: (f64, f64), extend: (bool, bool)) -> Vec<u8> {
    let mut b = Vec::new();
    let d = |b: &mut Vec<u8>, v: f64| b.extend_from_slice(&v.to_be_bytes());
    let u = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_be_bytes());
    let h = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_be_bytes());
    for v in matrix {
        d(&mut b, v);
    }
    h(&mut b, 1);
    h(&mut b, 1);
    u(&mut b, 0);
    u(&mut b, 2);
    u(&mut b, 4);
    for s in samples {
        // Type 0 sampled function, one input and one output.
        u(&mut b, 0);
        u(&mut b, 1);
        u(&mut b, 1);
        // Domain and Range [0 1].
        for _ in 0..2 {
            u(&mut b, 0);
            h(&mut b, 1);
            d(&mut b, 0.0);
            d(&mut b, 1.0);
        }
        // Encode [0 size-1], Decode [0 1].
        u(&mut b, 1);
        u(&mut b, 1);
        d(&mut b, 0.0);
        d(&mut b, (s.len() - 1) as f64);
        u(&mut b, 1);
        d(&mut b, 0.0);
        d(&mut b, 1.0);
        h(&mut b, 0);
        u(&mut b, s.len() as u32);
        u(&mut b, 8);
        u(&mut b, s.len() as u32);
        b.extend_from_slice(s);
    }
    u(&mut b, 4);
    for v in [axis.0, 0.0, axis.1, 0.0, 0.0, 1.0] {
        d(&mut b, v);
    }
    u(&mut b, 2);
    h(&mut b, extend.0 as u16);
    h(&mut b, extend.1 as u16);
    b
}

fn shade(id: &str, contents_matrix: &str, contents: &[u8]) -> String {
    format!(
        r#"<PastedSmoothShade Self="PastedSmoothShade/{id}" ContentsType="AxialShade" ContentsMatrix="{contents_matrix}" Name="$ID/" ContentsVersion="0" SpotColorList="" ContentsEncoding="Ascii64Encoding" Visible="false">
    <Properties><Contents><![CDATA[{}]]></Contents></Properties>
  </PastedSmoothShade>"#,
        crate::base64_encode(contents)
    )
}

/// A package whose Graphic.xml carries `shades`, with a 100×40 rectangle filled with
/// `PastedSmoothShade/s1` (and the default, zero-length gradient tool vector InDesign writes).
fn package(shades: &str) -> Vec<u8> {
    let graphic = GRAPHIC.replace("</idPkg:Graphic>", &format!("{shades}\n</idPkg:Graphic>"));
    let spread = r#"<?xml version="1.0" encoding="UTF-8"?>
<idPkg:Spread xmlns:idPkg="http://ns.adobe.com/AdobeInDesign/idml/1.0/packaging" DOMVersion="16.0">
  <Spread Self="sp1" PageCount="1" ItemTransform="1 0 0 1 0 0">
    <Page Self="p1" AppliedMaster="m1" GeometricBounds="0 0 700 500" ItemTransform="1 0 0 1 0 0"/>
    <Rectangle Self="r" ItemLayer="L1" ItemTransform="1 0 0 1 100 100" FillColor="PastedSmoothShade/s1"
      GradientFillStart="0 0" GradientFillLength="0" GradientFillAngle="0">
      <Properties><PathGeometry><GeometryPathType PathOpen="false"><PathPointArray>
        <PathPointType Anchor="0 0"/><PathPointType Anchor="0 40"/><PathPointType Anchor="100 40"/><PathPointType Anchor="100 0"/>
      </PathPointArray></GeometryPathType></PathGeometry></Properties>
    </Rectangle>
  </Spread>
</idPkg:Spread>"#;
    zip_files(&[
        ("designmap.xml", DESIGNMAP),
        ("Resources/Graphic.xml", &graphic),
        ("Resources/Styles.xml", STYLES),
        ("Resources/Preferences.xml", PREFS),
        ("MasterSpreads/MasterSpread_m1.xml", MASTER),
        ("Spreads/Spread_sp1.xml", spread),
        ("Stories/Story_s1.xml", STORY),
    ])
}

fn rect(d: &Document) -> &Item {
    d.spreads[0].items.iter().find(|i| i.source_id == "r").unwrap()
}

fn fill_gradient(d: &Document) -> Gradient {
    let it = rect(d);
    let Some(SwatchValue::Gradient { gradient }) = d.swatch(&it.fill.swatch).map(|s| &s.value) else {
        panic!("fill {:?} is not a gradient", it.fill.swatch)
    };
    gradient.clone()
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-6
}

#[test]
fn an_axial_smooth_shade_fills_as_a_linear_gradient_along_its_axis() {
    // Shading space scaled by 100 and moved by (5, 10); the axis runs from x = 0.1 to 0.9, so in
    // the art's space from (15, 10) to (95, 10); the contents matrix flips y about 25: the item
    // sees the axis from (15, 40) to (95, 40).
    let cyan: &[u8] = &[0, 128, 255];
    let black: &[u8] = &[255, 255, 255];
    let c = axial_contents([100.0, 0.0, 0.0, 100.0, 5.0, 10.0], [cyan, &[0, 0, 0], &[0, 0, 0], black], (0.1, 0.9), (true, true));
    let d = import_idml(&package(&shade("s1", "1 0 0 -1 0 50", &c))).unwrap();
    let g = fill_gradient(&d);
    assert_eq!(g.kind, GradientKind::Linear);
    // Three samples on a straight line are two stops.
    assert_eq!(g.stops.len(), 2, "{:?}", g.stops);
    assert_eq!(g.stops[0].offset, 0.0);
    assert_eq!(g.stops[1].offset, 1.0);
    assert_eq!(g.stops[0].color, Color::cmyk(0.0, 0.0, 0.0, 1.0));
    assert_eq!(g.stops[1].color, Color::cmyk(1.0, 0.0, 0.0, 1.0));
    assert!(g.stops.iter().all(|s| s.opacity == 1.0));
    let v = rect(&d).fill.gradient_vector.expect("the shading's axis");
    assert!(near(v[0], 15.0) && near(v[1], 40.0) && near(v[2], 95.0) && near(v[3], 40.0), "{v:?}");
}

#[test]
fn a_smooth_shade_keeps_its_bends_and_paints_nothing_past_an_unextended_end() {
    // Magenta rises then falls: the middle sample is a bend that stays a stop. Neither end is
    // extended: past the axis the shading paints nothing, as in PDF.
    let c = axial_contents([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [&[0, 0, 0], &[0, 255, 0], &[0, 0, 0], &[0, 0, 0]], (0.0, 100.0), (false, false));
    let d = import_idml(&package(&shade("s1", "1 0 0 1 0 0", &c))).unwrap();
    let g = fill_gradient(&d);
    let opaque: Vec<_> = g.stops.iter().filter(|s| s.opacity == 1.0).collect();
    assert_eq!(opaque.len(), 3, "{:?}", g.stops);
    assert_eq!(opaque[1].color, Color::cmyk(0.0, 1.0, 0.0, 0.0));
    assert!((opaque[1].offset - 0.5).abs() < 1e-6);
    assert_eq!(g.sample(-0.01).1, 0.0);
    assert_eq!(g.sample(1.01).1, 0.0);
    assert_eq!(g.sample(0.001).1, 1.0);
    assert_eq!(g.sample(0.999).1, 1.0);
    assert_eq!(g.sample(0.5).1, 1.0);
    // An extended start pads with its first colour.
    let c = axial_contents([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [&[0, 0], &[0, 255], &[0, 0], &[0, 0]], (0.0, 100.0), (true, false));
    let g = fill_gradient(&import_idml(&package(&shade("s1", "1 0 0 1 0 0", &c))).unwrap());
    assert_eq!(g.sample(-0.5).1, 1.0);
    assert_eq!(g.sample(1.5).1, 0.0);
}

/// The warnings of importing `package`, after checking the rectangle is left unpainted.
fn unpainted_warnings(package: &[u8]) -> Vec<String> {
    let r = import_idml_report(package, &|_| None).unwrap();
    let it = rect(&r.document);
    assert_eq!(it.fill.swatch, designcraft_color::swatch::NONE);
    assert_eq!(it.fill.gradient_vector, None);
    r.warnings
}

#[test]
fn a_malformed_smooth_shade_leaves_the_item_unfilled_and_says_so() {
    let mut c = axial_contents([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [&[0, 9], &[0, 9], &[0, 9], &[0, 9]], (0.0, 1.0), (true, true));
    c.truncate(c.len() - 7);
    for contents in [c, Vec::new(), vec![0xff; 70]] {
        let w = unpainted_warnings(&package(&shade("s1", "1 0 0 1 0 0", &contents)));
        assert!(w.iter().any(|w| w.starts_with("item r: its fill, a pasted smooth shade, could not be read")), "{w:?}");
    }
}

#[test]
fn a_smooth_shade_of_another_kind_is_reported_as_unsupported() {
    let c = axial_contents([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [&[0, 9], &[0, 9], &[0, 9], &[0, 9]], (0.0, 1.0), (true, true));
    let radial = shade("s1", "1 0 0 1 0 0", &c).replace("AxialShade", "RadialShade");
    let w = unpainted_warnings(&package(&radial));
    assert!(w.iter().any(|w| w.contains("is an unsupported shade kind: RadialShade")), "{w:?}");
}

/// Contents of one sample a component, to be edited at the first function's fields.
fn one_sample() -> Vec<u8> {
    axial_contents([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [&[7], &[7], &[7], &[7]], (0.0, 1.0), (true, true))
}
/// Where the first function's fields are: its Decode pair, Size, sample byte length, samples.
const DECODE: usize = 64 + 84;
const SIZE: usize = 64 + 102;
const LEN: usize = 64 + 110;
const SAMPLES: usize = 64 + 114;

#[test]
fn a_sample_count_whose_bytes_overflow_is_refused() {
    // 2^29 samples of 8 bits claim 0 bytes when the product wraps in 32 bits.
    let mut c = one_sample();
    c[SIZE..SIZE + 4].copy_from_slice(&0x2000_0000u32.to_be_bytes());
    c[LEN..LEN + 4].copy_from_slice(&0u32.to_be_bytes());
    c.remove(SAMPLES);
    assert!(crate::shade::axial(&c, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
}

#[test]
fn numbers_that_overflow_give_no_colour() {
    // A Decode range across all doubles: its width is infinite, a zero sample 0 × ∞.
    let mut c = one_sample();
    c[DECODE..DECODE + 8].copy_from_slice(&(-1.7e308f64).to_be_bytes());
    c[DECODE + 8..DECODE + 16].copy_from_slice(&1.7e308f64.to_be_bytes());
    c[SAMPLES] = 0;
    assert!(crate::shade::axial(&c, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
    // A shading Domain across all doubles.
    let mut c = one_sample();
    let at = c.len() - 60 + 4 + 32;
    c[at..at + 8].copy_from_slice(&(-1.7e308f64).to_be_bytes());
    c[at + 8..at + 16].copy_from_slice(&1.7e308f64.to_be_bytes());
    assert!(crate::shade::axial(&c, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).is_err());
}

#[test]
fn a_finely_sampled_shade_reads_quickly() {
    // 100 000 samples of a straight ramp: one span, read at a bounded number of points.
    let n = 100_000usize;
    let ramp: Vec<u8> = (0..n).map(|i| (i * 255 / (n - 1)) as u8).collect();
    let zero = vec![0u8; n];
    let c = axial_contents([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], [&ramp, &zero, &zero, &zero], (0.0, 1.0), (true, true));
    let t = std::time::Instant::now();
    let s = crate::shade::axial(&c, [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]).unwrap();
    assert_eq!(s.gradient.stops.len(), 2);
    assert!(t.elapsed().as_secs_f64() < 2.0, "{:?}", t.elapsed());
}

//! `EPSText`: type InDesign keeps as text from artwork pasted into a document (an Illustrator or
//! EPS paste). The page item carries no path; it has two boxes and the run itself:
//!
//! - `EPSTextData` (base64): the run's font (PostScript name), a matrix from glyph space to the
//!   run's own space (y down: `[size·h 0 0 size x y]` with the baseline origin at `(x, y)`) and
//!   the text;
//! - `EPSTextAttributeBounds`: the outline bounds of the set glyphs in the run's space;
//! - `PathBoundingBox`: the same outlines in the item's inner space.
//!
//! InDesign prints the run with the attribute box mapped onto the path box (each axis scaled on
//! its own), then the item's `ItemTransform`: measured on InDesign's own PDF, the baseline and
//! the glyph sizes land within 0.1 pt of that rule.
//!
//! The data's layout is known only from InDesign's files (clean room): every item seen is one run
//! in the same layout, read here field by field. Anything else (other lengths, values where the
//! seen files have zeros, a turned or slanted matrix, text outside printable ASCII) is refused
//! with the reason, so the caller can say the item is not drawn.

use designcraft_geom::{Affine, Rect};

use crate::base64_decode;
use crate::xml::El;

/// One run of pasted type.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EpsRun {
    /// The font's PostScript name.
    pub font: String,
    /// Glyph space (1 unit = 1 pt at size 1) to the run's own space: `[a b c d x y]`.
    pub matrix: [f64; 6],
    pub text: String,
}

/// A run placed: what an item needs to show it as a text frame.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Placed {
    pub run: EpsRun,
    /// The run's own space to the item's inner space (the attribute box onto the path box).
    pub to_item: Affine,
    /// A frame in the run's own space holding the run on one line: its left edge at the baseline
    /// origin, its first baseline `size` below its top (see [`Placed::first_baseline`]).
    pub frame: Rect,
    /// Point size (the matrix's vertical scale) and horizontal scale (its horizontal scale over
    /// the size).
    pub size: f64,
    pub h_scale: f64,
}

impl Placed {
    /// The frame's first baseline offset below its top.
    pub fn first_baseline(&self) -> f64 {
        self.size
    }
}

/// Font sizes and horizontal scales InDesign accepts.
const SIZES: std::ops::RangeInclusive<f64> = 0.1..=1296.0;
const H_SCALES: std::ops::RangeInclusive<f64> = 0.01..=10.0;
/// The longest data the layout allows is 292 bytes plus two 255-byte strings; base64 text much
/// longer than that is not one run.
const MAX_BASE64: usize = 4096;

const HEAD: [u8; 4] = [0, 1, 0, 2];
const RECORD: [u8; 4] = [2, 1, 0, 0];
const END: [u8; 4] = [0, 0, 0, 0x10];
/// Zero bytes after the matrix and after the end mark in every file seen.
const MATRIX_PAD: usize = 24;
const TAIL_PAD: usize = 198;

/// Reads an `EPSText` item: `Ok(None)` when its text is blank (it prints nothing), the reason
/// when it can't be read.
pub(crate) fn place(e: &El) -> Result<Option<Placed>, String> {
    let data = e.prop_el("EPSTextData").ok_or("no EPSTextData")?.text_content();
    if data.len() > MAX_BASE64 {
        return Err(format!("EPSTextData of {} characters, longer than one run", data.len()));
    }
    let run = parse(&base64_decode(&data))?;
    if run.text.trim().is_empty() {
        return Ok(None);
    }
    let [a, b, c, d, x, y] = run.matrix;
    if b != 0.0 || c != 0.0 || a <= 0.0 || d <= 0.0 {
        return Err("a turned, slanted or mirrored run (not seen in InDesign's files)".into());
    }
    let (size, h_scale) = (d, a / d);
    if !SIZES.contains(&size) || !H_SCALES.contains(&h_scale) {
        return Err(format!("size {size} pt at {}% wide is outside InDesign's limits", h_scale * 100.0));
    }
    let attr = bounds(e, "EPSTextAttributeBounds")?;
    let path = bounds(e, "PathBoundingBox")?;
    let (sx, sy) = (path.width() / attr.width(), path.height() / attr.height());
    if ![sx, sy].iter().all(|v| v.is_finite() && *v > 0.0) {
        return Err("its attribute box or path box is empty".into());
    }
    let to_item = Affine::new([sx, 0.0, 0.0, sy, path.x0 - attr.x0 * sx, path.y0 - attr.y0 * sy]);
    // One em to the right of the outlines leaves room for the last glyph's side bearing, so the
    // run never wraps; one em below the baseline holds the descenders.
    let frame = Rect::new(x, y - size, attr.x1.max(x) + size, y + size);
    if ![frame.x0, frame.y0, frame.x1, frame.y1].iter().all(|v| v.is_finite()) {
        return Err("its position is not a finite number".into());
    }
    Ok(Some(Placed { run, to_item, frame, size, h_scale }))
}

/// A `Left Top Right Bottom` box of the item's `Properties`.
fn bounds(e: &El, name: &str) -> Result<Rect, String> {
    let b = e.prop_el(name).ok_or_else(|| format!("no {name}"))?;
    let v = |k: &str| b.num(k).filter(|v| v.is_finite()).ok_or_else(|| format!("{name} without a number for {k}"));
    let (l, t, r, bt) = (v("Left")?, v("Top")?, v("Right")?, v("Bottom")?);
    if r < l || bt < t {
        return Err(format!("{name} is inside out"));
    }
    Ok(Rect::new(l, t, r, bt))
}

/// The run in `EPSTextData`, in the one layout seen (big-endian): `00 01 00 02`, a record mark
/// `02 01 00 00`, the font name, six 8-byte floats (the matrix), 24 zero bytes, a record mark, the
/// text, `00 00 00 10` and 198 zero bytes. A string is its length `n`, `0x40`, `n` again, then `n`
/// bytes.
pub(crate) fn parse(data: &[u8]) -> Result<EpsRun, String> {
    let mut r = Reader { data, at: 0 };
    r.mark(&HEAD, "header")?;
    r.mark(&RECORD, "font record")?;
    let font = r.string("font name", |b| b.is_ascii_graphic())?;
    let mut matrix = [0.0; 6];
    for m in &mut matrix {
        *m = r.float()?;
    }
    if !matrix.iter().all(|v| v.is_finite()) {
        return Err("a matrix that is not finite".into());
    }
    r.zeros(MATRIX_PAD, "after the matrix")?;
    r.mark(&RECORD, "text record")?;
    let text = r.string("text", |b| b == b' ' || b.is_ascii_graphic())?;
    r.mark(&END, "end mark")?;
    r.zeros(TAIL_PAD, "at the end")?;
    if r.at != data.len() {
        return Err(format!("{} bytes more than the layout seen in InDesign's files", data.len().saturating_sub(r.at)));
    }
    if font.is_empty() {
        return Err("no font name".into());
    }
    Ok(EpsRun { font, matrix, text })
}

struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize, what: &str) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).filter(|e| *e <= self.data.len()).ok_or_else(|| format!("data ends inside the {what}"))?;
        let s = self.data.get(self.at..end).ok_or_else(|| format!("data ends inside the {what}"))?;
        self.at = end;
        Ok(s)
    }

    fn mark(&mut self, want: &[u8], what: &str) -> Result<(), String> {
        if self.take(want.len(), what)? != want {
            return Err(format!("an unknown {what} (not the layout seen in InDesign's files)"));
        }
        Ok(())
    }

    fn zeros(&mut self, n: usize, what: &str) -> Result<(), String> {
        if self.take(n, what)?.iter().any(|b| *b != 0) {
            return Err(format!("values {what} where InDesign's files have zeros"));
        }
        Ok(())
    }

    fn float(&mut self) -> Result<f64, String> {
        let b = self.take(8, "matrix")?;
        let a: [u8; 8] = b.try_into().map_err(|_| "data ends inside the matrix".to_string())?;
        Ok(f64::from_be_bytes(a))
    }

    fn string(&mut self, what: &str, ok: impl Fn(u8) -> bool) -> Result<String, String> {
        let head = self.take(3, what)?;
        let (n, tag, again) = (head.first().copied(), head.get(1).copied(), head.get(2).copied());
        let n = match (n, tag, again) {
            (Some(n), Some(0x40), Some(m)) if n == m => n as usize,
            _ => return Err(format!("an unknown {what} length (not the layout seen in InDesign's files)")),
        };
        let bytes = self.take(n, what)?;
        if !bytes.iter().all(|b| ok(*b)) {
            return Err(format!("{what} outside printable ASCII (its encoding is not known)"));
        }
        Ok(bytes.iter().map(|b| char::from(*b)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One run in the layout InDesign writes.
    fn data(font: &str, m: [f64; 6], text: &str) -> Vec<u8> {
        let mut b = [HEAD, RECORD].concat();
        b.extend([font.len() as u8, 0x40, font.len() as u8]);
        b.extend(font.as_bytes());
        m.iter().for_each(|v| b.extend(v.to_be_bytes()));
        b.extend([0u8; MATRIX_PAD]);
        b.extend(RECORD);
        b.extend([text.len() as u8, 0x40, text.len() as u8]);
        b.extend(text.as_bytes());
        b.extend(END);
        b.extend([0u8; TAIL_PAD]);
        b
    }

    #[test]
    fn the_run_layout_is_read_field_by_field() {
        let m = [20.0, 0.0, 0.0, 16.0, 1000.0, -500.0];
        let d = data("DCTest-Bold", m, "Tag 1");
        assert_eq!(d.len(), 292 + 11 + 5);
        assert_eq!(parse(&d).unwrap(), EpsRun { font: "DCTest-Bold".into(), matrix: m, text: "Tag 1".into() });
        for cut in [0, 7, 20, 60, d.len() - 1] {
            assert!(parse(&d[..cut]).is_err(), "cut at {cut}");
        }
        let mut more = d.clone();
        more.push(0);
        assert!(parse(&more).unwrap_err().contains("1 bytes more"));
        // A value where InDesign's files have zeros (after the matrix).
        let mut pad = d.clone();
        pad[8 + 3 + 11 + 48 + 3] = 1;
        assert!(parse(&pad).unwrap_err().contains("zeros"));
        // The two length bytes of a string differ.
        let mut len = d.clone();
        len[10] = 12;
        assert!(parse(&len).unwrap_err().contains("length"));
        // A text byte outside printable ASCII.
        let mut high = d.clone();
        high[d.len() - TAIL_PAD - END.len() - 1] = 0xE9;
        assert!(parse(&high).unwrap_err().contains("ASCII"));
        assert!(parse(&data("", m, "x")).unwrap_err().contains("font"));
        let mut nan = data("DCTest-Bold", m, "x");
        nan[8 + 3 + 11..8 + 3 + 11 + 8].copy_from_slice(&f64::NAN.to_be_bytes());
        assert!(parse(&nan).unwrap_err().contains("finite"));
    }
}

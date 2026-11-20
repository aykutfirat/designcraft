//! Optical kerning: pair spacing measured from the glyph outlines, for text whose kerning is
//! set to Optical.
//!
//! The font's own kern pairs are not used (Optical replaces Metrics, as in InDesign). Instead,
//! each glyph's ink is sampled into horizontal bands from the baseline to the cap height, and for
//! each pair the gap between the left glyph's right edge and the right glyph's left edge is read
//! in the bands where both have ink. Each band's gap counts at most `CAP_DEPTH` more than the
//! pair's nearest gap, so the open side of `c`, `e` or `r` is not taken for space to close. The
//! pair then moves `GAIN` of the way towards the face's target gap, within `MAX_TIGHTEN` and
//! `MAX_LOOSEN`, and every pair of a size takes the same size term on top: small type sets
//! looser, large type slightly tighter. Diagonal pairs (`AV`, `To`) and letter-punctuation pairs
//! (`r.`) close up; round pairs (`oo`) and pairs that nearly touch open.
//!
//! The target is `TARGET` em, lowered for a face whose own `nn` gap (its stem rhythm, read the
//! same way) is narrower than `STEM_REF` em: heavy and display weights set their letters closer
//! than a text weight does, and a single target spreads them wider than InDesign.
//!
//! The constants were read off InDesign's output (clean-room observation of PDFs it set with
//! Optical kerning, every pair's spacing against its glyph outlines): the gain and the size term
//! hold across the four weights of one text family and across sizes 8-34 pt; the target and its
//! slope are fitted over every face observed, each family checked against a fit without it, and
//! the target then lowered so no face sets wider than InDesign held out: a wide line cuts text,
//! a narrow one only loosens it.
//!
//! Profiles are cached per (face, glyph), so body text in Optical costs one outline walk per
//! distinct glyph.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use designcraft_fonts::{FontFace, ScopedFonts};
use designcraft_geom::{BezPath, PathEl, Point};

use crate::shape::Glyph;

/// Horizontal bands from the cap height down to the baseline.
const BANDS: usize = 50;
/// How much more than the pair's nearest gap one band's gap may count, in em.
const CAP_DEPTH: f64 = 0.06;
/// The gap pairs move towards, in em, and how far they move (1 = all the way).
const TARGET: f64 = 0.139376;
const GAIN: f64 = 0.3818;
/// A face whose `nn` gap is below `STEM_REF` em has its target lowered by `STEM_SLOPE` times the
/// difference.
const STEM_REF: f64 = 0.146274;
const STEM_SLOPE: f64 = 0.6618;
/// Tightest and loosest adjustment from the pair's shape, in em (before the size term).
const MAX_TIGHTEN: f64 = -0.12;
const MAX_LOOSEN: f64 = 0.06;
/// The size term, in em per point away from `SIZE_KNEE` points, read between `SIZE_MIN` and
/// `SIZE_MAX` points and held at those values outside them.
const SIZE_KNEE: f64 = 12.0;
const LOOSEN_PER_PT_BELOW: f64 = 0.0044;
const TIGHTEN_PER_PT_ABOVE: f64 = 0.00033;
const SIZE_MIN: f64 = 8.0;
const SIZE_MAX: f64 = 34.0;
/// A glyph wider or taller than this many em is not measured.
const MAX_EXTENT: f64 = 8.0;
const PROFILE_CACHE_MAX: usize = 20_000;
const STEM_CACHE_MAX: usize = 2_000;

/// A glyph's ink extent per band, in font units: `None` where the band holds no ink.
#[derive(Clone, Debug)]
pub struct Profile {
    bands: [Option<(f64, f64)>; BANDS],
}

impl Profile {
    /// Sample `path` (font units, y-down) into bands from the cap height `cap` (font units, above
    /// the baseline) down to the baseline.
    pub fn of(path: &BezPath, upem: f64, cap: f64) -> Profile {
        let mut bands = [None; BANDS];
        if !(upem.is_finite() && upem > 0.0 && cap.is_finite() && cap > 0.0 && cap <= MAX_EXTENT * upem) {
            return Profile { bands };
        }
        // A glyph drawn far outside its em is no letter (a hostile font): no profile, no kerning.
        let bbox = designcraft_geom::Shape::bounding_box(path);
        if !(bbox.x0.is_finite() && bbox.y0.is_finite() && bbox.x1.is_finite() && bbox.y1.is_finite())
            || bbox.width() > MAX_EXTENT * upem
            || bbox.height() > MAX_EXTENT * upem
        {
            return Profile { bands };
        }
        let y0 = -cap;
        let h = cap / BANDS as f64;
        let mut add = |a: Point, b: Point| {
            let (ya, yb) = (a.y.min(b.y), a.y.max(b.y));
            let first = ((ya - y0) / h).floor().max(0.0);
            let last = ((yb - y0) / h).floor().min(BANDS as f64 - 1.0);
            if first > last {
                return;
            }
            for i in first as usize..=last as usize {
                let (lo, hi) = (y0 + i as f64 * h, y0 + (i + 1) as f64 * h);
                // The segment is straight: its x extent within the band is at the clipped ends.
                let (xa, xb) = if (b.y - a.y).abs() < 1e-9 {
                    (a.x, b.x)
                } else {
                    let x_at = |y: f64| a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x);
                    (x_at(ya.max(lo)), x_at(yb.min(hi)))
                };
                let (lo_x, hi_x) = (xa.min(xb), xa.max(xb));
                if let Some(band) = bands.get_mut(i) {
                    *band = match *band {
                        None => Some((lo_x, hi_x)),
                        Some((l, r)) => Some((l.min(lo_x), r.max(hi_x))),
                    };
                }
            }
        };
        // Curves are flattened to a fraction of a band: finer makes no difference to the bands.
        let (mut cur, mut start) = (Point::ZERO, Point::ZERO);
        designcraft_geom::kurbo::flatten(path.iter(), h / 4.0, |el| match el {
            PathEl::MoveTo(p) => {
                cur = p;
                start = p;
            }
            PathEl::LineTo(p) | PathEl::QuadTo(_, p) | PathEl::CurveTo(_, _, p) => {
                add(cur, p);
                cur = p;
            }
            PathEl::ClosePath => {
                add(cur, start);
                cur = start;
            }
        });
        Profile { bands }
    }

    /// The ink gap between `self` (set first, advancing `adv`) and `next`, in font units: the mean
    /// over the bands where both have ink, each band counting at most `CAP_DEPTH` em more than the
    /// nearest; `None` when they share fewer than two bands.
    pub fn gap(&self, next: &Profile, adv: f64, upem: f64) -> Option<f64> {
        let gaps: Vec<f64> = self.bands.iter().zip(next.bands.iter()).filter_map(|(a, b)| Some(adv + b.as_ref()?.0 - a.as_ref()?.1)).collect();
        if gaps.len() < 2 {
            return None;
        }
        let deepest = gaps.iter().copied().fold(f64::INFINITY, f64::min) + CAP_DEPTH * upem;
        Some(gaps.iter().map(|g| g.min(deepest)).sum::<f64>() / gaps.len() as f64)
    }
}

static PROFILES: LazyLock<RwLock<HashMap<(u32, u32), Arc<Profile>>>> = LazyLock::new(Default::default);

fn profile_of(db: &ScopedFonts<'_>, face: &FontFace, gid: u32) -> Arc<Profile> {
    let key = (face.id(), gid);
    if let Some(p) = PROFILES.read().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return p.clone();
    }
    let p = Arc::new(Profile::of(&db.outline(face, gid), face.upem, face.cap_height));
    let mut w = PROFILES.write().unwrap_or_else(PoisonError::into_inner);
    if w.len() >= PROFILE_CACHE_MAX {
        w.clear();
    }
    w.entry(key).or_insert(p).clone()
}

static STEMS: LazyLock<RwLock<HashMap<u32, Option<f64>>>> = LazyLock::new(Default::default);

/// The face's `nn` gap in font units ([`Profile::gap`] of two `n` at the `n`'s advance); `None`
/// when the face has no `n` or its `n` has no ink to measure.
fn stem_gap(db: &ScopedFonts<'_>, face: &FontFace) -> Option<f64> {
    if let Some(g) = STEMS.read().unwrap_or_else(PoisonError::into_inner).get(&face.id()) {
        return *g;
    }
    let n = face.glyph_for('n');
    let g = if n == 0 {
        None
    } else {
        let p = profile_of(db, face, n);
        p.gap(&p, face.advance(n), face.upem)
    };
    let mut w = STEMS.write().unwrap_or_else(PoisonError::into_inner);
    if w.len() >= STEM_CACHE_MAX {
        w.clear();
    }
    *w.entry(face.id()).or_insert(g)
}

/// Whether `c` takes part in optical kerning: letters of the Latin, Greek and Cyrillic scripts,
/// digits and Western punctuation. Spaces, marks, joined and ideographic scripts keep their
/// font spacing, as do dashes (two bars end to end have no ink gap to measure, and `——` must
/// stay one continuous rule) and the fullwidth forms, which sit on the CJK em grid.
pub fn kernable(c: char) -> bool {
    use unicode_script::{Script, UnicodeScript};
    if is_dash(c) || ('\u{FF00}'..='\u{FFEF}').contains(&c) {
        return false;
    }
    if c.is_ascii_digit() || c.is_ascii_punctuation() || ('\u{2010}'..='\u{2027}').contains(&c) {
        return true;
    }
    c.is_alphabetic() && matches!(c.script(), Script::Latin | Script::Greek | Script::Cyrillic)
}

/// Dash punctuation (Unicode `Pd`) in the ranges optical kerning would otherwise touch.
fn is_dash(c: char) -> bool {
    matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2E3A}' | '\u{2E3B}' | '\u{FE58}' | '\u{FF0D}')
}

/// The size term for type set at `size` points, in em.
fn size_term(size: f64) -> f64 {
    // Infinities clamp to the nearest end; a size that is no number takes no size term.
    let size = if size.is_nan() { SIZE_KNEE } else { size.clamp(SIZE_MIN, SIZE_MAX) };
    LOOSEN_PER_PT_BELOW * (SIZE_KNEE - size).max(0.0) - TIGHTEN_PER_PT_ABOVE * (size - SIZE_KNEE).max(0.0)
}

/// The target gap of a face whose `nn` gap is `stem` (font units), in font units. A face whose
/// stem gap cannot be read keeps `TARGET`.
fn target(stem: Option<f64>, upem: f64) -> f64 {
    let lower = stem.filter(|s| s.is_finite()).map_or(0.0, |s| STEM_SLOPE * (STEM_REF * upem - s).max(0.0));
    TARGET * upem - lower
}

/// The adjustment for a pair set at `size` points, in font units: how far the first glyph's
/// advance moves. `gap` is the pair's [`Profile::gap`] and `stem` the face's [`stem_gap`];
/// without a gap (no two bands hold ink of both glyphs) the pair takes the size term only.
fn adjustment(gap: Option<f64>, stem: Option<f64>, size: f64, upem: f64) -> f64 {
    let shape = gap.map_or(0.0, |g| (GAIN * (target(stem, upem) - g)).clamp(MAX_TIGHTEN * upem, MAX_LOOSEN * upem));
    shape + size_term(size) * upem
}

/// Kern the pairs of one shaped run optically: the first glyph of each eligible pair gets its
/// advance adjusted. `tracking` is the tracking already added to each advance, in points. The size
/// term is read at the size the first glyph is set at (a synthesised superscript or subscript, or
/// a composite font's relative size, at its own size; horizontal scale scales the adjustment like
/// the advance).
pub(crate) fn kern_run(db: &ScopedFonts<'_>, run: &mut [Glyph], tracking: f64) {
    let eligible = |g: &Glyph| {
        g.len > 0
            && g.gid != 0
            && g.adv > 0.0
            && g.sx > 0.0
            && !g.upright
            && !g.shaping_rtl
            && g.tcy.is_none()
            && kernable(g.ch)
            && !g.face.glyph_is_mark(g.gid)
    };
    for i in 0..run.len().saturating_sub(1) {
        let Some((a, b)) = run.get(i).zip(run.get(i + 1)) else { break };
        if !eligible(a) || !eligible(b) || a.face.id() != b.face.id() {
            continue;
        }
        let face: &FontFace = &a.face;
        let (pa, pb) = (profile_of(db, face, a.gid), profile_of(db, face, b.gid));
        // The pair's distance as shaped (features such as `palt` change it), without tracking,
        // plus the glyphs' own x offsets; in font units.
        let adv = (a.adv - tracking + b.dx - a.dx) / a.sx;
        let adj = adjustment(pa.gap(&pb, adv, face.upem), stem_gap(db, face), a.size, face.upem);
        if adj.is_finite()
            && let Some(g) = run.get_mut(i)
        {
            g.adv += adj * g.sx;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use designcraft_geom::Rect;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> BezPath {
        designcraft_geom::Shape::to_path(&Rect::new(x0, y0, x1, y1), 0.1)
    }

    #[test]
    fn profile_reads_a_stem() {
        // A stem from x 100..200, baseline to y -500, in a 1000 upem with cap height 700: the
        // bands are 14 units high, and the stem fills the lowest 36 (500 / 14, rounded up).
        let p = Profile::of(&rect(100.0, -500.0, 200.0, 0.0), 1000.0, 700.0);
        let inked: Vec<_> = p.bands.iter().flatten().collect();
        assert_eq!(inked.len(), 36);
        assert!(inked.iter().all(|(l, r)| (*l - 100.0).abs() < 1e-9 && (*r - 200.0).abs() < 1e-9));
        // Two such stems 300 apart: the gap is 200 in every band.
        assert!((p.gap(&p, 300.0, 1000.0).unwrap() - 200.0).abs() < 1e-9);
    }

    #[test]
    fn no_shared_band_no_gap() {
        let high = Profile::of(&rect(0.0, -700.0, 100.0, -500.0), 1000.0, 700.0);
        let low = Profile::of(&rect(0.0, -100.0, 100.0, 0.0), 1000.0, 700.0);
        assert!(high.gap(&low, 200.0, 1000.0).is_none());
        // A glyph above the cap height has no ink in the bands.
        let above = Profile::of(&rect(0.0, -900.0, 100.0, -750.0), 1000.0, 700.0);
        assert!(above.bands.iter().all(Option::is_none));
    }

    #[test]
    fn a_deep_counter_counts_as_the_nearest_gap_plus_the_cap() {
        // A `c`-like glyph: a stem at x 0..100 and bars to x 400 at the top and bottom, set 500
        // before a stem at x 0..100. The bars are 100 from the next stem; the open side is 400.
        let mut c = rect(0.0, -700.0, 100.0, 0.0);
        c.extend(rect(0.0, -700.0, 400.0, -567.0).iter());
        c.extend(rect(0.0, -133.0, 400.0, 0.0).iter());
        let c = Profile::of(&c, 1000.0, 700.0);
        let stem = Profile::of(&rect(0.0, -700.0, 100.0, 0.0), 1000.0, 700.0);
        // 10 bands at 100 each end, 30 open bands counting 100 + 60 instead of 400.
        let gap = c.gap(&stem, 500.0, 1000.0).unwrap();
        assert!((gap - (20.0 * 100.0 + 30.0 * 160.0) / 50.0).abs() < 1e-9, "{gap}");
    }

    #[test]
    fn adjustment_moves_part_way_to_the_target_then_adds_the_size_term() {
        let at = |gap: Option<f64>, size: f64| adjustment(gap, None, size, 1000.0);
        // At 12 pt there is no size term: a pair at the target gap stays, a wider pair moves
        // GAIN of the excess in, a narrower one out, within the bounds.
        assert!(at(Some(139.376), 12.0).abs() < 1e-9);
        assert!((at(Some(239.376), 12.0) + 38.18).abs() < 1e-9);
        assert!((at(Some(39.376), 12.0) - 38.18).abs() < 1e-9);
        assert!((at(Some(1000.0), 12.0) + 120.0).abs() < 1e-9);
        assert!((at(Some(-500.0), 12.0) - 60.0).abs() < 1e-9);
        // The size term comes after the bounds; sizes outside 8-34 pt take the nearest end's,
        // infinities included; a size that is no number takes none.
        assert!((at(Some(1000.0), 8.0) - (-120.0 + 17.6)).abs() < 1e-9);
        assert!((at(Some(139.376), 6.0) - 17.6).abs() < 1e-9);
        assert!((at(Some(139.376), 10.0) - 8.8).abs() < 1e-9);
        assert!((at(Some(139.376), 34.0) + 7.26).abs() < 1e-9);
        assert!((at(Some(139.376), 72.0) + 7.26).abs() < 1e-9);
        assert!((at(Some(139.376), f64::INFINITY) + 7.26).abs() < 1e-9);
        assert!((at(Some(139.376), f64::NEG_INFINITY) - 17.6).abs() < 1e-9);
        assert!(at(Some(139.376), f64::NAN).abs() < 1e-9);
        // No gap to measure: the size term only.
        assert!((at(None, 10.0) - 8.8).abs() < 1e-9);
        assert!(at(None, 12.0).abs() < 1e-9);
        assert!(at(None, f64::NAN).abs() < 1e-9);
    }

    #[test]
    fn a_face_with_close_stems_has_a_lower_target() {
        let at = |gap: f64, stem: Option<f64>| adjustment(Some(gap), stem, 12.0, 1000.0);
        // A text face (stem gap at or above STEM_REF, or none read) keeps TARGET: a stem pair
        // such as `nn` is no reference, it moves by GAIN * (TARGET - its gap) too.
        for stem in [None, Some(146.274), Some(165.63), Some(f64::NAN)] {
            assert!((at(165.63, stem) - 0.3818 * (139.376 - 165.63)).abs() < 1e-9, "{stem:?}");
        }
        // A heavy face whose `nn` gap is 30 below STEM_REF aims 0.6618 * 30 lower: a pair at
        // TARGET closes, and one at the lowered target stays.
        assert!((at(139.376, Some(116.274)) + 0.3818 * 0.6618 * 30.0).abs() < 1e-9);
        assert!(at(139.376 - 0.6618 * 30.0, Some(116.274)).abs() < 1e-9);
        // Scaled with the em.
        assert!((adjustment(Some(278.752), Some(232.548), 12.0, 2000.0) + 2.0 * 0.3818 * 0.6618 * 30.0).abs() < 1e-9);
    }

    #[test]
    fn kernable_characters() {
        assert!(kernable('A') && kernable('é') && kernable('Ж') && kernable('Ω') && kernable('7') && kernable('.') && kernable('“'));
        assert!(!kernable(' ') && !kernable('\t') && !kernable('漢') && !kernable('ب') && !kernable('\u{301}'));
    }

    #[test]
    fn dashes_and_fullwidth_forms_keep_their_font_spacing() {
        // `--` and `——` have no ink gap to measure and would otherwise open up; `——` is one
        // continuous dash in Chinese text.
        for c in ['-', '\u{2010}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2E3A}', '\u{FF0D}'] {
            assert!(!kernable(c), "{c:?} is a dash");
        }
        // Fullwidth Latin letters, digits and punctuation sit on the CJK em grid.
        for c in ['\u{FF21}', '\u{FF41}', '\u{FF5A}', '\u{FF11}', '\u{FF0C}'] {
            assert!(!kernable(c), "{c:?} is a fullwidth form");
        }
        // Hyphenated and dashed words still kern on their letters.
        assert!(kernable('A') && kernable('.') && kernable('\u{2019}'));
    }
}

//! Dashes fitted to a path's anchor points, as InDesign lays a dashed or dotted stroke whose
//! corners it adjusts (Stroke panel → Corners).
//!
//! Observed on designers' PDFs (InDesign writes each segment's own dash array): every segment
//! between two anchor points, smooth ones included, holds the whole number of pattern periods
//! nearest its length and at least one; the pattern stretches or shrinks to fill the segment, and a
//! dash (or dot) is centred on every anchor, so an open path starts and ends on half a dash. When
//! dashes and gaps both adjust, each grows or shrinks by the same length: a 3-and-2 pattern keeps
//! its dash one weight longer than its gap on every segment. Adjusting only dashes or only gaps
//! follows by analogy (not observed): the other lengths stay as set.

use kurbo::{BezPath, CubicBez, Line, ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathEl, PathSeg, Point, QuadBez, Vec2};

/// Which lengths of a pattern stretch or shrink so whole periods fill a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    Dashes,
    Gaps,
    DashesAndGaps,
}

/// The most lengths a pattern may hold (after an odd pattern is repeated once).
const MAX_ENTRIES: usize = 128;
/// A segment shorter than this holds no period: its neighbours meet at its anchors.
const TINY: f64 = 1e-9;

/// The dashes of `pattern` laid along `bp` to fit its anchor points (see the module).
///
/// `pattern` alternates dash and gap lengths in points; an odd count repeats once, as a PDF dash
/// array does. Each dash comes back as its own open subpath, so a stroke's caps and joins draw it
/// (a dash across an anchor turns the corner with the stroke's join). A dash shorter than
/// `min_len` (a dot's zero length) is drawn `min_len` long along the path, centred where it was,
/// so round caps make it a dot on every renderer.
///
/// `None` when the pattern is empty, holds a negative or non-finite length or more than 128
/// lengths, has no positive period, or would lay more than `max_periods` periods along the path:
/// the caller then draws the plain pattern.
pub fn fitted_dashes(bp: &BezPath, pattern: &[f64], fit: Fit, min_len: f64, max_periods: f64, accuracy: f64) -> Option<BezPath> {
    let mut pat = pattern.to_vec();
    if !pat.len().is_multiple_of(2) {
        pat.extend_from_slice(pattern);
    }
    if pat.is_empty() || pat.len() > MAX_ENTRIES || pat.iter().any(|x| !x.is_finite() || *x < 0.0) {
        return None;
    }
    let period: f64 = pat.iter().sum();
    if !period.is_finite() || period <= 0.0 {
        return None;
    }
    let accuracy = if accuracy.is_finite() && accuracy > 0.0 { accuracy } else { 1e-3 };
    let min_len = if min_len.is_finite() { min_len.max(0.0) } else { 0.0 };
    // Every segment's length and periods first, so a degenerate pattern costs nothing.
    let mut runs = Vec::new();
    let mut total = 0.0;
    for (segs, closed) in subpaths(bp) {
        let mut laid = Vec::with_capacity(segs.len());
        for seg in segs {
            let len = seg.arclen(accuracy);
            if !len.is_finite() {
                return None;
            }
            if len <= TINY {
                continue;
            }
            let m = (len / period).round().max(1.0);
            total += m;
            if max_periods.is_nan() || total > max_periods {
                return None;
            }
            laid.push(Segment { table: Table::new(seg, len), periods: m });
        }
        runs.push((laid, closed));
    }
    let mut out = BezPath::new();
    for (segs, closed) in &runs {
        for piece in pieces(segs, *closed, &pat, period, fit) {
            draw_piece(segs, &piece, min_len, &mut out);
        }
    }
    Some(out)
}

/// One segment between two anchor points, measured.
struct Segment {
    table: Table,
    /// The whole periods it holds (at least one).
    periods: f64,
}

/// A stretch of one segment: its index in the run and the arc lengths where it starts and ends.
type Part = (usize, f64, f64);

/// The dashes along one subpath, each the parts of segments it covers.
fn pieces(segs: &[Segment], closed: bool, pat: &[f64], period: f64, fit: Fit) -> Vec<Vec<Part>> {
    let mut out: Vec<Vec<Part>> = Vec::new();
    // The dash running over the next anchor: the end of the segment just laid.
    let mut across: Vec<Part> = Vec::new();
    // The piece that holds the run's first anchor (a closed run finishes it with its last dash).
    let mut first: Option<usize> = None;
    for (j, seg) in segs.iter().enumerate() {
        let len = seg.table.len;
        let step = len / seg.periods;
        let e = fit_entries(pat, period, step, fit);
        let half = e.first().copied().unwrap_or(0.0) / 2.0;
        // The second half of the dash centred on the segment's first anchor.
        let mut start = std::mem::take(&mut across);
        start.push((j, 0.0, half.min(len)));
        if j == 0 {
            first = Some(out.len());
        }
        out.push(start);
        // Whole periods: the dashes inside each, then the dash centred where the next begins.
        let count = seg.periods as usize;
        for k in 0..count {
            let b = k as f64 * step;
            let mut at = b + half;
            for (i, len_i) in e.iter().enumerate().skip(1) {
                if i.is_multiple_of(2) {
                    out.push(vec![(j, at, (at + len_i).min(len))]);
                }
                at += len_i;
            }
            if k + 1 < count {
                let c = (k + 1) as f64 * step;
                out.push(vec![(j, (c - half).max(0.0), (c + half).min(len))]);
            }
        }
        // The first half of the dash centred on the segment's last anchor.
        across.push((j, (len - half).max(0.0), len));
    }
    if across.is_empty() {
        return out;
    }
    match first.and_then(|f| out.get_mut(f)) {
        // A closed run: its last dash and its first are one, centred on the first anchor.
        Some(f) if closed => {
            across.append(f);
            *f = across;
        }
        // An open run ends on half a dash.
        _ => out.push(across),
    }
    out
}

/// The pattern's lengths stretched or shrunk to sum to `target`, the lengths `fit` names each by
/// the same amount; a length that would go below zero stays at zero and the others take the rest.
/// When the fixed lengths alone exceed `target` (or nothing may change), every length scales.
fn fit_entries(pat: &[f64], period: f64, target: f64, fit: Fit) -> Vec<f64> {
    let adjusts = |i: usize| match fit {
        Fit::Dashes => i.is_multiple_of(2),
        Fit::Gaps => !i.is_multiple_of(2),
        Fit::DashesAndGaps => true,
    };
    let fixed: f64 = pat.iter().enumerate().filter(|(i, _)| !adjusts(*i)).map(|(_, x)| x).sum();
    let room = target - fixed;
    let mut active: Vec<usize> = (0..pat.len()).filter(|i| adjusts(*i)).collect();
    if room > 0.0 && !active.is_empty() {
        // The same change for every active length; a length it would take below zero drops out
        // at zero (at most one round per length).
        for _ in 0..=pat.len() {
            let sum: f64 = active.iter().filter_map(|i| pat.get(*i)).sum();
            let delta = (room - sum) / active.len() as f64;
            let before = active.len();
            active.retain(|i| pat.get(*i).is_some_and(|x| x + delta > 0.0));
            if active.len() == before || active.is_empty() {
                return pat
                    .iter()
                    .enumerate()
                    .map(|(i, x)| match (adjusts(i), active.contains(&i)) {
                        (false, _) => *x,
                        (true, true) => x + delta,
                        (true, false) => 0.0,
                    })
                    .collect();
            }
        }
    }
    let scale = if period > 0.0 { target / period } else { 1.0 };
    pat.iter().map(|x| x * scale).collect()
}

/// Appends one dash to `out`: the parts' curves, or a `min_len` stroke along the path where a
/// shorter dash is centred.
fn draw_piece(segs: &[Segment], piece: &[Part], min_len: f64, out: &mut BezPath) {
    let total: f64 = piece.iter().map(|(_, a, b)| (b - a).max(0.0)).sum();
    if total < min_len || total <= 0.0 {
        if min_len <= 0.0 {
            return;
        }
        // The point halfway along the dash, and the path's direction there.
        let mut left = total / 2.0;
        let mut at = None;
        for (j, a, b) in piece {
            let Some(seg) = segs.get(*j) else { continue };
            let span = (b - a).max(0.0);
            if left <= span || at.is_none() {
                at = Some((seg, a + left.min(span)));
            }
            if left <= span {
                break;
            }
            left -= span;
        }
        let Some((seg, s)) = at else { return };
        let t = seg.table.t_at(s);
        let p = seg.table.seg.eval(t);
        let d = direction(&seg.table.seg, t) * (min_len / 2.0);
        out.move_to(p - d);
        out.line_to(p + d);
        return;
    }
    let mut started = false;
    for (j, a, b) in piece {
        let Some(seg) = segs.get(*j) else { continue };
        if b - a <= 0.0 {
            continue;
        }
        let part = seg.table.seg.subsegment(seg.table.t_at(*a)..seg.table.t_at(*b));
        if !started {
            out.move_to(part.start());
            started = true;
        }
        match part {
            PathSeg::Line(l) => out.line_to(l.p1),
            PathSeg::Quad(q) => out.quad_to(q.p1, q.p2),
            PathSeg::Cubic(c) => out.curve_to(c.p1, c.p2, c.p3),
        }
    }
}

/// The unit direction of `seg` at `t`; its chord's where the derivative vanishes.
fn direction(seg: &PathSeg, t: f64) -> Vec2 {
    let d = match seg {
        PathSeg::Line(l) => l.p1 - l.p0,
        PathSeg::Quad(q) => q.deriv().eval(t).to_vec2(),
        PathSeg::Cubic(c) => c.deriv().eval(t).to_vec2(),
    };
    let chord = seg.end() - seg.start();
    [d, chord].into_iter().find(|v| v.hypot() > TINY).map_or(Vec2::new(1.0, 0.0), |v| v / v.hypot())
}

/// The segments of each subpath of `bp` and whether it is closed (a close adds the line back to
/// its start).
fn subpaths(bp: &BezPath) -> Vec<(Vec<PathSeg>, bool)> {
    let mut out = Vec::new();
    let mut segs = Vec::new();
    let (mut start, mut cur) = (Point::ZERO, Point::ZERO);
    for el in bp.elements() {
        match *el {
            PathEl::MoveTo(p) => {
                if !segs.is_empty() {
                    out.push((std::mem::take(&mut segs), false));
                }
                (start, cur) = (p, p);
            }
            PathEl::LineTo(p) => {
                segs.push(PathSeg::Line(Line::new(cur, p)));
                cur = p;
            }
            PathEl::QuadTo(p1, p2) => {
                segs.push(PathSeg::Quad(QuadBez::new(cur, p1, p2)));
                cur = p2;
            }
            PathEl::CurveTo(p1, p2, p3) => {
                segs.push(PathSeg::Cubic(CubicBez::new(cur, p1, p2, p3)));
                cur = p3;
            }
            PathEl::ClosePath => {
                if cur != start {
                    segs.push(PathSeg::Line(Line::new(cur, start)));
                }
                if !segs.is_empty() {
                    out.push((std::mem::take(&mut segs), true));
                }
                cur = start;
            }
        }
    }
    if !segs.is_empty() {
        out.push((segs, false));
    }
    out
}

/// A segment's arc length tabulated against its parameter, for quick lookups of the parameter at
/// a length (a fine polyline, scaled to the measured length).
struct Table {
    seg: PathSeg,
    len: f64,
    ts: Vec<f64>,
    ss: Vec<f64>,
}

impl Table {
    fn new(seg: PathSeg, len: f64) -> Self {
        // About a step per point of length, 16 to 512 steps; a line needs one.
        let steps = match seg {
            PathSeg::Line(_) => 1,
            _ => (len.ceil().clamp(16.0, 512.0)) as usize,
        };
        let mut ts = Vec::with_capacity(steps + 1);
        let mut ss = Vec::with_capacity(steps + 1);
        let mut prev = seg.eval(0.0);
        let mut acc = 0.0;
        ts.push(0.0);
        ss.push(0.0);
        for k in 1..=steps {
            let t = k as f64 / steps as f64;
            let p = seg.eval(t);
            acc += (p - prev).hypot();
            prev = p;
            ts.push(t);
            ss.push(acc);
        }
        if acc > 0.0 {
            let f = len / acc;
            ss.iter_mut().for_each(|s| *s *= f);
        }
        Table { seg, len, ts, ss }
    }

    /// The parameter at arc length `s` from the segment's start.
    fn t_at(&self, s: f64) -> f64 {
        if s <= 0.0 {
            return 0.0;
        }
        if s >= self.len {
            return 1.0;
        }
        let k = self.ss.partition_point(|x| *x < s).max(1);
        match (self.ss.get(k - 1), self.ss.get(k), self.ts.get(k - 1), self.ts.get(k)) {
            (Some(s0), Some(s1), Some(t0), Some(t1)) if s1 > s0 => t0 + (t1 - t0) * (s - s0) / (s1 - s0),
            (_, _, Some(t0), _) => *t0,
            _ => 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dashes of `bp` as (start, end) points and arc length, in order.
    fn dashes(bp: &BezPath) -> Vec<(Point, Point, f64)> {
        let mut out = Vec::new();
        for (segs, _) in subpaths(bp) {
            let (Some(a), Some(b)) = (segs.first(), segs.last()) else { continue };
            out.push((a.start(), b.end(), segs.iter().map(|s| s.arclen(1e-6)).sum()));
        }
        out
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-3
    }

    /// A 100 by 60 rectangle with a 3.5 dash and gap (period 7): the long sides take 14 periods
    /// (7.142857 each), the short 9 (6.666667); a dash is centred on every corner, half on each
    /// side, and runs round it.
    #[test]
    fn rectangle_dashes_centre_on_corners() {
        let mut bp = BezPath::new();
        bp.move_to((0.0, 0.0));
        bp.line_to((100.0, 0.0));
        bp.line_to((100.0, 60.0));
        bp.line_to((0.0, 60.0));
        bp.close_path();
        let out = fitted_dashes(&bp, &[3.5], Fit::DashesAndGaps, 0.0, 1e4, 1e-6).unwrap();
        let d = dashes(&out);
        // 14 + 9 + 14 + 9 periods, one dash each.
        assert_eq!(d.len(), 46);
        let long = 100.0 / 14.0 / 2.0;
        let short = 60.0 / 9.0 / 2.0;
        // The corner dashes: half of each side's dash on either side of the corner.
        let corner = d.iter().find(|(a, b, _)| close(a.x, 100.0 - long / 2.0) && close(a.y, 0.0) && close(b.x, 100.0) && close(b.y, short / 2.0));
        assert!(corner.is_some(), "a dash turns the top-right corner: {:?}", &d[..3]);
        // The first anchor's dash is one piece: the end of the closing side and the start of the first.
        let first = d.iter().find(|(a, _, _)| close(a.x, 0.0) && close(a.y, short / 2.0));
        assert!(first.is_some_and(|(_, b, l)| close(b.x, long / 2.0) && close(b.y, 0.0) && close(*l, (long + short) / 2.0)));
        // Inside the top side: dashes of 100/28 every 100/14.
        assert!(
            d.iter().any(|(a, b, _)| close(a.y, 0.0)
                && close(b.y, 0.0)
                && close(a.x, 100.0 / 14.0 - long / 2.0)
                && close(b.x, 100.0 / 14.0 + long / 2.0))
        );
    }

    /// An open line starts and ends on half a dash.
    #[test]
    fn open_paths_end_on_half_dashes() {
        let mut bp = BezPath::new();
        bp.move_to((0.0, 0.0));
        bp.line_to((50.0, 0.0));
        let out = fitted_dashes(&bp, &[4.0, 6.0], Fit::DashesAndGaps, 0.0, 1e4, 1e-6).unwrap();
        let d = dashes(&out);
        // 5 periods of 10: half dash, 4 whole dashes, half dash.
        assert_eq!(d.len(), 6);
        assert!(close(d[0].2, 2.0) && close(d[5].2, 2.0) && d[1..5].iter().all(|x| close(x.2, 4.0)));
        assert!(close(d[0].0.x, 0.0) && close(d[5].1.x, 50.0));
    }

    /// Dashes and gaps grow by the same length: a 3-and-2 pattern on a 12-long line holds two
    /// periods of 6, dash 3.5 and gap 2.5 (the dash stays one longer than the gap).
    #[test]
    fn dashes_and_gaps_change_by_the_same_length() {
        assert_eq!(fit_entries(&[3.0, 2.0], 5.0, 6.0, Fit::DashesAndGaps), vec![3.5, 2.5]);
        assert_eq!(fit_entries(&[3.0, 2.0], 5.0, 6.0, Fit::Gaps), vec![3.0, 3.0]);
        assert_eq!(fit_entries(&[3.0, 2.0], 5.0, 6.0, Fit::Dashes), vec![4.0, 2.0]);
        // Shrinking past zero: the gap stops at zero, the dash takes the rest.
        assert_eq!(fit_entries(&[3.0, 2.0], 5.0, 0.5, Fit::DashesAndGaps), vec![0.5, 0.0]);
        // The fixed gaps alone exceed the target: everything scales.
        let scaled = fit_entries(&[3.0, 2.0], 5.0, 1.0, Fit::Dashes);
        assert!(scaled.len() == 2 && close(scaled[0], 0.6) && close(scaled[1], 0.4), "{scaled:?}");
    }

    /// Dots (zero-length dashes) sit on every anchor and evenly between, each drawn `min_len` long.
    #[test]
    fn dots_sit_on_anchors() {
        let mut bp = BezPath::new();
        bp.move_to((0.0, 0.0));
        bp.line_to((31.0, 0.0));
        bp.line_to((31.0, 20.0));
        let out = fitted_dashes(&bp, &[0.0, 3.0], Fit::Gaps, 0.01, 1e4, 1e-6).unwrap();
        let d = dashes(&out);
        // 31 / 3 → 10 periods of 3.1; 20 / 3 → 7 of 2.857: 10 + 7 + 1 dots.
        assert_eq!(d.len(), 18);
        assert!(d.iter().all(|x| close(x.2, 0.01)));
        let centre = |x: &(Point, Point, f64)| x.0.midpoint(x.1);
        assert!(close(centre(&d[0]).x, 0.0) && close(centre(&d[1]).x, 3.1));
        assert!(d.iter().any(|x| close(centre(x).x, 31.0) && close(centre(x).y, 0.0)), "a dot on the corner");
        assert!(close(centre(&d[17]).y, 20.0));
    }

    /// Smooth anchors are corners too: a circle of four arcs takes whole periods per arc.
    #[test]
    fn circle_arcs_each_take_whole_periods() {
        let circle = kurbo::Circle::new((0.0, 0.0), 50.0);
        let bp = kurbo::Shape::to_path(&circle, 1e-9);
        let n = bp.elements().iter().filter(|e| matches!(e, PathEl::CurveTo(..))).count();
        let out = fitted_dashes(&bp, &[5.0], Fit::DashesAndGaps, 0.0, 1e4, 1e-6).unwrap();
        let arc = bp.segments().next().unwrap().arclen(1e-9);
        let m = (arc / 10.0).round();
        // Per arc: m periods, the dash on its first anchor shared with the arc before.
        assert_eq!(dashes(&out).len(), n * m as usize);
        let lens: Vec<f64> = dashes(&out).iter().map(|x| x.2).collect();
        assert!(lens.iter().all(|l| close(*l, arc / m / 2.0)), "{lens:?}");
    }

    #[test]
    fn hostile_patterns_draw_plain() {
        let mut bp = BezPath::new();
        bp.move_to((0.0, 0.0));
        bp.line_to((1e6, 0.0));
        assert!(fitted_dashes(&bp, &[], Fit::DashesAndGaps, 0.0, 1e4, 1e-3).is_none());
        assert!(fitted_dashes(&bp, &[0.0, 0.0], Fit::DashesAndGaps, 0.0, 1e4, 1e-3).is_none());
        assert!(fitted_dashes(&bp, &[f64::NAN, 1.0], Fit::DashesAndGaps, 0.0, 1e4, 1e-3).is_none());
        assert!(fitted_dashes(&bp, &[-1.0, 2.0], Fit::DashesAndGaps, 0.0, 1e4, 1e-3).is_none());
        assert!(fitted_dashes(&bp, &[1.0; 200], Fit::DashesAndGaps, 0.0, 1e9, 1e-3).is_none());
        // A million periods past the budget.
        assert!(fitted_dashes(&bp, &[0.5], Fit::DashesAndGaps, 0.0, 1e4, 1e-3).is_none());
        let mut nan = BezPath::new();
        nan.move_to((0.0, 0.0));
        nan.line_to((f64::NAN, 0.0));
        assert!(fitted_dashes(&nan, &[1.0], Fit::DashesAndGaps, 0.0, 1e4, 1e-3).is_none());
    }
}

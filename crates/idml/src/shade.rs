//! Pasted smooth shades (`PastedSmoothShade` in Graphic.xml): a shading pasted from another
//! application, kept as its PDF shading in binary contents. An axial shading becomes a linear
//! gradient along its axis.
//!
//! The contents (big-endian): the shading's matrix (six doubles, shading space to the art's
//! space); a header ending with the number of colour components; one PDF type 0 (sampled)
//! function per component, each with its Domain, Range, Encode and Decode, Size, BitsPerSample
//! and samples; then the shading's Coords, Domain, type and Extend flags.

use designcraft_color::{Color, Gradient, GradientKind, GradientStop};

/// An axial shading as a linear gradient and its axis (start and end, in the item's own space).
pub(crate) struct AxialShade {
    pub gradient: Gradient,
    pub axis: [f64; 4],
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self.at.checked_add(n).and_then(|end| self.b.get(self.at..end)).ok_or_else(|| format!("contents end at byte {}", self.b.len()))?;
        self.at += n;
        Ok(s)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], String> {
        let s = self.take(N)?;
        <[u8; N]>::try_from(s).map_err(|_| "a short read".to_string())
    }
    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.array()?))
    }
    fn f64(&mut self) -> Result<f64, String> {
        let v = f64::from_be_bytes(self.array()?);
        if v.is_finite() { Ok(v) } else { Err(format!("a non-finite number at byte {}", self.at - 8)) }
    }
    fn pair(&mut self) -> Result<(f64, f64), String> {
        Ok((self.f64()?, self.f64()?))
    }
}

/// A PDF type 0 function of one input and one output.
struct Sampled {
    domain: (f64, f64),
    encode: (f64, f64),
    decode: (f64, f64),
    max: f64,
    samples: Vec<f64>,
}

impl Sampled {
    fn read(r: &mut Reader) -> Result<Self, String> {
        let (ty, m, n) = (r.u32()?, r.u32()?, r.u32()?);
        if (ty, m, n) != (0, 1, 1) {
            return Err(format!("a function of type {ty} with {m} inputs and {n} outputs"));
        }
        r.take(6)?;
        let domain = r.pair()?;
        r.take(6)?;
        let _range = r.pair()?;
        r.take(8)?;
        let encode = r.pair()?;
        r.take(4)?;
        let decode = r.pair()?;
        r.take(2)?;
        let (size, bps, len) = (r.u32()?, r.u32()?, r.u32()?);
        // In 64 bits: on a 32-bit target a size times its bits could wrap.
        if size == 0 || !matches!(bps, 8 | 16) || u64::from(len) != u64::from(size) * u64::from(bps) / 8 {
            return Err(format!("{size} samples of {bps} bits in {len} bytes"));
        }
        let data = r.take(usize::try_from(len).map_err(|_| format!("{len} bytes of samples"))?)?;
        let samples: Vec<f64> = if bps == 8 {
            data.iter().map(|v| f64::from(*v)).collect()
        } else {
            data.as_chunks::<2>().0.iter().map(|c| f64::from(u16::from_be_bytes(*c))).collect()
        };
        if samples.is_empty() {
            return Err("a function with no samples".into());
        }
        Ok(Sampled { domain, encode, decode, max: f64::from((1u32 << bps) - 1), samples })
    }

    /// The function's value at `t`, interpolating between samples, as PDF does (not a number
    /// when its numbers overflow).
    fn eval(&self, t: f64) -> f64 {
        let Some(last) = self.samples.len().checked_sub(1) else { return f64::NAN };
        let (d0, d1) = (self.domain.0.min(self.domain.1), self.domain.0.max(self.domain.1));
        let t = t.clamp(d0, d1);
        let span = self.domain.1 - self.domain.0;
        let e = if span.abs() > 1e-12 { self.encode.0 + (t - self.domain.0) / span * (self.encode.1 - self.encode.0) } else { self.encode.0 };
        if !e.is_finite() {
            return f64::NAN;
        }
        let e = e.clamp(0.0, last as f64);
        let i = (e.floor() as usize).min(last);
        let j = (i + 1).min(last);
        let (Some(a), Some(b)) = (self.samples.get(i), self.samples.get(j)) else { return f64::NAN };
        let s = a + (b - a) * (e - i as f64);
        let v = self.decode.0 + s / self.max * (self.decode.1 - self.decode.0);
        if v.is_finite() { v.clamp(0.0, 1.0) } else { f64::NAN }
    }
}

fn apply(m: &[f64; 6], x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

/// Within this of a straight line between its neighbours a sample adds nothing.
const FLAT: f64 = 1.0 / 255.0;
/// The share of the axis over which an unextended end fades out.
const EDGE: f64 = 1e-4;
/// The most points along the axis the shading is sampled at: finer than any print shows, and it
/// bounds the work of merging straight runs.
const MAX_STEPS: usize = 1024;

/// Decodes an axial shade's `contents`; `contents_matrix` maps the art's space to the item's.
pub(crate) fn axial(contents: &[u8], contents_matrix: [f64; 6]) -> Result<AxialShade, String> {
    let mut r = Reader { b: contents, at: 0 };
    let mut sm = [0.0; 6];
    for v in &mut sm {
        *v = r.f64()?;
    }
    r.take(12)?;
    let n = r.u32()?;
    if n != 4 {
        return Err(format!("{n} colour components (only CMYK is read)"));
    }
    let fns = (0..n).map(|_| Sampled::read(&mut r)).collect::<Result<Vec<_>, _>>()?;
    let _coords_len = r.u32()?;
    let (p0, p1) = (r.pair()?, r.pair()?);
    let (t0, t1) = r.pair()?;
    let ty = r.u32()?;
    if ty != 2 {
        return Err(format!("shading type {ty}, not axial"));
    }
    let extend = (r.u16()? != 0, r.u16()? != 0);
    if (t1 - t0).abs() < 1e-12 || !(t1 - t0).is_finite() {
        return Err(format!("a domain from {t0} to {t1}"));
    }
    let to_item = |(x, y): (f64, f64)| {
        let (x, y) = apply(&sm, x, y);
        apply(&contents_matrix, x, y)
    };
    let (q0, q1) = (to_item(p0), to_item(p1));
    if !(q0.0.is_finite() && q0.1.is_finite() && q1.0.is_finite() && q1.1.is_finite()) || (q1.0 - q0.0).hypot(q1.1 - q0.1) < 1e-9 {
        return Err("an axis of no length".into());
    }

    // Sample the shading as finely as its finest function, then keep only the bends.
    let steps = fns.iter().map(|f| f.samples.len()).max().unwrap_or(2).clamp(2, MAX_STEPS);
    let at: Vec<(f64, [f64; 4])> = (0..steps)
        .map(|i| {
            let s = i as f64 / (steps - 1) as f64;
            let t = t0 + s * (t1 - t0);
            (s, [fns[0].eval(t), fns[1].eval(t), fns[2].eval(t), fns[3].eval(t)])
        })
        .collect();
    if at.iter().any(|(_, c)| c.iter().any(|v| !v.is_finite())) {
        return Err("colours that are not numbers".into());
    }
    let mut kept = vec![0usize];
    let mut a = 0;
    for j in 2..at.len() {
        let straight = (a + 1..j).all(|k| {
            let u = (at[k].0 - at[a].0) / (at[j].0 - at[a].0);
            (0..4).all(|c| (at[a].1[c] + (at[j].1[c] - at[a].1[c]) * u - at[k].1[c]).abs() <= FLAT)
        });
        if !straight {
            a = j - 1;
            kept.push(a);
        }
    }
    kept.push(at.len() - 1);

    // An end that isn't extended paints nothing past it: the axis grows by a hair at that end,
    // where the gradient turns transparent.
    let (lo, hi) = (if extend.0 { 0.0 } else { EDGE }, if extend.1 { 0.0 } else { EDGE });
    let scale = 1.0 + lo + hi;
    let stop = |s: f64, c: [f64; 4], opacity: f32| GradientStop {
        offset: ((s + lo) / scale) as f32,
        color: Color::cmyk(c[0] as f32, c[1] as f32, c[2] as f32, c[3] as f32),
        opacity,
        midpoint: 0.5,
    };
    let mut stops: Vec<GradientStop> = kept.iter().map(|&i| stop(at[i].0, at[i].1, 1.0)).collect();
    if !extend.0 {
        stops.insert(0, stop(-lo, at[0].1, 0.0));
    }
    if !extend.1 {
        stops.push(stop(1.0 + hi, at[at.len() - 1].1, 0.0));
    }
    let d = (q1.0 - q0.0, q1.1 - q0.1);
    let axis = [q0.0 - d.0 * lo, q0.1 - d.1 * lo, q1.0 + d.0 * hi, q1.1 + d.1 * hi];
    Ok(AxialShade { gradient: Gradient { kind: GradientKind::Linear, stops }, axis })
}

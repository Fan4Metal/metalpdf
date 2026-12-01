//! The points of the curves of a body, to a chord tolerance and the angle
//! cap, each curve sampled once and the same samples given to every face
//! that uses it: neighbouring faces meet on the same points. After
//! Caly.Rendering.Scene3D's `PrcEdgeSampler` (MIT).
//!
//! A curve is sampled from its start vertex to its end vertex, both its
//! own, exactly. A line is its two ends; an arc takes `ceil(sweep /
//! min(2·acos(1 − ε/r), 15°))` segments; a Hermite curve is cut into cubic
//! Bézier pieces (the draft's control points, 7.9.20.9.4) and each is
//! halved until it is flat to ε and turns less than 15°; a composite curve
//! is its members one after the other, each turned the way that continues
//! the one before.

use std::collections::HashMap;
use std::rc::Rc;

use super::curves::{self, Arc};
use super::math::P3;
use super::tolerance::{MAX_SAMPLES_PER_EDGE, MAX_TURN_RADIANS};
use super::{Curve, CurveKind, Cut, Fail, TopoBrepDataCompress};

/// How many composites may be inside one another, and how many points a
/// composite may gather (the rest of the file's bits cannot be trusted to
/// stop it).
const MAX_COMPOSITE_DEPTH: usize = 64;
const MAX_COMPOSITE_SAMPLES: usize = 4 * MAX_SAMPLES_PER_EDGE;

pub struct EdgeSampler<'a> {
    brep: &'a TopoBrepDataCompress,
    chord: f64,
    samples: Vec<Option<Rc<[P3]>>>,
    underway: Vec<bool>,
    /// The sampler this one is finer than: the sides faces deduced are
    /// taken from it.
    parent: Option<Box<EdgeSampler<'a>>>,
    depth: usize,
    arcs: HashMap<i32, Arc>,
    /// Whether any edge needed more segments than the cap allows.
    pub capped: bool,
}

fn without_ends(curve: &Curve) -> bool {
    matches!(curve.kind, CurveKind::Implicit | CurveKind::IsoBoundary) || curve.start < 0 || curve.end < 0
}

impl<'a> EdgeSampler<'a> {
    pub fn new(brep: &'a TopoBrepDataCompress, chord: f64) -> EdgeSampler<'a> {
        EdgeSampler { brep, chord, samples: vec![None; brep.curves.len()], underway: vec![false; brep.curves.len()], parent: None, depth: 0, arcs: HashMap::new(), capped: false }
    }

    /// The same curves sampled `factor` times finer (for one face the
    /// triangulator refused: two curves that touch can cross between their
    /// samples). The curves a face deduces are the ones this sampler was
    /// given; `into_parent` gives this one back.
    pub fn finer(self, factor: f64) -> EdgeSampler<'a> {
        let mut finer = EdgeSampler::new(self.brep, self.chord / factor);
        finer.parent = Some(Box::new(self));
        finer
    }

    pub fn into_parent(self) -> Option<EdgeSampler<'a>> {
        self.parent.map(|p| *p)
    }

    pub fn curve(&self, id: i32) -> Cut<&'a Curve> {
        usize::try_from(id).ok().and_then(|i| self.brep.curves.get(i)).ok_or(Fail::Bad("a loop names a curve that is not there"))
    }

    /// The samples of a curve from its start to its end, both included. The
    /// same points for every caller.
    pub fn samples(&mut self, id: i32) -> Cut<Rc<[P3]>> {
        let curve = self.curve(id)?;
        let i = id as usize;
        if let Some(s) = &self.samples[i] {
            return Ok(s.clone());
        }
        let s = self.compute(id, curve)?;
        self.samples[i] = Some(s.clone());
        Ok(s)
    }

    /// Gives a curve its samples: the sides an iso face deduces have none of
    /// their own; the face that deduces them computes them, once, and every
    /// face that refers to them then gets these.
    pub fn register(&mut self, id: i32, samples: Vec<P3>) {
        if let Some(slot) = usize::try_from(id).ok().and_then(|i| self.samples.get_mut(i)) {
            *slot = Some(samples.into());
        }
    }

    /// Says that a side a face deduced is an arc of a circle (a line of its
    /// surface's parameters along a turn): its samples may be two points (a
    /// short arc) and say nothing of the circle a face built from that side
    /// needs.
    pub fn describe(&mut self, id: i32, arc: Arc) {
        self.arcs.insert(id, arc);
    }

    /// The arc a deduced side was said to be, here or in the sampler this
    /// one is finer than.
    pub fn arc(&self, id: i32) -> Option<Arc> {
        self.arcs.get(&id).copied().or_else(|| self.parent.as_ref().and_then(|p| p.arc(id)))
    }

    /// Whether the curve has samples already (computed, or registered).
    pub fn is_resolved(&self, id: i32) -> bool {
        let Ok(curve) = self.curve(id) else { return false };
        // A side with no ends of its own that the sampler this one is finer
        // than has: it is taken from there.
        self.samples[id as usize].is_some() || (without_ends(curve) && self.parent.as_ref().is_some_and(|p| p.is_resolved(id)))
    }

    fn compute(&mut self, id: i32, curve: &Curve) -> Cut<Rc<[P3]>> {
        if without_ends(curve) {
            if let Some(parent) = self.parent.as_mut()
                && parent.is_resolved(id)
            {
                return parent.samples(id);
            }
            // A curve without ends of its own is sampled by the face that
            // knows them.
            return Err(Fail::Unresolved);
        }
        let i = id as usize;
        if self.underway[i] {
            return Err(Fail::Bad("a composite curve refers to itself"));
        }
        if self.depth >= MAX_COMPOSITE_DEPTH {
            return Err(Fail::Bad("composite curves are nested too deep"));
        }
        let vertex = |v: i32| self.brep.vertices.get(v as usize).copied().ok_or(Fail::Bad("a curve ends at a vertex that is not there"));
        let (start, end) = (vertex(curve.start)?, vertex(curve.end)?);
        self.underway[i] = true;
        self.depth += 1;
        let result = match curve.kind {
            CurveKind::Line => Ok(vec![start, end]),
            CurveKind::Circle => Ok(self.sample_circle(curve, start, end)),
            CurveKind::HermiteSpline => Ok(self.sample_hermite(curve, start, end)),
            CurveKind::Composite => self.sample_composite(curve, start, end),
            CurveKind::Conic => Ok(self.sample_conic(curve, start, end)),
            CurveKind::NurbsCurve => Ok(self.sample_nurbs(curve, start, end)),
            CurveKind::Polyline => Ok(self.sample_polyline(curve, start, end)),
            _ => Ok(vec![start, end]),
        };
        self.underway[i] = false;
        self.depth -= 1;
        result.map(Into::into)
    }

    fn data(&self, curve: &Curve) -> &'a [f64] {
        self.brep.curve_data.get(curve.data_start..curve.data_start + curve.data_count).unwrap_or(&[])
    }

    /// The angle step of a circle of a radius: its chord within the
    /// tolerance, at most the cap.
    fn angular_step(&self, radius: f64) -> f64 {
        if self.chord >= 2.0 * radius { MAX_TURN_RADIANS } else { (2.0 * (1.0 - self.chord / radius).clamp(-1.0, 1.0).acos()).min(MAX_TURN_RADIANS) }
    }

    fn segments(&mut self, wanted: f64) -> usize {
        if wanted > MAX_SAMPLES_PER_EDGE as f64 {
            self.capped = true;
            return MAX_SAMPLES_PER_EDGE;
        }
        if wanted > 1.0 { wanted as usize } else { 1 }
    }

    // ---- circles and arcs

    fn sample_circle(&mut self, curve: &Curve, start: P3, end: P3) -> Vec<P3> {
        let Some(arc) = curves::arc_of(self.brep, curve, start, end) else { return vec![start, end] };
        let radius = arc.start_radius.max(arc.end_radius);
        let step = self.angular_step(radius);
        let segments = self.segments((arc.sweep.abs() / step.max(1e-12)).ceil());
        let mut samples = Vec::with_capacity(segments + 1);
        for i in 0..=segments {
            let fraction = i as f64 / segments as f64;
            let phi = arc.sweep * fraction;
            let r = arc.start_radius + (arc.end_radius - arc.start_radius) * fraction;
            samples.push(arc.centre + (arc.u * phi.cos() + arc.v * phi.sin()) * r);
        }
        // Exactly the vertices: the faces on either side of the edge have
        // them too.
        samples[0] = start;
        samples[segments] = end;
        samples
    }

    // ---- Hermite curves

    fn sample_hermite(&mut self, curve: &Curve, start: P3, end: P3) -> Vec<P3> {
        let data = self.data(curve);
        let n = data.first().copied().unwrap_or(0.0) as usize;
        if n < 2 || data.len() < 1 + 3 * ((n - 2) + n) {
            return vec![start, end];
        }
        // The points on the curve: the start, the n - 2 stored ones, the end;
        // a tangent at each. Each stored point is stored as its difference
        // from the one before (draft 7.9.20.9.4).
        let mut q = vec![P3::ZERO; n];
        let mut t = vec![P3::ZERO; n];
        q[0] = start;
        q[n - 1] = end;
        for i in 1..n - 1 {
            let k = 1 + 3 * (i - 1);
            q[i] = q[i - 1] + P3 { x: data[k], y: data[k + 1], z: data[k + 2] };
        }
        let tangents = 1 + 3 * (n - 2);
        for (i, ti) in t.iter_mut().enumerate() {
            let k = tangents + 3 * i;
            *ti = P3 { x: data[k], y: data[k + 1], z: data[k + 2] };
        }
        let mut samples = vec![q[0]];
        for i in 1..n {
            let length = (q[i] - q[i - 1]).length();
            if !(length > 0.0) {
                continue;
            }
            // The Bézier piece between two points: the control points lie a
            // third of the chord along the tangents (chord-length knots, draft
            // 7.9.20.9.4). Only the direction of a stored tangent is used
            // (Caly found its length to be the chord over three throughout).
            let b1 = q[i - 1] + unit(t[i - 1], q[i] - q[i - 1]) * (length / 3.0);
            let b2 = q[i] - unit(t[i], q[i] - q[i - 1]) * (length / 3.0);
            self.subdivide(q[i - 1], b1, b2, q[i], 0, &mut samples);
            let last = samples.len() - 1;
            samples[last] = q[i];
        }
        samples[0] = start;
        let last = samples.len() - 1;
        samples[last] = end;
        samples
    }

    /// Adds the points of a Bézier piece after its first: it is split in
    /// half until its control points are within the chord tolerance of the
    /// line between its ends and its end tangents are within the angle cap.
    fn subdivide(&mut self, p0: P3, p1: P3, p2: P3, p3: P3, depth: usize, samples: &mut Vec<P3>) {
        if depth >= 12 || samples.len() >= MAX_SAMPLES_PER_EDGE || (self.flat(p0, p1, p2, p3) && straight(p0, p1, p2, p3)) {
            if samples.len() >= MAX_SAMPLES_PER_EDGE {
                self.capped = true;
            }
            samples.push(p3);
            return;
        }
        let (p01, p12, p23) = ((p0 + p1) / 2.0, (p1 + p2) / 2.0, (p2 + p3) / 2.0);
        let (p012, p123) = ((p01 + p12) / 2.0, (p12 + p23) / 2.0);
        let mid = (p012 + p123) / 2.0;
        self.subdivide(p0, p01, p012, mid, depth + 1, samples);
        self.subdivide(mid, p123, p23, p3, depth + 1, samples);
    }

    fn flat(&self, p0: P3, p1: P3, p2: P3, p3: P3) -> bool {
        deviation(p0, p3, p1) <= self.chord && deviation(p0, p3, p2) <= self.chord
    }

    // ---- the curves of uncompressed bodies

    /// An arc of an ellipse: as many equal steps of the angle as the larger
    /// half-axis needs for the chord and the angle cap.
    fn sample_conic(&mut self, curve: &Curve, start: P3, end: P3) -> Vec<P3> {
        let d = self.data(curve);
        if d.len() < 11 {
            return vec![start, end];
        }
        let (centre, a, b) = (P3 { x: d[0], y: d[1], z: d[2] }, P3 { x: d[3], y: d[4], z: d[5] }, P3 { x: d[6], y: d[7], z: d[8] });
        let (from, sweep) = (d[9], d[10] - d[9]);
        let radius = a.length().max(b.length());
        if !sweep.is_finite() || !radius.is_finite() || !(radius > 0.0) {
            return vec![start, end];
        }
        let step = self.angular_step(radius);
        let segments = self.segments((sweep.abs() / step.max(1e-12)).ceil());
        let mut samples: Vec<P3> = (0..=segments).map(|i| {
            let phi = from + sweep * i as f64 / segments as f64;
            centre + a * phi.cos() + b * phi.sin()
        }).collect();
        samples[0] = start;
        samples[segments] = end;
        samples
    }

    /// A part of a B-spline curve: the knots inside it, then each piece
    /// halved until the middle of a chord is within the tolerance of the
    /// curve and its ends turn less than the cap.
    fn sample_nurbs(&mut self, curve: &Curve, start: P3, end: P3) -> Vec<P3> {
        let d = self.data(curve);
        let brep = self.brep;
        if d.len() < 3 {
            return vec![start, end];
        }
        let Some(n) = Some(d[0]).filter(|&i| i >= 0.0).and_then(|i| brep.curve_nurbs.get(i as usize)) else { return vec![start, end] };
        let (t0, t1) = (d[1], d[2]);
        if !t0.is_finite() || !t1.is_finite() || t0 == t1 {
            return vec![start, end];
        }
        let mut breaks = vec![t0];
        let (lo, hi) = (t0.min(t1), t0.max(t1));
        for &k in n.knots() {
            if k > lo && k < hi && breaks.last() != Some(&k) {
                breaks.push(k);
            }
        }
        if t1 < t0 {
            breaks.sort_by(|a, b| b.total_cmp(a));
        }
        breaks.push(t1);
        let mut samples = vec![n.evaluate(breaks[0])];
        for i in 1..breaks.len() {
            if samples.len() >= MAX_SAMPLES_PER_EDGE {
                break;
            }
            if breaks[i] == breaks[i - 1] {
                continue;
            }
            let a = *samples.last().unwrap_or(&start);
            self.bisect(n, breaks[i - 1], a, breaks[i], n.evaluate(breaks[i]), 0, &mut samples);
        }
        if samples.len() >= MAX_SAMPLES_PER_EDGE {
            self.capped = true;
        }
        samples[0] = start;
        if samples.len() == 1 {
            samples.push(end);
        }
        let last = samples.len() - 1;
        samples[last] = end;
        samples
    }

    /// Adds the points of a piece of a B-spline curve after its first,
    /// halving it while its middle is off the chord or it turns too much.
    #[allow(clippy::too_many_arguments)]
    fn bisect(&self, n: &curves::ParamCurve, ta: f64, a: P3, tb: f64, b: P3, depth: usize, samples: &mut Vec<P3>) {
        let tm = (ta + tb) / 2.0;
        let m = n.evaluate(tm);
        let flat = deviation(a, b, m) <= self.chord && straight(a, m, m, b);
        if depth >= 2 && (flat || depth >= 14 || samples.len() >= MAX_SAMPLES_PER_EDGE) {
            samples.push(b);
            return;
        }
        self.bisect(n, ta, a, tm, m, depth + 1, samples);
        self.bisect(n, tm, m, tb, b, depth + 1, samples);
    }

    fn sample_polyline(&mut self, curve: &Curve, start: P3, end: P3) -> Vec<P3> {
        let d = self.data(curve);
        let count = d.len() / 3;
        if count < 2 {
            return vec![start, end];
        }
        let kept = count.min(MAX_SAMPLES_PER_EDGE);
        let mut samples: Vec<P3> = (0..kept).map(|i| {
            let at = if i == kept - 1 { count - 1 } else { i };
            P3 { x: d[3 * at], y: d[3 * at + 1], z: d[3 * at + 2] }
        }).collect();
        samples[0] = start;
        samples[kept - 1] = end;
        samples
    }

    // ---- composite curves

    fn sample_composite(&mut self, curve: &Curve, start: P3, end: P3) -> Cut<Vec<P3>> {
        let members = self.brep.composite_members.get(curve.data_start..curve.data_start + curve.data_count).ok_or(Fail::Bad("a composite curve's members are not there"))?;
        let mut samples: Vec<P3> = Vec::new();
        let mut current = start;
        for &member in members {
            let part = self.samples(member)?;
            let forward = (part[0] - current).length_squared() <= (part[part.len() - 1] - current).length_squared();
            if samples.is_empty() {
                samples.push(current);
            }
            if samples.len() + part.len() > MAX_COMPOSITE_SAMPLES {
                return Err(Fail::Bad("a composite curve has more points than a curve may"));
            }
            for i in 1..part.len() {
                samples.push(if forward { part[i] } else { part[part.len() - 1 - i] });
            }
            current = *samples.last().unwrap_or(&start);
        }
        if samples.is_empty() {
            samples.push(start);
        }
        samples[0] = start;
        if samples.len() == 1 {
            samples.push(end);
        }
        let last = samples.len() - 1;
        samples[last] = end;
        Ok(samples)
    }
}

/// The direction of a tangent as a unit vector; that of the chord when the
/// tangent is nothing.
fn unit(tangent: P3, chord: P3) -> P3 {
    let length = tangent.length();
    if length > 1e-300 {
        return tangent / length;
    }
    let c = chord.length();
    if c > 0.0 { chord / c } else { P3::ZERO }
}

/// The distance of a point from the line through a and b (from a when they
/// are the same).
pub fn deviation(a: P3, b: P3, p: P3) -> f64 {
    let ab = b - a;
    let length_squared = ab.length_squared();
    if !(length_squared > 0.0) {
        return (p - a).length();
    }
    (ab.cross(p - a).length_squared() / length_squared).sqrt()
}

/// Whether the two ends of the piece point within the angle cap of each
/// other.
fn straight(p0: P3, p1: P3, p2: P3, p3: P3) -> bool {
    let (d0, d1) = (p1 - p0, p3 - p2);
    let (l0, l1) = (d0.length(), d1.length());
    if !(l0 > 1e-300) || !(l1 > 1e-300) {
        return true;
    }
    d0.dot(d1) / (l0 * l1) >= MAX_TURN_RADIANS.cos()
}

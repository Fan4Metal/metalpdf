//! What a curve of a body is, as far as the surfaces need to know: a
//! straight line, an arc of a circle, or neither. After
//! Caly.Rendering.Scene3D's `PrcBrepCurves` and `IPrcParametricCurve`
//! (MIT).

use std::f64::consts::PI;

use super::edges::EdgeSampler;
use super::math::P3;
use super::nurbs::NurbsCurve;
use super::surfaces::NativeSurface;
use super::{CURVE_FULL, CURVE_OVER_HALF_TURN, CURVE_PARTICULAR, CurveKind, Cut, TopoBrepDataCompress};

/// An arc of a circle: `p(φ) = c + r(φ) (cos φ U + sin φ V)` for φ from 0
/// to the signed sweep, r from the start's radius to the end's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Arc {
    pub centre: P3,
    pub u: P3,
    pub v: P3,
    pub start_radius: f64,
    pub end_radius: f64,
    pub sweep: f64,
}

impl Arc {
    pub fn normal(&self) -> P3 {
        self.u.cross(self.v).normalized()
    }
}

/// A curve of an uncompressed body's edge, followed by its parameter
/// between knots (the knots say where it may bend): a B-spline in space,
/// or a 2D B-spline on a face's surface (the surface at its points).
#[derive(Clone, Debug, PartialEq)]
pub enum ParamCurve {
    Nurbs(NurbsCurve),
    OnSurface(NurbsCurve, NativeSurface),
}

impl ParamCurve {
    pub fn knots(&self) -> &[f64] {
        match self {
            ParamCurve::Nurbs(c) | ParamCurve::OnSurface(c, _) => &c.knots,
        }
    }

    pub fn evaluate(&self, t: f64) -> P3 {
        match self {
            ParamCurve::Nurbs(c) => c.evaluate(t),
            ParamCurve::OnSurface(c, s) => {
                let p = c.evaluate(t);
                s.at(p.x, p.y)
            }
        }
    }
}

/// The circle or arc a curve is, from what is stored of it.
pub fn arc_of(brep: &TopoBrepDataCompress, curve: &super::Curve, start: P3, end: P3) -> Option<Arc> {
    let data = brep.curve_data.get(curve.data_start..curve.data_start + curve.data_count)?;
    let flags = curve.flags;
    let at = |i: usize| P3 { x: data[i], y: data[i + 1], z: data[i + 2] };
    if flags & CURVE_PARTICULAR != 0 && flags & CURVE_FULL != 0 {
        // A whole circle: centre and normal; it starts and ends at the vertex.
        if data.len() < 6 {
            return None;
        }
        let centre = at(0);
        let normal = at(3);
        let length = normal.length();
        if !(length > 1e-12) {
            return None;
        }
        let normal = normal / length;
        let mut radial = start - centre;
        radial -= normal * radial.dot(normal);
        let r = radial.length();
        if !(r > 0.0) {
            return None;
        }
        let u = radial / r;
        return Some(Arc { centre, u, v: normal.cross(u), start_radius: r, end_radius: r, sweep: 2.0 * PI });
    }
    if data.len() < 3 {
        return None;
    }
    if flags & CURVE_PARTICULAR != 0 {
        // Half a circle: the middle of the arc is stored, the centre is
        // halfway between the ends. A few in a hundred are not half circles
        // (their middle point is a fifth nearer or further than the
        // radius): the circle through the ends and that point.
        let middle = at(0);
        let centre = (start + end) / 2.0;
        let r = (end - start).length() / 2.0;
        if !(r > 0.0) {
            return None;
        }
        let off = ((middle - centre).length() - r).abs();
        if off > (1e-3 * r).max(10.0 * brep.tolerance) {
            return fit_arc(start, middle, end);
        }
        let u = (start - centre) / r;
        let mut to_middle = middle - centre;
        to_middle -= u * to_middle.dot(u);
        let m = to_middle.length();
        if !(m > 0.0) {
            return None;
        }
        return Some(Arc { centre, u, v: to_middle / m, start_radius: r, end_radius: r, sweep: PI });
    }
    // Any other arc: its ends and its centre; the plane is the one they are
    // in, the way round is the short one unless the angle passes a half
    // turn.
    let centre = at(0);
    let (a, b) = (start - centre, end - centre);
    let (ra, rb) = (a.length(), b.length());
    if !(ra > 0.0) || !(rb > 0.0) {
        return None;
    }
    let (u, e) = (a / ra, b / rb);
    let n = u.cross(e);
    let sin = n.length();
    if sin < 1e-12 {
        return None;
    }
    let theta = sin.atan2(u.dot(e));
    let v = (n / sin).cross(u);
    let sweep = if flags & CURVE_OVER_HALF_TURN != 0 { -(2.0 * PI - theta) } else { theta };
    Some(Arc { centre, u, v, start_radius: ra, end_radius: rb, sweep })
}

/// The circle through three points that are in this order along an arc
/// (not in line): its centre, the way round from the first to the last
/// through the second, and its radius.
pub fn fit_arc(a: P3, b: P3, c: P3) -> Option<Arc> {
    let (ab, ac) = (b - a, c - a);
    let n = ab.cross(ac);
    let n2 = n.length_squared();
    if !(n2 > 1e-300) {
        return None;
    }
    // The centre: a + (|ac|² (ab × ac) × ab + |ab|² ac × (ab × ac)) / (2 |ab × ac|²).
    let centre = a + (n.cross(ab) * ac.length_squared() + ac.cross(n) * ab.length_squared()) / (2.0 * n2);
    let r = (a - centre).length();
    if !(r > 0.0) {
        return None;
    }
    let u = (a - centre) / r;
    let unit = n / n2.sqrt();
    let v = unit.cross(u);
    let to_c = c - centre;
    let mut sweep = to_c.dot(v).atan2(to_c.dot(u));
    if sweep < 0.0 {
        sweep += 2.0 * PI;
    }
    Some(Arc { centre, u, v, start_radius: r, end_radius: r, sweep })
}

/// What a curve is: a line between two points, or an arc.
#[derive(Clone, Copy, Debug)]
pub struct Described {
    pub is_line: bool,
    pub start: P3,
    pub end: P3,
    pub arc: Arc,
}

/// What a curve is: a line between two points, an arc, or neither (None).
/// A curve with ends of its own is read from what is stored of it; one
/// that was deduced by a face (or is a spline) from its samples.
pub fn describe(brep: &TopoBrepDataCompress, edges: &mut EdgeSampler, id: i32) -> Cut<Option<Described>> {
    let curve = *edges.curve(id)?;
    if curve.kind == CurveKind::Line && curve.start >= 0 && curve.end >= 0 {
        let (start, end) = (brep.vertices[curve.start as usize], brep.vertices[curve.end as usize]);
        return Ok(Some(Described { is_line: true, start, end, arc: Arc::default() }));
    }
    if curve.kind == CurveKind::Circle && curve.start >= 0 && curve.end >= 0 {
        let (start, end) = (brep.vertices[curve.start as usize], brep.vertices[curve.end as usize]);
        return Ok(arc_of(brep, &curve, start, end).map(|arc| Described { is_line: false, start, end, arc }));
    }
    if matches!(curve.kind, CurveKind::Implicit | CurveKind::IsoBoundary) && !edges.is_resolved(id) {
        return Ok(None);
    }
    let samples = edges.samples(id)?;
    if samples.len() < 2 {
        return Ok(None);
    }
    let (start, end) = (samples[0], samples[samples.len() - 1]);
    if let Some(arc) = edges.arc(id) {
        // A deduced side that is an arc of its face's surface, however few
        // its points.
        return Ok(Some(Described { is_line: false, start, end, arc }));
    }
    if samples.len() == 2 {
        return Ok(Some(Described { is_line: true, start, end, arc: Arc::default() }));
    }
    let chord = end - start;
    let length = chord.length();
    let worst = samples.iter().map(|&s| if length > 0.0 { chord.cross(s - start).length() / length } else { (s - start).length() }).fold(0.0, f64::max);
    if worst <= 1e-9 * length.max(1e-12) {
        return Ok(Some(Described { is_line: true, start, end, arc: Arc::default() }));
    }
    Ok(fit_arc(start, samples[samples.len() / 2], end).map(|arc| Described { is_line: false, start, end, arc }))
}

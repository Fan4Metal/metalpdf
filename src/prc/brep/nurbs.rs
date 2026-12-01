//! B-spline surfaces and curves, after Caly.Rendering.Scene3D's
//! `PrcNurbsSurface` and `PrcNurbsCurve` (MIT): evaluation with the first
//! derivatives by de Boor's recursion in the form of Piegl and Tiller, "The
//! NURBS Book" (A2.1, A2.2, A2.3), rational surfaces by the quotient rule;
//! the point of a surface nearest to a point; and how many steps each knot
//! span has to be cut into.

use super::Nurbs;
use super::math::P3;
use super::tolerance::{MAX_SAMPLES_PER_EDGE, MAX_TURN_RADIANS};

pub fn min_u(n: &Nurbs) -> f64 {
    n.knots_u[n.degree_u]
}

pub fn max_u(n: &Nurbs) -> f64 {
    n.knots_u[n.count_u]
}

pub fn min_v(n: &Nurbs) -> f64 {
    n.knots_v[n.degree_v]
}

pub fn max_v(n: &Nurbs) -> f64 {
    n.knots_v[n.count_v]
}

/// Whether the numbers make a surface that can be evaluated: knots enough
/// and in order, control points and weights to match.
pub fn is_valid(n: &Nurbs) -> bool {
    n.count_u > n.degree_u
        && n.count_v > n.degree_v
        && n.knots_u.len() == n.count_u + n.degree_u + 1
        && n.knots_v.len() == n.count_v + n.degree_v + 1
        && n.control_points.len() == n.count_u * n.count_v
        && n.weights.as_ref().is_none_or(|w| w.len() == n.control_points.len())
        && n.knots_u.windows(2).all(|k| k[0] <= k[1])
        && n.knots_v.windows(2).all(|k| k[0] <= k[1])
        && max_u(n) > min_u(n)
        && max_v(n) > min_v(n)
}

/// The index of the knot span (with a width) that holds the parameter.
fn find_span(highest: usize, degree: usize, u: f64, knots: &[f64]) -> usize {
    // At an end, the last (first) span that has a width: writers repeat an
    // end knot once more than a clamped end needs, which leaves a span [1,
    // 1) there.
    if u >= knots[highest + 1] {
        let mut last = highest;
        while last > degree && !(knots[last] < knots[last + 1]) {
            last -= 1;
        }
        return last;
    }
    if u <= knots[degree] {
        let mut first = degree;
        while first < highest && !(knots[first] < knots[first + 1]) {
            first += 1;
        }
        return first;
    }
    let (mut low, mut high) = (degree, highest + 1);
    let mut mid = (low + high) / 2;
    while u < knots[mid] || u >= knots[mid + 1] {
        if u < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        let next = (low + high) / 2;
        if next == mid {
            break;
        }
        mid = next;
    }
    mid
}

/// The `degree + 1` basis functions that are not zero at `u` and their
/// first derivatives.
fn basis(span: usize, u: f64, degree: usize, knots: &[f64], out: &mut [f64], derivative: &mut [f64]) {
    let w = degree + 1;
    let mut ndu = vec![0.0; w * w];
    let mut left = vec![0.0; w];
    let mut right = vec![0.0; w];
    ndu[0] = 1.0;
    for j in 1..=degree {
        left[j] = u - knots[span + 1 - j];
        right[j] = knots[span + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            ndu[j * w + r] = right[r + 1] + left[j - r];
            let temp = ndu[r * w + j - 1] / ndu[j * w + r];
            ndu[r * w + j] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        ndu[j * w + j] = saved;
    }
    for j in 0..=degree {
        out[j] = ndu[j * w + degree];
    }
    for r in 0..=degree {
        let mut d = 0.0;
        if degree > 0 {
            if r >= 1 {
                d += ndu[(r - 1) * w + degree - 1] / ndu[degree * w + r - 1];
            }
            if r < degree {
                d -= ndu[r * w + degree - 1] / ndu[degree * w + r];
            }
            d *= degree as f64;
        }
        derivative[r] = d;
    }
}

/// How far beyond its domain an open direction of a patch is followed, as a
/// part of the domain, and never further than its end span is wide (an end
/// piece followed further may turn back): writers trim faces with edges
/// that run a little past the end of the patch, on the surface its end
/// pieces go on to make (its natural extension).
const EXTENSION: f64 = 0.25;

/// The lowest parameter of a direction followed: the domain's start, less
/// the extension when the direction is open.
fn low(knots: &[f64], degree: usize, count: usize, closed: bool) -> f64 {
    let (min, max) = (knots[degree], knots[count]);
    if closed {
        return min;
    }
    let mut first = degree;
    while first + 1 < count && !(knots[first] < knots[first + 1]) {
        first += 1;
    }
    min - (EXTENSION * (max - min)).min(knots[first + 1] - knots[first])
}

/// The highest parameter of a direction followed: the domain's end, and the
/// extension when the direction is open.
fn high(knots: &[f64], degree: usize, count: usize, closed: bool) -> f64 {
    let (min, max) = (knots[degree], knots[count]);
    if closed {
        return max;
    }
    let mut last = count - 1;
    while last > degree && !(knots[last] < knots[last + 1]) {
        last -= 1;
    }
    max + (EXTENSION * (max - min)).min(knots[last + 1] - knots[last])
}

/// The parameter taken into the domain: wrapped when the surface is closed
/// in that direction, else clamped to the domain and its extension.
fn fold(t: f64, knots: &[f64], degree: usize, count: usize, closed: bool) -> f64 {
    let (min, max) = (knots[degree], knots[count]);
    if closed && max > min {
        let range = max - min;
        let mut t = min + (t - min) % range;
        if t < min {
            t += range;
        }
        return t;
    }
    let (lo, hi) = (low(knots, degree, count, closed), high(knots, degree, count, closed));
    if t.is_nan() { lo } else { t.clamp(lo.min(hi), hi.max(lo)) }
}

/// The point of the surface at a parameter and its derivatives in `u` and
/// `v`.
pub fn evaluate(n: &Nurbs, u: f64, v: f64) -> (P3, P3, P3) {
    let u = fold(u, &n.knots_u, n.degree_u, n.count_u, n.closed_u);
    let v = fold(v, &n.knots_v, n.degree_v, n.count_v, n.closed_v);
    let (pu, pv) = (n.degree_u, n.degree_v);
    let su = find_span(n.count_u - 1, pu, u, &n.knots_u);
    let sv = find_span(n.count_v - 1, pv, v, &n.knots_v);
    let mut nu = [0.0; 32];
    let mut dnu = [0.0; 32];
    let mut nv = [0.0; 32];
    let mut dnv = [0.0; 32];
    basis(su, u, pu, &n.knots_u, &mut nu, &mut dnu);
    basis(sv, v, pv, &n.knots_v, &mut nv, &mut dnv);
    let (mut a, mut au, mut av) = (P3::ZERO, P3::ZERO, P3::ZERO);
    let (mut w, mut wu, mut wv) = (0.0, 0.0, 0.0);
    for k in 0..=pu {
        for l in 0..=pv {
            let index = (su - pu + k) * n.count_v + (sv - pv + l);
            let p = n.control_points[index];
            let weight = n.weights.as_ref().map_or(1.0, |ws| ws[index]);
            let b = nu[k] * nv[l] * weight;
            let bu = dnu[k] * nv[l] * weight;
            let bv = nu[k] * dnv[l] * weight;
            a += p * b;
            au += p * bu;
            av += p * bv;
            w += b;
            wu += bu;
            wv += bv;
        }
    }
    let s = a / w;
    let du = (au - s * wu) / w;
    let dv = (av - s * wv) / w;
    (s, du, dv)
}

pub fn point(n: &Nurbs, u: f64, v: f64) -> P3 {
    evaluate(n, u, v).0
}

const GRID: usize = 12;

/// The surface at a grid of `(GRID + 1)²` parameters, `u` major: made once
/// a surface, kept with it.
fn sample_grid(n: &Nurbs) -> &[P3] {
    n.grid.get_or_init(|| {
        let (u0, u1, v0, v1) = (min_u(n), max_u(n), min_v(n), max_v(n));
        let mut points = Vec::with_capacity((GRID + 1) * (GRID + 1));
        for i in 0..=GRID {
            for j in 0..=GRID {
                points.push(point(n, u0 + (u1 - u0) * i as f64 / GRID as f64, v0 + (v1 - v0) * j as f64 / GRID as f64));
            }
        }
        points
    })
}

/// The parameters of the point of the surface nearest to a point, by
/// Newton's method on the squared distance (with the second derivatives
/// left out: the point is on the surface or near it) from the hint, or from
/// the nearest of a grid of points if the hint does not lead to it.
/// Parameters of a closed direction are returned as near the hint as they
/// can be, even beyond the domain. None when the nearest point is further
/// than `max_distance`.
pub fn invert(n: &Nurbs, p: P3, hint_u: f64, hint_v: f64, max_distance: f64) -> Option<(f64, f64)> {
    // A point on the surface (to within a fiftieth of what is allowed) is
    // found from the hint; a point that is merely near is looked for again
    // from the grid, since Newton's method may have settled on a local
    // minimum far along the surface.
    let hinted = solve(n, p, hint_u, hint_v, false);
    if let Some((u, v, d)) = hinted
        && d <= max_distance / 500.0
    {
        return Some((u, v));
    }
    let (hinted_u, hinted_v, hinted_distance) = hinted.unwrap_or((hint_u, hint_v, f64::MAX));
    let (u0, u1, v0, v1) = (min_u(n), max_u(n), min_v(n), max_v(n));
    let grid = sample_grid(n);
    let (mut best, mut best_u, mut best_v) = (f64::MAX, u0, v0);
    for i in 0..=GRID {
        for j in 0..=GRID {
            let d = (grid[i * (GRID + 1) + j] - p).length_squared();
            if d < best {
                best = d;
                best_u = u0 + (u1 - u0) * i as f64 / GRID as f64;
                best_v = v0 + (v1 - v0) * j as f64 / GRID as f64;
            }
        }
    }
    let from_grid = solve(n, p, best_u, best_v, false);
    let (mut u, mut v, distance) = from_grid.unwrap_or((best_u, best_v, f64::MAX));
    let ok = from_grid.is_some() && distance <= max_distance;
    if (!ok || distance > hinted_distance) && hinted_distance <= max_distance {
        // The hint's answer was as good: take it, if it is within what is
        // allowed.
        return Some((hinted_u, hinted_v));
    }
    if ok {
        to_hints_side(n, hint_u, hint_v, &mut u, &mut v);
        return Some((u, v));
    }
    // Too far from the patch: on its extension, if the point is (an edge
    // trimmed a little past the end of the patch), from the nearest point
    // found on its border. Only then: a point the patch itself has keeps the
    // patch's parameters.
    if !(n.closed_u && n.closed_v) {
        let (from_u, from_v) = if hinted_distance < distance { (hinted_u, hinted_v) } else { (u, v) };
        if let Some((mut bu, mut bv, beyond)) = solve(n, p, from_u, from_v, true)
            && beyond <= max_distance
        {
            to_hints_side(n, hint_u, hint_v, &mut bu, &mut bv);
            return Some((bu, bv));
        }
    }
    None
}

/// Back to the hint's side of a seam: a closed direction's parameter moved
/// by whole turns as near the hint as it goes.
fn to_hints_side(n: &Nurbs, hint_u: f64, hint_v: f64, u: &mut f64, v: &mut f64) {
    if n.closed_u && max_u(n) > min_u(n) {
        let range = max_u(n) - min_u(n);
        *u += range * ((hint_u - *u) / range).round();
    }
    if n.closed_v && max_v(n) > min_v(n) {
        let range = max_v(n) - min_v(n);
        *v += range * ((hint_v - *v) / range).round();
    }
}

/// Newton's method from (u, v); the parameters and the distance reached, or
/// none when it ran into numbers that are not.
fn solve(n: &Nurbs, p: P3, mut u: f64, mut v: f64, extend: bool) -> Option<(f64, f64, f64)> {
    let range_u = max_u(n) - min_u(n);
    let range_v = max_v(n) - min_v(n);
    // Held within the domain, or the domain and its extension.
    let (lo_u, hi_u) = if extend { (low(&n.knots_u, n.degree_u, n.count_u, n.closed_u), high(&n.knots_u, n.degree_u, n.count_u, n.closed_u)) } else { (min_u(n), max_u(n)) };
    let (lo_v, hi_v) = if extend { (low(&n.knots_v, n.degree_v, n.count_v, n.closed_v), high(&n.knots_v, n.degree_v, n.count_v, n.closed_v)) } else { (min_v(n), max_v(n)) };
    let clamp = |x: f64, lo: f64, hi: f64| x.max(lo).min(hi);
    for _ in 0..40 {
        let (s, su, sv) = evaluate(n, u, v);
        let r = s - p;
        let (fu, fv) = (su.dot(r), sv.dot(r));
        let (a, b, c) = (su.dot(su), su.dot(sv), sv.dot(sv));
        let det = a * c - b * b;
        let (step_u, step_v) = if det.abs() > 1e-18 * (a * c + 1e-300) {
            (-(c * fu - b * fv) / det, -(a * fv - b * fu) / det)
        } else {
            (if a > 0.0 { -fu / a } else { 0.0 }, if c > 0.0 { -fv / c } else { 0.0 })
        };
        let (mut next_u, mut next_v) = (u + step_u, v + step_v);
        let out_u = !n.closed_u && (next_u < lo_u || next_u > hi_u);
        let out_v = !n.closed_v && (next_v < lo_v || next_v > hi_v);
        if out_u && !out_v && c > 0.0 {
            // Held at the edge in u, the step in v is the one-dimensional one
            // (the full step took v where the edge was not).
            next_u = clamp(next_u, lo_u, hi_u);
            next_v = v - fv / c;
        } else if out_v && !out_u && a > 0.0 {
            next_v = clamp(next_v, lo_v, hi_v);
            next_u = u - fu / a;
        }
        if !n.closed_u {
            next_u = clamp(next_u, lo_u, hi_u);
        }
        if !n.closed_v {
            next_v = clamp(next_v, lo_v, hi_v);
        }
        if (next_u + next_v).is_nan() {
            return None;
        }
        let done = (next_u - u).abs() <= 1e-13 * range_u.max(1e-12) && (next_v - v).abs() <= 1e-13 * range_v.max(1e-12);
        u = next_u;
        v = next_v;
        if done {
            break;
        }
    }
    let distance = (point(n, u, v) - p).length();
    Some((u, v, distance))
}

/// The number of knot spans (intervals with a width) inside the domain.
pub fn span_count(knots: &[f64], degree: usize, count: usize) -> usize {
    (degree..count).filter(|&k| knots[k + 1] > knots[k]).count()
}

/// The start parameter of each span of a direction, then the end of the
/// last.
pub fn span_edges(knots: &[f64], degree: usize, count: usize) -> Vec<f64> {
    let mut edges = Vec::new();
    for k in degree..count {
        if knots[k + 1] > knots[k] {
            if edges.is_empty() {
                edges.push(knots[k]);
            }
            edges.push(knots[k + 1]);
        }
    }
    edges
}

/// The number of steps to cut each knot span into, in `u` and in `v`, so
/// that chords are within `chord` of the surface and the direction of the
/// surface turns no more than the angle cap from one step to the next. It
/// is measured: the surface is sampled across each span along lines of the
/// other parameter at every knot and between them, and the sagitta and the
/// turn of the largest are scaled to the tolerance.
pub fn span_steps(n: &Nurbs, chord: f64) -> (Vec<usize>, Vec<usize>) {
    let edges_u = span_edges(&n.knots_u, n.degree_u, n.count_u);
    let edges_v = span_edges(&n.knots_v, n.degree_v, n.count_v);
    let su = directional(n, chord, &edges_u, &edges_v, true);
    let sv = directional(n, chord, &edges_v, &edges_u, false);
    (su, sv)
}

fn directional(n: &Nurbs, chord: f64, edges: &[f64], across: &[f64], along_u: bool) -> Vec<usize> {
    // The other parameter: at each knot and in the middle of each span.
    let mut probes = Vec::with_capacity(across.len() * 2);
    for i in 0..across.len() {
        probes.push(across[i]);
        if i + 1 < across.len() {
            probes.push((across[i] + across[i + 1]) / 2.0);
        }
    }
    let at = |along: f64, other: f64| {
        if along_u {
            let (p, du, _) = evaluate(n, along, other);
            (p, du)
        } else {
            let (p, _, dv) = evaluate(n, other, along);
            (p, dv)
        }
    };
    let mut steps = Vec::with_capacity(edges.len().saturating_sub(1));
    for span in 0..edges.len().saturating_sub(1) {
        let (a, b) = (edges[span], edges[span + 1]);
        let (mut worst_sag, mut worst_turn) = (0.0f64, 0.0f64);
        for &probe in &probes {
            let (p0, t0) = at(a, probe);
            let (p1, tm) = at((a + b) / 2.0, probe);
            let (p2, t1) = at(b, probe);
            worst_sag = worst_sag.max((p1 - (p0 + p2) / 2.0).length());
            worst_turn = worst_turn.max(angle(t0, tm).max(angle(tm, t1)) * 2.0);
            worst_turn = worst_turn.max(angle(t0, t1));
        }
        // A sagitta of s over the whole span: a part of it, f, has f² s; it
        // is to be within the tolerance, with a margin for the
        // parameterisation not being even.
        let by_sag = (1.25 * (worst_sag / chord.max(1e-300)).sqrt()).ceil();
        let by_turn = (worst_turn / MAX_TURN_RADIANS).ceil();
        let wanted = by_sag.max(by_turn).max(1.0);
        steps.push(if wanted.is_finite() { (wanted as usize).clamp(1, MAX_SAMPLES_PER_EDGE) } else { 1 });
    }
    steps
}

fn angle(a: P3, b: P3) -> f64 {
    let (la, lb) = (a.length(), b.length());
    if !(la > 1e-300) || !(lb > 1e-300) {
        return 0.0;
    }
    (a.dot(b) / (la * lb)).clamp(-1.0, 1.0).acos()
}

/// A B-spline curve of an uncompressed body (`PRC_TYPE_CRV_NURBS`, draft
/// 7.10.5): its degree, its knots (each as often as its multiplicity), its
/// control points and, when rational, their weights. Evaluated by de
/// Boor's algorithm on the homogeneous points.
#[derive(Clone, Debug, PartialEq)]
pub struct NurbsCurve {
    pub degree: usize,
    pub knots: Vec<f64>,
    pub points: Vec<P3>,
    pub weights: Option<Vec<f64>>,
}

impl NurbsCurve {
    /// The parameters the curve is defined on: from the knot at the degree
    /// to the one at the number of points.
    pub fn min(&self) -> f64 {
        self.knots[self.degree]
    }

    pub fn max(&self) -> f64 {
        self.knots[self.points.len()]
    }

    /// Whether the numbers make a curve: a degree of 1 or more, knots
    /// enough and in order, weights that are positive and finite.
    pub fn is_valid(&self) -> bool {
        if self.degree < 1 || self.degree > 30 || self.points.len() < self.degree + 1 || self.knots.len() != self.points.len() + self.degree + 1 || self.weights.as_ref().is_some_and(|w| w.len() != self.points.len()) {
            return false;
        }
        if !self.knots.windows(2).all(|k| k[1] >= k[0]) || !(self.max() > self.min()) {
            return false;
        }
        self.weights.as_ref().is_none_or(|w| w.iter().all(|&x| x > 0.0 && x.is_finite()))
    }

    /// The point at a parameter (taken into the curve's interval).
    pub fn evaluate(&self, t: f64) -> P3 {
        let p = self.degree;
        let t = if t.is_nan() { self.min() } else { t.clamp(self.min(), self.max()) };
        let mut span = p;
        while span < self.points.len() - 1 && t >= self.knots[span + 1] {
            span += 1;
        }
        let mut x = [0.0; 32];
        let mut y = [0.0; 32];
        let mut z = [0.0; 32];
        let mut w = [0.0; 32];
        for j in 0..=p {
            let c = self.points[span - p + j];
            let weight = self.weights.as_ref().map_or(1.0, |ws| ws[span - p + j]);
            x[j] = c.x * weight;
            y[j] = c.y * weight;
            z[j] = c.z * weight;
            w[j] = weight;
        }
        for r in 1..=p {
            for j in (r..=p).rev() {
                let left = self.knots[span - p + j];
                let right = self.knots[span + 1 + j - r];
                let alpha = if right > left { (t - left) / (right - left) } else { 0.0 };
                x[j] = (1.0 - alpha) * x[j - 1] + alpha * x[j];
                y[j] = (1.0 - alpha) * y[j - 1] + alpha * y[j];
                z[j] = (1.0 - alpha) * z[j - 1] + alpha * z[j];
                w[j] = (1.0 - alpha) * w[j - 1] + alpha * w[j];
            }
        }
        P3 { x: x[p] / w[p], y: y[p] / w[p], z: z[p] / w[p] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prc::brep::math::p3;

    /// A bilinear patch over the unit square, then a quarter cylinder
    /// (rational, degree 2 in u).
    fn plane() -> Nurbs {
        Nurbs {
            degree_u: 1,
            degree_v: 1,
            knots_u: vec![0.0, 0.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            count_u: 2,
            count_v: 2,
            control_points: vec![p3(0.0, 0.0, 0.0), p3(0.0, 2.0, 0.0), p3(3.0, 0.0, 0.0), p3(3.0, 2.0, 0.0)],
            weights: None,
            closed_u: false,
            closed_v: false,
            grid: Default::default(),
        }
    }

    fn quarter_cylinder() -> Nurbs {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        Nurbs {
            degree_u: 2,
            degree_v: 1,
            knots_u: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            count_u: 3,
            count_v: 2,
            control_points: vec![p3(1.0, 0.0, 0.0), p3(1.0, 0.0, 5.0), p3(1.0, 1.0, 0.0), p3(1.0, 1.0, 5.0), p3(0.0, 1.0, 0.0), p3(0.0, 1.0, 5.0)],
            weights: Some(vec![1.0, 1.0, w, w, 1.0, 1.0]),
            closed_u: false,
            closed_v: false,
            grid: Default::default(),
        }
    }

    #[test]
    fn a_bilinear_patch_evaluates_and_inverts() {
        let n = plane();
        assert!(is_valid(&n));
        let (p, du, dv) = evaluate(&n, 0.5, 0.25);
        assert!((p - p3(1.5, 0.5, 0.0)).length() < 1e-12, "{p:?}");
        assert!((du - p3(3.0, 0.0, 0.0)).length() < 1e-12 && (dv - p3(0.0, 2.0, 0.0)).length() < 1e-12);
        let (u, v) = invert(&n, p3(2.4, 1.2, 0.3), 0.0, 0.0, 1.0).unwrap();
        assert!((u - 0.8).abs() < 1e-9 && (v - 0.6).abs() < 1e-9, "{u} {v}");
        assert!(invert(&n, p3(2.4, 1.2, 5.0), 0.0, 0.0, 1.0).is_none());
    }

    #[test]
    fn a_rational_patch_is_a_true_circle() {
        let n = quarter_cylinder();
        for i in 0..=10 {
            let p = point(&n, i as f64 / 10.0, 0.5);
            assert!(((p.x * p.x + p.y * p.y).sqrt() - 1.0).abs() < 1e-12 && (p.z - 2.5).abs() < 1e-12, "{p:?}");
        }
        let (su, sv) = span_steps(&n, 0.001);
        assert_eq!(sv, vec![1]);
        // A quarter turn at 15° a step at most: 6 steps or more.
        assert!(su[0] >= 6, "{su:?}");
    }

    #[test]
    fn a_curve_evaluates_by_de_boor() {
        let c = NurbsCurve { degree: 2, knots: vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0], points: vec![p3(0.0, 0.0, 0.0), p3(1.0, 2.0, 0.0), p3(2.0, 0.0, 0.0)], weights: None };
        assert!(c.is_valid());
        let p = c.evaluate(0.5);
        assert!((p - p3(1.0, 1.0, 0.0)).length() < 1e-12, "{p:?}");
    }
}

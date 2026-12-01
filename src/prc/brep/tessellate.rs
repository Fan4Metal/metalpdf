//! Cuts a body into triangles: a port of Caly.Rendering.Scene3D's
//! `PrcBrepTessellator` (MIT). Faces are taken in the order the file stores
//! them, so that a side an iso face deduces has been given its points
//! before another face refers to it. Every edge is sampled once
//! (`EdgeSampler`), and every face that uses it takes those points exactly,
//! so that neighbouring faces meet without cracks. A face is cut in the
//! parameters of its surface: the loops are taken there, points of a grid
//! fine enough for the chord tolerance and the angle cap are added inside,
//! and the polygon with its holes and those points is triangulated
//! (`Triangulator`); the corners are the points of the edges and the
//! surface evaluated at the others, with the normals of the surface turned
//! as the face says.

use std::borrow::Cow;
use std::collections::HashMap;
use std::f64::consts::PI;

use super::curves;
use super::edges::EdgeSampler;
use super::math::{P3, p3};
use super::nurbs;
use super::repair;
use super::surfaces::{self, Surface, SurfaceKind};
use super::tolerance::{self, MAX_SAMPLES_PER_EDGE, MAX_TRIANGLES_PER_FACE};
use super::triangulate::Triangulator;
use super::{CurveKind, Cut, Face, FaceKind, Fail, GenericKind, Nurbs, TopoBrepDataCompress};

/// What cutting a body into triangles gave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub faces: usize,
    /// Faces left out because they could not be cut (their loops do not
    /// close, a surface does not fit its curves, the triangulation failed).
    pub dropped: usize,
    /// Faces left out because they lie on a kind of surface that is not
    /// read.
    pub unsupported: usize,
    /// Whether an edge or a face needed more than the caps allow, and was
    /// cut coarser.
    pub capped: bool,
    pub triangles: usize,
}

/// The triangles of a body: points and their normals (three numbers each),
/// three corners a triangle, and the face (its number in the body) each
/// triangle was cut from.
#[derive(Debug, Default)]
pub struct BodyMesh {
    pub points: Vec<f64>,
    pub normals: Vec<f64>,
    pub corners: Vec<u32>,
    pub triangle_faces: Vec<usize>,
    pub counts: Counts,
}

/// Cuts a body into triangles; `max_indices` bounds the corners (a body
/// past it stops there).
pub fn tessellate(brep: &TopoBrepDataCompress, max_indices: usize) -> BodyMesh {
    let chord = tolerance::chord(brep);
    let mut work = Work {
        body: brep,
        edges: Some(EdgeSampler::new(brep, chord)),
        chord,
        steps: HashMap::new(),
        out: Out::default(),
        triangle_faces: Vec::new(),
        triangulator: Triangulator::default(),
        counts: Counts::default(),
        max_indices,
    };
    work.run();
    let mut counts = work.counts;
    counts.capped |= work.edges.as_ref().is_some_and(|e| e.capped);
    counts.triangles = work.out.corners.len() / 3;
    BodyMesh { points: work.out.points, normals: work.out.normals, corners: work.out.corners, triangle_faces: work.triangle_faces, counts }
}

const MAX_SIDES_PER_LOOP: usize = 20_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Done,
    Dropped,
    Unsupported,
}

/// A loop of a face: its points in 3D, in the parameters of the surface
/// (continuous along the loop), and how many turns it makes.
#[derive(Clone, Default)]
struct Loop {
    points: Vec<P3>,
    u: Vec<f64>,
    v: Vec<f64>,
    winding_u: i32,
    winding_v: i32,
    /// A loop that is a point (a vertex loop): it bounds nothing.
    degenerate: bool,
}

impl Loop {
    fn append(&mut self, point: P3, u: f64, v: f64) {
        self.points.push(point);
        self.u.push(u);
        self.v.push(v);
    }

    /// The loop with its parameters swapped (and its turns).
    fn transposed(&self) -> Loop {
        Loop { points: self.points.clone(), u: self.v.clone(), v: self.u.clone(), winding_u: self.winding_v, winding_v: self.winding_u, degenerate: self.degenerate }
    }
}

/// The points, normals and corners made so far.
#[derive(Default)]
struct Out {
    points: Vec<f64>,
    normals: Vec<f64>,
    corners: Vec<u32>,
}

impl Out {
    /// Adds a corner point and its normal (the surface's, turned as the face
    /// says), returns its number.
    fn add_vertex(&mut self, face: &Face, surface: &Surface, position: P3, u: f64, v: f64) -> u32 {
        let mut normal = surface.normal(u, v);
        if !face.orientation_with_shell {
            normal = -normal;
        }
        let index = (self.points.len() / 3) as u32;
        self.points.extend([position.x, position.y, position.z]);
        self.normals.extend([normal.x, normal.y, normal.z]);
        index
    }

    fn at(xyz: &[f64], i: u32) -> P3 {
        let i = i as usize * 3;
        p3(xyz[i], xyz[i + 1], xyz[i + 2])
    }

    /// Adds a triangle turned so that it runs with its normals.
    fn add_triangle(&mut self, a: u32, mut b: u32, mut c: u32) {
        if a == b || b == c || a == c {
            return;
        }
        let (pa, pb, pc) = (Self::at(&self.points, a), Self::at(&self.points, b), Self::at(&self.points, c));
        let geometric = (pb - pa).cross(pc - pa);
        let normal = Self::at(&self.normals, a) + Self::at(&self.normals, b) + Self::at(&self.normals, c);
        if geometric.dot(normal) < 0.0 {
            std::mem::swap(&mut b, &mut c);
        }
        self.corners.extend([a, b, c]);
    }
}

type Steps = (Vec<usize>, Vec<usize>);

struct Work<'a> {
    body: &'a TopoBrepDataCompress,
    /// Taken out while a face is cut finer.
    edges: Option<EdgeSampler<'a>>,
    chord: f64,
    /// The steps of each knot span of the body's surfaces, by their place.
    steps: HashMap<usize, Steps>,
    out: Out,
    triangle_faces: Vec<usize>,
    triangulator: Triangulator,
    counts: Counts,
    max_indices: usize,
}

fn distance(a: P3, b: P3) -> f64 {
    (a - b).length()
}

fn cells(steps: f64) -> usize {
    let cells = steps.ceil();
    // A NaN is one cell.
    if cells >= 1.0 { cells.min((1 << 20) as f64) as usize } else { 1 }
}

fn spaced(from: f64, to: f64, cells: usize) -> Vec<f64> {
    (0..=cells).map(|i| from + (to - from) * i as f64 / cells as f64).collect()
}

/// A repeatable value in (-0.0005, 0.0005) for the grid point (i, j).
fn nudge(i: usize, j: usize, salt: u32) -> f64 {
    let mut h = (i as u32).wrapping_mul(73_856_093) ^ (j as u32).wrapping_mul(19_349_663) ^ salt;
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (f64::from(h & 1023) / 1024.0 - 0.5) * 1e-3
}

/// Drops every other line (the second, fourth, ...).
fn thin(lines: &mut Vec<f64>) {
    let kept: Vec<f64> = lines.iter().step_by(2).copied().collect();
    *lines = kept;
}

/// The lines of a parameter inside (min, max): the spans' edges, each span
/// cut into its steps.
fn lines(edges: &[f64], steps: &[usize], min: f64, max: f64, lines: &mut Vec<f64>) {
    for s in 0..edges.len().saturating_sub(1).min(steps.len()) {
        for i in 0..steps[s] {
            let t = edges[s] + (edges[s + 1] - edges[s]) * i as f64 / steps[s] as f64;
            if t > min + 1e-9 * (max - min) && t < max - 1e-9 * (max - min) {
                lines.push(t);
            }
        }
    }
}

/// One lap of a loop that winds once in `u`, running with `u` growing, with
/// its first point again at the end, a period on.
fn lap(l: &Loop, period: f64) -> Loop {
    let n = l.points.len();
    let backward = l.winding_u < 0;
    let mut out = Loop::default();
    for k in 0..n {
        let i = if backward { n - 1 - k } else { k };
        out.append(l.points[i], l.u[i], l.v[i]);
    }
    // Closing: the first point once more, one period on.
    out.append(out.points[0], out.u[0] + period, out.v[0]);
    out
}

/// Whether the point is inside the loops (an odd number of them) and at
/// least `margin` from their segments.
fn inside_with_margin(loops: &[Loop], x: f64, y: f64, scale_u: f64, scale_v: f64, margin: f64) -> bool {
    let mut inside = false;
    let margin2 = margin * margin;
    for l in loops {
        let n = l.u.len();
        let mut j = n - 1;
        for i in 0..n {
            let (xi, yi, xj, yj) = (l.u[i] * scale_u, l.v[i] * scale_v, l.u[j] * scale_u, l.v[j] * scale_v);
            if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                inside = !inside;
            }
            // Distance from the segment.
            let (dx, dy) = (xj - xi, yj - yi);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 { (((x - xi) * dx + (y - yi) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
            let (px, py) = (xi + t * dx - x, yi + t * dy - y);
            if px * px + py * py < margin2 {
                return false;
            }
            j = i;
        }
    }
    inside
}

impl<'a> Work<'a> {
    fn edges(&mut self) -> &mut EdgeSampler<'a> {
        self.edges.as_mut().expect("the edges are put back after a face")
    }

    fn run(&mut self) {
        // A face may name a side that an iso face later in the body
        // deduces: such a face is cut again once every face has been.
        let mut waiting = Vec::new();
        for f in 0..self.body.faces.len() {
            self.counts.faces += 1;
            match self.attempt(f) {
                Err(Fail::Unresolved) => waiting.push(f),
                Err(_) | Ok(Status::Dropped) => self.counts.dropped += 1,
                Ok(Status::Unsupported) => self.counts.unsupported += 1,
                Ok(Status::Done) => {}
            }
            if self.out.corners.len() > self.max_indices {
                return;
            }
        }
        for f in waiting {
            match self.attempt(f) {
                Err(_) | Ok(Status::Dropped) => self.counts.dropped += 1,
                Ok(Status::Unsupported) => self.counts.unsupported += 1,
                Ok(Status::Done) => {}
            }
            if self.out.corners.len() > self.max_indices {
                return;
            }
        }
    }

    /// One face, what it began taken back if it fails.
    fn attempt(&mut self, f: usize) -> Cut<Status> {
        let (points, normals, corners) = (self.out.points.len(), self.out.normals.len(), self.out.corners.len());
        let status = self.face(f);
        if status.is_err() {
            // A curve a face refers to has no points (nothing deduced it
            // before), or its numbers do not make a surface: the face cannot
            // be cut, and what it began is taken back.
            self.out.points.truncate(points);
            self.out.normals.truncate(normals);
            self.out.corners.truncate(corners);
            if self.edges.is_none() {
                return Err(Fail::Bad("the edges were lost"));
            }
        }
        for _ in corners / 3..self.out.corners.len() / 3 {
            self.triangle_faces.push(f);
        }
        status
    }

    // ---- a face

    fn has_unresolved_side(&mut self, face: &Face) -> bool {
        let body = self.body;
        for l in 0..face.loop_count {
            let Some(lp) = body.loops.get(face.first_loop + l) else { continue };
            for &id in body.coedges.get(lp.first_coedge..lp.first_coedge + lp.coedge_count).unwrap_or(&[]) {
                let edges = self.edges();
                if let Ok(c) = edges.curve(id)
                    && matches!(c.kind, CurveKind::Implicit | CurveKind::IsoBoundary)
                    && !edges.is_resolved(id)
                {
                    return true;
                }
            }
        }
        false
    }

    fn face(&mut self, f: usize) -> Cut<Status> {
        let body = self.body;
        let face = body.faces[f];
        if face.kind == FaceKind::AnaGenericFace && usize::try_from(face.surface).ok().and_then(|i| body.generic_surfaces.get(i)).is_some_and(|g| g.kind == GenericKind::Unsupported) {
            return Ok(Status::Unsupported);
        }
        // The sides an iso NURBS face does not store come from the patch
        // itself; the rest are resolved once the surface is known.
        let Some(surface) = surfaces::build(body, &face, self.edges())? else {
            // An iso face whose surface comes from a side another face
            // deduces, not deduced yet: tried again after the others.
            if self.has_unresolved_side(&face) {
                return Err(Fail::Unresolved);
            }
            return Ok(Status::Dropped);
        };
        if self.cut(&face, &surface)? {
            return Ok(Status::Done);
        }
        // A loop near a pole of a sphere is a tangle in the parameters (every
        // direction is one there): the pole is moved to the other side of the
        // sphere from the face, where nothing is near it, and the face cut
        // again.
        if surface.kind == SurfaceKind::Sphere
            && let Some(turned) = self.turn_sphere(&face, &surface)?
            && self.cut(&face, &turned)?
        {
            return Ok(Status::Done);
        }
        // A swept sheet whose sweep was lost (its two rows of control points
        // one): swept again along the way the face lies off it.
        if surface.kind == SurfaceKind::Nurbs
            && let Some(swept) = self.sweep(&face, surface.nurbs.as_deref().expect("a spline"))?
            && self.cut(&face, &swept)?
        {
            return Ok(Status::Done);
        }
        // Two curves that touch (a hole tangent to the outline, an edge
        // running along another) can cross between their samples: the face is
        // cut once more from its curves sampled finer, for it alone (its
        // edges then meet its neighbours' to the chord).
        let shared = self.edges.take().expect("the edges");
        self.edges = Some(shared.finer(8.0));
        let finer = self.cut(&face, &surface);
        let sampler = self.edges.take().expect("the finer edges");
        self.counts.capped |= sampler.capped;
        self.edges = sampler.into_parent();
        if finer? {
            return Ok(Status::Done);
        }
        Ok(Status::Dropped)
    }

    fn cut(&mut self, face: &Face, surface: &Surface) -> Cut<bool> {
        match self.build_loops(face, surface)? {
            Some(loops) => self.cut_loops(face, surface, loops),
            None => Ok(false),
        }
    }

    /// A spline of degree 1 and two rows in v whose rows are one (to the
    /// chord): a sheet swept from a profile, stored by the profile and the
    /// step to the far end, the step lost. The face's points lie off the
    /// profile along one direction: the sheet is the profile swept along it,
    /// over the stretch the points cover.
    fn sweep(&mut self, face: &Face, n: &Nurbs) -> Cut<Option<Surface<'a>>> {
        if n.degree_v != 1 || n.count_v != 2 {
            return Ok(None);
        }
        if (0..n.count_u).any(|i| distance(n.control_points[2 * i], n.control_points[2 * i + 1]) > self.chord) {
            return Ok(None); // a real ruled sheet
        }
        // How far each point of the face's edges is from the profile, and
        // which way.
        let profile = Surface::spline(Cow::Borrowed(n));
        let mut offsets = Vec::new();
        let mut hint = nurbs::min_u(n);
        let body = self.body;
        for l in 0..face.loop_count {
            let lp = body.loops[face.first_loop + l];
            for &id in &body.coedges[lp.first_coedge..lp.first_coedge + lp.coedge_count] {
                if !self.edges().is_resolved(id) && self.edges().curve(id)?.start < 0 {
                    continue;
                }
                for &p in self.edges().samples(id)?.iter() {
                    if let Some((u, v)) = profile.invert(p, hint, 0.0, f64::INFINITY) {
                        offsets.push(p - profile.point(u, v));
                        hint = u;
                    }
                }
            }
        }
        let longest = offsets.iter().copied().fold(P3::ZERO, |a, o| if o.length_squared() > a.length_squared() { o } else { a });
        let reach = longest.length();
        if !(reach > self.chord) {
            return Ok(None);
        }
        let way = longest / reach;
        let (mut near, mut far) = (f64::MAX, f64::MIN);
        for o in &offsets {
            let along = o.dot(way);
            if distance(*o, way * along) > 5.0 * self.chord {
                return Ok(None); // the points are not off the profile along one direction
            }
            near = near.min(along);
            far = far.max(along);
        }
        near -= self.chord;
        far += self.chord;
        let mut points = Vec::with_capacity(2 * n.count_u);
        let mut weights = n.weights.as_ref().map(|_| Vec::with_capacity(2 * n.count_u));
        for i in 0..n.count_u {
            let p = n.control_points[2 * i];
            points.push(p + way * near);
            points.push(p + way * far);
            if let (Some(w), Some(ws)) = (weights.as_mut(), n.weights.as_ref()) {
                w.push(ws[2 * i]);
                w.push(ws[2 * i]);
            }
        }
        let swept = Nurbs {
            degree_u: n.degree_u,
            degree_v: 1,
            knots_u: n.knots_u.clone(),
            knots_v: vec![0.0, 0.0, 1.0, 1.0],
            count_u: n.count_u,
            count_v: 2,
            control_points: points,
            weights: weights.take(),
            closed_u: n.closed_u,
            closed_v: false,
            grid: Default::default(),
        };
        Ok(Some(Surface::spline(Cow::Owned(swept))))
    }

    /// The sphere with its axis square to the direction of the face's loops
    /// from the centre, so that the face lies about `(0, 0)`.
    fn turn_sphere(&mut self, face: &Face, surface: &Surface) -> Cut<Option<Surface<'a>>> {
        let centre = surface.frame.origin;
        let (mut sum, mut count) = (P3::ZERO, 0usize);
        let body = self.body;
        for l in 0..face.loop_count {
            let lp = body.loops[face.first_loop + l];
            for &id in &body.coedges[lp.first_coedge..lp.first_coedge + lp.coedge_count] {
                if !self.edges().is_resolved(id) && self.edges().curve(id)?.start < 0 {
                    continue;
                }
                for &p in self.edges().samples(id)?.iter() {
                    let d = p - centre;
                    let length = d.length();
                    if length > 0.0 {
                        sum += d / length;
                        count += 1;
                    }
                }
            }
        }
        let mean = sum.length();
        if count == 0 || mean < 0.2 * count as f64 {
            return Ok(None); // spread over the sphere: no side to put the pole on
        }
        let to_face = sum / mean;
        let other = if to_face.x.abs() < 0.6 { P3::X } else { P3::Y };
        Ok(Some(Surface::analytic(SurfaceKind::Sphere, surfaces::frame_at(centre, to_face.cross(other), to_face), surface.r1, 0.0)))
    }

    // ---- loops

    fn build_loops(&mut self, face: &Face, surface: &Surface) -> Cut<Option<Vec<Loop>>> {
        let mut loops = Vec::with_capacity(face.loop_count);
        let body = self.body;
        for l in 0..face.loop_count {
            let Some(&lp) = body.loops.get(face.first_loop + l) else { return Ok(None) };
            let Some(curves) = body.coedges.get(lp.first_coedge..lp.first_coedge + lp.coedge_count) else { return Ok(None) };
            if face.kind == FaceKind::IsoNurbs {
                self.resolve_iso_nurbs_sides(face, surface, curves)?;
            } else if face.kind <= FaceKind::IsoCone && !self.resolve_iso_sides(face, surface, curves)? {
                return Ok(None);
            }
            let Some(mut chained) = self.chain(curves, lp.first_coedge)? else { return Ok(None) };
            if !self.map_to_parameters(surface, &mut chained) {
                return Ok(None);
            }
            loops.push(chained);
        }
        Ok(Some(loops))
    }

    /// The sides of a loop joined end to end: each side's points turned the
    /// way that continues the one before (the file stores a curve with the
    /// direction of the loop that stored it first). None when the loop does
    /// not close.
    fn chain(&mut self, curves: &[i32], first_coedge: usize) -> Cut<Option<Loop>> {
        // Chaining is quadratic in the sides: a loop of tens of thousands is
        // not a real one.
        if curves.is_empty() || curves.len() > MAX_SIDES_PER_LOOP {
            return Ok(None);
        }
        let sides: Vec<std::rc::Rc<[P3]>> = curves.iter().map(|&c| self.edges().samples(c)).collect::<Cut<_>>()?;
        let mut l = Loop::default();
        l.points.reserve(sides.iter().map(|s| s.len()).sum());
        // The sides of a loop are listed in no particular order (a face's
        // sides may share a vertex before the loop reaches it): the loop is
        // followed from the first one, each time to the unused side that
        // starts (or ends) nearest to where it has got to.
        let close_tolerance = 10.0 * self.chord;
        let mut used = vec![false; curves.len()];
        used[0] = true;
        let first = &sides[0];
        let mut forward = true;
        if curves.len() > 1 {
            forward = nearest_unused(&sides, &used, first[first.len() - 1]).0 <= nearest_unused(&sides, &used, first[0]).0;
        }
        // A side that starts and ends at one point (a whole circle) says
        // nothing in its points of which way round it goes. An uncompressed
        // body's coedge says it. A compressed body keeps no sense: in a loop
        // of two whole circles (the wall of a cylinder: round the bottom, up a
        // generator, round the top, down it) they go opposite ways, or the
        // loop would wind once round the surface instead of enclosing the
        // wall.
        let reversed = self.body.coedge_reversed.as_ref().filter(|r| r.len() == self.body.coedges.len());
        let closed = |s: &[P3]| s.len() > 2 && distance(s[0], s[s.len() - 1]) <= 1e-9 * self.chord.max(1.0);
        if let Some(r) = reversed
            && closed(first)
        {
            forward = !r[first_coedge];
        }
        let seam = reversed.is_none() && sides.iter().filter(|s| closed(s)).count() >= 2;
        // The first whole circle runs forward, the next one back.
        let mut turn = !(seam && closed(first));
        for i in 0..first.len() {
            l.points.push(if forward { first[i] } else { first[first.len() - 1 - i] });
        }
        for _ in 1..curves.len() {
            let last = l.points[l.points.len() - 1];
            let (gap, next, at_start) = nearest_unused(&sides, &used, last);
            if gap > close_tolerance {
                return Ok(None);
            }
            used[next] = true;
            let side = &sides[next];
            let mut along = at_start;
            if let Some(r) = reversed
                && closed(side)
            {
                along = !r[first_coedge + next];
            } else if seam && closed(side) {
                along = turn;
                turn = !turn;
            }
            for i in 1..side.len() {
                l.points.push(if along { side[i] } else { side[side.len() - 1 - i] });
            }
        }
        if distance(l.points[l.points.len() - 1], l.points[0]) > close_tolerance {
            return Ok(None);
        }
        // The loop closes on its first point, which the last side's end is a
        // copy of: not repeated, or the loop would double back on itself
        // there.
        if l.points.len() > 1 {
            l.points.pop();
        }
        let extent = l.points.iter().map(|&p| distance(p, l.points[0])).fold(0.0, f64::max);
        l.degenerate = l.points.len() < 3 || extent <= 1e-9 * self.chord.max(1.0);
        Ok(Some(l))
    }

    /// The loop's points in the parameters of the surface, each as near the
    /// one before as an angle can be.
    fn map_to_parameters(&mut self, surface: &Surface, l: &mut Loop) -> bool {
        if l.degenerate {
            return true;
        }
        let max_distance = 50.0 * self.chord;
        let (mut hint_u, mut hint_v) = (0.0, 0.0);
        l.u.reserve(l.points.len());
        l.v.reserve(l.points.len());
        for i in 0..l.points.len() {
            let Some((mut u, mut v)) = surface.invert(l.points[i], hint_u, hint_v, max_distance) else { return false };
            if distance(surface.point(u, v), l.points[i]) > max_distance {
                return false;
            }
            // A closed spline is followed across its seam: the parameter
            // nearest the point before, whichever turn the inversion gave.
            if surface.kind == SurfaceKind::Nurbs && i > 0 {
                if surface.periodic_u() && surface.period_u() > 0.0 {
                    u += surface.period_u() * ((hint_u - u) / surface.period_u()).round();
                }
                if surface.periodic_v() && surface.period_v() > 0.0 {
                    v += surface.period_v() * ((hint_v - v) / surface.period_v()).round();
                }
            }
            l.u.push(u);
            l.v.push(v);
            hint_u = u;
            hint_v = v;
        }
        if matches!(surface.kind, SurfaceKind::Sphere | SurfaceKind::Cone) {
            self.expand_poles(surface, l);
        } else if surface.kind == SurfaceKind::Nurbs {
            expand_collapsed(surface, l);
        }
        // Back to the first point: how many turns the loop made.
        if let Some((close_u, close_v)) = surface.invert(l.points[0], hint_u, hint_v, max_distance) {
            if surface.periodic_u() {
                l.winding_u = ((close_u - l.u[0]) / surface.period_u()).round() as i32;
            }
            if surface.periodic_v() {
                l.winding_v = ((close_v - l.v[0]) / surface.period_v()).round() as i32;
            }
        }
        true
    }

    /// A loop that passes through a pole (the apex of a cone) has no angle
    /// there: every direction is one. In the parameters the pole is the
    /// whole line of its `v`, and the loop comes to it at the angle it came
    /// by and leaves at the angle it leaves by: the point is two, one on
    /// each.
    fn expand_poles(&self, surface: &Surface, l: &mut Loop) {
        let n = l.points.len();
        let chord = self.chord;
        let is_pole = |v: f64| if surface.kind == SurfaceKind::Sphere { (v.abs() - PI / 2.0).abs() < 1e-6 } else { v.abs() <= 1e-3 * chord };
        if !l.v.iter().any(|&v| is_pole(v)) {
            return;
        }
        let mut out = Loop { winding_u: l.winding_u, winding_v: l.winding_v, degenerate: l.degenerate, ..Default::default() };
        for i in 0..n {
            if is_pole(l.v[i]) {
                out.append(l.points[i], l.u[(i + n - 1) % n], l.v[i]);
                out.append(l.points[i], l.u[(i + 1) % n], l.v[i]);
            } else {
                out.append(l.points[i], l.u[i], l.v[i]);
            }
        }
        *l = out;
    }

    // ---- sides that are not stored

    /// The third and fourth side of an iso face that the file deduces, from
    /// the first two, the vertex they share and the surface: the curves of
    /// constant parameter that close the rectangle. Their points are
    /// registered, so that the faces that refer to them get the same.
    fn resolve_iso_sides(&mut self, face: &Face, surface: &Surface, curves: &[i32]) -> Cut<bool> {
        if curves.len() != 4 {
            return Ok(false);
        }
        let open = |s: &mut Self, id: i32| -> Cut<bool> {
            let c = s.edges().curve(id)?;
            Ok(c.kind == CurveKind::Implicit && !s.edges().is_resolved(id))
        };
        let third_open = open(self, curves[2])?;
        let fourth_open = open(self, curves[3])?;
        if !third_open && !fourth_open {
            return Ok(true);
        }
        let s1 = self.edges().samples(curves[0])?;
        let s2 = self.edges().samples(curves[1])?;
        let (s1f, s1l, s2f, s2l) = (s1[0], s1[s1.len() - 1], s2[0], s2[s2.len() - 1]);
        // A, B, C: the first side from A to B, the second from B to C.
        let first_forward = distance(s1l, s2f).min(distance(s1l, s2l)) <= distance(s1f, s2f).min(distance(s1f, s2l));
        let (a, b) = if first_forward { (s1f, s1l) } else { (s1l, s1f) };
        let c = if distance(s2f, b) <= distance(s2l, b) { s2l } else { s2f };
        let body = self.body;
        let d = if face.vertex_count > 0 && body.face_vertices.get(face.first_vertex).is_some_and(|&v| v >= 0) {
            body.vertices[body.face_vertices[face.first_vertex] as usize]
        } else if !fourth_open {
            let s4 = self.edges().samples(curves[3])?;
            if distance(s4[0], a) <= distance(s4[s4.len() - 1], a) { s4[s4.len() - 1] } else { s4[0] }
        } else if !third_open {
            let s3 = self.edges().samples(curves[2])?;
            if distance(s3[0], c) <= distance(s3[s3.len() - 1], c) { s3[s3.len() - 1] } else { s3[0] }
        } else {
            return Ok(false);
        };
        // The face is a rectangle in the parameters: the first side goes by
        // (du1, dv1) from A to B, the second by (du2, dv2) from B to C, the
        // third by minus the first from C to D, the fourth by minus the
        // second back to A. Which way round a circle goes that is exactly half
        // a turn is not in the points, but it is here.
        let Some((ua, va)) = surface.invert(a, 0.0, 0.0, f64::INFINITY) else { return Ok(false) };
        let (ub, vb) = walk(surface, &s1, first_forward, ua, va);
        let (uc, vc) = walk(surface, &s2, distance(s2f, b) <= distance(s2l, b), ub, vb);
        let (du1, dv1, du2, dv2) = (ub - ua, vb - va, uc - ub, vc - vb);
        let (ud, vd) = (uc - du1, vc - dv1);
        if third_open {
            let line = self.parameter_line(surface, c, d, uc, vc, ud, vd);
            self.edges().register(curves[2], line);
            self.describe_arc(curves[2], surface, c, d, uc, vc, ud, vd);
        }
        if fourth_open {
            let line = self.parameter_line(surface, d, a, ud, vd, ud - du2, vd - dv2);
            self.edges().register(curves[3], line);
            self.describe_arc(curves[3], surface, d, a, ud, vd, ud - du2, vd - dv2);
        }
        Ok(true)
    }

    /// A line of the parameters of a cylinder, cone, sphere or torus that
    /// turns is an arc of a circle: said to the sampler, from the surface's
    /// own point halfway, since a short one has two samples and a face built
    /// from it (a torus from its meridian) needs the circle.
    #[allow(clippy::too_many_arguments)]
    fn describe_arc(&mut self, id: i32, surface: &Surface, from: P3, to: P3, u0: f64, v0: f64, u1: f64, v1: f64) {
        if !matches!(surface.kind, SurfaceKind::Cylinder | SurfaceKind::Cone | SurfaceKind::Sphere | SurfaceKind::Torus) {
            return;
        }
        // A line of one parameter, the other's change a thousandth of it on
        // the surface (walking a side leaves a little of the other), and of
        // an angle: u on all four, v on a sphere or torus. A cylinder's or
        // cone's line along v is straight.
        let (_, du, dv) = surface.evaluate(u0, v0);
        let (along_u, along_v) = ((u1 - u0).abs() * du.length(), (v1 - v0).abs() * dv.length());
        let turns_u = along_v <= 1e-3 * along_u;
        let turns_v = along_u <= 1e-3 * along_v && matches!(surface.kind, SurfaceKind::Sphere | SurfaceKind::Torus);
        if !turns_u && !turns_v {
            return;
        }
        let middle = if turns_u { surface.point((u0 + u1) / 2.0, v0) } else { surface.point(u0, (v0 + v1) / 2.0) };
        if let Some(arc) = curves::fit_arc(from, middle, to) {
            self.edges().describe(id, arc);
        }
    }

    /// The points of the line of constant parameter between two points of
    /// the surface: a straight line where the surface is straight, else
    /// enough points for the tolerance.
    #[allow(clippy::too_many_arguments)]
    fn parameter_line(&mut self, surface: &Surface, from: P3, to: P3, u0: f64, v0: f64, u1: f64, v1: f64) -> Vec<P3> {
        let (step_u, step_v) = surface.steps(self.chord, v0.min(v1), v0.max(v1));
        let by_u = if step_u.is_infinite() { 1.0 } else { ((u1 - u0).abs() / step_u).ceil() };
        let by_v = if step_v.is_infinite() { 1.0 } else { ((v1 - v0).abs() / step_v).ceil() };
        let wanted = by_u.max(by_v);
        let segments = if wanted > 1.0 { wanted.min(MAX_SAMPLES_PER_EDGE as f64) as usize } else { 1 };
        if wanted > MAX_SAMPLES_PER_EDGE as f64 {
            self.counts.capped = true;
        }
        let mut samples = vec![P3::ZERO; segments + 1];
        for (i, s) in samples.iter_mut().enumerate().take(segments).skip(1) {
            let t = i as f64 / segments as f64;
            *s = surface.point(u0 + (u1 - u0) * t, v0 + (v1 - v0) * t);
        }
        samples[0] = from;
        samples[segments] = to;
        samples
    }

    /// The four sides of an iso NURBS face: the natural boundaries of the
    /// patch, in the order the sense array gives. Sides that no face has
    /// made yet (deduced ones, boundaries, a stored circle with no ends of
    /// its own) are cut from the patch and registered.
    fn resolve_iso_nurbs_sides(&mut self, face: &Face, surface: &Surface, curves: &[i32]) -> Cut<()> {
        let n = surface.nurbs.as_deref().expect("a spline");
        let body = self.body;
        let sense = body.surface_data.get(face.surface_data_start..face.surface_data_start + face.surface_data_count).unwrap_or(&[]);
        if sense.len() < 3 {
            return Err(Fail::Bad("an iso NURBS face has no sense array"));
        }
        // Boundaries: 0 = Umin, 1 = Vmin, 2 = Umax, 3 = Vmax; the first curve is
        // on the one the first two numbers name, the rest follow (Caly read
        // this off its corpus).
        let first = usize::from(sense[0] != 0.0) + if sense[1] != 0.0 { 2 } else { 0 };
        let cycle: [usize; 4] = if sense[2] == 0.0 { [0, 3, 2, 1] } else { [0, 1, 2, 3] };
        let at = cycle.iter().position(|&c| c == first).unwrap_or(0);
        for (k, &id) in curves.iter().enumerate().take(4) {
            let curve = self.edges().curve(id)?;
            let own_ends = curve.start >= 0 && curve.end >= 0;
            if self.edges().is_resolved(id) || own_ends {
                continue;
            }
            let points = self.boundary(n, cycle[(at + k) % 4]);
            self.edges().register(id, points);
        }
        Ok(())
    }

    /// The steps of each knot span of a surface at the body's tolerance:
    /// measured once however many of its sides and faces ask (when it is one
    /// of the body's own).
    fn span_steps(&mut self, n: &Nurbs) -> Steps {
        let range = self.body.nurbs.as_ptr_range();
        let address = n as *const Nurbs;
        if !range.contains(&address) {
            return nurbs::span_steps(n, self.chord);
        }
        let chord = self.chord;
        self.steps.entry(address as usize).or_insert_with(|| nurbs::span_steps(n, chord)).clone()
    }

    fn boundary(&mut self, n: &Nurbs, location: usize) -> Vec<P3> {
        // On Umin or Umax the boundary runs along v.
        let along_v = location == 0 || location == 2;
        let edges = if along_v { nurbs::span_edges(&n.knots_v, n.degree_v, n.count_v) } else { nurbs::span_edges(&n.knots_u, n.degree_u, n.count_u) };
        let fixed = match location {
            0 => nurbs::min_u(n),
            1 => nurbs::min_v(n),
            2 => nurbs::max_u(n),
            _ => nurbs::max_v(n),
        };
        let (steps_u, steps_v) = self.span_steps(n);
        let steps = if along_v { steps_v } else { steps_u };
        let mut points = Vec::new();
        for s in 0..edges.len().saturating_sub(1).min(steps.len()) {
            let count = steps[s].min(MAX_SAMPLES_PER_EDGE);
            for i in usize::from(s != 0)..=count {
                let t = edges[s] + (edges[s + 1] - edges[s]) * i as f64 / count as f64;
                points.push(if along_v { nurbs::point(n, fixed, t) } else { nurbs::point(n, t, fixed) });
            }
        }
        points
    }

    // ---- cutting the face

    fn cut_loops(&mut self, face: &Face, surface: &Surface, loops: Vec<Loop>) -> Cut<bool> {
        let real: Vec<Loop> = loops.into_iter().filter(|l| !l.degenerate).collect();
        if real.is_empty() {
            return Ok(self.cut_whole_surface(face, surface));
        }
        if real.iter().any(|l| l.winding_u != 0 || l.winding_v != 0) {
            // Two loops that each go once round the surface, in u (a cylinder
            // wall between two circles) or in v (a torus between two circles
            // round its tube), and holes or none: a strip.
            let (round, holes): (Vec<Loop>, Vec<Loop>) = real.iter().cloned().partition(|l| l.winding_u != 0 || l.winding_v != 0);
            if round.len() == 2 && round.iter().all(|l| l.winding_u.abs() == 1 && l.winding_v == 0) && surface.periodic_u() {
                return Ok(self.cut_strip(face, surface, &round[0], &round[1], holes, false));
            }
            if round.len() == 2 && round.iter().all(|l| l.winding_v.abs() == 1 && l.winding_u == 0) && surface.periodic_v() {
                return Ok(self.cut_strip(face, surface, &round[0], &round[1], holes, true));
            }
            // One loop that goes once round: a cap, from the loop to the pole
            // it encloses.
            if real.len() == 1 && real[0].winding_u.abs() == 1 && real[0].winding_v == 0 && matches!(surface.kind, SurfaceKind::Sphere | SurfaceKind::Cone) {
                return Ok(self.cut_cap(face, surface, &real[0]));
            }
            return Ok(false);
        }
        Ok(self.cut_polygon(face, surface, real, false))
    }

    /// A surface that closes on itself and has no boundary (a sphere, a
    /// torus), or a whole spline patch, in a grid.
    fn cut_whole_surface(&mut self, face: &Face, surface: &Surface) -> bool {
        let (us, vs) = match surface.kind {
            SurfaceKind::Sphere | SurfaceKind::Torus => {
                let (v0, v1) = if surface.kind == SurfaceKind::Sphere { (-PI / 2.0, PI / 2.0) } else { (0.0, 2.0 * PI) };
                let (du, dv) = surface.steps(self.chord, v0, v1);
                let (mut nu, mut nv) = (cells(2.0 * PI / du), cells((v1 - v0) / dv));
                self.limit_cells(&mut nu, &mut nv);
                (spaced(0.0, 2.0 * PI, nu), spaced(v0, v1, nv))
            }
            SurfaceKind::Nurbs => {
                let n = surface.nurbs.as_deref().expect("a spline");
                let (u0, u1, v0, v1) = (nurbs::min_u(n), nurbs::max_u(n), nurbs::min_v(n), nurbs::max_v(n));
                let (mut gu, mut gv) = (Vec::new(), Vec::new());
                self.nurbs_grid(n, u0, u1, v0, v1, &mut gu, &mut gv);
                let us: Vec<f64> = std::iter::once(u0).chain(gu).chain(std::iter::once(u1)).collect();
                let vs: Vec<f64> = std::iter::once(v0).chain(gv).chain(std::iter::once(v1)).collect();
                (us, vs)
            }
            _ => return false,
        };
        let w = us.len();
        let mut index = Vec::with_capacity(w * vs.len());
        for &v in &vs {
            for &u in &us {
                index.push(self.out.add_vertex(face, surface, surface.point(u, v), u, v));
            }
        }
        for j in 0..vs.len() - 1 {
            for i in 0..w - 1 {
                let (a, b, c, d) = (index[j * w + i], index[j * w + i + 1], index[(j + 1) * w + i + 1], index[(j + 1) * w + i]);
                self.out.add_triangle(a, b, c);
                self.out.add_triangle(a, c, d);
            }
        }
        true
    }

    /// Keeps a grid within the cap on triangles of a face: coarser in both
    /// directions by the same factor.
    fn limit_cells(&mut self, nu: &mut usize, nv: &mut usize) {
        let cells = *nu as u64 * *nv as u64;
        let allowed = (MAX_TRIANGLES_PER_FACE / 2) as u64;
        if cells > allowed {
            self.counts.capped = true;
            let scale = (allowed as f64 / cells as f64).sqrt();
            *nu = ((*nu as f64 * scale) as usize).max(1);
            *nv = ((*nv as f64 * scale) as usize).max(1);
        }
    }

    /// A face between two loops that each make one turn round the surface in
    /// `u`: the surface is cut open along the line of constant `u` at the
    /// first loop's start, and the strip is one polygon. The first loop is
    /// one lap; the second, cut where it crosses that line, is the other lap
    /// back; the line itself, on both sides, is cut into steps for the
    /// surface. Holes are moved by whole turns into the strip. Loops that
    /// turn in `v` are the same with the parameters swapped.
    fn cut_strip(&mut self, face: &Face, surface: &Surface, first: &Loop, second: &Loop, holes: Vec<Loop>, along_v: bool) -> bool {
        let (first, second, holes) = if along_v { (first.transposed(), second.transposed(), holes.iter().map(Loop::transposed).collect()) } else { (first.clone(), second.clone(), holes) };
        let at = |around: f64, across: f64| if along_v { surface.point(across, around) } else { surface.point(around, across) };
        let period = if along_v { surface.period_v() } else { surface.period_u() };
        let a = lap(&first, period);
        let b = lap(&second, period);
        let seam = a.u[0];
        // The second lap twice over, shifted so that the seam lies inside the
        // first of them; then from the crossing, one lap.
        let n = b.points.len() - 1;
        let shift = ((seam - b.u[0]) / period).floor() * period;
        let mut q = Loop::default();
        for turn in 0..2 {
            for i in usize::from(turn != 0)..=n {
                q.append(b.points[i], b.u[i] + shift + turn as f64 * period, b.v[i]);
            }
        }
        let Some(cross) = (0..q.u.len() - 1).find(|&i| q.u[i] <= seam && seam < q.u[i + 1]) else { return false };
        let t = (seam - q.u[cross]) / (q.u[cross + 1] - q.u[cross]);
        let crossing = q.points[cross] + (q.points[cross + 1] - q.points[cross]) * t;
        let crossing_v = q.v[cross] + (q.v[cross + 1] - q.v[cross]) * t;
        let mut lap2 = Loop::default();
        lap2.append(crossing, seam, crossing_v);
        for i in cross + 1..q.u.len() {
            if q.u[i] >= seam + period {
                break;
            }
            lap2.append(q.points[i], q.u[i], q.v[i]);
        }
        lap2.append(crossing, seam + period, crossing_v);
        // The polygon: the first lap forward, up the seam, the second lap
        // backward, down the seam.
        let mut polygon = Loop::default();
        for i in 0..a.points.len() {
            polygon.append(a.points[i], a.u[i], a.v[i]);
        }
        // The step across: along v of the surface, or along u when the loops
        // turn in v (a step in u depends on where in v, over all of a turn).
        let step = if along_v {
            let (lo, hi) = a.u.iter().fold((f64::MAX, f64::MIN), |(lo, hi), &x| (lo.min(x), hi.max(x)));
            surface.steps(self.chord, lo, hi).0
        } else {
            surface.steps(self.chord, a.v[0].min(crossing_v), a.v[0].max(crossing_v)).1
        };
        let across = if step.is_infinite() { 1 } else { cells((crossing_v - a.v[0]).abs() / step) }.min(MAX_SAMPLES_PER_EDGE);
        for k in 1..across {
            let v = a.v[0] + (crossing_v - a.v[0]) * k as f64 / across as f64;
            polygon.append(at(seam + period, v), seam + period, v);
        }
        for i in (0..lap2.points.len()).rev() {
            polygon.append(lap2.points[i], lap2.u[i], lap2.v[i]);
        }
        for k in (1..across).rev() {
            let v = a.v[0] + (crossing_v - a.v[0]) * k as f64 / across as f64;
            polygon.append(at(seam, v), seam, v);
        }
        let mut loops = vec![polygon];
        for hole in holes {
            // Into the strip, by whole turns.
            let mean = hole.u.iter().sum::<f64>() / hole.u.len().max(1) as f64;
            let turns = ((mean - seam) / period).floor() * period;
            let mut moved = Loop::default();
            for i in 0..hole.points.len() {
                moved.append(hole.points[i], hole.u[i] - turns, hole.v[i]);
            }
            loops.push(moved);
        }
        let loops = if along_v { loops.iter().map(Loop::transposed).collect() } else { loops };
        self.cut_polygon(face, surface, loops, false)
    }

    /// A face bounded by one loop that goes once round a sphere or a cone:
    /// the loop and the pole (the apex of the cone) on the side the face is.
    /// The polygon is the lap, the line of constant `u` up to the pole, the
    /// pole's row of points (the same point in space, a row in the
    /// parameters) back, and the line down.
    fn cut_cap(&mut self, face: &Face, surface: &Surface, l: &Loop) -> bool {
        let period = surface.period_u();
        let mut path = l.clone();
        let pole_v;
        if surface.kind == SurfaceKind::Cone {
            pole_v = 0.0;
            // The loop goes out to the apex and back along the same line: the
            // apex is no part of the lap.
            path = Loop { winding_u: l.winding_u, ..Default::default() };
            let scale = 1e-6 * l.v.iter().fold(1.0f64, |m, &v| m.max(v.abs()));
            for i in 0..l.points.len() {
                if (l.v[i] - pole_v).abs() > scale {
                    path.append(l.points[i], l.u[i], l.v[i]);
                }
            }
            if path.points.len() < 3 {
                return false;
            }
        } else {
            // Which side of the loop the face is on is not in the loop's
            // direction (the file keeps no sense for a curve): a cap is taken
            // to be the smaller part, round the pole the loop lies nearer to;
            // a loop on the equator goes by its direction.
            let mean = l.v.iter().sum::<f64>() / l.v.len().max(1) as f64;
            let north = if mean.abs() > 0.1 { mean > 0.0 } else { (l.winding_u > 0) == face.orientation_with_shell };
            pole_v = if north { PI / 2.0 } else { -PI / 2.0 };
        }
        let a = lap(&path, period);
        let mut polygon = Loop::default();
        for i in 0..a.points.len() {
            polygon.append(a.points[i], a.u[i], a.v[i]);
        }
        let (last_u, last_v) = (a.u[a.u.len() - 1], a.v[a.v.len() - 1]);
        let (_, step_v) = surface.steps(self.chord, last_v.min(pole_v), last_v.max(pole_v));
        let across = if step_v.is_infinite() { 1 } else { cells((pole_v - last_v).abs() / step_v) }.min(MAX_SAMPLES_PER_EDGE);
        for k in 1..across {
            let v = last_v + (pole_v - last_v) * k as f64 / across as f64;
            polygon.append(surface.point(last_u, v), last_u, v);
        }
        for i in (0..a.points.len()).rev() {
            polygon.append(surface.point(a.u[i], pole_v), a.u[i], pole_v);
        }
        for k in (1..across).rev() {
            let v = a.v[0] + (pole_v - a.v[0]) * k as f64 / across as f64;
            polygon.append(surface.point(a.u[0], v), a.u[0], v);
        }
        self.cut_polygon(face, surface, vec![polygon], false)
    }

    fn cut_polygon(&mut self, face: &Face, surface: &Surface, mut loops: Vec<Loop>, untangled: bool) -> bool {
        // The grid inside: lines of the parameters at the steps the surface
        // needs, within the box of the loops.
        let (mut min_u, mut max_u, mut min_v, mut max_v) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for l in &loops {
            for i in 0..l.u.len() {
                min_u = min_u.min(l.u[i]);
                max_u = max_u.max(l.u[i]);
                min_v = min_v.min(l.v[i]);
                max_v = max_v.max(l.v[i]);
            }
        }
        // The parameters in a common scale: a unit of u and a unit of v are
        // about the same length on the surface.
        let (_, du0, dv0) = surface.evaluate((min_u + max_u) / 2.0, (min_v + max_v) / 2.0);
        let mut scale_u = du0.length().max(1e-12);
        let scale_v = dv0.length().max(1e-12);
        if matches!(surface.kind, SurfaceKind::Sphere | SurfaceKind::Torus | SurfaceKind::Cylinder | SurfaceKind::Cone) {
            // An angle's length grows with the radius: take it where it is
            // greatest in the loop's box (its ends, its middle, and the equator
            // of a sphere, if the box crosses it: at a pole, where the loop may
            // end, a turn has no length at all).
            scale_u = [min_v, max_v, (min_v + max_v) / 2.0, 0f64.clamp(min_v.min(max_v), max_v.max(min_v))]
                .iter()
                .map(|&v| surface.evaluate((min_u + max_u) / 2.0, v).1.length())
                .fold(0.0, f64::max)
                .max(1e-12);
        }
        let (width, height) = (max_u - min_u, max_v - min_v);
        let (mut grid_u, mut grid_v) = (Vec::new(), Vec::new());
        if surface.kind == SurfaceKind::Nurbs {
            self.nurbs_grid(surface.nurbs.as_deref().expect("a spline"), min_u, max_u, min_v, max_v, &mut grid_u, &mut grid_v);
        } else {
            let (step_u, step_v) = surface.steps(self.chord, min_v, max_v);
            let mut nu = if step_u.is_infinite() { 1 } else { cells(width / step_u) };
            let mut nv = if step_v.is_infinite() { 1 } else { cells(height / step_v) };
            self.limit_cells(&mut nu, &mut nv);
            grid_u.extend((1..nu).map(|i| min_u + width * i as f64 / nu as f64));
            grid_v.extend((1..nv).map(|j| min_v + height * j as f64 / nv as f64));
        }
        // The points of the loops first (the triangulator takes them as the
        // polygon), then the grid points inside.
        let mut xy = Vec::new();
        let mut loop_starts = Vec::with_capacity(loops.len() + 1);
        for l in &loops {
            loop_starts.push(xy.len() / 2);
            for i in 0..l.u.len() {
                xy.push(l.u[i] * scale_u);
                xy.push(l.v[i] * scale_v);
            }
        }
        let boundary_points = xy.len() / 2;
        loop_starts.push(boundary_points);
        let cell_u = if grid_u.is_empty() { width } else { width / (grid_u.len() + 1) as f64 };
        let cell_v = if grid_v.is_empty() { height } else { height / (grid_v.len() + 1) as f64 };
        let margin = 0.3 * (cell_u * scale_u).min(cell_v * scale_v);
        let mut interior = Vec::new();
        for (i, &gu0) in grid_u.iter().enumerate() {
            for (j, &gv0) in grid_v.iter().enumerate() {
                // A grid is full of points on one circle, which the
                // triangulator can only tell apart with exact arithmetic
                // (slow): a nudge of a thousandth of a cell, the same every
                // time, makes every circle test plain.
                let gu = gu0 + cell_u * nudge(i, j, 0x9E37_79B1);
                let gv = gv0 + cell_v * nudge(i, j, 0x85EB_CA6B);
                if inside_with_margin(&loops, gu * scale_u, gv * scale_v, scale_u, scale_v, margin) {
                    interior.push((gu, gv));
                    xy.push(gu * scale_u);
                    xy.push(gv * scale_v);
                }
            }
        }
        let point_count = xy.len() / 2;
        let mut triangles = Vec::new();
        let max_steps = (400 * point_count + 100_000).min(i32::MAX as usize);
        if !self.triangulator.triangulate(&xy, &loop_starts, loops.len(), point_count, max_steps, &mut triangles) {
            // A loop that folds over itself by a sliver (an edge just off its
            // patch): the sliver cut out, once.
            return !untangled && untangle(&mut loops) && self.cut_polygon(face, surface, loops, true);
        }
        // The corners: the points of the loops are the points of the edges
        // themselves.
        let mut vertex: Vec<Option<u32>> = vec![None; point_count];
        let mut owner = Vec::with_capacity(boundary_points);
        for (k, l) in loops.iter().enumerate() {
            owner.extend((0..l.points.len()).map(|i| (k, i)));
        }
        let mut vertex_of = |out: &mut Out, index: usize| -> u32 {
            if let Some(v) = vertex[index] {
                return v;
            }
            let v = if index < boundary_points {
                let (k, i) = owner[index];
                let l = &loops[k];
                out.add_vertex(face, surface, l.points[i], l.u[i], l.v[i])
            } else {
                let (u, v) = interior[index - boundary_points];
                out.add_vertex(face, surface, surface.point(u, v), u, v)
            };
            vertex[index] = Some(v);
            v
        };
        for t in triangles.as_chunks::<3>().0 {
            let a = vertex_of(&mut self.out, t[0]);
            let b = vertex_of(&mut self.out, t[1]);
            let c = vertex_of(&mut self.out, t[2]);
            self.out.add_triangle(a, b, c);
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn nurbs_grid(&mut self, n: &Nurbs, min_u: f64, max_u: f64, min_v: f64, max_v: f64, grid_u: &mut Vec<f64>, grid_v: &mut Vec<f64>) {
        let edges_u = nurbs::span_edges(&n.knots_u, n.degree_u, n.count_u);
        let edges_v = nurbs::span_edges(&n.knots_v, n.degree_v, n.count_v);
        let (steps_u, steps_v) = self.span_steps(n);
        lines(&edges_u, &steps_u, min_u, max_u, grid_u);
        lines(&edges_v, &steps_v, min_v, max_v, grid_v);
        let cells = |u: &Vec<f64>, v: &Vec<f64>| (u.len() as u64 + 1) * (v.len() as u64 + 1);
        let allowed = (MAX_TRIANGLES_PER_FACE / 2) as u64;
        if cells(grid_u, grid_v) > allowed {
            // Every other line, until it fits.
            self.counts.capped = true;
            while cells(grid_u, grid_v) > allowed && (!grid_u.is_empty() || !grid_v.is_empty()) {
                thin(grid_u);
                thin(grid_v);
            }
        }
    }
}

/// The distance from a point to the nearest end of a side not used yet,
/// which side, and whether it is reached at its start.
fn nearest_unused(sides: &[std::rc::Rc<[P3]>], used: &[bool], from: P3) -> (f64, usize, bool) {
    let (mut best, mut which, mut at_start) = (f64::MAX, 0, true);
    for (k, side) in sides.iter().enumerate() {
        if used[k] {
            continue;
        }
        let (to_start, to_end) = (distance(side[0], from), distance(side[side.len() - 1], from));
        if to_start < best {
            best = to_start;
            which = k;
            at_start = true;
        }
        if to_end < best {
            best = to_end;
            which = k;
            at_start = false;
        }
    }
    (best, which, at_start)
}

/// A spline may collapse a whole row of its parameters to one point (the
/// pole of a surface of revolution): a loop point there has no u (or no v)
/// of its own, and the inversion gives any. Like a sphere's pole, the point
/// is two in the parameters: at the value the loop came by and the one it
/// leaves by.
fn expand_collapsed(surface: &Surface, l: &mut Loop) {
    let n = l.points.len();
    if n < 3 {
        return;
    }
    // 0: an ordinary point; 1: no u of its own; 2: no v of its own.
    let kind: Vec<u8> = (0..n).map(|i| {
        let (_, du, dv) = surface.evaluate(l.u[i], l.v[i]);
        let (lu, lv) = (du.length(), dv.length());
        if lu <= 1e-9 * lv { 1 } else if lv <= 1e-9 * lu { 2 } else { 0 }
    }).collect();
    if kind.iter().all(|&k| k == 0) {
        return;
    }
    let mut out = Loop { winding_u: l.winding_u, winding_v: l.winding_v, degenerate: l.degenerate, ..Default::default() };
    for i in 0..n {
        let (before, after) = ((i + n - 1) % n, (i + 1) % n);
        if kind[i] == 0 || (kind[before] == kind[i] && kind[after] == kind[i]) {
            out.append(l.points[i], l.u[i], l.v[i]);
            continue;
        }
        let no_u = kind[i] == 1;
        out.append(l.points[i], if no_u { l.u[before] } else { l.u[i] }, if no_u { l.v[i] } else { l.v[before] });
        out.append(l.points[i], if no_u { l.u[after] } else { l.u[i] }, if no_u { l.v[i] } else { l.v[after] });
    }
    *l = out;
}

/// Follows a side from its first point (at `u`, `v`) to its last, in the
/// parameters, a step at a time (or from its last to its first).
fn walk(surface: &Surface, side: &[P3], forward: bool, mut u: f64, mut v: f64) -> (f64, f64) {
    for i in 1..side.len() {
        let p = if forward { side[i] } else { side[side.len() - 1 - i] };
        if let Some((nu, nv)) = surface.invert(p, u, v, f64::INFINITY) {
            u = nu;
            v = nv;
        }
    }
    (u, v)
}

/// Cuts out the slivers of the loops that cross themselves; false when
/// there is none, or one is too big to be a sliver.
fn untangle(loops: &mut [Loop]) -> bool {
    let mut changed = false;
    for l in loops.iter_mut() {
        if l.degenerate || !repair::has_crossing(&l.u, &l.v) {
            continue;
        }
        if !repair::untangle(&mut l.u, &mut l.v, &mut l.points, 0.10) {
            return false;
        }
        changed = true;
    }
    changed
}

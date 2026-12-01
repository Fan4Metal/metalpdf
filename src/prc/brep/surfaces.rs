//! The surfaces of a body's faces, after Caly.Rendering.Scene3D's
//! `PrcSurfaces` and `PrcNativeSurface` (MIT).
//!
//! The format stores no parameterisation for compressed faces (draft
//! 7.9.20.5.1): one is chosen here. The analytic kinds sit in a frame (an
//! origin and three perpendicular unit axes; the Z axis of a cylinder may
//! lean over: the surface an iso cylinder face names is a circle swept
//! along a line, and the line need not be square to the circle's plane):
//! - plane — `O + u X + v Y`;
//! - cylinder, radius r — `O + r (cos u X + sin u Y) + v Z`;
//! - cone, apex O, `tan` of the half angle t — `O + v Z + v t (cos u X +
//!   sin u Y)`;
//! - sphere, radius r — `O + r (cos v (cos u X + sin u Y) + sin v Z)`;
//! - torus, radii R and r — `O + (R + r cos v) (cos u X + sin u Y) + r
//!   sin v Z`.
//!
//! The normal is the natural one (`∂u × ∂v`); the face's own orientation
//! turns it round.

use std::borrow::Cow;
use std::f64::consts::PI;

use super::curves::{Arc, Described, describe};
use super::edges::EdgeSampler;
use super::math::{Frame, P3, p3};
use super::nurbs;
use super::tolerance::MAX_TURN_RADIANS;
use super::{Cut, Face, FaceKind, GenericKind, Nurbs, TopoBrepDataCompress};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceKind {
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
    Nurbs,
}

#[derive(Clone, Debug)]
pub struct Surface<'a> {
    pub kind: SurfaceKind,
    pub frame: Frame,
    /// The radius (the major radius of a torus, the tangent of a cone's
    /// half angle).
    pub r1: f64,
    /// The minor radius of a torus.
    pub r2: f64,
    pub nurbs: Option<Cow<'a, Nurbs>>,
}

impl<'a> Surface<'a> {
    pub fn analytic(kind: SurfaceKind, frame: Frame, r1: f64, r2: f64) -> Surface<'a> {
        Surface { kind, frame, r1, r2, nurbs: None }
    }

    pub fn spline(n: Cow<'a, Nurbs>) -> Surface<'a> {
        Surface { kind: SurfaceKind::Nurbs, frame: Frame::IDENTITY, r1: 0.0, r2: 0.0, nurbs: Some(n) }
    }

    fn n(&self) -> &Nurbs {
        self.nurbs.as_deref().expect("a spline surface has its spline")
    }

    /// Whether the surface comes back on itself when `u` grows by
    /// `period_u`.
    pub fn periodic_u(&self) -> bool {
        matches!(self.kind, SurfaceKind::Cylinder | SurfaceKind::Cone | SurfaceKind::Sphere | SurfaceKind::Torus) || (self.kind == SurfaceKind::Nurbs && self.n().closed_u)
    }

    /// Whether it does the same in `v` (a torus).
    pub fn periodic_v(&self) -> bool {
        self.kind == SurfaceKind::Torus || (self.kind == SurfaceKind::Nurbs && self.n().closed_v)
    }

    pub fn period_u(&self) -> f64 {
        if self.kind == SurfaceKind::Nurbs { nurbs::max_u(self.n()) - nurbs::min_u(self.n()) } else { 2.0 * PI }
    }

    pub fn period_v(&self) -> f64 {
        if self.kind == SurfaceKind::Nurbs { nurbs::max_v(self.n()) - nurbs::min_v(self.n()) } else { 2.0 * PI }
    }

    /// The point at a parameter and the derivatives in `u` and `v`.
    pub fn evaluate(&self, u: f64, v: f64) -> (P3, P3, P3) {
        let Frame { origin: o, x, y, z } = self.frame;
        let (s, c) = u.sin_cos();
        let radial = x * c + y * s;
        let tangent = y * c - x * s;
        let r1 = self.r1;
        match self.kind {
            SurfaceKind::Plane => (o + x * u + y * v, x, y),
            SurfaceKind::Cylinder => (o + radial * r1 + z * v, tangent * r1, z),
            SurfaceKind::Cone => (o + z * v + radial * (v * r1), tangent * (v * r1), z + radial * r1),
            SurfaceKind::Sphere => {
                let (sv, cv) = v.sin_cos();
                (o + (radial * cv + z * sv) * r1, tangent * (r1 * cv), (radial * -sv + z * cv) * r1)
            }
            SurfaceKind::Torus => {
                let (sv, cv) = v.sin_cos();
                let rho = r1 + self.r2 * cv;
                (o + radial * rho + z * (self.r2 * sv), tangent * rho, (radial * -sv + z * cv) * self.r2)
            }
            SurfaceKind::Nurbs => nurbs::evaluate(self.n(), u, v),
        }
    }

    pub fn point(&self, u: f64, v: f64) -> P3 {
        self.evaluate(u, v).0
    }

    /// The unit normal at a parameter.
    pub fn normal(&self, u: f64, v: f64) -> P3 {
        if self.kind == SurfaceKind::Nurbs {
            return self.nurbs_normal(u, v);
        }
        let Frame { x, y, z, .. } = self.frame;
        let (s, c) = u.sin_cos();
        let radial = x * c + y * s;
        let n = match self.kind {
            SurfaceKind::Plane => z,
            SurfaceKind::Cylinder => (y * c - x * s).cross(z),
            // ∂u × ∂v: away from the axis on either nappe.
            SurfaceKind::Cone => (radial - z * self.r1) * if v < 0.0 { -1.0 } else { 1.0 },
            SurfaceKind::Sphere | SurfaceKind::Torus => radial * v.cos() + z * v.sin(),
            SurfaceKind::Nurbs => z,
        };
        let length = n.length();
        if length > 0.0 { n / length } else { z }
    }

    /// The normal of a spline: the product of its derivatives, or, where
    /// they vanish (a pole), that a little way off.
    fn nurbs_normal(&self, u: f64, v: f64) -> P3 {
        let n = self.n();
        let (_, du, dv) = nurbs::evaluate(n, u, v);
        let normal = du.cross(dv);
        let length = normal.length();
        if length > 1e-14 * (1.0 + du.length() * dv.length()) {
            return normal / length;
        }
        let eu = (nurbs::max_u(n) - nurbs::min_u(n)) * 1e-4;
        let ev = (nurbs::max_v(n) - nurbs::min_v(n)) * 1e-4;
        let (_, du, dv) = nurbs::evaluate(n, u + eu, v + ev);
        let normal = du.cross(dv);
        let length = normal.length();
        if length > 0.0 { normal / length } else { P3::Z }
    }

    /// The parameters of the point of the surface nearest to a point (exact
    /// for a point on it): angles are taken as near as possible to the
    /// hints, so that a curve followed point by point does not jump a whole
    /// turn. A spline's nearest point may be further than `max_distance`
    /// from the point, which is then refused.
    pub fn invert(&self, p: P3, hint_u: f64, hint_v: f64, max_distance: f64) -> Option<(f64, f64)> {
        if self.kind == SurfaceKind::Nurbs {
            return nurbs::invert(self.n(), p, hint_u, hint_v, max_distance);
        }
        let f = &self.frame;
        let d = p - f.origin;
        let (qx, qy, qz) = (d.dot(f.x), d.dot(f.y), d.dot(f.z));
        match self.kind {
            SurfaceKind::Plane => Some((qx, qy)),
            SurfaceKind::Cylinder => {
                // The frame's Z may lean over the plane of X and Y: take the
                // part along it out first.
                let plane = f.x.cross(f.y);
                let lean = f.z.dot(plane);
                if !(lean.abs() > 1e-12) {
                    return None;
                }
                let v = d.dot(plane) / lean;
                let across = d - f.z * v;
                let (qx, qy) = (across.dot(f.x), across.dot(f.y));
                Some((near(qy.atan2(qx), hint_u, qx, qy), v))
            }
            SurfaceKind::Cone => {
                // Below the apex the radius v · tan is negative: the point's
                // angle is the other side of the axis.
                let v = qz;
                let u = if v * self.r1 < 0.0 { near((-qy).atan2(-qx), hint_u, qx, qy) } else { near(qy.atan2(qx), hint_u, qx, qy) };
                Some((u, v))
            }
            SurfaceKind::Sphere => {
                let rho = (qx * qx + qy * qy).sqrt();
                let (u, v) = (near(qy.atan2(qx), hint_u, qx, qy), qz.atan2(rho));
                (!(u + v).is_nan()).then_some((u, v))
            }
            SurfaceKind::Torus => {
                let rho = (qx * qx + qy * qy).sqrt();
                let u = near(qy.atan2(qx), hint_u, qx, qy);
                let v = qz.atan2(rho - self.r1);
                let v = hint_v + wrap_to_pi(v - hint_v);
                (!(u + v).is_nan()).then_some((u, v))
            }
            SurfaceKind::Nurbs => None,
        }
    }

    /// The largest steps in `u` and `v` that keep chords within `chord` of
    /// the surface and normals within the angle cap; infinite along a
    /// direction in which the surface is straight. `v_min` and `v_max` are
    /// the extent in `v` that will be cut (it sizes a cone's circles).
    pub fn steps(&self, chord: f64, v_min: f64, v_max: f64) -> (f64, f64) {
        match self.kind {
            SurfaceKind::Cylinder => (angular_step(chord, self.r1), f64::INFINITY),
            SurfaceKind::Cone => (angular_step(chord, v_min.abs().max(v_max.abs()) * self.r1), f64::INFINITY),
            SurfaceKind::Sphere => {
                let step = angular_step(chord, self.r1);
                (step, step)
            }
            SurfaceKind::Torus => (angular_step(chord, self.r1 + self.r2), angular_step(chord, self.r2)),
            _ => (f64::INFINITY, f64::INFINITY),
        }
    }
}

/// The angle `angle` turned by whole turns to be nearest the hint; the hint
/// itself on the axis, where no angle is defined.
fn near(angle: f64, hint: f64, x: f64, y: f64) -> f64 {
    if x == 0.0 && y == 0.0 {
        return hint;
    }
    hint + wrap_to_pi(angle - hint)
}

fn wrap_to_pi(angle: f64) -> f64 {
    let mut a = angle % (2.0 * PI);
    if a > PI {
        a -= 2.0 * PI;
    } else if a < -PI {
        a += 2.0 * PI;
    }
    a
}

/// The angle whose chord on a circle of the radius is within the tolerance
/// of it, at most the cap.
pub fn angular_step(chord: f64, radius: f64) -> f64 {
    if !(radius > 0.0) || chord >= radius {
        return MAX_TURN_RADIANS;
    }
    (2.0 * (1.0 - chord / radius).acos()).min(MAX_TURN_RADIANS)
}

/// The unit axes of a frame whose third axis is `z`, the first as near to
/// `x_hint` as is perpendicular to it.
pub fn frame_at(origin: P3, z: P3, x_hint: P3) -> Frame {
    let zu = z / z.length();
    let mut x = x_hint - zu * x_hint.dot(zu);
    let mut length = x.length();
    if !(length > 1e-12) {
        // Any perpendicular: the axis of smallest component crossed with z.
        let other = if zu.x.abs() < 0.6 { P3::X } else { P3::Y };
        x = other - zu * other.dot(zu);
        length = x.length();
    }
    let x = x / length;
    Frame { origin, x, y: zu.cross(x), z: zu }
}

/// The surface of a face, rebuilt from what the face stores and the curves
/// that bound it (draft 7.9.20.5). None when what it stores and the curves
/// around it do not make the surface it names (a cylinder whose curves are
/// two lines), or of a kind that is not read.
pub fn build<'a>(brep: &'a TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler) -> Cut<Option<Surface<'a>>> {
    let data = brep.surface_data.get(face.surface_data_start..face.surface_data_start + face.surface_data_count).unwrap_or(&[]);
    Ok(match face.kind {
        FaceKind::IsoPlane | FaceKind::AnaPlane if data.len() >= 3 => plane(brep, face, edges, data)?,
        FaceKind::IsoCylinder => iso_cylinder(brep, face, edges)?,
        FaceKind::IsoCone => iso_cone(brep, face, edges)?,
        FaceKind::IsoSphere => iso_sphere(brep, face, edges)?,
        FaceKind::IsoTorus if !data.is_empty() => iso_torus(brep, face, edges, data)?,
        FaceKind::AnaCylinder if data.len() >= 6 => ana_cylinder(brep, face, edges, data)?,
        FaceKind::AnaSphere if data.len() >= 3 => ana_sphere(brep, face, edges, data)?,
        FaceKind::AnaTorus if data.len() >= 9 => ana_torus(data),
        FaceKind::AnaCone if data.len() >= 6 => ana_cone(brep, face, edges, data)?,
        FaceKind::AnaGenericFace => generic(brep, face),
        FaceKind::IsoNurbs | FaceKind::AnaNurbs => usize::try_from(face.surface).ok().and_then(|i| brep.nurbs.get(i)).filter(|n| nurbs::is_valid(n)).map(|n| Surface::spline(Cow::Borrowed(n))),
        _ => None,
    })
}

fn point(data: &[f64], at: usize) -> P3 {
    p3(data[at], data[at + 1], data[at + 2])
}

/// The points of the loops of a face: the vertices its curves start and end
/// at, and the first and last samples of the deduced ones.
fn loop_points(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler) -> Cut<Vec<P3>> {
    let mut points = Vec::new();
    // Every loop's: the first of a cone's may be the apex alone (a vertex
    // loop) and say nothing of the radius.
    for l in 0..face.loop_count {
        let Some(lp) = brep.loops.get(face.first_loop + l) else { continue };
        for &id in brep.coedges.get(lp.first_coedge..lp.first_coedge + lp.coedge_count).unwrap_or(&[]) {
            let curve = edges.curve(id)?;
            if curve.start >= 0 && curve.end >= 0 {
                points.push(brep.vertices[curve.start as usize]);
                points.push(brep.vertices[curve.end as usize]);
            } else if edges.is_resolved(id) {
                let s = edges.samples(id)?;
                points.push(s[0]);
                points.push(s[s.len() - 1]);
            }
        }
    }
    Ok(points)
}

/// What the first two sides of a face's first loop are.
fn sides(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler) -> Cut<Option<(Described, Described)>> {
    if face.loop_count == 0 {
        return Ok(None);
    }
    let Some(lp) = brep.loops.get(face.first_loop) else { return Ok(None) };
    if lp.coedge_count < 2 {
        return Ok(None);
    }
    let first = brep.coedges[lp.first_coedge];
    let second = brep.coedges[lp.first_coedge + 1];
    let (Some(a), Some(b)) = (describe(brep, edges, first)?, describe(brep, edges, second)?) else { return Ok(None) };
    Ok(Some((a, b)))
}

// ---- planes

fn plane<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler, data: &[f64]) -> Cut<Option<Surface<'a>>> {
    let mut nz = (1.0 - data[0] * data[0] - data[1] * data[1]).max(0.0).sqrt();
    if data[2] == 0.0 {
        nz = -nz;
    }
    // The plane passes through the first vertex of the loop (draft
    // 7.9.20.5.3).
    let points = loop_points(brep, face, edges)?;
    let Some(&first) = points.first() else { return Ok(None) };
    Ok(Some(Surface::analytic(SurfaceKind::Plane, frame_at(first, p3(data[0], data[1], nz), P3::X), 0.0, 0.0)))
}

// ---- iso faces: the surface follows from the first two curves

fn line_and_arc(a: &Described, b: &Described) -> Option<(Described, Arc)> {
    if a.is_line && !b.is_line {
        return Some((*a, b.arc));
    }
    if b.is_line && !a.is_line {
        return Some((*b, a.arc));
    }
    None
}

fn iso_cylinder<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler) -> Cut<Option<Surface<'a>>> {
    let Some((a, b)) = sides(brep, face, edges)? else { return Ok(None) };
    let Some((line, arc)) = line_and_arc(&a, &b) else { return Ok(None) };
    let radius = (arc.start_radius + arc.end_radius) / 2.0;
    // The circle swept along the line: the cylinder is oblique when the
    // line is not square to the circle's plane.
    let direction = line.end - line.start;
    let length = direction.length();
    if !(length > 0.0) {
        return Ok(None);
    }
    let direction = direction / length;
    let normal = arc.normal();
    if !(direction.dot(normal).abs() > 1e-6) {
        return Ok(None);
    }
    let z = if direction.dot(normal) > 0.0 { direction } else { -direction };
    Ok(Some(Surface::analytic(SurfaceKind::Cylinder, Frame { origin: arc.centre, x: arc.u, y: arc.v, z }, radius, 0.0)))
}

fn iso_cone<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler) -> Cut<Option<Surface<'a>>> {
    let Some((a, b)) = sides(brep, face, edges)? else { return Ok(None) };
    let Some((line, arc)) = line_and_arc(&a, &b) else { return Ok(None) };
    // The apex is where the generator meets the axis (the line through the
    // circle's centre, perpendicular to its plane).
    let n = arc.normal();
    let (d, w) = (line.end - line.start, line.start - arc.centre);
    let (dd, dn, ddw, nw) = (d.dot(d), d.dot(n), d.dot(w), n.dot(w));
    let denominator = dd - dn * dn;
    if !(denominator.abs() > 1e-12 * dd) {
        return Ok(None);
    }
    let s = (dn * nw - ddw) / denominator;
    let t = (dd * nw - dn * ddw) / denominator;
    let (on_line, on_axis) = (line.start + d * s, arc.centre + n * t);
    let apex = (on_line + on_axis) / 2.0;
    let reach = dd.sqrt() + arc.start_radius;
    if (on_line - on_axis).length() > 1e-3 * reach {
        return Ok(None);
    }
    let height = (arc.centre - apex).dot(n);
    if !(height.abs() > 1e-12 * reach) {
        return Ok(None);
    }
    let z = if height > 0.0 { n } else { -n };
    let tan = ((arc.start_radius + arc.end_radius) / 2.0) / height.abs();
    Ok(Some(Surface::analytic(SurfaceKind::Cone, frame_at(apex, z, arc.u), tan, 0.0)))
}

fn iso_sphere<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler) -> Cut<Option<Surface<'a>>> {
    let Some((a, b)) = sides(brep, face, edges)? else { return Ok(None) };
    if a.is_line || b.is_line {
        return Ok(None);
    }
    // Two circles of the sphere: a meridian (its plane holds the polar axis)
    // and a parallel (perpendicular to it). The line through a circle's
    // centre and perpendicular to its plane meets the other's: that is the
    // centre of the sphere.
    let (n1, n2) = (a.arc.normal(), b.arc.normal());
    let w = a.arc.centre - b.arc.centre;
    let (b12, d1, d2) = (n1.dot(n2), n1.dot(w), n2.dot(w));
    let denominator = 1.0 - b12 * b12;
    let centre = if denominator.abs() > 1e-9 {
        let s = (b12 * d2 - d1) / denominator;
        let t = (d2 - b12 * d1) / denominator;
        ((a.arc.centre + n1 * s) + (b.arc.centre + n2 * t)) / 2.0
    } else if w.length() < 1e-9 * a.arc.start_radius.max(1e-12) {
        a.arc.centre
    } else {
        return Ok(None);
    };
    let radius = (a.start - centre).length();
    if !(radius > 0.0) {
        return Ok(None);
    }
    // The polar axis is the normal of the parallel, the smaller circle.
    let first_smaller = a.arc.start_radius <= b.arc.start_radius;
    let axis = if first_smaller { n1 } else { n2 };
    let x_hint = if first_smaller { a.arc.u } else { b.arc.u };
    Ok(Some(Surface::analytic(SurfaceKind::Sphere, frame_at(centre, axis, x_hint), radius, 0.0)))
}

fn iso_torus<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler, data: &[f64]) -> Cut<Option<Surface<'a>>> {
    let Some((a, b)) = sides(brep, face, edges)? else { return Ok(None) };
    if a.is_line || b.is_line {
        return Ok(None);
    }
    // The first circle is the one about the torus's axis (a parallel) when
    // the face says so, the other is a meridian. A parallel is not the core
    // circle of the tube: it is wherever the face meets the surface next to
    // it. The axis is its centre and its normal; the tube's radius is the
    // meridian's; the core circle's radius is how far the meridian's centre
    // is from the axis.
    let (parallel, meridian) = if data[0] != 0.0 { (a, b) } else { (b, a) };
    let axis = parallel.arc.normal();
    let to_core = meridian.arc.centre - parallel.arc.centre;
    let along = to_core.dot(axis);
    let radial = to_core - axis * along;
    let (r_major, r_minor) = (radial.length(), (meridian.arc.start_radius + meridian.arc.end_radius) / 2.0);
    let x_hint = if r_major > 1e-12 { radial / r_major } else { parallel.arc.u };
    Ok(Some(Surface::analytic(SurfaceKind::Torus, frame_at(parallel.arc.centre + axis * along, axis, x_hint), r_major, r_minor)))
}

// ---- ana faces: the surface is stored, the radius comes from the loop's vertices

fn ana_cylinder<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler, data: &[f64]) -> Cut<Option<Surface<'a>>> {
    let (at, direction) = (point(data, 0), point(data, 3));
    let length = direction.length();
    let points = loop_points(brep, face, edges)?;
    if !(length > 0.0) || points.is_empty() {
        return Ok(None);
    }
    let axis = direction / length;
    let sum: f64 = points.iter().map(|&p| {
        let d = p - at;
        (d - axis * d.dot(axis)).length()
    }).sum();
    let radius = sum / points.len() as f64;
    if !(radius > 0.0) {
        return Ok(None);
    }
    Ok(Some(Surface::analytic(SurfaceKind::Cylinder, frame_at(at, axis, points[0] - at), radius, 0.0)))
}

fn ana_sphere<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler, data: &[f64]) -> Cut<Option<Surface<'a>>> {
    let centre = point(data, 0);
    let points = loop_points(brep, face, edges)?;
    let Some(&first) = points.first() else { return Ok(None) };
    let radius = (first - centre).length();
    if !(radius > 0.0) {
        return Ok(None);
    }
    Ok(Some(Surface::analytic(SurfaceKind::Sphere, frame_at(centre, P3::Z, P3::X), radius, 0.0)))
}

fn ana_torus<'a>(data: &[f64]) -> Option<Surface<'a>> {
    let (centre, x_axis, y_axis) = (point(data, 0), point(data, 3), point(data, 6));
    let (major, minor) = (x_axis.length(), y_axis.length());
    let z = x_axis.cross(y_axis);
    if !(major > 0.0) || !(minor > 0.0) || !(z.length_squared() > 1e-24) {
        return None;
    }
    Some(Surface::analytic(SurfaceKind::Torus, frame_at(centre, z, x_axis), major, minor))
}

fn ana_cone<'a>(brep: &TopoBrepDataCompress, face: &Face, edges: &mut EdgeSampler, data: &[f64]) -> Cut<Option<Surface<'a>>> {
    let (axis_point, apex) = (point(data, 0), point(data, 3));
    let direction = axis_point - apex;
    let length = direction.length();
    let points = loop_points(brep, face, edges)?;
    if !(length > 0.0) || points.is_empty() {
        return Ok(None);
    }
    // The half angle is that of the loop vertex that is furthest from the
    // axis.
    let mut axis = direction / length;
    let (mut best, mut height, mut furthest) = (-1.0, 0.0, P3::ZERO);
    for &p in &points {
        let d = p - apex;
        let along = d.dot(axis);
        let away = (d.length_squared() - along * along).max(0.0).sqrt();
        if away > best {
            best = away;
            height = along;
            furthest = p;
        }
    }
    if !(best > 0.0) || !(f64::abs(height) > 1e-12 * f64::max(best, 1e-12)) {
        return Ok(None);
    }
    if height < 0.0 {
        axis = -axis;
    }
    Ok(Some(Surface::analytic(SurfaceKind::Cone, frame_at(apex, axis, furthest - apex), best / f64::abs(height), 0.0)))
}

fn generic<'a>(brep: &TopoBrepDataCompress, face: &Face) -> Option<Surface<'a>> {
    let g = usize::try_from(face.surface).ok().and_then(|i| brep.generic_surfaces.get(i))?;
    let scale = g.frame.x.length();
    let frame = frame_at(g.frame.origin, g.frame.z, g.frame.x);
    match g.kind {
        GenericKind::Plane => Some(Surface::analytic(SurfaceKind::Plane, frame, 0.0, 0.0)),
        GenericKind::Cylinder => (g.radius > 0.0).then(|| Surface::analytic(SurfaceKind::Cylinder, frame, g.radius * scale, 0.0)),
        GenericKind::Sphere => (g.radius > 0.0).then(|| Surface::analytic(SurfaceKind::Sphere, frame, g.radius * scale, 0.0)),
        GenericKind::Torus => (g.radius > 0.0 && g.radius2 > 0.0).then(|| Surface::analytic(SurfaceKind::Torus, frame, g.radius * scale, g.radius2 * scale)),
        GenericKind::Cone => {
            // The radius at the frame's origin is the stored one and grows
            // with z at the tangent of the semi-angle: the apex is where it is
            // nothing.
            let tan = g.radius2.tan();
            if !(tan.abs() > 1e-12) {
                return (g.radius > 0.0).then(|| Surface::analytic(SurfaceKind::Cylinder, frame, g.radius * scale, 0.0));
            }
            let apex = frame.origin - frame.z * (g.radius * scale / tan);
            let cone_frame = if tan > 0.0 { Frame { origin: apex, ..frame } } else { Frame { origin: apex, x: frame.x, y: -frame.y, z: -frame.z } };
            Some(Surface::analytic(SurfaceKind::Cone, cone_frame, tan.abs(), 0.0))
        }
        GenericKind::Unsupported => None,
    }
}

/// A surface of an uncompressed body with the parameterisation the format
/// gives it (draft 7.11): the stored parameters turned into the surface's
/// own by its UVParameterization (`coeff_a · p + coeff_b`, u and v swapped
/// when it says so), then the canonical surface placed by its
/// transformation. Only for the 2D curves of coedges: faces are cut on
/// `Surface`.
#[derive(Clone, Debug, PartialEq)]
pub struct NativeSurface {
    pub kind: SurfaceKind,
    pub frame: Frame,
    pub r1: f64,
    pub r2: f64,
    pub ua: f64,
    pub ub: f64,
    pub va: f64,
    pub vb: f64,
    pub swap: bool,
    pub nurbs: Option<Box<Nurbs>>,
}

impl NativeSurface {
    /// The point at stored parameters (u, v).
    pub fn at(&self, u: f64, v: f64) -> P3 {
        if let Some(n) = &self.nurbs {
            return nurbs::point(n, u, v);
        }
        let (iu, iv) = if self.swap { (self.va * v + self.vb, self.ua * u + self.ub) } else { (self.ua * u + self.ub, self.va * v + self.vb) };
        let ring = |angle: f64, radius: f64, z: f64| p3(radius * angle.cos(), radius * angle.sin(), z);
        let local = match self.kind {
            SurfaceKind::Plane => p3(iu, iv, 0.0),
            SurfaceKind::Cylinder => p3(self.r1 * iu.cos(), self.r1 * iu.sin(), iv),
            SurfaceKind::Cone => ring(iu, self.r1 + iv * self.r2, iv),
            SurfaceKind::Sphere => p3(self.r1 * iv.cos() * iu.cos(), self.r1 * iv.cos() * iu.sin(), self.r1 * iv.sin()),
            _ => ring(iu, self.r1 + self.r2 * iv.cos(), self.r2 * iv.sin()),
        };
        self.frame.transform(local)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analytic_surfaces_invert_their_points() {
        let frame = frame_at(p3(1.0, 2.0, 3.0), p3(0.0, 0.3, 1.0), P3::X);
        for (kind, r1, r2) in [(SurfaceKind::Plane, 0.0, 0.0), (SurfaceKind::Cylinder, 2.0, 0.0), (SurfaceKind::Cone, 0.5, 0.0), (SurfaceKind::Sphere, 3.0, 0.0), (SurfaceKind::Torus, 5.0, 1.0)] {
            let s = Surface::analytic(kind, frame, r1, r2);
            let (u, v) = (0.7, if kind == SurfaceKind::Sphere { 0.4 } else { 1.3 });
            let p = s.point(u, v);
            let (iu, iv) = s.invert(p, 0.5, 1.0, f64::INFINITY).unwrap();
            assert!((s.point(iu, iv) - p).length() < 1e-9, "{kind:?}");
            // The normal is square to both derivatives.
            let (_, du, dv) = s.evaluate(u, v);
            let n = s.normal(u, v);
            assert!(n.dot(du).abs() < 1e-9 && n.dot(dv).abs() < 1e-9 && (n.length() - 1.0).abs() < 1e-12, "{kind:?}");
        }
    }
}

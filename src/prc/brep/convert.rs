//! An uncompressed body (`PRC_TYPE_TOPO_BrepData`, draft 7.9.18) as the
//! body model the compressed reader gives (`TopoBrepDataCompress`), so that
//! the same tessellator cuts it: its vertices, its edges as curves, its
//! faces as ana faces on the surfaces they name (the analytic kinds as
//! generic surfaces, NURBS as spline surfaces, any other kind
//! unsupported), its loops as runs of those curves.
//!
//! An entity is stored where it is first used and named by its number
//! after that (draft 7.4.7.2). The numbers, as Caly read them off its
//! corpus: topology from 1, in file order with an entity before what it
//! holds, counted across the bodies of a topological context, null
//! pointers not counted; surfaces likewise, on a count of their own.
//! `index` makes those tables once a context.
//!
//! A port of Caly.Rendering.Scene3D's `PrcBrepDataConverter`,
//! `PrcNativeSurface` and `PrcCurveOnSurface` (MIT).

use std::collections::{HashMap, HashSet};

use super::compressed::to_generic;
use super::curves::ParamCurve;
use super::math::{Frame, P3, p3};
use super::nurbs::NurbsCurve;
use super::surfaces::{NativeSurface, SurfaceKind};
use super::{Curve, CurveKind, Face, FaceKind, GenericKind, GenericSurface, Loop, Nurbs, TopoBrepDataCompress};
use crate::prc::generated::{Crv, CrvNurbs, Domain, Entity, Interval, Parameterization, PtrSurface, PtrTopology, Surf, SurfNurbs, Topo, TopoBrepData, TopoConnex, TopoContext, TopoFace, Transformation3DWithBit, UVParameterization};
use crate::prc::types::PRC_TYPE_ROOT;

/// How deep the topology of a body may be nested (connex, shell, face,
/// loop, coedge, edge, vertex: seven).
const MAX_DEPTH: usize = 16;

/// Most coedges of one body: a file can name stored loops again and again
/// for a few bytes each.
const MAX_COEDGES: usize = 1 << 24;

/// Points along each side of a face's domain: enough for a quarter turn of
/// a cylinder to be within a hundredth of its radius.
const DOMAIN_SIDE_SAMPLES: usize = 48;

/// The entities of a topological context by the numbers the file names
/// them by.
#[derive(Default)]
pub struct Tables<'a> {
    topology: Vec<&'a Topo>,
    surfaces: Vec<&'a Surf>,
}

/// Numbers every entity of a context's uncompressed bodies, in the order
/// the file stores them.
pub fn index(context: &TopoContext) -> Result<Tables<'_>, String> {
    let mut tables = Tables::default();
    for body in &context.bodies {
        if let Some(Entity::TopoBrepData(data)) = &body.id {
            for connex in &data.connex {
                walk(&mut tables, connex, 0)?;
            }
        }
    }
    Ok(tables)
}

fn walk<'a>(tables: &mut Tables<'a>, pointer: &'a PtrTopology, depth: usize) -> Result<(), String> {
    let Some(topo) = pointer.topo.as_deref().filter(|_| !pointer.is_stored) else { return Ok(()) };
    if depth > MAX_DEPTH {
        return Err("the topology of a PRC body is nested deeper than it can be".into());
    }
    if topo.id_type != PRC_TYPE_ROOT {
        tables.topology.push(topo);
    }
    match &topo.id {
        Some(Entity::TopoConnex(c)) => {
            for shell in &c.shells {
                walk(tables, shell, depth + 1)?;
            }
        }
        Some(Entity::TopoShell(s)) => {
            for face in &s.faces {
                walk(tables, &face.face, depth + 1)?;
            }
        }
        Some(Entity::TopoFace(f)) => {
            number(tables, &f.surface_geometry);
            for l in &f.loops {
                walk(tables, l, depth + 1)?;
            }
        }
        Some(Entity::TopoLoop(l)) => {
            for c in &l.coedge {
                walk(tables, &c.next_coedge, depth + 1)?;
            }
        }
        Some(Entity::TopoCoEdge(c)) => walk(tables, &c.ptr_topology, depth + 1)?,
        Some(Entity::TopoEdge(e)) => {
            // The edge's curve comes before its vertices in the file; an
            // intersection curve holds two surfaces of its own.
            if !e.wire_edge.ptr_curve.is_referenced
                && let Some(Entity::CrvIntersection(i)) = e.wire_edge.ptr_curve.curve.as_deref().and_then(|c| c.id.as_ref())
            {
                number(tables, &i.surface_1);
                number(tables, &i.surface_2);
            }
            walk(tables, &e.start_vertex, depth + 1)?;
            walk(tables, &e.end_vertex, depth + 1)?;
        }
        _ => {}
    }
    Ok(())
}

fn number<'a>(tables: &mut Tables<'a>, pointer: &'a PtrSurface) {
    if !pointer.is_referenced
        && let Some(surface) = pointer.surface.as_deref()
        && surface.id_type != PRC_TYPE_ROOT
    {
        tables.surfaces.push(surface);
    }
}

/// The body model of one uncompressed body; an error (why) when a
/// reference does not name what it must: the body fails alone.
pub fn convert<'a>(data: &'a TopoBrepData, tables: &Tables<'a>, tolerance: f64) -> Result<TopoBrepDataCompress, String> {
    let mut work = Work::new(tables);
    for pointer in &data.connex {
        match work.resolve(pointer)? {
            Some(Entity::TopoConnex(c)) => work.connex(c)?,
            _ => return Err("a body's connex is not a connex".into()),
        }
    }
    Ok(work.build(if tolerance.is_finite() && tolerance > 0.0 { tolerance } else { 0.0 }))
}

/// An entity's identity: where it is (the file holds it as long as the
/// conversion runs).
fn identity<T>(x: &T) -> usize {
    std::ptr::from_ref(x) as usize
}

/// What a stored curve is over an interval: its kind for the body model,
/// its ends, its numbers, and for a composite curve its members.
struct Geometry<'a> {
    kind: CurveKind,
    start: Option<P3>,
    end: Option<P3>,
    data: Vec<f64>,
    members: Vec<Option<&'a Crv>>,
}

impl Geometry<'_> {
    fn none() -> Self {
        Geometry { kind: CurveKind::Implicit, start: None, end: None, data: Vec::new(), members: Vec::new() }
    }

    fn of(kind: CurveKind, start: P3, end: P3, data: Vec<f64>) -> Self {
        Geometry { kind, start: Some(start), end: Some(end), data, members: Vec::new() }
    }
}

struct Work<'a, 't> {
    tables: &'t Tables<'a>,
    vertices: Vec<P3>,
    curves: Vec<Curve>,
    curve_data: Vec<f64>,
    members: Vec<i32>,
    coedges: Vec<i32>,
    reversed: Vec<bool>,
    loops: Vec<Loop>,
    faces: Vec<Face>,
    generic: Vec<GenericSurface>,
    nurbs: Vec<Nurbs>,
    curve_nurbs: Vec<ParamCurve>,
    vertex_of: HashMap<usize, i32>,
    curve_of: HashMap<usize, i32>,
    surface_of: HashMap<usize, (FaceKind, i32)>,
    faces_seen: HashSet<usize>,
    shell: usize,
}

impl<'a, 't> Work<'a, 't> {
    fn new(tables: &'t Tables<'a>) -> Self {
        Work {
            tables,
            vertices: Vec::new(),
            curves: Vec::new(),
            curve_data: Vec::new(),
            members: Vec::new(),
            coedges: Vec::new(),
            reversed: Vec::new(),
            loops: Vec::new(),
            faces: Vec::new(),
            generic: Vec::new(),
            nurbs: Vec::new(),
            curve_nurbs: Vec::new(),
            vertex_of: HashMap::new(),
            curve_of: HashMap::new(),
            surface_of: HashMap::new(),
            faces_seen: HashSet::new(),
            shell: 0,
        }
    }

    fn build(self, tolerance: f64) -> TopoBrepDataCompress {
        TopoBrepDataCompress {
            tolerance,
            vertices: self.vertices,
            curves: self.curves,
            curve_data: self.curve_data,
            composite_members: self.members,
            coedges: self.coedges,
            loops: self.loops,
            faces: self.faces,
            faces_in_shell_order: None,
            surface_data: Vec::new(),
            face_vertices: Vec::new(),
            generic_surfaces: self.generic,
            nurbs: self.nurbs,
            curve_nurbs: self.curve_nurbs,
            coedge_reversed: Some(self.reversed),
        }
    }

    /// The entity a pointer names: the one stored there, or the one stored
    /// earlier under that number; none for a null pointer.
    fn resolve(&self, pointer: &'a PtrTopology) -> Result<Option<&'a Entity>, String> {
        if !pointer.is_stored {
            return Ok(pointer.topo.as_deref().and_then(|t| t.id.as_ref()));
        }
        let index = pointer.topo_identifier as usize;
        match index.checked_sub(1).and_then(|i| self.tables.topology.get(i)) {
            Some(topo) => Ok(topo.id.as_ref()),
            None => Err(format!("a topological entity is named by a number ({index}) that was not given")),
        }
    }

    fn connex(&mut self, connex: &'a TopoConnex) -> Result<(), String> {
        for pointer in &connex.shells {
            let Some(Entity::TopoShell(shell)) = self.resolve(pointer)? else { return Err("a connex's shell is not a shell".into()) };
            for entry in &shell.faces {
                let Some(Entity::TopoFace(face)) = self.resolve(&entry.face)? else { return Err("a shell's face is not a face".into()) };
                // A face named again (by its number) is the same face: drawn once.
                if self.faces_seen.insert(identity::<TopoFace>(face)) {
                    self.face(face, entry.orientation != 0)?;
                }
            }
            self.shell += 1;
        }
        Ok(())
    }

    fn face(&mut self, face: &'a TopoFace, with_shell: bool) -> Result<(), String> {
        let (kind, surface) = self.surface(&face.surface_geometry);
        let stored = self.stored(&face.surface_geometry);
        let nurbs = if kind == FaceKind::AnaNurbs { self.nurbs.get(surface as usize).cloned() } else { None };
        let native = native_surface(stored, nurbs);
        let first_loop = self.loops.len();
        for pointer in &face.loops {
            let Some(Entity::TopoLoop(lp)) = self.resolve(pointer)? else { return Err("a face's loop is not a loop".into()) };
            let first = self.coedges.len();
            if first + lp.coedge.len() > MAX_COEDGES {
                return Err("a body has more coedges than can be drawn".into());
            }
            for entry in &lp.coedge {
                let Some(Entity::TopoCoEdge(c)) = self.resolve(&entry.next_coedge)? else { return Err("a loop's coedge is not a coedge".into()) };
                let edge = self.resolve(&c.ptr_topology)?;
                let uv = if c.ptr_curves.is_referenced { None } else { c.ptr_curves.curve.as_deref() };
                let curve = self.curve(edge, uv, native.as_ref())?;
                self.coedges.push(curve);
                // 0 against the edge, 1 with it, 2 not known (taken as with it).
                self.reversed.push(c.coedge_orientation == 0);
            }
            self.loops.push(Loop { first_coedge: first, coedge_count: self.coedges.len() - first, orientation_with_surface: lp.loop_orientation != 0 });
        }
        if self.loops.len() == first_loop
            && kind == FaceKind::AnaGenericFace
            && let Some(native) = &native
            && let Some(domain) = if face.is_trimmed { face.trimmed_surface.as_deref() } else { domain_of(stored) }
        {
            self.domain_loop(native, domain);
        }
        let loop_count = self.loops.len() - first_loop;
        self.faces.push(Face {
            kind,
            shell: self.shell,
            orientation_with_shell: with_shell,
            trimmed: loop_count > 0,
            first_loop,
            loop_count,
            surface_data_start: 0,
            surface_data_count: 0,
            first_vertex: 0,
            vertex_count: 0,
            surface,
            point_on_torus: P3::ZERO,
            has_point_on_torus: false,
        });
        Ok(())
    }

    /// A face with no loop is the part of its surface over its domain
    /// (draft 7.9.11): the domain's four sides, through the surface, as one
    /// loop (a side of no length, at a pole, is a run of one point).
    fn domain_loop(&mut self, surface: &NativeSurface, domain: &Domain) {
        let (u0, v0, u1, v1) = (domain.min_uv.x, domain.min_uv.y, domain.max_uv.x, domain.max_uv.y);
        const FAR: f64 = 1e7;
        if !(u1 > u0) || !(v1 > v0) || [u0, u1, v0, v1].iter().any(|v| v.abs() > FAR) {
            return;
        }
        let corners = [(u0, v0), (u1, v0), (u1, v1), (u0, v1)];
        let at: Vec<i32> = corners.iter().map(|&(u, v)| self.add_vertex(surface.at(u, v))).collect();
        let first = self.coedges.len();
        for side in 0..4 {
            let ((ua, va), (ub, vb)) = (corners[side], corners[(side + 1) % 4]);
            let data_start = self.curve_data.len();
            for i in 0..=DOMAIN_SIDE_SAMPLES {
                let t = i as f64 / DOMAIN_SIDE_SAMPLES as f64;
                let p = surface.at(ua + (ub - ua) * t, va + (vb - va) * t);
                self.curve_data.extend([p.x, p.y, p.z]);
            }
            self.curves.push(Curve { kind: CurveKind::Polyline, start: at[side], end: at[(side + 1) % 4], data_start, data_count: self.curve_data.len() - data_start, flags: 0 });
            self.coedges.push(self.curves.len() as i32 - 1);
            self.reversed.push(false);
        }
        self.loops.push(Loop { first_coedge: first, coedge_count: 4, orientation_with_surface: true });
    }

    fn add_vertex(&mut self, p: P3) -> i32 {
        self.vertices.push(p);
        self.vertices.len() as i32 - 1
    }

    /// The surface a pointer names: the one stored there, or the one
    /// stored earlier under that number (none when there is none).
    fn stored(&self, pointer: &'a PtrSurface) -> Option<&'a Surf> {
        if !pointer.is_referenced {
            return pointer.surface.as_deref();
        }
        (pointer.surface_identifier as usize).checked_sub(1).and_then(|i| self.tables.surfaces.get(i)).copied()
    }

    /// The face kind and surface number of a face's surface: generic for
    /// the analytic kinds and any kind not drawn, spline for NURBS.
    fn surface(&mut self, pointer: &'a PtrSurface) -> (FaceKind, i32) {
        let stored = self.stored(pointer);
        let Some((surface, entity)) = stored.and_then(|s| s.id.as_ref().map(|e| (s, e))) else {
            self.generic.push(unsupported(stored.map_or(0, |s| s.id_type)));
            return (FaceKind::AnaGenericFace, self.generic.len() as i32 - 1);
        };
        if let Some(&known) = self.surface_of.get(&identity(entity)) {
            return known;
        }
        let result = match entity {
            Entity::SurfNurbs(n) => match nurbs_surface(n) {
                Some(nurbs) => {
                    self.nurbs.push(nurbs);
                    (FaceKind::AnaNurbs, self.nurbs.len() as i32 - 1)
                }
                None => {
                    self.generic.push(unsupported(surface.id_type));
                    (FaceKind::AnaGenericFace, self.generic.len() as i32 - 1)
                }
            },
            _ => {
                self.generic.push(to_generic(surface));
                (FaceKind::AnaGenericFace, self.generic.len() as i32 - 1)
            }
        };
        self.surface_of.insert(identity(entity), result);
        result
    }

    // ---- edges

    /// The curve number of an edge, made the first time the edge is met. An
    /// edge with no curve in space takes the 2D curve of the coedge on its
    /// face's surface, at the first coedge that has one.
    fn curve(&mut self, edge: Option<&'a Entity>, uv: Option<&'a Crv>, surface: Option<&NativeSurface>) -> Result<i32, String> {
        let Some(edge) = edge else { return Err("a coedge has no edge".into()) };
        if let Some(&known) = self.curve_of.get(&identity(edge)) {
            if self.curves[known as usize].kind == CurveKind::Implicit
                && let Some(better) = self.on_surface(edge, uv, surface)?
            {
                self.curves[known as usize] = better;
            }
            return Ok(known);
        }
        let (wire, start, end) = match edge {
            Entity::TopoEdge(e) => (&e.wire_edge, self.resolve(&e.start_vertex)?, self.resolve(&e.end_vertex)?),
            Entity::TopoWireEdge(w) => (&w.curve, None, None),
            _ => return Err("a coedge's edge is not an edge".into()),
        };
        let stored = if wire.ptr_curve.is_referenced { None } else { wire.ptr_curve.curve.as_deref() };
        let index = self.of_stored_curve(stored, wire.is_trimmed.then_some(&wire.trim_interval), start, end)?;
        if self.curves[index as usize].kind == CurveKind::Implicit
            && let Some(on_surface) = self.on_surface(edge, uv, surface)?
        {
            self.curves[index as usize] = on_surface;
        }
        self.curve_of.insert(identity(edge), index);
        Ok(index)
    }

    /// An edge as the 2D curve of a coedge on its face's surface, turned to
    /// run from the edge's start vertex to its end; none when there is no
    /// such curve.
    fn on_surface(&mut self, edge: &'a Entity, uv: Option<&'a Crv>, surface: Option<&NativeSurface>) -> Result<Option<Curve>, String> {
        let (Some(surface), Some(Entity::CrvNurbs(n)), Entity::TopoEdge(e)) = (surface, uv.and_then(|c| c.id.as_ref()), edge) else { return Ok(None) };
        let Some(curve) = nurbs_curve(n, true) else { return Ok(None) };
        let (min, max) = (curve.min(), curve.max());
        let on_surface = ParamCurve::OnSurface(curve, surface.clone());
        let (first, last) = (on_surface.evaluate(min), on_surface.evaluate(max));
        let start = self.resolve(&e.start_vertex)?;
        let end = self.resolve(&e.end_vertex)?;
        let (s, end) = (self.vertex(start, Some(first))?, self.vertex(end, Some(last))?);
        if s < 0 || end < 0 {
            return Ok(None);
        }
        let (a, b) = (self.vertices[s as usize], self.vertices[end as usize]);
        let forward = (first - a).length_squared() + (last - b).length_squared() <= (first - b).length_squared() + (last - a).length_squared();
        self.curve_nurbs.push(on_surface);
        let data_start = self.curve_data.len();
        let (t0, t1) = if forward { (min, max) } else { (max, min) };
        self.curve_data.extend([(self.curve_nurbs.len() - 1) as f64, t0, t1]);
        Ok(Some(Curve { kind: CurveKind::NurbsCurve, start: s, end, data_start, data_count: 3, flags: 0 }))
    }

    /// The number of a vertex, added the first time it is met; one at
    /// `fallback` for an edge without vertices; -1 when there is neither.
    fn vertex(&mut self, vertex: Option<&'a Entity>, fallback: Option<P3>) -> Result<i32, String> {
        if let Some(v) = vertex
            && let Some(&known) = self.vertex_of.get(&identity(v))
        {
            return Ok(known);
        }
        let point = match vertex {
            Some(Entity::TopoUniqueVertex(u)) => Some(P3::of(&u.vertex)),
            Some(Entity::TopoMultipleVertex(m)) if !m.points.is_empty() => Some(P3::of(&m.points[0])),
            None => fallback,
            _ => return Err("an edge's vertex is not a vertex".into()),
        };
        let Some(point) = point else { return Ok(-1) };
        let index = self.add_vertex(point);
        if let Some(v) = vertex {
            self.vertex_of.insert(identity(v), index);
        }
        Ok(index)
    }

    /// A curve of the body for a stored curve between two vertices (made
    /// from the curve's ends where the edge has none).
    fn of_stored_curve(&mut self, stored: Option<&'a Crv>, trim: Option<&Interval>, start: Option<&'a Entity>, end: Option<&'a Entity>) -> Result<i32, String> {
        let g = self.describe(stored, trim);
        let (s, e) = (self.vertex(start, g.start)?, self.vertex(end, g.end)?);
        if g.kind == CurveKind::Implicit || s < 0 || e < 0 {
            // A kind of curve this reader does not follow: the faces it
            // bounds cannot be closed, and are dropped.
            self.curves.push(Curve { kind: CurveKind::Implicit, start: -1, end: -1, data_start: 0, data_count: 0, flags: 0 });
            return Ok(self.curves.len() as i32 - 1);
        }
        if g.kind == CurveKind::Composite {
            // Each member between its own ends; the sampler turns each to
            // continue the one before.
            let mut members = Vec::with_capacity(g.members.len());
            for member in &g.members {
                members.push(self.of_stored_curve(*member, None, None, None)?);
            }
            let first = self.members.len();
            self.members.extend(members);
            self.curves.push(Curve { kind: CurveKind::Composite, start: s, end: e, data_start: first, data_count: self.members.len() - first, flags: 0 });
            return Ok(self.curves.len() as i32 - 1);
        }
        let mut data = g.data;
        if g.kind == CurveKind::Polyline && data.len() >= 6 {
            // A polyline runs as its points were stored, which need not be
            // from the edge's start vertex to its end.
            let n = data.len();
            let (first, last) = (p3(data[0], data[1], data[2]), p3(data[n - 3], data[n - 2], data[n - 1]));
            let (a, b) = (self.vertices[s as usize], self.vertices[e as usize]);
            if (first - b).length_squared() + (last - a).length_squared() < (first - a).length_squared() + (last - b).length_squared() {
                data = data.as_chunks::<3>().0.iter().rev().flatten().copied().collect();
            }
        }
        let data_start = self.curve_data.len();
        self.curve_data.extend(data);
        self.curves.push(Curve { kind: g.kind, start: s, end: e, data_start, data_count: self.curve_data.len() - data_start, flags: 0 });
        Ok(self.curves.len() as i32 - 1)
    }

    /// What a stored curve is over an interval (the edge's, else the
    /// curve's own).
    fn describe(&mut self, stored: Option<&'a Crv>, trim: Option<&Interval>) -> Geometry<'a> {
        match stored.and_then(|c| c.id.as_ref()) {
            Some(Entity::CrvLine(line)) => {
                // The line along x, at the implicit parameter (coeff_a · t + coeff_b, draft 7.10.3).
                let frame = frame_of(line.transform3d.as_deref());
                let (t0, t1) = range(&line.parameterization, trim);
                let p = &line.parameterization;
                let (x0, x1) = (p.coeff_a * t0 + p.coeff_b, p.coeff_a * t1 + p.coeff_b);
                Geometry::of(CurveKind::Line, frame.transform(p3(x0, 0.0, 0.0)), frame.transform(p3(x1, 0.0, 0.0)), Vec::new())
            }
            Some(Entity::CrvCircle(c)) => conic(c.transform3d.as_deref(), &c.parameterization, trim, c.radius, c.radius),
            Some(Entity::CrvEllipse(c)) => conic(c.transform3d.as_deref(), &c.parameterization, trim, c.rx, c.ry),
            Some(Entity::CrvNurbs(n)) => {
                let Some(curve) = nurbs_curve(n, false) else { return Geometry::none() };
                let (t0, t1) = trim.map_or((curve.min(), curve.max()), |t| (t.min_value, t.max_value));
                if !t0.is_finite() || !t1.is_finite() {
                    return Geometry::none();
                }
                let (start, end) = (curve.evaluate(t0), curve.evaluate(t1));
                self.curve_nurbs.push(ParamCurve::Nurbs(curve));
                Geometry::of(CurveKind::NurbsCurve, start, end, vec![(self.curve_nurbs.len() - 1) as f64, t0, t1])
            }
            Some(Entity::CrvPolyLine(polyline)) if polyline.points_3d.len() >= 2 => {
                let frame = frame_of(polyline.transform3d.as_deref());
                let points: Vec<P3> = polyline.points_3d.iter().map(|v| frame.transform(P3::of(v))).collect();
                polyline_of(&points)
            }
            Some(Entity::CrvIntersection(i)) if i.crossings.len() >= 2 => {
                // The points the curve was found through (draft 7.10.13), in
                // order of their parameter: a polyline to the chord the
                // writer kept; a trim keeps the points inside it.
                let frame = frame_of(i.transform3d.as_deref());
                let mut crossings: Vec<_> = i.crossings.iter().collect();
                crossings.sort_by(|a, b| a.parameter.total_cmp(&b.parameter));
                let points: Vec<P3> = crossings
                    .into_iter()
                    .filter(|c| trim.is_none_or(|t| c.parameter >= t.min_value.min(t.max_value) && c.parameter <= t.min_value.max(t.max_value)))
                    .map(|c| frame.transform(P3::of(&c.position)))
                    .collect();
                if points.len() < 2 { Geometry::none() } else { polyline_of(&points) }
            }
            Some(Entity::CrvComposite(c)) if !c.subcurves.is_empty() && trim.is_none() => {
                let members: Vec<Option<&'a Crv>> = c.subcurves.iter().map(|s| if s.subcurve.is_referenced { None } else { s.subcurve.curve.as_deref() }).collect();
                let first = self.describe(members[0], None);
                let last = self.describe(members[members.len() - 1], None);
                Geometry { kind: CurveKind::Composite, start: first.start, end: last.end, data: Vec::new(), members }
            }
            _ => Geometry::none(),
        }
    }
}

fn unsupported(type_: u32) -> GenericSurface {
    GenericSurface { kind: GenericKind::Unsupported, type_, frame: Frame::IDENTITY, radius: 0.0, radius2: 0.0 }
}

fn frame_of(t: Option<&Transformation3DWithBit>) -> Frame {
    Frame::of(t.and_then(|t| t.transformation.as_deref()))
}

/// The parameters of a curve's part: the edge's trim, else the curve's
/// own interval.
fn range(p: &Parameterization, trim: Option<&Interval>) -> (f64, f64) {
    let interval = trim.unwrap_or(&p.trim_interval);
    (interval.min_value, interval.max_value)
}

fn polyline_of<'a>(points: &[P3]) -> Geometry<'a> {
    let data = points.iter().flat_map(|p| [p.x, p.y, p.z]).collect();
    Geometry::of(CurveKind::Polyline, points[0], points[points.len() - 1], data)
}

/// An arc of an ellipse or circle: centre, the two half-axes, the first
/// and last angle.
fn conic<'a>(transform: Option<&Transformation3DWithBit>, p: &Parameterization, trim: Option<&Interval>, rx: f64, ry: f64) -> Geometry<'a> {
    let frame = frame_of(transform);
    let (t0, t1) = range(p, trim);
    let (a0, a1) = (p.coeff_a * t0 + p.coeff_b, p.coeff_a * t1 + p.coeff_b);
    if !a0.is_finite() || !a1.is_finite() || !(rx.abs() > 0.0) || !(ry.abs() > 0.0) {
        return Geometry::none();
    }
    let (centre, a, b) = (frame.origin, frame.x * rx, frame.y * ry);
    let at = |angle: f64| centre + a * angle.cos() + b * angle.sin();
    Geometry::of(CurveKind::Conic, at(a0), at(a1), vec![centre.x, centre.y, centre.z, a.x, a.y, a.z, b.x, b.y, b.z, a0, a1])
}

/// A B-spline curve in space, or (`plane`) a 2D one, its points in x and y.
/// The coordinates of a rational one are stored multiplied by their
/// weights ("all the coordinates x, y, z are weighted", draft 7.10.5):
/// read so, the starts of the rational edge curves of Caly's corpus are on
/// their vertices.
fn nurbs_curve(n: &CrvNurbs, plane: bool) -> Option<NurbsCurve> {
    if n.curve_data.is_3d_flag == plane || n.p.is_empty() || !(1..=64).contains(&n.degree) {
        return None;
    }
    let mut points = Vec::with_capacity(n.p.len());
    let mut weights = Vec::with_capacity(if n.is_rational { n.p.len() } else { 0 });
    for p in &n.p {
        let w = if n.is_rational { p.w } else { 1.0 };
        points.push(if n.is_rational && w != 0.0 { p3(p.x / w, p.y / w, p.z / w) } else { p3(p.x, p.y, p.z) });
        if n.is_rational {
            weights.push(w);
        }
    }
    let curve = NurbsCurve { degree: n.degree as usize, knots: n.u.clone(), points, weights: n.is_rational.then_some(weights) };
    curve.is_valid().then_some(curve)
}

/// A NURBS surface, its control points for each u a run of v (so, of
/// Caly's corpus, 7,132 edge vertices lie on their faces' surfaces to 5
/// chords and 879 do not; the other way round, 4,649 and 3,362), the
/// coordinates of a rational one divided by their weights; none when its
/// numbers do not make one.
fn nurbs_surface(n: &SurfNurbs) -> Option<Nurbs> {
    let (count_u, count_v) = (n.highest_index_of_control_points_in_u as usize + 1, n.highest_index_of_control_points_in_v as usize + 1);
    let (degree_u, degree_v) = (n.du.min(64) as usize, n.dv.min(64) as usize);
    let count = count_u.checked_mul(count_v)?;
    let stored = if n.is_rational { n.p4.len() } else { n.p3.len() };
    if degree_u < 1 || degree_v < 1 || count_u <= degree_u || count_v <= degree_v || count != stored || n.ku.len() != count_u + degree_u + 1 || n.kv.len() != count_v + degree_v + 1 {
        return None;
    }
    let (control_points, weights) = if n.is_rational {
        let mut points = Vec::with_capacity(count);
        let mut weights = Vec::with_capacity(count);
        for p in &n.p4 {
            if !(p.w > 0.0) || !p.w.is_finite() {
                return None;
            }
            points.push(p3(p.x / p.w, p.y / p.w, p.z / p.w));
            weights.push(p.w);
        }
        (points, Some(weights))
    } else {
        (n.p3.iter().map(|p| p3(p.x, p.y, p.z)).collect(), None)
    };
    if !ordered(&n.ku) || !ordered(&n.kv) {
        return None;
    }
    Some(Nurbs { degree_u, degree_v, knots_u: n.ku.clone(), knots_v: n.kv.clone(), count_u, count_v, control_points, weights, closed_u: false, closed_v: false, grid: Default::default() })
}

fn ordered(knots: &[f64]) -> bool {
    knots.len() > 1 && knots.windows(2).all(|k| k[1] >= k[0]) && knots[knots.len() - 1] > knots[0]
}

/// The surface a face names with the parameterisation the format gives it,
/// for the kinds whose 2D curves are followed; none for any other.
fn native_surface(surface: Option<&Surf>, nurbs: Option<Nurbs>) -> Option<NativeSurface> {
    let plain = |kind: SurfaceKind, frame: Frame, r1: f64, r2: f64, p: &UVParameterization| NativeSurface {
        kind,
        frame,
        r1,
        r2,
        ua: p.u_param_coeff_a,
        ub: p.u_param_coeff_b,
        va: p.v_param_coeff_a,
        vb: p.v_param_coeff_b,
        swap: p.swap_uv,
        nurbs: None,
    };
    if let Some(n) = nurbs {
        return Some(NativeSurface { kind: SurfaceKind::Nurbs, frame: Frame::IDENTITY, r1: 0.0, r2: 0.0, ua: 1.0, ub: 0.0, va: 1.0, vb: 0.0, swap: false, nurbs: Some(Box::new(n)) });
    }
    Some(match surface?.id.as_ref()? {
        Entity::SurfPlane(p) => NativeSurface {
            kind: SurfaceKind::Plane,
            frame: Frame::of(Some(&p.transform)),
            r1: 0.0,
            r2: 0.0,
            ua: p.u_parameter_coeff_a,
            ub: p.u_parameter_coeff_b,
            va: p.v_parameter_coeff_a,
            vb: p.v_parameter_coeff_b,
            swap: false,
            nurbs: None,
        },
        Entity::SurfCylinder(c) => plain(SurfaceKind::Cylinder, frame_of(Some(&c.transform)), c.radius, 0.0, &c.parameterization),
        Entity::SurfCone(c) => plain(SurfaceKind::Cone, frame_of(Some(&c.transform)), c.radius, c.semi_angle.tan(), &c.parameterization),
        Entity::SurfSphere(s) => plain(SurfaceKind::Sphere, frame_of(Some(&s.transform)), s.radius, 0.0, &s.parameterization),
        Entity::SurfTorus(t) => plain(SurfaceKind::Torus, frame_of(Some(&t.transform)), t.major_radius, t.minor_radius, &t.parameterization),
        _ => return None,
    })
}

/// The part of a surface its parameterisation keeps: what a face that has
/// neither loops nor a domain of its own covers.
fn domain_of(surface: Option<&Surf>) -> Option<&Domain> {
    match surface?.id.as_ref()? {
        Entity::SurfCylinder(c) => Some(&c.parameterization.suface_domain),
        Entity::SurfCone(c) => Some(&c.parameterization.suface_domain),
        Entity::SurfSphere(s) => Some(&s.parameterization.suface_domain),
        Entity::SurfTorus(t) => Some(&t.parameterization.suface_domain),
        _ => None,
    }
}

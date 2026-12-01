//! Reads a compressed solid body (`PRC_TYPE_TOPO_BrepDataCompress`, ISO
//! 14739-1 draft 7.9.20) into plain arrays: a port of
//! Caly.Rendering.Scene3D's `PrcCompressedBrepReader` (MIT). The
//! structures are those of prc.json (prc-rs, MIT), with what the PDF
//! Association issues correct of the draft: the widths and tolerances of
//! compressed points (#706), where the type of a circle is left out
//! (#582), that a composite curve always has its ends (#583), the
//! sentinels that end the loops of an ana face (#696), and the two caches
//! that vertices and curves are numbered in (#705, #847).
//!
//! A vertex or curve is stored by the first face that needs it and
//! referred to by its index afterwards. The index counts in the cache of
//! the kind of face that stored the entity: the vertices stored by iso
//! faces are numbered from 0, those stored by ana faces from the number of
//! iso vertices the body's header gives (`number_vertex_references`), and
//! so the same for curves. The reader numbers what it keeps in the order
//! it was stored and resolves each reference to that number when it reads
//! it.

use super::math::{Frame, P3, p3};
use super::{CURVE_CLOSED, CURVE_FULL, CURVE_OVER_HALF_TURN, CURVE_PARTICULAR, Curve, CurveKind, Face, FaceKind, GenericKind, GenericSurface, Loop, Nurbs, TopoBrepDataCompress};
use crate::prc::bits::BitReader;
use crate::prc::context::Context;
use crate::prc::generated::{self, Entity, Surf};
use crate::prc::types::*;
use crate::prc::{Error, Result};

const NEW_LOOP: u8 = 0;
const END_LOOP: u8 = 1;
/// Control points of a surface a corrupt file could announce: the data
/// bounds them first.
const MAX_CONTROL_POINTS: u64 = 1 << 26;

/// What the face being read has so far (it is put together in the order
/// the file gives its parts).
#[derive(Default)]
struct FaceParts {
    orientation_with_shell: bool,
    trimmed: bool,
    first_loop: usize,
    loop_count: usize,
    first_vertex: usize,
    vertex_count: usize,
    surface_data_start: usize,
    surface: i32,
    point_on_torus: P3,
    has_point_on_torus: bool,
}

pub struct Reader {
    tolerance: f64,
    point_tolerance: f64,
    reference_bits: u32,
    iso_vertex_count: u32,
    iso_edge_count: u32,
    /// Whether what is stored now belongs to the caches of iso faces
    /// (otherwise to those of ana faces).
    iso_face: bool,
    /// Whether the curves read are the trims of a face (their ends are
    /// vertices) or those of a wire body (their ends are points).
    curve_trimming_face: bool,
    iso_spline: bool,

    vertices: Vec<P3>,
    iso_vertex_ids: Vec<i32>,
    ana_vertex_ids: Vec<i32>,
    curves: Vec<Curve>,
    iso_curve_ids: Vec<i32>,
    ana_curve_ids: Vec<i32>,
    curve_data: Vec<f64>,
    composite_members: Vec<i32>,
    coedges: Vec<i32>,
    loops: Vec<Loop>,
    faces: Vec<Face>,
    surface_data: Vec<f64>,
    face_vertices: Vec<i32>,
    generic_surfaces: Vec<GenericSurface>,
    nurbs: Vec<Nurbs>,
    faces_in_shell_order: Vec<usize>,
    shell_order_known: bool,
    shell_count: usize,
}

impl Reader {
    /// `tolerance` is the body's `brep_data_compressed_tolerance`;
    /// `reference_bits` the width of an index; `iso_vertex_count` and
    /// `iso_edge_count` where the numbers of the vertices and curves of ana
    /// faces start.
    pub fn new(tolerance: f64, reference_bits: u32, iso_vertex_count: u32, iso_edge_count: u32) -> Result<Reader> {
        if !(tolerance > 0.0) || tolerance.is_infinite() {
            return Err(Error::Invalid("a compressed PRC body has a tolerance that is not a positive number".into()));
        }
        if reference_bits > 32 {
            return Err(Error::Invalid(format!("a compressed PRC body claims {reference_bits} bits for its references")));
        }
        Ok(Reader {
            tolerance,
            point_tolerance: tolerance / 100.0,
            reference_bits,
            iso_vertex_count,
            iso_edge_count,
            iso_face: false,
            curve_trimming_face: true,
            iso_spline: false,
            vertices: Vec::new(),
            iso_vertex_ids: Vec::new(),
            ana_vertex_ids: Vec::new(),
            curves: Vec::new(),
            iso_curve_ids: Vec::new(),
            ana_curve_ids: Vec::new(),
            curve_data: Vec::new(),
            composite_members: Vec::new(),
            coedges: Vec::new(),
            loops: Vec::new(),
            faces: Vec::new(),
            surface_data: Vec::new(),
            face_vertices: Vec::new(),
            generic_surfaces: Vec::new(),
            nurbs: Vec::new(),
            faces_in_shell_order: Vec::new(),
            shell_order_known: true,
            shell_count: 0,
        })
    }

    /// The number of faces read so far: how many `BaseTopology` end the body.
    pub fn face_count(&self) -> usize {
        self.faces.len()
    }

    /// What has been read so far, as arrays.
    pub fn result(self, ctx: &mut Context) -> Result<TopoBrepDataCompress> {
        let bytes = self.vertices.len() * 24 + self.curves.len() * 40 + self.curve_data.len() * 8 + self.composite_members.len() * 4 + self.coedges.len() * 4 + self.loops.len() * 24 + self.faces.len() * 120 + self.surface_data.len() * 8 + self.face_vertices.len() * 4 + self.generic_surfaces.len() * 120;
        ctx.charge(bytes as u64)?;
        let order = if self.shell_order_known && self.faces_in_shell_order.len() == self.faces.len() { Some(self.faces_in_shell_order) } else { None };
        Ok(TopoBrepDataCompress {
            tolerance: self.tolerance,
            vertices: self.vertices,
            curves: self.curves,
            curve_data: self.curve_data,
            composite_members: self.composite_members,
            coedges: self.coedges,
            loops: self.loops,
            faces: self.faces,
            faces_in_shell_order: order,
            surface_data: self.surface_data,
            face_vertices: self.face_vertices,
            generic_surfaces: self.generic_surfaces,
            nurbs: self.nurbs,
            curve_nurbs: Vec::new(),
            coedge_reversed: None,
        })
    }

    // ---- points and vertices

    fn read_point(&self, r: &mut BitReader) -> Result<P3> {
        Ok(P3::of_array(r.compressed_point(self.point_tolerance)?))
    }

    /// A vertex (`CompressedVertex`): a point stored now, or the index of
    /// one stored before. Returns its number.
    pub fn read_vertex(&mut self, r: &mut BitReader) -> Result<i32> {
        // The field is called "already stored" and is true when the point
        // is NOT yet stored (prc.json; the draft's table).
        if r.bool()? {
            let id = self.vertices.len() as i32;
            let p = self.read_point(r)?;
            self.vertices.push(p);
            if self.iso_face { self.iso_vertex_ids.push(id) } else { self.ana_vertex_ids.push(id) }
            Ok(id)
        } else {
            let index = r.bits(self.reference_bits)?;
            resolve(index, self.iso_vertex_count, &self.iso_vertex_ids, &self.ana_vertex_ids, "vertex")
        }
    }

    /// The start and end of a curve (`StartEndData`): two vertices for the
    /// trim of a face; two points for a wire body, whose curves have no
    /// vertices (their numbers are then -1).
    fn read_start_end(&mut self, r: &mut BitReader) -> Result<(i32, i32)> {
        if self.curve_trimming_face {
            let start = self.read_vertex(r)?;
            let end = self.read_vertex(r)?;
            Ok((start, end))
        } else {
            self.read_point(r)?;
            self.read_point(r)?;
            Ok((-1, -1))
        }
    }

    // ---- curves

    fn peek_entity(r: &mut BitReader) -> Result<(bool, u8)> {
        let at = r.position();
        let e = r.compressed_entity_type()?;
        r.seek(at)?;
        Ok(e)
    }

    /// A curve of a loop (`RefOrCompressedCurve`): a curve stored now, or the
    /// index of one stored before. Returns its number.
    fn read_ref_or_curve(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<i32> {
        if r.bool()? { self.read_curve(r, ctx) } else { self.resolve_curve(r.bits(self.reference_bits)?) }
    }

    /// A curve stored now (`CompressedCurve`): its type, then the record of
    /// that type. Returns its number.
    pub fn read_curve(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<i32> {
        ctx.enter("CompressedCurve")?;
        let (is_curve, value) = Self::peek_entity(r)?;
        if !is_curve {
            return Err(Error::Invalid(format!("a compressed PRC face type, {value}, stands where a curve is expected")));
        }
        let id = match value {
            0 => self.read_line(r)?,
            1 => self.read_circle(r)?,
            2 => self.read_hermite_curve(r, ctx)?,
            13 => self.read_composite_curve(r, ctx)?,
            _ => return Err(Error::Invalid("a compressed PRC ellipse is not one this reader can read (the format reserves it)".into())),
        };
        ctx.leave();
        Ok(id)
    }

    /// A curve the file does not store, for the face that will be number
    /// `faces.len()` (see `CurveKind::Implicit`).
    fn add_implicit_curve(&mut self, kind: CurveKind, side: usize) -> i32 {
        let face = self.faces.len();
        self.add_curve(kind, -1, -1, face, side, 0)
    }

    fn add_curve(&mut self, kind: CurveKind, start: i32, end: i32, data_start: usize, data_count: usize, flags: u8) -> i32 {
        let id = self.curves.len() as i32;
        self.curves.push(Curve { kind, start, end, data_start, data_count, flags });
        if self.iso_face { self.iso_curve_ids.push(id) } else { self.ana_curve_ids.push(id) }
        id
    }

    fn read_line(&mut self, r: &mut BitReader) -> Result<i32> {
        r.compressed_entity_type()?;
        let (start, end) = self.read_start_end(r)?;
        let at = self.curve_data.len();
        Ok(self.add_curve(CurveKind::Line, start, end, at, 0, 0))
    }

    /// The circle that trims an iso NURBS face (`compressed_iso_spline`):
    /// the structure is read without its type token and without its ends,
    /// which the face's own vertices give (issue #582).
    fn read_iso_spline_circle(&mut self, r: &mut BitReader) -> Result<i32> {
        self.iso_spline = true;
        let id = self.read_circle(r);
        self.iso_spline = false;
        id
    }

    fn read_circle(&mut self, r: &mut BitReader) -> Result<i32> {
        if !self.iso_spline {
            r.compressed_entity_type()?;
        }
        let (mut start, mut end) = (-1, -1);
        let data_start = self.curve_data.len();
        let mut flags = 0;
        if r.bool()? {
            flags |= CURVE_PARTICULAR;
            let full = r.bool()?;
            if !self.iso_spline {
                (start, end) = self.read_start_end(r)?;
            }
            if full {
                flags |= CURVE_FULL;
                let centre = self.read_point(r)?;
                self.add_point(centre);
                let normal = self.read_point(r)?;
                self.add_point(normal);
            } else {
                // A point in the middle of the arc.
                let middle = self.read_point(r)?;
                self.add_point(middle);
            }
        } else {
            if !self.iso_spline {
                (start, end) = self.read_start_end(r)?;
            }
            let centre = self.read_point(r)?;
            self.add_point(centre);
            if r.bool()? {
                flags |= CURVE_OVER_HALF_TURN;
            }
        }
        let count = self.curve_data.len() - data_start;
        Ok(self.add_curve(CurveKind::Circle, start, end, data_start, count, flags))
    }

    fn add_point(&mut self, p: P3) {
        self.curve_data.extend([p.x, p.y, p.z]);
    }

    fn read_hermite_curve(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<i32> {
        r.compressed_entity_type()?;
        // Always there, whatever the context (issue #583).
        let (start, end) = self.read_start_end(r)?;
        let number_bits = r.bits(4)?;
        let number_points = r.bits(number_bits)?;
        if number_points < 2 {
            return Err(Error::Invalid(format!("a compressed PRC Hermite curve has {number_points} points; it needs two at least")));
        }
        // A point or tangent takes three bits at the least: nothing is made
        // on the announced count alone.
        ctx.count(r, 2 * i64::from(number_points) - 2, 3)?;
        let data_start = self.curve_data.len();
        self.curve_data.push(f64::from(number_points));
        self.read_vectors(r, ctx, number_points as usize - 2)?;
        self.read_vectors(r, ctx, number_points as usize)?;
        let count = self.curve_data.len() - data_start;
        Ok(self.add_curve(CurveKind::HermiteSpline, start, end, data_start, count, 0))
    }

    /// A width of six bits, then vectors of that many bits a number at the
    /// body's tolerance, or plain vectors above 30.
    fn read_vectors(&mut self, r: &mut BitReader, ctx: &mut Context, count: usize) -> Result<()> {
        let width = r.bits(6)?;
        if width == 0 {
            return Err(Error::Invalid("a compressed PRC Hermite curve has points of no bits".into()));
        }
        for _ in 0..count {
            if width > 30 {
                let v = generated::read_vector3_d(r, ctx)?;
                self.add_point(P3::of(&v));
            } else {
                // Half the body's tolerance, not the whole one prc.json
                // gives: with it the two halves of a circle of radius 2.5
                // mm close on their own vertices (face 485 of the
                // LandingGear sample); with the whole tolerance each is
                // twice as long as its ends are apart (Caly's finding).
                let p = r.point_vbn(width, self.tolerance / 2.0)?;
                self.add_point(P3::of_array(p));
            }
        }
        Ok(())
    }

    fn read_composite_curve(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<i32> {
        r.compressed_entity_type()?;
        let (start, end) = self.read_start_end(r)?;
        r.unsigned()?; // dimension: 2 or 3
        let closed = r.bool()?;
        let announced = r.unsigned()?;
        let count = ctx.count(r, i64::from(announced), 1)?;
        let mut members = Vec::with_capacity(count);
        for _ in 0..count {
            members.push(self.read_ref_or_curve(r, ctx)?);
        }
        // The members are stored before the curve they make up: it comes
        // after them.
        let data_start = self.composite_members.len();
        let n = members.len();
        self.composite_members.extend(members);
        Ok(self.add_curve(CurveKind::Composite, start, end, data_start, n, if closed { CURVE_CLOSED } else { 0 }))
    }

    fn resolve_curve(&self, index: u32) -> Result<i32> {
        resolve(index, self.iso_edge_count, &self.iso_curve_ids, &self.ana_curve_ids, "curve")
    }

    // ---- shells and connex

    /// A shell (`CompressedShell`): one face, or a count and that many
    /// faces (all the iso faces first, then the others), then one flag a
    /// face saying which of the two it is, in the order the faces have in
    /// the shell. Returns the number of faces.
    pub fn read_shell(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<usize> {
        let announced = if r.bool()? { 1 } else { r.bits_then_unsigned()? };
        // A face is a type token and a bit at the least.
        let count = ctx.count(r, i64::from(announced), 6)?;
        let first = self.faces.len();
        let mut iso = 0;
        for _ in 0..count {
            let f = self.read_face(r, ctx)?;
            if self.faces[f].kind.is_iso() {
                iso += 1;
            }
        }
        // Which kind of face each place of the shell holds, the iso faces
        // having been stored first: this puts the faces back in the shell's
        // own order, the one the graphics of the faces follow. Nothing of
        // the geometry depends on it. Flags that do not agree with the
        // faces leave the order unknown.
        let (mut next_iso, mut next_ana) = (first, first + iso);
        for _ in 0..count {
            if r.bool()? {
                self.faces_in_shell_order.push(next_iso);
                next_iso += 1;
            } else {
                self.faces_in_shell_order.push(next_ana);
                next_ana += 1;
            }
        }
        let iso_first = (first..first + count).all(|i| self.faces[i].kind.is_iso() == (i < first + iso));
        self.shell_order_known &= next_iso == first + iso && next_ana == first + count && iso_first;
        self.shell_count += 1;
        Ok(count)
    }

    /// The shells of several connex entities (`MultipleCompressedConnex`).
    /// Returns the number of faces.
    pub fn read_connexes(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<usize> {
        let mut total = 0;
        let announced = r.bits_then_unsigned()?;
        let connex = ctx.count(r, i64::from(announced), 5)?;
        for _ in 0..connex {
            let announced = r.bits_then_unsigned()?;
            let shells = ctx.count(r, i64::from(announced), 1)?;
            for _ in 0..shells {
                total += self.read_shell(r, ctx)?;
            }
        }
        Ok(total)
    }

    // ---- faces

    /// A face (`CompressedFace`): a type, then the record of that type.
    /// Returns its number.
    fn read_face(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<usize> {
        let (is_curve, value) = Self::peek_entity(r)?;
        if is_curve || value == NEW_LOOP || value == END_LOOP {
            return Err(Error::Invalid(format!("a compressed PRC {} stands where a face is expected", if is_curve { "curve" } else { "loop marker" })));
        }
        let kind = FaceKind::of(value).ok_or_else(|| Error::Invalid(format!("a compressed PRC face of type {value}")))?;
        self.iso_face = kind.is_iso();
        r.compressed_entity_type()?;
        let mut parts = FaceParts { surface: -1, first_loop: self.loops.len(), first_vertex: self.face_vertices.len(), surface_data_start: self.surface_data.len(), ..Default::default() };
        match kind {
            FaceKind::IsoPlane | FaceKind::AnaPlane => {
                let nx = r.double()?;
                let ny = r.double()?;
                let positive = r.bool()?;
                self.surface_data.extend([nx, ny, if positive { 1.0 } else { 0.0 }]);
                self.read_content_face(r, ctx, kind, &mut parts)?;
            }
            FaceKind::IsoTorus => {
                let major_first = r.bool()?;
                self.surface_data.push(if major_first { 1.0 } else { 0.0 });
                self.read_content_face(r, ctx, kind, &mut parts)?;
            }
            FaceKind::IsoCylinder | FaceKind::IsoSphere | FaceKind::IsoCone => {
                self.read_content_face(r, ctx, kind, &mut parts)?;
            }
            FaceKind::AnaCylinder | FaceKind::AnaCone => {
                self.read_content_face(r, ctx, kind, &mut parts)?;
                let a = self.read_point(r)?;
                let b = self.read_point(r)?;
                self.add_surface_point(a);
                self.add_surface_point(b);
            }
            FaceKind::AnaSphere => {
                self.read_content_face(r, ctx, kind, &mut parts)?;
                let c = self.read_point(r)?;
                self.add_surface_point(c);
            }
            FaceKind::AnaTorus => {
                self.read_content_face(r, ctx, kind, &mut parts)?;
                let a = self.read_point(r)?;
                let b = self.read_point(r)?;
                self.add_surface_point(a);
                self.add_surface_point(b);
                // prc-rs reads the second axis as a vector of three plain
                // doubles (the 2014 text says so, the working draft says a
                // compressed point).
                let axis = generated::read_vector3_d(r, ctx)?;
                self.add_surface_point(P3::of(&axis));
            }
            FaceKind::IsoNurbs => self.read_iso_nurbs_face(r, ctx, &mut parts)?,
            FaceKind::AnaNurbs => {
                self.read_content_face(r, ctx, kind, &mut parts)?;
                parts.surface = self.nurbs.len() as i32;
                let n = self.read_compressed_nurbs(r, ctx)?;
                self.nurbs.push(n);
            }
            FaceKind::AnaGenericFace => {
                self.read_content_face(r, ctx, kind, &mut parts)?;
                parts.surface = self.generic_surfaces.len() as i32;
                let s = generated::read_surf(r, ctx)?;
                self.generic_surfaces.push(to_generic(&s));
            }
        }
        let id = self.faces.len();
        self.faces.push(Face {
            kind,
            shell: self.shell_count,
            orientation_with_shell: parts.orientation_with_shell,
            trimmed: parts.trimmed,
            first_loop: parts.first_loop,
            loop_count: parts.loop_count,
            surface_data_start: parts.surface_data_start,
            surface_data_count: self.surface_data.len() - parts.surface_data_start,
            first_vertex: parts.first_vertex,
            vertex_count: parts.vertex_count,
            surface: parts.surface,
            point_on_torus: parts.point_on_torus,
            has_point_on_torus: parts.has_point_on_torus,
        });
        Ok(id)
    }

    fn add_surface_point(&mut self, p: P3) {
        self.surface_data.extend([p.x, p.y, p.z]);
    }

    /// The boundary of a face (`ContentCompressedFace`): how the surface
    /// runs with the shell, then an iso face's four sides or an ana face's
    /// loops.
    fn read_content_face(&mut self, r: &mut BitReader, ctx: &mut Context, kind: FaceKind, parts: &mut FaceParts) -> Result<()> {
        parts.orientation_with_shell = r.bool()?;
        if kind.is_iso() { self.read_iso_face(r, ctx, parts) } else { self.read_ana_face(r, ctx, kind, parts) }
    }

    /// An iso face's boundary (`ContentCompressedIsoFace`): two sides stored
    /// or referred to; the third and fourth as an index of a curve stored
    /// before or, when not yet saved, deduced from the first two and the
    /// vertex they share.
    fn read_iso_face(&mut self, r: &mut BitReader, ctx: &mut Context, parts: &mut FaceParts) -> Result<()> {
        let orientation = r.bool()?;
        let first = self.read_ref_or_curve(r, ctx)?;
        let second = self.read_ref_or_curve(r, ctx)?;
        let third_deduced = r.bool()?;
        let mut third = if third_deduced { -1 } else { self.resolve_curve(r.bits(self.reference_bits)?)? };
        let fourth_deduced = r.bool()?;
        let mut fourth = if fourth_deduced { -1 } else { self.resolve_curve(r.bits(self.reference_bits)?)? };
        if third_deduced && fourth_deduced {
            let v = self.read_vertex(r)?;
            self.face_vertices.push(v);
            parts.vertex_count = 1;
        }
        // A side that is not stored is deduced all the same, and takes the
        // next number: a neighbouring face may refer to it.
        if third_deduced {
            third = self.add_implicit_curve(CurveKind::Implicit, 2);
        }
        if fourth_deduced {
            fourth = self.add_implicit_curve(CurveKind::Implicit, 3);
        }
        let first_coedge = self.coedges.len();
        self.coedges.extend([first, second, third, fourth]);
        self.loops.push(Loop { first_coedge, coedge_count: 4, orientation_with_surface: orientation });
        parts.trimmed = true;
        parts.loop_count = 1;
        Ok(())
    }

    /// An ana face's boundary (`ContentCompressedAnaFace`): whether the
    /// surface is trimmed; if so its loops, each its orientation and
    /// curves, ended by an entity that says another loop follows or that
    /// this was the last (issue #696); and for a torus that is trimmed by
    /// vertex loops only, a point that says which side of the torus the
    /// face is.
    fn read_ana_face(&mut self, r: &mut BitReader, ctx: &mut Context, kind: FaceKind, parts: &mut FaceParts) -> Result<()> {
        parts.trimmed = r.bool()?;
        let mut only_vertex_loops = true;
        if parts.trimmed {
            loop {
                let (vertex_loop, another) = self.read_ana_loop(r, ctx)?;
                only_vertex_loops &= vertex_loop;
                parts.loop_count += 1;
                if !another {
                    break;
                }
                // Each loop takes a bit at the least.
                ctx.count(r, 1, 1)?;
            }
        }
        if parts.trimmed && kind == FaceKind::AnaTorus && only_vertex_loops {
            parts.point_on_torus = self.read_point(r)?;
            parts.has_point_on_torus = true;
        }
        Ok(())
    }

    /// One loop of an ana face, up to the entity that ends it. Returns
    /// whether it is a vertex loop (a single line whose two ends are the
    /// same point to within a hundredth of the tolerance), and whether a
    /// loop follows.
    fn read_ana_loop(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<(bool, bool)> {
        let orientation = r.bool()?;
        let first_coedge = self.coedges.len();
        let mut sides = 0;
        let mut vertex_loop = true;
        let another;
        loop {
            if !r.bool()? {
                // A curve stored before.
                let c = self.resolve_curve(r.bits(self.reference_bits)?)?;
                self.coedges.push(c);
                sides += 1;
                vertex_loop = false;
                continue;
            }
            let (is_curve, value) = Self::peek_entity(r)?;
            if !is_curve {
                if value != NEW_LOOP && value != END_LOOP {
                    return Err(Error::Invalid(format!("a compressed PRC face type, {value}, stands inside the loop of a face")));
                }
                r.compressed_entity_type()?;
                another = value == NEW_LOOP;
                break;
            }
            let curve = self.read_curve(r, ctx)?;
            self.coedges.push(curve);
            sides += 1;
            vertex_loop &= sides == 1 && self.is_degenerate_line(curve);
        }
        self.loops.push(Loop { first_coedge, coedge_count: sides, orientation_with_surface: orientation });
        Ok((vertex_loop, another))
    }

    fn is_degenerate_line(&self, curve: i32) -> bool {
        let c = self.curves[curve as usize];
        if c.kind != CurveKind::Line || c.start < 0 || c.end < 0 {
            return false;
        }
        (self.vertices[c.end as usize] - self.vertices[c.start as usize]).length() < self.point_tolerance
    }

    // ---- NURBS surfaces

    /// A compressed NURBS surface (`CompressedNurbs`): the degrees, how
    /// many knots each way and their multiplicities (a multiplicity that
    /// repeats the one before is not stored), whether it closes, the widths
    /// of the control point numbers, the control points, the knot vectors
    /// and, when rational, the weights. The number of control points each
    /// way is the sum of the multiplicities less the degree less one (issue
    /// #663).
    fn read_compressed_nurbs(&mut self, r: &mut BitReader, ctx: &mut Context) -> Result<Nurbs> {
        let degree_u = r.bits(5)? as usize;
        let degree_v = r.bits(5)? as usize;
        let stored_u = r.bits(16)? as usize;
        let multiplicities_u = self.read_multiplicities(r, ctx, stored_u, multiplicity_bits(degree_u))?;
        let stored_v = r.bits(16)? as usize;
        let multiplicities_v = self.read_multiplicities(r, ctx, stored_v, multiplicity_bits(degree_v))?;
        let closed_u = r.bool()?;
        let closed_v = r.bool()?;
        let bits_iso_min = r.bits(20)?;
        let bits_rest = r.bits(20)?;
        let count_u = control_point_count(&multiplicities_u, degree_u)?;
        let count_v = control_point_count(&multiplicities_v, degree_v)?;
        // Each control point takes a few bits at the least: nothing is
        // allocated on the announced size alone.
        let points = count_u as u64 * count_v as u64;
        if points > MAX_CONTROL_POINTS {
            return Err(Error::Limit(format!("a compressed PRC surface announces {count_u} by {count_v} control points")));
        }
        ctx.count(r, points as i64, 2)?;
        let control_points = self.read_control_points(r, ctx, count_u, count_v, bits_iso_min, bits_rest)?;
        let knots_u = read_knot_vector(r, ctx, &multiplicities_u)?;
        let knots_v = read_knot_vector(r, ctx, &multiplicities_v)?;
        let weights = if r.bool()? { Some(read_weights(r, points as usize)?) } else { None };
        ctx.charge(points * 24 + (knots_u.len() + knots_v.len()) as u64 * 8 + if weights.is_some() { points * 8 } else { 0 })?;
        Ok(Nurbs { degree_u, degree_v, knots_u, knots_v, count_u, count_v, control_points, weights, closed_u, closed_v, grid: Default::default() })
    }

    /// The multiplicities of a direction: for each knot a flag that says the
    /// multiplicity is the one before (not stored; for the first, 1), else
    /// the multiplicity itself.
    fn read_multiplicities(&self, r: &mut BitReader, ctx: &mut Context, count: usize, bits: u32) -> Result<Vec<u32>> {
        if count < 2 {
            return Err(Error::Invalid(format!("a compressed PRC surface has {count} knots in a direction; it needs two at least")));
        }
        ctx.count(r, count as i64, 1)?;
        let mut m: Vec<u32> = Vec::with_capacity(count);
        for i in 0..count {
            let v = if r.bool()? { if i > 0 { m[i - 1] } else { 1 } } else { r.bits(bits)? };
            m.push(v);
        }
        Ok(m)
    }

    /// The control points: the corner, the rest of the first row (the v
    /// direction) and of the first column (u) as steps from the one before,
    /// then each other point as a correction to the fourth corner of the
    /// parallelogram that the three points before it make (draft
    /// 7.9.20.6.3.1), in the local frame of the two steps or as plain
    /// coordinates by its type.
    fn read_control_points(&self, r: &mut BitReader, ctx: &mut Context, count_u: usize, count_v: usize, bits_iso_min: u32, bits_rest: u32) -> Result<Vec<P3>> {
        let tolerance = self.tolerance / 5.0;
        let corner = generated::read_vector3_d(r, ctx)?;
        let mut points = vec![P3::ZERO; count_u * count_v];
        points[0] = P3::of(&corner);
        for j in 1..count_v {
            points[j] = points[j - 1] + P3::of_array(r.point_vbn(bits_iso_min + 1, tolerance)?);
        }
        for i in 1..count_u {
            points[i * count_v] = points[(i - 1) * count_v] + P3::of_array(r.point_vbn(bits_iso_min + 1, tolerance)?);
        }
        let width = bits_rest + 1;
        for i in 1..count_u {
            for j in 1..count_v {
                let kind = r.bits(2)?;
                let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
                match kind {
                    1 => z = r.double_vbn(width, tolerance)?,
                    2 => {
                        x = r.double_vbn(width, tolerance)?;
                        y = r.double_vbn(width, tolerance)?;
                    }
                    3 => {
                        x = r.double_vbn(width, tolerance)?;
                        y = r.double_vbn(width, tolerance)?;
                        z = r.double_vbn(width, tolerance)?;
                    }
                    _ => {}
                }
                // The fourth corner of the parallelogram of the three points
                // before, plus the correction. A correction of type 1 (along
                // the normal only) or 2 (in the tangent plane only) is in the
                // draft's local frame: U the step along u at v − 1, N = U ×
                // V, axes U/|U|, N × U, N; one of type 3 is in plain
                // coordinates (Caly measured this on its corpus).
                let origin = points[(i - 1) * count_v + j - 1];
                let u = points[i * count_v + j - 1] - origin;
                let v = points[(i - 1) * count_v + j] - origin;
                let predicted = origin + u + v;
                points[i * count_v + j] = match kind {
                    0 => predicted,
                    3 => predicted + p3(x, y, z),
                    _ => predicted + local(u, v, x, y, z),
                };
            }
        }
        Ok(points)
    }

    // ---- the faces that carry one

    /// An iso NURBS face (`PRC_HCG_IsoNurbs`): its own record, not the
    /// common boundary of the iso faces. Every side that is not referred to
    /// is a new curve, stored or deduced (and numbered either way).
    fn read_iso_nurbs_face(&mut self, r: &mut BitReader, ctx: &mut Context, parts: &mut FaceParts) -> Result<()> {
        parts.orientation_with_shell = r.bool()?;
        let orientation_loop = r.bool()?;
        for _ in 0..3 {
            let b = r.bool()?;
            self.surface_data.push(if b { 1.0 } else { 0.0 });
        }
        parts.surface = self.nurbs.len() as i32;
        let n = self.read_compressed_nurbs(r, ctx)?;
        self.nurbs.push(n);
        // Four sides: each a curve stored before (an index), a circle, a
        // line deduced from the loop vertices (no data), or one of the
        // natural boundaries of the surface (issues #582, #666).
        let mut sides = [0i32; 4];
        let mut referenced = [false; 4];
        for side in 0..4 {
            if r.bool()? {
                referenced[side] = true;
                sides[side] = self.resolve_curve(r.bits(self.reference_bits)?)?;
            } else if r.bool()? {
                sides[side] = self.add_implicit_curve(CurveKind::IsoBoundary, side);
            } else if r.bool()? {
                sides[side] = self.read_iso_spline_circle(r)?;
            } else {
                sides[side] = self.add_implicit_curve(CurveKind::Implicit, side);
            }
        }
        // The vertex between two neighbouring sides is stored only when
        // neither of the two was stored before: vertex 3 between sides 3
        // and 0, vertex 0 between 0 and 1, vertex 1 between 1 and 2, vertex
        // 2 between 2 and 3.
        const BETWEEN: [usize; 8] = [3, 0, 0, 1, 1, 2, 2, 3];
        for v in 0..4 {
            let stored = !referenced[BETWEEN[2 * v]] && !referenced[BETWEEN[2 * v + 1]];
            let id = if stored { self.read_vertex(r)? } else { -1 };
            self.face_vertices.push(id);
        }
        parts.vertex_count = 4;
        let first_coedge = self.coedges.len();
        self.coedges.extend(sides);
        self.loops.push(Loop { first_coedge, coedge_count: 4, orientation_with_surface: orientation_loop });
        parts.trimmed = true;
        parts.loop_count = 1;
        Ok(())
    }
}

fn resolve(index: u32, iso_count: u32, iso: &[i32], ana: &[i32], what: &str) -> Result<i32> {
    if index < iso_count {
        if let Some(&id) = iso.get(index as usize) {
            return Ok(id);
        }
    } else if let Some(&id) = ana.get((index - iso_count) as usize) {
        return Ok(id);
    }
    Err(Error::Invalid(format!("a compressed PRC body refers to {what} {index}, which is not stored ({} stored by iso faces of {iso_count} announced, {} by ana faces)", iso.len(), ana.len())))
}

/// The number of bits a multiplicity takes: enough for the degree plus two
/// (draft 7.9.20.6.1).
fn multiplicity_bits(degree: usize) -> u32 {
    if degree != 0 { ((degree + 2) as f64).log2().ceil() as u32 } else { 2 }
}

fn control_point_count(multiplicities: &[u32], degree: usize) -> Result<usize> {
    let sum: i64 = multiplicities.iter().map(|&m| i64::from(m)).sum();
    let count = sum - degree as i64 - 1;
    if count < 1 || count > i64::from(i32::MAX) {
        return Err(Error::Invalid(format!("a compressed PRC surface has {count} control points in a direction")));
    }
    Ok(count as usize)
}

/// A correction in the local frame of the two steps before a control point
/// (as plain coordinates when the frame has no length).
pub fn local(u: P3, v: P3, x: f64, y: f64, z: f64) -> P3 {
    let normal = u.cross(v);
    let (lu, ln) = (u.length(), normal.length());
    if !(lu > 1e-12) || !(ln > 1e-12) {
        return p3(x, y, z);
    }
    let e1 = u / lu;
    let e3 = normal / ln;
    let e2 = e3.cross(e1);
    e1 * x + e2 * y + e3 * z
}

/// The knots of a direction (`CompressedKnotVector`): uniform (nothing
/// stored); or a form, a width and the values — the first and last
/// intervals when two are stored (pseudo-uniform), else the interior knots,
/// each as a step from the one before (the draft, 7.9.20.6.4.1). The first
/// and last distinct knots are 0 and 1. Returns the knots with their
/// multiplicities.
fn read_knot_vector(r: &mut BitReader, ctx: &mut Context, multiplicities: &[u32]) -> Result<Vec<f64>> {
    let distinct = multiplicities.len();
    let values: Vec<f64> = if r.bool()? {
        (0..distinct).map(|k| k as f64 / (distinct - 1) as f64).collect()
    } else {
        let interior_form = r.bool()?;
        let pseudo_uniform = !interior_form && r.bool()?;
        let bits = r.bits(6)?;
        let knot_tolerance = 1.0 / 2f64.powi(bits as i32 - 1);
        let stored = if pseudo_uniform { 2 } else { distinct.saturating_sub(2) };
        ctx.count(r, stored as i64, 1)?;
        let mut steps = Vec::with_capacity(stored);
        for _ in 0..stored {
            steps.push(if bits > 30 { r.double()? } else { r.double_vbn(bits + 1, knot_tolerance)? });
        }
        if pseudo_uniform { pseudo_uniform_values(steps[0], steps[1], distinct) } else { cumulative(&steps, distinct) }
    };
    let total: usize = multiplicities.iter().map(|&m| m as usize).sum();
    let mut knots = Vec::with_capacity(total);
    for (k, &m) in multiplicities.iter().enumerate() {
        for _ in 0..m {
            knots.push(values[k]);
        }
    }
    Ok(knots)
}

fn cumulative(steps: &[f64], distinct: usize) -> Vec<f64> {
    let mut values = vec![0.0; distinct];
    for k in 1..distinct - 1 {
        values[k] = values[k - 1] + steps[k - 1];
    }
    values[distinct - 1] = 1.0;
    values
}

fn pseudo_uniform_values(first: f64, last: f64, distinct: usize) -> Vec<f64> {
    let mut values = vec![0.0; distinct];
    values[distinct - 1] = 1.0;
    if distinct >= 3 {
        values[1] = first;
        values[distinct - 2] = 1.0 - last;
    }
    // The knots between the second and the last but one are evenly spaced.
    let end = distinct.saturating_sub(2);
    for (k, value) in values.iter_mut().enumerate().take(end).skip(2) {
        *value = first + (k - 1) as f64 * (1.0 - last - first) / (distinct - 3) as f64;
    }
    values
}

/// The weights (`CompressedWeights`): a width; plain doubles above 30, else
/// a tolerance and numbers of that width.
fn read_weights(r: &mut BitReader, count: usize) -> Result<Vec<f64>> {
    let bits = r.bits(6)?;
    let mut weights = Vec::with_capacity(count);
    if bits > 30 {
        for _ in 0..count {
            weights.push(r.double()?);
        }
    } else {
        let tolerance = r.double()?;
        for _ in 0..count {
            weights.push(r.double_vbn(bits + 1, tolerance)?);
        }
    }
    Ok(weights)
}

/// An uncompressed surface as a generic one: the analytic kinds with their
/// frame and radii, any other kind unsupported.
pub fn to_generic(s: &Surf) -> GenericSurface {
    let frame_of = |t: &generated::Transformation3DWithBit| Frame::of(t.transformation.as_deref());
    let (kind, frame, radius, radius2) = match &s.id {
        Some(Entity::SurfPlane(p)) => (GenericKind::Plane, Frame::of(Some(&p.transform)), 0.0, 0.0),
        Some(Entity::SurfCylinder(c)) => (GenericKind::Cylinder, frame_of(&c.transform), c.radius, 0.0),
        Some(Entity::SurfCone(c)) => (GenericKind::Cone, frame_of(&c.transform), c.radius, c.semi_angle),
        Some(Entity::SurfSphere(c)) => (GenericKind::Sphere, frame_of(&c.transform), c.radius, 0.0),
        Some(Entity::SurfTorus(t)) => (GenericKind::Torus, frame_of(&t.transform), t.major_radius, t.minor_radius),
        _ => (GenericKind::Unsupported, Frame::IDENTITY, 0.0, 0.0),
    };
    GenericSurface { kind, type_: s.id_type, frame, radius, radius2 }
}

// ---- the readers the generated code calls

/// A compressed solid body: a content body, the tolerance, the width of a
/// reference and the numbers of vertices and curves that belong to the iso
/// faces, then the shell or the connex entities with their faces, and a
/// `BaseTopology` for every face.
pub fn read_topo_brep_data_compress(r: &mut BitReader, ctx: &mut Context) -> Result<TopoBrepDataCompress> {
    ctx.enter("PRC_TYPE_TOPO_BrepDataCompress")?;
    let t = r.unsigned()?;
    ctx.expect(t, PRC_TYPE_TOPO_BrepDataCompress, "PRC_TYPE_TOPO_BrepDataCompress")?;
    generated::read_content_body(r, ctx)?;
    let tolerance = r.double()?;
    let reference_bits = r.bits_then_unsigned()?;
    let iso_vertices = r.unsigned_vbn(reference_bits)?;
    let iso_edges = r.unsigned_vbn(reference_bits)?;
    let mut reader = Reader::new(tolerance, reference_bits, iso_vertices, iso_edges)?;
    let faces = if r.bool()? { reader.read_shell(r, ctx)? } else { reader.read_connexes(r, ctx)? };
    if ctx.count(r, faces as i64, 1)? != reader.face_count() {
        return Err(Error::Invalid("a compressed PRC body counts its faces two ways".into()));
    }
    for _ in 0..faces {
        generated::read_base_topology(r, ctx)?;
    }
    ctx.leave();
    reader.result(ctx)
}

/// A single wire body in compressed form: a content body, the tolerance, a
/// flag nobody has explained (prc.json: "unknown") and one curve. Read
/// past, to keep in step: a wire is not drawn.
pub fn read_topo_single_wire_body_compress(r: &mut BitReader, ctx: &mut Context) -> Result<()> {
    ctx.enter("PRC_TYPE_TOPO_SingleWireBodyCompress")?;
    let t = r.unsigned()?;
    ctx.expect(t, PRC_TYPE_TOPO_SingleWireBodyCompress, "PRC_TYPE_TOPO_SingleWireBodyCompress")?;
    generated::read_content_body(r, ctx)?;
    let tolerance = r.double()?;
    r.bool()?;
    let mut reader = Reader::new(tolerance, 0, 0, 0)?;
    reader.curve_trimming_face = false;
    reader.read_curve(r, ctx)?;
    ctx.leave();
    Ok(())
}

/// The blend surface of type 4: prc-rs does not read it either (prc.json:
/// "not implemented"). A file with one cannot be followed to the end of
/// its geometry section.
pub fn read_surf_blend04(_r: &mut BitReader, _ctx: &mut Context) -> Result<()> {
    Err(Error::Invalid("a PRC blend surface of type 4 is not one this reader can read".into()))
}

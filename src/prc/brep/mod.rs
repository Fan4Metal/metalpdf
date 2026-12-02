//! The exact geometry of PRC (B-rep): bodies of faces on surfaces, bounded
//! by loops of curves, turned into triangles where a part has no
//! tessellation of its own. A port of Caly.Rendering.Scene3D's `Brep`
//! (C#, MIT; see THIRD_PARTY_LICENSES.md): compressed bodies are read by
//! hand (`compressed.rs`), uncompressed ones are put into the same plain
//! arrays (`convert.rs`), and one tessellator works on those.

// `!(x > 0.0)` is meant: it is true for NaN, which files can hold.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod compressed;
pub mod convert;
pub mod curves;
pub mod edges;
pub mod math;
pub mod nurbs;
pub mod repair;
pub mod styles;
pub mod surfaces;
pub mod tessellate;
pub mod tolerance;
pub mod triangulate;

use math::{Frame, P3};

/// Why a face could not be cut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    /// It names a side without ends of its own that no face has deduced
    /// yet: tried again once every face has been.
    Unresolved,
    /// Its numbers do not make what they say.
    Bad(&'static str),
}

pub type Cut<T> = std::result::Result<T, Fail>;

/// The kinds of curve a body keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CurveKind {
    Line,
    /// A circle, an arc, or a point on a circle: the flags say which.
    Circle,
    /// A cubic Hermite spline: its control points and tangents.
    HermiteSpline,
    /// Curves one after the other.
    Composite,
    /// A curve the file does not store: an iso face deduces its third and
    /// fourth sides from the first two and the vertex they share, an iso
    /// NURBS face the line between two of its loop vertices. It has a
    /// number all the same, which other faces may refer to; `data_start`
    /// is the face it belongs to and `data_count` the side (0–3).
    Implicit,
    /// A natural boundary of an iso NURBS surface (an iso-parametric curve
    /// of it): owner face and side as for `Implicit`.
    IsoBoundary,
    /// An arc of an ellipse or a circle of an uncompressed body: centre,
    /// the two half-axes, the first and last angle (11 numbers).
    Conic,
    /// A part of a parametric curve of an uncompressed body: its number in
    /// `Body::curve_nurbs`, the first and last parameter (3).
    NurbsCurve,
    /// A polyline of an uncompressed body: its points (3 numbers each).
    Polyline,
}

/// A circle with data of its own kind (`FULL` or a middle point), not the
/// general form.
pub const CURVE_PARTICULAR: u8 = 1;
/// A whole circle: centre and normal.
pub const CURVE_FULL: u8 = 2;
/// A general arc whose angle passes a half turn.
pub const CURVE_OVER_HALF_TURN: u8 = 4;
/// A composite curve that closes on itself.
pub const CURVE_CLOSED: u8 = 8;

/// A curve of a body: its kind, its end vertices (-1 when the face it
/// trims gives them), and its numbers in `Body::curve_data`
/// (`data_start`, `data_count`) or, for a composite curve, the curves it
/// is made of in `Body::composite_members`.
///
/// Data by kind: line — none; whole circle — centre, normal (6); circle
/// given by its middle point — that point (3); general arc — centre (3);
/// Hermite spline — the number of points n, then n − 2 inner points and n
/// tangents (1 + 3(n − 2) + 3n).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Curve {
    pub kind: CurveKind,
    pub start: i32,
    pub end: i32,
    pub data_start: usize,
    pub data_count: usize,
    pub flags: u8,
}

/// The kinds of face a compressed body stores (the compressed entity types
/// of its faces).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FaceKind {
    IsoPlane = 2,
    IsoCylinder = 3,
    IsoTorus = 4,
    IsoSphere = 5,
    IsoCone = 6,
    IsoNurbs = 7,
    AnaPlane = 8,
    AnaCylinder = 9,
    AnaTorus = 10,
    AnaSphere = 11,
    AnaCone = 12,
    AnaNurbs = 13,
    AnaGenericFace = 14,
}

impl FaceKind {
    pub fn of(value: u8) -> Option<FaceKind> {
        Some(match value {
            2 => FaceKind::IsoPlane,
            3 => FaceKind::IsoCylinder,
            4 => FaceKind::IsoTorus,
            5 => FaceKind::IsoSphere,
            6 => FaceKind::IsoCone,
            7 => FaceKind::IsoNurbs,
            8 => FaceKind::AnaPlane,
            9 => FaceKind::AnaCylinder,
            10 => FaceKind::AnaTorus,
            11 => FaceKind::AnaSphere,
            12 => FaceKind::AnaCone,
            13 => FaceKind::AnaNurbs,
            14 => FaceKind::AnaGenericFace,
            _ => return None,
        })
    }

    pub fn is_iso(self) -> bool {
        self <= FaceKind::IsoNurbs
    }
}

/// A loop of a face: a run of curves (`Body::coedges`) and how the loop
/// runs with the surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Loop {
    pub first_coedge: usize,
    pub coedge_count: usize,
    pub orientation_with_surface: bool,
}

/// A face of a body. An iso face has one loop of four sides; an ana face
/// has the loops the file lists, or none when the surface is not
/// trimmed. `surface_data` holds the numbers the kind stores (see
/// `Body::surface_data`); `surface` indexes the NURBS surface or the
/// generic surface of the kinds that have one, else -1; `first_vertex`,
/// `vertex_count` index `Body::face_vertices`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Face {
    pub kind: FaceKind,
    pub shell: usize,
    pub orientation_with_shell: bool,
    pub trimmed: bool,
    pub first_loop: usize,
    pub loop_count: usize,
    pub surface_data_start: usize,
    pub surface_data_count: usize,
    pub first_vertex: usize,
    pub vertex_count: usize,
    pub surface: i32,
    pub point_on_torus: P3,
    pub has_point_on_torus: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GenericKind {
    /// A surface of a kind this reader does not keep: the face is not drawn.
    Unsupported,
    Plane,
    Cylinder,
    Cone,
    Sphere,
    Torus,
}

/// The uncompressed surface a generic ana face lies on, as far as it is
/// kept: its frame, and for a cylinder or sphere its radius, for a cone
/// its radius and semi-angle, for a torus its major and minor radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenericSurface {
    pub kind: GenericKind,
    pub type_: u32,
    pub frame: Frame,
    pub radius: f64,
    pub radius2: f64,
}

/// A B-spline surface with its values rebuilt: the knots with their
/// multiplicities expanded, the control points (index `u * count_v + v`)
/// and the weights when it is rational.
#[derive(Clone, Debug, PartialEq)]
pub struct Nurbs {
    pub degree_u: usize,
    pub degree_v: usize,
    /// All the knots in u, a knot as many times as its multiplicity says
    /// (`count_u + degree_u + 1` of them).
    pub knots_u: Vec<f64>,
    pub knots_v: Vec<f64>,
    pub count_u: usize,
    pub count_v: usize,
    pub control_points: Vec<P3>,
    /// One weight for each control point, or none for a surface that is
    /// not rational.
    pub weights: Option<Vec<f64>>,
    pub closed_u: bool,
    pub closed_v: bool,
    /// The surface at a grid of parameters, made when a point is first
    /// looked for on it (`nurbs::invert`).
    pub grid: std::sync::OnceLock<Vec<P3>>,
}

/// A solid body as plain arrays: geometry only, no triangles. Vertices and
/// curves are numbered in the order they were stored; the references the
/// file makes are resolved to those numbers when read. (The name is the
/// one the generated code gives a hand-written reader's result.)
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TopoBrepDataCompress {
    /// The body's tolerance: compressed points are multiples of a
    /// hundredth of it.
    pub tolerance: f64,
    pub vertices: Vec<P3>,
    pub curves: Vec<Curve>,
    pub curve_data: Vec<f64>,
    pub composite_members: Vec<i32>,
    /// The curves of the loops, one run for each loop: numbers into
    /// `curves`.
    pub coedges: Vec<i32>,
    pub loops: Vec<Loop>,
    pub faces: Vec<Face>,
    /// The numbers of the faces in the order of their shells: the file
    /// stores the iso faces of a shell first, then says which kind each
    /// place of the shell holds. None when the order is not known (an
    /// uncompressed body, whose faces are kept in their own order, or
    /// flags that do not agree with the faces).
    pub faces_in_shell_order: Option<Vec<usize>>,
    /// The numbers a face stores of its surface, by kind: plane (iso or
    /// ana) — normal x, normal y, 1 when z is positive else 0; iso torus —
    /// 1 when its first circle is the major one; iso NURBS — the three
    /// booleans of the sense array; ana cylinder — a point on the axis,
    /// the axis direction (6); ana torus — centre, x axis, y axis (9); ana
    /// sphere — centre (3); ana cone — a point on the axis, the apex (6);
    /// the other kinds — nothing.
    pub surface_data: Vec<f64>,
    /// Vertices faces name: the one the deduced sides of an iso face share,
    /// or the loop vertices of an iso NURBS face (-1 where absent).
    pub face_vertices: Vec<i32>,
    pub generic_surfaces: Vec<GenericSurface>,
    /// The NURBS surfaces of the iso and ana NURBS faces (`Face::surface`
    /// indexes them).
    pub nurbs: Vec<Nurbs>,
    /// The parametric curves of the edges of an uncompressed body
    /// (`CurveKind::NurbsCurve`): B-splines in space, or the 2D B-splines of
    /// coedges on their faces' surfaces; none in a compressed one.
    pub curve_nurbs: Vec<curves::ParamCurve>,
    /// For each entry of `coedges`, whether the loop runs along its curve
    /// against the curve's own direction (an uncompressed body's coedge
    /// orientation); none for a compressed body, which keeps no such sense.
    pub coedge_reversed: Option<Vec<bool>>,
}

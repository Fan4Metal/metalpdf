//! Decodes a compressed tessellation (`PRC_TYPE_TESS_3D_Compressed`, ISO
//! 14739-1 7.8.9) in one pass: the triangles in the order the writer
//! walked them, each point where the writer rebuilt it, each triangle's
//! side, which says on which edges its neighbours hang. The writer stored
//! every new point in a frame built from points it had already
//! approximated and decided sides from them; a reader has to arrive at the
//! very same numbers, so the arithmetic follows the standard's own
//! operation for operation (doubles, lengths by the annex's routine, sums
//! in the order written): after a triangle whose points are in line the
//! result hangs on the last bit of earlier results. **Do not rearrange
//! it.** A port of Caly.Rendering.Scene3D's `PrcCompressedDecoder` and
//! `PrcBasis` (MIT), from the 2009 draft's 7.8.9 and annex and the PDF
//! Association's issues #727, #773, #540, #436.

// `!(x > 0.0)` and the like are meant: they are false for NaN, as the
// original's are.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

use std::collections::HashMap;

use super::manual::Tess3dCompressed;
use super::{Error, Result, Vec3};

/// `FLT_EPSILON`: below it a length is no length.
const EPSILON: f64 = 1.192_092_895_507_812_5e-7;

fn add(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: Vec3, b: Vec3) -> Vec3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn neg(a: Vec3) -> Vec3 {
    [-a[0], -a[1], -a[2]]
}

fn mul(a: Vec3, d: f64) -> Vec3 {
    [a[0] * d, a[1] * d, a[2] * d]
}

fn div(a: Vec3, d: f64) -> Vec3 {
    [a[0] / d, a[1] / d, a[2] / d]
}

fn dot(a: Vec3, b: Vec3) -> f64 {
    (a[0] * b[0]) + (a[1] * b[1]) + (a[2] * b[2])
}

fn cross(a: Vec3, b: Vec3) -> Vec3 {
    [(a[1] * b[2]) - (a[2] * b[1]), (a[2] * b[0]) - (a[0] * b[2]), (a[0] * b[1]) - (a[1] * b[0])]
}

/// The length of a vector: the square root, by Newton's iteration, of the
/// sum of its squares **stored in single precision**, as the annex has it.
fn length(v: Vec3) -> f64 {
    let sum = ((v[0] * v[0]) + (v[1] * v[1]) + (v[2] * v[2])) as f32;
    let squared = f64::from(sum);
    if !(squared > 0.0) || squared == f64::INFINITY {
        return if squared == 0.0 { 0.0 } else { squared };
    }
    // Start from the number with half the exponent (ilogb / 2, rounded
    // towards zero, as C's integer division).
    let exponent = ((squared.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    let half = exponent / 2;
    let mut x = f64::from_bits(((half + 1023) as u64) << 52);
    for _ in 0..100 {
        let next = 0.5 * (x + (squared / x));
        if next == x {
            break;
        }
        x = next;
    }
    x
}

/// A unit vector of `v`; `None` (the vector untouched by the caller) when
/// it is shorter than `EPSILON`.
fn unitize(v: &mut Vec3) -> bool {
    let l = length(*v);
    if !(l >= EPSILON) {
        return false;
    }
    *v = div(*v, l);
    true
}

/// The angle between two vectors, 0 to π.
fn angle_between(a: Vec3, b: Vec3) -> Option<f64> {
    let (la, lb) = (length(a), length(b));
    if !(la >= EPSILON) || !(lb >= EPSILON) {
        return None;
    }
    let mut d = dot(div(a, la), div(b, lb));
    if d > 1.0 - 1e-12 {
        d = 1.0;
    } else if d < -1.0 + 1e-12 {
        d = -1.0;
    }
    Some(d.acos())
}

/// Two axes completing `x` to a right-handed frame (`MakeOrthoRep`): the
/// success and the `y` and `z` as they stand when it ends.
fn make_ortho_rep(mut x: Vec3) -> (bool, Vec3, Vec3) {
    if !unitize(&mut x) {
        return (false, [0.0; 3], [0.0; 3]);
    }
    let mut y = [0.0, 1.0, 0.0];
    let mut z = cross(x, y);
    if !unitize(&mut z) {
        y = [1.0, 0.0, 0.0];
        z = cross(x, y);
        if !unitize(&mut z) {
            return (false, y, z);
        }
    }
    y = cross(z, x);
    let ok = unitize(&mut y);
    (ok, y, z)
}

/// The sine of an angle of the first quarter turn: four terms of its
/// series, taken as a cosine past an eighth of a turn (7.8.9.4).
fn sin(a: f64) -> f64 {
    if a > std::f64::consts::FRAC_PI_4 { cos_series(std::f64::consts::FRAC_PI_2 - a) } else { sin_series(a) }
}

fn cos(a: f64) -> f64 {
    if a > std::f64::consts::FRAC_PI_4 { sin_series(std::f64::consts::FRAC_PI_2 - a) } else { cos_series(a) }
}

fn sin_series(a: f64) -> f64 {
    let a2 = a * a;
    a * (1.0 - (a2 / 6.0) * (1.0 - (a2 / 20.0) * (1.0 - (a2 / 42.0))))
}

fn cos_series(a: f64) -> f64 {
    let a2 = a * a;
    1.0 - (a2 / 2.0) * (1.0 - (a2 / 12.0) * (1.0 - (a2 / 30.0)))
}

/// The bits the standard stores an unsigned integer in
/// (`GetNumberOfBitsUsedToStoreUnsignedInteger`): 1, 1, 2, 3, 3, 4…
fn bits_to_store(value: usize) -> u32 {
    let mut bits = 1;
    let mut reach = 1usize;
    while value > reach {
        reach *= 2;
        bits += 1;
    }
    bits
}

/// What a compressed tessellation decodes to.
#[derive(Debug, Default)]
pub struct Geometry {
    /// In the order the points were made.
    pub points: Vec<Vec3>,
    /// Three points a triangle, in the order treated, each wound so that
    /// its front is the side of its normal.
    pub corners: Vec<u32>,
    /// The stored normals; empty when they are to be calculated.
    pub normals: Vec<Vec3>,
    /// Per corner, its normal, `None` for one to calculate.
    pub corner_normals: Vec<Option<u32>>,
    /// Per corner, its colour (red lowest, alpha highest), `None` where the
    /// face has none; empty when the tessellation has no colours on points.
    pub corner_colors: Vec<Option<u32>>,
    /// Points placed with made axes after a flat triangle.
    pub made_frames: usize,
}

fn invalid(what: &str) -> Error {
    Error::Invalid(format!("a compressed tessellation of the PRC model cannot be decoded: {what}"))
}

#[derive(Clone, Copy)]
struct Gate {
    lower: u32,
    higher: u32,
    far: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PointNormals {
    Unseen,
    One,
    Several,
}

struct Decoder<'a> {
    tess: &'a Tess3dCompressed,
    point_count: usize,
    stored: bool,
    tolerance: f64,
    g: Geometry,
    edges: HashMap<(u32, u32), u8>,
    stack: Vec<Gate>,
    flag: usize,
    reference: usize,
    points: usize,
    stored_point: usize,
    bit: usize,
    angle: usize,
    point_state: Vec<PointNormals>,
    last_normal: Vec<u32>,
    normals_of_point: Vec<usize>,
    previous_normal: Vec<Option<u32>>,
    face_normal: Vec<Option<u32>>,
    angle_step: f64,
    color_at: usize,
    color_broken: bool,
}

/// Decodes the tessellation; an error when its arrays contradict each
/// other or are not used up exactly.
pub fn decode(tess: &Tess3dCompressed) -> Result<Geometry> {
    let triangles = tess.triangle_count();
    if !tess.points.len().is_multiple_of(3) {
        return Err(invalid("its point array is not made of triples"));
    }
    let point_count = tess.points.len() / 3;
    let stored = !tess.must_recalculate_normals;
    if tess.edge_status.len() < triangles {
        return Err(invalid("it has fewer neighbour flags than triangles"));
    }
    if !stored && tess.normal_is_reversed.len() < triangles {
        return Err(invalid("it has fewer orientation bits than triangles"));
    }
    if stored && (!(1..=16).contains(&tess.normal_angle_bits) || !tess.normal_angles.len().is_multiple_of(2)) {
        return Err(invalid("its normal angles are not pairs of 1 to 16 bits"));
    }
    if !(tess.tolerance > 0.0) || !tess.tolerance.is_finite() {
        return Err(invalid("its tolerance is not a length"));
    }
    let normal_capacity = tess.normal_angles.len() / 2;
    let mut d = Decoder {
        tess,
        point_count,
        stored,
        tolerance: tess.tolerance,
        g: Geometry {
            points: vec![[0.0; 3]; point_count],
            corners: vec![0; triangles * 3],
            normals: Vec::with_capacity(if stored { normal_capacity } else { 0 }),
            corner_normals: vec![None; triangles * 3],
            corner_colors: if tess.point_colors.is_empty() { Vec::new() } else { vec![None; triangles * 3] },
            made_frames: 0,
        },
        edges: HashMap::with_capacity(triangles * 2),
        stack: Vec::new(),
        flag: 0,
        reference: 0,
        points: 0,
        stored_point: 0,
        bit: 0,
        angle: 0,
        point_state: if stored { vec![PointNormals::Unseen; point_count] } else { Vec::new() },
        last_normal: if stored { vec![0; point_count] } else { Vec::new() },
        normals_of_point: if stored { vec![0; point_count] } else { Vec::new() },
        previous_normal: if stored { vec![None; normal_capacity] } else { Vec::new() },
        face_normal: if stored { vec![None; tess.face_count.max(1)] } else { Vec::new() },
        angle_step: if stored { std::f64::consts::FRAC_PI_2 / f64::from((1u32 << tess.normal_angle_bits) - 1) } else { 0.0 },
        color_at: 0,
        color_broken: false,
    };
    d.run()?;
    Ok(d.g)
}

impl Decoder<'_> {
    fn at(&self, p: u32) -> Vec3 {
        self.g.points[p as usize]
    }

    fn run(&mut self) -> Result<()> {
        let tess = self.tess;
        let origin = if tess.has_origin { [f64::from(tess.origin[0]), f64::from(tess.origin[1]), f64::from(tess.origin[2])] } else { [0.0; 3] };
        for t in 0..tess.triangle_count() {
            // The points in listing order: the entering edge by increasing
            // point, then the apex.
            let (first, second, third);
            match self.pop_gate() {
                None => {
                    // A seed: the first from the origin, the second from the
                    // first, the third from the middle of both.
                    let (a, new_a) = self.next_point()?;
                    if new_a {
                        let p = add(origin, self.take_offsets()?);
                        self.g.points[a as usize] = p;
                    }
                    let (b, new_b) = self.next_point()?;
                    if new_b {
                        let p = add(self.at(a), self.take_offsets()?);
                        self.g.points[b as usize] = p;
                    }
                    let (c, new_c) = self.next_point()?;
                    if new_c {
                        let p = add(mul(add(self.at(a), self.at(b)), 0.5), self.take_offsets()?);
                        self.g.points[c as usize] = p;
                    }
                    first = a.min(b);
                    second = a.max(b);
                    third = c;
                }
                Some(gate) => {
                    first = gate.lower;
                    second = gate.higher;
                    let (c, new_c) = self.next_point()?;
                    if new_c {
                        let p = self.apex(self.at(first), self.at(second), self.at(gate.far))?;
                        self.g.points[c as usize] = p;
                    }
                    third = c;
                }
            }
            if first == second || third == first || third == second {
                return Err(invalid("a triangle names a point twice"));
            }
            self.add_edge(first, second);
            self.add_edge(first, third);
            self.add_edge(second, third);
            // Which side its front is on: said outright when normals are
            // to be calculated, else found from the first corner's normal.
            let reversed = if self.stored { self.read_normals(t, first, second, third)? } else { tess.normal_is_reversed.get(t) };
            if !self.g.corner_colors.is_empty() && !self.color_broken {
                self.read_colors(t);
            }
            // Left hangs on the first point, right on the second; the
            // other way round when reversed. Right is pushed first, so that
            // left is treated next.
            let status = tess.edge_status[t] & 3;
            let (left, right) = if reversed { (second, first) } else { (first, second) };
            if status & 1 != 0 && self.edge_count(right, third) < 2 {
                self.push(right, third, left);
            }
            if status & 2 != 0 && self.edge_count(left, third) < 2 {
                self.push(left, third, right);
            }
            // Wound so that its front is the side of its normal.
            let c = t * 3;
            self.g.corners[c] = first;
            if reversed {
                self.g.corners[c + 1] = second;
                self.g.corners[c + 2] = third;
            } else {
                self.g.corners[c + 1] = third;
                self.g.corners[c + 2] = second;
                self.g.corner_normals.swap(c + 1, c + 2);
                if !self.g.corner_colors.is_empty() {
                    self.g.corner_colors.swap(c + 1, c + 2);
                }
            }
        }
        // Everything used up, nothing still waited for.
        while let Some(gate) = self.stack.pop() {
            if self.edge_count(gate.lower, gate.higher) < 2 {
                return Err(invalid("a neighbour is announced and never given"));
            }
        }
        if self.flag != tess.point_is_reference.len() || self.reference != tess.point_references.len() || self.points != self.point_count {
            return Err(invalid("its points are not used up by its triangles"));
        }
        if self.stored && (self.bit != tess.normal_bits.len() || self.angle != tess.normal_angles.len()) {
            return Err(invalid("its normals are not used up by its triangles"));
        }
        if !self.g.corner_colors.is_empty() && (self.color_broken || self.color_at != tess.point_colors.len()) {
            // Colours that do not come out even are left out.
            self.g.corner_colors.clear();
        }
        Ok(())
    }

    /// The next point of the walk: a new one, or one already made.
    fn next_point(&mut self) -> Result<(u32, bool)> {
        let tess = self.tess;
        if self.flag >= tess.point_is_reference.len() {
            return Err(invalid("its triangles need more points than it has"));
        }
        let is_reference = tess.point_is_reference.get(self.flag);
        self.flag += 1;
        if !is_reference {
            if self.points >= self.point_count {
                return Err(invalid("its triangles need more points than it has"));
            }
            self.points += 1;
            return Ok(((self.points - 1) as u32, true));
        }
        let Some(&value) = tess.point_references.get(self.reference) else { return Err(invalid("its triangles need more points than it has")) };
        self.reference += 1;
        if value < 0 || value as usize >= self.points {
            return Err(invalid("a triangle refers to a point that is not made yet"));
        }
        Ok((value as u32, false))
    }

    /// The stored triple of the next new point, as lengths.
    fn take_offsets(&mut self) -> Result<Vec3> {
        let s = &self.tess.points;
        let at = self.stored_point;
        if at + 3 > s.len() {
            return Err(invalid("its triangles need more points than it has"));
        }
        self.stored_point += 3;
        Ok(mul([f64::from(s[at]), f64::from(s[at + 1]), f64::from(s[at + 2])], self.tolerance))
    }

    /// A new point across a gate edge (7.8.9.2, the frame as files have
    /// it: issue #773). Origin at the middle of the edge; X from its later
    /// point to its earlier; Z across the plane of the triangle before; Y
    /// towards that triangle's third point. When that triangle is flat the
    /// axes are made from X alone, kept on the third point's side.
    fn apex(&mut self, lower: Vec3, higher: Vec3, far: Vec3) -> Result<Vec3> {
        let o = mul(add(lower, higher), 0.5);
        let mut x = sub(lower, higher);
        if !unitize(&mut x) {
            return Err(invalid("a point is placed from an edge without length"));
        }
        let to_far = sub(far, o);
        let mut z = cross(x, to_far);
        let mut fine = unitize(&mut z);
        let mut y = cross(z, x);
        fine &= unitize(&mut y);
        if !fine {
            self.g.made_frames += 1;
            let (ok, _, made_z) = make_ortho_rep(x);
            if !ok {
                return Err(invalid("a point is placed from an edge without length"));
            }
            z = made_z;
            // Only Z is kept of the made axes: Y is Z ^ X with the edge's
            // own X, as for any other edge (MakeOrthoRep's own Y differs in
            // the last bits, which grow into whole tolerances).
            y = cross(z, x);
            if !unitize(&mut y) {
                return Err(invalid("a point is placed from an edge without length"));
            }
            if dot(to_far, y) < 0.0 {
                y = neg(y);
                z = neg(z);
            }
        }
        let offsets = self.take_offsets()?;
        Ok(add(add(add(o, mul(x, offsets[0])), mul(y, offsets[1])), mul(z, offsets[2])))
    }

    /// The normals of a triangle's corners (7.8.9.3, 7.8.9.4); whether the
    /// triangle is reversed: whether its first corner's normal is against
    /// the cross product from the middle of its first edge (#727, #540).
    fn read_normals(&mut self, t: usize, first: u32, second: u32, third: u32) -> Result<bool> {
        let tess = self.tess;
        let (pf, ps, pt) = (self.at(first), self.at(second), self.at(third));
        let face = tess.triangle_faces[t];
        let c = t * 3;
        let first_normal;
        if face >= 0 && (face as usize) < tess.is_face_planar.len() && tess.is_face_planar.get(face as usize) {
            // One normal for the face, stored with the first corner of its first triangle.
            let f = face as usize;
            if f >= self.face_normal.len() {
                return Err(invalid("a triangle is of a face it does not have"));
            }
            if self.face_normal[f].is_none() {
                self.face_normal[f] = Some(self.corner(first, pf, ps, pt)?);
            }
            first_normal = self.face_normal[f].expect("set");
            self.g.corner_normals[c] = Some(first_normal);
            self.g.corner_normals[c + 1] = Some(first_normal);
            self.g.corner_normals[c + 2] = Some(first_normal);
        } else {
            first_normal = self.corner(first, pf, ps, pt)?;
            self.g.corner_normals[c] = Some(first_normal);
            let n = self.corner(second, pf, ps, pt)?;
            self.g.corner_normals[c + 1] = Some(n);
            let n = self.corner(third, pf, ps, pt)?;
            self.g.corner_normals[c + 2] = Some(n);
        }
        let derived = cross(sub(pt, mul(add(pf, ps), 0.5)), sub(ps, pf));
        let normal = self.g.normals[first_normal as usize];
        Ok(dot(derived, normal) < 0.0)
    }

    /// The normal of one corner: read, referred to, or the point's only one.
    fn corner(&mut self, point: u32, pf: Vec3, ps: Vec3, pt: Vec3) -> Result<u32> {
        let p = point as usize;
        match self.point_state[p] {
            PointNormals::Unseen => {
                let several = self.read_bit()?;
                let normal = self.read_normal(pf, ps, pt)?;
                self.point_state[p] = if several { PointNormals::Several } else { PointNormals::One };
                self.previous_normal[normal as usize] = None;
                self.last_normal[p] = normal;
                self.normals_of_point[p] = 1;
                Ok(normal)
            }
            PointNormals::One => Ok(self.last_normal[p]),
            PointNormals::Several => {
                if !self.read_bit()? {
                    let normal = self.read_normal(pf, ps, pt)?;
                    self.previous_normal[normal as usize] = Some(self.last_normal[p]);
                    self.last_normal[p] = normal;
                    self.normals_of_point[p] += 1;
                    return Ok(normal);
                }
                // A reference counts back from the normal stored last.
                let count = self.normals_of_point[p];
                let width = bits_to_store(count - 1);
                let mut back = 0usize;
                for i in 0..width {
                    if self.read_bit()? {
                        back |= 1 << i;
                    }
                }
                if back >= count {
                    return Err(invalid("a corner refers to a normal its point does not have"));
                }
                let mut found = self.last_normal[p];
                for _ in 0..back {
                    found = self.previous_normal[found as usize].ok_or_else(|| invalid("a corner refers to a normal its point does not have"))?;
                }
                Ok(found)
            }
        }
    }

    /// The colours of a triangle's corners (7.8.9.6): for every corner of
    /// a face that has colours on its points, five bytes: whether there is
    /// an alpha, red, green, blue and alpha.
    fn read_colors(&mut self, t: usize) {
        let tess = self.tess;
        let c = t * 3;
        let face = tess.triangle_faces[t];
        let flags = &tess.is_point_color_on_face;
        let on = if tess.has_faces { face >= 0 && (face as usize) < flags.len() && flags.get(face as usize) } else { !flags.is_empty() && flags.get(0) };
        if !on {
            return;
        }
        let colors = &tess.point_colors;
        if self.color_at + 15 > colors.len() {
            self.color_broken = true;
            return;
        }
        for corner in 0..3 {
            let at = self.color_at;
            let alpha = if colors[at] != 0 { u32::from(colors[at + 4]) } else { 255 };
            self.g.corner_colors[c + corner] = Some(u32::from(colors[at + 1]) | (u32::from(colors[at + 2]) << 8) | (u32::from(colors[at + 3]) << 16) | (alpha << 24));
            self.color_at += 5;
        }
    }

    fn read_bit(&mut self) -> Result<bool> {
        if self.bit >= self.tess.normal_bits.len() {
            return Err(invalid("its normals end before its triangles"));
        }
        let b = self.tess.normal_bits.get(self.bit);
        self.bit += 1;
        Ok(b)
    }

    /// A stored normal in the frame of the triangle (7.8.9.4): X from the
    /// corner nearest a right angle; Z the triangle's normal, made from X
    /// when the triangle is flat, reversed when the bit says so; Y
    /// completes them.
    fn read_normal(&mut self, pf: Vec3, ps: Vec3, pt: Vec3) -> Result<u32> {
        let reversed = self.read_bit()?;
        let x_reversed = self.read_bit()?;
        let y_reversed = self.read_bit()?;
        let angles = &self.tess.normal_angles;
        if self.angle + 2 > angles.len() {
            return Err(invalid("its normals end before its triangles"));
        }
        let theta = f64::from(angles[self.angle]) * self.angle_step;
        let phi = f64::from(angles[self.angle + 1]) * self.angle_step;
        self.angle += 2;
        let (mut v1, mut v2, mut v3) = (sub(ps, pf), sub(pt, pf), sub(pt, ps));
        // All three made unit vectors, whatever the first gives.
        let f1 = unitize(&mut v1);
        let f2 = unitize(&mut v2);
        let f3 = unitize(&mut v3);
        let fine = f1 & f2 & f3;
        let mut x = v3;
        let mut z = cross(v1, v2);
        if fine {
            let a1 = angle_between(v1, v2).unwrap_or(0.0);
            let a2 = angle_between(v3, neg(v1)).unwrap_or(0.0);
            let a3 = angle_between(neg(v2), neg(v3)).unwrap_or(0.0);
            let half = std::f64::consts::FRAC_PI_2;
            let (t1, t2, t3) = ((a1 - half).abs(), (a2 - half).abs(), (a3 - half).abs());
            if t1 < t2 && t1 < t3 {
                // The draft prints V3 here, as for the next case: a misprint.
                x = v1;
                z = cross(v1, v2);
            } else if t2 < t3 {
                x = v3;
                z = neg(cross(v3, v1));
            } else {
                x = neg(v2);
                z = cross(v2, v3);
            }
        }
        if !unitize(&mut z) {
            z = make_ortho_rep(x).2;
        }
        if reversed {
            z = neg(z);
        }
        let mut y = cross(z, x);
        if !unitize(&mut y) {
            let (_, my, mz) = make_ortho_rep(x);
            y = my;
            z = mz;
        }
        let cx = cos(theta) * cos(phi);
        let cy = sin(theta) * cos(phi);
        let cz = sin(phi);
        let n = add(add(mul(x, if x_reversed { -cx } else { cx }), mul(y, if y_reversed { -cy } else { cy })), mul(z, cz));
        if self.g.normals.len() >= self.previous_normal.len() {
            return Err(invalid("its normals end before its triangles"));
        }
        self.g.normals.push(n);
        Ok((self.g.normals.len() - 1) as u32)
    }

    fn pop_gate(&mut self) -> Option<Gate> {
        while let Some(gate) = self.stack.pop() {
            if self.edge_count(gate.lower, gate.higher) < 2 {
                return Some(gate);
            }
        }
        None
    }

    fn push(&mut self, a: u32, b: u32, far: u32) {
        self.stack.push(if a < b { Gate { lower: a, higher: b, far } } else { Gate { lower: b, higher: a, far } });
    }

    fn edge_count(&self, a: u32, b: u32) -> u8 {
        let key = if a < b { (a, b) } else { (b, a) };
        self.edges.get(&key).copied().unwrap_or(0)
    }

    fn add_edge(&mut self, a: u32, b: u32) {
        let key = if a < b { (a, b) } else { (b, a) };
        let count = self.edges.entry(key).or_insert(0);
        *count = count.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_annex_length_is_close_to_the_true_one() {
        for v in [[3.0, 4.0, 0.0], [1.0, 1.0, 1.0], [1e-3, 2e-3, 0.0], [12345.0, -678.0, 9.0]] {
            let exact = dot(v, v).sqrt();
            assert!((length(v) - exact).abs() <= exact * 1e-6, "{v:?}: {} vs {exact}", length(v));
        }
        assert_eq!(length([0.0; 3]), 0.0);
        assert_eq!(bits_to_store(0), 1);
        assert_eq!(bits_to_store(1), 1);
        assert_eq!(bits_to_store(2), 2);
        assert_eq!(bits_to_store(3), 3);
        assert_eq!(bits_to_store(5), 4);
    }

    #[test]
    fn the_series_match_sine_and_cosine() {
        for i in 0..=90 {
            let a = f64::from(i) * std::f64::consts::FRAC_PI_2 / 90.0;
            // Four terms of the series: within a few millionths at π/4.
            assert!((sin(a) - a.sin()).abs() < 1e-5 && (cos(a) - a.cos()).abs() < 1e-5, "{a}");
        }
    }
}

//! How the primitives of a tessellated face are laid out: a face says
//! which kinds it has by the bits of `used_entities_flag` and how many of
//! each in its triangulated data, kind after kind from the lowest bit (for
//! triangles one number; for fans and strips their number, then each one's
//! number of points). After Caly.Rendering.Scene3D's `PrcFaceLayout` (MIT).

use super::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Triangle,
    /// A first point and a run: two neighbours of the run and the first.
    Fan,
    /// A run: every three neighbours.
    Strip,
}

/// One primitive and where its indices are in the tessellation's
/// `triangulated_index_array`: per point, a normal index (unless the
/// primitive has one normal, or the tessellation stores none), the
/// texture coordinate indices of a textured primitive, the point index.
#[derive(Clone, Copy, Debug)]
pub struct Primitive {
    pub shape: Shape,
    pub point_count: usize,
    pub start: usize,
    /// Where the index of the one normal is.
    pub shared_normal: Option<usize>,
    pub first_point: usize,
    /// Indices a point.
    pub stride: usize,
    pub normal_per_point: bool,
    /// The normal of a point's group is that of a whole triangle.
    pub normal_per_triangle: bool,
    pub texture_indices: usize,
}

impl Primitive {
    pub fn index_count(&self) -> usize {
        self.first_point - self.start + self.point_count * self.stride
    }

    pub fn triangle_count(&self) -> usize {
        if self.shape == Shape::Triangle { 1 } else { self.point_count.saturating_sub(2) }
    }
}

const TRIANGLE_KINDS: u32 = 0x0002 | 0x0020 | 0x0200 | 0x2000;
const FAN_KINDS: u32 = 0x0004 | 0x0040 | 0x0400 | 0x4000;
const ONE_NORMAL_KINDS: u32 = 0x00F0 | 0xF000;
const TEXTURED_KINDS: u32 = 0xFF00;
/// Polyfaces, which the format reserves.
const UNUSED_KINDS: u32 = 0x1111;
/// On a fan's or strip's point count: planar, one normal.
const SINGLE_NORMAL: u32 = 0x4000_0000;
const POINT_COUNT_MASK: u32 = 0x3FFF_FFFF;

fn next(data: &[u32], at: &mut usize) -> Result<u32> {
    let v = *data.get(*at).ok_or_else(|| Error::Invalid("a face of a PRC tessellation names more primitives than it gives sizes for".into()))?;
    *at += 1;
    Ok(v)
}

fn polyfaces() -> Error {
    Error::Invalid("a face of a PRC tessellation uses polyfaces, which the format reserves".into())
}

/// The number of point indices of all the primitives of a face.
pub fn point_count(flags: u32, data: &[u32]) -> Result<i64> {
    let mut points = 0i64;
    let mut at = 0;
    for bit in 0..16 {
        let kind = 1u32 << bit;
        if flags & kind == 0 {
            continue;
        }
        if kind & UNUSED_KINDS != 0 {
            return Err(polyfaces());
        }
        let count = next(data, &mut at)?;
        if kind & TRIANGLE_KINDS != 0 {
            points += 3 * i64::from(count);
            continue;
        }
        for _ in 0..count {
            points += i64::from(next(data, &mut at)? & POINT_COUNT_MASK);
        }
    }
    Ok(points)
}

/// The primitives of a face in the order of their indices, from `start`
/// in the index array; `normals_stored`: the tessellation stores normal
/// indices; `texture_indices`: per point of a textured primitive.
pub fn primitives(flags: u32, data: &[u32], start: usize, normals_stored: bool, texture_indices: usize) -> Result<Vec<Primitive>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut cursor = start;
    for bit in 0..16 {
        let kind = 1u32 << bit;
        if flags & kind == 0 {
            continue;
        }
        if kind & UNUSED_KINDS != 0 {
            return Err(polyfaces());
        }
        let count = next(data, &mut at)?;
        let triangles = kind & TRIANGLE_KINDS != 0;
        let one_normal = kind & ONE_NORMAL_KINDS != 0;
        let texture = if kind & TEXTURED_KINDS != 0 { texture_indices } else { 0 };
        for _ in 0..count {
            let mut points = 3usize;
            let mut single = one_normal;
            if !triangles {
                // "With one normal" has a single one only when flagged so.
                let size = next(data, &mut at)?;
                single = one_normal && size & SINGLE_NORMAL != 0;
                points = (size & POINT_COUNT_MASK) as usize;
            }
            let shared = single && normals_stored;
            let per_point = !single && normals_stored;
            let p = Primitive {
                shape: if triangles {
                    Shape::Triangle
                } else if kind & FAN_KINDS != 0 {
                    Shape::Fan
                } else {
                    Shape::Strip
                },
                point_count: points,
                start: cursor,
                shared_normal: shared.then_some(cursor),
                first_point: cursor + usize::from(shared),
                stride: usize::from(per_point) + texture + 1,
                normal_per_point: per_point,
                normal_per_triangle: per_point && one_normal,
                texture_indices: texture,
            };
            cursor += p.index_count();
            out.push(p);
            if out.len() > 1 << 26 {
                return Err(Error::Limit("a face of a PRC tessellation has too many primitives".into()));
            }
        }
    }
    Ok(out)
}

//! Line sets and point sets (ECMA-363 9.6.2, 9.6.3): a declaration, then
//! continuation blocks that add one position at a time, each with the
//! lines (or points) that end there.
//!
//! The standard leaves the predictions to the reader; what is here is what
//! the Universal 3D Sample Software does (`CIFXLineSetDecoder`,
//! `CIFXPointSetDecoder`), its oddities included, since that is what wrote
//! the files: a line's colour is predicted as the sum of the colours used
//! at the split position times their number, a point's as the colour of
//! the point numbered like the split position made a unit vector; the
//! signs of a colour difference are read in the context of a normal's.
//! A port of Caly.Rendering.Scene3D's `U3DDocument.Sets` (MIT).

use std::collections::HashMap;

use super::bits::{Bits, Contexts, STATIC_FULL};
use super::mesh::{MAX_LAYERS, Shading};
use super::{Error, Result};
use crate::scene3d::{Mesh, Part, Primitive};

const SET_SHADING_ID: u32 = 1;
const NUM_NEW_FACES: u32 = 1;
const POSITION_DIFF_SIGNS: u32 = 20;
const POSITION_DIFF_MAG_X: u32 = 21;
const POSITION_DIFF_MAG_Y: u32 = 22;
const POSITION_DIFF_MAG_Z: u32 = 23;
const TEX_COORD_DIFF_SIGNS: u32 = 32;
const TEX_COORD_DIFF_MAG_U: u32 = 33;
const TEX_COORD_DIFF_MAG_V: u32 = 34;
const TEX_COORD_DIFF_MAG_S: u32 = 35;
const TEX_COORD_DIFF_MAG_T: u32 = 36;
const TEX_COORD_DUP_TYPE: u32 = 39;
const NUM_LOCAL_NORMALS: u32 = 40;
const NORMAL_DIFF_SIGNS: u32 = 41;
const NORMAL_DIFF_MAG_X: u32 = 42;
const NORMAL_DIFF_MAG_Y: u32 = 43;
const NORMAL_DIFF_MAG_Z: u32 = 44;
const NORMAL_LOCAL_INDEX: u32 = 45;
const VERT_COLOR_DUP_TYPE: u32 = 56;
const VERTEX_COLOR_DIFF_MAG_R: u32 = 60;
const VERTEX_COLOR_DIFF_MAG_G: u32 = 61;
const VERTEX_COLOR_DIFF_MAG_B: u32 = 62;
const VERTEX_COLOR_DIFF_MAG_A: u32 = 63;

/// Most positions and primitives a set may have.
const MAX_POSITIONS: usize = 20_000_000;
const MAX_PRIMITIVES: usize = 20_000_000;

/// A line or point set as declared.
#[derive(Clone, Debug)]
pub struct SetDeclaration {
    pub name: String,
    /// Line segments, two ends each; otherwise points.
    pub lines: bool,
    pub primitive_count: u32,
    pub position_count: u32,
    pub tex_coord_count: u32,
    pub shadings: Vec<Shading>,
    pub position_quant: f32,
    pub diffuse_quant: f32,
}

impl SetDeclaration {
    fn what(&self) -> &'static str {
        if self.lines { "line" } else { "point" }
    }
}

/// The declaration block (9.6.2.1, 9.6.3.1).
pub fn declaration(r: &mut Bits, lines: bool) -> Result<SetDeclaration> {
    let name = r.string()?;
    let what = if lines { "line" } else { "point" };
    r.u32()?; // chain index
    r.u32()?; // reserved
    let primitive_count = r.u32()?;
    let position_count = r.u32()?;
    r.u32()?; // normal count
    r.u32()?; // diffuse colour count
    r.u32()?; // specular colour count
    let tex_coord_count = r.u32()?;
    let count = r.u32()?;
    if u64::from(count) > r.remaining_bytes() / 12 {
        return Err(Error::Truncated(format!("U3D {what} set '{name}' declares more shadings than its block holds")));
    }
    let mut shadings = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let attributes = r.u32()?;
        let layers = r.u32()? as usize;
        if layers > MAX_LAYERS {
            return Err(Error::Invalid(format!("U3D {what} set '{name}' has {layers} texture layers in a shading")));
        }
        for _ in 0..layers {
            r.u32()?; // texture coordinate dimensions
        }
        r.u32()?; // original shading id
        shadings.push(Shading { diffuse: attributes & 1 != 0, specular: attributes & 2 != 0, layers });
    }
    r.u32()?; // position quality factor
    r.u32()?; // normal quality factor
    r.u32()?; // texture coordinate quality factor
    let position_quant = r.f32()?;
    r.f32()?; // normal inverse quant
    r.f32()?; // texture coordinate inverse quant
    let diffuse_quant = r.f32()?;
    // The specular quant, three reserved values and the skeleton follow: nothing shown.
    Ok(SetDeclaration { name, lines, primitive_count, position_count, tex_coord_count, shadings, position_quant, diffuse_quant })
}

/// The mesh of a set from its continuation blocks in file order; `None`
/// when it has no primitive. Its slots are its shadings.
pub fn build(declaration: &SetDeclaration, blocks: &[&[u8]], contexts: &mut Contexts, no_compression: bool) -> Result<Option<Mesh>> {
    let d = declaration;
    let (name, what) = (d.name.as_str(), d.what());
    if blocks.is_empty() || d.primitive_count == 0 || d.position_count == 0 {
        return Ok(None);
    }
    let invalid = |m: String| Error::Invalid(format!("U3D {what} set '{name}': {m}"));
    if d.position_count as usize > MAX_POSITIONS || d.primitive_count as usize > MAX_PRIMITIVES {
        return Err(Error::Limit(format!("U3D {what} set '{name}' declares {} positions and {} {what}s, more than the limit allows", d.position_count, d.primitive_count)));
    }
    let ends = if d.lines { 2 } else { 1 };
    // A position costs several coded values, a primitive a few: what the
    // blocks hold bounds what is allocated for a file that declares more.
    let bits: usize = blocks.iter().map(|b| b.len() * 8).sum();
    let max_positions = (d.position_count as usize).min(bits);
    let max_primitives = (d.primitive_count as usize).min(bits);

    let mut positions: Vec<[f32; 3]> = Vec::with_capacity(max_positions.min(1 << 20));
    // A primitive's ends: position and colour (-1 none); its shading.
    let mut end_position: Vec<u32> = Vec::new();
    let mut end_color: Vec<i32> = Vec::new();
    let mut shading_of: Vec<u32> = Vec::new();
    // Lines only: the ends that meet at each position, as lists threaded through `next_end`.
    let mut first_end: Vec<i32> = Vec::new();
    let mut next_end: Vec<i32> = Vec::new();
    let mut colors: Vec<[f32; 4]> = Vec::new();
    let mut any_color = false;

    'blocks: for data in blocks {
        let mut r = Bits::new(data, contexts, no_compression);
        r.string()?;
        r.u32()?; // chain index
        let (start, end) = (r.u32()?, r.u32()?);
        if start as usize != positions.len() || end < start {
            // A block that does not carry on where the last one stopped
            // cannot be placed; it and what follows are left out.
            break 'blocks;
        }
        if end as usize > max_positions {
            return Err(invalid(format!("a block ends at position {end}; the set declares {}, or its blocks cannot hold as many", d.position_count)));
        }
        for current in start..end {
            let split = r.compressed_u32(STATIC_FULL + current.max(1))?;
            let signs = r.compressed_u8(POSITION_DIFF_SIGNS)?;
            let dx = r.compressed_u32(POSITION_DIFF_MAG_X)?;
            let dy = r.compressed_u32(POSITION_DIFF_MAG_Y)?;
            let dz = r.compressed_u32(POSITION_DIFF_MAG_Z)?;
            let mut from = [0.0f32; 3];
            if current > 0 {
                from = *positions.get(split as usize).filter(|_| split < current).ok_or_else(|| invalid(format!("position {current} placed from position {split}, which does not exist yet")))?;
            }
            let q = d.position_quant;
            let step = |sign: u8, magnitude: u32| if signs & sign != 0 { -q * magnitude as f32 } else { q * magnitude as f32 };
            positions.push([from[0] + step(1, dx), from[1] + step(2, dy), from[2] + step(4, dz)]);
            if d.lines {
                first_end.push(-1);
            }

            // Normals: read past, lines and points are drawn without light.
            let local_normals = r.compressed_u32(NUM_LOCAL_NORMALS)?;
            if u64::from(local_normals) > r.remaining_bytes() * 8 + 64 {
                return Err(Error::Truncated(format!("U3D {what} set '{name}' gives position {current} {local_normals} normals, more than its block holds")));
            }
            for _ in 0..local_normals {
                r.compressed_u8(NORMAL_DIFF_SIGNS)?;
                r.compressed_u32(NORMAL_DIFF_MAG_X)?;
                r.compressed_u32(NORMAL_DIFF_MAG_Y)?;
                r.compressed_u32(NORMAL_DIFF_MAG_Z)?;
            }

            let local = r.compressed_u32(NUM_NEW_FACES)? as usize;
            if local > max_primitives - shading_of.len() {
                return Err(invalid(format!("more {what}s than it declares, or than its blocks can hold")));
            }
            let first_of_update = shading_of.len();
            for _ in 0..local {
                let shading_id = r.compressed_u32(SET_SHADING_ID)?;
                let shading = *d.shadings.get(shading_id as usize).ok_or_else(|| invalid(format!("a {what} with shading {shading_id}; the set declares {}", d.shadings.len())))?;
                if d.lines {
                    let other = r.compressed_u32(STATIC_FULL + current)?;
                    if other >= current {
                        return Err(invalid(format!("position {current} joined to position {other}, which does not exist yet")));
                    }
                    end_position.extend([other, current]);
                } else {
                    end_position.push(current);
                }
                for _ in 0..ends {
                    r.compressed_u32(NORMAL_LOCAL_INDEX)?;
                    let mut color = -1;
                    if shading.diffuse {
                        if r.compressed_u8(VERT_COLOR_DUP_TYPE)? == 0 {
                            let signs = r.compressed_u8(NORMAL_DIFF_SIGNS)?;
                            let dr = r.compressed_u32(VERTEX_COLOR_DIFF_MAG_R)?;
                            let dg = r.compressed_u32(VERTEX_COLOR_DIFF_MAG_G)?;
                            let db = r.compressed_u32(VERTEX_COLOR_DIFF_MAG_B)?;
                            let da = r.compressed_u32(VERTEX_COLOR_DIFF_MAG_A)?;
                            let mut predicted = [0.0f32; 4];
                            if current > 0 && !colors.is_empty() && !shading_of.is_empty() {
                                if d.lines {
                                    predicted = predict_line_color(first_end[split as usize], &next_end, &end_color, &colors);
                                } else if let Some(&c) = end_color.get(split as usize).filter(|&&c| c >= 0 && (split as usize) < shading_of.len()) {
                                    predicted = predict_point_color(colors[c as usize]);
                                }
                            }
                            let q = d.diffuse_quant;
                            let step = |sign: u8, magnitude: u32| if signs & sign != 0 { -q * magnitude as f32 } else { q * magnitude as f32 };
                            colors.push([predicted[0] + step(1, dr), predicted[1] + step(2, dg), predicted[2] + step(4, db), predicted[3] + step(8, da)]);
                        }
                        // New, or the one added last once more.
                        color = colors.len() as i32 - 1;
                        any_color |= color >= 0;
                    }
                    if shading.specular && r.compressed_u8(VERT_COLOR_DUP_TYPE)? == 0 {
                        r.compressed_u8(NORMAL_DIFF_SIGNS)?;
                        for context in [VERTEX_COLOR_DIFF_MAG_R, VERTEX_COLOR_DIFF_MAG_G, VERTEX_COLOR_DIFF_MAG_B, VERTEX_COLOR_DIFF_MAG_A] {
                            r.compressed_u32(context)?;
                        }
                    }
                    if d.tex_coord_count > 0 {
                        for _ in 0..shading.layers {
                            if r.compressed_u8(TEX_COORD_DUP_TYPE)? == 0 {
                                r.compressed_u8(TEX_COORD_DIFF_SIGNS)?;
                                for context in [TEX_COORD_DIFF_MAG_U, TEX_COORD_DIFF_MAG_V, TEX_COORD_DIFF_MAG_S, TEX_COORD_DIFF_MAG_T] {
                                    r.compressed_u32(context)?;
                                }
                            }
                        }
                    }
                    end_color.push(color);
                }
                shading_of.push(shading_id);
            }
            // The lines of this position take part in predictions from the next position on.
            if d.lines {
                next_end.resize(end_position.len(), -1);
                for end in first_of_update * 2..shading_of.len() * 2 {
                    let position = end_position[end] as usize;
                    next_end[end] = first_end[position];
                    first_end[position] = end as i32;
                }
            }
        }
    }
    if shading_of.is_empty() {
        return Ok(None);
    }

    // Vertices by position and colour; primitives grouped by shading.
    let mut vertex_of: HashMap<(u32, i32), u32> = HashMap::new();
    let mut mesh = Mesh { primitive: if d.lines { Primitive::Lines } else { Primitive::Points }, ..Default::default() };
    let mut order: Vec<usize> = (0..shading_of.len()).collect();
    order.sort_by_key(|&i| shading_of[i]);
    for (n, &i) in order.iter().enumerate() {
        let slot = shading_of[i];
        if mesh.parts.last().is_none_or(|p| p.slot != slot) {
            mesh.parts.push(Part { slot, start: (n * ends) as u32, count: 0 });
        }
        for e in 0..ends {
            let key = (end_position[i * ends + e], if any_color { end_color[i * ends + e] } else { -1 });
            let next = vertex_of.len() as u32;
            let v = *vertex_of.entry(key).or_insert_with(|| {
                let p = positions[key.0 as usize];
                mesh.positions.push(if p.iter().all(|v| v.is_finite()) { p } else { [0.0; 3] });
                if any_color {
                    let c = colors.get(key.1 as usize).copied().unwrap_or([1.0; 4]);
                    mesh.colors.push(c.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
                }
                next
            });
            mesh.indices.push(v);
        }
        if let Some(p) = mesh.parts.last_mut() {
            p.count += ends as u32;
        }
    }
    mesh.normals = vec![[0.0; 3]; mesh.positions.len()];
    Ok(Some(mesh))
}

/// The colours the lines met so far use at the split position, added up,
/// and the sum multiplied by their number (not divided: the sample
/// software's arithmetic, kept because it wrote the files).
fn predict_line_color(mut end: i32, next_end: &[i32], end_color: &[i32], colors: &[[f32; 4]]) -> [f32; 4] {
    let mut predicted = [0.0f32; 4];
    let mut count = 0.0;
    while end >= 0 {
        let color = end_color[end as usize];
        if color >= 0 {
            count += 1.0;
            for (k, p) in predicted.iter_mut().enumerate() {
                *p += colors[color as usize][k];
            }
        }
        end = next_end[end as usize];
    }
    predicted.map(|p| p * count)
}

/// The colour of the point numbered like the split position, its red,
/// green and blue made a unit vector.
fn predict_point_color(c: [f32; 4]) -> [f32; 4] {
    let length = (c[0] * c[0] + c[1] * c[1] + c[2] * c[2]).sqrt();
    if length > 0.0 { [c[0] / length, c[1] / length, c[2] / length, c[3]] } else { [0.0, 0.0, 0.0, c[3]] }
}

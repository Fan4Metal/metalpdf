//! Tessellations as meshes of the scene: the triangles of every primitive
//! of every face, with vertices that carry position, normal and colour
//! together, grouped by material slot (a face's style). In a plain
//! tessellation a corner is several indices, each into its own array and
//! multiplied by its elements' size (3 for points and normals; ISO 14739-1
//! 7.8.5, issue #810); a compressed one is decoded first. Normals are
//! stored or calculated: triangles meeting at a point within the crease
//! angle share one there. After Caly.Rendering.Scene3D's `PrcMesher` and
//! `PrcCompressedMesher` (MIT); texture coordinates are not carried yet.

use std::collections::HashMap;

use super::compressed;
use super::face_layout::{self, Shape};
use super::generated::{Tess3d, TessFace};
use super::manual::Tess3dCompressed;
use super::{Error, Result};
use crate::scene3d::{Mesh, emit};

/// The graphics a face gives its triangles: its style (an index into the
/// file structure's styles plus one) and its behaviour bits; `over`, what
/// an occurrence says of the face, as a number its caller gives (from 1;
/// 0 for nothing): faces that differ only in it have slots of their own,
/// which the caller gives the occurrence's appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FaceGraphics {
    pub style: u32,
    pub behavior: u32,
    pub over: u32,
}

impl FaceGraphics {
    /// A face that names a style, or that an occurrence says something
    /// of, has a slot of its own.
    fn has_slot(&self) -> bool {
        self.style != 0 || self.over != 0
    }
}

/// What an occurrence says of face `face`: 0 for nothing.
fn over_of(overrides: &[u32], face: usize) -> u32 {
    overrides.get(face).copied().unwrap_or(0)
}

/// A tessellation as a mesh; `slots[i]` is what material slot `i + 1`
/// stands for (slot 0: triangles without a style, which take the look of
/// what shows the tessellation).
pub struct Meshed {
    pub mesh: Option<Mesh>,
    pub slots: Vec<FaceGraphics>,
    pub has_colors: bool,
}

/// The behaviour of a face that has none stored: shown.
const SHOWN_BY_DEFAULT: u32 = 1;

fn invalid(m: &str) -> Error {
    Error::Invalid(m.into())
}

/// The styles of a plain tessellation's faces, each once, in face order:
/// one for a face, or one a primitive (ISO 14739-1, 7.8.6.1).
/// `overrides`, when not empty, has per face what an occurrence says of it.
pub fn plain_slots(tess: &Tess3d, overrides: &[u32]) -> Result<Vec<FaceGraphics>> {
    let mut seen = std::collections::HashSet::new();
    let mut slots = Vec::new();
    for (f, face) in tess.face_tessellation_data.iter().enumerate() {
        let styles = &face.line_attributes;
        let over = over_of(overrides, f);
        let primitives = if styles.len() <= 1 { usize::from(styles.len() == 1 || over != 0) } else { primitive_count(face, styles.len())? };
        for entity in 0..primitives {
            let g = FaceGraphics { style: styles.get(entity).copied().unwrap_or(0), behavior: face.behavior, over };
            if g.has_slot() && seen.insert(g) {
                slots.push(g);
            }
        }
    }
    Ok(slots)
}

fn texture_indices(face: &TessFace) -> usize {
    face.number_of_textured_coordinate_indices.min(1 << 20) as usize
}

fn primitive_count(face: &TessFace, most: usize) -> Result<usize> {
    Ok(face_layout::primitives(face.used_entities_flag, &face.triangulateddata, 0, false, texture_indices(face))?.len().min(most))
}

fn slot_of(face: &TessFace, entity: usize, over: u32, slot_of_style: &HashMap<FaceGraphics, u32>) -> u32 {
    let styles = &face.line_attributes;
    let style = match styles.len() {
        0 => 0,
        1 => styles[0],
        _ => styles.get(entity).copied().unwrap_or(0),
    };
    let g = FaceGraphics { style, behavior: face.behavior, over };
    if g.has_slot() { slot_of_style.get(&g).copied().unwrap_or(0) } else { 0 }
}

fn hidden(slot: u32, hidden: &[bool]) -> bool {
    slot > 0 && (slot as usize) <= hidden.len() && hidden[slot as usize - 1]
}

/// Where each face's indices start: the face says so "as if normal
/// indices were stored" (7.8.5.1); when normals are to be calculated
/// every face starts earlier, the faces following each other in the
/// order of the starts they give.
fn face_starts(tess: &Tess3d) -> Result<Vec<usize>> {
    let faces = &tess.face_tessellation_data;
    if !tess.must_calculate_normals {
        return Ok(faces.iter().map(|f| f.start_triangulated as usize).collect());
    }
    let mut order: Vec<usize> = (0..faces.len()).collect();
    order.sort_by_key(|&f| (faces[f].start_triangulated, f));
    let mut starts = vec![0usize; faces.len()];
    let mut cursor = 0usize;
    let limit = tess.triangulated_index_array.len();
    for f in order {
        starts[f] = cursor;
        for p in face_layout::primitives(faces[f].used_entities_flag, &faces[f].triangulateddata, 0, false, texture_indices(&faces[f]))? {
            cursor += p.index_count();
            if cursor > limit {
                break;
            }
        }
    }
    Ok(starts)
}

/// An index of the file, which counts the values of an array, as an
/// index of its elements.
fn scaled(index: u32, size: u32, count: usize, what: &str) -> Result<i64> {
    let element = index / size;
    if !index.is_multiple_of(size) || element as usize >= count {
        return Err(Error::Invalid(format!("a PRC tessellation has a {what} index ({index}) that is not one of its {count} {what}s")));
    }
    Ok(i64::from(element))
}

/// A plain tessellation (`PRC_TYPE_TESS_3D`) as a mesh, the slots marked
/// in `hidden_slots` left out; `overrides` as for `plain_slots`.
pub fn plain(tess: &Tess3d, hidden_slots: &[bool], overrides: &[u32]) -> Result<Meshed> {
    let coordinates = &tess.tessellation_coordinates.coordinates;
    let normal_coordinates = &tess.normal_coordinates;
    let indices = &tess.triangulated_index_array;
    let point_count = coordinates.len() / 3;
    let normal_count = normal_coordinates.len() / 3;
    let normals_stored = !tess.must_calculate_normals;
    let starts = face_starts(tess)?;
    let slots = plain_slots(tess, overrides)?;
    let slot_of_style: HashMap<FaceGraphics, u32> = slots.iter().enumerate().map(|(i, g)| (*g, i as u32 + 1)).collect();
    let mut any_color = false;
    let mut used = 0usize;
    let mut corner_point = Vec::new();
    let mut corner_normal = Vec::new();
    let mut corner_color = Vec::new();
    let mut triangle_slot = Vec::new();
    for (f, face) in tess.face_tessellation_data.iter().enumerate() {
        let colors: &[u32] = face.vertex_color_data.as_ref().map_or(&[], |v| &v.colors);
        any_color |= !colors.is_empty();
        let mut point_of_face = 0usize;
        for (entity, p) in face_layout::primitives(face.used_entities_flag, &face.triangulateddata, starts[f], normals_stored, texture_indices(face))?.into_iter().enumerate() {
            if p.start + p.index_count() > indices.len() {
                return Err(invalid("a face of a PRC tessellation refers to indices past the end of its index array"));
            }
            used += p.index_count();
            if used > indices.len() {
                return Err(invalid("the faces of a PRC tessellation use more indices than it has"));
            }
            let slot = slot_of(face, entity, over_of(overrides, f), &slot_of_style);
            if hidden(slot, hidden_slots) {
                // Its points still count: the vertex colours are in the order of all of them.
                point_of_face += p.point_count;
                continue;
            }
            let shared = match p.shared_normal {
                Some(at) => scaled(indices[at], 3, normal_count, "normal")?,
                None => -1,
            };
            for t in 0..p.triangle_count() {
                // In the order that keeps the front: a strip turns the
                // other way at every second triangle.
                let (a, b, c) = match p.shape {
                    Shape::Fan => (0, t + 1, t + 2),
                    Shape::Strip if t % 2 == 1 => (t + 1, t, t + 2),
                    Shape::Strip => (t, t + 1, t + 2),
                    Shape::Triangle => (0, 1, 2),
                };
                triangle_slot.push(slot);
                for point in [a, b, c] {
                    let group = p.first_point + point * p.stride;
                    let mut at = group;
                    let mut normal = shared;
                    if p.normal_per_point {
                        // A whole triangle's normal sits with its first point.
                        let normal_at = if p.normal_per_triangle { p.first_point + t * p.stride } else { group };
                        normal = scaled(indices[normal_at], 3, normal_count, "normal")?;
                        at += 1;
                    }
                    at += p.texture_indices;
                    corner_point.push(scaled(indices[at], 3, point_count, "point")? as u32);
                    corner_normal.push(normal);
                    let color_at = point_of_face + point;
                    corner_color.push(colors.get(color_at).copied());
                }
            }
            point_of_face += p.point_count;
        }
    }
    if triangle_slot.is_empty() && !hidden_slots.is_empty() {
        return Ok(Meshed { mesh: None, slots, has_colors: any_color });
    }
    let points: Vec<[f64; 3]> = coordinates.as_chunks::<3>().0.to_vec();
    let normals: Vec<[f64; 3]> = normal_coordinates.as_chunks::<3>().0.to_vec();
    let crease = if tess.must_calculate_normals { tess.crease_angle } else { 0.0 };
    let mesh = emit(&points, &normals, &corner_point, &mut corner_normal, &corner_color, &triangle_slot, slots.len(), crease, any_color);
    Ok(Meshed { mesh: Some(mesh), slots, has_colors: any_color })
}

/// The graphics of every triangle of a compressed tessellation: a style
/// stored when the first triangle of a face is met, or one for every
/// triangle of a face that has several (7.8.9.6).
fn compressed_graphics(tess: &Tess3dCompressed, overrides: &[u32]) -> Vec<Option<FaceGraphics>> {
    let face_count = tess.face_count.max(1);
    let mut style_of_face: Vec<Option<u32>> = vec![None; face_count];
    let several = &tess.is_multiple_line_attribute_on_face;
    let styles = &tess.line_attributes;
    let mut cursor = 0usize;
    let mut out = Vec::with_capacity(tess.triangle_faces.len());
    for &f in &tess.triangle_faces {
        // One that says it has no faces still stores what is said per face once.
        let face = if tess.has_faces { f } else { 0 };
        if face < 0 || face as usize >= face_count {
            out.push(None);
            continue;
        }
        let face = face as usize;
        let mut next = || {
            let s = styles.get(cursor).copied().map_or(0, u32::from);
            cursor += 1;
            s
        };
        let style = if face < several.len() && several.get(face) {
            next()
        } else {
            match style_of_face[face] {
                Some(s) => s,
                None => {
                    let s = next();
                    style_of_face[face] = Some(s);
                    s
                }
            }
        };
        let behavior = tess.behaviors.get(face).map_or(SHOWN_BY_DEFAULT, |&b| u32::from(b));
        out.push(Some(FaceGraphics { style, behavior, over: over_of(overrides, face) }));
    }
    out
}

pub fn compressed_slots(tess: &Tess3dCompressed, overrides: &[u32]) -> Vec<FaceGraphics> {
    let mut seen = std::collections::HashSet::new();
    compressed_graphics(tess, overrides).into_iter().flatten().filter(|g| g.has_slot() && seen.insert(*g)).collect()
}

/// A compressed tessellation as a mesh; `overrides` as for `plain_slots`.
pub fn compressed(tess: &Tess3dCompressed, hidden_slots: &[bool], overrides: &[u32]) -> Result<Meshed> {
    let g = compressed::decode(tess)?;
    let slots = compressed_slots(tess, overrides);
    let slot_of_style: HashMap<FaceGraphics, u32> = slots.iter().enumerate().map(|(i, g)| (*g, i as u32 + 1)).collect();
    let graphics = compressed_graphics(tess, overrides);
    let colored = !g.corner_colors.is_empty();
    let mut corner_point = Vec::with_capacity(g.corners.len());
    let mut corner_normal = Vec::with_capacity(g.corners.len());
    let mut corner_color = Vec::with_capacity(if colored { g.corners.len() } else { 0 });
    let mut triangle_slot = Vec::with_capacity(g.corners.len() / 3);
    for (t, of_triangle) in graphics.iter().enumerate().take(g.corners.len() / 3) {
        let slot = of_triangle.filter(FaceGraphics::has_slot).and_then(|x| slot_of_style.get(&x).copied()).unwrap_or(0);
        if hidden(slot, hidden_slots) {
            continue;
        }
        for k in 0..3 {
            let c = t * 3 + k;
            corner_point.push(g.corners[c]);
            corner_normal.push(g.corner_normals[c].map_or(-1, i64::from));
            corner_color.push(if colored { g.corner_colors[c] } else { None });
        }
        triangle_slot.push(slot);
    }
    if triangle_slot.is_empty() && !hidden_slots.is_empty() {
        return Ok(Meshed { mesh: None, slots, has_colors: colored });
    }
    let crease = if tess.must_recalculate_normals { tess.crease_angle } else { 0.0 };
    let mesh = emit(&g.points, &g.normals, &corner_point, &mut corner_normal, &corner_color, &triangle_slot, slots.len(), crease, colored);
    Ok(Meshed { mesh: Some(mesh), slots, has_colors: colored })
}

/// A body cut from its exact geometry as a mesh. `graphics`, when given,
/// has the graphics of each face of the body: the faces with a style are
/// the mesh's material slots after the first, each graphics once in the
/// order of the faces, as for a tessellation; the others are in slot 0.
/// `scale` takes the body's coordinates to the file's.
pub fn brep(body: &super::brep::tessellate::BodyMesh, graphics: Option<&[FaceGraphics]>, scale: f64) -> Meshed {
    let mut slots: Vec<FaceGraphics> = Vec::new();
    let mut face_slot: Vec<u32> = Vec::new();
    if let Some(graphics) = graphics {
        let mut slot_of: HashMap<FaceGraphics, u32> = HashMap::new();
        face_slot = graphics.iter().map(|g| {
            if !g.has_slot() {
                return 0;
            }
            *slot_of.entry(*g).or_insert_with(|| {
                slots.push(*g);
                slots.len() as u32
            })
        }).collect();
    }
    let triangle_slot: Vec<u32> = body.triangle_faces.iter().map(|&f| face_slot.get(f).copied().unwrap_or(0)).collect();
    if triangle_slot.is_empty() {
        return Meshed { mesh: None, slots, has_colors: false };
    }
    let points: Vec<[f64; 3]> = body.points.as_chunks::<3>().0.iter().map(|p| [p[0] * scale, p[1] * scale, p[2] * scale]).collect();
    let normals: Vec<[f64; 3]> = body.normals.as_chunks::<3>().0.to_vec();
    let mut corner_normal: Vec<i64> = body.corners.iter().map(|&c| i64::from(c)).collect();
    let colors = vec![None; body.corners.len()];
    let mesh = emit(&points, &normals, &body.corners, &mut corner_normal, &colors, &triangle_slot, slots.len(), 0.0, false);
    Meshed { mesh: Some(mesh), slots, has_colors: false }
}

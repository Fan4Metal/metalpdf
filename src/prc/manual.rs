//! The structures read by hand rather than by `generated.rs`: the vertex
//! colours (their number follows from the face or wire, not the file) and
//! the compressed tessellation (fields of widths the file gives). The
//! order and encoding of the fields is prc.json's (prc-rs, MIT), with what
//! it corrects of the ISO text (PDF Association issues #427, #436, #705,
//! #727); after Caly.Rendering.Scene3D (MIT).

use super::bits::{self, BitReader};
use super::context::{Bits, Context, check_count, read_bit_counted_unsigned_integers, read_floats};
use super::types::PRC_TYPE_TESS_3D_Compressed;
use super::Result;
// The exact geometry's hand-written readers, for the generated code.
pub use super::brep::TopoBrepDataCompress;
pub use super::brep::compressed::{read_surf_blend04, read_topo_brep_data_compress, read_topo_single_wire_body_compress};

/// One colour per point of a face, RGBA with red in the low byte (opaque
/// when the file has no alpha), in the order of the face's point indices;
/// empty when the file has none, and for wires.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VertexColors {
    pub colors: Vec<u32>,
}

/// The first colour, then for every further point "the same" or a colour.
pub fn read_vertex_colors(r: &mut BitReader, ctx: &mut Context) -> Result<VertexColors> {
    ctx.enter("VertexColors")?;
    let rgba = r.bool()?;
    let segment = ctx.inside_wire && r.bool()?;
    ctx.set_wire_segment_color(segment);
    let optimized = r.bool()?;
    let mut colors = Vec::new();
    if !optimized {
        let bits = if rgba { 32 } else { 24 };
        let keep = !ctx.inside_wire;
        let pack = |v: u32| if rgba { v.swap_bytes() } else { (v << 8).swap_bytes() | 0xFF00_0000 };
        // The first colour is there even when nothing has a point.
        let mut color = pack(r.bits(bits)?);
        let remaining = ctx.count(r, ctx.vertex_color_count() - 1, 1)?;
        if keep {
            ctx.charge((remaining as u64 + 1) * 4)?;
            colors.reserve(remaining + 1);
            colors.push(color);
        }
        for _ in 0..remaining {
            if !r.bool()? {
                color = pack(r.bits(bits)?);
            }
            if keep {
                colors.push(color);
            }
        }
    }
    ctx.leave();
    Ok(VertexColors { colors })
}

/// The texture coordinates of a compressed tessellation as the file has them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompressedTexture {
    /// Per textured corner met: whether its coordinates refer to earlier
    /// ones of its point.
    pub bits: Bits,
    pub references: Vec<u32>,
    /// The coordinates that are not references.
    pub parameters: Vec<f32>,
}

/// A compressed tessellation (`PRC_TYPE_TESS_3D_Compressed`) as the file
/// has it; the mesh is rebuilt when a body shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tess3dCompressed {
    pub is_calculated: bool,
    pub has_faces: bool,
    /// The length one step of a stored point integer stands for.
    pub tolerance: f64,
    /// From version 7031: the middle of the bounding box.
    pub has_origin: bool,
    pub origin: [f32; 3],
    /// Three integers a stored point.
    pub points: Vec<i32>,
    /// Per triangle: 0x1 a right neighbour, 0x2 a left one.
    pub edge_status: Vec<u8>,
    /// Per triangle, its face.
    pub triangle_faces: Vec<i32>,
    /// The highest face index, plus one.
    pub face_count: usize,
    /// Per point the traversal meets: whether it is one met before.
    pub point_is_reference: Bits,
    /// For each point that is a reference, which.
    pub point_references: Vec<i32>,
    pub must_recalculate_normals: bool,
    /// Normals to be calculated: a bit a triangle.
    pub normal_is_reversed: Bits,
    pub crease_angle: f64,
    /// Stored normals: the bits an angle is quantised to.
    pub normal_angle_bits: u32,
    /// Stored normals: how each normal is stored.
    pub normal_bits: Bits,
    /// Stored normals: two quantised angles a stored normal.
    pub normal_angles: Vec<u16>,
    /// Stored normals: a bit a face.
    pub is_face_planar: Bits,
    /// A bit a face (one in all without faces); none when there are no colours.
    pub is_point_color_on_face: Bits,
    pub point_colors: Vec<u8>,
    /// A bit a face; none when no face has several styles.
    pub is_multiple_line_attribute_on_face: Bits,
    pub line_attributes: Vec<u16>,
    pub texture: Option<CompressedTexture>,
    /// With a texture: a bit a face; none when every face has it.
    pub face_has_texture: Bits,
    /// The faces' behaviour bits; empty when none are stored.
    pub behaviors: Vec<u8>,
}

impl Tess3dCompressed {
    pub fn triangle_count(&self) -> usize {
        self.triangle_faces.len()
    }
}

fn keep_bytes(ctx: &mut Context, v: Vec<i16>) -> Result<Vec<u8>> {
    ctx.charge(v.len() as u64)?;
    Ok(v.into_iter().map(|x| x as u8).collect())
}

fn keep_shorts(ctx: &mut Context, v: Vec<i16>) -> Result<Vec<u16>> {
    ctx.charge(v.len() as u64 * 2)?;
    Ok(v.into_iter().map(|x| x as u16).collect())
}

pub fn read_tess3d_compressed(r: &mut BitReader, ctx: &mut Context) -> Result<Tess3dCompressed> {
    ctx.enter("PRC_TYPE_TESS_3D_Compressed")?;
    let id = r.unsigned()?;
    ctx.expect(id, PRC_TYPE_TESS_3D_Compressed, "PRC_TYPE_TESS_3D_Compressed")?;
    let mut t = Tess3dCompressed { is_calculated: r.bool()?, has_faces: r.bool()?, tolerance: r.double()?, ..Default::default() };
    t.has_origin = ctx.authoring_version >= 7031;
    if t.has_origin {
        t.origin = [r.float_as_bytes()?, r.float_as_bytes()?, r.float_as_bytes()?];
    }
    // The points: three integers each.
    t.points = bits::integer_array(r)?;
    ctx.charge(t.points.len() as u64 * 4)?;
    // Per triangle, how it joins its neighbours: two bits a value.
    let status = bits::read_elements(r, true, 2, true, false, false)?;
    t.edge_status = keep_bytes(ctx, status)?;
    // Per triangle, its face.
    t.triangle_faces = bits::indice_array(r, true, true)?;
    ctx.charge(t.triangle_faces.len() as u64 * 4)?;
    let triangle_count = t.triangle_faces.len() as i64;
    let face_count = t.triangle_faces.iter().map(|&f| i64::from(f) + 1).max().unwrap_or(0);
    t.face_count = face_count.min(i32::MAX as i64) as usize;
    // Per point, whether it refers to an earlier one; then those
    // references, coded when there are more than three (no bit says so:
    // issue #427).
    let reference_bits = i64::from(r.unsigned()?);
    t.point_is_reference = Bits::read(r, ctx, reference_bits)?;
    let referenced = t.point_is_reference.count_set();
    t.point_references = bits::indice_array(r, false, referenced > 3)?;
    ctx.charge(t.point_references.len() as u64 * 4)?;
    t.must_recalculate_normals = r.bool()?;
    if t.must_recalculate_normals {
        t.normal_is_reversed = Bits::read(r, ctx, triangle_count)?;
        t.crease_angle = r.double()?;
        r.character()?; // normal recalculation flags: not used
    } else {
        t.normal_angle_bits = u32::from(r.character()? as u8);
        let size = i64::from(r.unsigned()?);
        t.normal_bits = Bits::read(r, ctx, size)?;
        let angles = bits::read_elements(r, true, t.normal_angle_bits.clamp(1, 16), true, false, true)?;
        t.normal_angles = keep_shorts(ctx, angles)?;
        t.is_face_planar = Bits::read(r, ctx, face_count)?;
    }
    let per_face = if t.has_faces { face_count } else { 1 };
    if r.bool()? {
        // Colours on points.
        t.is_point_color_on_face = Bits::read(r, ctx, per_face)?;
        let colors = bits::read_elements(r, true, 8, true, false, false)?;
        t.point_colors = keep_bytes(ctx, colors)?;
    }
    if r.bool()? {
        // Several line attributes on a face.
        t.is_multiple_line_attribute_on_face = Bits::read(r, ctx, per_face)?;
    }
    let attributes = bits::read_elements(r, true, 16, true, false, true)?;
    t.line_attributes = keep_shorts(ctx, attributes)?;
    if !r.bool()? {
        // A texture.
        t.texture = Some(read_compressed_texture(r, ctx)?);
        if !r.bool()? {
            // Not all faces have it.
            t.face_has_texture = Bits::read(r, ctx, face_count)?;
        }
    }
    if r.bool()? {
        let behaviors = bits::read_elements(r, true, 8, true, false, false)?;
        t.behaviors = keep_bytes(ctx, behaviors)?;
    }
    ctx.evaluate_schema(r, PRC_TYPE_TESS_3D_Compressed)?;
    ctx.leave();
    Ok(t)
}

/// The fields of the generated `read_compressed_texture_parameter`, kept.
fn read_compressed_texture(r: &mut BitReader, ctx: &mut Context) -> Result<CompressedTexture> {
    ctx.enter("CompressedTextureParameter")?;
    let word_count = i64::from(r.unsigned()?);
    let words = check_count(r, word_count, 32)?;
    ctx.charge(words as u64 * 4)?;
    let mut data = Vec::with_capacity(words);
    for _ in 0..words {
        // Written as bytes whose first bit is the lowest of the first
        // byte (7.8.9.9; only this order sets as many bits as there are
        // references): each byte turned round.
        let mut w = r.bits(32)?;
        w = ((w & 0xF0F0_F0F0) >> 4) | ((w & 0x0F0F_0F0F) << 4);
        w = ((w & 0xCCCC_CCCC) >> 2) | ((w & 0x3333_3333) << 2);
        data.push(((w & 0xAAAA_AAAA) >> 1) | ((w & 0x5555_5555) << 1));
    }
    // Of the last word only so many bits count.
    let used = r.unsigned()?.min(32) as usize;
    let bit_count = if words == 0 { 0 } else { (words - 1) * 32 + used };
    let reference_count = i64::from(r.unsigned()?);
    let references = read_bit_counted_unsigned_integers(r, ctx, reference_count)?;
    r.double()?; // tolerance: reserved
    let parameter_count = i64::from(r.unsigned()?);
    let parameters = read_floats(r, ctx, parameter_count)?;
    ctx.leave();
    Ok(CompressedTexture { bits: Bits::from_words(data, bit_count), references, parameters })
}

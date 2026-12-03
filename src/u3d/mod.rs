//! U3D (ECMA-363, Universal 3D): the other format of PDF's 3D artwork,
//! what LaTeX's media9 and the IDTF converter write. A file is a list of
//! blocks (modifier chains holding further blocks); objects refer to each
//! other by name in any order, so the blocks are read once into tables by
//! name and the scene is built from those: the node tree (group, model,
//! light and view nodes; a node under several parents appears once a path
//! from the world), meshes (`mesh.rs`: the base and the progressive
//! detail), materials through the shaders the shading modifiers name.
//! Point and line sets (`sets.rs`) become meshes of points and lines.
//! Textures are decoded (`picture.rs`) and composed from their images;
//! the shaders' layers name them.
//! A port of the parts of Caly.Rendering.Scene3D's U3D reader (C#, MIT)
//! that the viewer draws; animation, bones and Acrobat's own compressed
//! mesh (`RHAdobeMeshResource`) are left out and said in the scene's
//! notes.

mod bits;
mod mesh;
mod sets;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use bits::{Bits, Contexts};
use mesh::{Declaration, Shading};

use crate::scene3d::{Blend, IDENTITY, MAX_TEXTURE_LAYERS, Mat4, Material, Node, Scene, TextureLayer};

#[derive(Debug)]
pub enum Error {
    Truncated(String),
    Invalid(String),
    Limit(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Truncated(m) | Error::Invalid(m) | Error::Limit(m) => f.write_str(m),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

const FILE_HEADER: u32 = 0x0044_3355;
const FILE_REFERENCE: u32 = 0xFFFF_FF12;
const MODIFIER_CHAIN: u32 = 0xFFFF_FF14;
const PRIORITY_UPDATE: u32 = 0xFFFF_FF15;
const NEW_OBJECT_TYPE: u32 = 0xFFFF_FF16;
const GROUP_NODE: u32 = 0xFFFF_FF21;
const MODEL_NODE: u32 = 0xFFFF_FF22;
const LIGHT_NODE: u32 = 0xFFFF_FF23;
const VIEW_NODE: u32 = 0xFFFF_FF24;
const MESH_DECLARATION: u32 = 0xFFFF_FF31;
const POINT_SET_DECLARATION: u32 = 0xFFFF_FF36;
const LINE_SET_DECLARATION: u32 = 0xFFFF_FF37;
const BASE_MESH_CONTINUATION: u32 = 0xFFFF_FF3B;
const PROGRESSIVE_MESH_CONTINUATION: u32 = 0xFFFF_FF3C;
const POINT_SET_CONTINUATION: u32 = 0xFFFF_FF3E;
const LINE_SET_CONTINUATION: u32 = 0xFFFF_FF3F;
const ANIMATION_MODIFIER: u32 = 0xFFFF_FF43;
const BONE_WEIGHT_MODIFIER: u32 = 0xFFFF_FF44;
const SHADING_MODIFIER: u32 = 0xFFFF_FF45;
const LIGHT_RESOURCE: u32 = 0xFFFF_FF51;
const VIEW_RESOURCE: u32 = 0xFFFF_FF52;
const LIT_TEXTURE_SHADER: u32 = 0xFFFF_FF53;
const MATERIAL_RESOURCE: u32 = 0xFFFF_FF54;
const TEXTURE_DECLARATION: u32 = 0xFFFF_FF55;
const MOTION_RESOURCE: u32 = 0xFFFF_FF56;
const TEXTURE_CONTINUATION: u32 = 0xFFFF_FF5C;
const RH_ADOBE_MESH: u32 = 0x0000_0100;

const PROFILE_NO_COMPRESSION: u32 = 0x4;
const PROFILE_DEFINED_UNITS: u32 = 0x8;
const MAX_DEPTH: usize = 64;

/// A modifier chain's type (9.4.3.2): its modifiers are a node's, a model
/// resource's or a texture's.
const CHAIN_MODEL_RESOURCE: u32 = 1;
const CHAIN_TEXTURE: u32 = 2;

const SHADER_USE_VERTEX_COLOR: u32 = 0x4;

/// One block: where its data is, how deep in modifier chains.
#[derive(Clone, Copy, Debug)]
struct Block {
    kind: u32,
    start: usize,
    len: usize,
    depth: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NodeKind {
    Group,
    Model,
    Light,
    View,
}

/// A node as declared: under any number of parents, a transform each.
#[derive(Debug)]
struct NodeDeclaration {
    name: String,
    kind: NodeKind,
    parents: Vec<(String, Mat4)>,
    /// The model resource a model node shows.
    resource: String,
    /// 0 none, 1 front, 2 back, 3 both.
    visibility: u32,
}

#[derive(Clone, Copy, Debug)]
struct MaterialResource {
    ambient: [f32; 3],
    diffuse: [f32; 3],
    specular: [f32; 3],
    emissive: [f32; 3],
    reflectivity: f32,
    opacity: f32,
}

#[derive(Debug)]
struct Shader {
    material: String,
    vertex_colors: bool,
    /// The texture each layer names, and how it is laid.
    layers: Vec<(String, LayerDeclaration)>,
}

/// A texture layer of a lit texture shader (9.8.3.10).
#[derive(Clone, Copy, Debug)]
struct LayerDeclaration {
    intensity: f32,
    blend: u8,
    /// 0 the texel's alpha, 1 `constant`.
    source: u8,
    constant: f32,
    /// 0 the mesh's texture coordinates; 1–4 made from the geometry.
    mode: u8,
    transform: Mat4,
    /// Bit 0 along U, bit 1 along V.
    repeat: u8,
}

/// A texture as declared (9.8.5.1): its kind (which channels it has) and
/// its images, each giving some of them.
#[derive(Debug)]
struct TextureDeclaration {
    kind: u8,
    images: Vec<ImageDeclaration>,
}

#[derive(Clone, Copy, Debug)]
struct ImageDeclaration {
    /// 1 JPEG, 2 PNG, 3 JPEG 2000, 4 TIFF.
    compression: u8,
    /// Which channels it gives: 0x01 alpha, 0x02 blue, 0x04 green, 0x08
    /// red, 0x10 luminance.
    channels: u8,
    /// In another file, never fetched.
    external: bool,
}

const TEXTURE_ALPHA: u8 = 0x01;
const TEXTURE_RGB: u8 = 0x0E;
const TEXTURE_RGBA: u8 = 0x0F;
const TEXTURE_LUMINANCE: u8 = 0x10;
const TEXTURE_LUMINANCE_ALPHA: u8 = 0x11;
const CHANNEL_ALPHA: u8 = 0x01;
const CHANNEL_BLUE: u8 = 0x02;
const CHANNEL_GREEN: u8 = 0x04;
const CHANNEL_RED: u8 = 0x08;
const CHANNEL_LUMINANCE: u8 = 0x10;
/// Most bytes of pictures a file may hold.
const MAX_TEXTURE_BYTES: usize = 512 << 20;

/// What the blocks declare, by name; a later declaration replaces an
/// earlier one.
#[derive(Default)]
struct Document {
    no_compression: bool,
    units: f64,
    nodes: HashMap<String, NodeDeclaration>,
    node_order: Vec<String>,
    materials: HashMap<String, MaterialResource>,
    shaders: HashMap<String, Shader>,
    shader_order: Vec<String>,
    /// The first shader of each list of a shading modifier, by the node's
    /// or the model resource's name.
    node_shading: HashMap<String, Vec<Option<String>>>,
    resource_shading: HashMap<String, Vec<Option<String>>>,
    meshes: HashMap<String, Declaration>,
    base_meshes: HashMap<String, Block>,
    progressive: HashMap<String, Vec<Block>>,
    sets: HashMap<String, sets::SetDeclaration>,
    set_blocks: HashMap<String, Vec<Block>>,
    rh_meshes: HashSet<String>,
    textures: HashMap<String, TextureDeclaration>,
    /// The data of the textures' images (9.8.5.2): the texture's name, the
    /// image's number, where in the file; an image's in file order.
    texture_chunks: Vec<(String, u32, usize, usize)>,
    texture_bytes: usize,
    skipped: BTreeMap<&'static str, usize>,
}

/// The scene of a U3D file.
pub fn scene_of(data: &[u8]) -> Result<Scene> {
    let mut contexts = Contexts::default();
    let mut doc = Document { units: 1.0, ..Default::default() };
    doc.header(data)?;
    let mut blocks = Vec::new();
    walk(data, 0, data.len(), 0, &mut blocks)?;
    doc.load(data, &blocks, &mut contexts)?;
    doc.build(data, &mut contexts)
}

/// A texture out of its images, each giving the channels it is declared
/// to give (luminance as red, green and blue; alpha from a picture
/// without one its grey), those the texture's kind lacks left opaque
/// white. An image that cannot be read, or of another size than the
/// first read, is left out; a texture without any is an error.
fn compose(declaration: &TextureDeclaration, images: Vec<std::result::Result<crate::picture::Picture, String>>) -> std::result::Result<crate::scene3d::Texture, String> {
    let mut size = None;
    let mut rgba: Vec<u8> = Vec::new();
    let mut first_error = None;
    for (image, picture) in declaration.images.iter().zip(images) {
        let p = match picture {
            Ok(p) => p,
            Err(e) => {
                first_error.get_or_insert(e);
                continue;
            }
        };
        match size {
            None => {
                size = Some((p.width, p.height));
                rgba = vec![255; p.rgba.len()];
            }
            Some(s) if s != (p.width, p.height) => {
                first_error.get_or_insert(format!("its images differ in size ({} x {} and {} x {})", s.0, s.1, p.width, p.height));
                continue;
            }
            Some(_) => {}
        }
        // What an image gives when it does not say: all it has.
        let channels = match image.channels {
            0 => CHANNEL_RED | CHANNEL_GREEN | CHANNEL_BLUE | if p.alpha { CHANNEL_ALPHA } else { 0 },
            c => c,
        };
        for (out, px) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(p.rgba.as_chunks::<4>().0) {
            let grey = if p.grey { px[0] } else { ((u32::from(px[0]) * 77 + u32::from(px[1]) * 150 + u32::from(px[2]) * 29) >> 8) as u8 };
            if channels & CHANNEL_LUMINANCE != 0 {
                *out = [grey, grey, grey, out[3]];
            }
            if channels & CHANNEL_RED != 0 {
                out[0] = px[0];
            }
            if channels & CHANNEL_GREEN != 0 {
                out[1] = px[1];
            }
            if channels & CHANNEL_BLUE != 0 {
                out[2] = px[2];
            }
            if channels & CHANNEL_ALPHA != 0 {
                out[3] = if p.alpha { px[3] } else { grey };
            }
        }
    }
    let Some((width, height)) = size else {
        return Err(first_error.unwrap_or_else(|| "it has no images".into()));
    };
    match declaration.kind {
        TEXTURE_RGB | TEXTURE_LUMINANCE => rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[3] = 255),
        TEXTURE_ALPHA => rgba.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p[..3].fill(255)),
        TEXTURE_RGBA | TEXTURE_LUMINANCE_ALPHA => {}
        _ => {}
    }
    // Rows from the bottom, as V counts.
    let row = width as usize * 4;
    let flipped: Vec<u8> = rgba.chunks_exact(row).rev().flatten().copied().collect();
    let alpha = flipped.as_chunks::<4>().0.iter().any(|p| p[3] < 255);
    Ok(crate::scene3d::Texture { width, height, rgba: flipped, alpha })
}

/// A layer's blend function. ECMA-363 (9.8.3.10.3) numbers them multiply
/// 0, add 1, replace 2, blend 3; the reference implementation, which wrote
/// the files in circulation, replace 0, add 1, multiply 2, blend 3: its
/// numbers are followed (Caly.Rendering.Scene3D's finding).
fn blend_of(code: u8) -> Blend {
    match code {
        0 => Blend::Replace,
        1 => Blend::Add,
        3 => Blend::Mix,
        _ => Blend::Multiply,
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?))
}

fn pad(n: usize) -> usize {
    (n + 3) & !3
}

impl Document {
    /// The file header block (9.4.1).
    fn header(&mut self, file: &[u8]) -> Result<()> {
        if u32_at(file, 0) != Some(FILE_HEADER) {
            return Err(Error::Invalid("the data does not start with a U3D file header".into()));
        }
        let size = u32_at(file, 4).unwrap_or(0) as usize;
        if size < 24 || size > file.len() - 12 {
            return Err(Error::Invalid("the U3D file header has an invalid size".into()));
        }
        let data = &file[12..12 + size];
        let profile = u32_at(data, 4).unwrap_or(0);
        self.no_compression = profile & PROFILE_NO_COMPRESSION != 0;
        if profile & PROFILE_DEFINED_UNITS != 0
            && let Some(b) = data.get(24..32)
        {
            let units = f64::from_le_bytes(b.try_into().unwrap_or_default());
            if units.is_finite() && units > 0.0 {
                self.units = units;
            }
        }
        Ok(())
    }

    fn open<'a>(&self, data: &'a [u8], block: Block, contexts: &'a mut Contexts) -> Bits<'a> {
        Bits::new(&data[block.start..block.start + block.len], contexts, self.no_compression)
    }

    fn load(&mut self, data: &[u8], blocks: &[Block], contexts: &mut Contexts) -> Result<()> {
        // The types of the modifier chains round the current block, outermost first.
        let mut chains: Vec<u32> = Vec::new();
        for &block in blocks {
            chains.truncate(block.depth);
            let chain = chains.last().copied().unwrap_or(0);
            let mut r = self.open(data, block, contexts);
            match block.kind {
                MODIFIER_CHAIN => {
                    r.string()?;
                    chains.push(r.u32()?);
                }
                FILE_HEADER | PRIORITY_UPDATE | VIEW_RESOURCE | LIGHT_RESOURCE => {}
                MATERIAL_RESOURCE => {
                    let name = r.string()?;
                    r.u32()?; // which values a renderer should use; all are there
                    let mut v = [0f32; 14];
                    r.f32s(&mut v)?;
                    let rgb = |i: usize| [v[i], v[i + 1], v[i + 2]];
                    self.materials.insert(name, MaterialResource { ambient: rgb(0), diffuse: rgb(3), specular: rgb(6), emissive: rgb(9), reflectivity: v[12], opacity: v[13] });
                }
                LIT_TEXTURE_SHADER => {
                    // The field order is the reference implementation's: the
                    // channels precede the material's name.
                    let name = r.string()?;
                    let attributes = r.u32()?;
                    r.f32()?; // alpha test reference
                    r.u32()?; // alpha test function
                    r.u32()?; // colour blend function
                    r.u32()?; // render pass flags
                    let channels = r.u32()? & 0xFF;
                    r.u32()?; // alpha texture channels
                    let material = r.string()?;
                    // A layer each channel; the intensity follows the
                    // texture's name.
                    let mut layers = Vec::with_capacity(channels.count_ones() as usize);
                    for _ in 0..channels.count_ones() {
                        let texture = r.string()?;
                        let (intensity, blend, source, constant, mode) = (r.f32()?, r.u8()?, r.u8()?, r.f32()?, r.u8()?);
                        let mut transform: Mat4 = [0.0; 16];
                        r.f32s(&mut transform)?;
                        r.f32s(&mut [0f32; 16])?; // the wrap transform, for generated coordinates
                        let repeat = r.u8()?;
                        if !transform.iter().all(|v| v.is_finite()) {
                            transform = IDENTITY;
                        }
                        layers.push((texture, LayerDeclaration { intensity, blend, source, constant, mode, transform, repeat }));
                    }
                    if !self.shaders.contains_key(&name) {
                        self.shader_order.push(name.clone());
                    }
                    self.shaders.insert(name, Shader { material, vertex_colors: attributes & SHADER_USE_VERTEX_COLOR != 0, layers });
                }
                TEXTURE_DECLARATION => self.texture_declaration(&mut r)?,
                TEXTURE_CONTINUATION => {
                    let name = r.string()?;
                    let image = r.u32()?;
                    // The rest of the block is the image's data as it is.
                    let consumed = block.len - r.remaining_bytes() as usize;
                    let len = block.len - consumed;
                    self.texture_bytes += len;
                    if self.texture_bytes > MAX_TEXTURE_BYTES {
                        return Err(Error::Limit("the U3D file's textures are larger than the limit allows".into()));
                    }
                    if len > 0 {
                        self.texture_chunks.push((name, image, block.start + consumed, len));
                    }
                }
                SHADING_MODIFIER => {
                    let name = r.string()?;
                    r.u32()?; // chain index
                    r.u32()?; // shading attributes
                    let lists = r.u32()?;
                    if u64::from(lists) > r.remaining_bytes() / 4 {
                        return Err(Error::Truncated(format!("U3D shading modifier '{name}' declares more lists than its block holds")));
                    }
                    let mut first = Vec::with_capacity(lists as usize);
                    for _ in 0..lists {
                        let count = r.u32()?;
                        if u64::from(count) > r.remaining_bytes() / 2 + 1 {
                            return Err(Error::Truncated(format!("U3D shading modifier '{name}' declares more shaders than its block holds")));
                        }
                        let mut names = (0..count).map(|_| r.string()).collect::<Result<Vec<_>>>()?.into_iter();
                        first.push(names.next());
                    }
                    match chain {
                        CHAIN_TEXTURE => {}
                        CHAIN_MODEL_RESOURCE => {
                            self.resource_shading.insert(name, first);
                        }
                        _ => {
                            self.node_shading.insert(name, first);
                        }
                    }
                }
                GROUP_NODE => self.node(&mut r, NodeKind::Group)?,
                MODEL_NODE => self.node(&mut r, NodeKind::Model)?,
                LIGHT_NODE => self.node(&mut r, NodeKind::Light)?,
                VIEW_NODE => self.node(&mut r, NodeKind::View)?,
                MESH_DECLARATION => self.mesh_declaration(&mut r)?,
                BASE_MESH_CONTINUATION => {
                    self.base_meshes.insert(r.string()?, block);
                }
                PROGRESSIVE_MESH_CONTINUATION => {
                    self.progressive.entry(r.string()?).or_default().push(block);
                }
                POINT_SET_DECLARATION | LINE_SET_DECLARATION => {
                    let set = sets::declaration(&mut r, block.kind == LINE_SET_DECLARATION)?;
                    self.sets.insert(set.name.clone(), set);
                }
                RH_ADOBE_MESH => {
                    self.rh_meshes.insert(r.string()?);
                }
                POINT_SET_CONTINUATION | LINE_SET_CONTINUATION => {
                    self.set_blocks.entry(r.string()?).or_default().push(block);
                }
                ANIMATION_MODIFIER | MOTION_RESOURCE | BONE_WEIGHT_MODIFIER => *self.skipped.entry("animation").or_default() += 1,
                FILE_REFERENCE => *self.skipped.entry("references to other files").or_default() += 1,
                NEW_OBJECT_TYPE => *self.skipped.entry("extensions").or_default() += 1,
                _ => *self.skipped.entry("other blocks").or_default() += 1,
            }
        }
        Ok(())
    }

    /// Group, model, light and view nodes share their start (9.5).
    fn node(&mut self, r: &mut Bits, kind: NodeKind) -> Result<()> {
        let name = r.string()?;
        let count = r.u32()?;
        // A parent costs at least its name's length and sixteen floats.
        if u64::from(count) > r.remaining_bytes() / 66 {
            return Err(Error::Truncated(format!("U3D node '{name}' declares more parents than its block holds")));
        }
        let mut parents = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let parent = r.string()?;
            // Sixteen floats column by column: the scene's own layout.
            let mut m: Mat4 = [0.0; 16];
            r.f32s(&mut m)?;
            if !m.iter().all(|v| v.is_finite()) {
                m = IDENTITY;
            }
            parents.push((parent, m));
        }
        let (resource, visibility) = match kind {
            NodeKind::Model => (r.string()?, r.u32()?),
            NodeKind::Light | NodeKind::View => (r.string()?, 3),
            NodeKind::Group => (String::new(), 3),
        };
        if !self.nodes.contains_key(&name) {
            self.node_order.push(name.clone());
        }
        self.nodes.insert(name.clone(), NodeDeclaration { name, kind, parents, resource, visibility });
        Ok(())
    }

    /// 9.6.1.1 up to the quantisation of the progressive detail.
    fn mesh_declaration(&mut self, r: &mut Bits) -> Result<()> {
        let name = r.string()?;
        r.u32()?; // chain index
        let attributes = r.u32()?;
        for _ in 0..6 {
            r.u32()?; // faces, positions, normals, diffuse and specular colours, texture coordinates
        }
        let count = r.u32()?;
        if u64::from(count) > r.remaining_bytes() / 12 {
            return Err(Error::Truncated(format!("U3D mesh '{name}' declares more shadings than its block holds")));
        }
        let mut shadings = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let attributes = r.u32()?;
            let layers = r.u32()? as usize;
            if layers > mesh::MAX_LAYERS {
                return Err(Error::Invalid(format!("U3D mesh '{name}' has {layers} texture layers in a shading")));
            }
            for _ in 0..layers {
                r.u32()?; // texture coordinate dimensions
            }
            r.u32()?; // original shading id
            shadings.push(Shading { diffuse: attributes & 1 != 0, specular: attributes & 2 != 0, layers });
        }
        // The resolutions, three quality factors, then what a step of the
        // progressive detail's differences is worth; a declaration cut short has no detail.
        let mut quant = [0f32; 4];
        if r.remaining_bytes() >= 36 {
            for _ in 0..5 {
                r.u32()?;
            }
            r.f32s(&mut quant)?;
        }
        let declaration = Declaration { name: name.clone(), exclude_normals: attributes & 1 != 0, shadings, position_quant: quant[0], normal_quant: quant[1], tex_quant: quant[2], diffuse_quant: quant[3] };
        self.meshes.insert(name, declaration);
        Ok(())
    }

    /// 9.8.5.1: the size is the images' own.
    fn texture_declaration(&mut self, r: &mut Bits) -> Result<()> {
        let name = r.string()?;
        r.u32()?; // height
        r.u32()?; // width
        let kind = r.u8()?;
        let count = r.u32()?;
        // An image costs at least its two types, its attributes and a count.
        if u64::from(count) > r.remaining_bytes() / 8 {
            return Err(Error::Truncated(format!("U3D texture '{name}' declares more images than its block holds")));
        }
        let mut images = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let (compression, channels, attributes) = (r.u8()?, r.u8()?, r.u16()?);
            let external = attributes & 1 != 0;
            if external {
                let urls = r.u32()?;
                if u64::from(urls) > r.remaining_bytes() / 2 {
                    return Err(Error::Truncated(format!("U3D texture '{name}' declares more locations than its block holds")));
                }
                for _ in 0..urls {
                    r.string()?;
                }
            } else {
                r.u32()?; // the byte count: the continuations say how many there are
            }
            images.push(ImageDeclaration { compression, channels: channels & 0x1F, external });
        }
        self.textures.insert(name, TextureDeclaration { kind, images });
        Ok(())
    }

    /// The scene's textures, by the declared name; what cannot be shown
    /// said in `notes`.
    fn textures(&self, data: &[u8], scene: &mut Scene, notes: &mut Vec<String>) -> HashMap<&str, usize> {
        let mut chunks: HashMap<(&str, u32), Vec<&[u8]>> = HashMap::new();
        for (name, image, start, len) in &self.texture_chunks {
            chunks.entry((name.as_str(), *image)).or_default().push(&data[*start..*start + *len]);
        }
        let mut out = HashMap::new();
        let mut names: Vec<&String> = self.textures.keys().collect();
        names.sort();
        for name in names {
            let declaration = &self.textures[name];
            let images: Vec<std::result::Result<crate::picture::Picture, String>> = declaration
                .images
                .iter()
                .enumerate()
                .map(|(i, image)| {
                    if image.external {
                        return Err("its image is in another file".into());
                    }
                    if !matches!(image.compression, 1 | 2) {
                        return Err(format!("its image is compressed as {} (only JPEG and PNG are read)", image.compression));
                    }
                    let parts = chunks.get(&(name.as_str(), i as u32)).ok_or("its image has no data")?;
                    crate::picture::decode(&parts.concat())
                })
                .collect();
            match compose(declaration, images) {
                Ok(t) => {
                    out.insert(name.as_str(), scene.textures.len());
                    scene.textures.push(t);
                }
                Err(e) => notes.push(format!("texture '{name}' is not shown: {e}")),
            }
        }
        out
    }

    fn build(&self, data: &[u8], contexts: &mut Contexts) -> Result<Scene> {
        let mut scene = Scene { unit_metres: self.units, ..Default::default() };
        // Material 0: what anything without a shader shows.
        scene.materials.push(Material::default());
        let mut shader_material: HashMap<&str, usize> = HashMap::new();
        let mut notes: Vec<String> = Vec::new();
        let textures = self.textures(data, &mut scene, &mut notes);
        let mut generated = 0;
        let mut beyond = 0;
        for name in &self.shader_order {
            let shader = &self.shaders[name];
            let mut m = match self.materials.get(&shader.material) {
                Some(r) => Material {
                    ambient: r.ambient,
                    diffuse: r.diffuse,
                    specular: r.specular,
                    emissive: r.emissive,
                    opacity: if r.opacity.is_finite() { r.opacity.clamp(0.0, 1.0) } else { 1.0 },
                    reflectivity: if r.reflectivity.is_finite() { r.reflectivity.clamp(0.0, 1.0) } else { 0.0 },
                    vertex_colors: false,
                    layers: Default::default(),
                },
                None => Material::default(),
            };
            m.vertex_colors = shader.vertex_colors;
            // The layers whose texture is there, on the mesh's coordinates.
            let mut laid = shader.layers.iter().filter_map(|(texture, l)| {
                let &texture = textures.get(texture.as_str())?;
                if l.mode != 0 {
                    generated += 1;
                    return None;
                }
                Some(TextureLayer {
                    texture,
                    blend: blend_of(l.blend),
                    intensity: if l.intensity.is_finite() { l.intensity.max(0.0) } else { 1.0 },
                    constant: (l.source == 1).then_some(if l.constant.is_finite() { l.constant.clamp(0.0, 1.0) } else { 1.0 }),
                    repeat: [l.repeat & 1 != 0, l.repeat & 2 != 0],
                    transform: l.transform,
                })
            });
            for slot in &mut m.layers {
                *slot = laid.next();
            }
            beyond += laid.count();
            shader_material.insert(name, scene.materials.len());
            scene.materials.push(m);
        }
        if generated > 0 {
            notes.push(format!("{generated} texture layers with coordinates made from the geometry are not shown"));
        }
        if beyond > 0 {
            notes.push(format!("{beyond} texture layers past the first {MAX_TEXTURE_LAYERS} of a shader are not shown"));
        }

        self.reject_cycles()?;
        // The children of each node in declaration order; the world is the empty name.
        let mut children: HashMap<&str, Vec<(&NodeDeclaration, Option<usize>)>> = HashMap::new();
        let mut unattached = Vec::new();
        let mut under_missing = Vec::new();
        for name in &self.node_order {
            let node = &self.nodes[name];
            if node.parents.is_empty() {
                unattached.push((node, None));
            }
            for (slot, (parent, _)) in node.parents.iter().enumerate() {
                if !parent.is_empty() && !self.nodes.contains_key(parent) {
                    under_missing.push((node, Some(slot)));
                } else {
                    children.entry(parent.as_str()).or_default().push((node, Some(slot)));
                }
            }
        }
        let roots = match children.get("") {
            Some(r) => r.clone(),
            // Nothing hangs on the world: some writers give no node a parent,
            // or hang their root on a node they never declare.
            None => under_missing.into_iter().chain(unattached).collect(),
        };
        let mut meshes: HashMap<&str, Option<usize>> = HashMap::new();
        let mut missing: Vec<String> = Vec::new();
        let mut not_drawn: BTreeMap<&'static str, usize> = BTreeMap::new();
        // Depth first without recursion, parents before children.
        let mut stack: Vec<(&NodeDeclaration, Option<usize>, Option<usize>, usize)> = roots.into_iter().rev().map(|(n, s)| (n, s, None, 1)).collect();
        while let Some((node, slot, parent, depth)) = stack.pop() {
            if depth > MAX_DEPTH * 16 || scene.nodes.len() > 1_000_000 {
                return Err(Error::Limit("the U3D node tree is too deep or too large".into()));
            }
            let local = slot.map_or(IDENTITY, |s| node.parents[s].1);
            let mut n = Node { parent, local, name: node.name.clone(), mesh: None, materials: Vec::new(), visible: node.kind != NodeKind::Model || node.visibility != 0 };
            if node.kind == NodeKind::Model && !node.resource.is_empty() {
                let r = node.resource.as_str();
                let shadings = self.meshes.get(r).map(|m| m.shadings.len()).or_else(|| self.sets.get(r).map(|s| s.shadings.len()));
                if let Some(shadings) = shadings {
                    let index = match meshes.get(r) {
                        Some(&i) => i,
                        None => {
                            let made = match (self.meshes.get(r), self.sets.get(r)) {
                                (Some(declaration), _) => self.mesh(data, declaration, contexts),
                                (None, Some(set)) => self.set(data, set, contexts),
                                (None, None) => Ok(None),
                            };
                            let i = match made {
                                Ok(Some(m)) => {
                                    scene.meshes.push(m);
                                    Some(scene.meshes.len() - 1)
                                }
                                Ok(None) => None,
                                Err(e) => {
                                    notes.push(e.to_string());
                                    None
                                }
                            };
                            meshes.insert(r, i);
                            i
                        }
                    };
                    n.mesh = index;
                    let lists = self.node_shading.get(&node.name).or_else(|| self.resource_shading.get(r));
                    n.materials = (0..shadings)
                        .map(|s| lists.and_then(|l| l.get(s)).and_then(|first| first.as_deref()).and_then(|shader| shader_material.get(shader).copied()).unwrap_or(0))
                        .collect();
                } else if self.rh_meshes.contains(r) {
                    *not_drawn.entry("Acrobat's compressed meshes").or_default() += 1;
                } else if !missing.iter().any(|m| m == r) {
                    missing.push(r.to_owned());
                }
            }
            scene.nodes.push(n);
            let index = scene.nodes.len() - 1;
            if let Some(list) = children.get(node.name.as_str()) {
                for &(child, s) in list.iter().rev() {
                    stack.push((child, s, Some(index), depth + 1));
                }
            }
        }
        for (what, count) in not_drawn {
            notes.push(format!("{count} {what} are not shown"));
        }
        if !missing.is_empty() {
            notes.push(format!("model resources not in the file: {}", missing.join(", ")));
        }
        for (what, count) in &self.skipped {
            notes.push(format!("{count} blocks of {what} skipped"));
        }
        scene.notes = notes;
        Ok(scene)
    }

    fn mesh(&self, data: &[u8], declaration: &Declaration, contexts: &mut Contexts) -> Result<Option<crate::scene3d::Mesh>> {
        let of = |b: &Block| &data[b.start..b.start + b.len];
        let base = self.base_meshes.get(&declaration.name).map(of);
        let detail: Vec<&[u8]> = self.progressive.get(&declaration.name).map(|v| v.iter().map(of).collect()).unwrap_or_default();
        mesh::build(declaration, base, &detail, contexts, self.no_compression)
    }

    fn set(&self, data: &[u8], set: &sets::SetDeclaration, contexts: &mut Contexts) -> Result<Option<crate::scene3d::Mesh>> {
        let blocks: Vec<&[u8]> = self.set_blocks.get(&set.name).map(|v| v.iter().map(|b| &data[b.start..b.start + b.len]).collect()).unwrap_or_default();
        sets::build(set, &blocks, contexts, self.no_compression)
    }

    /// A node that is its own ancestor (9.5.1.2) would make the tree endless.
    fn reject_cycles(&self) -> Result<()> {
        // 1 on the current path, 2 finished.
        let mut state: HashMap<&str, u8> = HashMap::new();
        for start in &self.node_order {
            if state.contains_key(start.as_str()) {
                continue;
            }
            state.insert(start, 1);
            let mut path: Vec<(&NodeDeclaration, usize)> = vec![(&self.nodes[start], 0)];
            while let Some((node, next)) = path.pop() {
                if next >= node.parents.len() {
                    state.insert(&node.name, 2);
                    continue;
                }
                path.push((node, next + 1));
                let Some(parent) = self.nodes.get(&node.parents[next].0) else { continue };
                match state.get(parent.name.as_str()) {
                    Some(1) => return Err(Error::Invalid(format!("U3D node '{}' is its own ancestor", parent.name))),
                    Some(_) => {}
                    None => {
                        state.insert(&parent.name, 1);
                        path.push((parent, 0));
                    }
                }
            }
        }
        Ok(())
    }
}

/// The blocks of `file[start..end]` in order, into modifier chains (9.2,
/// 9.4.3); block headers and a chain's preamble are never coded.
fn walk(file: &[u8], start: usize, end: usize, depth: usize, out: &mut Vec<Block>) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::Limit("U3D modifier chains are nested too deep".into()));
    }
    let mut at = start;
    while at + 12 <= end {
        let (kind, size, meta) = (u32_at(file, at).unwrap_or(0), u32_at(file, at + 4).unwrap_or(0) as usize, u32_at(file, at + 8).unwrap_or(0) as usize);
        let data = at + 12;
        if size > end - data {
            return Err(Error::Truncated(format!("a U3D block of type {kind:#010X} at {at} runs past its container")));
        }
        out.push(Block { kind, start: data, len: size, depth });
        if kind == MODIFIER_CHAIN {
            let chain = &file[data..data + size];
            let truncated = || Error::Truncated("a U3D modifier chain is shorter than its preamble".into());
            let name = chain.get(..2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or_else(truncated)?;
            let mut offset = 2 + name;
            let attributes = u32_at(chain, offset + 4).ok_or_else(truncated)?;
            offset += 8;
            if attributes & 1 != 0 {
                offset += 16; // bounding sphere
            }
            if attributes & 2 != 0 {
                offset += 24; // bounding box
            }
            offset = pad(offset) + 4; // alignment, then the modifier count
            if offset > size {
                return Err(truncated());
            }
            walk(file, data + offset, data + size, depth + 1, out)?;
        }
        // Data and metadata each padded to 32 bits.
        at = data.saturating_add(pad(size)).saturating_add(pad(meta));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn sample(path: &str) -> Option<Vec<u8>> {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d").join(path)).ok()
    }

    /// The reference converter's test scenes and media9's examples, when
    /// present in `local/3d` (not in the repository).
    #[test]
    #[ignore]
    fn the_samples_become_scenes() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d/u3d-src/u3d-master/Samples/TestScenes");
        let mut paths: Vec<_> = std::fs::read_dir(&dir).map(|d| d.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "u3d")).collect()).unwrap_or_default();
        paths.sort();
        for p in ["media9/media9/doc/files/dice.u3d", "media9/media9/doc/files/malte.u3d"] {
            paths.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d").join(p));
        }
        for path in paths {
            let Ok(data) = std::fs::read(&path) else { continue };
            let started = std::time::Instant::now();
            match scene_of(&data) {
                Ok(s) => eprintln!(
                    "{}: {} meshes, {} nodes, {} materials, {} triangles, textures {:?}, layers {:?}, bounds {:?}, notes {:?} ({:?})",
                    path.file_name().unwrap().to_string_lossy(),
                    s.meshes.len(),
                    s.nodes.len(),
                    s.materials.len(),
                    s.triangle_count(),
                    s.textures.iter().map(|t| (t.width, t.height, t.alpha)).collect::<Vec<_>>(),
                    s.materials.iter().map(|m| m.textures().map(|l| (l.texture, l.blend, l.intensity, l.constant, l.repeat)).collect::<Vec<_>>()).filter(|l| !l.is_empty()).collect::<Vec<_>>(),
                    s.bounds(),
                    s.notes,
                    started.elapsed()
                ),
                Err(e) => eprintln!("{}: {e}", path.file_name().unwrap().to_string_lossy()),
            }
        }
    }

    #[test]
    fn the_reference_box_is_read() {
        let Some(data) = sample("u3d-src/u3d-master/Samples/TestScenes/box.u3d") else { return };
        let scene = scene_of(&data).unwrap();
        assert_eq!(scene.triangle_count(), 12, "{:?}", scene.notes);
    }

    /// The reference converter wrote one plane twice: as progressive detail
    /// only and as a base mesh; both read to the same plane, and the normals
    /// the progressive detail predicts and turns stand up from it.
    #[test]
    fn the_progressive_detail_makes_what_the_base_has() {
        let (Some(detail), Some(base)) = (sample("u3d-src/u3d-master/Samples/TestScenes/plane64x64.u3d"), sample("u3d-src/u3d-master/Samples/TestScenes/plane64x64_base.u3d")) else { return };
        let (detail, base) = (scene_of(&detail).unwrap(), scene_of(&base).unwrap());
        assert_eq!(detail.triangle_count(), 7938);
        assert_eq!(detail.triangle_count(), base.triangle_count());
        let ((a0, a1), (b0, b1)) = (detail.bounds().unwrap(), base.bounds().unwrap());
        for k in 0..3 {
            assert!((a0[k] - b0[k]).abs() < 1e-3 && (a1[k] - b1[k]).abs() < 1e-3, "{a0:?} {a1:?} {b0:?} {b1:?}");
        }
        let normals = &detail.meshes[0].normals;
        assert!(normals.iter().all(|n| (n[2].abs() - 1.0).abs() < 1e-3), "{:?}", &normals[..4]);
    }

    /// The numbers of the first list `key { … }` after `from` in IDTF text.
    fn idtf_numbers(text: &str, from: usize, key: &str) -> Vec<f64> {
        let start = from + text[from..].find(key).unwrap();
        let open = start + text[start..].find('{').unwrap() + 1;
        let close = open + text[open..].find('}').unwrap();
        text[open..close].split_whitespace().filter_map(|w| w.parse().ok()).collect()
    }

    /// The reference converter's textured meshes against the IDTF text they
    /// were made from: each vertex's texture coordinates are those a face
    /// of the source gives at its position (base meshes and progressive
    /// detail alike), and the textures are read.
    #[test]
    fn texture_coordinates_are_those_of_their_source() {
        for name in ["plane64x64", "plane64x64_base", "shading_alpha", "TextureLayers", "ColorChannels"] {
            let dir = "u3d-src/u3d-master/Samples/TestScenes";
            let (Some(data), Some(idtf)) = (sample(&format!("{dir}/{name}.u3d")), sample(&format!("{dir}/{name}.idtf"))) else { continue };
            let idtf = String::from_utf8_lossy(&idtf);
            let corners: Vec<usize> = idtf_numbers(&idtf, 0, "MESH_FACE_POSITION_LIST").iter().map(|&v| v as usize).collect();
            let positions = idtf_numbers(&idtf, 0, "MODEL_POSITION_LIST");
            let coords = idtf_numbers(&idtf, 0, "MODEL_TEXTURE_COORD_LIST");
            let list = idtf.find("MESH_FACE_TEXTURE_COORD_LIST").unwrap();
            let tex: Vec<usize> = idtf[list..]
                .lines()
                .filter(|l| l.contains("TEXTURE_LAYER 0 TEX_COORD:"))
                .take(corners.len() / 3)
                .flat_map(|l| l.split(':').nth(1).unwrap().split_whitespace().map(|w| w.parse::<usize>().unwrap()).collect::<Vec<_>>())
                .collect();
            assert_eq!(tex.len(), corners.len(), "{name}");
            // The source's corners by position, in cells of 1.
            type Corner = ([f64; 3], [f64; 2]);
            let mut cells: HashMap<[i64; 3], Vec<Corner>> = HashMap::new();
            for (&p, &t) in corners.iter().zip(&tex) {
                let at = [positions[p * 3], positions[p * 3 + 1], positions[p * 3 + 2]];
                cells.entry(at.map(|v| v.floor() as i64)).or_default().push((at, [coords[t * 4], coords[t * 4 + 1]]));
            }
            let scene = scene_of(&data).unwrap();
            assert!(!scene.textures.is_empty() && scene.materials.iter().any(|m| m.textures().count() > 0), "{name}: {:?}", scene.notes);
            let mesh = &scene.meshes[0];
            assert_eq!(mesh.uvs.len(), mesh.positions.len(), "{name}");
            for (p, uv) in mesh.positions.iter().zip(&mesh.uvs) {
                let p = p.map(f64::from);
                let cell = p.map(|v| v.floor() as i64);
                let found = (0..27).any(|n| {
                    let key = [cell[0] + n % 3 - 1, cell[1] + n / 3 % 3 - 1, cell[2] + n / 9 - 1];
                    cells.get(&key).is_some_and(|list| list.iter().any(|(q, t)| (0..3).all(|k| (q[k] - p[k]).abs() < 0.01) && (t[0] - f64::from(uv[0])).abs() < 1e-3 && (t[1] - f64::from(uv[1])).abs() < 1e-3))
                });
                assert!(found, "{name}: no face of the source has {uv:?} at {p:?}");
            }
        }
    }

    /// A texture of two images: the colours of one, the alpha of the other
    /// (a grey picture), the rows turned to count from the bottom.
    #[test]
    fn a_texture_takes_each_channel_from_its_image() {
        use crate::picture::Picture;
        let image = |compression, channels| ImageDeclaration { compression, channels, external: false };
        let declaration = TextureDeclaration { kind: TEXTURE_RGBA, images: vec![image(1, CHANNEL_RED | CHANNEL_GREEN | CHANNEL_BLUE), image(2, CHANNEL_ALPHA)] };
        let colours = Picture { width: 1, height: 2, rgba: vec![1, 2, 3, 255, 4, 5, 6, 255], grey: false, alpha: false };
        let alpha = Picture { width: 1, height: 2, rgba: vec![7, 7, 7, 255, 8, 8, 8, 255], grey: true, alpha: false };
        let t = compose(&declaration, vec![Ok(colours), Ok(alpha)]).unwrap();
        assert_eq!((t.width, t.height, t.alpha), (1, 2, true));
        assert_eq!(t.rgba, vec![4, 5, 6, 8, 1, 2, 3, 7]);
        // An RGB texture is opaque, whatever its images; one without an image read is none.
        let rgb = TextureDeclaration { kind: TEXTURE_RGB, ..declaration };
        let half = Picture { width: 1, height: 1, rgba: vec![9, 9, 9, 100], grey: false, alpha: true };
        assert_eq!(compose(&rgb, vec![Ok(half), Err("no data".into())]).unwrap().rgba, vec![9, 9, 9, 255]);
        assert!(compose(&rgb, vec![Err("no data".into()), Err("no data".into())]).is_err());
    }

    /// The reference converter's line and point sets against the IDTF text
    /// they were made from, to a hundredth (positions are stored as
    /// quantised differences from one another).
    #[test]
    fn line_and_point_sets_are_those_of_their_source() {
        use crate::scene3d::Primitive;
        // Hundredths, so that -0.001 and 0 agree.
        let place = |p: [f64; 3]| format!("{},{},{}", (p[0] * 100.0).round() as i64, (p[1] * 100.0).round() as i64, (p[2] * 100.0).round() as i64);
        let segment = |a: String, b: String| if a <= b { format!("{a} - {b}") } else { format!("{b} - {a}") };
        for (name, lines) in [("lineset", true), ("lineset_grid", true), ("lineset_anim", true), ("pointset", false), ("pointset_anim", false)] {
            let dir = "u3d-src/u3d-master/Samples/TestScenes";
            let (Some(data), Some(idtf)) = (sample(&format!("{dir}/{name}.u3d")), sample(&format!("{dir}/{name}.idtf"))) else { continue };
            let idtf = String::from_utf8_lossy(&idtf);
            let (set, list) = if lines { ("LINE_SET {", "LINE_POSITION_LIST") } else { ("POINT_SET {", "POINT_POSITION_LIST") };
            let mut expected = Vec::new();
            let mut at = 0;
            while let Some(i) = idtf[at..].find(set) {
                let start = at + i;
                let ends = idtf_numbers(&idtf, start, list);
                let positions = idtf_numbers(&idtf, start, "MODEL_POSITION_LIST");
                let p = |k: f64| {
                    let k = k as usize * 3;
                    place([positions[k], positions[k + 1], positions[k + 2]])
                };
                if lines {
                    expected.extend(ends.chunks(2).map(|e| segment(p(e[0]), p(e[1]))));
                } else {
                    expected.extend(ends.iter().map(|&k| p(k)));
                }
                at = start + set.len();
            }
            let scene = scene_of(&data).unwrap();
            assert!(!scene.is_empty(), "{name}: {:?}", scene.notes);
            let mut actual = Vec::new();
            for m in scene.meshes.iter().filter(|m| m.primitive != Primitive::Triangles) {
                assert_eq!(m.primitive, if lines { Primitive::Lines } else { Primitive::Points }, "{name}");
                assert_eq!(m.parts.iter().map(|p| p.count as usize).sum::<usize>(), m.indices.len(), "{name}");
                let p = |v: u32| place(m.positions[v as usize].map(f64::from));
                if lines {
                    actual.extend(m.indices.chunks(2).map(|e| segment(p(e[0]), p(e[1]))));
                } else {
                    actual.extend(m.indices.iter().map(|&v| p(v)));
                }
            }
            expected.sort();
            actual.sort();
            assert!(!expected.is_empty(), "{name}");
            assert_eq!(expected, actual, "{name}");
        }
    }

    #[test]
    fn a_file_that_is_not_u3d_is_refused() {
        assert!(scene_of(b"PRC\0 and more bytes than a header needs, really").is_err());
    }
}

//! U3D (ECMA-363, Universal 3D): the other format of PDF's 3D artwork,
//! what LaTeX's media9 and the IDTF converter write. A file is a list of
//! blocks (modifier chains holding further blocks); objects refer to each
//! other by name in any order, so the blocks are read once into tables by
//! name and the scene is built from those: the node tree (group, model,
//! light and view nodes; a node under several parents appears once a path
//! from the world), meshes (`mesh.rs`: the base and the progressive
//! detail), materials through the shaders the shading modifiers name.
//! Point and line sets (`sets.rs`) become meshes of points and lines.
//! A port of the parts of Caly.Rendering.Scene3D's U3D reader (C#, MIT)
//! that the viewer draws; textures, animation, bones and Acrobat's own
//! compressed mesh (`RHAdobeMeshResource`) are left out and said in the
//! scene's notes.

mod bits;
mod mesh;
mod sets;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use bits::{Bits, Contexts};
use mesh::{Declaration, Shading};

use crate::scene3d::{IDENTITY, Mat4, Material, Node, Scene};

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
    textured: bool,
}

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
                    if !self.shaders.contains_key(&name) {
                        self.shader_order.push(name.clone());
                    }
                    self.shaders.insert(name, Shader { material, vertex_colors: attributes & SHADER_USE_VERTEX_COLOR != 0, textured: channels != 0 });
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
                TEXTURE_DECLARATION | TEXTURE_CONTINUATION => *self.skipped.entry("textures").or_default() += 1,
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
        let declaration = Declaration { name: name.clone(), exclude_normals: attributes & 1 != 0, shadings, position_quant: quant[0], normal_quant: quant[1], diffuse_quant: quant[3] };
        self.meshes.insert(name, declaration);
        Ok(())
    }

    fn build(&self, data: &[u8], contexts: &mut Contexts) -> Result<Scene> {
        let mut scene = Scene { unit_metres: self.units, ..Default::default() };
        // Material 0: what anything without a shader shows.
        scene.materials.push(Material::default());
        let mut shader_material: HashMap<&str, usize> = HashMap::new();
        let mut textured = false;
        for name in &self.shader_order {
            let shader = &self.shaders[name];
            textured |= shader.textured;
            let mut m = match self.materials.get(&shader.material) {
                Some(r) => Material {
                    ambient: r.ambient,
                    diffuse: r.diffuse,
                    specular: r.specular,
                    emissive: r.emissive,
                    opacity: if r.opacity.is_finite() { r.opacity.clamp(0.0, 1.0) } else { 1.0 },
                    reflectivity: if r.reflectivity.is_finite() { r.reflectivity.clamp(0.0, 1.0) } else { 0.0 },
                    vertex_colors: false,
                },
                None => Material::default(),
            };
            m.vertex_colors = shader.vertex_colors;
            shader_material.insert(name, scene.materials.len());
            scene.materials.push(m);
        }

        let mut notes: Vec<String> = Vec::new();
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
        if textured || self.skipped.contains_key("textures") {
            notes.push("textures are not shown".into());
        }
        for (what, count) in not_drawn {
            notes.push(format!("{count} {what} are not shown"));
        }
        if !missing.is_empty() {
            notes.push(format!("model resources not in the file: {}", missing.join(", ")));
        }
        for (what, count) in &self.skipped {
            if *what != "textures" {
                notes.push(format!("{count} blocks of {what} skipped"));
            }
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
                Ok(s) => eprintln!("{}: {} meshes, {} nodes, {} materials, {} triangles, bounds {:?}, notes {:?} ({:?})", path.file_name().unwrap().to_string_lossy(), s.meshes.len(), s.nodes.len(), s.materials.len(), s.triangle_count(), s.bounds(), s.notes, started.elapsed()),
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

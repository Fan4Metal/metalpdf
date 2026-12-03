//! A 3D scene as the 3D artwork of a PDF is drawn: meshes (vertices with
//! normals and, maybe, colours; triangles grouped by material slot),
//! materials, and a tree of nodes that place the meshes. Format-neutral:
//! the PRC reader builds it (`prc::scene`), and the U3D one (`u3d`). Matrices are
//! 4 × 4, column-major, for column vectors (OpenGL's convention).

use std::collections::HashMap;

pub type Mat4 = [f32; 16];

pub const IDENTITY: Mat4 = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// `a × b`.
pub fn mul(a: &Mat4, b: &Mat4) -> Mat4 {
    let mut out = [0.0f32; 16];
    for col in 0..4 {
        for row in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k * 4 + row] * b[col * 4 + k];
            }
            out[col * 4 + row] = s;
        }
    }
    out
}

pub fn transform_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let w = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
    let w = if w.abs() > 1e-20 { w } else { 1.0 };
    [
        (m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12]) / w,
        (m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13]) / w,
        (m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14]) / w,
    ]
}

/// A run of a mesh's triangles drawn with one material slot.
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    /// Its first index and its number of indices.
    pub start: u32,
    pub count: u32,
    pub slot: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Mesh {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// RGBA a vertex, or empty.
    pub colors: Vec<[u8; 4]>,
    /// As `primitive` says: three a triangle, front counter-clockwise; two
    /// a line segment; one a point.
    pub indices: Vec<u32>,
    pub parts: Vec<Part>,
    pub primitive: Primitive,
    /// Two a line segment, besides `indices` (a markup's).
    pub lines: Vec<u32>,
    /// Drawn as it is, in its vertex colours, unlit, in every render mode
    /// and without an outline: the notes and dimensions of a model.
    pub overlay: bool,
    /// Texture coordinates a vertex (U to the right, V up from the bottom
    /// of the image), or empty.
    pub uvs: Vec<[f32; 2]>,
}

/// What a mesh's `indices` make. Lines and points (U3D's line and point
/// sets) have no normals: they are drawn unlit, in their material's
/// colour, in every render mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Primitive {
    #[default]
    Triangles,
    Lines,
    Points,
}

impl Mesh {
    pub fn triangle_count(&self) -> usize {
        if self.primitive == Primitive::Triangles { self.indices.len() / 3 } else { 0 }
    }

    /// Nothing to draw.
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.lines.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub ambient: [f32; 3],
    pub diffuse: [f32; 3],
    pub specular: [f32; 3],
    pub emissive: [f32; 3],
    pub opacity: f32,
    /// 0–1; the highlight's exponent grows with it.
    pub reflectivity: f32,
    /// The mesh's vertex colours stand for the diffuse colour.
    pub vertex_colors: bool,
    /// Textures laid over the lit colour (the highlight added after them),
    /// in order; they use the mesh's `uvs`.
    pub layers: [Option<TextureLayer>; MAX_TEXTURE_LAYERS],
}

impl Default for Material {
    /// What anything without a style of its own shows: a neutral grey with
    /// a white highlight about half as bright as the light (what the
    /// exporters' own pictures show; Caly.Rendering.Scene3D's choice).
    fn default() -> Material {
        Material { ambient: [0.75; 3], diffuse: [0.75; 3], specular: [0.5; 3], emissive: [0.0; 3], opacity: 1.0, reflectivity: 0.3, vertex_colors: false, layers: [None; MAX_TEXTURE_LAYERS] }
    }
}

impl Material {
    /// Its layers in use.
    pub fn textures(&self) -> impl Iterator<Item = &TextureLayer> {
        self.layers.iter().flatten()
    }
}

/// Most texture layers a material draws.
pub const MAX_TEXTURE_LAYERS: usize = 4;

/// How a texture layer is combined with the colour before it (that of the
/// lit material, or of the layers before), as OpenGL's texture
/// environments: the texel's colour times its layer's intensity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blend {
    /// Colour and alpha multiplied.
    Multiply,
    /// Colours added, alphas multiplied.
    Add,
    /// The texel alone.
    Replace,
    /// The colour mixed towards the texel's by a factor, the alpha kept
    /// (the standards' "blend").
    Mix,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextureLayer {
    /// Into `Scene::textures`.
    pub texture: usize,
    pub blend: Blend,
    pub intensity: f32,
    /// `Mix`'s factor: this, or None for the texel's alpha.
    pub constant: Option<f32>,
    /// Repeated along U and V, else the edge's texels stretched.
    pub repeat: [bool; 2],
    /// Applied to (u, v, 0, 1).
    pub transform: Mat4,
}

/// A decoded image, RGBA8, its rows from the bottom (as V counts).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Some pixel lets light through.
    pub alpha: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub parent: Option<usize>,
    pub local: Mat4,
    pub name: String,
    pub mesh: Option<usize>,
    /// Per material slot of the mesh, its material.
    pub materials: Vec<usize>,
    pub visible: bool,
}

/// What a view of the document makes of the nodes, a value a node: shown
/// or not (it, not those under it), and an opacity multiplied into its
/// materials.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NodeLook {
    pub visible: Vec<bool>,
    pub opacity: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub materials: Vec<Material>,
    pub textures: Vec<Texture>,
    /// Parents before their children.
    pub nodes: Vec<Node>,
    /// Metres a unit of the scene.
    pub unit_metres: f64,
    /// What could not be shown, for a tooltip.
    pub notes: Vec<String>,
}

impl Scene {
    /// Every node's matrix in the scene, parents first.
    pub fn world_matrices(&self) -> Vec<Mat4> {
        let mut out: Vec<Mat4> = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            let m = match n.parent {
                Some(p) if p < out.len() => mul(&out[p], &n.local),
                _ => n.local,
            };
            out.push(m);
        }
        out
    }

    /// Whether a node is shown: it and every node above it.
    pub fn shown(&self) -> Vec<bool> {
        self.shown_with(&self.own_look().visible)
    }

    /// Whether a node is shown when the nodes' own visibility is
    /// `visible`.
    pub fn shown_with(&self, visible: &[bool]) -> Vec<bool> {
        let mut out: Vec<bool> = Vec::with_capacity(self.nodes.len());
        for (i, n) in self.nodes.iter().enumerate() {
            let parent = n.parent.is_none_or(|p| out.get(p).copied().unwrap_or(true));
            out.push(visible.get(i).copied().unwrap_or(n.visible) && parent);
        }
        out
    }

    /// The nodes as the scene has them.
    pub fn own_look(&self) -> NodeLook {
        NodeLook { visible: self.nodes.iter().map(|n| n.visible).collect(), opacity: vec![1.0; self.nodes.len()] }
    }

    /// Whether it has notes and dimensions (`overlay` meshes).
    pub fn has_overlays(&self) -> bool {
        self.meshes.iter().any(|m| m.overlay)
    }

    /// `look` with the nodes of `overlay` meshes hidden.
    pub fn without_overlays(&self, look: &NodeLook) -> NodeLook {
        let mut out = look.clone();
        for (i, n) in self.nodes.iter().enumerate() {
            if n.mesh.and_then(|m| self.meshes.get(m)).is_some_and(|m| m.overlay)
                && let Some(v) = out.visible.get_mut(i)
            {
                *v = false;
            }
        }
        out
    }

    /// The box of what is shown, in scene coordinates; `None` when empty.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        self.bounds_with(&self.own_look().visible)
    }

    /// The box of what is shown when the nodes' own visibility is
    /// `visible`.
    pub fn bounds_with(&self, visible: &[bool]) -> Option<([f32; 3], [f32; 3])> {
        let world = self.world_matrices();
        let shown = self.shown_with(visible);
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut any = false;
        for (i, n) in self.nodes.iter().enumerate() {
            let (Some(m), true) = (n.mesh, shown[i]) else { continue };
            let Some(mesh) = self.meshes.get(m) else { continue };
            for &p in &mesh.positions {
                let q = transform_point(&world[i], p);
                if q.iter().all(|v| v.is_finite()) {
                    for k in 0..3 {
                        lo[k] = lo[k].min(q[k]);
                        hi[k] = hi[k].max(q[k]);
                    }
                    any = true;
                }
            }
        }
        any.then_some((lo, hi))
    }

    pub fn triangle_count(&self) -> usize {
        self.nodes.iter().filter_map(|n| n.mesh).filter_map(|m| self.meshes.get(m)).map(Mesh::triangle_count).sum()
    }

    /// Whether no node has anything to draw (triangles, lines or points).
    pub fn is_empty(&self) -> bool {
        self.nodes.iter().filter_map(|n| n.mesh).filter_map(|m| self.meshes.get(m)).all(Mesh::is_empty)
    }
}

/// Most groups of triangles with a normal of their own at a point.
const MAX_NORMALS_PER_POINT: usize = 16;

/// The mesh of triangles given corner by corner: corners that agree on
/// point, normal and colour (RGBA, red in the low byte) are one vertex,
/// corners without a normal (`-1`) get a calculated one, triangles are
/// grouped by slot (`0..=slot_styles`).
#[allow(clippy::too_many_arguments)]
pub fn emit(points: &[[f64; 3]], normals: &[[f64; 3]], corner_point: &[u32], corner_normal: &mut [i64], corner_color: &[Option<u32>], triangle_slot: &[u32], slot_styles: usize, crease_angle: f64, any_color: bool) -> Mesh {
    emit_textured(points, normals, corner_point, corner_normal, corner_color, (&[], &[]), triangle_slot, slot_styles, crease_angle, any_color)
}

/// `emit`, the corners with texture coordinates besides: `uvs.1` is a
/// corner's index into `uvs.0` (-1, or past it, none: 0, 0); none at all
/// when it is empty.
#[allow(clippy::too_many_arguments)]
pub fn emit_textured(points: &[[f64; 3]], normals: &[[f64; 3]], corner_point: &[u32], corner_normal: &mut [i64], corner_color: &[Option<u32>], uvs: (&[[f32; 2]], &[i64]), triangle_slot: &[u32], slot_styles: usize, crease_angle: f64, any_color: bool) -> Mesh {
    let (uv_pool, corner_uv) = uvs;
    let textured = !corner_uv.is_empty();
    let calculated = if corner_normal.iter().any(|&n| n < 0) { calculate_normals(points, corner_point, corner_normal, normals.len(), crease_angle) } else { Vec::new() };
    let triangle_count = triangle_slot.len();
    let slot_count = slot_styles + 1;
    let mut slot_start = vec![0u32; slot_count + 1];
    for &s in triangle_slot {
        slot_start[s as usize + 1] += 3;
    }
    for s in 0..slot_count {
        slot_start[s + 1] += slot_start[s];
    }
    let mut cursor: Vec<u32> = slot_start[..slot_count].to_vec();
    let mut indices = vec![0u32; triangle_count * 3];
    let mut unify: HashMap<(u32, i64, Option<u32>, i64), u32> = HashMap::new();
    let mut mesh = Mesh::default();
    let finite = |v: f64| if v.is_finite() { v as f32 } else { 0.0 };
    for (t, &slot) in triangle_slot.iter().enumerate() {
        let s = slot as usize;
        for k in 0..3 {
            let c = t * 3 + k;
            let uv = if textured { corner_uv.get(c).copied().unwrap_or(-1) } else { -1 };
            let key = (corner_point[c], corner_normal[c], corner_color[c], uv);
            let next = mesh.positions.len() as u32;
            let v = *unify.entry(key).or_insert_with(|| {
                let p = points[corner_point[c] as usize];
                mesh.positions.push([finite(p[0]), finite(p[1]), finite(p[2])]);
                let n = corner_normal[c];
                let normal = if (n as usize) < normals.len() {
                    let v = normals[n as usize];
                    [finite(v[0]), finite(v[1]), finite(v[2])]
                } else {
                    calculated.get(n as usize - normals.len()).copied().unwrap_or([0.0, 0.0, 1.0])
                };
                mesh.normals.push(normal);
                if any_color {
                    let rgba = corner_color[c].unwrap_or(0xFFFF_FFFF);
                    mesh.colors.push(rgba.to_le_bytes());
                }
                if textured {
                    let t = usize::try_from(uv).ok().and_then(|i| uv_pool.get(i)).copied().unwrap_or_default();
                    mesh.uvs.push(t.map(|v| if v.is_finite() { v } else { 0.0 }));
                }
                next
            });
            indices[cursor[s] as usize] = v;
            cursor[s] += 1;
        }
    }
    mesh.indices = indices;
    for s in 0..slot_count {
        if slot_start[s + 1] > slot_start[s] {
            mesh.parts.push(Part { start: slot_start[s], count: slot_start[s + 1] - slot_start[s], slot: s as u32 });
        }
    }
    mesh
}

/// A normal for every corner that has none: at each point the triangles
/// go into groups within the crease angle of the group's first; a group
/// shares one normal, the sum of its triangles' (larger ones count more).
/// A corner's normal becomes `normal_count` plus its group's number.
fn calculate_normals(points: &[[f64; 3]], corner_point: &[u32], corner_normal: &mut [i64], normal_count: usize, crease_angle: f64) -> Vec<[f32; 3]> {
    // An angle in degrees, sometimes: nothing sensible is past a half turn in radians.
    let mut angle = if crease_angle.is_finite() && crease_angle > 0.0 { crease_angle } else { 0.0 };
    if angle > std::f64::consts::PI {
        angle *= std::f64::consts::PI / 180.0;
    }
    let cosine = angle.min(std::f64::consts::PI).cos() as f32;
    let point = |i: u32| {
        let p = points[i as usize];
        [p[0] as f32, p[1] as f32, p[2] as f32]
    };
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let triangles = corner_point.len() / 3;
    let mut weighted = Vec::with_capacity(triangles);
    let mut unit = Vec::with_capacity(triangles);
    for t in 0..triangles {
        let p0 = point(corner_point[t * 3]);
        let (a, b) = (sub(point(corner_point[t * 3 + 1]), p0), sub(point(corner_point[t * 3 + 2]), p0));
        let n = [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if len > 0.0 && len.is_finite() {
            weighted.push(n);
            unit.push([n[0] / len, n[1] / len, n[2] / len]);
        } else {
            weighted.push([0.0; 3]);
            unit.push([0.0; 3]);
        }
    }
    // The corners at each point.
    let mut by_point: HashMap<u32, Vec<usize>> = HashMap::new();
    for (c, &p) in corner_point.iter().enumerate() {
        if corner_normal[c] < 0 {
            by_point.entry(p).or_default().push(c);
        }
    }
    let mut keys: Vec<u32> = by_point.keys().copied().collect();
    keys.sort_unstable();
    let mut result: Vec<[f32; 3]> = Vec::new();
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    for p in keys {
        let mut leaders: Vec<[f32; 3]> = Vec::new();
        let mut sums: Vec<[f32; 3]> = Vec::new();
        let mut ids: Vec<usize> = Vec::new();
        for &c in &by_point[&p] {
            let t = c / 3;
            let u = unit[t];
            let mut best = None;
            let mut best_dot = -2.0f32;
            for (g, l) in leaders.iter().enumerate() {
                let d = dot(*l, u);
                if d > best_dot {
                    best_dot = d;
                    best = Some(g);
                }
            }
            let g = match best {
                Some(g) if !(best_dot < cosine && leaders.len() < MAX_NORMALS_PER_POINT) => g,
                _ => {
                    leaders.push(u);
                    sums.push([0.0; 3]);
                    ids.push(result.len() + ids.len());
                    leaders.len() - 1
                }
            };
            let w = weighted[t];
            sums[g] = [sums[g][0] + w[0], sums[g][1] + w[1], sums[g][2] + w[2]];
            corner_normal[c] = (normal_count + ids[g]) as i64;
        }
        for g in 0..leaders.len() {
            let s = sums[g];
            let len = dot(s, s).sqrt();
            result.push(if len > 0.0 && len.is_finite() { [s[0] / len, s[1] / len, s[2] / len] } else { leaders[g] });
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrices_compose_parent_first() {
        let translate = |x: f32| {
            let mut m = IDENTITY;
            m[12] = x;
            m
        };
        let mut scale = IDENTITY;
        scale[0] = 2.0;
        // Parent scales, child translates: the child's point x=1 at 1+1, scaled: 4.
        let scene = Scene {
            nodes: vec![
                Node { parent: None, local: scale, name: String::new(), mesh: None, materials: vec![], visible: true },
                Node { parent: Some(0), local: translate(1.0), name: String::new(), mesh: None, materials: vec![], visible: false },
            ],
            ..Default::default()
        };
        let w = scene.world_matrices();
        assert_eq!(transform_point(&w[1], [1.0, 0.0, 0.0]), [4.0, 0.0, 0.0]);
        assert_eq!(scene.shown(), vec![true, false]);
    }

    #[test]
    fn a_square_of_two_triangles_gets_shared_normals() {
        let points = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let corners = [0, 1, 2, 0, 2, 3];
        let mut normals = [-1i64; 6];
        let mesh = emit(&points, &[], &corners, &mut normals, &[None; 6], &[0, 0], 0, 0.5, false);
        assert_eq!(mesh.positions.len(), 4, "corners at a point share one vertex");
        assert!(mesh.normals.iter().all(|n| (n[2] - 1.0).abs() < 1e-6));
        assert_eq!(mesh.parts, vec![Part { start: 0, count: 6, slot: 0 }]);
    }

    #[test]
    fn a_fold_sharper_than_the_crease_angle_splits_the_normals() {
        // Two triangles at a right angle along the edge 0–1.
        let points = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let corners = [0, 1, 2, 1, 0, 3];
        let mut normals = [-1i64; 6];
        let mesh = emit(&points, &[], &corners, &mut normals, &[None; 6], &[0, 0], 0, 0.5, false);
        assert_eq!(mesh.positions.len(), 6, "the shared edge's points get a vertex a side");
    }
}

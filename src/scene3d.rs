//! A 3D scene as the 3D artwork of a PDF is drawn: meshes (vertices with
//! normals and, maybe, colours; triangles grouped by material slot),
//! materials, and a tree of nodes that place the meshes. Format-neutral:
//! the PRC reader builds it (`prc::scene`), the U3D one will. Matrices are
//! 4 × 4, column-major, for column vectors (OpenGL's convention).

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
    /// Three a triangle, front counter-clockwise.
    pub indices: Vec<u32>,
    pub parts: Vec<Part>,
}

impl Mesh {
    pub fn triangle_count(&self) -> usize {
        self.indices.len() / 3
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
}

impl Default for Material {
    /// What anything without a style of its own shows: a neutral grey with
    /// a white highlight about half as bright as the light (what the
    /// exporters' own pictures show; Caly.Rendering.Scene3D's choice).
    fn default() -> Material {
        Material { ambient: [0.75; 3], diffuse: [0.75; 3], specular: [0.5; 3], emissive: [0.0; 3], opacity: 1.0, reflectivity: 0.3, vertex_colors: false }
    }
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

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub meshes: Vec<Mesh>,
    pub materials: Vec<Material>,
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
        let mut out: Vec<bool> = Vec::with_capacity(self.nodes.len());
        for n in &self.nodes {
            let parent = n.parent.is_none_or(|p| out.get(p).copied().unwrap_or(true));
            out.push(n.visible && parent);
        }
        out
    }

    /// The box of what is shown, in scene coordinates; `None` when empty.
    pub fn bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let world = self.world_matrices();
        let shown = self.shown();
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
}

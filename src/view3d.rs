//! Showing a 3D scene on the page: the camera a PDF view gives and its
//! orbit, pan and zoom; the feature edges of the meshes; and the OpenGL
//! renderer egui calls back while it paints (`egui_glow::CallbackFn`):
//! the scene drawn into an off-screen multisampled framebuffer with a
//! depth and stencil buffer, the size of the part of the artwork in view,
//! and blitted into the window inside egui's clip. A view's cross section
//! cuts the model in the fragment shader, its cut filled through the
//! stencil (per part: the parity of the surfaces a pixel's ray crosses).
//!
//! PDF cameras (`C2W`) look along their +Z with +Y up and, as files are
//! written, +X to the viewer's left; the orbit's centre is `CO` along +Z.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use glow::HasContext;

use crate::pdf3d::{Binding, Projection, View};
use crate::scene3d::{Blend, MAX_TEXTURE_LAYERS, Mat4, NodeLook, Primitive, Scene};

pub type V3 = [f64; 3];

fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 1e-300 { scale(a, 1.0 / l) } else { [0.0, 0.0, 1.0] }
}

/// Rotates `v` round the unit axis `k` by `angle` (Rodrigues).
fn rotate(v: V3, k: V3, angle: f64) -> V3 {
    let (s, c) = angle.sin_cos();
    add(add(scale(v, c), scale(cross(k, v), s)), scale(k, dot(k, v) * (1.0 - c)))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Lens {
    /// Vertical field of view in radians is worked out per frame from
    /// `fov` (radians) across `binding`.
    Perspective { fov: f64, binding: Binding },
    /// `extent` scene units across `binding`.
    Orthographic { extent: f64, binding: Binding },
}

/// Where the camera is and how it sees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// The centre of orbit.
    pub target: V3,
    /// From the target to the eye, along `back`.
    pub distance: f64,
    /// The eye's axes in the scene: right, up and back (OpenGL's eye
    /// space: the eye looks along -back).
    pub right: V3,
    pub up: V3,
    pub back: V3,
    pub lens: Lens,
}

impl Camera {
    /// The camera of a PDF view, or one that frames `bounds` from an
    /// oblique direction when the view gives none.
    pub fn of_view(view: Option<&View>, bounds: Option<([f32; 3], [f32; 3])>) -> Camera {
        let (center, radius) = match bounds {
            Some((lo, hi)) => {
                let c = [f64::from(lo[0] + hi[0]) / 2.0, f64::from(lo[1] + hi[1]) / 2.0, f64::from(lo[2] + hi[2]) / 2.0];
                let d = [f64::from(hi[0] - lo[0]), f64::from(hi[1] - lo[1]), f64::from(hi[2] - lo[2])];
                (c, (dot(d, d).sqrt() / 2.0).max(1e-6))
            }
            None => ([0.0; 3], 1.0),
        };
        let lens = match view.and_then(|v| v.projection) {
            Some(Projection::Orthographic { scale, binding }) if scale > 0.0 && scale.is_finite() => Lens::Orthographic { extent: 1.0 / f64::from(scale), binding },
            Some(Projection::Perspective { fov, binding }) if fov > 0.0 && fov < 180.0 => Lens::Perspective { fov: f64::from(fov).to_radians(), binding },
            _ => Lens::Perspective { fov: 30f64.to_radians(), binding: Binding::Min },
        };
        if let Some(c) = view.and_then(|v| v.c2w) {
            let c: Vec<f64> = c.iter().map(|&v| f64::from(v)).collect();
            let x = [c[0], c[1], c[2]];
            let y = [c[3], c[4], c[5]];
            let z = [c[6], c[7], c[8]];
            let position = [c[9], c[10], c[11]];
            let mut forward = unit(z);
            if dot(z, z) < 1e-24 {
                forward = [0.0, 0.0, 1.0];
            }
            let up = unit(y);
            // X to the viewer's left as files are written: right is -X;
            // made from the others, so that the axes are square.
            let right = unit(cross(forward, up));
            let _ = x;
            let orbit = view.and_then(|v| v.orbit).map(f64::from).filter(|d| d.is_finite() && *d > 1e-9);
            let distance = orbit.unwrap_or_else(|| dot(sub(center, position), forward).max(radius));
            let target = add(position, scale(forward, distance));
            let up = unit(cross(right, forward));
            return Camera { target, distance, right, up, back: scale(forward, -1.0), lens };
        }
        // No camera: from the front right, above, the whole box in view.
        let back = unit([1.0, -1.0, 0.8]);
        let right = unit(cross([0.0, 0.0, 1.0], back));
        let up = cross(back, right);
        let lens = match lens {
            Lens::Orthographic { binding, .. } => Lens::Orthographic { extent: radius * 2.4, binding },
            other => other,
        };
        let fov = match lens {
            Lens::Perspective { fov, .. } => fov,
            Lens::Orthographic { .. } => 30f64.to_radians(),
        };
        let distance = radius * 1.15 / (fov / 2.0).tan();
        Camera { target: center, distance, right, up, back, lens }
    }

    pub fn eye(&self) -> V3 {
        add(self.target, scale(self.back, self.distance))
    }

    /// Turns the camera round the target: `yaw` round its up axis, `pitch`
    /// round its right axis (radians).
    pub fn orbit(&mut self, yaw: f64, pitch: f64) {
        // Round the camera's up, then round its new right; the axes made
        // square again (right = up × back).
        let up = self.up;
        let back = rotate(self.back, up, -yaw);
        let right = rotate(self.right, up, -yaw);
        self.back = unit(rotate(back, right, -pitch));
        self.up = unit(rotate(up, right, -pitch));
        self.right = unit(cross(self.up, self.back));
        self.up = unit(cross(self.back, self.right));
    }

    /// Scene units a pixel at the target, for a viewport `height` pixels
    /// high of aspect `aspect`.
    pub fn units_per_pixel(&self, width: f64, height: f64) -> f64 {
        let half = self.half_height(width / height.max(1.0));
        2.0 * half / height.max(1.0)
    }

    /// Moves the target by pixels of the view (right and up positive).
    pub fn pan(&mut self, dx: f64, dy: f64, width: f64, height: f64) {
        let u = self.units_per_pixel(width, height);
        self.target = add(self.target, add(scale(self.right, -dx * u), scale(self.up, dy * u)));
    }

    pub fn is_perspective(&self) -> bool {
        matches!(self.lens, Lens::Perspective { .. })
    }

    /// Switches between a perspective (30° across the same side) and an
    /// orthographic lens, the model as large at the target as before.
    pub fn set_perspective(&mut self, on: bool) {
        const FOV: f64 = std::f64::consts::FRAC_PI_6;
        match (self.lens, on) {
            (Lens::Orthographic { extent, binding }, true) => {
                self.distance = (extent / (2.0 * (FOV / 2.0).tan())).max(1e-9);
                self.lens = Lens::Perspective { fov: FOV, binding };
            }
            (Lens::Perspective { fov, binding }, false) => {
                self.lens = Lens::Orthographic { extent: (2.0 * (fov / 2.0).tan() * self.distance).max(1e-12), binding };
            }
            _ => {}
        }
    }

    /// Brings the model nearer (`factor` > 1) or further.
    pub fn zoom(&mut self, factor: f64) {
        let factor = factor.clamp(0.01, 100.0);
        match &mut self.lens {
            Lens::Perspective { .. } => self.distance = (self.distance / factor).max(1e-9),
            Lens::Orthographic { extent, .. } => *extent = (*extent / factor).max(1e-12),
        }
    }

    /// Half the height of the view at the target, in scene units.
    fn half_height(&self, aspect: f64) -> f64 {
        let across = |binding: Binding, value: f64| -> f64 {
            // `value` across the bound dimension, as a height.
            let vertical = match binding {
                Binding::Width => false,
                Binding::Height => true,
                Binding::Min => aspect >= 1.0,
                Binding::Max => aspect < 1.0,
            };
            if vertical { value } else { value / aspect.max(1e-9) }
        };
        match self.lens {
            Lens::Orthographic { extent, binding } => across(binding, extent) / 2.0,
            Lens::Perspective { fov, binding } => {
                let half_tan = (fov / 2.0).tan();
                across(binding, half_tan) * self.distance
            }
        }
    }

    /// The view matrix (scene to eye).
    pub fn view_matrix(&self) -> Mat4 {
        let e = self.eye();
        let (r, u, b) = (self.right, self.up, self.back);
        [
            r[0] as f32, u[0] as f32, b[0] as f32, 0.0,
            r[1] as f32, u[1] as f32, b[1] as f32, 0.0,
            r[2] as f32, u[2] as f32, b[2] as f32, 0.0,
            -dot(r, e) as f32, -dot(u, e) as f32, -dot(b, e) as f32, 1.0,
        ]
    }

    /// The projection for a viewport of `aspect`, depth to cover a sphere
    /// of `radius` round `center`.
    pub fn projection(&self, aspect: f64, center: V3, radius: f64) -> Mat4 {
        let half_h = self.half_height(aspect);
        let half_w = half_h * aspect;
        let to_center = dot(sub(center, self.eye()), scale(self.back, -1.0));
        let radius = radius.max(1e-6);
        match self.lens {
            Lens::Orthographic { .. } => {
                let near = to_center - radius * 1.5;
                let far = to_center + radius * 1.5;
                ortho(-half_w, half_w, -half_h, half_h, near, far)
            }
            Lens::Perspective { .. } => {
                let far = (to_center + radius * 1.5).max(1e-6);
                let near = (to_center - radius * 1.5).max(far / 2000.0);
                // The frustum through the view's half height at the target.
                let k = near / self.distance.max(1e-12);
                frustum(-half_w * k, half_w * k, -half_h * k, half_h * k, near, far)
            }
        }
    }
}

fn ortho(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64) -> Mat4 {
    [
        (2.0 / (r - l)) as f32, 0.0, 0.0, 0.0,
        0.0, (2.0 / (t - b)) as f32, 0.0, 0.0,
        0.0, 0.0, (-2.0 / (f - n)) as f32, 0.0,
        (-(r + l) / (r - l)) as f32, (-(t + b) / (t - b)) as f32, (-(f + n) / (f - n)) as f32, 1.0,
    ]
}

fn frustum(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64) -> Mat4 {
    [
        (2.0 * n / (r - l)) as f32, 0.0, 0.0, 0.0,
        0.0, (2.0 * n / (t - b)) as f32, 0.0, 0.0,
        ((r + l) / (r - l)) as f32, ((t + b) / (t - b)) as f32, (-(f + n) / (f - n)) as f32, -1.0,
        0.0, 0.0, (-2.0 * f * n / (f - n)) as f32, 0.0,
    ]
}

/// The matrix that takes the part `[x0, x1] × [y0, y1]` of normalised
/// device coordinates to the whole: a view of only a part of the artwork.
pub fn sub_view(x0: f64, x1: f64, y0: f64, y1: f64) -> Mat4 {
    let (sx, sy) = (2.0 / (x1 - x0), 2.0 / (y1 - y0));
    [sx as f32, 0.0, 0.0, 0.0, 0.0, sy as f32, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, (-(x1 + x0) / (x1 - x0)) as f32, (-(y1 + y0) / (y1 - y0)) as f32, 0.0, 1.0]
}

/// The edges a CAD drawing outlines: where two triangles meet at
/// `crease_degrees` or more, and where a triangle has no neighbour. Pairs
/// of vertex indices of the mesh; points are matched by position, as
/// vertices are split where normals differ.
pub fn feature_edges(mesh: &crate::scene3d::Mesh, crease_degrees: f32) -> Vec<u32> {
    use std::collections::HashMap;
    let key = |i: u32| {
        let p = mesh.positions[i as usize];
        [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()]
    };
    let mut point_of: HashMap<[u32; 3], u32> = HashMap::new();
    let mut points = Vec::with_capacity(mesh.positions.len());
    for i in 0..mesh.positions.len() as u32 {
        let next = point_of.len() as u32;
        points.push(*point_of.entry(key(i)).or_insert(next));
    }
    let normal = |t: usize| {
        let p = |k: usize| mesh.positions[mesh.indices[t * 3 + k] as usize];
        let (a, b, c) = (p(0), p(1), p(2));
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if l > 0.0 { [n[0] / l, n[1] / l, n[2] / l] } else { [0.0; 3] }
    };
    // Per edge of points: a vertex pair to draw it with and its triangles.
    type Edge = ((u32, u32), Vec<usize>);
    let mut edges: HashMap<(u32, u32), Edge> = HashMap::new();
    for t in 0..mesh.indices.len() / 3 {
        for (a, b) in [(0, 1), (1, 2), (2, 0)] {
            let (va, vb) = (mesh.indices[t * 3 + a], mesh.indices[t * 3 + b]);
            let (pa, pb) = (points[va as usize], points[vb as usize]);
            if pa == pb {
                continue;
            }
            let k = if pa < pb { (pa, pb) } else { (pb, pa) };
            edges.entry(k).or_insert(((va, vb), Vec::new())).1.push(t);
        }
    }
    let cosine = crease_degrees.to_radians().cos();
    let mut out = Vec::new();
    let mut keys: Vec<_> = edges.keys().copied().collect();
    keys.sort_unstable();
    for k in keys {
        let ((va, vb), ts) = &edges[&k];
        let sharp = match ts.as_slice() {
            [a, b] => {
                let (n, m) = (normal(*a), normal(*b));
                n[0] * m[0] + n[1] * m[1] + n[2] * m[2] < cosine
            }
            // A border, or an edge of more than two triangles.
            _ => true,
        };
        if sharp {
            out.push(*va);
            out.push(*vb);
        }
    }
    out
}

/// How the artwork is drawn (the `RM` names of a 3D view, ISO 32000-1
/// 13.6.6, gathered into the ones drawn).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RenderMode {
    Solid,
    /// Solid with its edges outlined.
    SolidOutline,
    /// The surfaces let the ones behind show through.
    Transparent,
    /// Light, unlit surfaces with their edges outlined, as a drawing.
    Illustration,
    Wireframe,
}

impl RenderMode {
    pub const ALL: [RenderMode; 5] = [RenderMode::Solid, RenderMode::SolidOutline, RenderMode::Transparent, RenderMode::Illustration, RenderMode::Wireframe];

    pub fn of_name(name: Option<&str>) -> RenderMode {
        match name {
            Some("SolidOutline" | "SolidWireframe" | "HiddenWireframe" | "ShadedWireframe") => RenderMode::SolidOutline,
            Some("Transparent" | "TransparentWireframe" | "SolidTransparent") => RenderMode::Transparent,
            Some("Illustration" | "ShadedIllustration" | "ShadedVertices") => RenderMode::Illustration,
            Some("Wireframe" | "BoundingBox" | "TransparentBoundingBox" | "TransparentBoundingBoxOutline") => RenderMode::Wireframe,
            _ => RenderMode::Solid,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RenderMode::Solid => tr!("Solid", "Сплошной"),
            RenderMode::SolidOutline => tr!("Solid with outlines", "Сплошной с контурами"),
            RenderMode::Transparent => tr!("Transparent", "Прозрачный"),
            RenderMode::Illustration => tr!("Illustration", "Иллюстрация"),
            RenderMode::Wireframe => tr!("Wireframe", "Каркас"),
        }
    }
}

/// The lights the model is lit by (the `LS` names of a 3D view).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lighting {
    /// A key light from above left and a fill from the camera (the file's
    /// own lights, `Artwork`, are not read: this stands for them).
    Standard,
    /// One light from the camera.
    Headlamp,
    /// Three white lights round the camera.
    White,
    /// A warm key light from above, a cool fill.
    Day,
    /// Dim blue lights.
    Night,
    /// One strong light from the side, little ambient light.
    Hard,
    /// No lights: the surfaces in their own colours.
    Off,
}

/// A light in eye space: towards it, and its colour.
type Light = ([f32; 3], [f32; 3]);

impl Lighting {
    pub const ALL: [Lighting; 7] = [Lighting::Standard, Lighting::Headlamp, Lighting::White, Lighting::Day, Lighting::Night, Lighting::Hard, Lighting::Off];

    pub fn of_name(name: Option<&str>) -> Lighting {
        match name {
            Some("Headlamp") => Lighting::Headlamp,
            Some("White" | "CAD") => Lighting::White,
            Some("Day") => Lighting::Day,
            Some("Night" | "Blue") => Lighting::Night,
            Some("Hard") => Lighting::Hard,
            Some("None") => Lighting::Off,
            _ => Lighting::Standard,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Lighting::Standard => tr!("Standard lights", "Стандартное освещение"),
            Lighting::Headlamp => tr!("Headlamp", "Налобный фонарь"),
            Lighting::White => tr!("White lights", "Белый свет"),
            Lighting::Day => tr!("Day lights", "Дневной свет"),
            Lighting::Night => tr!("Night lights", "Ночной свет"),
            Lighting::Hard => tr!("Hard light", "Резкий свет"),
            Lighting::Off => tr!("No lights", "Без освещения"),
        }
    }

    /// The ambient share and up to three lights.
    fn lights(self) -> (f32, Vec<Light>) {
        let n = |v: [f32; 3]| {
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            [v[0] / l, v[1] / l, v[2] / l]
        };
        match self {
            Lighting::Standard => (0.25, vec![(n([-0.5, 0.6, 0.65]), [0.7; 3]), ([0.0, 0.0, 1.0], [0.35; 3])]),
            Lighting::Headlamp => (0.25, vec![([0.0, 0.0, 1.0], [0.85; 3])]),
            Lighting::White => (0.2, vec![(n([-0.6, 0.5, 0.6]), [0.5; 3]), (n([0.6, 0.4, 0.6]), [0.4; 3]), (n([0.0, -0.6, 0.6]), [0.3; 3])]),
            Lighting::Day => (0.3, vec![(n([-0.4, 0.8, 0.5]), [0.85, 0.8, 0.7]), (n([0.6, -0.2, 0.7]), [0.25, 0.3, 0.4])]),
            Lighting::Night => (0.1, vec![(n([0.3, 0.7, 0.6]), [0.3, 0.35, 0.6]), (n([-0.5, -0.2, 0.8]), [0.1, 0.12, 0.25])]),
            Lighting::Hard => (0.08, vec![(n([-0.7, 0.5, 0.6]), [1.1; 3])]),
            Lighting::Off => (0.0, Vec::new()),
        }
    }
}

/// The backgrounds offered besides the document's.
pub const BACKGROUNDS: [[f32; 3]; 5] = [[1.0, 1.0, 1.0], [0.85, 0.85, 0.85], [0.5, 0.5, 0.5], [0.2, 0.2, 0.2], [0.0, 0.0, 0.0]];

/// What a frame needs besides the scene.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub camera: Camera,
    pub mode: RenderMode,
    pub background: [f32; 3],
    pub lighting: Lighting,
    /// Physical pixels a point of the interface: the size of points.
    pub pixels_per_point: f32,
}

/// A view's cross section as drawn: the model on the side of the plane
/// its normal points to is cut away.
#[derive(Debug, Default)]
pub struct Section {
    pub normal: V3,
    pub point: V3,
    /// The plane drawn: its colour and opacity.
    pub plane: Option<([f32; 3], f32)>,
    /// The line where the plane cuts the model drawn, in this colour.
    pub intersection: Option<[f32; 3]>,
    /// The cut filled, in the colour of each part.
    pub caps: bool,
    /// What is cut away drawn see-through.
    pub transparent: bool,
    /// Where the plane cuts the triangles shown: two points a segment, in
    /// world coordinates.
    pub lines: Vec<[f32; 3]>,
    /// The nodes the plane cuts through, ascending.
    pub cut: Vec<usize>,
}

/// The opacity of what a cross section cuts away when it is shown
/// see-through (`ST`).
const CUT_AWAY_OPACITY: f32 = 0.2;

/// The normal of a cross section's plane: the axis its orientation leaves
/// null, turned about the other two in their order, right-handed round the
/// world's axes. The landing gear's six section views each look straight
/// at their plane from the side so read: from the side cut away.
pub fn section_normal(orientation: &[Option<f32>; 3]) -> V3 {
    const AXES: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let start = orientation.iter().position(Option::is_none).unwrap_or(0);
    let mut n = AXES[start];
    for (k, angle) in orientation.iter().enumerate() {
        if k != start
            && let Some(a) = angle
        {
            n = rotate(n, AXES[k], f64::from(*a).to_radians());
        }
    }
    unit(n)
}

impl Section {
    /// Cross section `s` of the triangles of `scene` that `visible` shows.
    pub fn of(s: &crate::pdf3d::CrossSection, scene: &Scene, visible: &[bool]) -> Section {
        let normal = section_normal(&s.orientation);
        let point = s.center.map(f64::from);
        let level = dot(normal, point);
        let world = scene.world_matrices();
        let shown = scene.shown_with(visible);
        let mut lines = Vec::new();
        let mut cut = Vec::new();
        for (i, node) in scene.nodes.iter().enumerate() {
            let (Some(m), true) = (node.mesh, shown[i]) else { continue };
            let Some(mesh) = scene.meshes.get(m) else { continue };
            if mesh.overlay || mesh.primitive != Primitive::Triangles {
                continue;
            }
            let points: Vec<V3> = mesh.positions.iter().map(|&p| crate::scene3d::transform_point(&world[i], p).map(f64::from)).collect();
            let side: Vec<f64> = points.iter().map(|&p| dot(normal, p) - level).collect();
            let before = lines.len();
            for t in mesh.indices.as_chunks::<3>().0 {
                let [a, b, c] = t.map(|k| k as usize);
                if a >= points.len() || b >= points.len() || c >= points.len() {
                    continue;
                }
                // A corner on the plane counts as kept: a triangle across
                // it has two sides that cross.
                let mut ends = [[0.0f32; 3]; 2];
                let mut found = 0;
                for (u, v) in [(a, b), (b, c), (c, a)] {
                    let (su, sv) = (side[u], side[v]);
                    if (su > 0.0) != (sv > 0.0) {
                        if found < 2 {
                            ends[found] = add(points[u], scale(sub(points[v], points[u]), su / (su - sv))).map(|x| x as f32);
                        }
                        found += 1;
                    }
                }
                if found == 2 {
                    lines.extend(ends);
                }
            }
            if lines.len() > before {
                cut.push(i);
            }
        }
        Section {
            normal,
            point,
            plane: s.plane_visible.then_some((s.plane_color, s.plane_opacity)),
            intersection: s.intersection_visible.then_some(s.intersection_color),
            caps: s.caps,
            transparent: s.transparent,
            lines,
            cut,
        }
    }

    /// The square on the plane that covers the scene (centre `center`,
    /// radius `radius`), as two triangles facing `eye`, and its normal.
    fn square(&self, center: V3, radius: f64, eye: V3) -> ([[f32; 3]; 6], [f32; 3]) {
        let n = if dot(self.normal, sub(eye, self.point)) >= 0.0 { self.normal } else { scale(self.normal, -1.0) };
        let middle = sub(center, scale(n, dot(n, sub(center, self.point))));
        let least = (0..3).min_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs())).unwrap_or(0);
        let mut axis = [0.0; 3];
        axis[least] = 1.0;
        let h = radius.max(1e-6) * 1.5;
        let u = scale(unit(cross(n, axis)), h);
        // u × v = n: counter-clockwise seen from where n points.
        let v = cross(n, u);
        let at = |su: f64, sv: f64| add(add(middle, scale(u, su)), scale(v, sv)).map(|x| x as f32);
        ([at(-1.0, -1.0), at(1.0, -1.0), at(1.0, 1.0), at(-1.0, -1.0), at(1.0, 1.0), at(-1.0, 1.0)], n.map(|x| x as f32))
    }
}

/// GL objects to delete once the frame that may draw them is painted.
static GARBAGE: Mutex<Vec<Garbage>> = Mutex::new(Vec::new());

enum Garbage {
    Buffer(glow::Buffer),
    VertexArray(glow::VertexArray),
    Program(glow::Program),
    Framebuffer(glow::Framebuffer),
    Renderbuffer(glow::Renderbuffer),
    Texture(glow::Texture),
}

/// Deletes what renderers left: at the start of a frame, and in a callback.
pub fn delete_garbage(gl: &glow::Context) {
    let list = std::mem::take(&mut *GARBAGE.lock().unwrap_or_else(|e| e.into_inner()));
    for g in list {
        unsafe {
            match g {
                Garbage::Buffer(b) => gl.delete_buffer(b),
                Garbage::VertexArray(v) => gl.delete_vertex_array(v),
                Garbage::Program(p) => gl.delete_program(p),
                Garbage::Framebuffer(f) => gl.delete_framebuffer(f),
                Garbage::Renderbuffer(r) => gl.delete_renderbuffer(r),
                Garbage::Texture(t) => gl.delete_texture(t),
            }
        }
    }
}

struct GpuMesh {
    vao: glow::VertexArray,
    buffers: Vec<glow::Buffer>,
    edges: Option<(glow::Buffer, i32)>,
    /// The mesh's own lines (a markup's).
    lines: Option<(glow::Buffer, i32)>,
}

struct Target {
    fbo: glow::Framebuffer,
    color: glow::Renderbuffer,
    depth: glow::Renderbuffer,
    size: (i32, i32),
}

/// Vertices drawn as arrays, filled again when they change.
struct Dynamic {
    vao: glow::VertexArray,
    positions: glow::Buffer,
    normals: glow::Buffer,
    count: i32,
}

/// The GL side of one artwork, made in the first callback.
#[derive(Default)]
pub struct Renderer {
    program: Option<Program>,
    meshes: Vec<GpuMesh>,
    target: Option<Target>,
    failed: Option<String>,
    /// A square on a section's plane (its caps, the plane), and the
    /// section's intersection, uploaded for `lines_of`.
    quad: Option<Dynamic>,
    lines: Option<Dynamic>,
    lines_of: Option<Arc<Section>>,
    /// The scene's textures, mipmapped; None for one too large.
    textures: Vec<Option<glow::Texture>>,
}

struct Program {
    program: glow::Program,
    mvp: Option<glow::UniformLocation>,
    model_view: Option<glow::UniformLocation>,
    normal_matrix: Option<glow::UniformLocation>,
    ambient: Option<glow::UniformLocation>,
    diffuse: Option<glow::UniformLocation>,
    specular: Option<glow::UniformLocation>,
    emissive: Option<glow::UniformLocation>,
    opacity: Option<glow::UniformLocation>,
    shininess: Option<glow::UniformLocation>,
    use_colors: Option<glow::UniformLocation>,
    flat: Option<glow::UniformLocation>,
    flat_color: Option<glow::UniformLocation>,
    lights: Option<glow::UniformLocation>,
    light_dir: Option<glow::UniformLocation>,
    light_color: Option<glow::UniformLocation>,
    ambient_share: Option<glow::UniformLocation>,
    unlit: Option<glow::UniformLocation>,
    whiten: Option<glow::UniformLocation>,
    point_size: Option<glow::UniformLocation>,
    round: Option<glow::UniformLocation>,
    clip: Option<glow::UniformLocation>,
    clip_on: Option<glow::UniformLocation>,
    layers: Option<glow::UniformLocation>,
    samplers: [Option<glow::UniformLocation>; MAX_TEXTURE_LAYERS],
    blend: Option<glow::UniformLocation>,
    intensity: Option<glow::UniformLocation>,
    constant: Option<glow::UniformLocation>,
    tex_matrix: Option<glow::UniformLocation>,
}

impl Drop for Renderer {
    fn drop(&mut self) {
        let mut garbage = GARBAGE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = self.program.take() {
            garbage.push(Garbage::Program(p.program));
        }
        for m in self.meshes.drain(..) {
            garbage.push(Garbage::VertexArray(m.vao));
            garbage.extend(m.buffers.into_iter().map(Garbage::Buffer));
            for (b, _) in m.edges.into_iter().chain(m.lines) {
                garbage.push(Garbage::Buffer(b));
            }
        }
        if let Some(t) = self.target.take() {
            garbage.push(Garbage::Framebuffer(t.fbo));
            garbage.push(Garbage::Renderbuffer(t.color));
            garbage.push(Garbage::Renderbuffer(t.depth));
        }
        for d in self.quad.take().into_iter().chain(self.lines.take()) {
            garbage.push(Garbage::VertexArray(d.vao));
            garbage.push(Garbage::Buffer(d.positions));
            garbage.push(Garbage::Buffer(d.normals));
        }
        garbage.extend(self.textures.drain(..).flatten().map(Garbage::Texture));
    }
}

const VERTEX: &str = r#"#version 330 core
layout(location = 0) in vec3 a_position;
layout(location = 1) in vec3 a_normal;
layout(location = 2) in vec4 a_color;
layout(location = 3) in vec2 a_uv;
uniform mat4 u_mvp;
uniform mat4 u_model_view;
uniform mat3 u_normal_matrix;
uniform float u_point_size;
out vec3 v_normal;
out vec3 v_eye;
out vec4 v_color;
out vec2 v_uv;
void main() {
    v_normal = u_normal_matrix * a_normal;
    v_eye = (u_model_view * vec4(a_position, 1.0)).xyz;
    v_color = a_color;
    v_uv = a_uv;
    gl_Position = u_mvp * vec4(a_position, 1.0);
    gl_PointSize = u_point_size;
}
"#;

const FRAGMENT: &str = r#"#version 330 core
in vec3 v_normal;
in vec3 v_eye;
in vec4 v_color;
in vec2 v_uv;
uniform vec3 u_ambient;
uniform vec3 u_diffuse;
uniform vec3 u_specular;
uniform vec3 u_emissive;
uniform float u_opacity;
uniform float u_shininess;
uniform bool u_use_colors;
uniform bool u_flat;
uniform vec4 u_flat_color;
uniform int u_lights;
uniform vec3 u_light_dir[3];
uniform vec3 u_light_color[3];
uniform float u_ambient_share;
uniform bool u_unlit;
uniform float u_whiten;
uniform bool u_round;
uniform vec4 u_clip;
uniform bool u_clip_on;
// Texture layers (scene3d::TextureLayer): blend 0 multiply, 1 add,
// 2 replace, 3 blend by the constant, or the texel's alpha when it is
// below 0.
uniform int u_layers;
uniform sampler2D u_tex0;
uniform sampler2D u_tex1;
uniform sampler2D u_tex2;
uniform sampler2D u_tex3;
uniform int u_blend[4];
uniform float u_intensity[4];
uniform float u_constant[4];
uniform mat4 u_tex_matrix[4];
out vec4 o_color;
vec2 uv(int i) {
    return (u_tex_matrix[i] * vec4(v_uv, 0.0, 1.0)).xy;
}
vec4 layer(vec4 c, vec4 t, int i) {
    t.rgb *= u_intensity[i];
    int b = u_blend[i];
    if (b == 0) return c * t;
    if (b == 1) return vec4(c.rgb + t.rgb, c.a * t.a);
    if (b == 2) return vec4(t.rgb, t.a * u_opacity);
    float f = u_constant[i] < 0.0 ? t.a : u_constant[i];
    return vec4(mix(c.rgb, t.rgb, f), c.a);
}
void main() {
    // A cross section: what is on the side of the plane (in eye space)
    // its normal points to is cut away.
    if (u_clip_on && dot(u_clip.xyz, v_eye) + u_clip.w > 0.0) discard;
    if (u_round) {
        vec2 d = gl_PointCoord - vec2(0.5);
        if (dot(d, d) > 0.25) discard;
    }
    if (u_flat) {
        o_color = u_flat_color;
        return;
    }
    vec3 diffuse = u_use_colors ? v_color.rgb : u_diffuse;
    float alpha = u_opacity * (u_use_colors ? v_color.a : 1.0);
    vec3 c;
    // The highlight, added after the textures.
    vec3 highlight = vec3(0.0);
    if (u_unlit) {
        c = diffuse + u_emissive;
    } else {
        vec3 n = normalize(v_normal);
        // Both sides of a surface are lit: CAD meshes are not always closed
        // or wound one way.
        if (!gl_FrontFacing) n = -n;
        vec3 v = normalize(-v_eye);
        c = u_emissive + u_ambient * u_ambient_share;
        for (int i = 0; i < u_lights; i++) {
            vec3 l = u_light_dir[i];
            float d = max(dot(n, l), 0.0);
            float s = d > 0.0 ? pow(max(dot(n, normalize(l + v)), 0.0), u_shininess) : 0.0;
            c += u_light_color[i] * diffuse * d;
            highlight += u_light_color[i] * u_specular * s;
        }
    }
    vec4 r = vec4(c, alpha);
    if (u_layers > 0) r = layer(r, texture(u_tex0, uv(0)), 0);
    if (u_layers > 1) r = layer(r, texture(u_tex1, uv(1)), 1);
    if (u_layers > 2) r = layer(r, texture(u_tex2, uv(2)), 2);
    if (u_layers > 3) r = layer(r, texture(u_tex3, uv(3)), 3);
    o_color = vec4(mix(r.rgb + highlight, vec3(1.0), u_whiten), r.a);
}
"#;

impl Renderer {
    pub fn failed(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    unsafe fn compile(gl: &glow::Context) -> Result<Program, String> {
        unsafe {
            let program = gl.create_program()?;
            let mut shaders = Vec::new();
            for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
                let s = gl.create_shader(kind)?;
                gl.shader_source(s, source);
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    let log = gl.get_shader_info_log(s);
                    gl.delete_shader(s);
                    gl.delete_program(program);
                    return Err(format!("shader: {log}"));
                }
                gl.attach_shader(program, s);
                shaders.push(s);
            }
            gl.link_program(program);
            for s in shaders {
                gl.detach_shader(program, s);
                gl.delete_shader(s);
            }
            if !gl.get_program_link_status(program) {
                let log = gl.get_program_info_log(program);
                gl.delete_program(program);
                return Err(format!("program: {log}"));
            }
            let u = |name: &str| gl.get_uniform_location(program, name);
            Ok(Program {
                program,
                mvp: u("u_mvp"),
                model_view: u("u_model_view"),
                normal_matrix: u("u_normal_matrix"),
                ambient: u("u_ambient"),
                diffuse: u("u_diffuse"),
                specular: u("u_specular"),
                emissive: u("u_emissive"),
                opacity: u("u_opacity"),
                shininess: u("u_shininess"),
                use_colors: u("u_use_colors"),
                flat: u("u_flat"),
                flat_color: u("u_flat_color"),
                lights: u("u_lights"),
                light_dir: u("u_light_dir"),
                light_color: u("u_light_color"),
                ambient_share: u("u_ambient_share"),
                unlit: u("u_unlit"),
                whiten: u("u_whiten"),
                point_size: u("u_point_size"),
                round: u("u_round"),
                clip: u("u_clip"),
                clip_on: u("u_clip_on"),
                layers: u("u_layers"),
                samplers: std::array::from_fn(|i| u(&format!("u_tex{i}"))),
                blend: u("u_blend"),
                intensity: u("u_intensity"),
                constant: u("u_constant"),
                tex_matrix: u("u_tex_matrix"),
            })
        }
    }

    unsafe fn upload(gl: &glow::Context, scene: &Scene) -> Result<Vec<GpuMesh>, String> {
        let mut out = Vec::with_capacity(scene.meshes.len());
        for mesh in &scene.meshes {
            unsafe {
                let vao = gl.create_vertex_array()?;
                gl.bind_vertex_array(Some(vao));
                let mut buffers = Vec::new();
                let attribute = |gl: &glow::Context, location: u32, bytes: &[u8], size: i32, kind: u32, normalized: bool| -> Result<glow::Buffer, String> {
                    let b = gl.create_buffer()?;
                    gl.bind_buffer(glow::ARRAY_BUFFER, Some(b));
                    gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes, glow::STATIC_DRAW);
                    gl.enable_vertex_attrib_array(location);
                    // glVertexAttribPointer, whatever the type: bytes of
                    // colours are normalised to 0–1.
                    gl.vertex_attrib_pointer_f32(location, size, kind, normalized, 0, 0);
                    Ok(b)
                };
                let floats = |v: &[[f32; 3]]| -> Vec<u8> { v.iter().flat_map(|p| p.iter().flat_map(|f| f.to_le_bytes())).collect() };
                buffers.push(attribute(gl, 0, &floats(&mesh.positions), 3, glow::FLOAT, false)?);
                buffers.push(attribute(gl, 1, &floats(&mesh.normals), 3, glow::FLOAT, false)?);
                if mesh.colors.len() == mesh.positions.len() && !mesh.colors.is_empty() {
                    let bytes: Vec<u8> = mesh.colors.iter().flatten().copied().collect();
                    buffers.push(attribute(gl, 2, &bytes, 4, glow::UNSIGNED_BYTE, true)?);
                } else {
                    gl.disable_vertex_attrib_array(2);
                    gl.vertex_attrib_4_f32(2, 1.0, 1.0, 1.0, 1.0);
                }
                if mesh.uvs.len() == mesh.positions.len() && !mesh.uvs.is_empty() {
                    let bytes: Vec<u8> = mesh.uvs.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
                    buffers.push(attribute(gl, 3, &bytes, 2, glow::FLOAT, false)?);
                } else {
                    gl.disable_vertex_attrib_array(3);
                    gl.vertex_attrib_4_f32(3, 0.0, 0.0, 0.0, 1.0);
                }
                let ebo = gl.create_buffer()?;
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ebo));
                let indices: Vec<u8> = mesh.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &indices, glow::STATIC_DRAW);
                buffers.push(ebo);
                gl.bind_vertex_array(None);
                gl.bind_buffer(glow::ARRAY_BUFFER, None);
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
                // The outline's edges and the mesh's own lines, index
                // buffers of their own.
                let index_buffer = |gl: &glow::Context, list: &[u32]| -> Result<Option<(glow::Buffer, i32)>, String> {
                    if list.is_empty() {
                        return Ok(None);
                    }
                    let b = gl.create_buffer()?;
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(b));
                    let bytes: Vec<u8> = list.iter().flat_map(|i| i.to_le_bytes()).collect();
                    gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, &bytes, glow::STATIC_DRAW);
                    gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, None);
                    Ok(Some((b, list.len() as i32)))
                };
                let edges = if mesh.overlay || mesh.primitive != Primitive::Triangles { None } else { index_buffer(gl, &feature_edges(mesh, 45.0))? };
                let lines = index_buffer(gl, &mesh.lines)?;
                out.push(GpuMesh { vao, buffers, edges, lines });
            }
        }
        Ok(out)
    }

    /// The scene's textures with their mipmaps; one larger than the GL
    /// allows is left out (drawn without it).
    unsafe fn upload_textures(gl: &glow::Context, scene: &Scene) -> Result<Vec<Option<glow::Texture>>, String> {
        let mut out = Vec::with_capacity(scene.textures.len());
        unsafe {
            let max = gl.get_parameter_i32(glow::MAX_TEXTURE_SIZE).max(64) as u32;
            gl.active_texture(glow::TEXTURE0);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            for t in &scene.textures {
                if t.width == 0 || t.height == 0 || t.width > max || t.height > max || t.rgba.len() != t.width as usize * t.height as usize * 4 {
                    log::warn!("3D view: a texture of {} x {} is not drawn", t.width, t.height);
                    out.push(None);
                    continue;
                }
                let texture = gl.create_texture()?;
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, t.width as i32, t.height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&t.rgba)));
                gl.generate_mipmap(glow::TEXTURE_2D);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR_MIPMAP_LINEAR as i32);
                gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                out.push(Some(texture));
            }
            gl.bind_texture(glow::TEXTURE_2D, None);
        }
        Ok(out)
    }

    /// Vertices to be drawn as arrays: positions and normals, no colours.
    unsafe fn dynamic(gl: &glow::Context) -> Result<Dynamic, String> {
        unsafe {
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            let mut buffers = [None; 2];
            for (location, b) in buffers.iter_mut().enumerate() {
                let buffer = gl.create_buffer()?;
                gl.bind_buffer(glow::ARRAY_BUFFER, Some(buffer));
                gl.enable_vertex_attrib_array(location as u32);
                gl.vertex_attrib_pointer_f32(location as u32, 3, glow::FLOAT, false, 0, 0);
                *b = Some(buffer);
            }
            gl.disable_vertex_attrib_array(2);
            gl.vertex_attrib_4_f32(2, 1.0, 1.0, 1.0, 1.0);
            gl.disable_vertex_attrib_array(3);
            gl.vertex_attrib_4_f32(3, 0.0, 0.0, 0.0, 1.0);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let [Some(positions), Some(normals)] = buffers else { unreachable!("both made") };
            Ok(Dynamic { vao, positions, normals, count: 0 })
        }
    }

    unsafe fn fill(gl: &glow::Context, d: &mut Dynamic, positions: &[[f32; 3]], normal: [f32; 3]) {
        let floats = |v: &mut dyn Iterator<Item = [f32; 3]>| -> Vec<u8> { v.flat_map(|p| p.into_iter().flat_map(f32::to_le_bytes)).collect() };
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(d.positions));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &floats(&mut positions.iter().copied()), glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(d.normals));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &floats(&mut std::iter::repeat_n(normal, positions.len())), glow::DYNAMIC_DRAW);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        d.count = positions.len() as i32;
    }

    /// A framebuffer of `size` pixels, multisampled.
    unsafe fn target(&mut self, gl: &glow::Context, size: (i32, i32)) -> Result<glow::Framebuffer, String> {
        if let Some(t) = &self.target
            && t.size == size
        {
            return Ok(t.fbo);
        }
        unsafe {
            if let Some(t) = self.target.take() {
                gl.delete_framebuffer(t.fbo);
                gl.delete_renderbuffer(t.color);
                gl.delete_renderbuffer(t.depth);
            }
            let samples = gl.get_parameter_i32(glow::MAX_SAMPLES).clamp(0, 4);
            let fbo = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            let color = gl.create_renderbuffer()?;
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(color));
            gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, glow::RGBA8, size.0, size.1);
            gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(color));
            let depth = gl.create_renderbuffer()?;
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(depth));
            gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, glow::DEPTH24_STENCIL8, size.0, size.1);
            gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_STENCIL_ATTACHMENT, glow::RENDERBUFFER, Some(depth));
            gl.bind_renderbuffer(glow::RENDERBUFFER, None);
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.target = Some(Target { fbo, color, depth, size });
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(format!("framebuffer status {status:#x}"));
            }
            Ok(fbo)
        }
    }

    /// Draws `scene` as `frame` says, its nodes as `look`, cut by
    /// `section`, into the part `shown` of the artwork's rectangle `full`
    /// (both in window pixels from the bottom left: x, y, width, height),
    /// then into the window.
    #[allow(clippy::too_many_arguments)]
    pub fn paint(&mut self, gl: &glow::Context, scene: &Scene, look: &NodeLook, section: Option<&Arc<Section>>, frame: &Frame, full: [i32; 4], shown: [i32; 4]) {
        if self.failed.is_some() || shown[2] <= 0 || shown[3] <= 0 || full[2] <= 0 || full[3] <= 0 {
            return;
        }
        delete_garbage(gl);
        if let Err(e) = unsafe { self.paint_inner(gl, scene, look, section, frame, full, shown) } {
            log::warn!("3D view: {e}");
            self.failed = Some(e);
        }
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_vertex_array(None);
            gl.use_program(None);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::POLYGON_OFFSET_FILL);
            gl.disable(glow::STENCIL_TEST);
            gl.stencil_mask(!0);
            gl.depth_mask(true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn paint_inner(&mut self, gl: &glow::Context, scene: &Scene, look: &NodeLook, section: Option<&Arc<Section>>, frame: &Frame, full: [i32; 4], shown: [i32; 4]) -> Result<(), String> {
        unsafe {
            if self.program.is_none() {
                self.program = Some(Self::compile(gl)?);
                self.meshes = Self::upload(gl, scene)?;
                self.textures = Self::upload_textures(gl, scene)?;
                self.quad = Some(Self::dynamic(gl)?);
                self.lines = Some(Self::dynamic(gl)?);
            }
            let size = (shown[2], shown[3]);
            let fbo = self.target(gl, size)?;
            let p = self.program.as_ref().expect("compiled");
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.viewport(0, 0, size.0, size.1);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.color_mask(true, true, true, true);
            let bg = frame.background;
            gl.clear_color(bg[0], bg[1], bg[2], 1.0);
            gl.depth_mask(true);
            gl.stencil_mask(!0);
            gl.clear_stencil(0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT | glow::STENCIL_BUFFER_BIT);
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            gl.disable(glow::CULL_FACE);
            gl.use_program(Some(p.program));
            for (unit, sampler) in p.samplers.iter().enumerate() {
                gl.uniform_1_i32(sampler.as_ref(), unit as i32);
            }
            gl.uniform_1_i32(p.layers.as_ref(), 0);

            // The projection of the whole artwork, then the part shown.
            let aspect = f64::from(full[2]) / f64::from(full[3]);
            let (center, radius) = match scene.bounds_with(&look.visible) {
                Some((lo, hi)) => {
                    let c = [f64::from(lo[0] + hi[0]) / 2.0, f64::from(lo[1] + hi[1]) / 2.0, f64::from(lo[2] + hi[2]) / 2.0];
                    let d = [f64::from(hi[0] - lo[0]), f64::from(hi[1] - lo[1]), f64::from(hi[2] - lo[2])];
                    (c, dot(d, d).sqrt() / 2.0)
                }
                None => (frame.camera.target, 1.0),
            };
            let projection = frame.camera.projection(aspect, center, radius);
            let nx = |x: i32| 2.0 * f64::from(x - full[0]) / f64::from(full[2]) - 1.0;
            let ny = |y: i32| 2.0 * f64::from(y - full[1]) / f64::from(full[3]) - 1.0;
            let part = sub_view(nx(shown[0]), nx(shown[0] + shown[2]), ny(shown[1]), ny(shown[1] + shown[3]));
            let projection = crate::scene3d::mul(&part, &projection);
            let view = frame.camera.view_matrix();
            // The section's plane in eye space, its square and its lines.
            let section_arc = section.filter(|s| s.normal.iter().all(|v| v.is_finite()) && s.point.iter().all(|v| v.is_finite()));
            let section = section_arc.map(|s| &**s);
            let clip = section.map(|s| {
                let nm = normal_matrix(&view);
                let n: [f32; 3] = std::array::from_fn(|r| (0..3).map(|c| nm[c * 3 + r] * s.normal[c] as f32).sum());
                let at = crate::scene3d::transform_point(&view, s.point.map(|x| x as f32));
                [n[0], n[1], n[2], -(n[0] * at[0] + n[1] * at[1] + n[2] * at[2])]
            });
            let clipping = i32::from(clip.is_some());
            let [a, b, c, d] = clip.unwrap_or_default();
            gl.uniform_4_f32(p.clip.as_ref(), a, b, c, d);
            gl.uniform_1_i32(p.clip_on.as_ref(), clipping);
            if let Some(arc) = section_arc {
                let (square, normal) = arc.square(center, radius, frame.camera.eye());
                if let Some(q) = self.quad.as_mut() {
                    Self::fill(gl, q, &square, normal);
                }
                if let Some(l) = self.lines.as_mut()
                    && !self.lines_of.as_ref().is_some_and(|k| Arc::ptr_eq(k, arc))
                {
                    Self::fill(gl, l, &arc.lines, [0.0; 3]);
                    self.lines_of = Some(arc.clone());
                }
            }
            // A section's square and lines lie in world coordinates.
            let world_mvp = crate::scene3d::mul(&projection, &view);
            let world_normals = normal_matrix(&view);
            let (ambient_share, lights) = frame.lighting.lights();
            let mut dirs = [0.0f32; 9];
            let mut colors = [0.0f32; 9];
            for (i, (d, c)) in lights.iter().take(3).enumerate() {
                dirs[i * 3..i * 3 + 3].copy_from_slice(d);
                colors[i * 3..i * 3 + 3].copy_from_slice(c);
            }
            gl.uniform_1_i32(p.lights.as_ref(), lights.len().min(3) as i32);
            gl.uniform_3_f32_slice(p.light_dir.as_ref(), &dirs);
            gl.uniform_3_f32_slice(p.light_color.as_ref(), &colors);
            gl.uniform_1_f32(p.ambient_share.as_ref(), ambient_share);
            let illustration = frame.mode == RenderMode::Illustration;
            let unlit = i32::from(illustration || frame.lighting == Lighting::Off);
            let whiten = if illustration { 0.75 } else { 0.0 };
            gl.uniform_1_i32(p.unlit.as_ref(), unlit);
            gl.uniform_1_f32(p.whiten.as_ref(), whiten);
            gl.uniform_1_f32(p.point_size.as_ref(), (POINT_SIZE * frame.pixels_per_point).max(1.0));
            gl.uniform_1_i32(p.round.as_ref(), 0);
            gl.enable(glow::PROGRAM_POINT_SIZE);
            // The surfaces' share of light let through, the outline's colour
            // against the background.
            let see_through = if frame.mode == RenderMode::Transparent { 0.35 } else { 1.0 };
            let dark_background = 0.3 * bg[0] + 0.59 * bg[1] + 0.11 * bg[2] < 0.4;
            let edge = if dark_background { 0.85 } else { 0.0 };

            let world = scene.world_matrices();
            let shown_nodes = scene.shown_with(&look.visible);
            let textures = &self.textures;
            // A material, its textures bound when `textured` (the mesh has
            // texture coordinates).
            let set_material = |m: &crate::scene3d::Material, opacity: f32, colors: bool, textured: bool| {
                gl.uniform_3_f32_slice(p.ambient.as_ref(), &m.ambient);
                gl.uniform_3_f32_slice(p.diffuse.as_ref(), &m.diffuse);
                gl.uniform_3_f32_slice(p.specular.as_ref(), &m.specular);
                gl.uniform_3_f32_slice(p.emissive.as_ref(), &m.emissive);
                gl.uniform_1_f32(p.opacity.as_ref(), opacity);
                gl.uniform_1_f32(p.shininess.as_ref(), (32.0 * m.reflectivity).max(1.0));
                gl.uniform_1_i32(p.use_colors.as_ref(), i32::from(colors));
                let mut count = 0;
                let (mut blend, mut intensity, mut constant, mut matrices) = ([0i32; MAX_TEXTURE_LAYERS], [1f32; MAX_TEXTURE_LAYERS], [0f32; MAX_TEXTURE_LAYERS], [0f32; MAX_TEXTURE_LAYERS * 16]);
                for l in m.textures().filter(|_| textured) {
                    let Some(Some(texture)) = textures.get(l.texture) else { continue };
                    gl.active_texture(glow::TEXTURE0 + count as u32);
                    gl.bind_texture(glow::TEXTURE_2D, Some(*texture));
                    let wrap = |on: bool| if on { glow::REPEAT } else { glow::CLAMP_TO_EDGE } as i32;
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, wrap(l.repeat[0]));
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, wrap(l.repeat[1]));
                    blend[count] = match l.blend {
                        Blend::Multiply => 0,
                        Blend::Add => 1,
                        Blend::Replace => 2,
                        Blend::Mix => 3,
                    };
                    intensity[count] = l.intensity;
                    constant[count] = l.constant.unwrap_or(-1.0);
                    matrices[count * 16..count * 16 + 16].copy_from_slice(&l.transform);
                    count += 1;
                }
                gl.active_texture(glow::TEXTURE0);
                gl.uniform_1_i32(p.layers.as_ref(), count as i32);
                if count > 0 {
                    gl.uniform_1_i32_slice(p.blend.as_ref(), &blend);
                    gl.uniform_1_f32_slice(p.intensity.as_ref(), &intensity);
                    gl.uniform_1_f32_slice(p.constant.as_ref(), &constant);
                    gl.uniform_matrix_4_f32_slice(p.tex_matrix.as_ref(), false, &matrices);
                }
            };
            // Whether a material's textures let light through where they are drawn.
            let see_through_textures = |m: &crate::scene3d::Material, textured: bool| textured && m.textures().any(|l| l.blend != Blend::Mix && textures.get(l.texture).is_some_and(Option::is_some) && scene.textures.get(l.texture).is_some_and(|t| t.alpha));
            let set_matrices = |mvp: &Mat4, model_view: &Mat4, normals: &[f32; 9]| {
                gl.uniform_matrix_4_f32_slice(p.mvp.as_ref(), false, mvp);
                gl.uniform_matrix_4_f32_slice(p.model_view.as_ref(), false, model_view);
                gl.uniform_matrix_3_f32_slice(p.normal_matrix.as_ref(), false, normals);
            };
            // Opaque first, then what lets light through.
            for pass in 0..2 {
                if pass == 1 {
                    // The section's intersection, over the opaque surfaces
                    // and caps it lies on.
                    if let Some(s) = section
                        && let Some(color) = s.intersection
                        && let Some(l) = &self.lines
                        && l.count > 0
                    {
                        set_matrices(&world_mvp, &view, &world_normals);
                        gl.uniform_1_i32(p.clip_on.as_ref(), 0);
                        gl.uniform_1_i32(p.flat.as_ref(), 1);
                        gl.uniform_4_f32(p.flat_color.as_ref(), color[0], color[1], color[2], 1.0);
                        gl.bind_vertex_array(Some(l.vao));
                        gl.draw_arrays(glow::LINES, 0, l.count);
                        gl.uniform_1_i32(p.clip_on.as_ref(), clipping);
                    }
                    gl.enable(glow::BLEND);
                    gl.blend_func(glow::SRC_ALPHA, glow::ONE_MINUS_SRC_ALPHA);
                    gl.depth_mask(false);
                }
                for (i, node) in scene.nodes.iter().enumerate() {
                    let (Some(m), true) = (node.mesh, shown_nodes[i]) else { continue };
                    let (Some(mesh), Some(gpu)) = (scene.meshes.get(m), self.meshes.get(m)) else { continue };
                    let model_view = crate::scene3d::mul(&view, &world[i]);
                    let mvp = crate::scene3d::mul(&projection, &model_view);
                    let normals = normal_matrix(&model_view);
                    set_matrices(&mvp, &model_view, &normals);
                    gl.bind_vertex_array(Some(gpu.vao));
                    let node_opacity = look.opacity.get(i).copied().unwrap_or(1.0);
                    if mesh.overlay {
                        // A markup: its own colours, unlit, in every mode,
                        // in front of the surfaces it lies on; not cut, as
                        // the notes of a section lie on its plane.
                        if (node_opacity < 0.999) != (pass == 1) {
                            continue;
                        }
                        gl.uniform_1_i32(p.clip_on.as_ref(), 0);
                        gl.uniform_1_i32(p.flat.as_ref(), 0);
                        gl.uniform_1_i32(p.layers.as_ref(), 0);
                        gl.uniform_1_i32(p.unlit.as_ref(), 1);
                        gl.uniform_1_f32(p.whiten.as_ref(), 0.0);
                        gl.uniform_3_f32_slice(p.diffuse.as_ref(), &[0.0; 3]);
                        gl.uniform_3_f32_slice(p.emissive.as_ref(), &[0.0; 3]);
                        gl.uniform_1_f32(p.opacity.as_ref(), node_opacity);
                        gl.uniform_1_i32(p.use_colors.as_ref(), i32::from(!mesh.colors.is_empty()));
                        for part in &mesh.parts {
                            gl.draw_elements(glow::TRIANGLES, part.count as i32, glow::UNSIGNED_INT, part.start as i32 * 4);
                        }
                        if let Some((lines, count)) = gpu.lines {
                            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(lines));
                            gl.draw_elements(glow::LINES, count, glow::UNSIGNED_INT, 0);
                            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, gpu.buffers.last().copied());
                        }
                        gl.uniform_1_i32(p.unlit.as_ref(), unlit);
                        gl.uniform_1_f32(p.whiten.as_ref(), whiten);
                        gl.uniform_1_i32(p.clip_on.as_ref(), clipping);
                        continue;
                    }
                    let material_of = |slot: u32| node.materials.get(slot as usize).or(node.materials.first()).and_then(|&k| scene.materials.get(k)).copied().unwrap_or_default();
                    if mesh.primitive != Primitive::Triangles {
                        // Line and point sets: unlit, in their material's
                        // colour, in every mode.
                        let (kind, round) = if mesh.primitive == Primitive::Lines { (glow::LINES, 0) } else { (glow::POINTS, 1) };
                        gl.uniform_1_i32(p.flat.as_ref(), 0);
                        gl.uniform_1_i32(p.layers.as_ref(), 0);
                        gl.uniform_1_i32(p.unlit.as_ref(), 1);
                        gl.uniform_1_f32(p.whiten.as_ref(), 0.0);
                        gl.uniform_1_i32(p.round.as_ref(), round);
                        for part in &mesh.parts {
                            let material = material_of(part.slot);
                            let opacity = material.opacity * node_opacity;
                            if (opacity < 0.999) != (pass == 1) {
                                continue;
                            }
                            gl.uniform_3_f32_slice(p.diffuse.as_ref(), &material.diffuse);
                            gl.uniform_3_f32_slice(p.emissive.as_ref(), &material.emissive);
                            gl.uniform_1_f32(p.opacity.as_ref(), opacity);
                            gl.uniform_1_i32(p.use_colors.as_ref(), i32::from(material.vertex_colors && !mesh.colors.is_empty()));
                            gl.draw_elements(kind, part.count as i32, glow::UNSIGNED_INT, part.start as i32 * 4);
                        }
                        gl.uniform_1_i32(p.round.as_ref(), 0);
                        gl.uniform_1_i32(p.unlit.as_ref(), unlit);
                        gl.uniform_1_f32(p.whiten.as_ref(), whiten);
                        continue;
                    }
                    if frame.mode != RenderMode::Wireframe {
                        gl.uniform_1_i32(p.flat.as_ref(), 0);
                        gl.enable(glow::POLYGON_OFFSET_FILL);
                        gl.polygon_offset(1.0, 1.0);
                        let textured = !mesh.uvs.is_empty();
                        for part in &mesh.parts {
                            let material = material_of(part.slot);
                            let opacity = material.opacity * see_through * node_opacity;
                            let transparent = opacity < 0.999 || see_through_textures(&material, textured);
                            if transparent != (pass == 1) {
                                continue;
                            }
                            set_material(&material, opacity, material.vertex_colors && !mesh.colors.is_empty(), textured);
                            gl.draw_elements(glow::TRIANGLES, part.count as i32, glow::UNSIGNED_INT, part.start as i32 * 4);
                        }
                        gl.disable(glow::POLYGON_OFFSET_FILL);
                        // The cut filled: where the plane is inside the
                        // part, the parity of the part's surfaces (cut as
                        // drawn) a pixel's ray crosses is odd, whatever the
                        // depth; there the square on the plane is drawn in
                        // the colour of the part's largest run of opaque
                        // triangles (the first is often the faces without a
                        // style of their own), behind the lines drawn on it.
                        if pass == 0
                            && let Some(s) = section
                            && s.caps
                            && s.cut.binary_search(&i).is_ok()
                            && let Some(cap) = mesh.parts.iter().filter(|part| material_of(part.slot).opacity * see_through * node_opacity >= 0.999).max_by_key(|part| part.count).map(|part| material_of(part.slot))
                            && let Some(q) = &self.quad
                        {
                            gl.enable(glow::STENCIL_TEST);
                            gl.stencil_mask(1);
                            gl.color_mask(false, false, false, false);
                            gl.depth_mask(false);
                            gl.disable(glow::DEPTH_TEST);
                            gl.stencil_func(glow::ALWAYS, 0, 1);
                            gl.stencil_op(glow::KEEP, glow::KEEP, glow::INVERT);
                            for part in &mesh.parts {
                                gl.draw_elements(glow::TRIANGLES, part.count as i32, glow::UNSIGNED_INT, part.start as i32 * 4);
                            }
                            gl.color_mask(true, true, true, true);
                            gl.depth_mask(true);
                            gl.enable(glow::DEPTH_TEST);
                            gl.stencil_func(glow::EQUAL, 1, 1);
                            gl.stencil_op(glow::KEEP, glow::KEEP, glow::KEEP);
                            gl.uniform_1_i32(p.clip_on.as_ref(), 0);
                            set_matrices(&world_mvp, &view, &world_normals);
                            // Matte: the square faces the eye, a highlight would cover it.
                            set_material(&crate::scene3d::Material { specular: [0.0; 3], ..cap }, 1.0, false, false);
                            gl.enable(glow::POLYGON_OFFSET_FILL);
                            gl.bind_vertex_array(Some(q.vao));
                            gl.draw_arrays(glow::TRIANGLES, 0, q.count);
                            gl.disable(glow::POLYGON_OFFSET_FILL);
                            gl.clear(glow::STENCIL_BUFFER_BIT);
                            gl.disable(glow::STENCIL_TEST);
                            gl.uniform_1_i32(p.clip_on.as_ref(), clipping);
                            set_matrices(&mvp, &model_view, &normals);
                            gl.bind_vertex_array(Some(gpu.vao));
                        }
                    }
                    if pass == 0 && matches!(frame.mode, RenderMode::SolidOutline | RenderMode::Illustration | RenderMode::Wireframe)
                        && let Some((edges, count)) = gpu.edges
                    {
                        gl.uniform_1_i32(p.flat.as_ref(), 1);
                        gl.uniform_4_f32(p.flat_color.as_ref(), edge, edge, edge, 1.0);
                        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(edges));
                        gl.draw_elements(glow::LINES, count, glow::UNSIGNED_INT, 0);
                        // The VAO's own index buffer back for the triangles.
                        gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, gpu.buffers.last().copied());
                    }
                }
                let Some(s) = section.filter(|_| pass == 1) else { continue };
                // What the section cuts away, see-through: the other side
                // of the plane.
                if s.transparent && frame.mode != RenderMode::Wireframe {
                    gl.uniform_4_f32(p.clip.as_ref(), -a, -b, -c, -d);
                    gl.uniform_1_i32(p.flat.as_ref(), 0);
                    for (i, node) in scene.nodes.iter().enumerate() {
                        let (Some(m), true) = (node.mesh, shown_nodes[i]) else { continue };
                        let (Some(mesh), Some(gpu)) = (scene.meshes.get(m), self.meshes.get(m)) else { continue };
                        if mesh.overlay || mesh.primitive != Primitive::Triangles {
                            continue;
                        }
                        let model_view = crate::scene3d::mul(&view, &world[i]);
                        set_matrices(&crate::scene3d::mul(&projection, &model_view), &model_view, &normal_matrix(&model_view));
                        gl.bind_vertex_array(Some(gpu.vao));
                        let node_opacity = look.opacity.get(i).copied().unwrap_or(1.0);
                        for part in &mesh.parts {
                            let material = node.materials.get(part.slot as usize).or(node.materials.first()).and_then(|&k| scene.materials.get(k)).copied().unwrap_or_default();
                            set_material(&material, material.opacity * see_through * node_opacity * CUT_AWAY_OPACITY, material.vertex_colors && !mesh.colors.is_empty(), !mesh.uvs.is_empty());
                            gl.draw_elements(glow::TRIANGLES, part.count as i32, glow::UNSIGNED_INT, part.start as i32 * 4);
                        }
                    }
                    gl.uniform_4_f32(p.clip.as_ref(), a, b, c, d);
                }
                // The plane, over all.
                if let Some((color, opacity)) = s.plane
                    && let Some(q) = &self.quad
                {
                    set_matrices(&world_mvp, &view, &world_normals);
                    gl.uniform_1_i32(p.clip_on.as_ref(), 0);
                    gl.uniform_1_i32(p.flat.as_ref(), 1);
                    gl.uniform_4_f32(p.flat_color.as_ref(), color[0], color[1], color[2], opacity);
                    gl.bind_vertex_array(Some(q.vao));
                    gl.draw_arrays(glow::TRIANGLES, 0, q.count);
                    gl.uniform_1_i32(p.clip_on.as_ref(), clipping);
                }
            }
            gl.depth_mask(true);
            gl.disable(glow::BLEND);
            gl.disable(glow::PROGRAM_POINT_SIZE);
            gl.bind_vertex_array(None);
            for unit in 0..MAX_TEXTURE_LAYERS as u32 {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.active_texture(glow::TEXTURE0);

            // Into the window, inside egui's clip.
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, None);
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(shown[0], shown[1], shown[2], shown[3]);
            gl.blit_framebuffer(0, 0, size.0, size.1, shown[0], shown[1], shown[0] + size.0, shown[1] + size.1, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            let error = gl.get_error();
            if error != glow::NO_ERROR {
                return Err(format!("OpenGL error {error:#x}"));
            }
            Ok(())
        }
    }
}

/// How wide a point of a point set is drawn, in points of the interface.
const POINT_SIZE: f32 = 4.0;

/// The inverse transpose of the upper 3 × 3 of `m`, column-major.
fn normal_matrix(m: &Mat4) -> [f32; 9] {
    let a = |r: usize, c: usize| f64::from(m[c * 4 + r]);
    let det = a(0, 0) * (a(1, 1) * a(2, 2) - a(1, 2) * a(2, 1)) - a(0, 1) * (a(1, 0) * a(2, 2) - a(1, 2) * a(2, 0)) + a(0, 2) * (a(1, 0) * a(2, 1) - a(1, 1) * a(2, 0));
    let d = if det.abs() > 1e-30 { 1.0 / det } else { 1.0 };
    // Cofactors: the inverse transpose is the cofactor matrix over the determinant.
    let cof = |r: usize, c: usize| {
        let (r1, r2) = ((r + 1) % 3, (r + 2) % 3);
        let (c1, c2) = ((c + 1) % 3, (c + 2) % 3);
        a(r1, c1) * a(r2, c2) - a(r1, c2) * a(r2, c1)
    };
    let mut out = [0.0f32; 9];
    for c in 0..3 {
        for r in 0..3 {
            out[c * 3 + r] = (cof(r, c) * d) as f32;
        }
    }
    out
}

/// The renderer of an artwork shared by the frames that paint it.
pub type Shared = Arc<Mutex<Renderer>>;

/// An artwork whose model is shown, or being read.
pub struct Active {
    /// Its index in `DocState::artworks`.
    pub index: usize,
    pub state: State,
    pub camera: Option<Camera>,
    /// The camera it started with, for "Initial view".
    pub initial: Option<Camera>,
    pub renderer: Shared,
    pub mode: RenderMode,
    pub background: [f32; 3],
    pub lighting: Lighting,
    /// Mode, background and lights of the initial view, for "Initial
    /// view" (the panel's choices are put back too).
    pub initial_look: (RenderMode, [f32; 3], Lighting),
    /// What the views chosen made of the nodes (shown, opacity), and what
    /// the initial view makes of them.
    pub nodes: Arc<NodeLook>,
    pub initial_nodes: Arc<NodeLook>,
    /// The panel's switch: the markups (notes, dimensions) shown as the
    /// views say, or all hidden; kept through the views.
    pub markups: bool,
    /// `nodes` as drawn: the markups hidden when `markups` is off.
    pub shown: Arc<NodeLook>,
    /// The cross section of the view chosen (the first it gives), and of
    /// the initial view.
    pub cross_section: Option<crate::pdf3d::CrossSection>,
    pub initial_cross_section: Option<crate::pdf3d::CrossSection>,
    /// `cross_section` as drawn over the nodes `shown`.
    pub section: Option<Arc<Section>>,
}

impl Active {
    /// Shows the markups as the views say, or hides them all; the camera
    /// stays.
    pub fn set_markups(&mut self, on: bool) {
        self.markups = on;
        self.refresh();
    }

    /// `shown` and `section` again, after `nodes`, `markups` or
    /// `cross_section` changed.
    fn refresh(&mut self) {
        self.shown = match (&self.state, self.markups) {
            (State::Ready(scene), false) => Arc::new(scene.without_overlays(&self.nodes)),
            _ => self.nodes.clone(),
        };
        self.section = match (&self.state, &self.cross_section) {
            (State::Ready(scene), Some(s)) => Some(Arc::new(Section::of(s, scene, &self.shown.visible))),
            _ => None,
        };
    }

    fn look_of(view: Option<&View>) -> (RenderMode, [f32; 3], Lighting) {
        (
            RenderMode::of_name(view.and_then(|v| v.render_mode.as_deref())),
            view.and_then(|v| v.background).unwrap_or([1.0, 1.0, 1.0]),
            Lighting::of_name(view.and_then(|v| v.lighting.as_deref())),
        )
    }
}

pub enum State {
    Loading,
    Ready(Arc<Scene>),
}

/// The 3D views of a tab.
#[derive(Default)]
pub struct Models {
    pub active: Vec<Active>,
    /// Closed by the reader: not opened again on their own.
    pub dismissed: std::collections::HashSet<usize>,
    /// Could not be shown, and why.
    pub failed: std::collections::HashMap<usize, String>,
    /// The one the wheel zooms, clicked last.
    pub focused: Option<usize>,
    /// The one under the pointer in the last frame.
    pub hovered: Option<usize>,
    /// The reader showed a model of this document: the others the file
    /// shows on opening their page then open on their own. Until then
    /// nothing is read before the reader asks, as Acrobat asks whether a
    /// document's 3D content is to be trusted.
    pub trusted: bool,
}

impl Models {
    pub fn get(&self, index: usize) -> Option<&Active> {
        self.active.iter().find(|a| a.index == index)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Active> {
        self.active.iter_mut().find(|a| a.index == index)
    }

    /// The model the wheel zooms this frame: focused and under the pointer.
    pub fn wheel_target(&self) -> Option<usize> {
        self.focused.filter(|f| self.hovered == Some(*f) && self.get(*f).is_some_and(|a| matches!(a.state, State::Ready(_))))
    }

    /// Starts reading artwork `index`, as `artwork` says it is shown.
    pub fn open(&mut self, index: usize, artwork: &crate::pdf3d::Artwork) {
        if self.get(index).is_some() {
            return;
        }
        let look = Active::look_of(artwork.initial.as_ref());
        self.failed.remove(&index);
        self.dismissed.remove(&index);
        self.active.push(Active {
            index,
            state: State::Loading,
            camera: None,
            initial: None,
            renderer: Shared::default(),
            mode: look.0,
            background: look.1,
            lighting: look.2,
            initial_look: look,
            nodes: Arc::default(),
            initial_nodes: Arc::default(),
            markups: true,
            shown: Arc::default(),
            cross_section: None,
            initial_cross_section: None,
            section: None,
        });
    }

    /// The scene of artwork `index` arrived.
    pub fn ready(&mut self, index: usize, artwork: &crate::pdf3d::Artwork, scene: Scene) {
        let Some(a) = self.get_mut(index) else { return };
        let mut nodes = scene.own_look();
        if let Some(v) = &artwork.initial {
            apply_nodes(&scene, &mut nodes, v);
        }
        let scene = Arc::new(scene);
        a.nodes = Arc::new(nodes);
        a.initial_nodes = a.nodes.clone();
        a.cross_section = artwork.initial.as_ref().and_then(|v| v.sections.first().copied());
        a.initial_cross_section = a.cross_section;
        a.state = State::Ready(scene.clone());
        a.refresh();
        let camera = Camera::of_view(artwork.initial.as_ref(), scene.bounds_with(&a.shown.visible));
        a.camera = Some(camera);
        a.initial = Some(camera);
    }

    pub fn fail(&mut self, index: usize, reason: String) {
        self.active.retain(|a| a.index != index);
        self.failed.insert(index, reason);
    }

    /// Closed by the reader.
    pub fn close(&mut self, index: usize) {
        self.active.retain(|a| a.index != index);
        self.dismissed.insert(index);
        if self.focused == Some(index) {
            self.focused = None;
        }
    }

    /// The camera of view `view` of the artwork, or its initial one.
    pub fn set_view(&mut self, index: usize, view: Option<&View>) {
        let Some(a) = self.get_mut(index) else { return };
        let State::Ready(scene) = &a.state else { return };
        let scene = scene.clone();
        let (nodes, camera) = match view {
            Some(v) => {
                let mut nodes = (*a.nodes).clone();
                apply_nodes(&scene, &mut nodes, v);
                (Arc::new(nodes), None)
            }
            None => match a.initial {
                Some(c) => (a.initial_nodes.clone(), Some(c)),
                None => return,
            },
        };
        a.nodes = nodes;
        // Of several sections the first is shown (Acrobat shows one).
        a.cross_section = match view {
            Some(v) => v.sections.first().copied(),
            None => a.initial_cross_section,
        };
        a.refresh();
        a.camera = Some(camera.unwrap_or_else(|| Camera::of_view(view, scene.bounds_with(&a.shown.visible))));
        match view {
            Some(v) => {
                a.mode = RenderMode::of_name(v.render_mode.as_deref());
                if let Some(bg) = v.background {
                    a.background = bg;
                }
                a.lighting = Lighting::of_name(v.lighting.as_deref());
            }
            None => (a.mode, a.background, a.lighting) = a.initial_look,
        }
    }
}

/// What `view` says of the nodes of `scene`, applied to `look`: when it
/// says so, the nodes are put back as the scene has them first. A node is
/// found by the identifier after the last dot of its name when the scene
/// has a node with it (a viewer may make up the text before it for a node
/// the file leaves unnamed), else by its whole name; a viewer's own folder
/// under an occurrence ("Gear.3D PMI.<the occurrence's identifier>") has
/// the occurrence's name and a part of its own before the identifier, and
/// is not the occurrence. After Caly.Rendering.Scene3D's
/// `PrcNodeNames.Resolve` (MIT).
pub fn apply_nodes(scene: &Scene, look: &mut NodeLook, view: &View) {
    if view.reset_nodes || look.visible.len() != scene.nodes.len() {
        *look = scene.own_look();
    }
    if view.nodes.is_empty() {
        return;
    }
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_identifier: HashMap<&str, &str> = HashMap::new();
    for (i, n) in scene.nodes.iter().enumerate() {
        by_name.entry(n.name.as_str()).or_default().push(i);
        if let Some(id) = identifier_of(&n.name) {
            by_identifier.entry(id).or_insert(n.name.as_str());
        }
    }
    for node in &view.nodes {
        let mut name = node.name.as_str();
        if let Some(id) = identifier_of(name)
            && let Some(&of_scene) = by_identifier.get(id)
        {
            let text = &name[..name.len() - id.len() - 1];
            let scene_text = &of_scene[..of_scene.len() - id.len() - 1];
            if text.len() > scene_text.len() && text.starts_with(scene_text) && text.as_bytes()[scene_text.len()] == b'.' {
                continue;
            }
            name = of_scene;
        }
        for &i in by_name.get(name).map_or(&[][..], Vec::as_slice) {
            if let Some(v) = node.visible {
                look.visible[i] = v;
            }
            if let Some(o) = node.opacity {
                look.opacity[i] = o;
            }
        }
    }
}

/// The identifier of a node's name: what follows its last dot, when it is
/// an even number of lowercase hexadecimal digits.
fn identifier_of(name: &str) -> Option<&str> {
    let (_, id) = name.rsplit_once('.')?;
    (id.len() >= 2 && id.len() % 2 == 0 && id.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))).then_some(id)
}

/// The egui shape that paints `scene` into `rect` (the artwork's whole
/// rectangle on screen) when egui paints.
pub fn paint_callback(rect: egui::Rect, renderer: Shared, scene: Arc<Scene>, look: Arc<NodeLook>, section: Option<Arc<Section>>, frame: Frame) -> egui::Shape {
    let callback = eframe::egui_glow::CallbackFn::new(move |info, painter| {
        let v = info.viewport_in_pixels();
        let c = info.clip_rect_in_pixels();
        let full = [v.left_px, v.from_bottom_px, v.width_px, v.height_px];
        // The part of the artwork inside the clip.
        let x0 = v.left_px.max(c.left_px);
        let y0 = v.from_bottom_px.max(c.from_bottom_px);
        let x1 = (v.left_px + v.width_px).min(c.left_px + c.width_px);
        let y1 = (v.from_bottom_px + v.height_px).min(c.from_bottom_px + c.height_px);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let shown = [x0, y0, x1 - x0, y1 - y0];
        let mut r = renderer.lock().unwrap_or_else(|e| e.into_inner());
        r.paint(painter.gl(), &scene, &look, section.as_ref(), &frame, full, shown);
    });
    egui::Shape::Callback(egui::PaintCallback { rect, callback: Arc::new(callback) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(c2w: [f32; 12], orbit: f32, projection: Projection) -> View {
        View { name: String::new(), internal_name: None, c2w: Some(c2w), orbit: Some(orbit), projection: Some(projection), background: None, render_mode: None, lighting: None, nodes: Vec::new(), reset_nodes: false, sections: Vec::new() }
    }

    #[test]
    fn switching_the_lens_keeps_the_size_at_the_target() {
        let v = view([-1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, -27.0, 0.0], 27.0, Projection::Orthographic { scale: 0.05, binding: Binding::Min });
        let mut c = Camera::of_view(Some(&v), None);
        assert!(!c.is_perspective());
        let before = c.units_per_pixel(400.0, 300.0);
        c.set_perspective(true);
        assert!(c.is_perspective());
        assert!((c.units_per_pixel(400.0, 300.0) - before).abs() < 1e-9 * before.max(1.0));
        c.set_perspective(false);
        assert!(!c.is_perspective());
        assert!((c.units_per_pixel(400.0, 300.0) - before).abs() < 1e-9 * before.max(1.0));
    }

    #[test]
    fn a_pdf_camera_looks_at_its_centre_of_orbit() {
        // media9's "Front" view: at (0, -27, 0), looking along +y, z up, x to the left.
        let v = view([-1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, -27.0, 0.0], 27.0, Projection::Perspective { fov: 30.0, binding: Binding::Min });
        let c = Camera::of_view(Some(&v), None);
        let close = |a: V3, b: V3| (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9);
        assert!(close(c.target, [0.0; 3]), "{:?}", c.target);
        assert!(close(c.eye(), [0.0, -27.0, 0.0]), "{:?}", c.eye());
        // Screen right is the scene's +x, up its +z.
        assert!(close(c.right, [1.0, 0.0, 0.0]), "{:?}", c.right);
        assert!(close(c.up, [0.0, 0.0, 1.0]), "{:?}", c.up);
        // The view matrix takes the target to straight ahead.
        let m = c.view_matrix();
        let p = crate::scene3d::transform_point(&m, [0.0, 0.0, 0.0]);
        assert!(p[0].abs() < 1e-5 && p[1].abs() < 1e-5 && (p[2] + 27.0).abs() < 1e-4, "{p:?}");
        // A point to the right of the target is to the right on screen.
        let q = crate::scene3d::transform_point(&m, [1.0, 0.0, 0.0]);
        assert!(q[0] > 0.9, "{q:?}");
    }

    #[test]
    fn orthographic_scale_fits_its_inverse_across_the_bound_side() {
        let v = view([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -10.0], 10.0, Projection::Orthographic { scale: 0.01, binding: Binding::Min });
        let c = Camera::of_view(Some(&v), None);
        // A view twice as wide as high: the height takes 100 units (0.01
        // as an f32 makes it 99.99999…).
        assert!((c.half_height(2.0) - 50.0).abs() < 1e-4);
        // Twice as high as wide: the width does.
        assert!((c.half_height(0.5) - 100.0).abs() < 1e-4);
    }

    #[test]
    fn orbiting_keeps_the_distance_and_the_axes_square() {
        let mut c = Camera::of_view(None, Some(([-1.0; 3], [1.0; 3])));
        let d0 = dot(sub(c.eye(), c.target), sub(c.eye(), c.target)).sqrt();
        c.orbit(0.7, -0.4);
        c.orbit(-0.2, 1.1);
        let d1 = dot(sub(c.eye(), c.target), sub(c.eye(), c.target)).sqrt();
        assert!((d0 - d1).abs() < 1e-9);
        assert!(dot(c.right, c.up).abs() < 1e-9 && dot(c.up, c.back).abs() < 1e-9 && dot(c.right, c.back).abs() < 1e-9);
        assert!((dot(cross(c.right, c.up), c.back) - 1.0).abs() < 1e-9, "right-handed");
    }

    #[test]
    fn a_cube_has_its_twelve_edges_and_no_diagonals() {
        // A cube of 12 triangles, each face's two triangles sharing a diagonal.
        let p = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.], [0., 0., 1.], [1., 0., 1.], [1., 1., 1.], [0., 1., 1.]];
        let faces = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [2, 3, 7, 6], [1, 2, 6, 5], [0, 4, 7, 3]];
        let mut indices = Vec::new();
        for f in faces {
            indices.extend_from_slice(&[f[0], f[1], f[2], f[0], f[2], f[3]]);
        }
        let mesh = crate::scene3d::Mesh { positions: p.to_vec(), normals: vec![[0.0; 3]; 8], colors: vec![], indices, ..Default::default() };
        assert_eq!(feature_edges(&mesh, 45.0).len(), 24);
    }

    #[test]
    fn a_sub_view_takes_its_part_to_the_whole() {
        let m = sub_view(0.0, 1.0, -1.0, 0.0);
        let a = crate::scene3d::transform_point(&m, [0.0, -1.0, 0.0]);
        let b = crate::scene3d::transform_point(&m, [1.0, 0.0, 0.0]);
        assert_eq!(a, [-1.0, -1.0, 0.0]);
        assert_eq!(b, [1.0, 1.0, 0.0]);
    }

    #[test]
    fn a_view_finds_its_nodes_by_identifier_and_passes_over_folders() {
        let node = |name: &str, parent: Option<usize>, visible: bool| crate::scene3d::Node { parent, local: crate::scene3d::IDENTITY, name: name.into(), mesh: None, materials: vec![], visible };
        let scene = Scene {
            nodes: vec![node("Gear.aa01", None, true), node("Dimension.1.bb02aa01", Some(0), false), node("Dimension.2.bb03aa01", Some(0), false), node("Body", Some(0), true)],
            ..Default::default()
        };
        let named = |name: &str, visible: bool| crate::pdf3d::ViewNode { name: name.into(), visible: Some(visible), opacity: None };
        let mut v = view([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], 1.0, Projection::Orthographic { scale: 1.0, binding: Binding::Min });
        v.nodes = vec![
            // A name the viewer made up, with the scene's identifier.
            named("Cote.1.bb02aa01", true),
            // A viewer's folder under the occurrence: not the occurrence.
            named("Gear.3D PMI.aa01", false),
            named("Body", false),
            crate::pdf3d::ViewNode { name: "Dimension.2.bb03aa01".into(), visible: None, opacity: Some(0.5) },
        ];
        let mut look = scene.own_look();
        apply_nodes(&scene, &mut look, &v);
        assert_eq!(look.visible, vec![true, true, false, false]);
        assert_eq!(look.opacity, vec![1.0, 1.0, 0.5, 1.0]);
        // Without a reset the next view starts from what this one left.
        let mut next = v.clone();
        next.nodes = vec![named("Dimension.2.bb03aa01", true)];
        apply_nodes(&scene, &mut look, &next);
        assert_eq!(look.visible, vec![true, true, true, false]);
        next.reset_nodes = true;
        apply_nodes(&scene, &mut look, &next);
        assert_eq!(look.visible, vec![true, false, true, true]);
        assert_eq!(scene.shown_with(&[false, true, true, true]), vec![false; 4], "a hidden occurrence hides what is under it");
    }

    #[test]
    fn the_switch_hides_the_markups_through_the_views() {
        let node = |name: &str, mesh: usize, visible: bool| crate::scene3d::Node { parent: None, local: crate::scene3d::IDENTITY, name: name.into(), mesh: Some(mesh), materials: vec![0], visible };
        let mesh = |overlay: bool| crate::scene3d::Mesh { positions: vec![[0.0; 3]], normals: vec![[0.0; 3]], overlay, ..Default::default() };
        let scene = Arc::new(Scene { meshes: vec![mesh(false), mesh(true)], nodes: vec![node("Body", 0, true), node("Note.aa01", 1, false)], ..Default::default() });
        assert!(scene.has_overlays());
        let look = Arc::new(scene.own_look());
        let mut models = Models::default();
        models.active.push(Active {
            index: 0,
            state: State::Ready(scene),
            camera: None,
            initial: Some(Camera::of_view(None, None)),
            renderer: Shared::default(),
            mode: RenderMode::Solid,
            background: [1.0; 3],
            lighting: Lighting::Headlamp,
            initial_look: (RenderMode::Solid, [1.0; 3], Lighting::Headlamp),
            nodes: look.clone(),
            initial_nodes: look.clone(),
            markups: true,
            shown: look,
            cross_section: None,
            initial_cross_section: None,
            section: None,
        });
        let mut v = view([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0], 1.0, Projection::Orthographic { scale: 1.0, binding: Binding::Min });
        v.nodes = vec![crate::pdf3d::ViewNode { name: "Note.aa01".into(), visible: Some(true), opacity: None }];
        models.set_view(0, Some(&v));
        assert_eq!(models.active[0].shown.visible, vec![true, true], "the view shows its note");
        models.active[0].set_markups(false);
        assert_eq!(models.active[0].shown.visible, vec![true, false]);
        assert_eq!(models.active[0].nodes.visible, vec![true, true], "what the view said is kept");
        models.set_view(0, Some(&v));
        assert_eq!(models.active[0].shown.visible, vec![true, false], "hidden through the next view");
        models.active[0].set_markups(true);
        assert_eq!(models.active[0].shown.visible, vec![true, true]);
    }

    fn close(a: V3, b: V3) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-9)
    }

    #[test]
    fn a_section_plane_starts_on_its_null_axis_and_turns_right_handed() {
        assert!(close(section_normal(&[None, Some(0.0), Some(0.0)]), [1.0, 0.0, 0.0]), "the default");
        // The landing gear's: MAIN, FRONT AXLE, REAR AXLE SECTION.
        assert!(close(section_normal(&[Some(0.0), Some(90.0), None]), [1.0, 0.0, 0.0]));
        assert!(close(section_normal(&[Some(90.0), Some(0.0), None]), [0.0, -1.0, 0.0]));
        assert!(close(section_normal(&[Some(0.0), Some(-90.0), None]), [-1.0, 0.0, 0.0]));
        // In order: about Y first, then Z.
        assert!(close(section_normal(&[None, Some(90.0), Some(90.0)]), [0.0, 0.0, -1.0]));
    }

    #[test]
    fn a_section_cuts_the_triangles_it_crosses() {
        let p = [[0., 0., 0.], [1., 0., 0.], [1., 1., 0.], [0., 1., 0.], [0., 0., 1.], [1., 0., 1.], [1., 1., 1.], [0., 1., 1.]];
        let faces = [[0, 3, 2, 1], [4, 5, 6, 7], [0, 1, 5, 4], [2, 3, 7, 6], [1, 2, 6, 5], [0, 4, 7, 3]];
        let indices: Vec<u32> = faces.iter().flat_map(|f| [f[0], f[1], f[2], f[0], f[2], f[3]]).collect();
        let cube = crate::scene3d::Mesh { positions: p.to_vec(), normals: vec![[0.0; 3]; 8], indices, ..Default::default() };
        let node = |x: f32| {
            let mut local = crate::scene3d::IDENTITY;
            local[12] = x;
            crate::scene3d::Node { parent: None, local, name: String::new(), mesh: Some(0), materials: vec![0], visible: true }
        };
        // One cube across x = 0.5, one beside it.
        let scene = Scene { meshes: vec![cube], nodes: vec![node(0.0), node(3.0)], ..Default::default() };
        let s = crate::pdf3d::CrossSection { center: [0.5, 0.0, 0.0], intersection_visible: true, caps: true, plane_visible: false, ..Default::default() };
        let section = Section::of(&s, &scene, &scene.own_look().visible);
        assert_eq!(section.cut, vec![0]);
        assert_eq!(section.plane, None);
        assert_eq!(section.intersection, Some([0.0, 1.0, 0.0]), "green, as the default");
        // The square round the cube's middle, at x = 0.5.
        let length: f64 = section.lines.as_chunks::<2>().0.iter().map(|[a, b]| dot(sub(b.map(f64::from), a.map(f64::from)), sub(b.map(f64::from), a.map(f64::from))).sqrt()).sum();
        assert!((length - 4.0).abs() < 1e-5, "{length}");
        assert!(section.lines.iter().all(|p| (p[0] - 0.5).abs() < 1e-6));
        // The square faces the eye, wound counter-clockwise from there.
        for eye in [[5.0, 0.5, 0.5], [-5.0, 0.5, 0.5]] {
            let (square, normal) = section.square([0.5, 0.5, 0.5], 1.0, eye);
            assert!(f64::from(normal[0]) * (eye[0] - 0.5) > 0.0);
            let [a, b, c] = [square[0], square[1], square[2]].map(|p| p.map(f64::from));
            assert!(dot(cross(sub(b, a), sub(c, a)), normal.map(f64::from)) > 0.0);
            assert!(square.iter().all(|p| (p[0] - 0.5).abs() < 1e-6));
        }
    }
}

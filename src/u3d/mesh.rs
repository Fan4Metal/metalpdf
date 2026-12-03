//! A CLOD mesh at full detail: its base (ECMA-363 9.6.1.2), if it has one,
//! then its progressive blocks (9.6.1.3), each undoing one step of the
//! simplification that made the base: a position is split in two, some
//! faces round it move to the new position, new faces fill the gap. What
//! an update stores is counted against the neighbourhood of the split
//! position ("among the positions around it"); the standard names those
//! sets, not their order, so this follows the Universal 3D Sample Software
//! that wrote the files (every set from its largest member down, each taken
//! at the moment it takes it), as Caly.Rendering.Scene3D's
//! `U3DDocument.Progressive` (MIT), of which this is a port. Specular
//! colours are read past, their indices kept only where the neighbourhoods
//! need them; of the texture coordinates the first layer's are drawn (all
//! layers use those, as Caly does).

use super::bits::{Bits, Contexts, STATIC_FULL};
use super::{Error, Result};
use crate::scene3d::{Mesh, emit_textured};

/// What the faces using one shading description carry a corner besides
/// position and normal.
#[derive(Clone, Copy, Debug)]
pub struct Shading {
    pub diffuse: bool,
    pub specular: bool,
    pub layers: usize,
}

/// A CLOD mesh as declared (9.6.1.1).
#[derive(Clone, Debug)]
pub struct Declaration {
    pub name: String,
    /// Faces carry no normal index.
    pub exclude_normals: bool,
    pub shadings: Vec<Shading>,
    /// What a step of a quantised difference is worth.
    pub position_quant: f32,
    pub normal_quant: f32,
    pub tex_quant: f32,
    pub diffuse_quant: f32,
}

/// Most faces and positions a mesh may have, and values in its pools.
const MAX_FACES: usize = 20_000_000;
const MAX_POSITIONS: usize = 20_000_000;
const MAX_VALUES: usize = 40_000_000;
/// A shader has eight channels.
pub const MAX_LAYERS: usize = 8;

const BASE_SHADING_ID: u32 = 1;
const NUM_NEW_FACES: u32 = 1;
const ORIENTATION_TYPE: u32 = 2;
const THIRD_INDEX_TYPE: u32 = 3;
const LOCAL_3RD_POSITION: u32 = 4;
/// Five contexts from here, one a guess of whether a face stays or moves.
const STAY_MOVE: u32 = 15;
const TEX_COORD_SPLIT_TYPE: u32 = 29;
const VERT_COLOR_SPLIT_TYPE: u32 = 55;
const SHADING_ID: u32 = 65;
const NEW_DIFFUSE_COLORS_COUNT: u32 = 99;
const DIFFUSE_COLOR_SIGN: u32 = 100;
const NEW_SPECULAR_COLORS_COUNT: u32 = 101;
const SPECULAR_COLOR_SIGN: u32 = 102;
const TEX_COORD_SIGN: u32 = 103;
const DIFFUSE_KEEP_CHANGE: u32 = 104;
const DIFFUSE_CHANGE_TYPE: u32 = 105;
const DIFFUSE_CHANGE_INDEX_NEW: u32 = 106;
const DIFFUSE_CHANGE_INDEX_LOCAL: u32 = 107;
const DIFFUSE_CHANGE_INDEX_GLOBAL: u32 = 108;
const SPECULAR_KEEP_CHANGE: u32 = 109;
const SPECULAR_CHANGE_TYPE: u32 = 110;
const SPECULAR_CHANGE_INDEX_NEW: u32 = 111;
const SPECULAR_CHANGE_INDEX_LOCAL: u32 = 112;
const SPECULAR_CHANGE_INDEX_GLOBAL: u32 = 113;
const TEX_COORD_KEEP_CHANGE: u32 = 114;
const TEX_COORD_CHANGE_TYPE: u32 = 115;
const TEX_COORD_CHANGE_INDEX_NEW: u32 = 116;
const TEX_COORD_CHANGE_INDEX_LOCAL: u32 = 117;
const TEX_COORD_CHANGE_INDEX_GLOBAL: u32 = 118;
const VERT_COLOR_SPLIT_INDEX_LOCAL: u32 = 119;
const VERT_COLOR_SPLIT_INDEX_GLOBAL: u32 = 120;
const TEX_COORD_SPLIT_INDEX_LOCAL: u32 = 121;
const TEX_COORD_SPLIT_INDEX_GLOBAL: u32 = 122;
const NEW_TEX_COORDS_COUNT: u32 = 123;
const POSITION_DIFF_SIGNS: u32 = 20;
const POSITION_DIFF_MAG_X: u32 = 21;
const POSITION_DIFF_MAG_Y: u32 = 22;
const POSITION_DIFF_MAG_Z: u32 = 23;
const TEX_COORD_DIFF_MAG_U: u32 = 33;
const TEX_COORD_DUP_TYPE: u32 = 39;
const NUM_LOCAL_NORMALS: u32 = 40;
const NORMAL_DIFF_SIGNS: u32 = 41;
const NORMAL_DIFF_MAG_X: u32 = 42;
const NORMAL_DIFF_MAG_Y: u32 = 43;
const NORMAL_DIFF_MAG_Z: u32 = 44;
const NORMAL_LOCAL_INDEX: u32 = 45;
const VERT_COLOR_DUP_TYPE: u32 = 56;
const VERTEX_COLOR_DIFF_MAG_R: u32 = 60;

const ORIENTATION_LEFT: u8 = 1;
const ORIENTATION_RIGHT: u8 = 2;
const THIRD_INDEX_LOCAL: u8 = 1;
const UPDATE_CHANGE: u8 = 1;
const UPDATE_NEW: u8 = 1;
const UPDATE_LOCAL: u8 = 2;
const DUP_SPLIT: u8 = 1;
const DUP_UPDATE: u8 = 2;
const DUP_THIRD: u8 = 4;
const PREDICT_MOVE: u32 = 1;
const PREDICT_STAY: u32 = 2;
const PREDICT_MOVE2: u32 = 3;
const PREDICT_STAY2: u32 = 4;

fn invalid(name: &str, what: String) -> Error {
    Error::Invalid(format!("U3D mesh '{name}': {what}"))
}

fn limit(name: &str, what: &str) -> Error {
    Error::Limit(format!("U3D mesh '{name}' has more {what} than the limit allows"))
}

/// Numbers kept from the largest down, as the sample software keeps its sets.
#[derive(Default)]
struct Descending(Vec<i32>);

impl Descending {
    fn clear(&mut self) {
        self.0.clear();
    }

    fn contains(&self, v: i32) -> bool {
        self.0.contains(&v)
    }

    fn add(&mut self, v: i32) {
        let at = self.0.iter().position(|&m| m <= v).unwrap_or(self.0.len());
        if self.0.get(at) != Some(&v) {
            self.0.insert(at, v);
        }
    }

    fn remove(&mut self, v: i32) {
        if let Some(i) = self.0.iter().position(|&m| m == v) {
            self.0.remove(i);
        }
    }

    fn member(&self, index: u32, name: &str) -> Result<i32> {
        self.0.get(index as usize).copied().ok_or_else(|| invalid(name, format!("entry {index} of a neighbourhood of {}", self.0.len())))
    }
}

/// The mesh while it grows: pools of values, faces as indices into them
/// (three a face, -1 where a face has none), the faces at each position.
#[derive(Default)]
struct Detail {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    diffuse: Vec<[f32; 4]>,
    specular_count: usize,
    tex: Vec<[f32; 4]>,
    face_position: Vec<i32>,
    face_normal: Vec<i32>,
    face_diffuse: Vec<i32>,
    face_shading: Vec<u32>,
    face_tex: Vec<Vec<i32>>,
    faces_at: Vec<Vec<u32>>,
}

impl Detail {
    fn face_count(&self) -> usize {
        self.face_shading.len()
    }

    fn add_faces(&mut self, count: usize, layers: usize) {
        let n = self.face_count() + count;
        self.face_position.resize(n * 3, -1);
        self.face_normal.resize(n * 3, -1);
        self.face_diffuse.resize(n * 3, -1);
        self.face_shading.resize(n, 0);
        while self.face_tex.len() < layers {
            self.face_tex.push(Vec::new());
        }
        for t in &mut self.face_tex {
            t.resize(n * 3, -1);
        }
    }

    fn add_face_at(&mut self, position: i32, face: u32) {
        let Some(list) = self.faces_at.get_mut(position as usize) else { return };
        let at = list.iter().position(|&f| f <= face).unwrap_or(list.len());
        if list.get(at) != Some(&face) {
            list.insert(at, face);
        }
    }

    fn remove_face_at(&mut self, position: i32, face: u32) {
        if let Some(list) = self.faces_at.get_mut(position as usize)
            && let Some(i) = list.iter().position(|&f| f == face)
        {
            list.remove(i);
        }
    }

    fn faces(&self, position: i32) -> &[u32] {
        self.faces_at.get(position as usize).map_or(&[], Vec::as_slice)
    }

    /// The corner of a face at a position.
    fn corner_at(&self, face: u32, position: i32) -> Option<usize> {
        let at = face as usize * 3;
        (at..at + 3).find(|&c| self.face_position[c] == position)
    }

    /// The values (colours, `layer` None, or a layer's texture coordinates)
    /// the faces at a position use there.
    fn values_at(&self, shadings: &[Shading], position: i32, layer: Option<usize>, out: &mut Descending) {
        out.clear();
        let values = match layer {
            None => &self.face_diffuse,
            Some(l) => match self.face_tex.get(l) {
                Some(t) => t,
                None => return,
            },
        };
        for &face in self.faces(position) {
            let shading = shadings[self.face_shading[face as usize] as usize];
            let uses = match layer {
                None => shading.diffuse,
                Some(l) => shading.layers > l,
            };
            if uses && let Some(c) = self.corner_at(face, position) {
                out.add(values[c]);
            }
        }
    }

    fn position(&self, i: i32) -> [f32; 3] {
        self.positions.get(i as usize).copied().unwrap_or_default()
    }
}

/// The sets one update works with.
#[derive(Default)]
struct Sets {
    split_faces: Descending,
    around: Descending,
    left: Descending,
    right: Descending,
    move_faces: Descending,
    move_positions: Descending,
    stay_positions: Descending,
    new_positions: Descending,
    values: Descending,
    third_values: Descending,
    faces: Descending,
    /// (array: 0 position, 1 diffuse, 2 + layer texture; corner; value)
    pending: Vec<(usize, usize, i32)>,
    previous_diffuse: [i32; 3],
    previous_tex: [i32; 3],
}

/// The mesh of `declaration` from the data of its base block and of its
/// progressive blocks, each read with fresh contexts; None when it has no
/// faces.
pub fn build(declaration: &Declaration, base: Option<&[u8]>, progressive: &[&[u8]], contexts: &mut Contexts, no_compression: bool) -> Result<Option<Mesh>> {
    let shadings = &declaration.shadings;
    let name = declaration.name.as_str();
    let layers = shadings.iter().map(|s| s.layers).max().unwrap_or(0);
    let mut mesh = Detail::default();
    if let Some(data) = base {
        let mut r = Bits::new(data, contexts, no_compression);
        r.string()?;
        read_base(r, &mut mesh, declaration, layers)?;
    }
    let mut sets = Sets::default();
    for data in progressive {
        let mut r = Bits::new(data, contexts, no_compression);
        r.string()?;
        r.u32()?; // chain index
        let (start, end) = (r.u32()?, r.u32()?);
        if start as usize != mesh.positions.len() || end < start {
            return Err(invalid(name, format!("progressive detail from position {start}, where {} was expected", mesh.positions.len())));
        }
        if end as usize > MAX_POSITIONS {
            return Err(limit(name, "positions"));
        }
        for current in start..end {
            update(&mut r, &mut mesh, &mut sets, declaration, current as i32, layers)?;
        }
    }
    if mesh.face_count() == 0 || mesh.positions.len() < 3 {
        return Ok(None);
    }
    if let Some(&p) = mesh.face_position.iter().find(|&&p| p < 0 || p as usize >= mesh.positions.len()) {
        return Err(invalid(name, format!("a face uses position {p} of {}", mesh.positions.len())));
    }
    // Out of the pools and the faces, vertices the same in everything they have.
    let use_normals = !declaration.exclude_normals && !mesh.normals.is_empty();
    let use_colors = shadings.iter().any(|s| s.diffuse) && !mesh.diffuse.is_empty();
    let points: Vec<[f64; 3]> = mesh.positions.iter().map(|p| [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]).collect();
    let normals: Vec<[f64; 3]> = if use_normals { mesh.normals.iter().map(|n| [f64::from(n[0]), f64::from(n[1]), f64::from(n[2])]).collect() } else { Vec::new() };
    let corner_point: Vec<u32> = mesh.face_position.iter().map(|&p| p as u32).collect();
    let mut corner_normal: Vec<i64> = mesh.face_normal.iter().map(|&n| if use_normals && n >= 0 && (n as usize) < normals.len() { i64::from(n) } else { -1 }).collect();
    let corner_color: Vec<Option<u32>> = (0..mesh.face_diffuse.len())
        .map(|c| {
            let d = mesh.face_diffuse[c];
            let shading = shadings[mesh.face_shading[c / 3] as usize];
            (use_colors && shading.diffuse && d >= 0).then(|| mesh.diffuse.get(d as usize).map(|&rgba| pack(rgba))).flatten()
        })
        .collect();
    // The first layer's coordinates, at the corners of faces with layers.
    let uvs: Vec<[f32; 2]> = mesh.tex.iter().map(|t| [t[0], t[1]]).collect();
    let corner_uv: Vec<i64> = match mesh.face_tex.first() {
        Some(tex) if !uvs.is_empty() => (0..tex.len()).map(|c| if shadings[mesh.face_shading[c / 3] as usize].layers > 0 && tex[c] >= 0 && (tex[c] as usize) < uvs.len() { i64::from(tex[c]) } else { -1 }).collect(),
        _ => Vec::new(),
    };
    let corner_uv = if corner_uv.iter().any(|&t| t >= 0) { corner_uv } else { Vec::new() };
    let mesh = emit_textured(&points, &normals, &corner_point, &mut corner_normal, &corner_color, (&uvs, &corner_uv), &mesh.face_shading, shadings.len().saturating_sub(1), 0.0, use_colors);
    Ok(Some(mesh))
}

/// RGBA floats to bytes, red in the low byte; clamped, NaN as 0.
fn pack(rgba: [f32; 4]) -> u32 {
    let channel = |v: f32| if v > 0.0 { if v < 1.0 { (v * 255.0 + 0.5) as u32 } else { 255 } } else { 0 };
    channel(rgba[0]) | (channel(rgba[1]) << 8) | (channel(rgba[2]) << 16) | (channel(rgba[3]) << 24)
}

fn read_base(mut r: Bits, mesh: &mut Detail, declaration: &Declaration, layers: usize) -> Result<()> {
    let name = declaration.name.as_str();
    r.u32()?; // chain index
    let face_count = r.u32()? as u64;
    let position_count = r.u32()? as u64;
    let normal_count = r.u32()? as u64;
    let diffuse_count = r.u32()? as u64;
    let specular_count = r.u32()? as u64;
    let tex_count = r.u32()? as u64;
    // The arrays are stored whole and a face costs more than four bits: the
    // block's size bounds every count before anything is allocated.
    let array_bytes = position_count * 12 + normal_count * 12 + diffuse_count * 16 + specular_count * 16 + tex_count * 16;
    if array_bytes > r.remaining_bytes() || face_count * 4 > (r.remaining_bytes() - array_bytes) * 8 + 32 {
        return Err(Error::Truncated(format!("U3D base mesh '{name}' declares more than its block holds")));
    }
    if face_count as usize > MAX_FACES {
        return Err(limit(name, "faces"));
    }
    let mut v = [0f32; 4];
    for _ in 0..position_count {
        r.f32s(&mut v[..3])?;
        mesh.positions.push([v[0], v[1], v[2]]);
    }
    mesh.faces_at = vec![Vec::new(); position_count as usize];
    for _ in 0..normal_count {
        r.f32s(&mut v[..3])?;
        mesh.normals.push([v[0], v[1], v[2]]);
    }
    for _ in 0..diffuse_count {
        r.f32s(&mut v)?;
        mesh.diffuse.push(v);
    }
    for _ in 0..specular_count * 4 {
        r.f32()?;
    }
    for _ in 0..tex_count {
        r.f32s(&mut v)?;
        mesh.tex.push(v);
    }
    mesh.specular_count = specular_count as usize;
    let shadings = &declaration.shadings;
    mesh.add_faces(face_count as usize, layers);
    let context = |count: u64| STATIC_FULL.saturating_add(count.min(u64::from(u32::MAX)) as u32);
    for face in 0..face_count as usize {
        let shading_id = r.compressed_u32(BASE_SHADING_ID)?;
        let Some(&shading) = shadings.get(shading_id as usize) else {
            return Err(invalid(name, format!("a base face has shading {shading_id} of {}", shadings.len())));
        };
        mesh.face_shading[face] = shading_id;
        for k in 0..3 {
            let c = face * 3 + k;
            let position = r.compressed_u32(context(position_count))?;
            if u64::from(position) >= position_count {
                return Err(invalid(name, format!("a base face uses position {position} of {position_count}")));
            }
            mesh.face_position[c] = position as i32;
            mesh.face_normal[c] = if declaration.exclude_normals { -1 } else { to_index(r.compressed_u32(context(normal_count))?) };
            mesh.face_diffuse[c] = if shading.diffuse { to_index(r.compressed_u32(context(diffuse_count))?) } else { -1 };
            if shading.specular {
                r.compressed_u32(context(specular_count))?;
            }
            for tex in mesh.face_tex.iter_mut().take(shading.layers) {
                tex[c] = to_index(r.compressed_u32(context(tex_count))?);
            }
        }
        for k in 0..3 {
            let p = mesh.face_position[face * 3 + k];
            mesh.add_face_at(p, face as u32);
        }
    }
    Ok(())
}

fn to_index(v: u32) -> i32 {
    v.min(i32::MAX as u32) as i32
}

/// One resolution update: position `current` is made.
fn update(r: &mut Bits, mesh: &mut Detail, sets: &mut Sets, declaration: &Declaration, current: i32, layers: usize) -> Result<()> {
    let shadings = &declaration.shadings;
    let name = declaration.name.as_str();
    let mut split = r.compressed_u32(STATIC_FULL + current as u32)? as i32;
    if current > 0 && (split < 0 || split >= current) {
        return Err(invalid(name, format!("position {split} split to make position {current}")));
    }
    if current == 0 {
        split = 0;
    }
    // The faces at the split position, and the positions round it.
    sets.split_faces.clear();
    sets.around.clear();
    for &face in mesh.faces(split) {
        sets.split_faces.add(face as i32);
        for k in 0..3 {
            sets.around.add(mesh.face_position[face as usize * 3 + k]);
        }
    }
    sets.around.remove(split);

    // New colours and texture coordinates: differences from the average of
    // those in use at the split position.
    let new_diffuse = r.compressed_u16(NEW_DIFFUSE_COLORS_COUNT)? as usize;
    if new_diffuse > 0 {
        if mesh.diffuse.len() + new_diffuse > MAX_VALUES {
            return Err(limit(name, "colours"));
        }
        mesh.values_at(shadings, split, None, &mut sets.values);
        let predicted = average(&sets.values, &mesh.diffuse);
        for _ in 0..new_diffuse {
            let signs = r.compressed_u8(DIFFUSE_COLOR_SIGN)?;
            let mut value = [0f32; 4];
            for (k, v) in value.iter_mut().enumerate() {
                let magnitude = r.compressed_u32(VERTEX_COLOR_DIFF_MAG_R + k as u32)? as f32;
                let step = declaration.diffuse_quant * magnitude;
                *v = predicted[k] + if signs & (1 << k) != 0 { -step } else { step };
            }
            mesh.diffuse.push(value);
        }
    }
    let new_specular = r.compressed_u16(NEW_SPECULAR_COLORS_COUNT)? as usize;
    for _ in 0..new_specular {
        r.compressed_u8(SPECULAR_COLOR_SIGN)?;
        for k in 0..4 {
            r.compressed_u32(VERTEX_COLOR_DIFF_MAG_R + k)?;
        }
    }
    let new_tex = r.compressed_u16(NEW_TEX_COORDS_COUNT)? as usize;
    if new_tex > 0 {
        if mesh.tex.len() + new_tex > MAX_VALUES {
            return Err(limit(name, "texture coordinates"));
        }
        // Predicted from the first layer's, whatever the layer.
        mesh.values_at(shadings, split, Some(0), &mut sets.values);
        let predicted = average(&sets.values, &mesh.tex);
        for _ in 0..new_tex {
            let signs = r.compressed_u8(TEX_COORD_SIGN)?;
            let mut value = [0f32; 4];
            for (k, v) in value.iter_mut().enumerate() {
                let step = declaration.tex_quant * r.compressed_u32(TEX_COORD_DIFF_MAG_U + k as u32)? as f32;
                *v = predicted[k] + if signs & (1 << k) != 0 { -step } else { step };
            }
            mesh.tex.push(value);
        }
    }

    // New faces: the split position, the new one and a third, to the left or right.
    let new_faces = r.compressed_u32(NUM_NEW_FACES)? as usize;
    if mesh.face_count() + new_faces > MAX_FACES {
        return Err(limit(name, "faces"));
    }
    if new_faces as u64 > r.remaining_bytes() * 8 + 64 {
        return Err(Error::Truncated(format!("U3D mesh '{name}' adds {new_faces} faces at position {current}, more than its block holds")));
    }
    let first_new = mesh.face_count();
    mesh.add_faces(new_faces, layers);
    sets.left.clear();
    sets.right.clear();
    for j in 0..new_faces {
        let face = first_new + j;
        let shading_id = r.compressed_u32(SHADING_ID)?;
        if shading_id as usize >= shadings.len() {
            return Err(invalid(name, format!("a face has shading {shading_id} of {}", shadings.len())));
        }
        mesh.face_shading[face] = shading_id;
        let orientation = r.compressed_u8(ORIENTATION_TYPE)?;
        let third = if r.compressed_u8(THIRD_INDEX_TYPE)? == THIRD_INDEX_LOCAL {
            sets.around.member(r.compressed_u32(LOCAL_3RD_POSITION)?, name)?
        } else {
            let third = r.compressed_u32(STATIC_FULL + current as u32)? as i32;
            if third < 0 || third >= current {
                return Err(invalid(name, format!("a new face at position {third}, which does not exist yet")));
            }
            sets.around.add(third);
            third
        };
        let at = face * 3;
        match orientation {
            ORIENTATION_LEFT => {
                sets.left.add(third);
                (mesh.face_position[at], mesh.face_position[at + 1]) = (split, current);
            }
            ORIENTATION_RIGHT => {
                sets.right.add(third);
                (mesh.face_position[at], mesh.face_position[at + 1]) = (current, split);
            }
            _ => return Err(invalid(name, "a new face neither to the left nor to the right".into())),
        }
        mesh.face_position[at + 2] = third;
    }

    // Which faces at the split position move to the new one: each answer is
    // guessed first, from the new faces and the answers before, and the
    // guess chooses the context it is read in.
    sets.move_faces.clear();
    sets.move_positions.clear();
    sets.stay_positions.clear();
    for i in 0..sets.split_faces.0.len() {
        let face = sets.split_faces.0[i] as usize;
        let (a, b, c) = (mesh.face_position[face * 3], mesh.face_position[face * 3 + 1], mesh.face_position[face * 3 + 2]);
        let mut guess = 0;
        let (next, last) = if split == a {
            (b, c)
        } else if split == b {
            (c, a)
        } else if split == c {
            (a, b)
        } else {
            (-1, -1)
        };
        if next >= 0 {
            guess = if sets.right.contains(next) {
                PREDICT_MOVE
            } else if sets.right.contains(last) || sets.left.contains(next) {
                PREDICT_STAY
            } else if sets.left.contains(last) {
                PREDICT_MOVE
            } else {
                0
            };
        }
        if guess == 0 && [a, b, c].iter().any(|&p| sets.move_positions.contains(p)) {
            guess = PREDICT_MOVE2;
        }
        if guess == 0 && [a, b, c].iter().any(|&p| sets.stay_positions.contains(p)) {
            guess = PREDICT_STAY2;
        }
        let moves = r.compressed_u8(STAY_MOVE + guess)? == 1;
        if moves {
            sets.move_faces.add(face as i32);
        }
        let group = if moves { &mut sets.move_positions } else { &mut sets.stay_positions };
        group.add(a);
        group.add(b);
        group.add(c);
        group.remove(split);
    }

    // What the moving faces use at their moved corner; nothing changes yet:
    // the sets are those of the mesh as it was.
    sets.pending.clear();
    for i in 0..sets.move_faces.0.len() {
        let face = sets.move_faces.0[i] as u32;
        let corner = mesh.corner_at(face, split);
        if let Some(c) = corner {
            sets.pending.push((0, c, current));
        }
        let shading = shadings[mesh.face_shading[face as usize] as usize];
        if shading.diffuse && r.compressed_u8(DIFFUSE_KEEP_CHANGE)? == UPDATE_CHANGE {
            let kind = r.compressed_u8(DIFFUSE_CHANGE_TYPE)?;
            let index = r.compressed_u32(match kind {
                UPDATE_NEW => DIFFUSE_CHANGE_INDEX_NEW,
                UPDATE_LOCAL => DIFFUSE_CHANGE_INDEX_LOCAL,
                _ => DIFFUSE_CHANGE_INDEX_GLOBAL,
            })?;
            let value = if kind == UPDATE_LOCAL {
                mesh.values_at(shadings, split, None, &mut sets.values);
                sets.values.member(index, name)?
            } else if kind == UPDATE_NEW {
                to_index(index.saturating_add(mesh.diffuse.len() as u32 - new_diffuse as u32))
            } else {
                to_index(index)
            };
            if let Some(c) = corner {
                sets.pending.push((1, c, value));
            }
        }
        if shading.specular && r.compressed_u8(SPECULAR_KEEP_CHANGE)? == UPDATE_CHANGE {
            let kind = r.compressed_u8(SPECULAR_CHANGE_TYPE)?;
            r.compressed_u32(match kind {
                UPDATE_NEW => SPECULAR_CHANGE_INDEX_NEW,
                UPDATE_LOCAL => SPECULAR_CHANGE_INDEX_LOCAL,
                _ => SPECULAR_CHANGE_INDEX_GLOBAL,
            })?;
        }
        for layer in 0..shading.layers {
            if r.compressed_u8(TEX_COORD_KEEP_CHANGE)? != UPDATE_CHANGE {
                continue;
            }
            let kind = r.compressed_u8(TEX_COORD_CHANGE_TYPE)?;
            let index = r.compressed_u32(match kind {
                UPDATE_NEW => TEX_COORD_CHANGE_INDEX_NEW,
                UPDATE_LOCAL => TEX_COORD_CHANGE_INDEX_LOCAL,
                _ => TEX_COORD_CHANGE_INDEX_GLOBAL,
            })?;
            let value = if kind == UPDATE_LOCAL {
                mesh.values_at(shadings, split, Some(layer), &mut sets.values);
                sets.values.member(index, name)?
            } else if kind == UPDATE_NEW {
                to_index(index.saturating_add((mesh.tex.len() - new_tex) as u32))
            } else {
                to_index(index)
            };
            if let Some(c) = corner {
                sets.pending.push((2 + layer, c, value));
            }
        }
    }

    // What the new faces use at their three corners: as the face before, one
    // of those in use at the position, or any.
    for j in 0..new_faces {
        let face = first_new + j;
        let at = face * 3;
        let left = mesh.face_position[at] == split;
        let (split_corner, new_corner, third_corner) = (at + usize::from(!left), at + usize::from(left), at + 2);
        let third = mesh.face_position[third_corner];
        let shading = shadings[mesh.face_shading[face] as usize];
        if shading.diffuse {
            let same = r.compressed_u8(VERT_COLOR_DUP_TYPE)?;
            mesh.values_at(shadings, split, None, &mut sets.values);
            mesh.values_at(shadings, third, None, &mut sets.third_values);
            let p = sets.previous_diffuse;
            let at_split = if same & DUP_SPLIT != 0 { p[0] } else { used(r, &sets.values, VERT_COLOR_SPLIT_TYPE, VERT_COLOR_SPLIT_INDEX_LOCAL, VERT_COLOR_SPLIT_INDEX_GLOBAL, name)? };
            let at_new = if same & DUP_UPDATE != 0 { p[1] } else { used(r, &sets.values, VERT_COLOR_SPLIT_TYPE, VERT_COLOR_SPLIT_INDEX_LOCAL, VERT_COLOR_SPLIT_INDEX_GLOBAL, name)? };
            let at_third = if same & DUP_THIRD != 0 { p[2] } else { used(r, &sets.third_values, VERT_COLOR_SPLIT_TYPE, VERT_COLOR_SPLIT_INDEX_LOCAL, VERT_COLOR_SPLIT_INDEX_GLOBAL, name)? };
            mesh.face_diffuse[split_corner] = at_split;
            mesh.face_diffuse[new_corner] = at_new;
            mesh.face_diffuse[third_corner] = at_third;
            sets.previous_diffuse = [at_split, at_new, at_third];
        }
        if shading.specular {
            // Read in the diffuse colours' contexts, as the sample software does; not kept.
            let same = r.compressed_u8(VERT_COLOR_DUP_TYPE)?;
            for bit in [DUP_SPLIT, DUP_UPDATE, DUP_THIRD] {
                if same & bit == 0 {
                    let kind = r.compressed_u8(VERT_COLOR_SPLIT_TYPE)?;
                    r.compressed_u32(if kind == UPDATE_LOCAL { VERT_COLOR_SPLIT_INDEX_LOCAL } else { VERT_COLOR_SPLIT_INDEX_GLOBAL })?;
                }
            }
        }
        for layer in 0..shading.layers {
            let same = r.compressed_u8(TEX_COORD_DUP_TYPE)?;
            mesh.values_at(shadings, split, Some(layer), &mut sets.values);
            mesh.values_at(shadings, third, Some(layer), &mut sets.third_values);
            let p = sets.previous_tex;
            let at_split = if same & DUP_SPLIT != 0 { p[0] } else { used(r, &sets.values, TEX_COORD_SPLIT_TYPE, TEX_COORD_SPLIT_INDEX_LOCAL, TEX_COORD_SPLIT_INDEX_GLOBAL, name)? };
            let at_new = if same & DUP_UPDATE != 0 { p[1] } else { used(r, &sets.values, TEX_COORD_SPLIT_TYPE, TEX_COORD_SPLIT_INDEX_LOCAL, TEX_COORD_SPLIT_INDEX_GLOBAL, name)? };
            let at_third = if same & DUP_THIRD != 0 { p[2] } else { used(r, &sets.third_values, TEX_COORD_SPLIT_TYPE, TEX_COORD_SPLIT_INDEX_LOCAL, TEX_COORD_SPLIT_INDEX_GLOBAL, name)? };
            let tex = &mut mesh.face_tex[layer];
            tex[split_corner] = at_split;
            tex[new_corner] = at_new;
            tex[third_corner] = at_third;
            sets.previous_tex = [at_split, at_new, at_third];
        }
    }

    // The moving faces now meet at the new position, the new faces at their three.
    mesh.faces_at.resize(current as usize + 1, Vec::new());
    for &face in &sets.move_faces.0 {
        let face = face as u32;
        mesh.remove_face_at(split, face);
        mesh.add_face_at(current, face);
    }
    for j in 0..new_faces {
        let face = first_new + j;
        for k in 0..3 {
            let p = mesh.face_position[face * 3 + k];
            mesh.add_face_at(p, face as u32);
        }
    }

    // The positions whose normals this update gives: those of the faces at
    // the new position, the moving faces still counted where they were.
    sets.new_positions.clear();
    for &face in mesh.faces(current) {
        for k in 0..3 {
            sets.new_positions.add(mesh.face_position[face as usize * 3 + k]);
        }
    }

    // The new position: a difference from the split position.
    let signs = r.compressed_u8(POSITION_DIFF_SIGNS)?;
    let d = [r.compressed_u32(POSITION_DIFF_MAG_X)?, r.compressed_u32(POSITION_DIFF_MAG_Y)?, r.compressed_u32(POSITION_DIFF_MAG_Z)?];
    let base = if current > 0 { mesh.position(split) } else { [0.0; 3] };
    let quant = declaration.position_quant;
    let mut p = [0f32; 3];
    for k in 0..3 {
        let step = quant * d[k] as f32;
        p[k] = base[k] + if signs & (1 << k) != 0 { -step } else { step };
    }
    mesh.positions.push(p);

    // The mesh at its new resolution.
    for &(array, corner, value) in &sets.pending {
        match array {
            0 => mesh.face_position[corner] = value,
            1 => mesh.face_diffuse[corner] = value,
            layer => mesh.face_tex[layer - 2][corner] = value,
        }
    }
    mesh.specular_count += new_specular;
    if !declaration.exclude_normals {
        normal_updates(r, mesh, sets, declaration)?;
    }
    Ok(())
}

/// A value among those in use at a position, or any, as its type says.
fn used(r: &mut Bits, set: &Descending, type_context: u32, local: u32, global: u32, name: &str) -> Result<i32> {
    if r.compressed_u8(type_context)? == UPDATE_LOCAL {
        set.member(r.compressed_u32(local)?, name)
    } else {
        Ok(to_index(r.compressed_u32(global)?))
    }
}

fn average(used: &Descending, pool: &[[f32; 4]]) -> [f32; 4] {
    let mut out = [0f32; 4];
    if used.0.is_empty() {
        return out;
    }
    for &i in &used.0 {
        // An index the pool does not have counts as nothing but still divides.
        if let Some(v) = (i >= 0).then(|| pool.get(i as usize)).flatten() {
            for k in 0..4 {
                out[k] += v[k];
            }
        }
    }
    for v in &mut out {
        *v /= used.0.len() as f32;
    }
    out
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The normals round the new position (9.6.1.3.4.11): for each position
/// of the neighbourhood a number of normals, each a rotation away from a
/// prediction, and for each face there which it uses. The predictions are
/// the normals of the faces at the position gathered into as many groups:
/// the first face's, then each time the one farthest from those chosen,
/// each turned towards the faces nearest it.
fn normal_updates(r: &mut Bits, mesh: &mut Detail, sets: &mut Sets, declaration: &Declaration) -> Result<()> {
    let quant = declaration.normal_quant;
    for p in 0..sets.new_positions.0.len() {
        let position = sets.new_positions.0[p];
        sets.faces.clear();
        for &f in mesh.faces(position) {
            sets.faces.add(f as i32);
        }
        let faces = sets.faces.0.len();
        let local = r.compressed_u32(NUM_LOCAL_NORMALS)? as usize;
        if local > faces {
            return Err(invalid(&declaration.name, format!("position {position} has {local} normals for {faces} faces")));
        }
        let face_normals: Vec<[f32; 3]> = sets.faces.0.iter().filter_map(|&f| face_normal(mesh, f as usize)).collect();
        let mut predicted: Vec<[f32; 3]> = Vec::with_capacity(local.max(1));
        if let Some(&first) = face_normals.first() {
            predicted.push(first);
        }
        while predicted.len() < local {
            let mut farthest = 1.0f32;
            let mut chosen = 0;
            for (k, &n) in face_normals.iter().enumerate() {
                let nearest = predicted.iter().fold(-2.0f32, |m, &q| m.max(dot(n, q)));
                if nearest < farthest {
                    farthest = nearest;
                    chosen = k;
                }
            }
            predicted.push(face_normals.get(chosen).copied().unwrap_or_default());
        }
        let mut contributions = vec![0u32; predicted.len()];
        for &n in &face_normals {
            let mut closest = 0;
            let mut nearest = -2.0f32;
            for (l, &q) in predicted.iter().enumerate() {
                let d = dot(n, q);
                if d > nearest {
                    nearest = d;
                    closest = l;
                }
            }
            if let Some(q) = predicted.get_mut(closest) {
                *q = interpolate(1.0 / (contributions[closest] + 1) as f32, *q, n);
                contributions[closest] += 1;
            }
        }
        if mesh.normals.len() + local > MAX_VALUES {
            return Err(limit(&declaration.name, "normals"));
        }
        let first_new = mesh.normals.len();
        for k in 0..local {
            let signs = r.compressed_u8(NORMAL_DIFF_SIGNS)?;
            let mut x = quant * r.compressed_u32(NORMAL_DIFF_MAG_X)? as f32;
            let mut y = quant * r.compressed_u32(NORMAL_DIFF_MAG_Y)? as f32;
            let mut z = quant * r.compressed_u32(NORMAL_DIFF_MAG_Z)? as f32;
            if signs & 2 != 0 {
                x = -x;
            }
            if signs & 4 != 0 {
                y = -y;
            }
            if signs & 8 != 0 {
                z = -z;
            }
            let mut w = (1.0 - (x * x + y * y + z * z).min(1.0)).sqrt();
            if signs & 1 != 0 {
                w = -w;
            }
            // The prediction as a quaternion without a real part, times the difference: its vector part.
            let a = predicted.get(k).copied().unwrap_or_default();
            mesh.normals.push([a[0] * w + a[1] * z - a[2] * y, a[1] * w + a[2] * x - a[0] * z, a[2] * w + a[0] * y - a[1] * x]);
        }
        for &face in &sets.faces.0 {
            let best = r.compressed_u32(NORMAL_LOCAL_INDEX)?;
            if let Some(c) = mesh.corner_at(face as u32, position) {
                mesh.face_normal[c] = to_index((first_new as u32).saturating_add(best));
            }
        }
    }
    Ok(())
}

/// The unit normal of a face; None for a face without area (the sample
/// software's own test).
fn face_normal(mesh: &Detail, face: usize) -> Option<[f32; 3]> {
    const EPSILON: f32 = 0.000_000_1;
    let at = face * 3;
    let (a, b, c) = (mesh.position(mesh.face_position[at]), mesh.position(mesh.face_position[at + 1]), mesh.position(mesh.face_position[at + 2]));
    let zero = |v: [f32; 3]| v.iter().all(|x| x.abs() < EPSILON);
    let unit = |v: [f32; 3]| {
        let l = dot(v, v).sqrt();
        [v[0] / l, v[1] / l, v[2] / l]
    };
    let (d1, d2) = ([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
    if zero(d1) || zero(d2) {
        return None;
    }
    let (d1, d2) = (unit(d1), unit(d2));
    let n = [d1[1] * d2[2] - d1[2] * d2[1], d1[2] * d2[0] - d1[0] * d2[2], d1[0] * d2[1] - d1[1] * d2[0]];
    if zero(n) {
        return None;
    }
    Some(unit(n))
}

/// Between two directions along the arc: the sample software's quaternion
/// interpolation, for quaternions without a real part.
fn interpolate(t: f32, from: [f32; 3], to: [f32; 3]) -> [f32; 3] {
    let mut cosine = dot(from, to);
    let mut to = to;
    if cosine < 0.0 {
        cosine = -cosine;
        to = [-to[0], -to[1], -to[2]];
    }
    let (mut s0, mut s1) = (1.0 - t, t);
    if 1.0 - cosine > 1e-6 {
        let omega = cosine.acos();
        let sine = omega.sin();
        s0 = ((1.0 - t) * omega).sin() / sine;
        s1 = (t * omega).sin() / sine;
    }
    [from[0] * s0 + to[0] * s1, from[1] * s0 + to[1] * s1, from[2] * s0 + to[2] * s1]
}

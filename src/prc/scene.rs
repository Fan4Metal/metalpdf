//! The scene of a PRC file. The assembly is a tree of product occurrences
//! starting in the model file; an occurrence places (its location) its own
//! sons and part, or those of its prototype, possibly in another file
//! structure; a part's items with a tessellation become meshes, one a
//! tessellation, shown by a node wherever the part is used (ISO 14739-1,
//! 5.1). Appearance is inherited down the tree to the faces: each entity
//! may name a style, and behaviour bits say whether a father's or a son's
//! wins. After Caly.Rendering.Scene3D's `PrcSceneBuilder` and
//! `PrcTransforms` (MIT); what an occurrence says of the entities under it
//! (`entity_reference`) and textures are not applied yet.
//!
//! Nodes are named as PDF viewers name them, for the views of a document
//! to show and hide them by name (`reference`); markups (notes,
//! dimensions) are hidden nodes under their occurrence, which a view shows
//! by naming them.

use std::collections::HashMap;

use super::generated::{AsmProductOccurrence, Entity, FileIdentifier, GraphMaterial, MkpMarkup, RiBrepModel, RiRepresentationItem, RepresentationItemContent, Transformation3D, UniqueId};
use super::types::{PRC_TYPE_ASM_ProductOccurrence, PRC_TYPE_MKP_Markup};
use super::mesher::{self, FaceGraphics};
use super::{Error, File, Result};
use crate::scene3d::{IDENTITY, Mat4, Material, Node, Scene};

// Behaviour bits of an entity's graphics.
const SHOW: u32 = 0x0001;
const SON_HERIT_SHOW: u32 = 0x0002;
const FATHER_HERIT_SHOW: u32 = 0x0004;
const SON_HERIT_COLOR: u32 = 0x0008;
const FATHER_HERIT_COLOR: u32 = 0x0010;
const SON_HERIT_TRANSPARENCY: u32 = 0x0080;
const FATHER_HERIT_TRANSPARENCY: u32 = 0x0100;
const REMOVED: u32 = 0x2000;
// PRC_PRODUCT_BEHAVIOUR and PRCProductFlag.
const SUPPRESSED: i8 = 0x01;
const FLAG_DEFAULT: i8 = 0x01;
const FLAG_CONFIGURATION: i8 = 0x08;
const FLAG_VIEW: i8 = 0x10;
const MAX_REFERENCE_CHAIN: usize = 64;
const MAX_DEPTH: usize = 256;

/// What decides the look of triangles at one entity of the tree.
#[derive(Clone, Copy, Default)]
struct Appearance {
    color: Option<(usize, u32)>,
    color_forced: bool,
    transparency: Option<(usize, u32)>,
    transparency_forced: bool,
    shown: bool,
    show_forced: bool,
    /// Under a suppressed occurrence, or a configuration that is not the
    /// default: in the scene, not drawn.
    withheld: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct OccurrenceId {
    structure: usize,
    index: usize,
}

/// A style of a file structure: the structure and the style's index plus one.
type StyleRef = Option<(usize, u32)>;
/// A tessellation of a file structure, with the slots left out of its mesh.
type MeshKey = (usize, usize, Vec<bool>);
/// The mesh made of it, its slots' graphics, whether it has vertex colours.
type MadeMesh = Option<(usize, Vec<FaceGraphics>, bool)>;
/// The mesh made of a body drawn from its exact geometry, and its slots'
/// graphics.
type MadeBody = Option<(usize, Vec<FaceGraphics>)>;

struct Builder<'a> {
    file: &'a File,
    scene: Scene,
    unit: Option<f64>,
    materials: HashMap<(StyleRef, StyleRef, bool), usize>,
    meshes: HashMap<MeshKey, MadeMesh>,
    undecoded: Vec<String>,
    /// The meshes of the bodies drawn from their exact geometry, by file
    /// structure, topological context and body.
    brep_meshes: HashMap<(usize, u32, u32), MadeBody>,
    /// The faces of those bodies, and how many could not be cut.
    brep_counts: (usize, usize),
    brep_notes: Vec<String>,
    /// The numbered entities of the uncompressed bodies of each file
    /// structure's topological contexts, made when a body of one is first
    /// cut; none when they cannot be.
    brep_tables: HashMap<(usize, usize), Option<super::brep::convert::Tables<'a>>>,
    /// Markups drawn, and what was left out of them.
    markups: MarkupCounts,
}

#[derive(Default)]
struct MarkupCounts {
    drawn: usize,
    failed: Vec<String>,
    not_shown: bool,
    missing_colors: bool,
    missing_tessellation: bool,
}

/// Most indices of one markup's mesh.
const MAX_MARKUP_INDICES: usize = 4_000_000;

/// Most corners of one body's mesh.
const MAX_BREP_INDICES: usize = 60_000_000;

/// The scene of what `read` kept of a PRC file.
pub fn build(file: &File) -> Result<Scene> {
    let mut b = Builder { file, scene: Scene::default(), unit: None, materials: HashMap::new(), meshes: HashMap::new(), undecoded: Vec::new(), brep_meshes: HashMap::new(), brep_counts: (0, 0), brep_notes: Vec::new(), brep_tables: HashMap::new(), markups: MarkupCounts::default() };
    // Material 0: what has no style of its own.
    b.scene.materials.push(Material::default());
    let model = &file.model;
    if model.units_from_cad_file && is_unit(model.units_in_mm) {
        b.unit = Some(model.units_in_mm);
    }
    let roots = &model.product_occurrences;
    let any_active = roots.iter().any(|r| r.product_occurrence_is_active);
    let start = Appearance { shown: true, ..Default::default() };
    for root in roots {
        if any_active && !root.product_occurrence_is_active {
            continue;
        }
        let structure = b.find_structure(&root.unique_id).ok_or_else(|| Error::Invalid("the PRC model file names a root that is not in the file".into()))?;
        if root.root_index == 0 {
            return Err(Error::Invalid("the PRC model file names a root that is not in the file".into()));
        }
        b.add_occurrence(OccurrenceId { structure, index: root.root_index as usize - 1 }, None, start, 0)?;
    }
    let unit = b.unit.unwrap_or(if is_unit(model.units_in_mm) { model.units_in_mm } else { 1.0 });
    b.scene.unit_metres = unit / 1000.0;
    if !b.undecoded.is_empty() {
        b.scene.notes.push(format!("{} compressed meshes could not be decoded: {}", b.undecoded.len(), b.undecoded[0]));
    }
    let (faces, left_out) = b.brep_counts;
    if left_out > 0 {
        b.scene.notes.push(format!("{left_out} of {faces} faces of solids could not be cut into triangles"));
    }
    b.brep_notes.dedup();
    b.scene.notes.append(&mut b.brep_notes);
    let m = &b.markups;
    if !m.failed.is_empty() {
        b.scene.notes.push(format!("{} markups could not be read: {}", m.failed.len(), m.failed[0]));
    }
    if m.missing_tessellation {
        b.scene.notes.push("markups that name a tessellation that is not there are not shown".into());
    }
    if m.not_shown {
        b.scene.notes.push("symbols, pictures and markups placed on the screen are not shown".into());
    }
    if m.missing_colors {
        b.scene.notes.push("markups that name a colour that does not exist are drawn in grey".into());
    }
    Ok(b.scene)
}

/// What an occurrence without a name is called.
const UNNAMED_OCCURRENCE: &str = "node";

/// A name and an identifier as one node name.
fn join(name: &str, identifier: &str) -> String {
    if identifier.is_empty() { name.to_string() } else { format!("{name}.{identifier}") }
}

/// The identifier PDF viewers give an entity in the names of nodes (the
/// views of a document show, hide and move parts of a PRC model by names
/// `name.identifier`): its file structure's four numbers, its type and its
/// own identifier in the file structure, written as the format writes
/// unsigned integers (per byte, lowest first, a set bit and the byte; then
/// a clear bit), padded with zero bits to a whole byte, in lowercase hex.
/// For a representation item or a markup, its occurrence's follows. Not
/// in ISO 14739-1 or ISO 32000: read off the files by
/// Caly.Rendering.Scene3D (`PrcNodeNames`, MIT), every one of 3,868 node
/// names of its samples decoding this way.
pub fn reference(structure: [u32; 4], kind: u32, id: u32) -> String {
    let mut bits: Vec<bool> = Vec::with_capacity(6 * 37);
    for mut value in [structure[0], structure[1], structure[2], structure[3], kind, id] {
        while value != 0 {
            bits.push(true);
            bits.extend((0..8).rev().map(|i| (value >> i) & 1 != 0));
            value >>= 8;
        }
        bits.push(false);
    }
    bits.chunks(8).map(|byte| format!("{:02x}", byte.iter().enumerate().fold(0u8, |acc, (i, &b)| acc | (u8::from(b) << (7 - i))))).collect()
}

fn is_unit(mm: f64) -> bool {
    mm.is_finite() && mm > 0.0
}

impl<'a> Builder<'a> {
    fn find_structure(&self, id: &UniqueId) -> Option<usize> {
        let want = [id.unique_id0, id.unique_id1, id.unique_id2, id.unique_id3];
        self.file.structures.iter().position(|s| s.id == want)
    }

    fn occurrence(&self, id: OccurrenceId) -> Result<&'a AsmProductOccurrence> {
        let file: &'a File = self.file;
        file.structures[id.structure].tree.products.get(id.index).ok_or_else(|| Error::Invalid(format!("a PRC product occurrence refers to occurrence {} that is not there", id.index)))
    }

    fn follow(&self, from: OccurrenceId, biased: u32, file: &FileIdentifier) -> Result<Option<OccurrenceId>> {
        let structure = if file.flag { Some(from.structure) } else { self.find_structure(&file.unique_id) };
        let Some(structure) = structure else { return Ok(None) };
        let target = OccurrenceId { structure, index: biased as usize - 1 };
        if target == from {
            return Err(Error::Invalid("a PRC product occurrence is its own prototype".into()));
        }
        Ok(Some(target))
    }

    fn add_node(&mut self, node: Node) -> usize {
        self.scene.nodes.push(node);
        self.scene.nodes.len() - 1
    }

    fn add_occurrence(&mut self, id: OccurrenceId, parent: Option<usize>, mut appearance: Appearance, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::Limit("the PRC assembly is nested too deep".into()));
        }
        let occurrence = self.occurrence(id)?;
        let graphics = &occurrence.base.graphics_content;
        let behavior = u32::from(graphics.behavior_bit_field);
        if behavior & REMOVED != 0 {
            return Ok(());
        }
        if occurrence.product_behavior & SUPPRESSED != 0 {
            appearance.withheld = true;
        }
        self.apply(&mut appearance, id.structure, graphics.biased_index_of_line_style, behavior, true);
        // What the occurrence shows: its own part and sons, else its
        // prototype's (or its external data's), through as many
        // prototypes as it takes; the first with a name or a location
        // lends it.
        let mut name = occurrence.base.base.base.entity_name.name.clone();
        let mut location = occurrence.location.clone();
        let mut part_owner = None;
        let mut sons_owner = None;
        let mut current = id;
        for step in 0.. {
            let o = self.occurrence(current)?;
            if self.unit.is_none() && o.product_information.unit_from_cad_file && is_unit(o.product_information.unit) {
                self.unit = Some(o.product_information.unit);
            }
            if step > 0 {
                let g = &o.base.graphics_content;
                let b = u32::from(g.behavior_bit_field);
                if b & REMOVED != 0 {
                    break;
                }
                let (structure, style) = (current.structure, g.biased_index_of_line_style);
                self.apply(&mut appearance, structure, style, b, true);
                let o = self.occurrence(current)?;
                if name.is_empty() {
                    name = o.base.base.base.entity_name.name.clone();
                }
                if location.is_none() {
                    location = o.location.clone();
                }
            }
            let o = self.occurrence(current)?;
            let refs = &o.references_product_occurrence;
            if part_owner.is_none() && refs.biased_index_part != 0 {
                part_owner = Some(current);
            }
            if sons_owner.is_none() && !refs.index_child_occurrence.is_empty() {
                sons_owner = Some(current);
            }
            if part_owner.is_some() && sons_owner.is_some() && location.is_some() && !name.is_empty() {
                break;
            }
            let next = if refs.biased_index_prototype != 0 {
                self.follow(current, refs.biased_index_prototype, &refs.prototype_in_same_file_structure)?
            } else if refs.biased_index_external_data != 0 {
                self.follow(current, refs.biased_index_external_data, &refs.external_data_in_same_file_structure)?
            } else {
                None
            };
            let Some(next) = next else { break };
            if step >= MAX_REFERENCE_CHAIN {
                return Err(Error::Invalid("the prototypes of a PRC product occurrence refer to each other without end".into()));
            }
            current = next;
        }
        let local = location.as_ref().map_or(IDENTITY, matrix_of);
        // An occurrence without a name, nor a prototype with one, is "node",
        // and its reference is then given twice.
        let reference = reference(self.file.structures[id.structure].id, PRC_TYPE_ASM_ProductOccurrence, occurrence.base.base.unique_id);
        let name = if name.is_empty() { join(UNNAMED_OCCURRENCE, &format!("{reference}{reference}")) } else { join(&name, &reference) };
        let node = self.add_node(Node { parent, local, name, mesh: None, materials: Vec::new(), visible: true });

        // The part's items, then its markups (a part's own notes and
        // dimensions show wherever it is used, named with the occurrence as
        // its items are: the landing gear's are all its part's), then the
        // occurrence's.
        if let Some(owner) = part_owner {
            let index = self.occurrence(owner)?.references_product_occurrence.biased_index_part as usize - 1;
            let parts = &self.file.structures[owner.structure].tree.parts;
            let part = parts.get(index).ok_or_else(|| Error::Invalid(format!("a PRC product occurrence refers to part {index} that is not there")))?;
            let g = &part.base.graphics_content;
            let b = u32::from(g.behavior_bit_field);
            if b & REMOVED == 0 {
                let mut of_part = appearance;
                self.apply(&mut of_part, owner.structure, g.biased_index_of_line_style, b, true);
                let items = part.representation_items.clone();
                for item in &items {
                    self.add_item(item, owner.structure, node, of_part, depth + 1, &reference)?;
                }
                self.add_markups(&part.markups.markups, owner.structure, node, &reference);
            }
        }
        self.add_markups(&occurrence.markups.markups, id.structure, node, &reference);
        // The sons: of several configurations the default one is shown;
        // the others, and views, are in the scene hidden.
        if let Some(sons) = sons_owner {
            let children = self.occurrence(sons)?.references_product_occurrence.index_child_occurrence.clone();
            let flags = |b: &Self, i: u32| b.occurrence(OccurrenceId { structure: sons.structure, index: i as usize }).map(|o| o.product_information.product_information_flags).unwrap_or(0);
            let mut chosen = None;
            let mut configurations = 0;
            for (i, &c) in children.iter().enumerate() {
                let f = flags(self, c);
                if f & FLAG_CONFIGURATION != 0 {
                    configurations += 1;
                    if chosen.is_none() || (f & FLAG_DEFAULT != 0 && flags(self, children[chosen.unwrap_or(0)]) & FLAG_DEFAULT == 0) {
                        chosen = Some(i);
                    }
                }
            }
            for (i, &c) in children.iter().enumerate() {
                let mut of_child = appearance;
                let f = flags(self, c);
                if f & FLAG_VIEW != 0 || (f & FLAG_CONFIGURATION != 0 && configurations > 1 && Some(i) != chosen) {
                    of_child.withheld = true;
                }
                self.add_occurrence(OccurrenceId { structure: sons.structure, index: c as usize }, Some(node), of_child, depth + 1)?;
            }
        }
        Ok(())
    }

    /// The markups of an occurrence or its part: each a hidden node with
    /// the name a view of the document gives it, which shows it (the notes
    /// of one view of a model are not those of another).
    fn add_markups(&mut self, markups: &[MkpMarkup], structure: usize, parent: usize, occurrence: &str) {
        let file: &'a File = self.file;
        let data = &file.structures[structure];
        for markup in markups {
            let g = &markup.base.graphics_content;
            if u32::from(g.behavior_bit_field) & REMOVED != 0 || markup.biased_index_tessellation == 0 {
                continue;
            }
            let Some(Some(Entity::TessMarkup(t))) = data.tessellation.tess.get(markup.biased_index_tessellation as usize - 1).map(|t| t.id.as_ref()) else {
                self.markups.missing_tessellation = true;
                continue;
            };
            let made = match super::markup::mesh(t, &data.globals.colors, MAX_MARKUP_INDICES) {
                Ok(m) => m,
                Err(e) => {
                    self.markups.failed.push(e.to_string());
                    continue;
                }
            };
            self.markups.not_shown |= made.not_shown;
            self.markups.missing_colors |= made.missing_colors;
            let Some(mesh) = made.mesh else { continue };
            self.scene.meshes.push(mesh);
            self.markups.drawn += 1;
            let name = join(&markup.base.base.base.entity_name.name, &format!("{}{occurrence}", reference(data.id, PRC_TYPE_MKP_Markup, markup.base.base.unique_id)));
            self.add_node(Node { parent: Some(parent), local: IDENTITY, name, mesh: Some(self.scene.meshes.len() - 1), materials: vec![0], visible: false });
        }
    }

    fn add_item(&mut self, item: &RiRepresentationItem, structure: usize, parent: usize, appearance: Appearance, depth: usize, occurrence: &str) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(Error::Limit("the PRC assembly is nested too deep".into()));
        }
        let kind = item.data_type;
        match &item.data {
            Some(Entity::RiBrepModel(m)) => {
                if m.item_content.biased_index_tessellation == 0 && m.exact_geometry {
                    return self.add_brep(m, structure, parent, appearance, kind, occurrence);
                }
                self.add_content(&m.item_content, None, structure, parent, appearance, depth, kind, occurrence)
            }
            Some(Entity::RiPolyBrepModel(m)) => self.add_content(&m.item_content, None, structure, parent, appearance, depth, kind, occurrence),
            Some(Entity::RiSet(s)) => self.add_content(&s.item_content, Some(&s.representation_items), structure, parent, appearance, depth, kind, occurrence),
            // Curves, wires, points, planes, coordinate systems: not drawn.
            _ => Ok(()),
        }
    }

    /// A solid with no tessellation, drawn from the exact geometry of its
    /// body; slot 0 is for the faces without a style of their own, a face's
    /// style is applied over the item's as a tessellation's is.
    fn add_brep(&mut self, solid: &RiBrepModel, structure: usize, parent: usize, mut appearance: Appearance, kind: u32, occurrence: &str) -> Result<()> {
        let content = &solid.item_content;
        let g = &content.base.graphics_content;
        let behavior = u32::from(g.behavior_bit_field);
        if behavior & REMOVED != 0 {
            return Ok(());
        }
        self.apply(&mut appearance, structure, g.biased_index_of_line_style, behavior, true);
        let local = self.placement(structure, content.biased_index_local_coordinate_system);
        let name = self.item_name(content, structure, kind, occurrence);
        let visible = appearance.shown && !appearance.withheld;
        let key = (structure, solid.index_topological_context, solid.index_body);
        if !self.brep_meshes.contains_key(&key) {
            let made = self.cut_body(structure, solid);
            self.brep_meshes.insert(key, made);
        }
        let Some((mesh, slots)) = self.brep_meshes[&key].clone() else {
            self.add_node(Node { parent: Some(parent), local, name, mesh: None, materials: Vec::new(), visible: false });
            return Ok(());
        };
        let mut materials = vec![self.material(&appearance, false)];
        for slot in &slots {
            let mut of_face = appearance;
            self.apply(&mut of_face, structure, slot.style, slot.behavior, false);
            materials.push(self.material(&of_face, false));
        }
        self.add_node(Node { parent: Some(parent), local, name, mesh: Some(mesh), materials, visible });
        Ok(())
    }

    /// The mesh of a solid's body and its slots' graphics; none when it has
    /// no triangles or cannot be read.
    fn cut_body(&mut self, structure: usize, solid: &RiBrepModel) -> Option<(usize, Vec<FaceGraphics>)> {
        let file: &'a File = self.file;
        let data = &file.structures[structure];
        let Some(geometry) = &data.exact_geometry else {
            let why = data.exact_geometry_failed.clone().unwrap_or_default();
            self.brep_notes.push(format!("the exact geometry could not be read: {why}"));
            return None;
        };
        // The indices count from 1 in real files (the landing gear: context
        // 1, body 1 of one and one), though issue #532 says zero-based.
        let (c, b) = ((solid.index_topological_context as usize).checked_sub(1)?, (solid.index_body as usize).checked_sub(1)?);
        let context = geometry.topo_contexts.get(c)?;
        let body = context.bodies.get(b)?;
        // An uncompressed body is first turned into the model a compressed
        // one reads into, against the numbers of its context.
        let converted;
        let brep = match &body.id {
            Some(Entity::TopoBrepDataCompress(brep)) => &**brep,
            Some(Entity::TopoBrepData(data)) => {
                let tables = self.brep_tables.entry((structure, c)).or_insert_with(|| super::brep::convert::index(context).ok());
                match tables.as_ref().map(|t| super::brep::convert::convert(data, t, context.tolerance)) {
                    Some(Ok(b)) => {
                        converted = b;
                        &converted
                    }
                    Some(Err(why)) => {
                        self.brep_notes.push(format!("a solid's exact geometry does not hold together: {why}"));
                        return None;
                    }
                    None => {
                        self.brep_notes.push("the topology of a solid's exact geometry could not be numbered".into());
                        return None;
                    }
                }
            }
            _ => return None,
        };
        // A context's scale takes the coordinates of its bodies to the
        // file's (1000 in most of Caly's corpus; an unusable 0 in a few).
        let scale = if context.has_scale && context.scale.is_finite() && context.scale > 0.0 { context.scale } else { 1.0 };
        // The colours of single faces are in the extra geometry.
        let graphics = super::brep::styles::of(data.extra_geometry.as_deref(), &geometry.topo_contexts, c, b);
        let cut = super::brep::tessellate::tessellate(brep, MAX_BREP_INDICES);
        self.brep_counts.0 += cut.counts.faces;
        self.brep_counts.1 += cut.counts.dropped + cut.counts.unsupported;
        let made = mesher::brep(&cut, graphics.as_deref(), scale);
        let mesh = made.mesh?;
        self.scene.meshes.push(mesh);
        Some((self.scene.meshes.len() - 1, made.slots))
    }

    /// An item is named with its occurrence's reference after its own.
    fn item_name(&self, content: &RepresentationItemContent, structure: usize, kind: u32, occurrence: &str) -> String {
        let own = reference(self.file.structures[structure].id, kind, content.base.base.unique_id);
        join(&content.base.base.base.entity_name.name, &format!("{own}{occurrence}"))
    }

    #[allow(clippy::too_many_arguments)]
    fn add_content(&mut self, content: &RepresentationItemContent, members: Option<&Vec<RiRepresentationItem>>, structure: usize, parent: usize, mut appearance: Appearance, depth: usize, kind: u32, occurrence: &str) -> Result<()> {
        let g = &content.base.graphics_content;
        let behavior = u32::from(g.behavior_bit_field);
        if behavior & REMOVED != 0 {
            return Ok(());
        }
        self.apply(&mut appearance, structure, g.biased_index_of_line_style, behavior, true);
        let local = self.placement(structure, content.biased_index_local_coordinate_system);
        let name = self.item_name(content, structure, kind, occurrence);
        if let Some(members) = members {
            let node = self.add_node(Node { parent: Some(parent), local, name, mesh: None, materials: Vec::new(), visible: true });
            for m in members {
                self.add_item(m, structure, node, appearance, depth + 1, occurrence)?;
            }
            return Ok(());
        }
        let visible = appearance.shown && !appearance.withheld;
        if content.biased_index_tessellation == 0 {
            // Exact geometry only: not shown yet.
            self.add_node(Node { parent: Some(parent), local, name, mesh: None, materials: Vec::new(), visible });
            return Ok(());
        }
        let index = content.biased_index_tessellation as usize - 1;
        let data = &self.file.structures[structure];
        let tess = data.tessellation.tess.get(index).ok_or_else(|| Error::Invalid(format!("an item of the PRC model refers to tessellation {index} that is not there")))?;
        let slots = match &tess.id {
            Some(Entity::Tess3d(t)) => mesher::plain_slots(t)?,
            Some(Entity::Tess3dCompressed(t)) => mesher::compressed_slots(t),
            _ => {
                self.add_node(Node { parent: Some(parent), local, name, mesh: None, materials: Vec::new(), visible });
                return Ok(());
            }
        };
        // A face with a style is a son of the item: its own material slot;
        // a face that says it is not shown is left out of the mesh.
        let faces_say = self.faces_say(structure, matches!(tess.id, Some(Entity::Tess3dCompressed(_))));
        let mut of_faces = Vec::with_capacity(slots.len());
        let mut hidden = vec![false; slots.len()];
        for (i, s) in slots.iter().enumerate() {
            let mut a = appearance;
            if s.style != 0 {
                self.apply(&mut a, structure, s.style, s.behavior, faces_say);
            }
            if !a.shown && appearance.shown {
                hidden[i] = true;
            }
            of_faces.push(a);
        }
        let hidden = if hidden.iter().any(|&h| h) { hidden } else { Vec::new() };
        let key = (structure, index, hidden.clone());
        if !self.meshes.contains_key(&key) {
            let made = match &tess.id {
                Some(Entity::Tess3d(t)) => mesher::plain(t, &hidden),
                Some(Entity::Tess3dCompressed(t)) => mesher::compressed(t, &hidden),
                _ => unreachable!("matched above"),
            };
            let entry = match made {
                Ok(m) => m.mesh.map(|mesh| {
                    self.scene.meshes.push(mesh);
                    (self.scene.meshes.len() - 1, m.slots, m.has_colors)
                }),
                Err(e) => {
                    self.undecoded.push(e.to_string());
                    None
                }
            };
            self.meshes.insert(key.clone(), entry);
        }
        let Some((mesh, _, has_colors)) = self.meshes[&key].clone() else {
            self.add_node(Node { parent: Some(parent), local, name, mesh: None, materials: Vec::new(), visible: false });
            return Ok(());
        };
        let mut materials = vec![self.material(&appearance, has_colors)];
        for a in &of_faces {
            materials.push(self.material(a, has_colors));
        }
        self.add_node(Node { parent: Some(parent), local, name, mesh: Some(mesh), materials, visible });
        Ok(())
    }

    /// The placement a coordinate system of a file structure gives (its
    /// index plus one; 0 for none).
    fn placement(&self, structure: usize, biased: u32) -> Mat4 {
        if biased == 0 {
            return IDENTITY;
        }
        match self.file.structures[structure].globals.ref_coords.get(biased as usize - 1).and_then(|s| s.transform.as_ref()) {
            Some(t) => matrix_of(t),
            None => IDENTITY,
        }
    }

    /// Whether the faces of a file structure's tessellations say if they
    /// are shown: some writers give every face a behaviour of 0.
    fn faces_say(&self, structure: usize, of_compressed: bool) -> bool {
        self.file.structures[structure].tessellation.tess.iter().any(|t| match &t.id {
            Some(Entity::Tess3d(p)) if !of_compressed => p.face_tessellation_data.iter().any(|f| !f.line_attributes.is_empty() && f.behavior & SHOW != 0),
            Some(Entity::Tess3dCompressed(c)) if of_compressed => c.line_attributes.iter().any(|&s| s != 0) && c.behaviors.iter().any(|&b| u32::from(b) & SHOW != 0),
            _ => false,
        })
    }

    /// Adds an entity's graphics to its fathers': a son's replaces a
    /// father's unless the father said it is inherited and the son does
    /// not insist; of several fathers that say so the oldest wins.
    fn apply(&self, a: &mut Appearance, structure: usize, style: u32, behavior: u32, show: bool) {
        if style != 0 {
            if self.has_color(structure, style) && (!a.color_forced || behavior & SON_HERIT_COLOR != 0) {
                a.color = Some((structure, style));
                a.color_forced = behavior & (FATHER_HERIT_COLOR | SON_HERIT_COLOR) == FATHER_HERIT_COLOR;
            }
            if self.has_transparency(structure, style) && (!a.transparency_forced || behavior & SON_HERIT_TRANSPARENCY != 0) {
                a.transparency = Some((structure, style));
                a.transparency_forced = behavior & (FATHER_HERIT_TRANSPARENCY | SON_HERIT_TRANSPARENCY) == FATHER_HERIT_TRANSPARENCY;
            }
        }
        if show && (!a.show_forced || behavior & SON_HERIT_SHOW != 0) {
            a.shown = behavior & SHOW != 0;
            a.show_forced = behavior & (FATHER_HERIT_SHOW | SON_HERIT_SHOW) == FATHER_HERIT_SHOW;
        }
    }

    /// A style gives a colour or a material (one naming neither says only
    /// how transparent it is); a style not there counts as one.
    fn has_color(&self, structure: usize, style: u32) -> bool {
        self.file.structures[structure].globals.styles.get(style as usize - 1).is_none_or(|s| s.biased_color_index != 0)
    }

    fn has_transparency(&self, structure: usize, style: u32) -> bool {
        self.file.structures[structure].globals.styles.get(style as usize - 1).is_some_and(|s| s.is_transparency)
    }

    fn material(&mut self, a: &Appearance, vertex_colors: bool) -> usize {
        if a.color.is_none() && a.transparency.is_none() && !vertex_colors {
            return 0;
        }
        let key = (a.color, a.transparency, vertex_colors);
        if let Some(&m) = self.materials.get(&key) {
            return m;
        }
        let mut m = Material { vertex_colors, ..Material::default() };
        if let Some((structure, style)) = a.color {
            self.fill_from_style(&mut m, structure, style);
        }
        if let Some((structure, style)) = a.transparency
            && let Some(s) = self.file.structures[structure].globals.styles.get(style as usize - 1)
        {
            // 0 transparent, 255 opaque.
            m.opacity *= f32::from(s.transparency as u8) / 255.0;
        }
        self.scene.materials.push(m);
        let index = self.scene.materials.len() - 1;
        self.materials.insert(key, index);
        index
    }

    fn fill_from_style(&self, m: &mut Material, structure: usize, style: u32) {
        let globals = &self.file.structures[structure].globals;
        let Some(s) = globals.styles.get(style as usize - 1) else { return };
        if !s.is_material {
            if let Some(c) = color(globals, s.biased_color_index) {
                m.ambient = c;
                m.diffuse = c;
            }
            return;
        }
        if s.biased_color_index == 0 {
            return;
        }
        // Materials are one array of two kinds (issue #818): a material,
        // or a texture applied on one (its material taken; the texture not yet).
        match globals.materials.get(s.biased_color_index as usize - 1).and_then(|x| x.id.as_ref()) {
            Some(Entity::GraphMaterial(g)) => fill_from_material(m, globals, g),
            Some(Entity::GraphTextureApplication(app)) => {
                let generic = app.biased_material_generic_index as usize;
                if generic != 0
                    && let Some(Entity::GraphMaterial(g)) = globals.materials.get(generic - 1).and_then(|x| x.id.as_ref())
                {
                    fill_from_material(m, globals, g);
                }
            }
            _ => {}
        }
    }
}

fn fill_from_material(m: &mut Material, globals: &super::generated::FileStructureInternalGlobalData, g: &GraphMaterial) {
    if let Some(c) = color(globals, g.biased_ambient_index) {
        m.ambient = c;
    }
    if let Some(c) = color(globals, g.biased_diffuse_index) {
        m.diffuse = c;
    }
    m.emissive = color(globals, g.biased_emissive_index).unwrap_or([0.0; 3]);
    if let Some(c) = color(globals, g.biased_specular_index) {
        m.specular = c;
    }
    // Shininess as OpenGL has it, to 128; files also give 0 to 1.
    if g.shininess.is_finite() && g.shininess >= 0.0 {
        m.reflectivity = (if g.shininess > 1.0 { g.shininess / 128.0 } else { g.shininess }).min(1.0) as f32;
    }
    // Four alphas of 0 are alphas not given.
    let given = g.ambient_alpha != 0.0 || g.diffuse_alpha != 0.0 || g.emissive_alpha != 0.0 || g.specular_alpha != 0.0;
    if given && g.diffuse_alpha.is_finite() {
        m.opacity = g.diffuse_alpha.clamp(0.0, 1.0) as f32;
    }
}

/// A colour by its index as the file gives it: plus one, and counted in
/// the three numbers of each colour (issue #816): colour n is 3n + 1.
fn color(globals: &super::generated::FileStructureInternalGlobalData, biased: u32) -> Option<[f32; 3]> {
    if biased == 0 {
        return None;
    }
    let c = globals.colors.get((biased as usize - 1) / 3)?;
    let channel = |v: f64| if v.is_finite() { v.clamp(0.0, 1.0) as f32 } else { 0.0 };
    Some([channel(c.red), channel(c.green), channel(c.blue)])
}

/// The matrix of a location or coordinate system: a cartesian
/// transformation (axes, translation, scale as its behaviour bits say) or
/// a general one (16 coefficients column by column); the identity when
/// its numbers are not finite.
pub fn matrix_of(t: &Entity) -> Mat4 {
    let m = match t {
        Entity::MiscCartesianTransformation(c) => cartesian(&c.transform),
        Entity::MiscGeneralTransformation(g) if g.general_transform.len() >= 16 => {
            let mut m = [0.0f32; 16];
            for (i, v) in g.general_transform.iter().take(16).enumerate() {
                m[i] = *v as f32;
            }
            m
        }
        Entity::RiCoordinateSystem(s) => return s.transform.as_ref().map_or(IDENTITY, matrix_of),
        _ => IDENTITY,
    };
    if m.iter().all(|v| v.is_finite()) { m } else { IDENTITY }
}

fn cartesian(t: &Transformation3D) -> Mat4 {
    const TRANSLATE: u8 = 0x01;
    const ROTATE: u8 = 0x02;
    const MIRROR: u8 = 0x04;
    const SCALE: u8 = 0x08;
    const NON_UNIFORM_SCALE: u8 = 0x10;
    const NON_ORTHO: u8 = 0x20;
    let behavior = t.behavior as u8;
    let v = |v: &super::generated::Vector3D| [v.x as f32, v.y as f32, v.z as f32];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let (mut x, mut y, mut z) = ([1.0f32, 0.0, 0.0], [0.0f32, 1.0, 0.0], [0.0f32, 0.0, 1.0]);
    if behavior & NON_ORTHO != 0 && t.non_ortho_matrix.len() >= 3 {
        x = v(&t.non_ortho_matrix[0]);
        y = v(&t.non_ortho_matrix[1]);
        z = v(&t.non_ortho_matrix[2]);
    } else if behavior & ROTATE != 0 && t.rotation.len() >= 2 {
        x = v(&t.rotation[0]);
        y = v(&t.rotation[1]);
        z = if behavior & MIRROR != 0 { cross(y, x) } else { cross(x, y) };
    } else if behavior & MIRROR != 0 {
        z = [0.0, 0.0, -1.0];
    }
    let scale = |a: [f32; 3], s: f32| [a[0] * s, a[1] * s, a[2] * s];
    if behavior & NON_UNIFORM_SCALE != 0 {
        x = scale(x, t.non_uniform_scale.x as f32);
        y = scale(y, t.non_uniform_scale.y as f32);
        z = scale(z, t.non_uniform_scale.z as f32);
    } else if behavior & SCALE != 0 {
        let s = t.scale as f32;
        x = scale(x, s);
        y = scale(y, s);
        z = scale(z, s);
    }
    let o = if behavior & TRANSLATE != 0 { v(&t.translation) } else { [0.0; 3] };
    [x[0], x[1], x[2], 0.0, y[0], y[1], y[2], 0.0, z[0], z[1], z[2], 0.0, o[0], o[1], o[2], 1.0]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reference_is_written_as_the_format_writes_integers() {
        // Six zero integers: six clear bits.
        assert_eq!(reference([0; 4], 0, 0), "00");
        // Four clear bits, a set bit and the byte 1, a clear bit; then 0.
        assert_eq!(reference([0; 4], 1, 0), "0808");
        // Five zeros, then 0x1234: 0x34 first, then 0x12.
        let bits: String = reference([0; 4], 0, 0x1234).chars().map(|c| format!("{:04b}", c.to_digit(16).unwrap())).collect();
        assert_eq!(bits, concat!("00000", "1", "00110100", "1", "00010010", "0"));
    }
}

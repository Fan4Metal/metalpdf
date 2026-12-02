//! PRC (ISO 14739-1), the 3D format of CAD exports in PDF documents: a
//! port to Rust of the PRC reader of Caly.Rendering.Scene3D (C#, MIT),
//! whose bit-level decoders, double table and format schema come from
//! prc-rs (MIT); see THIRD_PARTY_LICENSES.md. `generated.rs` is written by
//! `tools/prc_generate.py` from `schema/`.

pub mod bits;
pub mod brep;
pub mod compressed;
pub mod container;
pub mod context;
mod double_table;
pub mod face_layout;
pub mod generated;
pub mod manual;
pub mod markup;
pub mod mesher;
pub mod scene;
pub mod schema;
pub mod stroke_font;
pub mod types;

use container::{Container, Section};
use context::{Context, Limits};
use generated::{AsmFileStructureTessellation, AsmFileStructureTree, AsmModelFile, ExtraGeometry, FileStructureExactGeometry, FileStructureInternalGlobalData};

pub type Vec3 = [f64; 3];

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The data ends inside a value.
    Truncated(String),
    /// A value the format does not allow.
    Invalid(String),
    /// More than the reader allows itself (memory, names).
    Limit(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Truncated(m) | Error::Invalid(m) | Error::Limit(m) => f.write_str(m),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// What is kept of one file structure (a part, a subassembly or the
/// assembly as one file gave it to the writer); its indices are its own.
#[derive(Debug)]
pub struct FileStructure {
    pub id: [u32; 4],
    /// The files embedded in its header: its textures' pictures.
    pub files: Vec<Vec<u8>>,
    pub globals: FileStructureInternalGlobalData,
    pub tree: AsmFileStructureTree,
    pub tessellation: AsmFileStructureTessellation,
    /// The exact geometry, read when a part has a solid with no
    /// tessellation (`Geometry::WhenNeeded`).
    pub exact_geometry: Option<FileStructureExactGeometry>,
    /// Why it could not be read to its end: the bodies of a section follow
    /// one another with no lengths, so one that does not read leaves the
    /// rest out of reach.
    pub exact_geometry_failed: Option<String>,
    /// The graphics of the faces of the bodies, per topological context;
    /// none when the section is absent or could not be read (the model is
    /// then drawn without them).
    pub extra_geometry: Option<Vec<ExtraGeometry>>,
}

/// When the exact geometry is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Geometry {
    WhenNeeded,
    /// Always, a failure being an error (the tests).
    Always,
}

#[derive(Debug)]
pub struct File {
    pub structures: Vec<FileStructure>,
    pub model: AsmModelFile,
    /// Per section read: its name, its bits and the bits read (a section
    /// read right ends in its last byte).
    pub sections: Vec<(&'static str, u64, u64)>,
}

/// Reads what leads to what is displayed: per file structure the globals
/// (after the file's schemas), the tree and the tessellation; then the
/// model file.
pub fn read(data: &[u8]) -> Result<File> {
    read_with(data, Geometry::WhenNeeded)
}

pub fn read_with(data: &[u8], geometry: Geometry) -> Result<File> {
    let limits = Limits::default();
    let mut container = Container::open(data, limits.max_inflated)?;
    // The version that decides which fields entities have is the file's.
    let mut ctx = Context::new(container.authoring_version, container.structures.len(), limits);
    let mut sections = Vec::new();
    let mut structures = Vec::with_capacity(container.structures.len());
    for i in 0..container.structures.len() {
        let buf = container.section(i, Section::Globals)?;
        let mut r = bits::BitReader::new(&buf);
        ctx.begin_section();
        read_schemas(&mut r, &mut ctx)?;
        let globals = generated::read_asm_file_structure_globals(&mut r, &mut ctx)?;
        sections.push(("Global", r.bit_len(), r.position()));
        container.release(i, Section::Globals);

        let buf = container.section(i, Section::Tree)?;
        let mut r = bits::BitReader::new(&buf);
        ctx.begin_section();
        let tree = generated::read_asm_file_structure_tree(&mut r, &mut ctx)?;
        sections.push(("Tree", r.bit_len(), r.position()));
        container.release(i, Section::Tree);

        let buf = container.section(i, Section::Tessellation)?;
        let mut r = bits::BitReader::new(&buf);
        ctx.begin_section();
        let tessellation = generated::read_asm_file_structure_tessellation(&mut r, &mut ctx)?;
        sections.push(("Tessellation", r.bit_len(), r.position()));
        container.release(i, Section::Tessellation);

        let mut exact_geometry = None;
        let mut exact_geometry_failed = None;
        let mut extra_geometry = None;
        if geometry == Geometry::Always || parts_need_exact_geometry(&tree.parts) {
            let buf = container.section(i, Section::ExactGeometry)?;
            let mut r = bits::BitReader::new(&buf);
            ctx.begin_section();
            match generated::read_asm_file_structure_geometry(&mut r, &mut ctx) {
                Ok(g) => {
                    sections.push(("Geometry", r.bit_len(), r.position()));
                    exact_geometry = Some(g.exact_geometry);
                }
                Err(e @ Error::Limit(_)) => return Err(e),
                Err(e) if geometry == Geometry::Always => return Err(e),
                Err(e) => exact_geometry_failed = Some(e.to_string()),
            }
            container.release(i, Section::ExactGeometry);
            if exact_geometry.is_some() && container.has_section(i, Section::ExtraGeometry) {
                let buf = container.section(i, Section::ExtraGeometry)?;
                let mut r = bits::BitReader::new(&buf);
                ctx.begin_section();
                match generated::read_asm_file_structure_extra_geometry(&mut r, &mut ctx) {
                    Ok(x) => {
                        sections.push(("ExtraGeometry", r.bit_len(), r.position()));
                        extra_geometry = Some(x.extra_geom);
                    }
                    Err(e @ Error::Limit(_)) => return Err(e),
                    Err(e) if geometry == Geometry::Always => return Err(e),
                    // Only the colours of faces are lost.
                    Err(_) => {}
                }
                container.release(i, Section::ExtraGeometry);
            }
        }

        let info = &container.structures[i];
        structures.push(FileStructure {
            id: info.id,
            files: info.files.iter().map(|f| container.file(f).to_vec()).collect(),
            globals: globals.global_data,
            tree,
            tessellation,
            exact_geometry,
            exact_geometry_failed,
            extra_geometry,
        });
    }
    let buf = container.model_file()?;
    let mut r = bits::BitReader::new(&buf);
    ctx.begin_section();
    read_schemas(&mut r, &mut ctx)?;
    let model = generated::read_asm_model_file(&mut r, &mut ctx)?;
    sections.push(("ModelFile", r.bit_len(), r.position()));
    Ok(File { structures, model, sections })
}

/// Whether a part has a solid that is drawn from its exact geometry: one
/// that has some and no tessellation. A solid that has a tessellation is
/// drawn from that, whatever else it has (the writer's mesh is what the
/// document's own picture shows).
fn parts_need_exact_geometry(parts: &[generated::AsmPartDefinition]) -> bool {
    parts.iter().any(|p| needs_exact_geometry(&p.representation_items))
}

fn needs_exact_geometry(items: &[generated::RiRepresentationItem]) -> bool {
    items.iter().any(|item| match &item.data {
        Some(generated::Entity::RiBrepModel(m)) => m.exact_geometry && m.item_content.biased_index_tessellation == 0,
        Some(generated::Entity::RiSet(s)) => needs_exact_geometry(&s.representation_items),
        _ => false,
    })
}

/// The scene of a PRC stream.
pub fn scene_of(data: &[u8]) -> Result<crate::scene3d::Scene> {
    scene::build(&read(data)?)
}

/// The schemas at the head of a globals section or of the model file.
fn read_schemas(r: &mut bits::BitReader, ctx: &mut Context) -> Result<()> {
    ctx.schema = schema::Schema::default();
    let s = generated::read_schema(r, ctx)?;
    let mut evaluator = schema::Schema::default();
    for d in s.schemas {
        evaluator.add(d.entity_type, d.schema_tokens);
    }
    ctx.schema = evaluator;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::container::{Container, Section};

    fn sample() -> Option<Vec<u8>> {
        pdf_sample("Деталь8.pdf")
    }

    /// The first artwork of a PDF in `local/`, when present.
    fn pdf_sample(name: &str) -> Option<Vec<u8>> {
        let pdf = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local").join(name);
        if !pdf.exists() {
            return None;
        }
        let art = crate::pdf3d::find(&pdf).unwrap().remove(0);
        Some(crate::pdf3d::extract(&pdf, &art).unwrap())
    }

    /// Tetra4D's landing gear (CATIA V5): a part with exact geometry only.
    fn landing_gear() -> Option<Vec<u8>> {
        pdf_sample("3dpdf-Aero-LandingGear-V03042024.pdf")
    }

    /// The user's SOLIDWORKS part, when present in `local/`.
    #[test]
    #[ignore]
    fn the_sample_part_opens() {
        let Some(data) = sample() else { return };
        let mut c = Container::open(&data, 1 << 30).unwrap();
        assert_eq!(c.version_for_read, 7094);
        assert_eq!(c.structures.len(), 1);
        assert_eq!(c.section(0, Section::Globals).unwrap().len(), 129);
        assert_eq!(c.section(0, Section::Tree).unwrap().len(), 153);
        assert_eq!(c.section(0, Section::Tessellation).unwrap().len(), 5130);
        assert_eq!(c.section(0, Section::ExactGeometry).unwrap().len(), 848);
        assert_eq!(c.model_file().unwrap().len(), 115);
    }

    /// The sample's scene: one part, its 830 triangles, 150 × 150 × 100 mm.
    #[test]
    #[ignore]
    fn the_sample_part_becomes_a_scene() {
        let Some(data) = sample() else { return };
        let scene = super::scene_of(&data).unwrap();
        eprintln!("nodes {:?}", scene.nodes.iter().map(|n| (&n.name, n.mesh, &n.materials, n.visible)).collect::<Vec<_>>());
        eprintln!("materials {:?}", scene.materials);
        eprintln!("unit {} m, notes {:?}", scene.unit_metres, scene.notes);
        assert_eq!(scene.meshes.len(), 1);
        assert_eq!(scene.triangle_count(), 830);
        let (lo, hi) = scene.bounds().unwrap();
        let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
        eprintln!("box {lo:?} .. {hi:?}");
        assert!((size[0] - 150.0).abs() < 0.1 && (size[1] - 150.0).abs() < 0.5 && (size[2] - 100.0).abs() < 0.1, "{size:?}");
        let mesh = &scene.meshes[0];
        assert!(mesh.normals.iter().all(|n| ((n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() - 1.0).abs() < 1e-3));
    }

    /// The landing gear's markups (notes, dimensions, tolerances): hidden
    /// until a view names them, every node its views name found in the
    /// scene by the identifier PDF viewers give it, but the viewer's own
    /// folders and the PRC's views.
    #[test]
    #[ignore]
    fn the_views_show_the_markups_they_name() {
        let pdf = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3dpdf-Aero-LandingGear-V03042024.pdf");
        if !pdf.exists() {
            return;
        }
        let art = crate::pdf3d::find(&pdf).unwrap().remove(0);
        let data = crate::pdf3d::extract(&pdf, &art).unwrap();
        let started = std::time::Instant::now();
        let scene = super::scene_of(&data).unwrap();
        let markups: Vec<usize> = (0..scene.nodes.len()).filter(|&i| scene.nodes[i].mesh.is_some_and(|m| scene.meshes[m].overlay)).collect();
        eprintln!("{} nodes, {} markups in {:?}, notes {:?}", scene.nodes.len(), markups.len(), started.elapsed(), scene.notes);
        assert!(markups.len() > 200, "{}", markups.len());
        assert!(markups.iter().all(|&i| !scene.nodes[i].visible));
        let names: std::collections::HashSet<&str> = scene.nodes.iter().map(|n| n.name.as_str()).collect();
        for view in art.views.iter().chain(&art.initial) {
            let mut look = scene.own_look();
            crate::view3d::apply_nodes(&scene, &mut look, view);
            let shown: Vec<&str> = markups.iter().filter(|&&i| look.visible[i]).map(|&i| scene.nodes[i].name.rsplit_once('.').map_or("", |n| n.0)).collect();
            let missing: Vec<&str> = view.nodes.iter().map(|n| n.name.as_str()).filter(|n| !names.contains(n) && !n.starts_with("__") && !n.contains(".3D PMI.") && !n.contains(".PRODUCT VIEWS.")).collect();
            eprintln!("{:?}: {} nodes named, {} markups shown {:?}; not in the scene {missing:?}", view.name, view.nodes.len(), shown.len(), &shown[..shown.len().min(6)]);
            // The markups are about the model, not beside it.
            let (lo, hi) = scene.bounds().unwrap();
            let (mlo, mhi) = scene.bounds_with(&look.visible).unwrap();
            let size = (0..3).map(|k| hi[k] - lo[k]).fold(0.0f32, f32::max);
            assert!((0..3).all(|k| mlo[k] > lo[k] - size && mhi[k] < hi[k] + size), "{:?}: {mlo:?} .. {mhi:?} against {lo:?} .. {hi:?}", view.name);
        }
        let notes = art.views.iter().find(|v| v.name == "STARTING VIEW NOTES").unwrap();
        let mut look = scene.own_look();
        crate::view3d::apply_nodes(&scene, &mut look, notes);
        assert!(markups.iter().any(|&i| look.visible[i] && scene.nodes[i].name.starts_with("Text.12.")));
    }

    /// The landing gear's section views: each plane cuts parts of the
    /// views' model, and each view's camera is on the side its normal
    /// points to, the side cut away.
    #[test]
    #[ignore]
    fn the_section_views_cut_the_gear() {
        let pdf = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3dpdf-Aero-LandingGear-V03042024.pdf");
        if !pdf.exists() {
            return;
        }
        let art = crate::pdf3d::find(&pdf).unwrap().remove(0);
        let data = crate::pdf3d::extract(&pdf, &art).unwrap();
        let scene = super::scene_of(&data).unwrap();
        let mut sections = 0;
        for view in &art.views {
            let Some(s) = view.sections.first() else { continue };
            sections += 1;
            let mut look = scene.own_look();
            crate::view3d::apply_nodes(&scene, &mut look, view);
            let started = std::time::Instant::now();
            let section = crate::view3d::Section::of(s, &scene, &look.visible);
            let c2w = view.c2w.unwrap();
            let eye = [c2w[9], c2w[10], c2w[11]].map(f64::from);
            let side: f64 = (0..3).map(|k| section.normal[k] * (eye[k] - section.point[k])).sum();
            eprintln!("{:?}: normal {:?}, {} parts cut, {} segments in {:?}, eye {side:.0} from the plane", view.name, section.normal, section.cut.len(), section.lines.len() / 2, started.elapsed());
            assert!(!section.cut.is_empty() && side > 0.0, "{:?}", view.name);
            assert!(section.caps && section.intersection == Some([1.0, 0.0, 0.0]) && section.plane.is_none());
        }
        assert_eq!(sections, 6);
    }

    /// The compressed bodies of the samples cut into triangles: how many
    /// faces each gives, how many are dropped.
    #[test]
    #[ignore]
    fn the_bodies_are_cut() {
        let epix = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d/media9/media9/doc/files/epix.prc");
        for (label, data) in [("LandingGear", landing_gear()), ("epix", std::fs::read(epix).ok())] {
            let Some(data) = data else { continue };
            let file = super::read_with(&data, super::Geometry::Always).unwrap();
            let (mut faces, mut dropped, mut unsupported, mut triangles) = (0, 0, 0, 0);
            let started = std::time::Instant::now();
            let (mut uncompressed, mut converted) = (0, 0);
            for s in &file.structures {
                for context in s.exact_geometry.iter().flat_map(|g| &g.topo_contexts) {
                    let tables = super::brep::convert::index(context).unwrap();
                    for b in &context.bodies {
                        let body = match &b.id {
                            Some(super::generated::Entity::TopoBrepDataCompress(body)) => Some((**body).clone()),
                            Some(super::generated::Entity::TopoBrepData(data)) => {
                                uncompressed += 1;
                                let made = super::brep::convert::convert(data, &tables, context.tolerance);
                                if let Err(e) = &made {
                                    eprintln!("{label}: an uncompressed body: {e}");
                                }
                                converted += usize::from(made.is_ok());
                                made.ok()
                            }
                            _ => None,
                        };
                        if let Some(body) = body {
                            let m = super::brep::tessellate::tessellate(&body, usize::MAX);
                            faces += m.counts.faces;
                            dropped += m.counts.dropped;
                            unsupported += m.counts.unsupported;
                            triangles += m.counts.triangles;
                            assert!(m.normals.chunks(3).all(|n| ((n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() - 1.0).abs() < 1e-6));
                            if body.coedge_reversed.is_some() {
                                let kinds: Vec<String> = body.faces.iter().map(|f| format!("{:?}", f.kind)).collect();
                                let (lo, hi) = m.points.chunks(3).fold(([f64::MAX; 3], [f64::MIN; 3]), |(lo, hi), p| ([lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])], [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])]));
                                eprintln!("{label}:   uncompressed: faces {kinds:?}, {} loops, {} curves, {} triangles, box {lo:.2?} .. {hi:.2?}", body.loops.len(), body.curves.len(), m.counts.triangles);
                            }
                        }
                    }
                }
            }
            eprintln!("{label}: {faces} faces, {dropped} dropped, {unsupported} unsupported, {triangles} triangles in {:?}; {converted} of {uncompressed} uncompressed bodies converted", started.elapsed());
            assert_eq!(converted, uncompressed, "{label}");
            if label == "epix" {
                assert_eq!((faces, dropped, unsupported), (375, 0, 0), "epix: its 360 compressed faces and its 15 uncompressed ones");
            }
            assert!(triangles > 0, "{label}");
        }
    }

    /// Every section of the samples read to its last byte, the exact
    /// geometry included: the user's SOLIDWORKS part (HOOPS Publish),
    /// media9's `epix.prc` (Asymptote) and Tetra4D's landing gear.
    #[test]
    #[ignore]
    fn the_samples_read_to_the_end() {
        let epix = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d/media9/media9/doc/files/epix.prc");
        let samples = [("Деталь8", sample()), ("epix", std::fs::read(epix).ok()), ("LandingGear", landing_gear())];
        for (label, data) in samples {
            let Some(data) = data else { continue };
            let file = super::read_with(&data, super::Geometry::Always).unwrap_or_else(|e| panic!("{label}: {e}"));
            for s in &file.structures {
                if let Some(g) = &s.exact_geometry {
                    for (c, context) in g.topo_contexts.iter().enumerate() {
                        let kinds: Vec<String> = context.bodies.iter().map(|b| super::types::name_of(b.id_type)).collect();
                        eprintln!("{label}: context {c}, tolerance {}, bodies {kinds:?}", context.tolerance);
                        for b in &context.bodies {
                            if let Some(super::generated::Entity::TopoBrepDataCompress(body)) = &b.id {
                                let mut kinds = std::collections::BTreeMap::new();
                                for f in &body.faces {
                                    *kinds.entry(format!("{:?}", f.kind)).or_insert(0) += 1;
                                }
                                eprintln!("{label}:   compressed: {} faces {kinds:?}, {} vertices, {} curves, {} loops, {} NURBS", body.faces.len(), body.vertices.len(), body.curves.len(), body.loops.len(), body.nurbs.len());
                            }
                        }
                    }
                }
            }
            for (name, total, read) in &file.sections {
                eprintln!("{label} {name}: {read} of {total} bits");
                assert!(total - read < 8, "{label} {name}: {read} of {total} bits read");
            }
            for s in &file.structures {
                let kinds: Vec<u32> = s.tessellation.tess.iter().map(|t| t.id_type).collect();
                eprintln!("{label}: {} parts, tessellations {kinds:?}", s.tree.parts.len());
                // Every compressed tessellation decodes, its arrays used up exactly.
                for t in &s.tessellation.tess {
                    if let Some(super::generated::Entity::Tess3dCompressed(c)) = &t.id {
                        let g = super::compressed::decode(c).unwrap_or_else(|e| panic!("{label}: {e}"));
                        let (min, max) = g.points.iter().fold(([f64::MAX; 3], [f64::MIN; 3]), |(lo, hi), p| {
                            ([lo[0].min(p[0]), lo[1].min(p[1]), lo[2].min(p[2])], [hi[0].max(p[0]), hi[1].max(p[1]), hi[2].max(p[2])])
                        });
                        eprintln!(
                            "{label}: {} points, {} triangles, {} normals, {} made frames, box {min:?} .. {max:?}, origin {:?}",
                            g.points.len(),
                            g.corners.len() / 3,
                            g.normals.len(),
                            g.made_frames,
                            c.origin
                        );
                    }
                }
            }
        }
    }
}

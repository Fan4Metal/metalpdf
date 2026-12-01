//! PRC (ISO 14739-1), the 3D format of CAD exports in PDF documents: a
//! port to Rust of the PRC reader of Caly.Rendering.Scene3D (C#, MIT),
//! whose bit-level decoders, double table and format schema come from
//! prc-rs (MIT); see THIRD_PARTY_LICENSES.md. `generated.rs` is written by
//! `tools/prc_generate.py` from `schema/`.

pub mod bits;
pub mod compressed;
pub mod container;
pub mod context;
mod double_table;
pub mod face_layout;
pub mod generated;
pub mod manual;
pub mod mesher;
pub mod scene;
pub mod schema;
pub mod types;

use container::{Container, Section};
use context::{Context, Limits};
use generated::{AsmFileStructureTessellation, AsmFileStructureTree, AsmModelFile, FileStructureInternalGlobalData};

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

        let info = &container.structures[i];
        structures.push(FileStructure {
            id: info.id,
            files: info.files.iter().map(|f| container.file(f).to_vec()).collect(),
            globals: globals.global_data,
            tree,
            tessellation,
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
        let pdf = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/Деталь8.pdf");
        if !pdf.exists() {
            return None;
        }
        let art = crate::pdf3d::find(&pdf).unwrap().remove(0);
        Some(crate::pdf3d::extract(&pdf, &art).unwrap())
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

    /// Every section of the samples read to its last byte: the user's
    /// SOLIDWORKS part (HOOPS Publish) and media9's `epix.prc` (Asymptote).
    #[test]
    #[ignore]
    fn the_samples_read_to_the_end() {
        let epix = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/3d/media9/media9/doc/files/epix.prc");
        let samples = [("Деталь8", sample()), ("epix", std::fs::read(epix).ok())];
        for (label, data) in samples {
            let Some(data) = data else { continue };
            let file = super::read(&data).unwrap_or_else(|e| panic!("{label}: {e}"));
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

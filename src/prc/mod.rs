//! PRC (ISO 14739-1), the 3D format of CAD exports in PDF documents: a
//! port to Rust of the PRC reader of Caly.Rendering.Scene3D (C#, MIT),
//! whose bit-level decoders, double table and format schema come from
//! prc-rs (MIT); see THIRD_PARTY_LICENSES.md.

pub mod bits;
pub mod container;
mod double_table;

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

#[cfg(test)]
mod tests {
    use super::container::{Container, Section};

    /// The user's SOLIDWORKS part, when present in `local/`.
    #[test]
    #[ignore]
    fn the_sample_part_opens() {
        let pdf = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("local/Деталь8.pdf");
        if !pdf.exists() {
            return;
        }
        let art = crate::pdf3d::find(&pdf).unwrap().remove(0);
        let data = crate::pdf3d::extract(&pdf, &art).unwrap();
        let mut c = Container::open(&data, 1 << 30).unwrap();
        assert_eq!(c.version_for_read, 7094);
        assert_eq!(c.structures.len(), 1);
        assert_eq!(c.section(0, Section::Globals).unwrap().len(), 129);
        assert_eq!(c.section(0, Section::Tree).unwrap().len(), 153);
        assert_eq!(c.section(0, Section::Tessellation).unwrap().len(), 5130);
        assert_eq!(c.section(0, Section::ExactGeometry).unwrap().len(), 848);
        assert_eq!(c.model_file().unwrap().len(), 115);
    }
}

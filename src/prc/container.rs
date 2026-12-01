//! The outer layout of a PRC file: an uncompressed header naming file
//! structures, each with an uncompressed header of its own and zlib
//! sections at offsets the header gives, and a compressed "model file"
//! tying them together. Sections are inflated when first asked for, every
//! byte counted against a budget. After Caly.Rendering.Scene3D's
//! `PrcContainer` (MIT).

use std::io::Read;

use super::{Error, Result};

/// The sections of a file structure that are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// Colours, materials, pictures, styles, coordinate systems; after
    /// the embedded schemas.
    Globals = 0,
    /// Product occurrences, part definitions, representation items.
    Tree = 1,
    Tessellation = 2,
    /// Topological contexts and their bodies.
    ExactGeometry = 3,
    /// A summary of each topological context with its faces' graphics.
    ExtraGeometry = 4,
}

const SECTIONS: usize = 5;

/// What the uncompressed header of a file structure says.
#[derive(Clone, Debug)]
pub struct StructureInfo {
    pub id: [u32; 4],
    pub version_for_read: u32,
    pub authoring_version: u32,
    /// The files embedded in the structure's header (pictures): ranges of
    /// the payload.
    pub files: Vec<std::ops::Range<usize>>,
}

pub struct Container<'a> {
    payload: &'a [u8],
    pub version_for_read: u32,
    pub authoring_version: u32,
    pub structures: Vec<StructureInfo>,
    ranges: Vec<(usize, usize)>,
    inflated: Vec<Option<std::rc::Rc<Vec<u8>>>>,
    model_range: (usize, usize),
    model: Option<std::rc::Rc<Vec<u8>>>,
    inflated_total: u64,
    max_inflated: u64,
}

pub fn is_prc(data: &[u8]) -> bool {
    data.starts_with(b"PRC")
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn left(&self) -> usize {
        self.data.len() - self.pos
    }

    fn magic(&mut self) -> Result<()> {
        if self.left() < 3 {
            return Err(Error::Truncated("the PRC data ends inside a header".into()));
        }
        if !is_prc(&self.data[self.pos..]) {
            return Err(Error::Invalid("the data does not start with the PRC signature".into()));
        }
        self.pos += 3;
        Ok(())
    }

    fn u32(&mut self) -> Result<u32> {
        let Some(b) = self.data.get(self.pos..self.pos + 4) else { return Err(Error::Truncated("the PRC data ends inside a header".into())) };
        self.pos += 4;
        Ok(u32::from_le_bytes(b.try_into().expect("four bytes")))
    }

    fn skip(&mut self, n: usize) -> Result<()> {
        if self.left() < n {
            return Err(Error::Truncated("the PRC data ends inside a header".into()));
        }
        self.pos += n;
        Ok(())
    }
}

impl<'a> Container<'a> {
    /// Reads the headers; nothing is inflated yet.
    pub fn open(payload: &'a [u8], max_inflated: u64) -> Result<Container<'a>> {
        let data = payload;
        let mut c = Cursor { data, pos: 0 };
        c.magic()?;
        let version_for_read = c.u32()?;
        let authoring_version = c.u32()?;
        c.skip(32)?;
        let count = c.u32()? as usize;
        if count.saturating_mul(48) > c.left() {
            return Err(Error::Truncated("the PRC header names more file structures than the file could hold".into()));
        }
        let mut structures = Vec::with_capacity(count);
        let mut ranges = vec![(0usize, 0usize); count * SECTIONS];
        let mut headers = Vec::with_capacity(count);
        for i in 0..count {
            let id = [c.u32()?, c.u32()?, c.u32()?, c.u32()?];
            c.u32()?; // reserved
            if c.u32()? != 6 {
                return Err(Error::Invalid("a PRC file structure does not have six sections".into()));
            }
            let header = c.u32()? as usize;
            let globals = c.u32()? as usize;
            let tree = c.u32()? as usize;
            let tessellation = c.u32()? as usize;
            let geometry = c.u32()? as usize;
            let extra = c.u32()? as usize;
            if !(header <= globals && globals < tree && tree < tessellation && tessellation < geometry && geometry <= extra && extra <= data.len()) {
                return Err(Error::Invalid(format!("the section offsets of PRC file structure {i} are out of order or outside the file")));
            }
            ranges[i * SECTIONS] = (globals, tree);
            ranges[i * SECTIONS + 1] = (tree, tessellation);
            ranges[i * SECTIONS + 2] = (tessellation, geometry);
            ranges[i * SECTIONS + 3] = (geometry, extra);
            ranges[i * SECTIONS + 4] = (extra, extra);
            headers.push(header);
            structures.push(structure_header(data, header, globals, id, i)?);
        }
        let model_start = c.u32()? as usize;
        let model_end = c.u32()? as usize;
        if !(model_start < model_end && model_end <= data.len()) {
            return Err(Error::Invalid("the model file of the PRC file lies outside the file".into()));
        }
        // The header gives where the extra geometry starts, not where it
        // ends: at the next thing the file holds, or with the file.
        let starts: Vec<usize> = headers.iter().copied().chain(ranges.iter().map(|r| r.0)).collect();
        for i in 0..count {
            let start = ranges[i * SECTIONS + 4].0;
            let mut end = data.len();
            for &s in &starts {
                if s > start {
                    end = end.min(s);
                }
            }
            if model_start > start {
                end = end.min(model_start);
            }
            ranges[i * SECTIONS + 4].1 = end;
        }
        Ok(Container {
            payload,
            version_for_read,
            authoring_version,
            structures,
            inflated: vec![None; ranges.len()],
            ranges,
            model_range: (model_start, model_end),
            model: None,
            inflated_total: 0,
            max_inflated,
        })
    }

    /// The model file, inflated: the root product occurrences and units.
    pub fn model_file(&mut self) -> Result<std::rc::Rc<Vec<u8>>> {
        if self.model.is_none() {
            let data = self.inflate(self.model_range)?;
            self.model = Some(std::rc::Rc::new(data));
        }
        Ok(self.model.clone().expect("inflated"))
    }

    pub fn has_section(&self, structure: usize, section: Section) -> bool {
        let (start, end) = self.ranges[structure * SECTIONS + section as usize];
        end > start
    }

    /// A section of a file structure, inflated on first use.
    pub fn section(&mut self, structure: usize, section: Section) -> Result<std::rc::Rc<Vec<u8>>> {
        let slot = structure * SECTIONS + section as usize;
        if self.inflated[slot].is_none() {
            let data = self.inflate(self.ranges[slot])?;
            self.inflated[slot] = Some(std::rc::Rc::new(data));
        }
        Ok(self.inflated[slot].clone().expect("inflated"))
    }

    /// Lets a section's buffer go once read.
    pub fn release(&mut self, structure: usize, section: Section) {
        self.inflated[structure * SECTIONS + section as usize] = None;
    }

    pub fn file(&self, range: &std::ops::Range<usize>) -> &'a [u8] {
        &self.payload[range.clone()]
    }

    fn inflate(&mut self, (start, end): (usize, usize)) -> Result<Vec<u8>> {
        let budget = self.max_inflated.saturating_sub(self.inflated_total);
        let mut out = Vec::new();
        let mut z = flate2::read::ZlibDecoder::new(&self.payload[start..end]).take(budget + 1);
        z.read_to_end(&mut out).map_err(|_| Error::Invalid("a compressed section of the PRC file is damaged".into()))?;
        if out.len() as u64 > budget {
            return Err(Error::Limit(format!("the PRC file inflates to more than the {} bytes allowed", self.max_inflated)));
        }
        self.inflated_total += out.len() as u64;
        Ok(out)
    }
}

fn structure_header(data: &[u8], start: usize, end: usize, id: [u32; 4], index: usize) -> Result<StructureInfo> {
    let mut c = Cursor { data: &data[..end], pos: start };
    if start > end {
        return Err(Error::Truncated("a PRC header starts outside the file".into()));
    }
    c.magic()?;
    let version_for_read = c.u32()?;
    let authoring_version = c.u32()?;
    c.skip(32)?;
    let count = c.u32()? as usize;
    if count.saturating_mul(4) > c.left() {
        return Err(Error::Truncated(format!("the header of PRC file structure {index} names more embedded files than it could hold")));
    }
    let mut files = Vec::with_capacity(count);
    for _ in 0..count {
        let size = c.u32()? as usize;
        if size > c.left() {
            return Err(Error::Truncated(format!("an embedded file of PRC file structure {index} runs past its header")));
        }
        files.push(c.pos..c.pos + size);
        c.skip(size)?;
    }
    Ok(StructureInfo { id, version_for_read, authoring_version, files })
}

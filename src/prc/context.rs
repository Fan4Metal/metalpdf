//! What the reading of a section knows beyond the bits: the version the
//! file was written in, the schemas it carries, the "current" values the
//! format leaves out when they repeat, and the limits; the arrays of the
//! format's simple values. After Caly.Rendering.Scene3D's `PrcContext` and
//! `PrcArrays` (MIT).

use super::bits::BitReader;
use super::face_layout;
use super::generated::GraphicsContent;
use super::schema::Schema;
use super::{Error, Result};

/// What a file may make the reader do.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_nesting: u32,
    /// Bytes of arrays and entities kept.
    pub max_total: u64,
    pub max_inflated: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_nesting: 512, max_total: 1 << 30, max_inflated: 1 << 30 }
    }
}

/// Most elements of an array whose elements may take no bits at all.
const MAX_FREE_ELEMENTS: i64 = 1 << 20;

pub struct Context {
    pub authoring_version: u32,
    pub file_structure_count: usize,
    pub limits: Limits,
    pub schema: Schema,
    depth: u32,
    charged: u64,
    current_name: String,
    current_graphics: GraphicsContent,
    face_vertex_colors: i64,
    pub inside_wire: bool,
    wire_segment_color: bool,
    wire_indices: Vec<u32>,
    wire_coordinates: i64,
    pub curve_is_3d: bool,
    pub body_has_bounding_box: bool,
    pub nurbs_curve_is_rational: bool,
}

/// The graphics before any entity gave some: no layer, no style, shown.
pub fn no_graphics() -> GraphicsContent {
    GraphicsContent { biased_layer_index: 0, biased_index_of_line_style: 0, behavior_bit_field: 1 }
}

impl Context {
    pub fn new(authoring_version: u32, file_structure_count: usize, limits: Limits) -> Context {
        Context {
            authoring_version,
            file_structure_count,
            limits,
            schema: Schema::default(),
            depth: 0,
            charged: 0,
            current_name: String::new(),
            current_graphics: no_graphics(),
            face_vertex_colors: 0,
            inside_wire: false,
            wire_segment_color: false,
            wire_indices: Vec::new(),
            wire_coordinates: 0,
            curve_is_3d: false,
            body_has_bounding_box: false,
            nurbs_curve_is_rational: false,
        }
    }

    /// The current name and graphics start afresh at every compressed
    /// section (ISO 14739-1, 5.4 and 10.1).
    pub fn begin_section(&mut self) {
        self.depth = 0;
        self.current_name.clear();
        self.current_graphics = no_graphics();
        self.face_vertex_colors = 0;
        self.inside_wire = false;
    }

    pub fn enter(&mut self, _name: &str) -> Result<()> {
        self.depth += 1;
        if self.depth > self.limits.max_nesting {
            return Err(Error::Limit(format!("PRC entities are nested more than {} deep", self.limits.max_nesting)));
        }
        Ok(())
    }

    pub fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// A number of elements the file gives, each taking at least
    /// `min_bits`, checked against the data left: nothing is allocated or
    /// looped on a count alone.
    pub fn count(&self, r: &BitReader, count: i64, min_bits: u32) -> Result<usize> {
        check_count(r, count, min_bits)
    }

    /// Memory about to be kept.
    pub fn charge(&mut self, bytes: u64) -> Result<()> {
        self.charged += bytes;
        if self.charged > self.limits.max_total {
            return Err(Error::Limit(format!("the PRC file holds more than the {} bytes of data allowed", self.limits.max_total)));
        }
        Ok(())
    }

    pub fn expect(&self, actual: u32, expected: u32, name: &str) -> Result<()> {
        if actual != expected {
            return Err(Error::Invalid(format!("a PRC entity of type {} stands where {name} is expected", super::types::name_of(actual))));
        }
        Ok(())
    }

    /// The unsigned integer at the position, which stays: the type of the
    /// entity that follows.
    pub fn peek(&self, r: &mut BitReader) -> Result<u32> {
        let at = r.position();
        let value = r.unsigned()?;
        r.seek(at)?;
        Ok(value)
    }

    pub fn unknown_type(&self, r: &BitReader, place: &str, t: u32) -> Error {
        Error::Invalid(format!("a PRC entity of type {}, at bit {}, is not one this reader knows for {place}", super::types::name_of(t), r.position()))
    }

    /// The file's own schema for what follows an entity of this type.
    pub fn evaluate_schema(&mut self, r: &mut BitReader, entity_type: u32) -> Result<()> {
        self.schema.evaluate(r, entity_type)
    }

    /// The name of an entity, left out when it is the name read before.
    pub fn resolve_name(&mut self, same: bool, name: String) -> String {
        if same {
            return self.current_name.clone();
        }
        self.current_name = name.clone();
        name
    }

    /// The graphics of an entity, left out when they are those read before.
    pub fn resolve_graphics(&mut self, same: bool, graphics: GraphicsContent) -> GraphicsContent {
        if same {
            return self.current_graphics.clone();
        }
        self.current_graphics = graphics.clone();
        graphics
    }

    /// The number of colours of the vertex colours being read: the file
    /// does not say it, it follows from the face or wire (PDF Association
    /// issue #820).
    pub fn vertex_color_count(&self) -> i64 {
        if self.inside_wire { self.wire_color_count() } else { self.face_vertex_colors }
    }

    /// A face's primitives were read: its vertex colours are one per point index.
    pub fn set_face(&mut self, used_entities_flag: u32, triangulated: &[u32]) -> Result<()> {
        self.face_vertex_colors = face_layout::point_count(used_entities_flag, triangulated)?;
        Ok(())
    }

    pub fn set_coordinate_count(&mut self, count: u32) {
        self.wire_coordinates = i64::from(count);
    }

    pub fn enter_wire(&mut self) {
        self.inside_wire = true;
        self.wire_segment_color = false;
        self.wire_indices.clear();
        self.wire_coordinates = 0;
    }

    pub fn leave_wire(&mut self) {
        self.inside_wire = false;
        self.wire_indices.clear();
    }

    pub fn set_wire_indices(&mut self, indices: &[u32]) {
        self.wire_indices = indices.to_vec();
    }

    pub fn set_wire_segment_color(&mut self, segment: bool) {
        if self.inside_wire {
            self.wire_segment_color = segment;
        }
    }

    /// One colour per point of each wire edge, or per segment; an edge is
    /// a count with flags in its top four bits and that many indices; a
    /// closing edge has one point more than it stores; without indices
    /// the coordinates are one edge.
    fn wire_color_count(&self) -> i64 {
        const CLOSING: u32 = 0x1000_0000;
        if self.wire_indices.is_empty() {
            let points = self.wire_coordinates / 3;
            return if self.wire_segment_color { (points - 1).max(0) } else { points };
        }
        let mut colors = 0i64;
        let mut at = 0usize;
        while at < self.wire_indices.len() {
            let head = self.wire_indices[at];
            let mut points = i64::from(head & 0x0FFF_FFFF);
            at += 1 + points as usize;
            if head & CLOSING != 0 {
                points += 1;
            }
            colors += if self.wire_segment_color { (points - 1).max(0) } else { points };
        }
        colors
    }
}

pub fn check_count(r: &BitReader, count: i64, min_bits: u32) -> Result<usize> {
    if count <= 0 {
        return Ok(0);
    }
    let too_many = if min_bits == 0 { count > MAX_FREE_ELEMENTS } else { count as u64 > r.bits_left() / u64::from(min_bits) };
    if too_many {
        return Err(Error::Truncated(format!("a PRC array of {count} entries does not fit in the {} bits left", r.bits_left())));
    }
    Ok(count.min(i32::MAX as i64) as usize)
}

fn allocate(r: &BitReader, ctx: &mut Context, count: i64, min_bits: u32, bytes_each: u64) -> Result<usize> {
    let n = ctx.count(r, count, min_bits)?;
    ctx.charge(n as u64 * bytes_each)?;
    Ok(n)
}

macro_rules! arrays {
    ($read:ident, $skip:ident, $t:ty, $min:expr, $call:ident) => {
        pub fn $read(r: &mut BitReader, ctx: &mut Context, count: i64) -> Result<Vec<$t>> {
            let n = allocate(r, ctx, count, $min, std::mem::size_of::<$t>() as u64)?;
            let mut out = Vec::with_capacity(n);
            for _ in 0..n {
                out.push(r.$call()?);
            }
            Ok(out)
        }

        pub fn $skip(r: &mut BitReader, _ctx: &mut Context, count: i64) -> Result<()> {
            for _ in 0..check_count(r, count, $min)? {
                r.$call()?;
            }
            Ok(())
        }
    };
}

arrays!(read_doubles, skip_doubles, f64, 2, double);
arrays!(read_unsigned_integers, skip_unsigned_integers, u32, 1, unsigned);
arrays!(read_integers, skip_integers, i32, 1, integer);
arrays!(read_bit_counted_unsigned_integers, skip_bit_counted_unsigned_integers, u32, 5, bits_then_unsigned);
arrays!(read_floats, skip_floats, f32, 32, float_as_bytes);
arrays!(read_characters, skip_characters, i8, 8, character);
arrays!(read_unsigned_characters, skip_unsigned_characters, u8, 8, unsigned_character);

pub fn read_strings(r: &mut BitReader, ctx: &mut Context, count: i64) -> Result<Vec<String>> {
    let n = allocate(r, ctx, count, 1, 32)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        out.push(r.string()?);
    }
    Ok(out)
}

pub fn skip_strings(r: &mut BitReader, _ctx: &mut Context, count: i64) -> Result<()> {
    for _ in 0..check_count(r, count, 1)? {
        r.skip_string()?;
    }
    Ok(())
}

/// Bits as the file has them, in the order written.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bits {
    /// The first bit in the highest bit of the first word.
    words: Vec<u32>,
    len: usize,
}

impl Bits {
    pub fn from_words(words: Vec<u32>, len: usize) -> Bits {
        let len = len.min(words.len() * 32);
        Bits { words, len }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, i: usize) -> bool {
        i < self.len && self.words[i >> 5] & (0x8000_0000u32 >> (i & 31)) != 0
    }

    pub fn count_set(&self) -> usize {
        let whole = self.len >> 5;
        let mut set: usize = self.words[..whole].iter().map(|w| w.count_ones() as usize).sum();
        let rest = self.len & 31;
        if rest != 0 {
            set += (self.words[whole] >> (32 - rest)).count_ones() as usize;
        }
        set
    }

    /// `count` bits of the stream, counted against the limit.
    pub fn read(r: &mut BitReader, ctx: &mut Context, count: i64) -> Result<Bits> {
        if count < 0 || count as u64 > r.bits_left() || count > i32::MAX as i64 {
            return Err(Error::Truncated(format!("a PRC array of {count} bits does not fit in the {} bits left", r.bits_left())));
        }
        let n = count as usize;
        let word_count = n.div_ceil(32);
        ctx.charge(word_count as u64 * 4)?;
        let mut words = vec![0u32; word_count];
        let whole = n >> 5;
        for w in words.iter_mut().take(whole) {
            *w = r.bits(32)?;
        }
        let rest = (n & 31) as u32;
        if rest != 0 {
            words[whole] = r.bits(rest)? << (32 - rest);
        }
        Ok(Bits { words, len: n })
    }
}

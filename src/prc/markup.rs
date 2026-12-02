//! A markup tessellation (`PRC_TYPE_TESS_Markup`, ISO 14739-1, 7.8.8) as a
//! mesh: the notes, dimensions and frames of a model, as polylines,
//! triangles and texts. A port of Caly.Rendering.Scene3D's
//! `PrcMarkupMesher` (MIT).
//!
//! A markup is a list of entities. Each has two codes: its type with the
//! number of inner codes it has, and the number of doubles it takes from
//! the coordinates (the entities use them one after the other). Colours
//! (type 11) hold until the next one; the colour is named by three times
//! its index in the globals' colours, as styles name them. A text (type
//! 14) names one of the tessellation's strings and gives the box it fills,
//! a width and a height: it is drawn in the stroke font of `stroke_font`
//! stretched to that box, its capitals as high as the box, on its baseline
//! y = 0 (the file names its font by family and size only). Symbols,
//! patterns and pictures are not drawn.
//!
//! Blocks are a start, entities and an end. The start takes its own
//! doubles (a matrix, a point); what it says the whole block holds is not
//! used (it can be wrong), the entities inside take their own. A matrix
//! block places what it holds by its matrix (16 numbers, column after
//! column), inside the matrix of any block around it: it is how texts are
//! placed. Face-view, frame-draw and fixed-size blocks place what they hold
//! on the screen, which is not done: the whole block is left out.

use super::generated::{RgbColor, TessMarkup};
use super::{Error, Result, stroke_font};
use crate::scene3d::{IDENTITY, Mat4, Mesh, Part, mul};

// The first code of an entity.
const IS_MATRIX: u32 = 0x0800_0000;
const IS_EXTRA_DATA: u32 = 0x0400_0000;
const EXTRA_DATA_TYPE: u32 = 0x03E0_0000;
const INNER_MASK: u32 = 0x000F_FFFF;

// Types of entities that are not polylines (the "extra data" type of the
// first code).
const TRIANGLES: u32 = 2;
const QUADS: u32 = 3;
const FACE_VIEW: u32 = 6;
const FRAME_DRAW: u32 = 7;
const FIXED_SIZE: u32 = 8;
const COLOR: u32 = 11;
const LINE_STIPPLE: u32 = 12;
const FONT: u32 = 13;
const TEXT: u32 = 14;
const LINE_WIDTH: u32 = 17;

/// What a markup is drawn in when it names no colour: a dark grey, as
/// annotations usually are (RGBA, red in the low byte).
pub const DEFAULT_COLOR: u32 = 0xFF20_2020;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Polyline,
    Triangles,
    Quads,
    Text,
    Color,
    MatrixBlock,
    ScreenBlock,
    Ignored,
    NotShown,
}

/// A markup's mesh, and what was left out of it.
#[derive(Debug, Default)]
pub struct Made {
    /// `None` when nothing in it is drawn.
    pub mesh: Option<Mesh>,
    /// Entities of a kind that is not drawn (symbols, patterns, pictures,
    /// blocks placed on the screen) were left out.
    pub not_shown: bool,
    /// An entity named a colour the file does not have.
    pub missing_colors: bool,
}

/// The mesh of a markup tessellation, `colors` being its file structure's;
/// at most `max_indices` indices of lines and triangles.
pub fn mesh(t: &TessMarkup, colors: &[RgbColor], max_indices: usize) -> Result<Made> {
    let coordinates = &t.tessellation_coordinates.coordinates;
    let codes = &t.code_numbers;
    let mut made = Made::default();
    let mut out = Out::default();
    let mut transforms: Vec<Mat4> = Vec::new();
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut transform: Option<usize> = None;
    let mut left_out = 0usize;
    let mut offset = 0usize;
    let mut color = DEFAULT_COLOR;
    let ends_early = || Error::Invalid("a markup of the PRC model ends in the middle of an entity".into());
    let too_few = |used: usize| Error::Invalid(format!("the entities of a markup of the PRC model use {used} numbers, and it has {}", coordinates.len()));
    let mut i = 0usize;
    while i < codes.len() {
        if i + 1 >= codes.len() {
            return Err(ends_early());
        }
        let first = codes[i];
        let doubles = codes[i + 1] as usize;
        let (kind, starts_block) = kind_of(first);
        let block = matches!(kind, Kind::MatrixBlock | Kind::ScreenBlock);
        // The inner codes of a block's start count the entities in the
        // block, which follow on their own.
        let next = i + 2 + if block { 0 } else { (first & INNER_MASK) as usize };
        if next > codes.len() {
            return Err(ends_early());
        }
        let at = i;
        i = next;

        if block {
            if !starts_block {
                // The end of a block: a left-out one, or a matrix block,
                // after which the matrix before it holds again.
                if left_out > 0 {
                    left_out -= 1;
                } else if let Some(previous) = open.pop() {
                    transform = previous;
                }
                continue;
            }
            // A block's own numbers: a matrix's 16, the point a screen
            // block is drawn at. What its start says it holds in all is not
            // used: a sample's frame-draw block says 69 where its
            // tessellation has 54, which its entities take.
            let own = if kind == Kind::MatrixBlock { 16 } else { 3 };
            if offset + own > coordinates.len() {
                return Err(too_few(offset + own));
            }
            if left_out == 0 && kind == Kind::MatrixBlock {
                let m = matrix_at(&coordinates[offset..offset + 16]);
                transforms.push(match transform {
                    Some(outer) => mul(&transforms[outer], &m),
                    None => m,
                });
                open.push(transform);
                transform = Some(transforms.len() - 1);
            } else {
                // A block that places what it holds on the screen, and all
                // inside it: left out, its entities walked past.
                left_out += 1;
                made.not_shown = true;
            }
            offset += own;
            continue;
        }

        let start = offset;
        offset += doubles;
        if offset > coordinates.len() {
            return Err(too_few(offset));
        }
        if left_out > 0 {
            continue;
        }
        let own = &coordinates[start..offset];
        let place = transform.map_or(IDENTITY, |t| transforms[t]);
        match kind {
            Kind::Polyline if doubles >= 6 => {
                let points: Vec<[f32; 3]> = own.as_chunks::<3>().0.iter().map(|p| apply(&place, point(p))).collect();
                out.polyline(&points, color);
            }
            // A list of triangles holds a point more than whole triangles
            // in every sample: it is dropped.
            Kind::Triangles if doubles >= 9 => {
                for corner in own[..doubles / 9 * 9].as_chunks::<3>().0 {
                    out.corner(apply(&place, point(corner)), color);
                }
            }
            Kind::Quads if doubles >= 12 => {
                for quad in own.as_chunks::<12>().0 {
                    let base = out.positions.len() as u32;
                    for corner in quad.as_chunks::<3>().0 {
                        out.vertex(apply(&place, point(corner)), color);
                    }
                    out.indices.extend([0, 1, 2, 0, 2, 3].map(|k| base + k));
                }
            }
            Kind::Text if doubles >= 2 => {
                if let Some(text) = text_of(codes, at, &t.text_strings).filter(|s| !s.is_empty()) {
                    out.text(text, finite(own[0]), finite(own[1]), &place, color);
                }
            }
            Kind::Color => color = color_of(codes, at, colors, &mut made.missing_colors),
            Kind::NotShown => made.not_shown = true,
            _ => {}
        }
        if out.indices.len() > max_indices || out.lines.len() > max_indices {
            return Err(Error::Limit(format!("a markup of the PRC model has more than {max_indices} indices")));
        }
    }
    if !out.indices.is_empty() || !out.lines.is_empty() {
        let count = out.indices.len() as u32;
        let parts = if count > 0 { vec![Part { start: 0, count, slot: 0 }] } else { Vec::new() };
        made.mesh = Some(Mesh { normals: vec![[0.0; 3]; out.positions.len()], positions: out.positions, colors: out.colors, indices: out.indices, parts, lines: out.lines, overlay: true, ..Default::default() });
    }
    Ok(made)
}

#[derive(Default)]
struct Out {
    positions: Vec<[f32; 3]>,
    colors: Vec<[u8; 4]>,
    indices: Vec<u32>,
    lines: Vec<u32>,
}

impl Out {
    fn vertex(&mut self, p: [f32; 3], color: u32) -> u32 {
        self.positions.push(p);
        self.colors.push(color.to_le_bytes());
        self.positions.len() as u32 - 1
    }

    fn corner(&mut self, p: [f32; 3], color: u32) {
        let v = self.vertex(p, color);
        self.indices.push(v);
    }

    fn polyline(&mut self, points: &[[f32; 3]], color: u32) {
        for (k, &p) in points.iter().enumerate() {
            let v = self.vertex(p, color);
            if k > 0 {
                self.lines.extend([v - 1, v]);
            }
        }
    }

    /// A text as strokes: its glyphs side by side from x = 0, stretched to
    /// `width` (the font's own proportions when the file gives none),
    /// their capitals `height` high above the baseline y = 0.
    fn text(&mut self, text: &str, width: f32, height: f32, place: &Mat4, color: u32) {
        let sy = height / stroke_font::CAP_HEIGHT;
        let natural = stroke_font::width(text);
        let sx = if width > 0.0 && natural > 0.0 { width / natural } else { sy };
        let mut pen = 0.0f32;
        for c in text.chars() {
            let glyph = stroke_font::glyph(c);
            for stroke in &glyph.strokes {
                let points: Vec<[f32; 3]> = stroke.iter().map(|p| apply(place, [(pen + p[0]) * sx, p[1] * sy, 0.0])).collect();
                self.polyline(&points, color);
            }
            pen += glyph.advance;
        }
    }
}

fn kind_of(first: u32) -> (Kind, bool) {
    if first & IS_MATRIX != 0 {
        // A block ends where an entity of its kind holds nothing.
        return (Kind::MatrixBlock, first & INNER_MASK != 0);
    }
    if first & IS_EXTRA_DATA == 0 {
        return (Kind::Polyline, false);
    }
    match (first & EXTRA_DATA_TYPE) >> 21 {
        TRIANGLES => (Kind::Triangles, false),
        QUADS => (Kind::Quads, false),
        COLOR => (Kind::Color, false),
        TEXT => (Kind::Text, false),
        FONT | LINE_STIPPLE | LINE_WIDTH => (Kind::Ignored, false),
        FACE_VIEW | FRAME_DRAW | FIXED_SIZE => (Kind::ScreenBlock, first & INNER_MASK != 0),
        _ => (Kind::NotShown, false),
    }
}

/// The string a text entity names by its first inner code.
fn text_of<'a>(codes: &[u32], at: usize, strings: &'a [String]) -> Option<&'a str> {
    if codes[at] & INNER_MASK == 0 {
        return None;
    }
    strings.get(codes[at + 2] as usize).map(String::as_str)
}

/// The colour a colour entity names: its first inner code is three times
/// the colour's index.
fn color_of(codes: &[u32], at: usize, colors: &[RgbColor], missing: &mut bool) -> u32 {
    let found = (codes[at] & INNER_MASK != 0).then(|| colors.get(codes[at + 2] as usize / 3)).flatten();
    let Some(c) = found else {
        *missing = true;
        return DEFAULT_COLOR;
    };
    let channel = |v: f64| if v.is_finite() { (v.clamp(0.0, 1.0) * 255.0).round() as u32 } else { 0 };
    channel(c.red) | channel(c.green) << 8 | channel(c.blue) << 16 | 0xFF00_0000
}

/// A block's matrix, as it stores it: column after column, the
/// translation in the last (the scene's own layout).
fn matrix_at(m: &[f64]) -> Mat4 {
    let mut out = [0.0f32; 16];
    for (o, &v) in out.iter_mut().zip(m) {
        *o = finite(v);
    }
    out
}

fn point(p: &[f64]) -> [f32; 3] {
    [finite(p[0]), finite(p[1]), finite(p[2])]
}

fn finite(v: f64) -> f32 {
    if v.is_finite() { v as f32 } else { 0.0 }
}

/// `m` applied to `p` as an affine map (the last row is not used).
fn apply(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let q = [m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12], m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13], m[2] * p[0] + m[6] * p[1] + m[10] * p[2] + m[14]];
    q.map(|v| if v.is_finite() { v } else { 0.0 })
}

#[cfg(test)]
mod tests {
    use super::super::generated::ContentBaseTessData;
    use super::*;

    fn markup(codes: Vec<u32>, coordinates: Vec<f64>, strings: &[&str]) -> TessMarkup {
        TessMarkup { tessellation_coordinates: ContentBaseTessData { coordinates }, code_numbers: codes, text_strings: strings.iter().map(|s| s.to_string()).collect() }
    }

    const fn extra(kind: u32, inner: u32) -> u32 {
        IS_EXTRA_DATA | kind << 21 | inner
    }

    #[test]
    fn a_coloured_polyline_and_a_triangle_are_drawn() {
        let red = RgbColor { red: 1.0, green: 0.0, blue: 0.0 };
        let t = markup(
            // Colour 1 (named 3), a polyline of three points, triangles of one triangle and a point over.
            vec![extra(COLOR, 1), 0, 3, 0, 9, extra(TRIANGLES, 0), 12],
            vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 1.0, 0.0, 1.0, 1.0, 9.0, 9.0, 9.0],
            &[],
        );
        let colors = [RgbColor::default(), red];
        let made = mesh(&t, &colors, 1000).unwrap();
        let m = made.mesh.unwrap();
        assert!(m.overlay && !made.missing_colors && !made.not_shown);
        assert_eq!(m.lines, vec![0, 1, 1, 2]);
        assert_eq!(m.indices, vec![3, 4, 5]);
        assert_eq!(m.parts, vec![Part { start: 0, count: 3, slot: 0 }]);
        assert_eq!(m.colors[0], [255, 0, 0, 255]);
        assert_eq!(m.positions[5], [0.0, 1.0, 1.0]);
        assert_eq!(m.normals.len(), m.positions.len());
    }

    #[test]
    fn a_text_is_placed_by_its_matrix_block_and_screen_blocks_are_left_out() {
        let mut translate = IDENTITY.map(f64::from).to_vec();
        translate[12] = 100.0;
        let mut coordinates = translate;
        // The text's box: 20 wide, 12 high.
        coordinates.extend([20.0, 12.0]);
        // A fixed-size block's point, and a polyline inside it.
        coordinates.extend([0.0, 0.0, 0.0, 5.0, 5.0, 5.0, 6.0, 6.0, 6.0]);
        let t = markup(
            vec![
                IS_MATRIX | 1, 16, extra(TEXT, 1), 2, 0, IS_MATRIX, 0,
                extra(FIXED_SIZE, 1), 0, 0, 6, extra(FIXED_SIZE, 0), 0,
            ],
            coordinates,
            &["L"],
        );
        let made = mesh(&t, &[], 1000).unwrap();
        assert!(made.not_shown, "the fixed-size block is said to be left out");
        let m = made.mesh.unwrap();
        // "L": one stroke of three points, stretched to the box.
        assert_eq!(m.positions.len(), 3);
        assert_eq!(m.positions[0], [100.0, 12.0, 0.0]);
        assert!((m.positions[2][0] - (100.0 + 20.0 * 6.0 / (6.0 + 2.5))).abs() < 1e-4, "{:?}", m.positions[2]);
        assert_eq!(m.colors[0], DEFAULT_COLOR.to_le_bytes());
    }

    #[test]
    fn codes_past_the_coordinates_are_an_error() {
        assert!(mesh(&markup(vec![0, 9], vec![0.0; 6], &[]), &[], 1000).is_err());
        assert!(mesh(&markup(vec![2, 6, 0], vec![0.0; 6], &[]), &[], 1000).is_err());
        // A colour the file does not have: the default, said.
        let made = mesh(&markup(vec![extra(COLOR, 1), 0, 30, 0, 6], vec![0.0; 6], &[]), &[], 1000).unwrap();
        assert!(made.missing_colors);
    }
}

//! A single-stroke font for the text of markups: printable ASCII and the
//! signs drawings use most (degree, plus-minus, diameter, times, micro,
//! squared, cubed); any other character is a box. A file names its fonts
//! by family and size only, and gives each text the box it fills, so any
//! font laid out in that box keeps the writer's layout; this one is lines,
//! as the rest of a markup is. Caly.Rendering.Scene3D's `PrcStrokeFont`
//! (MIT), its glyphs as drawn there.
//!
//! A glyph is on a grid where capitals are `CAP_HEIGHT` high on the
//! baseline y = 0, small letters 8, descenders reach -4; it is its width,
//! then strokes separated by `;`, each a run of points `x,y` and of arcs
//! `(cx,cy,rx,ry,from,to)` (an ellipse's centre and radii, from one angle
//! to another in degrees, counterclockwise when the second is larger),
//! joined in order.

use std::collections::HashMap;
use std::sync::OnceLock;

/// The height of capitals, in the units of the glyphs.
pub const CAP_HEIGHT: f32 = 12.0;

/// The space after a glyph, in the units of the glyphs.
const GAP: f32 = 2.5;

/// A glyph: how far the next one starts, and its strokes, each a run of
/// points.
#[derive(Debug)]
pub struct Glyph {
    pub advance: f32,
    pub strokes: Vec<Vec<[f32; 2]>>,
}

const DEFINITIONS: &[(char, &str)] = &[
    (' ', "3|"),
    ('!', "0|0,12 0,3;0,0.7 0,0"),
    ('"', "2|0,12 0,9;2,12 2,9"),
    ('#', "7.5|2,0 3,12;5,0 6,12;0,4 7,4;0.5,8 7.5,8"),
    ('$', "6|(3,8.5,3,2.5,20,270) (3,3.5,3,2.5,90,-160);3,13 3,-1"),
    ('%', "8|(1.5,10,1.5,2,0,360);(6.5,2,1.5,2,0,360);0,0 8,12"),
    ('&', "8|8,0 2,8.5 (3,10.25,1.5,1.75,210,380) 0.5,3.5 (3,2.5,2.5,2.5,160,320) 7,5"),
    ('\'', "0|0,12 0,9"),
    ('(', "2|(4,6,4,7,120,240)"),
    (')', "2|(-2,6,4,7,60,-60)"),
    ('*', "6|3,12 3,6;0.4,10.5 5.6,7.5;0.4,7.5 5.6,10.5"),
    ('+', "6|3,1 3,7;0,4 6,4"),
    (',', "1|1,1 0,-2"),
    ('-', "4|0,4 4,4"),
    ('.', "0|0,0 0,0.7"),
    ('/', "5|0,-1 5,12"),
    ('0', "6|(3,6,3,6,0,360)"),
    ('1', "6|1,10 3.5,12 3.5,0"),
    ('2', "6|(3,9,3,3,150,-40) 0,0 6,0"),
    ('3', "6|(3,9,3,3,150,-90) (3,3,3,3,90,-150)"),
    ('4', "6|4.5,0 4.5,12 0,3.5 6,3.5"),
    ('5', "6|6,12 0.5,12 0.2,6.5 (3,4,3,4,140,-150)"),
    ('6', "6|(3,6,3,6,60,180) (3,3.5,3,3.5,180,-180)"),
    ('7', "6|0,12 6,12 2,0"),
    ('8', "6|(3,9,2.6,3,0,360);(3,3,3,3,0,360)"),
    ('9', "6|(3,8.5,3,3.5,0,360);6,8.5 (3,6,3,6,0,-120)"),
    (':', "0|0,0 0,0.7;0,6.5 0,7.2"),
    (';', "1|1,0.7 1,0 0,-2;1,6.5 1,7.2"),
    ('<', "6|6,8 0,4 6,0"),
    ('=', "6|0,5.5 6,5.5;0,2.5 6,2.5"),
    ('>', "6|0,8 6,4 0,0"),
    ('?', "6|(3,9,3,3,160,-70) 3,4 3,3;3,0.7 3,0"),
    ('@', "11|(5.5,6,2.5,3,0,360);8,9 8,3.5 (9.5,3.5,1.5,1.5,180,360) (5.5,6,5.5,6,0,300)"),
    ('A', "8|0,0 4,12 8,0;1.5,4.5 6.5,4.5"),
    ('B', "7|0,0 0,12 4.5,12 (4.5,9,2.5,3,90,-90) 0,6;0,6 4.5,6 (4.5,3,2.5,3,90,-90) 0,0"),
    ('C', "8|(4,6,4,6,40,320)"),
    ('D', "7|0,0 0,12 3,12 (3,6,4,6,90,-90) 0,0"),
    ('E', "7|7,12 0,12 0,0 7,0;0,6 5,6"),
    ('F', "7|7,12 0,12 0,0;0,6 5,6"),
    ('G', "8|(4,6,4,6,40,350) 8,5 5,5"),
    ('H', "7|0,0 0,12;7,0 7,12;0,6 7,6"),
    ('I', "0|0,0 0,12"),
    ('J', "6|6,12 6,3 (3,3,3,3,0,-180)"),
    ('K', "7|0,0 0,12;7,12 0,4.5;2.5,7 7,0"),
    ('L', "6|0,12 0,0 6,0"),
    ('M', "9|0,0 0,12 4.5,4 9,12 9,0"),
    ('N', "7|0,0 0,12 7,0 7,12"),
    ('O', "8|(4,6,4,6,0,360)"),
    ('P', "7|0,0 0,12 4,12 (4,8.75,3,3.25,90,-90) 0,5.5"),
    ('Q', "8|(4,6,4,6,0,360);5,3 8.5,-0.5"),
    ('R', "7|0,0 0,12 4,12 (4,8.75,3,3.25,90,-90) 0,5.5;3.5,5.5 7,0"),
    ('S', "7|(3.5,9,3.5,3,20,270) (3.5,3,3.5,3,90,-160)"),
    ('T', "8|0,12 8,12;4,12 4,0"),
    ('U', "7|0,12 0,3.5 (3.5,3.5,3.5,3.5,180,360) 7,12"),
    ('V', "8|0,12 4,0 8,12"),
    ('W', "11|0,12 2.75,0 5.5,12 8.25,0 11,12"),
    ('X', "7|0,12 7,0;0,0 7,12"),
    ('Y', "8|0,12 4,6 8,12;4,6 4,0"),
    ('Z', "7|0,12 7,12 0,0 7,0"),
    ('[', "3|3,13 0,13 0,-1 3,-1"),
    ('\\', "5|0,12 5,-1"),
    (']', "3|0,13 3,13 3,-1 0,-1"),
    ('^', "6|0,8 3,12 6,8"),
    ('_', "7|0,-1.5 7,-1.5"),
    ('`', "2|0,12 2,10"),
    ('a', "6|(3,4,3,4,0,360);6,8 6,0"),
    ('b', "6|0,12 0,0;(3,4,3,4,0,360)"),
    ('c', "6|(3,4,3,4,40,320)"),
    ('d', "6|6,12 6,0;(3,4,3,4,0,360)"),
    ('e', "6|0,4 6,4 (3,4,3,4,0,320)"),
    ('f', "4|4,11.5 (3,10,1.5,2,60,180) 1.5,0;0,8 4,8"),
    ('g', "6|(3,4,3,4,0,360);6,8 6,-1 (3,-1,3,3,0,-160)"),
    ('h', "6|0,12 0,0;0,5 (3,5,3,3,180,0) 6,0"),
    ('i', "0|0,0 0,8;0,10.5 0,11.5"),
    ('j', "3|3,8 3,-1 (1.5,-1,1.5,3,0,-160);3,10.5 3,11.5"),
    ('k', "6|0,12 0,0;6,8 0,2.5;2,4 6,0"),
    ('l', "0|0,12 0,0"),
    ('m', "10|0,8 0,0;0,5.5 (2.5,5.5,2.5,2.5,180,0) 5,0;5,5.5 (7.5,5.5,2.5,2.5,180,0) 10,0"),
    ('n', "6|0,8 0,0;0,5 (3,5,3,3,180,0) 6,0"),
    ('o', "6|(3,4,3,4,0,360)"),
    ('p', "6|0,8 0,-4;(3,4,3,4,0,360)"),
    ('q', "6|6,8 6,-4;(3,4,3,4,0,360)"),
    ('r', "4.5|0,8 0,0;0,5 (3,5,3,3,180,60)"),
    ('s', "5|(2.5,6,2.5,2,20,270) (2.5,2,2.5,2,90,-160)"),
    ('t', "4|1.5,11 1.5,2 (3,2,1.5,2,180,300);0,8 4,8"),
    ('u', "6|0,8 0,3 (3,3,3,3,180,360);6,8 6,0"),
    ('v', "6|0,8 3,0 6,8"),
    ('w', "9|0,8 2.25,0 4.5,8 6.75,0 9,8"),
    ('x', "6|0,8 6,0;0,0 6,8"),
    ('y', "6|0,8 3,0;6,8 1.5,-4"),
    ('z', "6|0,8 6,8 0,0 6,0"),
    ('{', "4|4,13 2.5,12.5 2,11 2,7.5 0,6 2,4.5 2,1 2.5,-0.5 4,-1"),
    ('|', "0|0,13 0,-1"),
    ('}', "4|0,13 1.5,12.5 2,11 2,7.5 4,6 2,4.5 2,1 1.5,-0.5 0,-1"),
    ('~', "7|0,4.5 1.5,6 3.5,5 5.5,4 7,5.5"),
    ('\u{b0}', "4|(2,10,2,2,0,360)"),
    ('\u{b1}', "6|3,4 3,10;0,7 6,7;0,1 6,1"),
    ('\u{d7}', "6|0,7 6,1;0,1 6,7"),
    ('\u{d8}', "8|(4,6,4,6,0,360);0,-1 8,13"),
    ('\u{f8}', "6|(3,4,3,4,0,360);0,-1 6,9"),
    ('\u{b5}', "6|0,8 0,-4;0,3 (3,3,3,3,180,360);6,8 6,0"),
    ('\u{b2}', "4|(2,11,1.8,1.5,150,-40) 0.2,7.5 4,7.5"),
    ('\u{b3}', "4|(2,11.2,1.8,1.2,150,-90) (2,8.8,1.8,1.3,90,-150)"),
];

const BOX: &str = "6|0,0 6,0 6,12 0,12 0,0";

struct Font {
    glyphs: HashMap<char, Glyph>,
    unknown: Glyph,
}

fn font() -> &'static Font {
    static FONT: OnceLock<Font> = OnceLock::new();
    FONT.get_or_init(|| Font { glyphs: DEFINITIONS.iter().map(|&(c, d)| (c, parse(d))).collect(), unknown: parse(BOX) })
}

/// The glyph of a character: a box for one the font does not have.
pub fn glyph(c: char) -> &'static Glyph {
    let f = font();
    f.glyphs.get(&c).unwrap_or(&f.unknown)
}

/// How wide a text is in the units of the glyphs: its characters'
/// advances.
pub fn width(text: &str) -> f32 {
    text.chars().map(|c| glyph(c).advance).sum()
}

fn parse(definition: &str) -> Glyph {
    let (width, body) = definition.split_once('|').expect("a glyph has its width");
    let width: f32 = width.parse().expect("a glyph's width is a number");
    let mut strokes = Vec::new();
    for stroke in body.split(';').filter(|s| !s.is_empty()) {
        let mut points = Vec::new();
        for token in stroke.split(' ').filter(|s| !s.is_empty()) {
            let n: Vec<f32> = token.trim_matches(|c| c == '(' || c == ')').split(',').map(|v| v.parse().expect("a glyph's point is numbers")).collect();
            if !token.starts_with('(') {
                points.push([n[0], n[1]]);
                continue;
            }
            // An arc, in steps of at most 22.5 degrees.
            let (from, to) = (n[4], n[5]);
            let steps = ((to - from).abs() / 22.5).ceil().max(1.0) as usize;
            for s in 0..=steps {
                let angle = (f64::from(from) + f64::from(to - from) * s as f64 / steps as f64).to_radians();
                points.push([n[0] + n[2] * angle.cos() as f32, n[1] + n[3] * angle.sin() as f32]);
            }
        }
        if points.len() >= 2 {
            strokes.push(points);
        }
    }
    Glyph { advance: width + GAP, strokes }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_parses_and_stays_near_its_box() {
        for &(c, _) in DEFINITIONS {
            let g = glyph(c);
            assert!(g.advance >= GAP, "{c:?}");
            for p in g.strokes.iter().flatten() {
                assert!(p[0] >= -3.0 && p[0] <= g.advance + 2.0 && p[1] >= -5.0 && p[1] <= 14.0, "{c:?} {p:?}");
            }
        }
        assert_eq!(glyph(' ').strokes.len(), 0);
        // An unknown character is a box.
        assert_eq!(glyph('\u{4e2d}').strokes, vec![vec![[0.0, 0.0], [6.0, 0.0], [6.0, 12.0], [0.0, 12.0], [0.0, 0.0]]]);
        assert_eq!(width("IL"), 0.0 + GAP + 6.0 + GAP);
    }
}

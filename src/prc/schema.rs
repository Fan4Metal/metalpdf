//! The schemas a PRC file carries: a file written in a later version of
//! the format than the readers describe says, per entity type, what that
//! version added, as a small program of tokens run at the end of each
//! entity of that type to read past it. Nearly every real file needs it.
//! Only reading past is done; the program is untrusted, so its nesting and
//! work are bounded. The tokens' meaning follows ISO 14739-1 (clause 9) and
//! the PDF Association's issues #406, #407 and #575, the order of
//! evaluation prc-rs (MIT); after Caly.Rendering.Scene3D's
//! `PrcSchemaEvaluator` (MIT).

use std::collections::HashMap;

use super::bits::BitReader;
use super::{Error, Result};

/// The version the generated readers read natively.
pub const NATIVE_VERSION: u32 = 8137;
const MAX_DEPTH: u32 = 64;

const DATA_BOOLEAN: u32 = 0;
const DATA_DOUBLE: u32 = 1;
const DATA_CHARACTER: u32 = 2;
const DATA_UNSIGNED_INTEGER: u32 = 3;
const DATA_INTEGER: u32 = 4;
const DATA_STRING: u32 = 5;
const FATHER_TYPE: u32 = 6;
const VECTOR_2D: u32 = 7;
const VECTOR_3D: u32 = 8;
const EXTENT_1D: u32 = 9;
const EXTENT_2D: u32 = 10;
const EXTENT_3D: u32 = 11;
const PTR_TYPE: u32 = 12;
const PTR_SURFACE: u32 = 13;
const PTR_CURVE: u32 = 14;
const FOR: u32 = 15;
const SIMPLE_FOR: u32 = 16;
const IF: u32 = 17;
const ELSE: u32 = 18;
const BLOCK_START: u32 = 19;
const BLOCK_VERSION: u32 = 20;
const BLOCK_END: u32 = 21;
const VALUE_DECLARE: u32 = 22;
const VALUE_SET: u32 = 23;
const VALUE_DECLARE_AND_SET: u32 = 24;
const VALUE: u32 = 25;
const VALUE_CONSTANT: u32 = 26;
const VALUE_FOR: u32 = 27;
const VALUE_CURVE_IS_3D: u32 = 28;
const OPERATOR_MULT: u32 = 29;
const OPERATOR_NEQ: u32 = 38;
const OBSOLETE_39: u32 = 39;
const OBSOLETE_40: u32 = 40;

#[derive(Default)]
pub struct Schema {
    programs: HashMap<u32, Vec<u32>>,
    variables: HashMap<u32, f64>,
    stack: Vec<f64>,
    loops: Vec<i64>,
    steps: u64,
    start_bit: u64,
}

fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}

fn geometry() -> Error {
    Error::Invalid("a schema of the PRC file adds exact geometry to an entity that is displayed".into())
}

impl Schema {
    pub fn is_empty(&self) -> bool {
        self.programs.is_empty()
    }

    /// A later schema for the same type replaces an earlier one.
    pub fn add(&mut self, entity_type: u32, tokens: Vec<u32>) {
        self.programs.insert(entity_type, tokens);
    }

    /// Reads what the file's schema says follows an entity of this type.
    pub fn evaluate(&mut self, r: &mut BitReader, entity_type: u32) -> Result<()> {
        if self.programs.is_empty() {
            return Ok(());
        }
        self.steps = 0;
        self.start_bit = r.position();
        self.variables.clear();
        self.loops.clear();
        self.stack.clear();
        self.run(r, entity_type, 0)
    }

    fn run(&mut self, r: &mut BitReader, entity_type: u32, depth: u32) -> Result<()> {
        let Some(tokens) = self.programs.get(&entity_type).cloned() else { return Ok(()) };
        if depth > MAX_DEPTH {
            return Err(invalid("the schemas of the PRC file refer to each other without end"));
        }
        let base = self.stack.len();
        let mut pos = 0;
        while pos < tokens.len() {
            self.step(r, &tokens, &mut pos, false, depth + 1)?;
        }
        self.stack.truncate(base);
        Ok(())
    }

    fn pop(&mut self) -> Result<f64> {
        self.stack.pop().ok_or_else(|| invalid("a schema of the PRC file uses a value it never produced"))
    }

    /// Runs, or with `skip` passes over, the instruction at `pos`.
    fn step(&mut self, r: &mut BitReader, tokens: &[u32], pos: &mut usize, skip: bool, depth: u32) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(invalid("a schema of the PRC file is nested too deeply"));
        }
        let Some(&token) = tokens.get(*pos) else { return Err(invalid("a schema of the PRC file ends inside an instruction")) };
        *pos += 1;
        self.steps += 1;
        if self.steps > 1_000_000 + 64 * (r.position() - self.start_bit) {
            return Err(invalid("a schema of the PRC file runs without reading anything"));
        }
        let operand = |pos: &mut usize| -> Result<u32> {
            let v = *tokens.get(*pos).ok_or_else(|| invalid("a schema of the PRC file ends inside an instruction"))?;
            *pos += 1;
            Ok(v)
        };
        match token {
            DATA_BOOLEAN => {
                if !skip {
                    let v = r.bool()?;
                    self.stack.push(if v { 1.0 } else { 0.0 });
                }
            }
            DATA_DOUBLE => {
                if !skip {
                    let v = r.double()?;
                    self.stack.push(v);
                }
            }
            DATA_CHARACTER => {
                if !skip {
                    let v = r.unsigned_character()?;
                    self.stack.push(f64::from(v));
                }
            }
            DATA_UNSIGNED_INTEGER => {
                if !skip {
                    let v = r.unsigned()?;
                    self.stack.push(f64::from(v));
                }
            }
            DATA_INTEGER => {
                if !skip {
                    let v = r.integer()?;
                    self.stack.push(f64::from(v));
                }
            }
            DATA_STRING => {
                if !skip {
                    r.skip_string()?;
                    self.stack.push(f64::NAN);
                }
            }
            FATHER_TYPE => {
                let father = operand(pos)?;
                if !skip {
                    self.run(r, father, depth)?;
                }
            }
            VECTOR_2D | EXTENT_1D => self.doubles(r, skip, 2, 1)?,
            VECTOR_3D => self.doubles(r, skip, 3, 1)?,
            EXTENT_2D => self.doubles(r, skip, 4, 2)?,
            EXTENT_3D => self.doubles(r, skip, 6, 2)?,
            PTR_TYPE => {
                let t = operand(pos)?;
                if !skip {
                    if !self.programs.contains_key(&t) {
                        return Err(geometry());
                    }
                    self.run(r, t, depth)?;
                }
            }
            PTR_SURFACE | PTR_CURVE | VALUE_CURVE_IS_3D => {
                if !skip {
                    return Err(geometry());
                }
            }
            FOR => {
                if skip {
                    self.step(r, tokens, pos, true, depth + 1)?;
                    self.step(r, tokens, pos, true, depth + 1)?;
                } else {
                    self.step(r, tokens, pos, false, depth + 1)?;
                    let count = self.pop()?;
                    self.repeat(r, tokens, pos, count, depth)?;
                }
            }
            SIMPLE_FOR => {
                if skip {
                    self.step(r, tokens, pos, true, depth + 1)?;
                } else {
                    // The count is in the data (9.3.17, issue #575).
                    let count = f64::from(r.unsigned()?);
                    self.repeat(r, tokens, pos, count, depth)?;
                }
            }
            IF => {
                if skip {
                    self.step(r, tokens, pos, true, depth + 1)?;
                    self.step(r, tokens, pos, true, depth + 1)?;
                    if tokens.get(*pos) == Some(&ELSE) {
                        self.step(r, tokens, pos, true, depth + 1)?;
                    }
                } else {
                    self.step(r, tokens, pos, false, depth + 1)?;
                    let c = self.pop()?;
                    let yes = c != 0.0 && !c.is_nan();
                    self.step(r, tokens, pos, !yes, depth + 1)?;
                    if tokens.get(*pos) == Some(&ELSE) {
                        self.step(r, tokens, pos, yes, depth + 1)?;
                    }
                }
            }
            ELSE => self.step(r, tokens, pos, skip, depth + 1)?,
            BLOCK_START => self.block(r, tokens, pos, skip, depth)?,
            BLOCK_END => {}
            BLOCK_VERSION => {
                // What a version added: a reader that knows it read it already.
                let version = operand(pos)?;
                self.block(r, tokens, pos, skip || version <= NATIVE_VERSION, depth)?;
            }
            VALUE_DECLARE => {
                let v = operand(pos)?;
                if !skip {
                    self.variables.insert(v, 0.0);
                }
            }
            VALUE_SET | VALUE_DECLARE_AND_SET => {
                let v = operand(pos)?;
                self.step(r, tokens, pos, skip, depth + 1)?;
                if !skip {
                    let value = self.pop()?;
                    self.variables.insert(v, value);
                }
            }
            VALUE => {
                let v = operand(pos)?;
                if !skip {
                    let value = *self.variables.get(&v).ok_or_else(|| invalid("a schema of the PRC file uses a variable it never set"))?;
                    self.stack.push(value);
                }
            }
            VALUE_CONSTANT => {
                let c = operand(pos)?;
                if !skip {
                    self.stack.push(f64::from(c));
                }
            }
            VALUE_FOR => {
                if !skip {
                    let i = *self.loops.last().ok_or_else(|| invalid("a schema of the PRC file asks for a loop's counter outside any loop"))?;
                    self.stack.push(i as f64);
                }
            }
            OPERATOR_MULT..=OPERATOR_NEQ => {
                self.step(r, tokens, pos, skip, depth + 1)?;
                self.step(r, tokens, pos, skip, depth + 1)?;
                if !skip {
                    let right = self.pop()?;
                    let left = self.pop()?;
                    let flag = |b: bool| if b { 1.0 } else { 0.0 };
                    self.stack.push(match token - OPERATOR_MULT {
                        0 => left * right,
                        1 => left / right,
                        2 => left + right,
                        3 => left - right,
                        4 => flag(left < right),
                        5 => flag(left <= right),
                        6 => flag(left > right),
                        7 => flag(left >= right),
                        8 => flag(left == right),
                        _ => flag(left != right),
                    });
                }
            }
            OBSOLETE_39 | OBSOLETE_40 => {
                // An obsolete token and the index after it (issue #407).
                operand(pos)?;
            }
            other => {
                if !skip {
                    return Err(Error::Invalid(format!("a schema of the PRC file uses an instruction ({other}) this reader does not know")));
                }
            }
        }
        Ok(())
    }

    fn block(&mut self, r: &mut BitReader, tokens: &[u32], pos: &mut usize, skip: bool, depth: u32) -> Result<()> {
        loop {
            match tokens.get(*pos) {
                None => return Err(invalid("a block of a schema of the PRC file has no end")),
                Some(&BLOCK_END) => {
                    *pos += 1;
                    return Ok(());
                }
                Some(_) => self.step(r, tokens, pos, skip, depth + 1)?,
            }
        }
    }

    /// The instruction at `pos` `count` times; the position left after it.
    fn repeat(&mut self, r: &mut BitReader, tokens: &[u32], pos: &mut usize, count: f64, depth: u32) -> Result<()> {
        if !count.is_finite() {
            return Err(invalid("a loop of a schema of the PRC file has no number of turns"));
        }
        if count < 1.0 {
            return self.step(r, tokens, pos, true, depth + 1);
        }
        let body = *pos;
        let turns = count.min((i64::MAX / 2) as f64) as i64;
        self.loops.push(0);
        for i in 0..turns {
            let before = self.stack.len();
            *self.loops.last_mut().expect("pushed") = i;
            *pos = body;
            self.step(r, tokens, pos, false, depth + 1)?;
            self.stack.truncate(before);
        }
        self.loops.pop();
        Ok(())
    }

    fn doubles(&mut self, r: &mut BitReader, skip: bool, count: usize, pushed: usize) -> Result<()> {
        if skip {
            return Ok(());
        }
        for _ in 0..count {
            r.double()?;
        }
        for _ in 0..pushed {
            self.stack.push(f64::NAN);
        }
        Ok(())
    }
}

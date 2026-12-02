//! The graphics of the faces of a solid's exact geometry, after
//! Caly.Rendering.Scene3D's `PrcFaceStyles` (MIT). A compressed face has
//! none of its own: they are in the extra-geometry section (ISO 14739-1,
//! 8.3.9, `ContextGraphics`), one entry per face of the topological
//! context, gathered body after body and, in a body, connex after connex,
//! shell after shell, face after face. An entry either has no graphics (the
//! face takes its item's), gives a layer, a style and behaviour bits, or
//! says to use the current ones: the last given before it in the context.
//! CAD exports put the colours of single faces there: the landing gear's
//! arms, lugs and bushings are coloured that way only.

use crate::prc::generated::{Entity, ExtraGeometry, TopoContext};
use crate::prc::mesher::FaceGraphics;
use crate::prc::types::PRC_TYPE_TOPO_Face;

/// The graphics of each face of a body (by its number in its faces; style
/// 0 for none), or none when no face has a style of its own or the list
/// cannot be matched with the faces with certainty: when it does not have
/// exactly one entry per face of the context, or when a body of the
/// context is uncompressed (its faces are named through pointers that may
/// repeat, which this does not count) or a compressed body's shell order
/// is unknown.
pub fn of(extra: Option<&[ExtraGeometry]>, contexts: &[TopoContext], context: usize, body: usize) -> Option<Vec<FaceGraphics>> {
    let extra = extra?;
    if extra.len() != contexts.len() || context >= contexts.len() {
        return None;
    }
    let elements = extra[context].context_data.treat_types.iter().rev().find(|i| i.element_type == PRC_TYPE_TOPO_Face).map(|i| &i.treat_types)?;
    let bodies = &contexts[context].bodies;
    let Some(Entity::TopoBrepDataCompress(target)) = bodies.get(body).and_then(|b| b.id.as_ref()) else { return None };
    let order = target.faces_in_shell_order.as_ref()?;
    // Where the body's faces start in the list, and whether the list has
    // exactly the faces of the context.
    let (mut start, mut total) = (0, 0);
    for (b, item) in bodies.iter().enumerate() {
        match &item.id {
            Some(Entity::TopoBrepDataCompress(c)) => {
                if b < body {
                    start += c.faces.len();
                }
                total += c.faces.len();
            }
            Some(Entity::TopoBrepData(_)) => return None,
            _ => {}
        }
    }
    if total != elements.len() {
        return None;
    }
    // The current graphics up to the body's first face, then the body's
    // faces.
    let mut current = FaceGraphics { style: 0, behavior: 0, over: 0 };
    let mut faces = vec![FaceGraphics { style: 0, behavior: 0, over: 0 }; target.faces.len()];
    let mut any = false;
    for (e, element) in elements.iter().enumerate().take(start + order.len()) {
        let mut graphics = FaceGraphics { style: 0, behavior: 0, over: 0 };
        if element.has_graphics {
            if !element.graphic_behavior.use_context {
                current = FaceGraphics { style: element.graphic_behavior.biased_index_of_line_style, behavior: u32::from(element.graphic_behavior.behavior_bit_field), over: 0 };
            }
            graphics = current;
        }
        if e >= start
            && let Some(slot) = faces.get_mut(order[e - start])
        {
            *slot = graphics;
            any |= graphics.style != 0;
        }
    }
    any.then_some(faces)
}

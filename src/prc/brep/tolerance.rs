//! How finely a body is cut into triangles, after Caly.Rendering.Scene3D's
//! `PrcBrepTolerance` (MIT): one chord tolerance for the whole body, so
//! that faces that share an edge agree on its points, and the caps that
//! keep a tiny tolerance on a huge body from making a mesh of billions.

use super::TopoBrepDataCompress;
use super::math::P3;

/// The chord tolerance as a part of the body's diagonal.
pub const RELATIVE_CHORD: f64 = 1.0 / 1000.0;

/// The largest angle between neighbouring normals (and between neighbouring
/// chords of a curve): 15 degrees.
pub const MAX_TURN_RADIANS: f64 = 15.0 * std::f64::consts::PI / 180.0;

/// Most segments of one edge.
pub const MAX_SAMPLES_PER_EDGE: usize = 1024;

/// Most triangles of one face.
pub const MAX_TRIANGLES_PER_FACE: usize = 65536;

/// The chord tolerance of a body: a thousandth of the diagonal of the box
/// of its vertices, or of the control points of its spline surfaces when
/// it has none (a body of untrimmed patches), never finer than the
/// tolerance the file gives (finer than the body's own accuracy only adds
/// triangles).
pub fn chord(brep: &TopoBrepDataCompress) -> f64 {
    let mut bounds: Option<(P3, P3)> = None;
    let add = |bounds: &mut Option<(P3, P3)>, v: P3| {
        // A point of nothing (a wide compressed point holds plain doubles).
        if !v.is_finite() {
            return;
        }
        *bounds = Some(match *bounds {
            None => (v, v),
            Some((lo, hi)) => (P3 { x: lo.x.min(v.x), y: lo.y.min(v.y), z: lo.z.min(v.z) }, P3 { x: hi.x.max(v.x), y: hi.y.max(v.y), z: hi.z.max(v.z) }),
        });
    };
    for &v in &brep.vertices {
        add(&mut bounds, v);
    }
    // The control points only for a body that has no vertex (untrimmed
    // patches): a net may reach far past its faces (a sheet 20,000 long
    // trimmed to a few millimetres, in one of Caly's samples), which would
    // make the whole body coarse.
    if bounds.is_none_or(|(lo, hi)| lo == hi) {
        for n in &brep.nurbs {
            for &v in &n.control_points {
                add(&mut bounds, v);
            }
        }
    }
    match bounds {
        None => brep.tolerance,
        Some((lo, hi)) => ((hi - lo).length() * RELATIVE_CHORD).max(brep.tolerance),
    }
}

//! Loops in a surface's parameters that cross themselves by a sliver: the
//! points of an edge that lies just off its patch are inverted to the
//! patch's border, a little past a corner and back, and the loop folds over
//! itself there. The triangulator refuses such a loop; the sliver is cut
//! out (the part of the loop between the two segments that cross, when it
//! is the small one). After Caly.Rendering.Scene3D's `PrcLoopRepair` (MIT).

use super::math::P3;

/// How many slivers one loop may have cut out, and how many points it may
/// have for the search (each costs a pass over every pair of its segments).
const MAX_CUTS: usize = 64;
const MAX_POINTS: usize = 1024;

/// Whether two segments of the loop that do not follow one another cross or
/// touch.
pub fn has_crossing(u: &[f64], v: &[f64]) -> bool {
    find_crossing(u, v).is_some()
}

/// Cuts out every sliver; false (the loop as it was, or with the slivers
/// cut so far) when a crossing's smaller part is more than `max_cut` of the
/// loop's area, or the loop is too long to search.
pub fn untangle(u: &mut Vec<f64>, v: &mut Vec<f64>, points: &mut Vec<P3>, max_cut: f64) -> bool {
    if u.len() > MAX_POINTS {
        return false;
    }
    for cut in 0..=MAX_CUTS {
        let Some((i, j)) = find_crossing(u, v) else { return true };
        if cut == MAX_CUTS {
            return false;
        }
        // The segments i -> i + 1 and j -> j + 1 cross at X: one part is X and
        // the points i + 1 .. j, the other X and j + 1 .. i (round the end).
        let n = u.len();
        let (xu, xv) = crossing(u, v, i, j);
        let inner = area(u, v, i + 1, j - i, xu, xv).abs();
        let outer = area(u, v, j + 1, n - (j - i), xu, xv).abs();
        let inner_is_small = inner <= outer;
        let small = if inner_is_small { inner } else { outer };
        let keep = if inner_is_small { n - (j - i) } else { j - i };
        if small > max_cut * (inner + outer) || keep < 3 {
            return false;
        }
        if inner_is_small {
            remove(u, v, points, i + 1, j - i);
        } else {
            // Only i + 1 .. j stay.
            remove(u, v, points, j + 1, n - j - 1);
            remove(u, v, points, 0, i + 1);
        }
    }
    false
}

fn remove(u: &mut Vec<f64>, v: &mut Vec<f64>, points: &mut Vec<P3>, start: usize, count: usize) {
    u.drain(start..start + count);
    v.drain(start..start + count);
    points.drain(start..start + count);
}

/// Twice the signed area of the polygon of the point (xu, xv) and `count`
/// points from `start`, round the end of the loop.
fn area(u: &[f64], v: &[f64], start: usize, count: usize, xu: f64, xv: f64) -> f64 {
    let n = u.len();
    let (mut sum, mut pu, mut pv) = (0.0, xu, xv);
    for k in 0..count {
        let a = (start + k) % n;
        sum += pu * v[a] - u[a] * pv;
        pu = u[a];
        pv = v[a];
    }
    sum + (pu * xv - xu * pv)
}

/// Where the segments i -> i + 1 and j -> j + 1 meet (the middle of their
/// overlap's ends when they are in line).
fn crossing(u: &[f64], v: &[f64], i: usize, j: usize) -> (f64, f64) {
    let n = u.len();
    let (i2, j2) = ((i + 1) % n, (j + 1) % n);
    let (ru, rv, su, sv) = (u[i2] - u[i], v[i2] - v[i], u[j2] - u[j], v[j2] - v[j]);
    let d = ru * sv - rv * su;
    if d == 0.0 {
        return ((u[i2] + u[j]) / 2.0, (v[i2] + v[j]) / 2.0);
    }
    let t = (((u[j] - u[i]) * sv - (v[j] - v[i]) * su) / d).clamp(0.0, 1.0);
    (u[i] + t * ru, v[i] + t * rv)
}

/// The first two segments (i < j) that do not follow one another and cross
/// or touch.
fn find_crossing(u: &[f64], v: &[f64]) -> Option<(usize, usize)> {
    let n = u.len();
    let same = |a: usize, b: usize| u[a] == u[b] && v[a] == v[b];
    for i in 0..n {
        let i2 = if i + 1 < n { i + 1 } else { 0 };
        let (min_u, max_u, min_v, max_v) = (u[i].min(u[i2]), u[i].max(u[i2]), v[i].min(v[i2]), v[i].max(v[i2]));
        for j in i + 2..n {
            let j2 = if j + 1 < n { j + 1 } else { 0 };
            if j2 == i || u[j].max(u[j2]) < min_u || u[j].min(u[j2]) > max_u || v[j].max(v[j2]) < min_v || v[j].min(v[j2]) > max_v {
                continue;
            }
            // Segments that meet at one point given twice (the triangulator
            // takes it as one) do not cross there.
            if same(i, j) || same(i, j2) || same(i2, j) || same(i2, j2) {
                continue;
            }
            if cross(u[i], v[i], u[i2], v[i2], u[j], v[j], u[j2], v[j2]) {
                return Some((i, j));
            }
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn cross(ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64, dx: f64, dy: f64) -> bool {
    let (o1, o2) = (orient(ax, ay, bx, by, cx, cy), orient(ax, ay, bx, by, dx, dy));
    let (o3, o4) = (orient(cx, cy, dx, dy, ax, ay), orient(cx, cy, dx, dy, bx, by));
    o1 * o2 <= 0.0 && o3 * o4 <= 0.0 && !(o1 == 0.0 && o2 == 0.0)
}

fn orient(ax: f64, ay: f64, bx: f64, by: f64, cx: f64, cy: f64) -> f64 {
    (bx - ax) * (cy - ay) - (by - ay) * (cx - ax)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sliver_is_cut_out() {
        // A square whose top edge pokes past its corner and back: (0,0) (4,0)
        // (4,4) (4.2,4.2) (3.9,4) (0,4).
        let mut u = vec![0.0, 4.0, 4.0, 4.2, 3.9, 0.0];
        let mut v = vec![0.0, 0.0, 4.1, 3.9, 4.0, 4.0];
        let mut p = vec![P3::ZERO; 6];
        assert!(has_crossing(&u, &v));
        assert!(untangle(&mut u, &mut v, &mut p, 0.1));
        assert!(!has_crossing(&u, &v));
        assert!(u.len() >= 4 && u.len() == p.len());
    }
}

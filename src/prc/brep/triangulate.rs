//! Triangulates a polygon with holes, with points inside it, in the plane:
//! a Delaunay triangulation of all the points in which every segment of the
//! loops is an edge, with the triangles outside the outer loop and inside
//! the holes left out. A port of Caly.Rendering.Scene3D's
//! `ConstrainedTriangulator` (MIT).
//!
//! The points are put in by incremental insertion with the flips that keep
//! the triangulation Delaunay; each segment of a loop that is not an edge
//! then is made one by flipping the edges that cross it (Sloan's method);
//! the triangles are told apart by how many segments of a loop one crosses
//! to reach them from outside. The tests of orientation and of the circle
//! are exact: a filter in double precision decides what it can, the rest
//! is decided in integers.
//!
//! It is reusable: its buffers are kept between calls.

use std::collections::{HashMap, VecDeque};

/// The points are put on a grid of this many steps across the unit square
/// (2^24), and the corners of the triangle that holds them all on it too,
/// `FAR` squares off: every exact test is then in integers that fit in 128
/// bits.
const GRID: f64 = 16_777_216.0;

/// How far the corners of the triangle that holds everything lie, in units
/// of the points' extent.
const FAR: f64 = 32.0;

#[derive(Default)]
pub struct Triangulator {
    x: Vec<f64>,
    y: Vec<f64>,
    ix: Vec<i64>,
    iy: Vec<i64>,
    seen: HashMap<(i64, i64), usize>,
    order: Vec<(u64, usize)>,
    canonical: Vec<usize>,
    vertex_triangle: Vec<i32>,
    /// Vertices of triangle t: 3t, 3t+1, 3t+2 (counter-clockwise).
    tv: Vec<usize>,
    /// Neighbour across the edge from vertex k to vertex k+1 of triangle
    /// t, or -1.
    tn: Vec<i32>,
    /// Whether that edge is a segment of a loop.
    tc: Vec<bool>,
    triangle_count: usize,
    /// The points of the caller, plus three of the super-triangle.
    point_count: usize,
    steps: usize,
    max_steps: usize,
    last_triangle: usize,
    exhausted: bool,
}

impl Triangulator {
    /// The corners of the triangle that holds all the points are numbered
    /// from here.
    fn sup(&self) -> usize {
        self.point_count
    }

    /// `points`: x, y pairs, the loops first, each as consecutive points
    /// that close on the first; then the free points. `loop_starts`: the
    /// index of the first point of each loop, then one more entry: where the
    /// free points start. The first loop is the outer one; the others are
    /// holes. `max_steps` bounds the work. The triangles are index triples
    /// into the points, counter-clockwise. False when the loops cross each
    /// other or themselves, or the work exceeded `max_steps`.
    pub fn triangulate(&mut self, points: &[f64], loop_starts: &[usize], loop_count: usize, point_count: usize, max_steps: usize, triangles: &mut Vec<usize>) -> bool {
        triangles.clear();
        if loop_count < 1 || loop_starts.len() < loop_count + 1 || point_count < 3 || points.len() < 2 * point_count {
            return false;
        }
        self.max_steps = max_steps;
        self.steps = 0;
        self.exhausted = false;
        self.load(points, point_count);
        if !self.insert() {
            return false;
        }
        for l in 0..loop_count {
            let (start, end) = (loop_starts[l], loop_starts[l + 1]);
            if end > point_count || end < start + 3 {
                return false;
            }
            for i in start..end {
                let a = self.canonical[i];
                let b = self.canonical[if i + 1 < end { i + 1 } else { start }];
                if !self.insert_segment(a, b) {
                    return false;
                }
            }
        }
        if !self.legalize() {
            return false;
        }
        self.carve(triangles);
        !self.exhausted
    }

    fn step(&mut self) -> bool {
        self.steps += 1;
        if self.steps > self.max_steps {
            self.exhausted = true;
            return false;
        }
        true
    }

    // ---- set-up

    /// Copies the points, scaled into the unit square, finds the points that
    /// coincide, and makes the triangle that holds them all.
    fn load(&mut self, points: &[f64], point_count: usize) {
        self.point_count = point_count;
        let capacity = point_count + 3;
        self.x.resize(capacity, 0.0);
        self.y.resize(capacity, 0.0);
        self.ix.resize(capacity, 0);
        self.iy.resize(capacity, 0);
        self.canonical.resize(capacity, 0);
        self.vertex_triangle.resize(capacity, -1);
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for i in 0..point_count {
            let (x, y) = (points[2 * i], points[2 * i + 1]);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
            min_y = min_y.min(y);
            max_y = max_y.max(y);
        }
        // Into the unit square, on the grid: every coordinate is then an
        // integer number of steps, which the exact tests use, and the double
        // filter sees the same values.
        let extent = (max_x - min_x).max(max_y - min_y).max(1e-300);
        let snap = |v: f64| if v.is_finite() { v.clamp(0.0, GRID) as i64 } else { 0 };
        for i in 0..point_count {
            self.ix[i] = snap(((points[2 * i] - min_x) / extent * GRID).round());
            self.iy[i] = snap(((points[2 * i + 1] - min_y) / extent * GRID).round());
            self.x[i] = self.ix[i] as f64 / GRID;
            self.y[i] = self.iy[i] as f64 / GRID;
            self.canonical[i] = i;
            self.vertex_triangle[i] = -1;
        }
        // Points on the same step of the grid are one point.
        self.seen.clear();
        for i in 0..point_count {
            let key = (self.ix[i], self.iy[i]);
            match self.seen.get(&key) {
                Some(&first) => self.canonical[i] = first,
                None => {
                    self.seen.insert(key, i);
                }
            }
        }
        // The triangle that holds all the points, its corners on the grid.
        let corners = [(-FAR, -FAR), (FAR + 1.0, -FAR), (0.5, FAR)];
        let sup = self.sup();
        for (s, &(cx, cy)) in corners.iter().enumerate() {
            self.ix[sup + s] = (cx * GRID) as i64;
            self.iy[sup + s] = (cy * GRID) as i64;
            self.x[sup + s] = self.ix[sup + s] as f64 / GRID;
            self.y[sup + s] = self.iy[sup + s] as f64 / GRID;
            self.canonical[sup + s] = sup + s;
            self.vertex_triangle[sup + s] = -1;
        }
        self.tv.clear();
        self.tn.clear();
        self.tc.clear();
        self.triangle_count = 0;
        self.new_triangle(sup, sup + 1, sup + 2, -1, -1, -1);
        self.last_triangle = 0;
    }

    fn new_triangle(&mut self, a: usize, b: usize, c: usize, nab: i32, nbc: i32, nca: i32) -> usize {
        let t = self.triangle_count;
        self.triangle_count += 1;
        self.tv.extend([0, 0, 0]);
        self.tn.extend([-1, -1, -1]);
        self.tc.extend([false, false, false]);
        self.set(t, a, b, c, nab, nbc, nca, false, false, false);
        t
    }

    #[allow(clippy::too_many_arguments)]
    fn set(&mut self, t: usize, a: usize, b: usize, c: usize, nab: i32, nbc: i32, nca: i32, cab: bool, cbc: bool, cca: bool) {
        self.tv[3 * t] = a;
        self.tv[3 * t + 1] = b;
        self.tv[3 * t + 2] = c;
        self.tn[3 * t] = nab;
        self.tn[3 * t + 1] = nbc;
        self.tn[3 * t + 2] = nca;
        self.tc[3 * t] = cab;
        self.tc[3 * t + 1] = cbc;
        self.tc[3 * t + 2] = cca;
        self.vertex_triangle[a] = t as i32;
        self.vertex_triangle[b] = t as i32;
        self.vertex_triangle[c] = t as i32;
    }

    // ---- predicates

    /// The sign of twice the area of the triangle a, b, c: positive when it
    /// is counter-clockwise.
    fn orient(&self, a: usize, b: usize, c: usize) -> i32 {
        let (acx, acy) = (self.x[a] - self.x[c], self.y[a] - self.y[c]);
        let (bcx, bcy) = (self.x[b] - self.x[c], self.y[b] - self.y[c]);
        let (left, right) = (acx * bcy, acy * bcx);
        let det = left - right;
        let bound = 3.330_669_073_875_471_6e-16 * (left.abs() + right.abs());
        if det > bound {
            return 1;
        }
        if -det > bound {
            return -1;
        }
        let (acx, acy) = (self.ix[a] - self.ix[c], self.iy[a] - self.iy[c]);
        let (bcx, bcy) = (self.ix[b] - self.ix[c], self.iy[b] - self.iy[c]);
        (i128::from(acx) * i128::from(bcy) - i128::from(acy) * i128::from(bcx)).signum() as i32
    }

    /// Positive when d is inside the circle through the counter-clockwise
    /// triangle a, b, c; negative outside; zero on it.
    fn in_circle(&self, a: usize, b: usize, c: usize, d: usize) -> i32 {
        let (adx, ady) = (self.x[a] - self.x[d], self.y[a] - self.y[d]);
        let (bdx, bdy) = (self.x[b] - self.x[d], self.y[b] - self.y[d]);
        let (cdx, cdy) = (self.x[c] - self.x[d], self.y[c] - self.y[d]);
        let (bdxcdy, cdxbdy, alift) = (bdx * cdy, cdx * bdy, adx * adx + ady * ady);
        let (cdxady, adxcdy, blift) = (cdx * ady, adx * cdy, bdx * bdx + bdy * bdy);
        let (adxbdy, bdxady, clift) = (adx * bdy, bdx * ady, cdx * cdx + cdy * cdy);
        let det = alift * (bdxcdy - cdxbdy) + blift * (cdxady - adxcdy) + clift * (adxbdy - bdxady);
        let permanent = (bdxcdy.abs() + cdxbdy.abs()) * alift + (cdxady.abs() + adxcdy.abs()) * blift + (adxbdy.abs() + bdxady.abs()) * clift;
        let bound = 1.110_223_024_625_157_7e-15 * permanent;
        if det > bound {
            return 1;
        }
        if -det > bound {
            return -1;
        }
        self.grid_in_circle(a, b, c, d)
    }

    /// The circle test on the grid, in 128-bit integers.
    fn grid_in_circle(&self, a: usize, b: usize, c: usize, d: usize) -> i32 {
        let w = |i: usize, j: usize| (i128::from(self.ix[i] - self.ix[j]), i128::from(self.iy[i] - self.iy[j]));
        let ((adx, ady), (bdx, bdy), (cdx, cdy)) = (w(a, d), w(b, d), w(c, d));
        let (alift, blift, clift) = (adx * adx + ady * ady, bdx * bdx + bdy * bdy, cdx * cdx + cdy * cdy);
        let det = alift * (bdx * cdy - cdx * bdy) + blift * (cdx * ady - adx * cdy) + clift * (adx * bdy - bdx * ady);
        det.signum() as i32
    }

    // ---- incremental insertion

    fn insert(&mut self) -> bool {
        // The points in an order that keeps neighbours together (a Morton
        // curve), so that each is found by a short walk from the last.
        self.order.clear();
        for i in 0..self.point_count {
            if self.canonical[i] == i {
                let mx = (self.x[i] * 65535.0).clamp(0.0, 65535.0) as u32;
                let my = (self.y[i] * 65535.0).clamp(0.0, 65535.0) as u32;
                self.order.push((morton(mx, my), i));
            }
        }
        self.order.sort_by_key(|&(k, _)| k);
        let order = std::mem::take(&mut self.order);
        let mut ok = true;
        for &(_, index) in &order {
            if !self.step() || !self.insert_point(index) {
                ok = false;
                break;
            }
        }
        self.order = order;
        ok
    }

    /// The triangle that holds the point, by a walk from the last one
    /// found, and where it lies on it: -1 inside, 0–2 on that edge, 3–5 on
    /// that vertex (minus 3).
    fn locate(&mut self, p: usize) -> Option<(usize, i32)> {
        let mut t = self.last_triangle;
        let limit = 3 * self.triangle_count + 16;
        for _ in 0..limit {
            let (a, b, c) = (self.tv[3 * t], self.tv[3 * t + 1], self.tv[3 * t + 2]);
            let (o0, o1, o2) = (self.orient(a, b, p), self.orient(b, c, p), self.orient(c, a, p));
            let next = if o0 < 0 {
                self.tn[3 * t]
            } else if o1 < 0 {
                self.tn[3 * t + 1]
            } else if o2 < 0 {
                self.tn[3 * t + 2]
            } else {
                let place = if o0 == 0 && o1 == 0 {
                    4
                } else if o1 == 0 && o2 == 0 {
                    5
                } else if o2 == 0 && o0 == 0 {
                    3
                } else if o0 == 0 {
                    0
                } else if o1 == 0 {
                    1
                } else if o2 == 0 {
                    2
                } else {
                    -1
                };
                self.last_triangle = t;
                return Some((t, place));
            };
            if next < 0 {
                break;
            }
            t = next as usize;
        }
        None
    }

    fn insert_point(&mut self, p: usize) -> bool {
        let Some((t, place)) = self.locate(p) else { return false };
        if place >= 3 {
            // The point is at a vertex already: it is the same point.
            self.canonical[p] = self.tv[3 * t + (place - 3) as usize];
            return true;
        }
        let (a, b, c) = (self.tv[3 * t], self.tv[3 * t + 1], self.tv[3 * t + 2]);
        if place < 0 {
            // Inside: three triangles around the point.
            let (nab, nbc, nca) = (self.tn[3 * t], self.tn[3 * t + 1], self.tn[3 * t + 2]);
            let (cab, cbc, cca) = (self.tc[3 * t], self.tc[3 * t + 1], self.tc[3 * t + 2]);
            let t1 = self.new_triangle(b, c, p, nbc, -1, -1);
            let t2 = self.new_triangle(c, a, p, nca, -1, -1);
            self.set(t, a, b, p, nab, t1 as i32, t2 as i32, cab, false, false);
            self.set(t1, b, c, p, nbc, t2 as i32, t as i32, cbc, false, false);
            self.set(t2, c, a, p, nca, t as i32, t1 as i32, cca, false, false);
            if !self.relink(nbc, c, b, t1 as i32) || !self.relink(nca, a, c, t2 as i32) {
                return false;
            }
            self.vertex_triangle[p] = t as i32;
            return self.legalize_around(p, &[t, t1, t2]);
        }
        // On an edge: the two triangles that share it are each cut in two.
        let e = place as usize;
        let (v0, v1, v2) = (self.tv[3 * t + e], self.tv[3 * t + (e + 1) % 3], self.tv[3 * t + (e + 2) % 3]);
        let across = self.tn[3 * t + e];
        let (outer1, outer2) = (self.tn[3 * t + (e + 1) % 3], self.tn[3 * t + (e + 2) % 3]);
        let (segment, seg1, seg2) = (self.tc[3 * t + e], self.tc[3 * t + (e + 1) % 3], self.tc[3 * t + (e + 2) % 3]);
        if across < 0 {
            return false;
        }
        let across = across as usize;
        let Some(j) = self.slot_of(across, v1, v0) else { return false };
        let d = self.tv[3 * across + (j + 2) % 3];
        let (outer_u1, outer_u2) = (self.tn[3 * across + (j + 1) % 3], self.tn[3 * across + (j + 2) % 3]);
        let (seg_u1, seg_u2) = (self.tc[3 * across + (j + 1) % 3], self.tc[3 * across + (j + 2) % 3]);
        // t = (v0, v1, v2) becomes (v0, p, v2) and (p, v1, v2); across = (v1,
        // v0, d) becomes (v1, p, d) and (p, v0, d).
        let t_new = self.new_triangle(p, v1, v2, -1, -1, -1);
        let u_new = self.new_triangle(p, v0, d, -1, -1, -1);
        self.set(t, v0, p, v2, u_new as i32, t_new as i32, outer2, segment, false, seg2);
        self.set(t_new, p, v1, v2, across as i32, outer1, t as i32, segment, seg1, false);
        self.set(across, v1, p, d, t_new as i32, u_new as i32, outer_u2, segment, false, seg_u2);
        self.set(u_new, p, v0, d, t as i32, outer_u1, across as i32, segment, seg_u1, false);
        if !self.relink(outer1, v2, v1, t_new as i32) || !self.relink(outer_u1, d, v0, u_new as i32) {
            return false;
        }
        self.vertex_triangle[p] = t as i32;
        self.legalize_around(p, &[t, t_new, across, u_new])
    }

    /// The slot (0–2) of the edge of triangle t that runs from vertex a to
    /// vertex b.
    fn slot_of(&self, t: usize, a: usize, b: usize) -> Option<usize> {
        (0..3).find(|&k| self.tv[3 * t + k] == a && self.tv[3 * t + (k + 1) % 3] == b)
    }

    /// Points the edge of triangle t that runs from a to b at a new
    /// neighbour. False when the triangulation lost a link.
    fn relink(&mut self, t: i32, a: usize, b: usize, neighbour: i32) -> bool {
        if t < 0 {
            return true;
        }
        match self.slot_of(t as usize, a, b) {
            Some(k) => {
                self.tn[3 * t as usize + k] = neighbour;
                true
            }
            None => false,
        }
    }

    /// Flips the edges opposite a point just put in, and the edges that this
    /// makes wrong in turn, until the triangulation is Delaunay again.
    fn legalize_around(&mut self, p: usize, triangles: &[usize]) -> bool {
        let mut stack: Vec<usize> = triangles.to_vec();
        while let Some(t) = stack.pop() {
            let Some(k) = (0..3).find(|&k| self.tv[3 * t + k] == p) else { continue };
            // The edge opposite p runs from vertex k+1 to vertex k+2.
            let slot = (k + 1) % 3;
            let u = self.tn[3 * t + slot];
            if u < 0 || self.tc[3 * t + slot] {
                continue;
            }
            let u = u as usize;
            let (a, b) = (self.tv[3 * t + slot], self.tv[3 * t + (slot + 1) % 3]);
            let Some(j) = self.slot_of(u, b, a) else { return false };
            let d = self.tv[3 * u + (j + 2) % 3];
            if self.in_circle(a, b, p, d) > 0 {
                if !self.step() || !self.flip(t, slot) {
                    return false;
                }
                stack.push(t);
                stack.push(u);
            }
        }
        true
    }

    /// Replaces the edge in slot i of triangle t, from a to b, by the one
    /// between the vertices opposite it: t = (a, b, c) and its neighbour u =
    /// (b, a, d) become (c, a, d) and (d, b, c).
    fn flip(&mut self, t: usize, i: usize) -> bool {
        let (a, b, c) = (self.tv[3 * t + i], self.tv[3 * t + (i + 1) % 3], self.tv[3 * t + (i + 2) % 3]);
        let u = self.tn[3 * t + i];
        if u < 0 {
            return false;
        }
        let u = u as usize;
        let Some(j) = self.slot_of(u, b, a) else { return false };
        let d = self.tv[3 * u + (j + 2) % 3];
        let (n_bc, n_ca) = (self.tn[3 * t + (i + 1) % 3], self.tn[3 * t + (i + 2) % 3]);
        let (n_ad, n_db) = (self.tn[3 * u + (j + 1) % 3], self.tn[3 * u + (j + 2) % 3]);
        let (c_bc, c_ca) = (self.tc[3 * t + (i + 1) % 3], self.tc[3 * t + (i + 2) % 3]);
        let (c_ad, c_db) = (self.tc[3 * u + (j + 1) % 3], self.tc[3 * u + (j + 2) % 3]);
        self.set(t, c, a, d, n_ca, n_ad, u as i32, c_ca, c_ad, false);
        self.set(u, d, b, c, n_db, n_bc, t as i32, c_db, c_bc, false);
        self.relink(n_ad, d, a, t as i32) && self.relink(n_bc, c, b, u as i32)
    }

    // ---- the segments of the loops

    /// Whether the edge from a to b is in the triangulation, and if so in
    /// which triangle and slot.
    fn find_edge(&self, a: usize, b: usize) -> Option<(usize, usize)> {
        let start = self.vertex_triangle[a];
        if start < 0 {
            return None;
        }
        let start = start as usize;
        // Round the vertex one way, and if the fan is open (at the
        // super-triangle's rim) the other way too.
        for direction in 0..2 {
            let mut t = start;
            for _ in 0..self.triangle_count + 3 {
                let k = self.index_of_vertex(t, a);
                if self.tv[3 * t + (k + 1) % 3] == b {
                    return Some((t, k));
                }
                if self.tv[3 * t + (k + 2) % 3] == b {
                    let u = self.tn[3 * t + (k + 2) % 3];
                    if u >= 0 {
                        return self.slot_of(u as usize, a, b).map(|s| (u as usize, s));
                    }
                }
                // Next triangle round a.
                let next = if direction == 0 { self.tn[3 * t + k] } else { self.tn[3 * t + (k + 2) % 3] };
                if next < 0 || next as usize == start {
                    break;
                }
                t = next as usize;
            }
        }
        None
    }

    fn index_of_vertex(&self, t: usize, v: usize) -> usize {
        if self.tv[3 * t] == v {
            0
        } else if self.tv[3 * t + 1] == v {
            1
        } else {
            2
        }
    }

    fn mark_segment(&mut self, t: usize, slot: usize) {
        self.tc[3 * t + slot] = true;
        let u = self.tn[3 * t + slot];
        if u >= 0 {
            let (a, b) = (self.tv[3 * t + (slot + 1) % 3], self.tv[3 * t + slot]);
            if let Some(s) = self.slot_of(u as usize, a, b) {
                self.tc[3 * u as usize + s] = true;
            }
        }
    }

    /// Makes the segment from a to b an edge, by flipping the edges it
    /// crosses, and marks it. A vertex that lies on the segment splits it in
    /// two. False when the segment crosses another segment of a loop.
    fn insert_segment(&mut self, mut a: usize, b: usize) -> bool {
        let mut end = b;
        while a != b {
            let Some(on) = self.insert_piece(a, end) else { return false };
            if let Some(v) = on {
                // The piece from a to that vertex first, then on from it to b.
                end = v;
                continue;
            }
            a = end;
            end = b;
        }
        true
    }

    /// Makes the segment from a to b an edge (Some(None)), or reports a
    /// vertex that lies on it (Some(Some(v))), which `insert_segment` splits
    /// it at.
    fn insert_piece(&mut self, a: usize, b: usize) -> Option<Option<usize>> {
        if !self.step() {
            return None;
        }
        if let Some((t, slot)) = self.find_edge(a, b) {
            self.mark_segment(t, slot);
            return Some(None);
        }
        // The edges the segment crosses, from a to b.
        let mut crossing = Vec::new();
        let on = self.collect(a, b, &mut crossing)?;
        if on.is_some() {
            return Some(on);
        }
        // Sloan: flip a crossing edge whose two triangles make a convex
        // quadrilateral; one that is not waits for its turn again.
        let mut queue: VecDeque<(usize, usize)> = crossing.iter().copied().collect();
        let crossed = crossing.len();
        let mut rounds = 0usize;
        while let Some((p, q)) = queue.pop_front() {
            rounds += 1;
            if !self.step() || rounds > 8 * (crossed + 4) * (crossed + 4) + 64 {
                return None;
            }
            // Flipped away already by a flip that made it into something
            // else: nothing crosses here any more.
            let Some((t, i)) = self.find_edge(p, q) else { continue };
            let u = self.tn[3 * t + i];
            if u < 0 {
                return None;
            }
            let u = u as usize;
            let c = self.tv[3 * t + (i + 2) % 3];
            let j = self.slot_of(u, q, p)?;
            let d = self.tv[3 * u + (j + 2) % 3];
            let (ocdp, ocdq) = (self.orient(c, d, p), self.orient(c, d, q));
            let convex = ocdp != 0 && ocdq != 0 && ocdp != ocdq && self.orient(p, q, c) != self.orient(p, q, d);
            if !convex {
                queue.push_back((p, q));
                continue;
            }
            if !self.flip(t, i) {
                return None;
            }
            if (c == a && d == b) || (c == b && d == a) {
                continue;
            }
            if self.crosses_strictly(a, b, c, d) {
                queue.push_back((c, d));
            }
        }
        let (t, slot) = self.find_edge(a, b)?;
        self.mark_segment(t, slot);
        Some(None)
    }

    fn crosses_strictly(&self, a: usize, b: usize, c: usize, d: usize) -> bool {
        let (oc, od) = (self.orient(a, b, c), self.orient(a, b, d));
        if oc == 0 || od == 0 || oc == od {
            return false;
        }
        let (oa, ob) = (self.orient(c, d, a), self.orient(c, d, b));
        oa != 0 && ob != 0 && oa != ob
    }

    /// The edges that the segment from a to b crosses, walking along it. A
    /// vertex that lies on the segment is returned (Some(Some(v))). None
    /// when it crosses a segment of a loop.
    fn collect(&mut self, a: usize, b: usize, crossing: &mut Vec<(usize, usize)>) -> Option<Option<usize>> {
        // The triangle round a that the segment leaves through.
        let start = self.vertex_triangle[a];
        if start < 0 {
            return None;
        }
        let start = start as usize;
        let mut found: Option<(usize, usize)> = None;
        for direction in 0..2 {
            if found.is_some() {
                break;
            }
            let mut current = start;
            for _ in 0..self.triangle_count + 3 {
                let k = self.index_of_vertex(current, a);
                let (x, y) = (self.tv[3 * current + (k + 1) % 3], self.tv[3 * current + (k + 2) % 3]);
                let (ox, oy) = (self.orient(a, x, b), self.orient(a, y, b));
                if ox == 0 && self.between(a, x, b) {
                    return Some(Some(x));
                }
                if oy == 0 && self.between(a, y, b) {
                    return Some(Some(y));
                }
                if ox > 0 && oy < 0 {
                    found = Some((current, (k + 1) % 3));
                    break;
                }
                let next = if direction == 0 { self.tn[3 * current + k] } else { self.tn[3 * current + (k + 2) % 3] };
                if next < 0 || next as usize == start {
                    break;
                }
                current = next as usize;
            }
        }
        let (mut t, mut slot) = found?;
        loop {
            if !self.step() {
                return None;
            }
            let (p, q) = (self.tv[3 * t + slot], self.tv[3 * t + (slot + 1) % 3]);
            if self.tc[3 * t + slot] {
                return None;
            }
            crossing.push((p, q));
            let u = self.tn[3 * t + slot];
            if u < 0 {
                return None;
            }
            let u = u as usize;
            let j = self.slot_of(u, q, p)?;
            let w = self.tv[3 * u + (j + 2) % 3];
            if w == b {
                return Some(None);
            }
            let ow = self.orient(a, b, w);
            if ow == 0 {
                crossing.clear();
                return Some(Some(w));
            }
            // The segment leaves u through the edge between w and the
            // endpoint on the other side.
            let op = self.orient(a, b, p);
            t = u;
            slot = if (ow > 0) == (op > 0) { self.slot_of(u, w, q)? } else { self.slot_of(u, p, w)? };
        }
    }

    /// Whether c lies strictly between a and b, which are in line with it.
    fn between(&self, a: usize, c: usize, b: usize) -> bool {
        let (abx, aby) = (self.x[b] - self.x[a], self.y[b] - self.y[a]);
        let (acx, acy) = (self.x[c] - self.x[a], self.y[c] - self.y[a]);
        let dot = abx * acx + aby * acy;
        dot > 0.0 && dot < abx * abx + aby * aby
    }

    // ---- the end

    /// Flips every edge that is not a segment and not Delaunay, until none
    /// is: what flipping to make the segments left behind.
    fn legalize(&mut self) -> bool {
        let mut stack: Vec<(usize, usize)> = Vec::new();
        for t in 0..self.triangle_count {
            for k in 0..3 {
                if self.tn[3 * t + k] > t as i32 && !self.tc[3 * t + k] {
                    stack.push((t, k));
                }
            }
        }
        while let Some((t, k)) = stack.pop() {
            let u = self.tn[3 * t + k];
            if u < 0 || self.tc[3 * t + k] {
                continue;
            }
            let u = u as usize;
            let (a, b, c) = (self.tv[3 * t + k], self.tv[3 * t + (k + 1) % 3], self.tv[3 * t + (k + 2) % 3]);
            let Some(j) = self.slot_of(u, b, a) else { return false };
            let d = self.tv[3 * u + (j + 2) % 3];
            if self.in_circle(a, b, c, d) > 0 {
                // Only a quadrilateral that is strictly convex can be flipped.
                if self.orient(c, a, d) <= 0 || self.orient(d, b, c) <= 0 {
                    continue;
                }
                if !self.step() || !self.flip(t, k) {
                    return false;
                }
                for s in 0..3 {
                    if self.tn[3 * t + s] >= 0 && !self.tc[3 * t + s] {
                        stack.push((t, s));
                    }
                    if self.tn[3 * u + s] >= 0 && !self.tc[3 * u + s] {
                        stack.push((u, s));
                    }
                }
            }
        }
        true
    }

    /// The triangles inside: those reached from outside across an odd
    /// number of segments (the outer loop, not a hole), without the ones
    /// that have a corner of the surrounding triangle.
    fn carve(&self, triangles: &mut Vec<usize>) {
        let sup = self.sup();
        let mut depth = vec![usize::MAX; self.triangle_count];
        let mut deque: VecDeque<usize> = VecDeque::new();
        for t in 0..self.triangle_count {
            if self.tv[3 * t] >= sup || self.tv[3 * t + 1] >= sup || self.tv[3 * t + 2] >= sup {
                depth[t] = 0;
                deque.push_back(t);
            }
        }
        // Crossing a segment costs one, anything else nothing: the triangles
        // are reached in the order of their depth.
        while let Some(t) = deque.pop_front() {
            for k in 0..3 {
                let u = self.tn[3 * t + k];
                if u < 0 {
                    continue;
                }
                let u = u as usize;
                let cost = usize::from(self.tc[3 * t + k]);
                if depth[t] + cost < depth[u] {
                    depth[u] = depth[t] + cost;
                    if cost == 0 {
                        deque.push_front(u);
                    } else {
                        deque.push_back(u);
                    }
                }
            }
        }
        for t in 0..self.triangle_count {
            if depth[t] != usize::MAX && depth[t] & 1 == 1 {
                triangles.extend_from_slice(&self.tv[3 * t..3 * t + 3]);
            }
        }
    }
}

fn morton(x: u32, y: u32) -> u64 {
    fn spread(v: u32) -> u64 {
        let mut w = u64::from(v);
        w = (w | (w << 16)) & 0x0000_FFFF_0000_FFFF;
        w = (w | (w << 8)) & 0x00FF_00FF_00FF_00FF;
        w = (w | (w << 4)) & 0x0F0F_0F0F_0F0F_0F0F;
        w = (w | (w << 2)) & 0x3333_3333_3333_3333;
        w = (w | (w << 1)) & 0x5555_5555_5555_5555;
        w
    }
    spread(x) | (spread(y) << 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(points: &[f64], t: &[usize]) -> f64 {
        t.chunks(3).map(|c| {
            let p = |i: usize| (points[2 * c[i]], points[2 * c[i] + 1]);
            let ((ax, ay), (bx, by), (cx, cy)) = (p(0), p(1), p(2));
            ((bx - ax) * (cy - ay) - (by - ay) * (cx - ax)) / 2.0
        }).sum()
    }

    #[test]
    fn a_square_with_a_hole_and_inner_points() {
        // Outer 4 × 4, a 1 × 1 hole in the middle, two free points.
        let pts = [0.0, 0.0, 4.0, 0.0, 4.0, 4.0, 0.0, 4.0, 1.5, 1.5, 2.5, 1.5, 2.5, 2.5, 1.5, 2.5, 0.5, 0.5, 3.5, 3.0];
        let mut t = Triangulator::default();
        let mut tri = Vec::new();
        assert!(t.triangulate(&pts, &[0, 4, 8], 2, 10, 100_000, &mut tri));
        let a = area(&pts, &tri);
        assert!((a - 15.0).abs() < 1e-9, "{a}");
        // Every triangle counter-clockwise.
        assert!(tri.chunks(3).all(|c| area(&pts, c) > 0.0));
    }

    #[test]
    fn a_concave_polygon_keeps_its_notch() {
        // An L: 6 corners, area 3.
        let pts = [0.0, 0.0, 2.0, 0.0, 2.0, 1.0, 1.0, 1.0, 1.0, 2.0, 0.0, 2.0];
        let mut t = Triangulator::default();
        let mut tri = Vec::new();
        assert!(t.triangulate(&pts, &[0, 6], 1, 6, 10_000, &mut tri));
        assert!((area(&pts, &tri) - 3.0).abs() < 1e-9);
        assert_eq!(tri.len(), 12);
    }

    #[test]
    fn crossing_loops_are_refused() {
        // A bow tie.
        let pts = [0.0, 0.0, 2.0, 2.0, 2.0, 0.0, 0.0, 2.0];
        let mut t = Triangulator::default();
        let mut tri = Vec::new();
        assert!(!t.triangulate(&pts, &[0, 4], 1, 4, 10_000, &mut tri));
    }
}

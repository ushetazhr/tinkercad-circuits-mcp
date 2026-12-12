//! Orthogonal A* router for breadboard wires.
//!
//! Wires run on a coarse grid (8 px by default) so every emitted segment is
//! horizontal or vertical, the way a real jumper looks. Component bodies are
//! hard obstacles; existing wires are soft costs so the router prefers to stay
//! off them instead of refusing to route.
//!
//! Turns are charged `TURN_COST` on top of the step cost, which makes the
//! search return the fewest-bend path among equal-length candidates. A* itself
//! stays optimal because the heuristic (Manhattan distance) never overestimates
//! the step cost.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

use crate::domain::circuit::{BoundingBox, Point};

pub const DEFAULT_CELL_PX: f64 = 8.0;
pub const DEFAULT_CLEARANCE_PX: f64 = 4.0;
/// Extra cost for a 90° bend, in grid steps.
pub const TURN_COST: u32 = 8;

const DIRS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
const NO_DIR: usize = 4;

/// A routing grid anchored at `origin` with `cell`-sized cells.
#[derive(Debug, Clone)]
pub struct Grid {
    pub origin: Point,
    pub cell: f64,
    pub cols: usize,
    pub rows: usize,
    blocked: Vec<bool>,
    soft: Vec<u32>,
}

impl Grid {
    pub fn new(origin: Point, width: f64, height: f64, cell: f64) -> Self {
        let cell = if cell.is_finite() && cell >= 2.0 {
            cell
        } else {
            DEFAULT_CELL_PX
        };
        let width = if width.is_finite() { width.max(cell) } else { cell };
        let height = if height.is_finite() { height.max(cell) } else { cell };
        let cols = ((width / cell).ceil() as usize).saturating_add(1).max(2);
        let rows = ((height / cell).ceil() as usize).saturating_add(1).max(2);
        Self {
            origin,
            cell,
            cols,
            rows,
            blocked: vec![false; cols * rows],
            soft: vec![0; cols * rows],
        }
    }

    pub fn idx(&self, c: i32, r: i32) -> Option<usize> {
        if c < 0 || r < 0 || c as usize >= self.cols || r as usize >= self.rows {
            return None;
        }
        Some(r as usize * self.cols + c as usize)
    }

    pub fn is_blocked(&self, c: i32, r: i32) -> bool {
        match self.idx(c, r) {
            Some(i) => self.blocked[i],
            None => true,
        }
    }

    pub fn soft_cost(&self, c: i32, r: i32) -> u32 {
        self.idx(c, r).map(|i| self.soft[i]).unwrap_or(0)
    }

    /// Mark every cell whose center falls inside `rect` grown by `pad`.
    pub fn block_rect(&mut self, rect: &BoundingBox, pad: f64) {
        let grown = rect.inflate(pad);
        let (c0, r0, c1, r1) = self.cell_range(&grown);
        for r in r0..=r1 {
            for c in c0..=c1 {
                if let Some(i) = self.idx(c, r) {
                    if grown.contains(self.center_of(c, r)) {
                        self.blocked[i] = true;
                    }
                }
            }
        }
    }

    /// Add `cost` to cells inside `rect`; crossing an existing wire is allowed
    /// but discouraged.
    pub fn add_soft_rect(&mut self, rect: &BoundingBox, cost: u32) {
        let (c0, r0, c1, r1) = self.cell_range(rect);
        for r in r0..=r1 {
            for c in c0..=c1 {
                if let Some(i) = self.idx(c, r) {
                    if rect.contains(self.center_of(c, r)) {
                        self.soft[i] = self.soft[i].saturating_add(cost);
                    }
                }
            }
        }
    }

    /// Inclusive cell range covering `rect`, clamped to the grid.
    fn cell_range(&self, rect: &BoundingBox) -> (i32, i32, i32, i32) {
        let c0 = clamp_i32(((rect.x - self.origin.x) / self.cell).floor(), self.cols);
        let r0 = clamp_i32(((rect.y - self.origin.y) / self.cell).floor(), self.rows);
        let c1 = clamp_i32(((rect.right() - self.origin.x) / self.cell).ceil(), self.cols);
        let r1 = clamp_i32(((rect.bottom() - self.origin.y) / self.cell).ceil(), self.rows);
        (c0, r0, c1.max(c0), r1.max(r0))
    }

    pub fn cell_of(&self, p: Point) -> (i32, i32) {
        let c = ((p.x - self.origin.x) / self.cell).round();
        let r = ((p.y - self.origin.y) / self.cell).round();
        (
            clamp_i32(c, self.cols),
            clamp_i32(r, self.rows),
        )
    }

    pub fn center_of(&self, c: i32, r: i32) -> Point {
        Point {
            x: self.origin.x + c as f64 * self.cell,
            y: self.origin.y + r as f64 * self.cell,
        }
    }
}

fn clamp_i32(value: f64, len: usize) -> i32 {
    let max = (len.saturating_sub(1)) as f64;
    if !value.is_finite() {
        return 0;
    }
    value.clamp(0.0, max) as i32
}

#[derive(Debug, Clone, Copy)]
struct Open {
    f: u32,
    g: u32,
    h: u32,
    seq: u32,
    c: i32,
    r: i32,
    dir: usize,
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.f == other.f && self.h == other.h && self.seq == other.seq
    }
}

impl Eq for Open {}

impl Ord for Open {
    fn cmp(&self, other: &Self) -> Ordering {
        // Reversed: BinaryHeap is a max-heap and A* wants the smallest f.
        other
            .f
            .cmp(&self.f)
            .then(other.h.cmp(&self.h))
            .then(other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for Open {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn manhattan(a: (i32, i32), b: (i32, i32)) -> u32 {
    (a.0 - b.0).unsigned_abs() + (a.1 - b.1).unsigned_abs()
}

/// Route from `start` to `goal` (grid cells) avoiding blocked cells.
///
/// `free` lists cells that stay passable even when an obstacle covers them —
/// used for the pads the wire must touch.
pub fn route(
    grid: &Grid,
    start: (i32, i32),
    goal: (i32, i32),
    free: &HashSet<(i32, i32)>,
) -> Option<Vec<(i32, i32)>> {
    if start == goal {
        return Some(vec![start]);
    }
    let passable = |c: i32, r: i32| -> bool {
        if grid.idx(c, r).is_none() {
            return false;
        }
        if (c, r) == start || (c, r) == goal || free.contains(&(c, r)) {
            return true;
        }
        !grid.is_blocked(c, r)
    };

    let cells = grid.cols * grid.rows;
    let states = cells * 5;
    let mut best = vec![u32::MAX; states];
    let mut parent = vec![usize::MAX; states];
    let start_idx = grid.idx(start.0, start.1)?;
    let start_state = start_idx * 5 + NO_DIR;
    best[start_state] = 0;

    let mut open: BinaryHeap<Open> = BinaryHeap::new();
    let h0 = manhattan(start, goal);
    open.push(Open {
        f: h0,
        g: 0,
        h: h0,
        seq: 0,
        c: start.0,
        r: start.1,
        dir: NO_DIR,
    });

    let mut seq = 0u32;
    let mut expansions = 0usize;
    let limit = states.saturating_mul(2).max(2_000);

    while let Some(node) = open.pop() {
        let state = grid.idx(node.c, node.r).map(|i| i * 5 + node.dir)?;
        if node.g > best[state] {
            continue;
        }
        if (node.c, node.r) == goal {
            return Some(reconstruct(grid, &parent, state));
        }
        expansions += 1;
        if expansions > limit {
            break;
        }
        for (nd, (dc, dr)) in DIRS.iter().enumerate() {
            let (nc, nr) = (node.c + dc, node.r + dr);
            if !passable(nc, nr) {
                continue;
            }
            let step = 1 + grid.soft_cost(nc, nr);
            let turn = if node.dir != NO_DIR && node.dir != nd {
                TURN_COST
            } else {
                0
            };
            let ng = node.g.saturating_add(step).saturating_add(turn);
            let nidx = match grid.idx(nc, nr) {
                Some(i) => i,
                None => continue,
            };
            let nstate = nidx * 5 + nd;
            if ng < best[nstate] {
                best[nstate] = ng;
                parent[nstate] = state;
                let h = manhattan((nc, nr), goal);
                seq += 1;
                open.push(Open {
                    f: ng.saturating_add(h),
                    g: ng,
                    h,
                    seq,
                    c: nc,
                    r: nr,
                    dir: nd,
                });
            }
        }
    }
    None
}

fn reconstruct(grid: &Grid, parent: &[usize], goal_state: usize) -> Vec<(i32, i32)> {
    let mut states = vec![goal_state];
    let mut cursor = goal_state;
    while parent[cursor] != usize::MAX {
        cursor = parent[cursor];
        states.push(cursor);
    }
    states.reverse();
    let mut cells: Vec<(i32, i32)> = Vec::with_capacity(states.len());
    for state in states {
        let cell = state / 5;
        let r = (cell / grid.cols) as i32;
        let c = (cell % grid.cols) as i32;
        if cells.last() != Some(&(c, r)) {
            cells.push((c, r));
        }
    }
    simplify(&cells)
}

/// Collapse runs of collinear cells into turn points.
pub fn simplify(cells: &[(i32, i32)]) -> Vec<(i32, i32)> {
    if cells.len() <= 2 {
        return cells.to_vec();
    }
    let mut out = Vec::with_capacity(cells.len());
    for window in cells.windows(3) {
        let (prev, cur, next) = (window[0], window[1], window[2]);
        let d1 = (cur.0 - prev.0, cur.1 - prev.1);
        let d2 = (next.0 - cur.0, next.1 - cur.1);
        if d1 != d2 {
            out.push(cur);
        }
    }
    if let Some(&first) = cells.first() {
        out.insert(0, first);
    }
    if let Some(&last) = cells.last() {
        out.push(last);
    }
    out
}

/// Number of 90° bends in a simplified path.
pub fn bends(path: &[(i32, i32)]) -> usize {
    path.len().saturating_sub(2)
}

pub fn path_to_points(grid: &Grid, path: &[(i32, i32)]) -> Vec<Point> {
    path.iter().map(|&(c, r)| grid.center_of(c, r)).collect()
}

pub fn path_length_px(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|pair| (pair[1].x - pair[0].x).abs() + (pair[1].y - pair[0].y).abs())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_grid(cols_px: f64, rows_px: f64) -> Grid {
        Grid::new(
            Point { x: 0.0, y: 0.0 },
            cols_px,
            rows_px,
            DEFAULT_CELL_PX,
        )
    }

    fn rect(x: f64, y: f64, w: f64, h: f64) -> BoundingBox {
        BoundingBox {
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn straight_route_is_two_waypoints() {
        let grid = empty_grid(200.0, 120.0);
        let path = route(&grid, (1, 5), (20, 5), &HashSet::new()).expect("path");
        assert_eq!(path.len(), 2, "a straight run needs no intermediate point");
        assert_eq!(path[0], (1, 5));
        assert_eq!(path[1], (20, 5));
        assert_eq!(bends(&path), 0);
    }

    #[test]
    fn turn_cost_prefers_a_single_bend_over_a_staircase() {
        let grid = empty_grid(200.0, 200.0);
        let path = route(&grid, (0, 0), (12, 7), &HashSet::new()).expect("path");
        assert_eq!(bends(&path), 1, "Manhattan-equal paths must not zig-zag");
    }

    #[test]
    fn every_segment_is_axis_aligned() {
        let grid = empty_grid(200.0, 200.0);
        let path = route(&grid, (2, 2), (17, 13), &HashSet::new()).expect("path");
        for pair in path.windows(2) {
            let dx = pair[1].0 - pair[0].0;
            let dy = pair[1].1 - pair[0].1;
            assert!(dx == 0 || dy == 0, "diagonal segment {:?}", pair);
        }
    }

    #[test]
    fn blocked_wall_forces_a_detour_that_never_enters_it() {
        let mut grid = empty_grid(240.0, 240.0);
        // Wall on column 10 from the top down to row 20; rows 21+ stay open.
        grid.block_rect(&rect(80.0, 0.0, 8.0, 168.0), 0.0);
        let path = route(&grid, (2, 2), (20, 2), &HashSet::new()).expect("detour");
        assert!(bends(&path) >= 2, "detour must turn: {:?}", path);
        for &(c, r) in &path {
            assert!(!grid.is_blocked(c, r), "path entered blocked cell {:?}", (c, r));
        }
        assert!(
            path.iter().any(|&(_, r)| r > 20),
            "path should pass below the wall: {:?}",
            path
        );
    }

    #[test]
    fn goal_inside_a_closed_box_is_unreachable() {
        let mut grid = empty_grid(200.0, 200.0);
        // Wall the eight neighbours of (10,10) shut, one tiny rect per cell.
        for (c, r) in [
            (9, 9),
            (10, 9),
            (11, 9),
            (9, 10),
            (11, 10),
            (9, 11),
            (10, 11),
            (11, 11),
        ] {
            let x = c as f64 * DEFAULT_CELL_PX;
            let y = r as f64 * DEFAULT_CELL_PX;
            grid.block_rect(&rect(x - 1.0, y - 1.0, 2.0, 2.0), 0.0);
        }
        assert!(route(&grid, (1, 1), (10, 10), &HashSet::new()).is_none());
    }

    #[test]
    fn pads_stay_reachable_through_free_cells() {
        let mut grid = empty_grid(240.0, 160.0);
        // The component body covers the pad the wire has to touch; the pad sits
        // on its right edge so exactly one escape cell stays open.
        grid.block_rect(&rect(20.0, 20.0, 60.0, 40.0), 2.0);
        let start = (10, 5);
        assert!(grid.is_blocked(start.0, start.1));
        assert!(!grid.is_blocked(11, 5), "escape cell must stay open");
        let mut free = HashSet::new();
        free.insert(start);
        let path = route(&grid, start, (22, 10), &free).expect("pad escape");
        assert_eq!(path[0], start);
    }

    #[test]
    fn soft_cost_is_added_and_saturates() {
        let mut grid = empty_grid(100.0, 100.0);
        grid.add_soft_rect(&rect(8.0, 8.0, 8.0, 8.0), 6);
        grid.add_soft_rect(&rect(8.0, 8.0, 8.0, 8.0), u32::MAX);
        assert_eq!(grid.soft_cost(1, 1), u32::MAX);
        assert_eq!(grid.soft_cost(0, 0), 0);
    }

    #[test]
    fn path_points_and_length_match_the_grid() {
        let grid = empty_grid(200.0, 120.0);
        let path = route(&grid, (0, 0), (10, 0), &HashSet::new()).expect("path");
        let points = path_to_points(&grid, &path);
        assert_eq!(points[0], Point { x: 0.0, y: 0.0 });
        assert_eq!(points[1], Point { x: 80.0, y: 0.0 });
        assert_eq!(path_length_px(&points), 80.0);
    }
}

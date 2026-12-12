//! Rectangle helpers shared by the router, the wire planner, and the linter.

use crate::domain::circuit::{BoundingBox, Point};

impl BoundingBox {
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    pub fn center(&self) -> Point {
        Point {
            x: self.x + self.width / 2.0,
            y: self.y + self.height / 2.0,
        }
    }

    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.x && p.x <= self.right() && p.y >= self.y && p.y <= self.bottom()
    }

    /// Grow the box by `pad` on every side. Negative padding shrinks.
    pub fn inflate(&self, pad: f64) -> BoundingBox {
        BoundingBox {
            x: self.x - pad,
            y: self.y - pad,
            width: (self.width + pad * 2.0).max(0.0),
            height: (self.height + pad * 2.0).max(0.0),
        }
    }

    pub fn intersects(&self, other: &BoundingBox) -> bool {
        self.x <= other.right()
            && other.x <= self.right()
            && self.y <= other.bottom()
            && other.y <= self.bottom()
    }

    pub fn from_points(a: Point, b: Point) -> BoundingBox {
        BoundingBox {
            x: a.x.min(b.x),
            y: a.y.min(b.y),
            width: (a.x - b.x).abs(),
            height: (a.y - b.y).abs(),
        }
    }

    pub fn union(&self, other: &BoundingBox) -> BoundingBox {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        BoundingBox {
            x,
            y,
            width: self.right().max(other.right()) - x,
            height: self.bottom().max(other.bottom()) - y,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> BoundingBox {
        BoundingBox {
            x,
            y,
            width: w,
            height: h,
        }
    }

    #[test]
    fn inflate_and_center_follow_the_box() {
        let boxed = rect(10.0, 20.0, 40.0, 20.0);
        assert_eq!(boxed.center(), Point { x: 30.0, y: 30.0 });
        let grown = boxed.inflate(5.0);
        assert_eq!((grown.x, grown.y), (5.0, 15.0));
        assert_eq!((grown.width, grown.height), (50.0, 30.0));
        let shrunk = boxed.inflate(-100.0);
        assert_eq!((shrunk.width, shrunk.height), (0.0, 0.0));
    }

    #[test]
    fn intersection_and_containment_are_inclusive_at_edges() {
        let a = rect(0.0, 0.0, 10.0, 10.0);
        let b = rect(10.0, 10.0, 10.0, 10.0);
        assert!(a.intersects(&b), "touching edges count as overlap");
        assert!(a.contains(Point { x: 10.0, y: 10.0 }));
        assert!(!a.contains(Point { x: 10.5, y: 5.0 }));
        assert!(!a.intersects(&rect(11.0, 11.0, 5.0, 5.0)));
    }

    #[test]
    fn union_covers_both_boxes() {
        let merged = rect(0.0, 0.0, 10.0, 10.0).union(&rect(20.0, 5.0, 10.0, 20.0));
        assert_eq!((merged.x, merged.y), (0.0, 0.0));
        assert_eq!((merged.right(), merged.bottom()), (30.0, 25.0));
    }
}

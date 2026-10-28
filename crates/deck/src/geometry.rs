//! Occlusion shape geometry.

/// Why a polygon is unusable.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PolygonError {
    /// Two edges cross or touch, or an edge has zero length.
    SelfIntersecting { edge_a: usize, edge_b: usize },
    /// Every point is on one line.
    NoArea,
}

type P = [f64; 2];

fn cross(o: P, a: P, b: P) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

fn on_segment(p: P, a: P, b: P) -> bool {
    p[0] >= a[0].min(b[0])
        && p[0] <= a[0].max(b[0])
        && p[1] >= a[1].min(b[1])
        && p[1] <= a[1].max(b[1])
}

/// True when the closed segments `ab` and `cd` share at least one point.
fn segments_touch(a: P, b: P, c: P, d: P) -> bool {
    let d1 = cross(c, d, a);
    let d2 = cross(c, d, b);
    let d3 = cross(a, b, c);
    let d4 = cross(a, b, d);
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    (d1 == 0.0 && on_segment(a, c, d))
        || (d2 == 0.0 && on_segment(b, c, d))
        || (d3 == 0.0 && on_segment(c, a, b))
        || (d4 == 0.0 && on_segment(d, a, b))
}

fn signed_area(points: &[P]) -> f64 {
    let n = points.len();
    let mut s = 0.0;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        s += a[0] * b[1] - b[0] * a[1];
    }
    s / 2.0
}

/// Checks that a polygon (at least three points) is simple: no edge crosses,
/// touches, or doubles back over another, and it encloses an area.
pub(crate) fn check_polygon(points: &[P]) -> Result<(), PolygonError> {
    let n = points.len();
    let edge = |i: usize| (points[i], points[(i + 1) % n]);
    for i in 0..n {
        let (a, b) = edge(i);
        if a == b {
            return Err(PolygonError::SelfIntersecting {
                edge_a: i,
                edge_b: i,
            });
        }
    }
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = edge(i);
            let (c, d) = edge(j);
            let adjacent = j == i + 1 || (i == 0 && j == n - 1);
            if adjacent {
                // Adjacent edges share one vertex; they may not overlap along
                // a line (the polygon doubling back).
                let (shared, other_a, other_b) = if j == i + 1 { (b, a, d) } else { (a, b, c) };
                if cross(shared, other_a, other_b) == 0.0 {
                    let v1 = [other_a[0] - shared[0], other_a[1] - shared[1]];
                    let v2 = [other_b[0] - shared[0], other_b[1] - shared[1]];
                    if v1[0] * v2[0] + v1[1] * v2[1] > 0.0 {
                        return Err(PolygonError::SelfIntersecting {
                            edge_a: i,
                            edge_b: j,
                        });
                    }
                }
                // A triangle's edges are all adjacent; other contacts are
                // impossible there.
                continue;
            }
            if segments_touch(a, b, c, d) {
                return Err(PolygonError::SelfIntersecting {
                    edge_a: i,
                    edge_b: j,
                });
            }
        }
    }
    if signed_area(points) == 0.0 {
        return Err(PolygonError::NoArea);
    }
    Ok(())
}

/// True when the rectangle overlaps the image `[0, w] × [0, h]` with a
/// positive area.
pub(crate) fn rect_overlaps(x: f64, y: f64, w: f64, h: f64, iw: f64, ih: f64) -> bool {
    x < iw && x + w > 0.0 && y < ih && y + h > 0.0
}

/// True when the ellipse with bounding box (x, y, w, h) overlaps the image
/// with a positive area.
pub(crate) fn ellipse_overlaps(x: f64, y: f64, w: f64, h: f64, iw: f64, ih: f64) -> bool {
    let (rx, ry) = (w / 2.0, h / 2.0);
    let (cx, cy) = (x + rx, y + ry);
    let px = cx.clamp(0.0, iw);
    let py = cy.clamp(0.0, ih);
    let dx = (px - cx) / rx;
    let dy = (py - cy) / ry;
    dx * dx + dy * dy < 1.0
}

/// True when the (simple) polygon overlaps the image with a positive area.
pub(crate) fn polygon_overlaps(points: &[P], iw: f64, ih: f64) -> bool {
    // Sutherland–Hodgman clipping against the image rectangle.
    let mut poly: Vec<P> = points.to_vec();
    let edges: [(usize, f64, bool); 4] = [
        (0, 0.0, true),
        (0, iw, false),
        (1, 0.0, true),
        (1, ih, false),
    ];
    for (axis, value, keep_greater) in edges {
        let inside = |p: &P| {
            if keep_greater {
                p[axis] >= value
            } else {
                p[axis] <= value
            }
        };
        let mut out = Vec::new();
        for i in 0..poly.len() {
            let cur = poly[i];
            let prev = poly[(i + poly.len() - 1) % poly.len()];
            let (ci, pi) = (inside(&cur), inside(&prev));
            if ci != pi {
                let t = (value - prev[axis]) / (cur[axis] - prev[axis]);
                out.push([
                    prev[0] + t * (cur[0] - prev[0]),
                    prev[1] + t * (cur[1] - prev[1]),
                ]);
            }
            if ci {
                out.push(cur);
            }
        }
        poly = out;
        if poly.is_empty() {
            return false;
        }
    }
    signed_area(&poly).abs() > 0.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygons() {
        let square = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        assert_eq!(check_polygon(&square), Ok(()));
        let concave = [
            [0.0, 0.0],
            [10.0, 0.0],
            [5.0, 3.0],
            [10.0, 10.0],
            [0.0, 10.0],
        ];
        assert_eq!(check_polygon(&concave), Ok(()));
        let bowtie = [[0.0, 0.0], [10.0, 10.0], [10.0, 0.0], [0.0, 10.0]];
        assert!(matches!(
            check_polygon(&bowtie),
            Err(PolygonError::SelfIntersecting { .. })
        ));
        let line = [[0.0, 0.0], [5.0, 5.0], [10.0, 10.0]];
        assert!(check_polygon(&line).is_err());
        let dup = [[0.0, 0.0], [0.0, 0.0], [10.0, 0.0], [0.0, 10.0]];
        assert!(check_polygon(&dup).is_err());
        // A vertex touching a non-adjacent edge.
        let touch = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [5.0, 0.0],
            [0.0, 10.0],
        ];
        assert!(check_polygon(&touch).is_err());
        // Doubling back along an edge.
        let back = [[0.0, 0.0], [10.0, 0.0], [5.0, 0.0], [5.0, 5.0]];
        assert!(check_polygon(&back).is_err());
    }

    #[test]
    fn overlap() {
        assert!(rect_overlaps(-5.0, -5.0, 10.0, 10.0, 100.0, 100.0));
        assert!(!rect_overlaps(-10.0, 0.0, 10.0, 10.0, 100.0, 100.0)); // touches the edge only
        assert!(!rect_overlaps(100.0, 0.0, 10.0, 10.0, 100.0, 100.0));
        // Bounding box overlaps the corner but the ellipse does not.
        assert!(!ellipse_overlaps(-10.0, -10.0, 11.0, 11.0, 100.0, 100.0));
        assert!(ellipse_overlaps(-10.0, -10.0, 30.0, 30.0, 100.0, 100.0));
        assert!(ellipse_overlaps(40.0, 40.0, 10.0, 10.0, 100.0, 100.0));
        let tri_out = [[-10.0, -10.0], [-1.0, -10.0], [-10.0, -1.0]];
        assert!(!polygon_overlaps(&tri_out, 100.0, 100.0));
        let tri_in = [[-10.0, -10.0], [20.0, -10.0], [-10.0, 20.0]];
        assert!(polygon_overlaps(&tri_in, 100.0, 100.0));
        let big = [
            [-10.0, -10.0],
            [500.0, -10.0],
            [500.0, 500.0],
            [-10.0, 500.0],
        ];
        assert!(polygon_overlaps(&big, 100.0, 100.0));
    }
}

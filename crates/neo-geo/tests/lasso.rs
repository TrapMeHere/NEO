//! 套索选择：只命中完全包含在多边形内的对象（相交不算）。

use neo_geo::WorldPoint;
use neo_geo::geometry::way_contained_by_polygon;

fn polygon(points: &[(f64, f64)]) -> Vec<WorldPoint> {
    points.iter().map(|(x, y)| WorldPoint::new(*x, *y)).collect()
}

fn square(size: f64) -> Vec<WorldPoint> {
    polygon(&[(0.0, 0.0), (size, 0.0), (size, size), (0.0, size)])
}

#[test]
fn way_fully_inside_the_lasso_matches() {
    let lasso = square(10.0);
    assert!(way_contained_by_polygon(
        &polygon(&[(2.0, 2.0), (8.0, 8.0)]),
        &lasso
    ));
}

#[test]
fn way_crossing_the_boundary_does_not_match() {
    let lasso = square(10.0);
    // 两端都在外、穿过套索：不相交不选，现在也不选。
    assert!(!way_contained_by_polygon(
        &polygon(&[(-5.0, 5.0), (15.0, 5.0)]),
        &lasso
    ));
    // 一端在内、一端在外：同样不算完全包含。
    assert!(!way_contained_by_polygon(
        &polygon(&[(5.0, 5.0), (15.0, 5.0)]),
        &lasso
    ));
}

#[test]
fn way_outside_does_not_match() {
    let lasso = square(10.0);
    assert!(!way_contained_by_polygon(
        &polygon(&[(-5.0, -5.0), (-1.0, -1.0)]),
        &lasso
    ));
    assert!(!way_contained_by_polygon(
        &polygon(&[(20.0, 20.0), (30.0, 30.0)]),
        &lasso
    ));
}

#[test]
fn concave_lasso_rejects_a_chord_that_leaves_the_polygon() {
    // U 形套索：两个端点都在内部，但直连的线段会跨出凹口。
    let lasso = polygon(&[
        (0.0, 0.0),
        (10.0, 0.0),
        (10.0, 10.0),
        (7.0, 10.0),
        (7.0, 3.0),
        (3.0, 3.0),
        (3.0, 10.0),
        (0.0, 10.0),
    ]);
    assert!(
        way_contained_by_polygon(&polygon(&[(1.0, 1.0), (9.0, 1.0)]), &lasso),
        "这条横线完全在 U 形内部，应该被选中"
    );
    // 真正跨出凹口的弦（从左侧柱到右侧柱，直线穿过凹口上方的空缺区域）。
    assert!(!way_contained_by_polygon(
        &polygon(&[(1.0, 8.0), (9.0, 8.0)]),
        &lasso
    ));
}

#[test]
fn closed_way_enclosing_the_lasso_does_not_match() {
    let lasso = square(10.0);
    // 一个把套索整个包住的闭合 way：顶点全在外，不算包含。
    let ring = polygon(&[
        (-5.0, -5.0),
        (-5.0, 15.0),
        (15.0, 15.0),
        (15.0, -5.0),
        (-5.0, -5.0),
    ]);
    assert!(!way_contained_by_polygon(&ring, &lasso));
}

#[test]
fn degenerate_lasso_never_matches() {
    let lasso = polygon(&[(0.0, 0.0), (10.0, 0.0)]);
    assert!(!way_contained_by_polygon(
        &polygon(&[(2.0, 2.0), (8.0, 8.0)]),
        &lasso
    ));
    assert!(!way_contained_by_polygon(&[], &square(10.0)));
}

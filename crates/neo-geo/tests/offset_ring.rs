//! 平行偏移的几何正确性：真平行（等距）、闭合环保持闭合、退化时拒绝。

use neo_geo::WorldPoint;
use neo_geo::geometry::{offset_polyline_into, parallel_offset_ring, point_segment_distance, signed_area};

fn ring(points: &[(f64, f64)]) -> Vec<WorldPoint> {
    points.iter().map(|(x, y)| WorldPoint::new(*x, *y)).collect()
}

fn regular_polygon(center: (f64, f64), radius: f64, sides: usize) -> Vec<WorldPoint> {
    let mut out = Vec::with_capacity(sides + 1);
    for index in 0..sides {
        let angle = std::f64::consts::TAU * index as f64 / sides as f64;
        out.push(WorldPoint::new(
            center.0 + radius * angle.cos(),
            center.1 + radius * angle.sin(),
        ));
    }
    out.push(out[0]);
    out
}

#[test]
fn square_ring_offsets_by_a_constant_distance_and_stays_closed() {
    // CCW 正方形，边长 10。
    let square = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]);
    assert!(signed_area(&square) > 0.0, "test fixture must be CCW");

    let inward = parallel_offset_ring(&square, 2.0, false).expect("inward offset");
    assert_eq!(inward.first(), inward.last(), "偏移后的环必须闭合");
    // 边长 10 - 2*2 = 6。
    assert!(
        (signed_area(&inward) - 36.0).abs() < 1e-6,
        "area {}",
        signed_area(&inward)
    );

    let outward = parallel_offset_ring(&square, 2.0, true).expect("outward offset");
    assert_eq!(outward.first(), outward.last());
    // 边长 10 + 2*2 = 14。
    assert!(
        (signed_area(&outward) - 196.0).abs() < 1e-6,
        "area {}",
        signed_area(&outward)
    );
}

#[test]
fn ring_offset_edges_are_exactly_parallel() {
    let square = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]);
    let offset = parallel_offset_ring(&square, 1.5, true).unwrap();
    // 每条新边的中点，到对应原边的垂距都必须是 1.5，方向也必须一致。
    for index in 0..square.len() - 1 {
        let a = square[index];
        let b = square[index + 1];
        let na = offset[index];
        let nb = offset[index + 1];
        let mid = WorldPoint::new((na.x + nb.x) * 0.5, (na.y + nb.y) * 0.5);
        let distance = point_segment_distance(mid, a, b);
        assert!((distance - 1.5).abs() < 1e-6, "edge {index} distance {distance}");
        // 平行：两条边的方向向量叉积为 0。
        let cross = (b.x - a.x) * (nb.y - na.y) - (b.y - a.y) * (nb.x - na.x);
        let scale = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt()
            * ((nb.x - na.x).powi(2) + (nb.y - na.y).powi(2)).sqrt();
        assert!(
            cross.abs() / scale < 1e-9,
            "edge {index} not parallel (cross {cross})"
        );
    }
}

#[test]
fn offsetting_a_circle_changes_its_radius() {
    let radius = 100.0;
    let sides = 64;
    let circle = regular_polygon((0.0, 0.0), radius, sides);
    // 多边形等距外扩 d 后，外接半径 = r + d / cos(pi/n)。
    let delta = 10.0 / (std::f64::consts::PI / sides as f64).cos();

    let outward = parallel_offset_ring(&circle, 10.0, true).expect("outward offset of a circle");
    assert_eq!(outward.first(), outward.last(), "圆环偏移后必须闭合");
    for point in &outward {
        let actual = (point.x * point.x + point.y * point.y).sqrt();
        assert!(
            (actual - (radius + delta)).abs() < 0.02,
            "radius {actual} != {} (offset must change the radius, not translate)",
            radius + delta
        );
    }

    let inward = parallel_offset_ring(&circle, 10.0, false).expect("inward offset of a circle");
    let actual_in = (inward[0].x * inward[0].x + inward[0].y * inward[0].y).sqrt();
    assert!((actual_in - (radius - delta)).abs() < 0.02, "radius {actual_in}");
}

#[test]
fn offset_larger_than_inradius_is_rejected() {
    // 边长 10 的正方形内切半径是 5；内缩 6 会让环翻转。
    let square = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]);
    assert!(parallel_offset_ring(&square, 6.0, false).is_none());
    // 外扩永远合法（只是变大）。
    assert!(parallel_offset_ring(&square, 6.0, true).is_some());
}

#[test]
fn open_polyline_offset_stays_parallel() {
    let line = ring(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]);
    let mut out = Vec::new();
    offset_polyline_into(&line, 2.0, 1, &mut out);
    assert_eq!(out.len(), line.len());
    // 两端沿各自段法线平移，中间顶点用 miter：每段中点垂距都是 2。
    let mut previous = out[0];
    for index in 0..line.len() - 1 {
        let next = out[index + 1];
        let mid = WorldPoint::new((previous.x + next.x) * 0.5, (previous.y + next.y) * 0.5);
        let distance = point_segment_distance(mid, line[index], line[index + 1]);
        assert!(
            (distance - 2.0).abs() < 1e-6,
            "segment {index} distance {distance}"
        );
        previous = next;
    }
}

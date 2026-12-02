//! Geometry operations: read the current dataset only and produce command batches. The UI translates `key`.

use std::collections::HashMap;

use neo_core::{LatLon, ObjectId, ObjectKind};
use neo_editor::{
    AddNode, AddRelation, AddWay, Command, DeleteObject, Editor, MoveNode, RelationMemberSpec,
    SetRelationMembers, SetTags, SetWayNodes,
};
use neo_geo::WorldPoint;

/// A status entry handed to the UI for translation. `field` is a `{name}` placeholder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolNote {
    /// i18n key.
    pub key: &'static str,
    /// A single placeholder.
    pub field: Option<(&'static str, String)>,
}

/// Result of a geometry operation. Commands have either been executed, or explicitly not executed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolEffect {
    /// No data was changed.
    Note(ToolNote),
    /// A batch of commands was executed.
    Edited {
        /// Success message.
        note: ToolNote,
        /// Objects to select separately after execution.
        select: Option<(ObjectKind, ObjectId)>,
    },
    /// Use the existing batch move.
    Moved(crate::Outcome),
}

fn note(key: &'static str) -> ToolEffect {
    ToolEffect::Note(ToolNote { key, field: None })
}

fn note_field(key: &'static str, field: &'static str, value: impl ToString) -> ToolEffect {
    ToolEffect::Note(ToolNote {
        key,
        field: Some((field, value.to_string())),
    })
}

fn edited(
    key: &'static str,
    field: Option<(&'static str, String)>,
    select: Option<(ObjectKind, ObjectId)>,
) -> ToolEffect {
    ToolEffect::Edited {
        note: ToolNote { key, field },
        select,
    }
}

fn resolved_tags(data: &neo_store::DataSet, tags: neo_store::TagSetId) -> Vec<(String, String)> {
    data.tags_of(tags)
        .iter()
        .map(|(key, value)| (data.resolve(key).to_owned(), data.resolve(value).to_owned()))
        .collect()
}

fn selection_nodes(editor: &Editor) -> Vec<(ObjectId, LatLon)> {
    let mut nodes = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let selection = editor.selection();
    for id in selection.nodes().iter().copied().collect::<Vec<_>>() {
        if seen.insert(id)
            && let Some(handle) = editor.data().node_handle(id)
            && let Some(from) = editor.data().nodes.position(handle)
        {
            nodes.push((id, from));
        }
    }
    for way in selection.ways().iter().copied().collect::<Vec<_>>() {
        if let Some(handle) = editor.data().way_handle(way) {
            for node in editor.data().way_node_ids(handle) {
                if seen.insert(node)
                    && let Some(nh) = editor.data().node_handle(node)
                    && let Some(from) = editor.data().nodes.position(nh)
                {
                    nodes.push((node, from));
                }
            }
        }
    }
    nodes
}

fn primary_target(editor: &Editor) -> Option<(ObjectKind, ObjectId)> {
    let selection = editor.selection();
    if let Some(id) = selection.nodes().iter().next() {
        return Some((ObjectKind::Node, *id));
    }
    if let Some(id) = selection.ways().iter().next() {
        return Some((ObjectKind::Way, *id));
    }
    if let Some(id) = selection.relations().iter().next() {
        return Some((ObjectKind::Relation, *id));
    }
    None
}

fn fail(err: impl ToString) -> ToolEffect {
    note_field("app.error.generic", "err", err.to_string())
}

/// Glue the selected nodes into the first node.
pub fn merge_selected_nodes(editor: &mut Editor) -> ToolEffect {
    let selected: Vec<ObjectId> = editor.selection().nodes().iter().copied().collect();
    if selected.len() < 2 {
        return note("app.error.need_two_nodes");
    }
    let target = selected[0];
    let sources = selected[1..].to_vec();
    let mut merged_tags = editor
        .data()
        .node_handle(target)
        .and_then(|handle| editor.data().node_view(handle))
        .map(|view| resolved_tags(editor.data(), view.info.tags))
        .unwrap_or_default();
    let mut tags_added = false;
    for source in &sources {
        if let Some(view) = editor
            .data()
            .node_handle(*source)
            .and_then(|handle| editor.data().node_view(handle))
        {
            for (key, value) in editor.data().tags_of(view.info.tags).iter() {
                let key = editor.data().resolve(key).to_owned();
                if !merged_tags.iter().any(|(existing, _)| *existing == key) {
                    merged_tags.push((key, editor.data().resolve(value).to_owned()));
                    tags_added = true;
                }
            }
        }
    }
    let mut way_updates: HashMap<ObjectId, Vec<ObjectId>> = HashMap::new();
    let mut relation_updates: HashMap<ObjectId, Vec<RelationMemberSpec>> = HashMap::new();
    for source in &sources {
        let Some(handle) = editor.data().node_handle(*source) else {
            continue;
        };
        let ways: Vec<_> = editor
            .referrers()
            .ways_of_node(handle)
            .iter()
            .filter_map(|way| editor.data().ways.id(*way))
            .collect();
        for way in ways {
            let list = way_updates.entry(way).or_insert_with(|| {
                editor
                    .data()
                    .way_handle(way)
                    .map(|handle| editor.data().way_node_ids(handle))
                    .unwrap_or_default()
            });
            for node in list.iter_mut() {
                if *node == *source {
                    *node = target;
                }
            }
            list.dedup();
        }
        let relations: Vec<_> = editor
            .referrers()
            .relations_of_node(handle)
            .iter()
            .filter_map(|relation| editor.data().relations.id(*relation))
            .collect();
        for relation in relations {
            let members = relation_updates
                .entry(relation)
                .or_insert_with(|| editor.relation_members(relation).unwrap_or_default());
            for member in members.iter_mut() {
                if member.kind == ObjectKind::Node && member.id == *source {
                    member.id = target;
                }
            }
        }
    }
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    if tags_added {
        commands.push(Box::new(SetTags::new(ObjectKind::Node, target, merged_tags)));
    }
    for (way, nodes) in way_updates {
        if nodes.len() < 2 {
            return note_field("app.error.glue_way_too_short", "way", way);
        }
        commands.push(Box::new(SetWayNodes::new(way, nodes)));
    }
    for (relation, members) in relation_updates {
        commands.push(Box::new(SetRelationMembers::new(relation, members)));
    }
    for source in &sources {
        commands.push(Box::new(DeleteObject::new(ObjectKind::Node, *source)));
    }
    match editor.execute_batch(commands) {
        Ok(()) => {
            editor.selection_mut().select_only(ObjectKind::Node, target);
            edited(
                "status.nodes_glued",
                Some(("n", selected.len().to_string())),
                None,
            )
        }
        Err(err) => note_field("app.error.glue", "err", err),
    }
}

/// Collapse the nodes onto a single meridian or parallel according to the selection's long axis.
pub fn align_selected_nodes(editor: &mut Editor) -> ToolEffect {
    let nodes = selection_nodes(editor);
    if nodes.len() < 2 {
        return note("app.error.need_two_nodes");
    }
    let min_lat = nodes
        .iter()
        .map(|(_, p)| p.lat.to_degrees())
        .fold(f64::MAX, f64::min);
    let max_lat = nodes
        .iter()
        .map(|(_, p)| p.lat.to_degrees())
        .fold(f64::MIN, f64::max);
    let min_lon = nodes
        .iter()
        .map(|(_, p)| p.lon.to_degrees())
        .fold(f64::MAX, f64::min);
    let max_lon = nodes
        .iter()
        .map(|(_, p)| p.lon.to_degrees())
        .fold(f64::MIN, f64::max);
    let vertical = (max_lat - min_lat) >= (max_lon - min_lon);
    let target = if vertical {
        nodes.iter().map(|(_, p)| p.lon.to_degrees()).sum::<f64>() / nodes.len() as f64
    } else {
        nodes.iter().map(|(_, p)| p.lat.to_degrees()).sum::<f64>() / nodes.len() as f64
    };
    let moves: Vec<(ObjectId, LatLon, LatLon)> = nodes
        .iter()
        .filter_map(|(id, pos)| {
            let to = if vertical {
                LatLon::from_degrees(pos.lat.to_degrees(), target)
            } else {
                LatLon::from_degrees(target, pos.lon.to_degrees())
            };
            (*pos != to).then_some((*id, *pos, to))
        })
        .collect();
    if moves.is_empty() {
        return note("status.already_aligned");
    }
    let outcome = crate::EditController::new(crate::ToolKind::Select).move_nodes_batch(editor, &moves);
    ToolEffect::Moved(outcome)
}

/// Distribute the nodes between the ends evenly along the long axis.
pub fn distribute_selected_nodes(editor: &mut Editor) -> ToolEffect {
    let mut nodes = selection_nodes(editor);
    if nodes.len() < 3 {
        return note("app.error.need_three_nodes");
    }
    let lat_span = nodes
        .iter()
        .map(|(_, p)| p.lat.to_degrees())
        .fold(f64::MIN, f64::max)
        - nodes
            .iter()
            .map(|(_, p)| p.lat.to_degrees())
            .fold(f64::MAX, f64::min);
    let lon_span = nodes
        .iter()
        .map(|(_, p)| p.lon.to_degrees())
        .fold(f64::MIN, f64::max)
        - nodes
            .iter()
            .map(|(_, p)| p.lon.to_degrees())
            .fold(f64::MAX, f64::min);
    let vertical = lat_span >= lon_span;
    nodes.sort_by(|a, b| {
        let av = if vertical {
            a.1.lat.to_degrees()
        } else {
            a.1.lon.to_degrees()
        };
        let bv = if vertical {
            b.1.lat.to_degrees()
        } else {
            b.1.lon.to_degrees()
        };
        av.partial_cmp(&bv).unwrap_or(std::cmp::Ordering::Equal)
    });
    let first = nodes[0].1;
    let last = nodes[nodes.len() - 1].1;
    let count = (nodes.len() - 1) as f64;
    let moves: Vec<(ObjectId, LatLon, LatLon)> = nodes
        .iter()
        .enumerate()
        .skip(1)
        .take(nodes.len().saturating_sub(2))
        .filter_map(|(index, (id, pos))| {
            let t = index as f64 / count;
            let lat = first.lat.to_degrees() + (last.lat.to_degrees() - first.lat.to_degrees()) * t;
            let lon = first.lon.to_degrees() + (last.lon.to_degrees() - first.lon.to_degrees()) * t;
            let to = LatLon::from_degrees(lat, lon);
            (*pos != to).then_some((*id, *pos, to))
        })
        .collect();
    if moves.is_empty() {
        return note("status.already_distributed");
    }
    let outcome = crate::EditController::new(crate::ToolKind::Select).move_nodes_batch(editor, &moves);
    ToolEffect::Moved(outcome)
}

/// Flip latitude or longitude around the centre of the selected nodes' bounding box.
pub fn mirror_selected_nodes(editor: &mut Editor, horizontal: bool) -> ToolEffect {
    let nodes = selection_nodes(editor);
    if nodes.is_empty() {
        return note("app.error.no_selection");
    }
    let center = if horizontal {
        nodes.iter().map(|(_, p)| p.lat.to_degrees()).sum::<f64>() / nodes.len() as f64
    } else {
        nodes.iter().map(|(_, p)| p.lon.to_degrees()).sum::<f64>() / nodes.len() as f64
    };
    let moves: Vec<(ObjectId, LatLon, LatLon)> = nodes
        .iter()
        .filter_map(|(id, pos)| {
            let to = if horizontal {
                LatLon::from_degrees(2.0 * center - pos.lat.to_degrees(), pos.lon.to_degrees())
            } else {
                LatLon::from_degrees(pos.lat.to_degrees(), 2.0 * center - pos.lon.to_degrees())
            };
            (*pos != to).then_some((*id, *pos, to))
        })
        .collect();
    let outcome = crate::EditController::new(crate::ToolKind::Select).move_nodes_batch(editor, &moves);
    ToolEffect::Moved(outcome)
}

/// A node shared by several ways: duplicate it once for each of the remaining ways.
pub fn unglue_selected_nodes(editor: &mut Editor) -> ToolEffect {
    let nodes = selection_nodes(editor);
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    for (node, pos) in &nodes {
        let Some(handle) = editor.data().node_handle(*node) else {
            continue;
        };
        let ways: Vec<_> = editor
            .referrers()
            .ways_of_node(handle)
            .iter()
            .filter_map(|way| editor.data().ways.id(*way))
            .collect();
        if ways.len() < 2 {
            continue;
        }
        let tags = editor
            .data()
            .node_view(handle)
            .map(|view| resolved_tags(editor.data(), view.info.tags))
            .unwrap_or_default();
        for way in ways.iter().skip(1) {
            let new_id = editor.next_local_id();
            let mut add = AddNode::new(*pos, tags.clone());
            add.id = Some(new_id);
            commands.push(Box::new(add));
            if let Some(way_handle) = editor.data().way_handle(*way) {
                let mut list = editor.data().way_node_ids(way_handle);
                for id in &mut list {
                    if *id == *node {
                        *id = new_id;
                    }
                }
                commands.push(Box::new(SetWayNodes::new(*way, list)));
            }
        }
    }
    if commands.is_empty() {
        return note("status.nothing_to_unglue");
    }
    match editor.execute_batch(commands) {
        Ok(()) => edited("status.unglued", None, None),
        Err(err) => fail(err),
    }
}

/// 平行工具的行为（由按下按钮时是否按住 Shift 决定）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParallelMode {
    /// 复制出一条新的平行 way，原对象不动。
    Copy,
    /// 原地平移：闭合图形等价于缩放（圆的半径随之变化）。
    Move,
}

/// 由鼠标位置算出的平行偏移。
#[derive(Clone, Debug, PartialEq)]
pub struct ParallelGeometry {
    /// 偏移后的顶点；闭合环会把首点重复到末尾，与 way 的节点序列一一对应。
    pub points: Vec<WorldPoint>,
    /// 实际偏移距离（米）。
    pub distance_m: f64,
    /// 目标 way 是否闭合。
    pub closed: bool,
}

/// 把鼠标位置换算成真平行偏移：距离 = 指针到 way 的垂距，方向 = 指针所在的一侧。
///
/// * 闭合 way：指针在环外就外扩（圆的半径变大），在环内就内缩；
///   内缩超过内切半径时返回 `None`（不生成翻转的假多边形）。
/// * 开放 way：按指针落在 way 的左侧还是右侧决定偏移方向。
///
/// 距离小于 10 cm（贴着线）时返回 `None`，避免生成重合的复制品。
pub fn parallel_geometry_at(editor: &Editor, way: ObjectId, pointer: WorldPoint) -> Option<ParallelGeometry> {
    let handle = editor.data().way_handle(way)?;
    let ids = editor.data().way_node_ids(handle);
    if ids.len() < 2 {
        return None;
    }
    let mut points: Vec<WorldPoint> = Vec::with_capacity(ids.len());
    for id in &ids {
        let node = editor.data().node_handle(*id)?;
        let pos = editor.data().nodes.position(node)?;
        points.push(WorldPoint::from_latlon(pos));
    }

    // 最近的一段 + 垂距：距离和方向都由鼠标位置决定。
    let mut nearest = (points[0], f64::INFINITY, 0usize);
    for index in 0..points.len() - 1 {
        let (closest, distance, _) =
            neo_geo::geometry::point_segment_closest(pointer, points[index], points[index + 1]);
        if distance < nearest.1 {
            nearest = (closest, distance, index);
        }
    }
    let distance_m = nearest.1;
    if !distance_m.is_finite() || distance_m < 0.1 {
        return None;
    }

    let closed = ids.len() >= 4 && ids.first() == ids.last();
    let offset = if closed {
        let outward = !neo_geo::geometry::point_in_ring(pointer, &points);
        neo_geo::geometry::parallel_offset_ring(&points, distance_m, outward)?
    } else {
        let from = points[nearest.2];
        let to = points[nearest.2 + 1];
        let left = (-(to.y - from.y), to.x - from.x);
        let toward = (pointer.x - nearest.0.x, pointer.y - nearest.0.y);
        let side = if left.0 * toward.0 + left.1 * toward.1 >= 0.0 {
            1
        } else {
            -1
        };
        let mut out = Vec::with_capacity(points.len());
        neo_geo::geometry::offset_polyline_into(&points, distance_m, side, &mut out);
        if out.len() != points.len() {
            return None;
        }
        out
    };
    Some(ParallelGeometry {
        points: offset,
        distance_m,
        closed,
    })
}

/// 用 [`parallel_geometry_at`] 的结果执行平行复制 / 原地平移。
pub fn parallel_apply(
    editor: &mut Editor,
    way: ObjectId,
    geometry: &ParallelGeometry,
    mode: ParallelMode,
) -> ToolEffect {
    let Some(handle) = editor.data().way_handle(way) else {
        return note("app.error.no_selection");
    };
    let ids = editor.data().way_node_ids(handle);
    if ids.len() != geometry.points.len() {
        return note("app.error.way_too_short");
    }
    match mode {
        ParallelMode::Copy => {
            let tags = editor
                .data()
                .way_view(handle)
                .map(|view| resolved_tags(editor.data(), view.info.tags))
                .unwrap_or_default();
            // 闭合环的末点与首点重合：复用同一个新节点 ID，复制品才是真正的闭合 way。
            let unique = if geometry.closed {
                geometry.points.len() - 1
            } else {
                geometry.points.len()
            };
            let mut new_ids: Vec<ObjectId> = Vec::with_capacity(unique + 1);
            let mut commands: Vec<Box<dyn Command>> = Vec::with_capacity(unique + 1);
            for point in &geometry.points[..unique] {
                let id = editor.next_local_id();
                let mut add = AddNode::new(point.to_latlon(), Vec::new());
                add.id = Some(id);
                new_ids.push(id);
                commands.push(Box::new(add));
            }
            if geometry.closed {
                new_ids.push(new_ids[0]);
            }
            let new_way = editor.next_local_id();
            let mut add_way = AddWay::new(new_ids, tags);
            add_way.id = Some(new_way);
            commands.push(Box::new(add_way));
            match editor.execute_batch(commands) {
                Ok(()) => {
                    editor.selection_mut().select_only(ObjectKind::Way, new_way);
                    edited("status.parallel_created", None, None)
                }
                Err(err) => fail(err),
            }
        }
        ParallelMode::Move => {
            let mut commands: Vec<Box<dyn Command>> = Vec::with_capacity(ids.len());
            let mut seen: HashMap<ObjectId, ()> = HashMap::with_capacity(ids.len());
            for (index, id) in ids.iter().enumerate() {
                // 闭合 way 首尾是同一个节点，只移动一次。
                if seen.insert(*id, ()).is_some() {
                    continue;
                }
                let Some(target) = geometry.points.get(index).copied() else {
                    continue;
                };
                let from = editor
                    .data()
                    .node_handle(*id)
                    .and_then(|node| editor.data().nodes.position(node))
                    .map(WorldPoint::from_latlon);
                let Some(from) = from else {
                    continue;
                };
                commands.push(Box::new(MoveNode::new(*id, from.to_latlon(), target.to_latlon())));
            }
            if commands.is_empty() {
                return note("app.error.way_too_short");
            }
            match editor.execute_batch(commands) {
                Ok(()) => edited("status.parallel_moved", None, None),
                Err(err) => fail(err),
            }
        }
    }
}

/// iD circularize: max chord length (m), and vertex count bounds.
const CIRCLE_MAX_SEGMENT_M: f64 = 4.0;
const CIRCLE_MIN_VERTICES: usize = 12;
const CIRCLE_MAX_VERTICES: usize = 32;

fn median_radius(center: WorldPoint, points: &[WorldPoint]) -> f64 {
    let mut dists: Vec<f64> = points.iter().map(|p| p.dist(center)).collect();
    dists.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = dists.len();
    if n == 0 {
        return 0.0;
    }
    if n % 2 == 1 {
        dists[n / 2]
    } else {
        (dists[n / 2 - 1] + dists[n / 2]) * 0.5
    }
}

/// Area centroid in local coordinates (WebMercator absolute values make shoelace unstable).
fn stable_ring_centroid(points: &[WorldPoint]) -> Option<WorldPoint> {
    if points.len() < 3 {
        return None;
    }
    let origin = points[0];
    let local: Vec<WorldPoint> = points
        .iter()
        .map(|p| WorldPoint::new(p.x - origin.x, p.y - origin.y))
        .collect();
    let mut ring = local;
    if ring.first() != ring.last() {
        let first = ring[0];
        ring.push(first);
    }
    let local_center = neo_geo::geometry::ring_centroid(&ring)?;
    Some(WorldPoint::new(
        local_center.x + origin.x,
        local_center.y + origin.y,
    ))
}

/// Max central angle so chords stay under ~4 m (iD `getMaxAngle`).
fn circle_max_angle(radius_m: f64) -> f64 {
    let count = ((radius_m.max(0.0) * std::f64::consts::PI / CIRCLE_MAX_SEGMENT_M).round() as usize)
        .saturating_mul(2)
        .clamp(CIRCLE_MIN_VERTICES, CIRCLE_MAX_VERTICES);
    std::f64::consts::TAU / (count.saturating_sub(1).max(1) as f64)
}

fn point_on_circle(center: WorldPoint, radius: f64, angle: f64) -> WorldPoint {
    WorldPoint::new(
        center.x + radius * angle.cos(),
        center.y + radius * angle.sin(),
    )
}

fn project_onto_circle(center: WorldPoint, radius: f64, point: WorldPoint) -> WorldPoint {
    let dx = point.x - center.x;
    let dy = point.y - center.y;
    let distance = (dx * dx + dy * dy).sqrt().max(1e-4);
    WorldPoint::new(
        center.x + dx / distance * radius,
        center.y + dy / distance * radius,
    )
}

fn normalize_delta(mut delta: f64) -> f64 {
    let pi = std::f64::consts::PI;
    let tau = std::f64::consts::TAU;
    while delta > pi {
        delta -= tau;
    }
    while delta < -pi {
        delta += tau;
    }
    delta
}

/// Central angle along the existing node chain from `start` to `end` (exclusive of winding tricks).
fn arc_angle_along(center: WorldPoint, points: &[WorldPoint], start: usize, index_range: usize) -> f64 {
    let angle_of = |index: usize| {
        let p = points[index % points.len()];
        (p.y - center.y).atan2(p.x - center.x)
    };
    let mut total = 0.0;
    for step in 0..index_range {
        let a0 = angle_of(start + step);
        let a1 = angle_of(start + step + 1);
        total += normalize_delta(a1 - a0);
    }
    total
}

fn node_has_tags(editor: &Editor, node: ObjectId) -> bool {
    editor
        .data()
        .node_handle(node)
        .and_then(|handle| editor.data().node_view(handle))
        .is_some_and(|view| !view.tag_pairs.is_empty())
}

fn is_key_node(editor: &Editor, node: ObjectId) -> bool {
    let Some(handle) = editor.data().node_handle(node) else {
        return false;
    };
    if editor.referrers().ways_of_node(handle).len() > 1 {
        return true;
    }
    node_has_tags(editor, node)
}

fn queue_move(commands: &mut Vec<Box<dyn Command>>, editor: &Editor, id: ObjectId, to: LatLon) -> bool {
    let Some(from) = editor
        .data()
        .node_handle(id)
        .and_then(|handle| editor.data().nodes.position(handle))
    else {
        return false;
    };
    if from != to {
        commands.push(Box::new(MoveNode::new(id, from, to)));
        true
    } else {
        false
    }
}

/// Make each selected closed way circular (iD-style: median radius, preserve key-node angles).
pub fn circularize_selected(editor: &mut Editor) -> ToolEffect {
    let mut way_ids: Vec<ObjectId> = editor.selection().ways().iter().copied().collect();
    if way_ids.is_empty()
        && let Some((ObjectKind::Way, way)) = primary_target(editor)
    {
        way_ids.push(way);
    }
    if way_ids.is_empty() {
        return note("app.error.no_selection");
    }

    editor.refresh_referrers();

    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    let mut touched = false;
    for way in way_ids {
        let Some(handle) = editor.data().way_handle(way) else {
            continue;
        };
        let nodes = editor.data().way_node_ids(handle);
        if nodes.len() < 4 || nodes.first() != nodes.last() {
            return note("status.way_not_closed");
        }
        let unique: Vec<ObjectId> = nodes[..nodes.len() - 1].to_vec();
        if unique.len() < 3 {
            return note("app.error.need_three_nodes");
        }
        let mut points: Vec<WorldPoint> = Vec::with_capacity(unique.len());
        for id in &unique {
            let Some(pos) = editor
                .data()
                .node_handle(*id)
                .and_then(|handle| editor.data().nodes.position(handle))
            else {
                return note("app.error.way_too_short");
            };
            points.push(WorldPoint::from_latlon(pos));
        }
        let Some(center) = stable_ring_centroid(&points) else {
            return note("app.error.way_too_short");
        };
        // iD: median distance to centroid — more moderate than the mean (avoids outward bias).
        let radius = median_radius(center, &points);
        if !radius.is_finite() || radius < 0.05 {
            return note("app.error.way_too_short");
        }
        let max_angle = circle_max_angle(radius);

        let mut key_indices: Vec<usize> = unique
            .iter()
            .enumerate()
            .filter_map(|(index, id)| is_key_node(editor, *id).then_some(index))
            .collect();
        if key_indices.is_empty() {
            key_indices.push(0);
        }
        if key_indices.len() == 1 {
            let opposite = (key_indices[0] + unique.len() / 2) % unique.len();
            if opposite != key_indices[0] {
                key_indices.push(opposite);
            }
        }
        key_indices.sort_unstable();
        key_indices.dedup();

        // Radial projection keeps each key node's angle (prevents center drift from re-spacing).
        let key_points: Vec<WorldPoint> = key_indices
            .iter()
            .map(|&index| project_onto_circle(center, radius, points[index]))
            .collect();
        for (slot, &index) in key_indices.iter().enumerate() {
            let dest = key_points[slot].to_latlon();
            if queue_move(&mut commands, editor, unique[index], dest) {
                touched = true;
            }
        }

        let mut new_ids: Vec<ObjectId> = Vec::new();
        let key_count = key_indices.len();
        for slot in 0..key_count {
            let next_slot = (slot + 1) % key_count;
            let start_index = key_indices[slot];
            let end_index = key_indices[next_slot];
            let mut index_range = end_index as isize - start_index as isize;
            if index_range < 0 {
                index_range += unique.len() as isize;
            }
            let index_range = index_range as usize;
            if index_range == 0 {
                continue;
            }

            let start_angle =
                (key_points[slot].y - center.y).atan2(key_points[slot].x - center.x);
            let total_angle = arc_angle_along(center, &points, start_index, index_range);

            let mut number_new = 0usize;
            let mut each_angle;
            loop {
                each_angle = total_angle / (index_range + number_new) as f64;
                if each_angle.abs() <= max_angle || number_new > CIRCLE_MAX_VERTICES {
                    break;
                }
                number_new += 1;
            }

            new_ids.push(unique[start_index]);

            for step in 1..index_range {
                let angle = start_angle + step as f64 * each_angle;
                let dest = point_on_circle(center, radius, angle).to_latlon();
                let node_index = (start_index + step) % unique.len();
                if queue_move(&mut commands, editor, unique[node_index], dest) {
                    touched = true;
                }
                new_ids.push(unique[node_index]);
            }

            for step in 0..number_new {
                let angle = start_angle + (index_range + step) as f64 * each_angle;
                let dest = point_on_circle(center, radius, angle).to_latlon();
                let id = editor.next_local_id();
                let mut add = AddNode::new(dest, Vec::new());
                add.id = Some(id);
                commands.push(Box::new(add));
                new_ids.push(id);
                touched = true;
            }
        }

        if new_ids.len() < 3 {
            return note("app.error.need_three_nodes");
        }
        new_ids.push(new_ids[0]);
        if new_ids != nodes {
            commands.push(Box::new(SetWayNodes::new(way, new_ids)));
            touched = true;
        }
    }

    if !touched || commands.is_empty() {
        return note("status.already_circular");
    }
    match editor.execute_batch(commands) {
        Ok(()) => edited("status.circularized", None, None),
        Err(err) => fail(err),
    }
}

/// Force every segment of the selected ways to be horizontal or vertical.
pub fn orthogonalize_selected(editor: &mut Editor) -> ToolEffect {
    let mut way_ids: Vec<ObjectId> = editor.selection().ways().iter().copied().collect();
    if way_ids.is_empty()
        && let Some((ObjectKind::Way, way)) = primary_target(editor)
    {
        way_ids.push(way);
    }
    if way_ids.is_empty() {
        return note("app.error.no_selection");
    }
    let mut moves: HashMap<ObjectId, (LatLon, LatLon)> = HashMap::new();
    for way in way_ids {
        let Some(handle) = editor.data().way_handle(way) else {
            continue;
        };
        let nodes = editor.data().way_node_ids(handle);
        let mut points: Vec<WorldPoint> = nodes
            .iter()
            .filter_map(|node| {
                editor
                    .data()
                    .node_handle(*node)
                    .and_then(|handle| editor.data().nodes.position(handle))
                    .map(WorldPoint::from_latlon)
            })
            .collect();
        if points.len() < 2 {
            continue;
        }
        let closed = points.first() == points.last();
        for index in 1..points.len() {
            if closed && index + 1 == points.len() {
                continue;
            }
            let a = points[index - 1];
            let b = points[index];
            if (b.x - a.x).abs() >= (b.y - a.y).abs() {
                points[index].y = a.y;
            } else {
                points[index].x = a.x;
            }
        }
        for (index, node) in nodes.iter().enumerate() {
            let Some(original) = editor
                .data()
                .node_handle(*node)
                .and_then(|handle| editor.data().nodes.position(handle))
            else {
                continue;
            };
            let target = points[index].to_latlon();
            if original != target {
                moves.entry(*node).or_insert((original, target));
            }
        }
    }
    if moves.is_empty() {
        return note("status.already_orthogonal");
    }
    let batch: Vec<(ObjectId, LatLon, LatLon)> =
        moves.into_iter().map(|(id, (from, to))| (id, from, to)).collect();
    let outcome = crate::EditController::new(crate::ToolKind::Select).move_nodes_batch(editor, &batch);
    ToolEffect::Moved(outcome)
}

/// Collect several closed ways into one multipolygon and clear the members' tags.
pub fn join_selected_areas(editor: &mut Editor) -> ToolEffect {
    let ways: Vec<ObjectId> = editor.selection().ways().iter().copied().collect();
    if ways.len() < 2 {
        return note("app.error.need_two_ways");
    }
    let mut tags: Vec<(String, String)> = Vec::new();
    let mut members = Vec::with_capacity(ways.len());
    for way in &ways {
        let Some(handle) = editor.data().way_handle(*way) else {
            continue;
        };
        let nodes = editor.data().way_node_ids(handle);
        if nodes.len() < 4 || nodes.first() != nodes.last() {
            return note_field("app.error.area_not_closed", "way", way);
        }
        if let Some(view) = editor.data().way_view(handle) {
            for (key, value) in editor.data().tags_of(view.info.tags).iter() {
                let key = editor.data().resolve(key).to_owned();
                if key == "type" || tags.iter().any(|(existing, _)| *existing == key) {
                    continue;
                }
                tags.push((key, editor.data().resolve(value).to_owned()));
            }
        }
        members.push(RelationMemberSpec {
            kind: ObjectKind::Way,
            id: *way,
            role: "outer".to_owned(),
        });
    }
    tags.retain(|(key, _)| key != "type");
    tags.push(("type".to_owned(), "multipolygon".to_owned()));
    let relation_id = editor.next_local_id();
    let mut relation = AddRelation::new(members, tags);
    relation.id = Some(relation_id);
    let mut commands: Vec<Box<dyn Command>> = vec![Box::new(relation)];
    for way in &ways {
        commands.push(Box::new(SetTags::new(ObjectKind::Way, *way, Vec::new())));
    }
    match editor.execute_batch(commands) {
        Ok(()) => {
            editor
                .selection_mut()
                .select_only(ObjectKind::Relation, relation_id);
            edited("status.areas_joined", Some(("n", ways.len().to_string())), None)
        }
        Err(err) => fail(err),
    }
}

/// Project the selected nodes onto the selected way, inserting them as members when necessary.
pub fn move_node_onto_way(editor: &mut Editor) -> ToolEffect {
    let Some(node) = editor.selection().nodes().iter().next().copied() else {
        return note("app.error.no_node_selected");
    };
    let Some(way) = editor.selection().ways().iter().next().copied() else {
        return note("app.error.no_way_selected");
    };
    let Some(handle) = editor.data().way_handle(way) else {
        return note("app.error.no_way_selected");
    };
    let nodes = editor.data().way_node_ids(handle);
    let points: Vec<WorldPoint> = nodes
        .iter()
        .filter_map(|id| {
            editor
                .data()
                .node_handle(*id)
                .and_then(|node| editor.data().nodes.position(node))
                .map(WorldPoint::from_latlon)
        })
        .collect();
    if points.len() < 2 {
        return note("app.error.way_too_short");
    }
    let Some(from) = editor
        .data()
        .node_handle(node)
        .and_then(|node| editor.data().nodes.position(node))
    else {
        return note("app.error.no_node_selected");
    };
    let world = WorldPoint::from_latlon(from);
    let mut best = (f64::MAX, 0usize, world);
    for index in 0..points.len() - 1 {
        let a = points[index];
        let b = points[index + 1];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len2 = dx * dx + dy * dy;
        let t = if len2 <= f64::EPSILON {
            0.0
        } else {
            (((world.x - a.x) * dx + (world.y - a.y) * dy) / len2).clamp(0.0, 1.0)
        };
        let projected = WorldPoint::new(a.x + dx * t, a.y + dy * t);
        let distance = projected.dist(world);
        if distance < best.0 {
            best = (distance, index, projected);
        }
    }
    let target = best.2.to_latlon();
    let mut commands: Vec<Box<dyn Command>> = Vec::new();
    if from != target {
        commands.push(Box::new(MoveNode::new(node, from, target)));
    }
    if !nodes.contains(&node) {
        let mut updated = nodes;
        updated.insert(best.1 + 1, node);
        commands.push(Box::new(SetWayNodes::new(way, updated)));
    }
    if commands.is_empty() {
        return note("status.node_already_on_way");
    }
    match editor.execute_batch(commands) {
        Ok(()) => edited("status.node_moved_onto_way", None, None),
        Err(err) => fail(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo_store::DataSet;

    fn add_node(editor: &mut Editor, lat: f64, lon: f64) -> ObjectId {
        let id = editor.next_local_id();
        let mut cmd = AddNode::new(LatLon::from_degrees(lat, lon), Vec::new());
        cmd.id = Some(id);
        editor.execute(Box::new(cmd)).unwrap();
        id
    }

    #[test]
    fn parallel_copy_of_a_closed_way_stays_closed_and_grows() {
        let mut editor = Editor::new(DataSet::new());
        let a = add_node(&mut editor, 0.0, 0.0);
        let b = add_node(&mut editor, 0.0, 0.001);
        let c = add_node(&mut editor, 0.001, 0.001);
        let d = add_node(&mut editor, 0.001, 0.0);
        let way = editor.next_local_id();
        let mut cmd = AddWay::new(vec![a, b, c, d, a], Vec::new());
        cmd.id = Some(way);
        editor.execute(Box::new(cmd)).unwrap();
        editor.selection_mut().select_only(ObjectKind::Way, way);

        let original_area = {
            let handle = editor.data().way_handle(way).unwrap();
            let points = neo_geo::geometry::way_world_points(editor.data(), handle);
            neo_geo::geometry::signed_area(&points).abs()
        };

        // 距离与方向都由鼠标位置决定：指针放在方块西侧外面。
        let pointer = WorldPoint::from_latlon(LatLon::from_degrees(0.0005, -0.0002));
        let geometry = parallel_geometry_at(&editor, way, pointer).expect("geometry");
        assert!(geometry.closed, "闭合 way 的偏移结果必须闭合");
        assert_eq!(geometry.points.len(), 5, "偏移点与节点序列一一对应");
        assert!(geometry.distance_m > 10.0, "距离取自指针，应远大于 10 m");

        let effect = parallel_apply(&mut editor, way, &geometry, ParallelMode::Copy);
        assert!(matches!(effect, ToolEffect::Edited { .. }), "{effect:?}");

        let new_way = editor
            .selection()
            .ways()
            .iter()
            .next()
            .copied()
            .expect("copy selected");
        assert_ne!(new_way, way);
        let handle = editor.data().way_handle(new_way).unwrap();
        let refs = editor.data().way_node_ids(handle);
        assert_eq!(refs.len(), 5, "闭合 way 复制后仍是 5 个节点引用");
        assert_eq!(refs.first(), refs.last(), "复制出的面必须闭合（首尾同节点）");
        let points = neo_geo::geometry::way_world_points(editor.data(), handle);
        let new_area = neo_geo::geometry::signed_area(&points).abs();
        assert!(
            new_area > original_area * 1.1,
            "外扩后面积应明显变大：{new_area} vs {original_area}"
        );
        // 原 way 不受影响。
        assert_eq!(
            editor.data().way_node_ids(editor.data().way_handle(way).unwrap()),
            vec![a, b, c, d, a]
        );
    }

    #[test]
    fn parallel_move_on_a_circle_changes_the_radius_in_place() {
        let mut editor = Editor::new(DataSet::new());
        let sides = 32;
        let radius_deg = 0.001;
        let mut ids = Vec::with_capacity(sides);
        for index in 0..sides {
            let angle = std::f64::consts::TAU * index as f64 / sides as f64;
            ids.push(add_node(
                &mut editor,
                radius_deg * angle.sin(),
                radius_deg * angle.cos(),
            ));
        }
        let mut nodes = ids.clone();
        nodes.push(ids[0]);
        let way = editor.next_local_id();
        let mut cmd = AddWay::new(nodes, Vec::new());
        cmd.id = Some(way);
        editor.execute(Box::new(cmd)).unwrap();
        editor.selection_mut().select_only(ObjectKind::Way, way);

        let center = {
            let handle = editor.data().way_handle(way).unwrap();
            let points = neo_geo::geometry::way_world_points(editor.data(), handle);
            let n = (points.len() - 1).max(1) as f64;
            let cx = points[..points.len() - 1].iter().map(|p| p.x).sum::<f64>() / n;
            let cy = points[..points.len() - 1].iter().map(|p| p.y).sum::<f64>() / n;
            (cx, cy)
        };
        let radius_before = {
            let handle = editor.data().way_handle(way).unwrap();
            let points = neo_geo::geometry::way_world_points(editor.data(), handle);
            (points[0].x - center.0).hypot(points[0].y - center.1)
        };

        // 指针放在圆外（环外 → 外扩），距离由它到圆的垂距决定。
        let pointer = WorldPoint::from_latlon(LatLon::from_degrees(0.0, radius_deg * 1.5));
        let geometry = parallel_geometry_at(&editor, way, pointer).expect("geometry");
        assert!(geometry.closed);

        let undo_before = editor.history().undo_len();
        let effect = parallel_apply(&mut editor, way, &geometry, ParallelMode::Move);
        assert!(matches!(effect, ToolEffect::Edited { .. }), "{effect:?}");

        // 原地平移：仍是同一条 way（没有新建对象），节点 ID 不变，一次撤销。
        assert_eq!(editor.selection().ways().iter().next().copied(), Some(way));
        assert_eq!(editor.history().undo_len(), undo_before + 1);
        let handle = editor.data().way_handle(way).unwrap();
        let after = editor.data().way_node_ids(handle);
        let mut expected = ids.clone();
        expected.push(ids[0]);
        assert_eq!(after, expected, "Move 不应增删节点");

        let points = neo_geo::geometry::way_world_points(editor.data(), handle);
        let radius_after = (points[0].x - center.0).hypot(points[0].y - center.1);
        let delta = radius_after - radius_before;
        // 多边形外扩 d 后外接半径增加 d / cos(pi/n)：n=32 时约 +0.48%。
        let ratio = delta / geometry.distance_m;
        assert!(
            (ratio - 1.0).abs() < 0.01,
            "半径变化应等于鼠标决定的偏移量：delta={delta} distance={}",
            geometry.distance_m
        );
        // 首尾仍是同一个节点 —— 圆还是闭合的。
        assert_eq!(points.first(), points.last());
    }

    #[test]
    fn align_moves_nodes_onto_the_long_axis() {
        let mut editor = Editor::new(DataSet::new());
        let a = add_node(&mut editor, 0.0, 0.0);
        let b = add_node(&mut editor, 1.0, 0.2);
        editor.selection_mut().insert(ObjectKind::Node, a);
        editor.selection_mut().insert(ObjectKind::Node, b);
        let effect = align_selected_nodes(&mut editor);
        assert!(matches!(effect, ToolEffect::Moved(_)));
        for id in [a, b] {
            let pos = editor
                .data()
                .node_handle(id)
                .and_then(|handle| editor.data().nodes.position(handle))
                .unwrap();
            assert!((pos.lon.to_degrees() - 0.1).abs() < 1e-9);
        }
    }

    #[test]
    fn circularize_square_keeps_centroid_and_median_radius() {
        let mut editor = Editor::new(DataSet::new());
        let a = add_node(&mut editor, 0.0, 0.0);
        let b = add_node(&mut editor, 0.0, 0.001);
        let c = add_node(&mut editor, 0.001, 0.001);
        let d = add_node(&mut editor, 0.001, 0.0);
        let way = editor.next_local_id();
        let mut cmd = AddWay::new(vec![a, b, c, d, a], Vec::new());
        cmd.id = Some(way);
        editor.execute(Box::new(cmd)).unwrap();
        editor.selection_mut().select_only(ObjectKind::Way, way);

        let before = {
            let handle = editor.data().way_handle(way).unwrap();
            let points = neo_geo::geometry::way_world_points(editor.data(), handle);
            let bare = points[..points.len() - 1].to_vec();
            let center = stable_ring_centroid(&bare).unwrap();
            let mut dists: Vec<f64> = bare.iter().map(|p| p.dist(center)).collect();
            dists.sort_by(|x, y| x.partial_cmp(y).unwrap());
            let median = (dists[1] + dists[2]) * 0.5;
            let angle_a = (bare[0].y - center.y).atan2(bare[0].x - center.x);
            (center, median, angle_a)
        };

        let effect = circularize_selected(&mut editor);
        assert!(matches!(effect, ToolEffect::Edited { .. }), "{effect:?}");

        let handle = editor.data().way_handle(way).unwrap();
        let refs = editor.data().way_node_ids(handle);
        assert_eq!(refs.first(), refs.last(), "must stay closed");
        let unique = refs.len() - 1;
        assert!(unique > 4, "square should gain nodes for roundness, got {unique}");

        let points = neo_geo::geometry::way_world_points(editor.data(), handle);
        let bare = points[..unique].to_vec();
        let center = stable_ring_centroid(&bare).unwrap();
        assert!(
            center.dist(before.0) < 0.5,
            "centroid must not drift: before={:?} after={center:?}",
            before.0
        );

        let radii: Vec<f64> = bare.iter().map(|p| p.dist(before.0)).collect();
        for radius in &radii {
            assert!(
                (radius - before.1).abs() / before.1 < 1e-3,
                "radius must match median: {radius} vs {}",
                before.1
            );
        }

        // Key node (first) keeps its angle under radial projection.
        let angle_a = (bare[0].y - before.0.y).atan2(bare[0].x - before.0.x);
        let mut delta = (angle_a - before.2).abs();
        if delta > std::f64::consts::PI {
            delta = std::f64::consts::TAU - delta;
        }
        assert!(delta < 1e-6, "key node angle drifted: {delta}");
    }

    #[test]
    fn circularize_rejects_open_way() {
        let mut editor = Editor::new(DataSet::new());
        let a = add_node(&mut editor, 0.0, 0.0);
        let b = add_node(&mut editor, 0.0, 0.001);
        let c = add_node(&mut editor, 0.001, 0.001);
        let way = editor.next_local_id();
        let mut cmd = AddWay::new(vec![a, b, c], Vec::new());
        cmd.id = Some(way);
        editor.execute(Box::new(cmd)).unwrap();
        editor.selection_mut().select_only(ObjectKind::Way, way);

        let effect = circularize_selected(&mut editor);
        assert!(
            matches!(
                effect,
                ToolEffect::Note(ToolNote {
                    key: "status.way_not_closed",
                    ..
                })
            ),
            "{effect:?}"
        );
    }
}

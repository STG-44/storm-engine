//! Walk-patch traversal and boundary sliding from PtcData::Move.
use glam::{Vec2, Vec3};
use storm_formats::location_patch::LocationPatch;

/// PtcData::Trace tests the native triangles in the cells overlapped by a segment.
pub(crate) fn trace_segment(patch: &LocationPatch, start: Vec3, end: Vec3) -> Option<f32> {
    let [[min_x, _, min_z], [max_x, _, max_z]] = patch.bounds;
    let [rows, cols] = patch.grid_size;
    let cell_x = |x| ((x - min_x) / ((max_x - min_x) / cols as f32)) as isize;
    let cell_z = |z| ((z - min_z) / ((max_z - min_z) / rows as f32)) as isize;
    let columns =
        cell_x(start.x.min(end.x)).max(0)..=cell_x(start.x.max(end.x)).min(cols as isize - 1);
    let rows =
        cell_z(start.z.min(end.z)).max(0)..=cell_z(start.z.max(end.z)).min(rows as isize - 1);
    let mut nearest = None::<f32>;
    for row in rows {
        for col in columns.clone() {
            let [first, count] = patch.cells[row as usize * patch.grid_size[1] + col as usize];
            for &index in &patch.cell_triangles[first as usize..(first + count) as usize] {
                let triangle = &patch.triangles[usize::from(index)];
                let points = triangle
                    .vertices
                    .map(|i| Vec3::from_array(patch.vertices[usize::from(i)]));
                let normal = Vec3::from_array(patch.normals[usize::from(triangle.normal)]);
                let plane = normal.dot(points[0]);
                let d1 = normal.dot(start) - plane;
                let d2 = normal.dot(end) - plane;
                if d1 * d2 > 0.0 {
                    continue;
                }
                let fraction = if d1 == d2 {
                    0.0
                } else {
                    (d1 / (d1 - d2)).clamp(0.0, 1.0)
                };
                let point = start + (end - start) * fraction;
                if (0..3).all(|i| {
                    let edge = (points[(i + 1) % 3] - points[i]).cross(normal);
                    edge.dot(point) - edge.dot(points[i]) <= 0.0
                }) {
                    nearest = Some(nearest.map_or(fraction, |previous| previous.min(fraction)));
                }
            }
        }
    }
    nearest
}

pub(crate) struct Step {
    pub node: usize,
    pub position: Vec3,
    pub bearing: bool,
}

pub(crate) fn advance(patch: &LocationPatch, node: usize, start: Vec3, goal: Vec3) -> Step {
    let mut goal = goal;
    // Boundary slides retry the corrected movement from the original triangle.
    for _ in 0..=32 {
        match trace(patch, node, start, goal) {
            Trace::Arrived(node, at) => return supported(patch, node, at),
            Trace::Slide(projected) => goal = start + (projected - start) * 0.99,
            Trace::Blocked => break,
        }
    }
    supported(patch, node, Vec3::new(start.x, goal.y, start.z))
}

/// PtcData::FindPathDir walks the packed two-bit table, then refines the
/// first edge point using the later edges on the same route.
pub(crate) fn next_waypoint(
    patch: &LocationPatch,
    mut node: usize,
    mut from: Vec3,
    destination: usize,
    to: Vec3,
) -> Option<Vec3> {
    if node == destination {
        return Some(to);
    }
    let mut crossings = [(Vec3::ZERO, Vec3::ZERO, Vec3::ZERO); 32];
    let mut count = 0;
    let column = destination >> 2;
    if column >= patch.route_stride {
        return None;
    }
    while node != destination && count < crossings.len() {
        let triangle = patch.triangles.get(node)?;
        let packed = *patch.routes.get(node * patch.route_stride + column)?;
        let edge = usize::from((packed >> ((destination & 3) * 2)) & 3);
        let next = usize::try_from(*triangle.neighbors.get(edge)?).ok()?;
        let a = Vec3::from_array(patch.vertices[usize::from(triangle.vertices[edge])]);
        let b = Vec3::from_array(patch.vertices[usize::from(triangle.vertices[(edge + 1) % 3])]);
        crossings[count] = (a, b, from);
        from = edge_point(a, b, from, to);
        node = next;
        count += 1;
    }
    Some(
        crossings[..count]
            .iter()
            .rev()
            .fold(to, |target, &(a, b, start)| edge_point(a, b, start, target)),
    )
}

fn edge_point(a: Vec3, b: Vec3, from: Vec3, to: Vec3) -> Vec3 {
    let edge = b - a;
    let normal = -outward(a, b).normalize_or_zero();
    if normal == Vec2::ZERO {
        return (a + b) * 0.5;
    }
    let plane = normal.dot(horizontal(a));
    let target_distance = normal.dot(horizontal(to)) - plane;
    if target_distance > 0.0 {
        let weight = if horizontal(to - from).dot(horizontal(edge)) >= 0.0 {
            0.99
        } else {
            0.01
        };
        return a + edge * weight;
    }
    let distance = normal.dot(horizontal(from)) - plane;
    if distance == target_distance {
        return (a + b) * 0.5;
    }
    let point = from + (to - from) * (distance / (distance - target_distance));
    let start = a + edge * 0.001;
    let end = a + edge * 0.999;
    if (b - start).dot(point - start) <= 0.0 {
        start
    } else if (a - end).dot(point - end) <= 0.0 {
        end
    } else {
        point
    }
}

enum Trace {
    Arrived(usize, Vec3),
    Slide(Vec3),
    Blocked,
}

fn supported(patch: &LocationPatch, node: usize, mut position: Vec3) -> Step {
    let mut bearing = false;
    if let Some(floor) = patch.floor(node, position.x, position.z)
        && position.y < floor
    {
        position.y = floor;
        bearing = true;
    }
    Step {
        node,
        position,
        bearing,
    }
}

fn horizontal(point: Vec3) -> Vec2 {
    Vec2::new(point.x, point.z)
}

fn outward(a: Vec3, b: Vec3) -> Vec2 {
    Vec2::new(a.z - b.z, b.x - a.x)
}

fn trace(patch: &LocationPatch, node: usize, start: Vec3, goal: Vec3) -> Trace {
    let offset = horizontal(goal - start);
    if offset.length_squared() == 0.0 {
        return Trace::Arrived(node, goal);
    }
    let direction = offset.normalize();
    let line = Vec2::new(direction.y, -direction.x);
    let plane = line.dot(horizontal(start));
    let mut current = node;
    let mut previous = None;
    for _ in 0..256 {
        let triangle = &patch.triangles[current];
        let points = triangle
            .vertices
            .map(|vertex| Vec3::from_array(patch.vertices[usize::from(vertex)]));
        let edges = [0, 1, 2].map(|i| (points[i], points[(i + 1) % 3]));
        if edges.iter().all(|&(a, b)| {
            let normal = outward(a, b).normalize_or_zero();
            horizontal(goal).dot(normal) <= horizontal(a).dot(normal)
        }) {
            return Trace::Arrived(current, goal);
        }
        let mut crossing = None;
        for ((a, b), neighbor) in edges.into_iter().zip(triangle.neighbors) {
            let neighbor = usize::try_from(neighbor).ok();
            if neighbor.is_some() && neighbor == previous {
                continue;
            }
            let da = line.dot(horizontal(a)) - plane;
            let db = line.dot(horizontal(b)) - plane;
            if da * db > 0.0 || da == db {
                continue;
            }
            let k = (f64::from(da) / f64::from(da - db)).clamp(0.0, 1.0);
            let p = (a.as_dvec3() + (b - a).as_dvec3() * k).as_vec3();
            let from = direction.dot(horizontal(p - start));
            let to = direction.dot(horizontal(goal - p));
            if from < -0.00001 || to < -0.00001 {
                continue;
            }
            crossing = Some((a, b, p, neighbor));
            if neighbor.is_some() || (from != 0.0 && to != 0.0) {
                break;
            }
        }
        let Some((a, b, point, neighbor)) = crossing else {
            return Trace::Blocked;
        };
        if let Some(neighbor) = neighbor {
            previous = Some(current);
            current = neighbor;
            continue;
        }
        let normal = outward(a, b).normalize_or_zero();
        if normal == Vec2::ZERO {
            return Trace::Arrived(current, point);
        }
        let distance = normal.dot(horizontal(goal - point));
        let distance = if distance == 0.0 {
            0.0
        } else {
            distance + 0.001_f32.copysign(distance)
        };
        let projection = horizontal(goal) - normal * distance;
        return if projection == horizontal(goal) {
            Trace::Blocked
        } else {
            Trace::Slide(Vec3::new(projection.x, goal.y, projection.y))
        };
    }
    Trace::Arrived(current, Vec3::new(start.x, goal.y, start.z))
}

#[cfg(test)]
mod tests {
    use super::*;
    use storm_formats::location_patch::Triangle;

    #[test]
    fn walks_to_linked_ramp_and_slides_at_the_disconnected_edge() {
        let triangle = |vertices, normal, neighbors| Triangle {
            vertices,
            normal,
            neighbors,
            material: 0,
            flags: 0,
        };
        let mut patch = LocationPatch {
            bounds: [[0.0; 3], [1.0; 3]],
            triangles: vec![
                triangle([0, 2, 1], 0, [-1, 1, -1]),
                triangle([1, 2, 3], 1, [0, -1, -1]),
            ],
            vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0; 3]],
            normals: vec![[0.0, 1.0, 0.0], [-1.0, 1.0, -1.0]],
            grid_size: [1, 1],
            cells: vec![[0, 2]],
            cell_triangles: vec![0, 1],
            route_stride: 1,
            routes: vec![0xf7, 0xfc],
            materials: Vec::new(),
        };
        let start = Vec3::new(0.25, 0.0, 0.25);
        let goal = Vec3::new(0.9, 0.0, 0.65);
        let waypoint = next_waypoint(&patch, 0, start, 1, goal).unwrap();
        assert!((waypoint.x + waypoint.z - 1.0).abs() < 1e-6);
        let step = advance(&patch, 0, start, goal);
        assert_eq!(step.node, 1);
        assert!((step.position.y - 0.5501).abs() < 1e-6 && step.bearing);
        patch.triangles[0].neighbors[1] = -1;
        assert!(next_waypoint(&patch, 0, start, 1, goal).is_none());
        let blocked = advance(&patch, 0, start, goal);
        assert_eq!(blocked.node, 0);
        assert!(blocked.position.x > start.x && blocked.position.x + blocked.position.z < 1.0);
        assert_eq!(blocked.position.y, 0.0001);
    }
}

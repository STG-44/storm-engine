//! Angular collision volume and radial inertia from CameraFollow.
use crate::location::LocationCollisions;
use glam::Vec3;
use std::f32::consts::{FRAC_PI_4, PI, TAU};
use storm_core::EntityId;

const CLEARANCE: f32 = 0.25;
const PAN: f32 = FRAC_PI_4;
const TILT: f32 = PI * 0.16;

#[derive(Default)]
pub(super) struct Follow {
    pub(super) yaw: f32,
    distance: Option<f32>,
}

impl Follow {
    pub(super) fn update(
        &mut self,
        target: Vec3,
        yaw: f32,
        tilt: f32,
        radius: f32,
        elapsed: f32,
        collisions: Option<(&LocationCollisions, EntityId)>,
    ) -> Vec3 {
        if let Some(distance) = &mut self.distance {
            let delta = (yaw - self.yaw + PI).rem_euclid(TAU) - PI;
            if delta.abs() > 0.001 {
                self.yaw += delta * (elapsed * 5.0).min(1.0);
            }
            let next = collisions.map_or(radius, |(collision, location)| {
                find_radius(collision, location, target, self.yaw, tilt, radius)
            });
            let mut inertia = (elapsed * 10.0).min(0.99);
            if next > *distance {
                inertia *= 0.7;
            }
            *distance += inertia * (next - *distance);
        } else {
            self.yaw = yaw;
            self.distance = Some(radius);
        }
        target + direction(self.yaw, tilt) * self.distance.unwrap_or(radius)
    }

    pub(super) fn reset(&mut self) {
        self.distance = None;
    }
}

fn direction(yaw: f32, tilt: f32) -> Vec3 {
    let (pan_sin, pan_cos) = yaw.sin_cos();
    let (tilt_sin, tilt_cos) = tilt.sin_cos();
    Vec3::new(-tilt_cos * pan_sin, tilt_sin, -tilt_cos * pan_cos)
}

fn find_radius(
    collision: &LocationCollisions,
    location: EntityId,
    target: Vec3,
    yaw: f32,
    tilt: f32,
    radius: f32,
) -> f32 {
    let direction = direction(yaw, tilt);
    let (sin, cos) = yaw.sin_cos();
    let (left_sin, left_cos) = (yaw + PAN).sin_cos();
    let (right_sin, right_cos) = (yaw - PAN).sin_cos();
    let (down_sin, down_cos) = (-tilt + TILT).sin_cos();
    let (up_sin, up_cos) = (-tilt - TILT).sin_cos();
    let planes = [
        (Vec3::new(-left_cos, 0.0, left_sin), 0.0),
        (Vec3::new(right_cos, 0.0, -right_sin), 0.0),
        (Vec3::new(down_sin * sin, -down_cos, down_sin * cos), 0.0),
        (Vec3::new(-up_sin * sin, up_cos, -up_sin * cos), 0.0),
        (direction, radius),
    ];
    let horizontal = Vec3::new(-sin, 0.0, -cos);
    let vertical = Vec3::new(tilt.cos().abs(), tilt.sin(), 0.0).normalize_or_zero();
    let maximum = radius + CLEARANCE;
    let mut nearest = maximum;
    collision.nearby_faces(location, target, maximum, |face| {
        let (polygon, count) = clip_polygon(face.map(|p| p - target), &planes);
        let polygon = &polygon[..count];
        if polygon.len() < 3 {
            return;
        }
        let normal = (polygon[0] - polygon[1]).cross(polygon[0] - polygon[2]);
        if normal.length_squared() <= 1e-10 {
            return;
        }
        let normal = normal.normalize();
        let plane_distance = polygon[0].dot(normal);
        if plane_distance.abs() >= nearest {
            return;
        }
        let projection = normal * plane_distance;
        let intersection = plane_distance / normal.dot(direction);
        let sweep = if intersection.is_finite() && intersection >= 0.0 {
            direction * intersection - projection
        } else {
            Vec3::ZERO
        };
        let steps = ((sweep.length() * 3.0) as u32).clamp(1, 10);
        for step in 0..=steps {
            let sample = projection + sweep * (step as f32 / steps as f32);
            let point = closest(polygon, normal, sample);
            let distance = point.length();
            if distance >= nearest {
                continue;
            }
            let xz = point.x.hypot(point.z);
            let pan = if xz > 0.0 {
                attenuation(point.dot(horizontal) / xz, PAN)
            } else {
                1.0
            };
            let tilt = if distance > 0.0 {
                attenuation(Vec3::new(xz, point.y, 0.0).dot(vertical) / distance, TILT)
            } else {
                1.0
            };
            if pan > 0.0 && tilt > 0.0 {
                let weight = 1.0 - (1.0 - pan * tilt).abs().powf(1.5);
                nearest = nearest.min(maximum + (distance - maximum) * weight);
            }
        }
    });
    (nearest - CLEARANCE).clamp(0.1, radius)
}

fn attenuation(cosine: f32, limit: f32) -> f32 {
    let boundary = limit.cos();
    (cosine - boundary) / (1.0 - boundary)
}

fn clip_polygon(face: [Vec3; 3], planes: &[(Vec3, f32)]) -> ([Vec3; 10], usize) {
    let mut polygon = [Vec3::ZERO; 10];
    let mut output = [Vec3::ZERO; 10];
    polygon[..3].copy_from_slice(&face);
    let mut size = 3;
    for &(normal, distance) in planes {
        if size == 0 {
            break;
        }
        let mut count = 0;
        let mut previous = polygon[size - 1];
        let mut from = previous.dot(normal) - distance;
        for &current in &polygon[..size] {
            let to = current.dot(normal) - distance;
            if (from < 0.0 && to > 0.0) || (from > 0.0 && to < 0.0) {
                output[count] = previous.lerp(current, from / (from - to));
                count += 1;
            }
            if to <= 0.0 {
                output[count] = current;
                count += 1;
            }
            from = to;
            previous = current;
        }
        std::mem::swap(&mut polygon, &mut output);
        size = count;
    }
    (polygon, size)
}

fn closest(polygon: &[Vec3], normal: Vec3, sample: Vec3) -> Vec3 {
    let mut nearest = sample;
    let mut distance = f32::INFINITY;
    for (&start, &end) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        let edge = end - start;
        let length = edge.length_squared();
        if length > 0.0 && (start - end).cross(normal).dot(sample - start) < 0.0 {
            let projected = start + edge * (edge.dot(sample - start) / length).clamp(0.0, 1.0);
            let candidate = sample.distance_squared(projected);
            if candidate < distance {
                distance = candidate;
                nearest = projected;
            }
        }
    }
    nearest
}

#[cfg(test)]
mod tests {
    use super::*;
    use storm_formats::geometry::CollisionMesh;

    #[test]
    fn follow_volume_stops_short_of_the_wall_and_ignores_the_front_face() {
        let location = EntityId::from_raw(1);
        let collision = LocationCollisions::default();
        collision.add(
            location,
            EntityId::from_raw(2),
            CollisionMesh {
                vertices: vec![
                    [-2.0, -2.0, -2.0],
                    [2.0, -2.0, -2.0],
                    [2.0, 2.0, -2.0],
                    [-2.0, 2.0, -2.0],
                ],
                triangles: vec![[0, 1, 2], [0, 2, 3]],
            },
        );
        let radius = find_radius(&collision, location, Vec3::ZERO, 0.0, 0.0, 3.0);
        assert!((radius - 1.75).abs() < 1e-5, "wall radius {radius}");
        assert_eq!(
            find_radius(&collision, location, Vec3::ZERO, PI, 0.0, 3.0),
            3.0
        );
        let mut follow = Follow::default();
        let obstacles = Some((&collision, location));
        assert_eq!(
            follow.update(Vec3::ZERO, 0.0, 0.0, 3.0, 0.0, obstacles).z,
            -3.0
        );
        assert!((follow.update(Vec3::ZERO, 0.0, 0.0, 3.0, 0.05, obstacles).z + 2.375).abs() < 1e-5);
    }
}

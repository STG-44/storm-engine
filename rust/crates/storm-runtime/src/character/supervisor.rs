//! Native per-location actor membership, body contact and script update cadence.
use super::{Actor, HEIGHT, radius};
use glam::{Vec2, Vec3};
use std::{cell::RefCell, f32::consts::PI, rc::Weak};
use storm_core::EntityId;

#[derive(Default)]
pub(super) struct Supervisor {
    actors: Vec<Member>,
    time: f32,
    wave_time: f32,
    cursor: usize,
}

struct Member {
    id: EntityId,
    actor: Weak<RefCell<Actor>>,
    last_time: f32,
}

impl Supervisor {
    pub fn add(&mut self, id: EntityId, actor: Weak<RefCell<Actor>>) {
        self.actors.push(Member {
            id,
            actor,
            last_time: self.time,
        });
    }

    pub fn remove(&mut self, id: EntityId) {
        if let Some(index) = self.actors.iter().position(|member| member.id == id) {
            self.actors.swap_remove(index);
        }
    }

    pub fn ids(&self) -> impl Iterator<Item = EntityId> + '_ {
        self.actors.iter().map(|member| member.id)
    }

    pub fn actors(&self) -> impl Iterator<Item = (EntityId, &Weak<RefCell<Actor>>)> {
        self.actors.iter().map(|member| (member.id, &member.actor))
    }

    pub fn begin_updates(&mut self, elapsed: f32) {
        self.time += elapsed;
        self.wave_time += elapsed;
        if self.time > 10_000.0 {
            for actor in &mut self.actors {
                actor.last_time -= self.time;
            }
            self.time -= 10_000.0;
        }
        if self.cursor >= self.actors.len() && self.wave_time >= 0.1 {
            self.wave_time = 0.0;
            self.cursor = 0;
        }
    }

    pub fn next_update(&mut self) -> Option<(EntityId, f32)> {
        let entry = self.actors.get_mut(self.cursor)?;
        self.cursor += 1;
        let elapsed = self.time - entry.last_time;
        entry.last_time = self.time;
        Some((entry.id, elapsed))
    }
}

pub(super) struct Body {
    pub position: Vec3,
    pub moving: bool,
    pub fighting: bool,
    pub touching: bool,
}

pub(super) fn resolve_contacts<'a>(bodies: impl Iterator<Item = &'a mut Body>) {
    let mut bodies = bodies.collect::<Vec<_>>();
    let mut push_angle = 0.0_f32;
    for i in 0..bodies.len() {
        let (before, after) = bodies.split_at_mut(i + 1);
        let first = &mut *before[i];
        // The native pass takes one starting position for each outer actor.
        let origin = first.position;
        for second in after {
            let offset = origin - second.position;
            let mut horizontal = Vec2::new(offset.x, offset.z);
            let contact_radius = (radius(first.fighting) + radius(second.fighting)) * 0.5;
            let mut length_squared = horizontal.length_squared();
            if offset.y.abs() > HEIGHT || length_squared >= contact_radius * contact_radius {
                continue;
            }
            if length_squared <= 0.25 {
                let (sin, cos) = push_angle.sin_cos();
                horizontal = 0.5 * Vec2::new(cos, sin);
                length_squared = 0.25;
                push_angle += PI / 64.0;
            }
            let length = length_squared.sqrt();
            let push = horizontal * ((contact_radius - length) / length);
            let push = Vec3::new(push.x, 0.0, push.y);
            let (moving_share, standing_share) = if first.fighting {
                (0.999, 0.001)
            } else {
                (0.9, 0.1)
            };
            let (a, b) = match (first.moving, second.moving) {
                (true, false) => (moving_share, standing_share),
                (false, true) => (standing_share, moving_share),
                _ => (0.5, 0.5),
            };
            first.position += push * a;
            second.position -= push * b;
            first.touching = true;
            second.touching = true;
        }
    }
}

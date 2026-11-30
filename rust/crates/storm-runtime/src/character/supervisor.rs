//! Native per-location actor membership and script update cadence.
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
    last_time: f32,
}

impl Supervisor {
    pub fn add(&mut self, id: EntityId) {
        self.actors.push(Member {
            id,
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

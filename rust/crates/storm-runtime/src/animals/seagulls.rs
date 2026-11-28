//! The original seagull circling, redirection and frighten state.
use super::{centered, distance, setting, upper, yaw_matrix};
use crate::random::Random;
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use storm_render::model::MAX_MODEL_INSTANCES;

const SECTION: &str = "seagulls";

struct Gull {
    center: [f32; 2],
    height: f32,
    angle: f32,
    speed: f32,
    radius: f32,
    circle_time: u32,
    elapsed: u32,
    next_scream: u32,
}

pub(super) struct Seagulls {
    pub enabled: bool,
    pub start_y: f32,
    add_count: usize,
    radius: f32,
    speed: f32,
    distance: f32,
    height: f32,
    circle_time: u32,
    far_chance: u32,
    relax_time: u32,
    scream_time: u32,
    frighten_remaining: Option<u32>,
    camera: [f32; 2],
    birds: Vec<Gull>,
}

impl Seagulls {
    pub fn new(ini: &str) -> Self {
        Self {
            enabled: true,
            start_y: 0.0,
            add_count: setting(ini, SECTION, "add count", 20).min(MAX_MODEL_INSTANCES),
            radius: distance(ini, SECTION, "radius", 60.0).max(2.0),
            speed: distance(ini, SECTION, "angle speed", 30.0),
            distance: distance(ini, SECTION, "distance", 100.0),
            height: distance(ini, SECTION, "height", 50.0),
            circle_time: setting(ini, SECTION, "circle time", 1000_u32).max(1),
            far_chance: setting(ini, SECTION, "far choice", 4_u32).max(1),
            relax_time: setting(ini, SECTION, "relax time", 20_000_u32),
            scream_time: setting(ini, SECTION, "scream time", 15_000_u32).max(16),
            frighten_remaining: None,
            camera: [0.0; 2],
            birds: Vec::new(),
        }
    }

    pub fn add(&mut self, [x, _, z]: [f32; 3], random: &mut Random) {
        let batch = self.add_count.min(MAX_MODEL_INSTANCES - self.birds.len());
        for _ in 0..batch {
            let center_x = centered(random, self.distance) + x;
            let height = self.start_y + 40.0 + self.height * random.unit();
            let center_z = centered(random, self.distance) + z;
            let radius = upper(random, self.radius);
            let speed = upper(random, self.speed);
            let speed = if random.next() & 1 == 0 {
                -speed
            } else {
                speed
            };
            self.birds.push(Gull {
                center: [center_x, center_z],
                height,
                angle: TAU * random.unit(),
                speed,
                radius,
                circle_time: random.next() % self.circle_time,
                elapsed: 0,
                next_scream: (random.next() % (self.scream_time >> 3)) << 3,
            });
        }
    }

    pub fn hide(&mut self) {
        self.enabled = false;
        self.birds.clear();
    }

    pub fn frighten(&mut self) {
        if self.frighten_remaining.is_none() {
            self.frighten_remaining = Some(self.relax_time);
            self.scream_time >>= 1;
            for gull in &mut self.birds {
                gull.speed *= 2.0;
                gull.next_scream >>= 2;
            }
        }
    }

    pub fn advance(&mut self, delta: u32, random: &mut Random) {
        if !self.enabled {
            return;
        }
        if let Some(remaining) = self.frighten_remaining {
            self.frighten_remaining = remaining.checked_sub(delta).filter(|&ms| ms != 0);
            if self.frighten_remaining.is_none() {
                self.scream_time <<= 1;
                for gull in &mut self.birds {
                    gull.speed *= 0.5;
                }
            }
        }
        for gull in &mut self.birds {
            // The stock sound call is commented out, but its timer consumes RNG.
            if gull.next_scream == 0 {
                let half = self.scream_time >> 1;
                gull.next_scream = random.next() % half + half;
            } else {
                gull.next_scream = gull.next_scream.saturating_sub(delta);
            }
            gull.angle = (gull.angle + (gull.speed / 1_000_000.0) * delta as f32) % TAU;
            if gull.elapsed < gull.circle_time {
                gull.elapsed = gull.elapsed.saturating_add(delta);
                continue;
            }
            let old_radius = gull.radius;
            gull.radius = 2.0 + self.radius * random.unit();
            gull.elapsed = 0;
            gull.circle_time =
                ((self.circle_time as f32 * random.unit()) as u32).max(self.circle_time / 20);
            let (sin, cos) = gull.angle.sin_cos();
            let [x, z] = gull.center;
            let outer = [
                x + sin * (gull.radius + old_radius),
                z + cos * (gull.radius + old_radius),
            ];
            let inner = [
                x + sin * (old_radius - gull.radius),
                z + cos * (old_radius - gull.radius),
            ];
            gull.speed *= old_radius / gull.radius;
            let variation = centered(random, self.speed / 5.0);
            if (gull.speed + variation) * gull.speed < 0.0 {
                gull.speed -= variation;
            } else {
                gull.speed += variation;
            }
            let minimum_speed = self.radius * self.speed / gull.radius * 0.5;
            if gull.speed.abs() < minimum_speed {
                gull.speed = if gull.speed > 0.0 {
                    minimum_speed
                } else {
                    -minimum_speed
                };
            }
            let distance =
                |[x, z]: [f32; 2]| (self.camera[0] - x).abs() + (self.camera[1] - z).abs();
            if distance(outer) < distance(inner) && random.next() % self.far_chance == 1 {
                gull.center = outer;
                gull.speed = -gull.speed;
                gull.angle = (gull.angle + PI) % TAU;
            } else {
                gull.center = inner;
            }
        }
    }

    pub fn realize(&mut self, camera: [f32; 3], random: &mut Random) {
        if self.enabled {
            self.camera = [camera[0], camera[2]];
            if self.birds.is_empty() {
                self.add(camera, random);
            }
        }
    }

    pub fn matrices(&self) -> impl Iterator<Item = [f32; 16]> + '_ {
        self.birds.iter().filter(|_| self.enabled).map(|gull| {
            let (sin, cos) = gull.angle.sin_cos();
            let turn = if gull.speed > 0.0 {
                FRAC_PI_2
            } else {
                -FRAC_PI_2
            };
            yaw_matrix(
                gull.angle + turn,
                [
                    gull.center[0] + sin * gull.radius,
                    gull.height,
                    gull.center[1] + cos * gull.radius,
                ],
            )
        })
    }
}

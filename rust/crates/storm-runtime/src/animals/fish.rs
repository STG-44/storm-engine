//! The original camera-attracted schools and wave-relative presentation.
use super::{centered, distance, setting, upper, yaw_matrix};
use crate::{random::Random, sea::Surface};
use anyhow::Result;
use std::f32::consts::FRAC_PI_2;

const SECTION: &str = "fish schools";
const MAX_SCHOOLS: usize = 200;
const MAX_DEFLECTORS: usize = 150;

struct School {
    position: [f32; 3],
    velocity: [f32; 3],
    time: u32,
    time_divider: f32,
    amplitude: f32,
}

pub(super) struct FishSchools {
    pub enabled: bool,
    count: usize,
    distance: f32,
    schools: Vec<School>,
}

impl FishSchools {
    pub fn new(ini: &str) -> Self {
        Self {
            enabled: false,
            count: setting(ini, SECTION, "count", MAX_SCHOOLS).min(MAX_SCHOOLS),
            distance: distance(ini, SECTION, "distance", 100.0),
            schools: Vec::new(),
        }
    }

    pub fn initialize(&mut self, random: &mut Random) {
        self.schools = (0..self.count)
            .map(|_| {
                let (position, velocity) = spawn([0.0; 3], self.distance, random);
                School {
                    position,
                    velocity,
                    time: 0,
                    time_divider: upper(random, 100.0),
                    amplitude: 0.01 * random.unit(),
                }
            })
            .collect();
    }

    pub fn advance(&mut self, camera: [f32; 3], delta: u32, random: &mut Random) {
        if !self.enabled {
            return;
        }
        for index in 0..self.schools.len() {
            // The stock code measures X twice in this respawn condition.
            if 2.0 * (self.schools[index].position[0] - camera[0]).abs() > 70.0 {
                let school = &mut self.schools[index];
                (school.position, school.velocity) = spawn(camera, self.distance, random);
            }
            let position = self.schools[index].position;
            let mut repulsion = [0.0; 3];
            // Native iteration updates positions in place, so later schools
            // see already advanced neighbors earlier in the list.
            for (other, school) in self.schools.iter().take(MAX_DEFLECTORS).enumerate() {
                if other == index {
                    continue;
                }
                let difference: [f32; 3] =
                    std::array::from_fn(|axis| school.position[axis] - position[axis]);
                let range = length(difference).max(1e-10);
                for (total, component) in repulsion.iter_mut().zip(normalized(difference)) {
                    *total += 10.5 * component / range;
                }
            }
            let heading = normalized(std::array::from_fn(|axis| {
                0.9 * (camera[axis] - position[axis]) - repulsion[axis]
            }));
            let school = &mut self.schools[index];
            school.velocity = normalized(std::array::from_fn(|axis| {
                school.velocity[axis] + 0.012 * heading[axis]
            }));
            let step = delta as f32 / 1000.0;
            for (coordinate, speed) in school.position.iter_mut().zip(school.velocity) {
                *coordinate += step * speed;
            }
            school.time = school.time.wrapping_add(delta);
        }
    }

    pub fn matrices(&self, surface: &Surface) -> Result<Vec<[f32; 16]>> {
        self.schools
            .iter()
            .map(|school| {
                let angle = school.velocity[2].atan2(school.velocity[0]);
                let time = school.time as f32 / school.time_divider;
                let offset = school.amplitude * time.sin();
                let phase = angle + FRAC_PI_2;
                let x = school.position[0] + offset * phase.cos();
                let z = school.position[2] + offset * phase.sin();
                let y = surface.sample(x, z)?.height - 0.05;
                let yaw =
                    FRAC_PI_2 - angle - (school.amplitude * (FRAC_PI_2 / 10.0) / 0.1) * time.cos();
                Ok(yaw_matrix(yaw, [x, y, z]))
            })
            .collect()
    }
}

fn spawn([x, _, z]: [f32; 3], distance: f32, random: &mut Random) -> ([f32; 3], [f32; 3]) {
    (
        [
            x + centered(random, distance),
            0.0,
            z + centered(random, distance),
        ],
        normalized([centered(random, 1.0), 0.0, centered(random, 1.0)]),
    )
}

fn length([x, y, z]: [f32; 3]) -> f32 {
    (x * x + y * y + z * z).sqrt()
}

fn normalized(vector: [f32; 3]) -> [f32; 3] {
    let length = length(vector);
    if length > 0.0 {
        vector.map(|component| component / length)
    } else {
        vector
    }
}

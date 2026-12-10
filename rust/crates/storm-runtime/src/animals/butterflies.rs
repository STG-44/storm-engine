//! The original six-vertex butterfly, split into two instanced wings.
use super::{centered, distance, setting, upper};
use crate::random::Random;
use std::f32::consts::PI;
use storm_formats::texture::Texture;
use storm_render::model::{Mesh, ModelAsset, ModelInstance, ModelVertex};

const SECTION: &str = "butterflies";
const SIDE: f32 = 0.05;
const ACTIVITY_TIME: f32 = 20_000.0;
const DISPLACE_TIME: f32 = 300.0;
const LAND_EPSILON: f32 = 0.05;

pub(super) struct Butterflies {
    pub enabled: bool,
    count: usize,
    distance: f32,
    height_time: u32,
    insects: Vec<Butterfly>,
}

impl Butterflies {
    pub fn new(ini: &str) -> Self {
        Self {
            enabled: false,
            count: setting(ini, SECTION, "count", 200_usize).min(200),
            distance: distance(ini, SECTION, "distance", 100.0),
            height_time: 0,
            insects: Vec::new(),
        }
    }

    pub fn initialize(&mut self, random: &mut Random) {
        self.insects = (0..self.count)
            .map(|_| Butterfly::new(self.distance, random))
            .collect();
    }

    pub fn touch(&mut self, x: f32, z: f32, random: &mut Random) {
        for insect in &mut self.insects {
            if !insect.active
                && (x - insect.position[0]).abs() + (z - insect.position[2]).abs() <= 1.5
            {
                insect.take_off(random);
            }
        }
    }

    pub fn advance(
        &mut self,
        delta: u32,
        camera: [f32; 3],
        random: &mut Random,
        trace: impl Fn([f32; 3], [f32; 3]) -> Option<f32>,
    ) {
        if !self.enabled {
            return;
        }
        self.height_time = self.height_time.saturating_add(delta);
        for insect in &mut self.insects {
            if self.height_time > 250 {
                let [x, _, z] = insect.position;
                insect.floor = trace([x, 1000.0, z], [x, -1000.0, z])
                    .map_or(-1000.0, |hit| -1000.0 + (1.0 - hit) * 2000.0);
            }
            insect.advance(delta, camera, random, &trace);
        }
    }

    pub fn placements(&self) -> impl Iterator<Item = ModelInstance> + '_ {
        self.insects
            .iter()
            .filter(|_| self.enabled)
            .flat_map(|insect| [-1.0, 1.0].map(|side| insect.wing(side)))
    }
}

struct Butterfly {
    position: [f32; 3],
    heading: [f32; 2],
    displacement: [f32; 2],
    displacement_time: i32,
    floor: f32,
    phase: f32,
    duration: i32,
    flight_time: i32,
    wait_time: i32,
    active: bool,
    uv: [f32; 4],
}

impl Butterfly {
    fn new(radius: f32, random: &mut Random) -> Self {
        let uv = [
            0.25,
            0.25,
            (random.next() % 4) as f32 * 0.25,
            (random.next() % 4) as f32 * 0.25,
        ];
        let mut position = std::array::from_fn(|_| centered(random, radius));
        let heading = direction(random);
        let dx = centered(random, 1.0);
        let dy = centered(random, 1.0);
        let dz = centered(random, 1.0);
        let length = (dx * dx + dy * dy + dz * dz).sqrt();
        let displacement = if length > 0.0 {
            [dx / length, dz / length]
        } else {
            [0.0; 2]
        };
        let displacement_time = (DISPLACE_TIME * random.unit()) as i32;
        let active = random.next() & 1 != 0;
        let (duration, flight_time, wait_time) = if active {
            let duration = upper(random, ACTIVITY_TIME) as i32;
            (duration, (duration as f32 * random.unit()) as i32, 0)
        } else {
            position[1] = 0.0;
            let wait_time = (ACTIVITY_TIME * random.unit()) as i32;
            (upper(random, ACTIVITY_TIME) as i32, 0, wait_time)
        };
        Self {
            position,
            heading,
            displacement,
            displacement_time,
            floor: 0.0,
            phase: 0.0,
            duration,
            flight_time,
            wait_time,
            active,
            uv,
        }
    }

    fn take_off(&mut self, random: &mut Random) {
        self.duration = upper(random, ACTIVITY_TIME) as i32;
        self.flight_time = 0;
        self.wait_time = 0;
        self.active = true;
    }

    fn advance(
        &mut self,
        delta: u32,
        camera: [f32; 3],
        random: &mut Random,
        trace: &impl Fn([f32; 3], [f32; 3]) -> Option<f32>,
    ) {
        let elapsed = i32::try_from(delta).unwrap_or(i32::MAX);
        if !self.active {
            self.wait_time = self.wait_time.saturating_sub(elapsed);
            if self.wait_time < 0 {
                self.take_off(random);
                return;
            }
        }
        self.flight_time = self.flight_time.saturating_add(elapsed);
        if self.flight_time > self.duration {
            if (self.position[1] - self.floor).abs() < LAND_EPSILON {
                self.position[1] = self.floor;
                self.wait_time = (ACTIVITY_TIME * random.unit()) as i32;
                self.active = false;
                return;
            }
            if self.position[1] < self.floor {
                self.flight_time = 0;
                self.position[1] = self.floor;
            }
        }
        self.displacement_time = self.displacement_time.saturating_sub(elapsed);
        if self.displacement_time < 0 {
            self.displacement = direction(random);
            self.displacement_time = (DISPLACE_TIME * random.unit()) as i32;
        }
        let seconds = delta as f32 / 1000.0;
        let turn = 10.0 * random.unit() * seconds;
        self.heading = normalized(std::array::from_fn(|axis| {
            self.heading[axis] + turn * self.displacement[axis]
        }))
        .unwrap_or(self.heading);
        // The retained C++ expression divides the two integer timers first.
        let activity = (1.0 - (self.flight_time / self.duration) as f32).max(0.4);
        self.phase = (self.phase + activity * seconds * 30.0) % PI;
        let movement = 1.1 * seconds;
        let [x, y, z] = self.position;
        let finish = [
            x + movement * self.heading[0],
            y,
            z + movement * self.heading[1],
        ];
        if (self.flight_time < self.duration || (y - self.floor).abs() > movement + LAND_EPSILON)
            && trace(self.position, finish).is_some()
        {
            self.heading = self.heading.map(|part| -part);
        }
        self.position[0] += movement * self.heading[0];
        self.position[2] += movement * self.heading[1];
        let rising = if activity > 0.5 {
            random.next() % 6 != 1
        } else {
            random.next() % 10 == 1
        };
        self.position[1] += if rising { movement } else { -movement };
        if self.position[1] > self.floor + 4.0 {
            self.flight_time = self.duration;
        }
        if self.position[1] < self.floor {
            self.flight_time = 0;
        }
        if (self.position[0] - camera[0]).abs() + (self.position[2] - camera[2]).abs() > 17.0 {
            self.position = [
                camera[0] + centered(random, 10.0),
                camera[1] + upper(random, 1.0),
                camera[2] + centered(random, 10.0),
            ];
        }
    }

    fn wing(&self, side: f32) -> ModelInstance {
        let [forward_x, forward_z] = self.heading;
        let [right_x, right_z] = [-forward_z, forward_x];
        let (sin, cos) = self.phase.sin_cos();
        let [x, y, z] = self.position;
        ModelInstance {
            matrix: [
                side * cos * right_x,
                sin,
                side * cos * right_z,
                0.0,
                -side * sin * right_x,
                cos,
                -side * sin * right_z,
                0.0,
                forward_x,
                0.0,
                forward_z,
                0.0,
                x,
                y,
                z,
                1.0,
            ],
            uv: self.uv,
            tint: [1.0; 4],
        }
    }
}

fn direction(random: &mut Random) -> [f32; 2] {
    normalized([centered(random, 1.0), centered(random, 1.0)]).unwrap_or([1.0, 0.0])
}

fn normalized([x, z]: [f32; 2]) -> Option<[f32; 2]> {
    let length = x.hypot(z);
    (length > 0.0).then(|| [x / length, z / length])
}

pub(super) fn wing_asset(texture: Texture) -> ModelAsset {
    let mesh = Mesh {
        lighting: None,
        environment_map: None,
        ship_node: None,
        dynamic: None,
        vertices: [
            ([SIDE, 0.0, SIDE], [0.0, 1.0]),
            ([SIDE, 0.0, -SIDE], [0.0, 0.0]),
            ([0.0, 0.0, SIDE], [1.0, 1.0]),
            ([0.0, 0.0, -SIDE], [1.0, 0.0]),
        ]
        .map(|(position, uv)| ModelVertex {
            uv1: [0.0; 2],
            position,
            uv,
            normal: [0.0, 1.0, 0.0],
            color: [1.0; 4],
        })
        .into(),
        indices: vec![0, 1, 3, 0, 3, 2],
        texture: 0,
        sail: None,
        rigging: None,
    };
    ModelAsset {
        root_box_size: None,
        native_box_size: None,
        sail_damage: None,
        ship: Default::default(),
        ship_state: Default::default(),
        meshes: vec![mesh],
        textures: vec![texture],
        environment_maps: Vec::new(),
        center: [0.0; 3].into(),
        radius: SIDE * 2.0,
        geometry_files: 0,
        sails: 0,
        rigging_stats: Default::default(),
    }
}

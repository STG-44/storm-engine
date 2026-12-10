//! Location light definitions and native oscillator state.
use crate::{
    GameDirectory,
    config::{ini_field, ini_section},
    random::Random,
};
use anyhow::{Result, ensure};
use glam::Vec3;
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use storm_render::model::{MAX_MODEL_POINT_LIGHTS, PointLight};

const MAX_LOCATION_LIGHTS: usize = 1024;

#[derive(Clone, Copy, Default)]
struct Definition {
    rgb: [f32; 3],
    range: f32,
    attenuation: [f32; 3],
    amplitude: [f32; 2],
    frequency: [f32; 2],
}

#[derive(Clone, Default)]
pub(super) struct Catalog(Rc<BTreeMap<String, Definition>>);

impl Catalog {
    pub(super) fn load(game: &GameDirectory) -> Result<Self> {
        let Some(bytes) = game.read_optional("RESOURCE/INI/lights.ini", 1024 * 1024)? else {
            return Ok(Self::default());
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut definitions = BTreeMap::new();
        for name in text
            .lines()
            .filter_map(|line| ini_section(line.trim_ascii()))
        {
            let value = |field, default| {
                ini_field(&text, name, field)
                    .and_then(|raw| raw.split(';').next()?.trim().parse::<f32>().ok())
                    .filter(|value| value.is_finite())
                    .unwrap_or(default)
            };
            let mut amplitude = [value("flicker", 0.0), value("flickerSlow", 0.0)]
                .map(|value| value.clamp(0.0, 1.0));
            let mut frequency = [value("freq", 0.0), value("freqSlow", 0.0)];
            for (strength, rate) in amplitude.iter_mut().zip(&mut frequency) {
                if *strength == 0.0 || *rate <= 0.0 {
                    *strength = 0.0;
                    *rate = 0.0;
                }
            }
            definitions
                .entry(name.to_ascii_lowercase())
                .or_insert(Definition {
                    rgb: [value("r", 1.0), value("g", 1.0), value("b", 1.0)],
                    range: value("range", 10.0),
                    attenuation: [value("att0", 0.0), value("att1", 0.0), value("att2", 1.0)],
                    amplitude,
                    frequency,
                });
        }
        Ok(Self(Rc::new(definitions)))
    }
}

#[derive(Default)]
struct Room {
    lamps: Vec<Lamp>,
    visible: Rc<[PointLight]>,
}

#[derive(Clone, Default)]
pub(crate) struct LocationLights(Rc<RefCell<Room>>);

impl LocationLights {
    pub(super) fn add(&self, catalog: &Catalog, name: &str, position: [f32; 3]) -> Result<bool> {
        let Some(&definition) = catalog.0.get(&name.to_ascii_lowercase()) else {
            return Ok(false);
        };
        ensure!(
            position.into_iter().all(f32::is_finite),
            "nonfinite location light position"
        );
        let mut room = self.0.borrow_mut();
        ensure!(
            room.lamps.len() < MAX_LOCATION_LIGHTS,
            "location light budget"
        );
        room.lamps.push(Lamp {
            position,
            definition,
            gain: 1.0,
            ..Lamp::default()
        });
        Ok(true)
    }

    pub(super) fn clear(&self) {
        *self.0.borrow_mut() = Room::default();
    }

    pub(super) fn advance(&self, delta: u32, random: &mut Random) {
        for lamp in &mut self.0.borrow_mut().lamps {
            lamp.advance(delta as f32 * 0.001, random);
        }
    }

    pub(crate) fn realize(&self, camera: [f32; 3], delta: u32) {
        let mut room = self.0.borrow_mut();
        let nearest = nearest_lights(
            room.lamps
                .iter()
                .enumerate()
                .map(|(index, lamp)| (index, lamp.position)),
            camera,
        );
        let increase = (delta as f32 * 0.255) as u8;
        for (index, lamp) in room.lamps.iter_mut().enumerate() {
            lamp.intensity = if nearest.contains(&index) {
                lamp.intensity.saturating_add(increase)
            } else {
                0
            };
        }
        room.visible = room.lamps.iter().map(Lamp::point).collect();
    }

    pub(crate) fn points(&self) -> Rc<[PointLight]> {
        self.0.borrow().visible.clone()
    }
}

pub(crate) fn nearest_lights(
    positions: impl Iterator<Item = (usize, [f32; 3])>,
    origin: [f32; 3],
) -> Vec<usize> {
    let origin = Vec3::from_array(origin);
    let mut distances = positions
        .map(|(index, position)| {
            (
                index,
                (origin - Vec3::from_array(position)).length_squared() + 2.0,
            )
        })
        .collect::<Vec<_>>();
    distances.sort_by(|a, b| a.1.total_cmp(&b.1));
    // The native distance-ordered set keeps the first light at equal distance.
    distances.dedup_by(|a, b| a.1 == b.1);
    distances
        .into_iter()
        .take(MAX_MODEL_POINT_LIGHTS)
        .map(|(index, _)| index)
        .collect()
}

#[derive(Default)]
struct Lamp {
    position: [f32; 3],
    definition: Definition,
    time: [f32; 2],
    fast: f32,
    slow: [f32; 2],
    gain: f32,
    intensity: u8,
}

impl Lamp {
    fn advance(&mut self, seconds: f32, random: &mut Random) {
        let [fast, slow] = self.definition.frequency;
        let [fast_amp, slow_amp] = self.definition.amplitude;
        if fast > 0.0 {
            self.time[0] += seconds;
            if self.time[0] > fast.recip() {
                self.time[0] -= fast.recip();
                self.fast = (1.0 - random.scaled(2.0)) * fast_amp;
            }
        }
        let mut phase = 0.0;
        if slow > 0.0 {
            self.time[1] += seconds;
            phase = self.time[1] * slow;
            if phase >= 1.0 {
                phase = 0.0;
                self.time[1] -= slow.recip();
                self.slow = [self.slow[1], (1.0 - random.scaled(2.0)) * slow_amp];
            }
        }
        let [last, next] = self.slow;
        self.gain = (1.0 + self.fast + last + phase * (next - last)).max(0.0);
    }

    fn point(&self) -> PointLight {
        let gain = self.gain * f32::from(self.intensity) / 255.0;
        PointLight {
            position: self.position,
            rgb: self.definition.rgb.map(|value| value * gain),
            range: self.definition.range,
            attenuation: self.definition.attenuation,
        }
    }
}

use crate::random::{RAND_MAX, Random};
use glam::Vec3;
use std::f32::consts::TAU;
use storm_render::model::LocationSprite;

const PARTICLES_PER_SPLASH: usize = 64;

#[derive(Default)]
pub(super) struct Splashes([Option<Splash>; 4]);

impl Splashes {
    pub fn add(&mut self, position: Vec3, random: &mut Random) {
        let Some(slot) = self.0.iter_mut().find(|slot| slot.is_none()) else {
            return;
        };
        *slot = Some(Splash {
            time: 0.0,
            angle: 0.0,
            particles: std::array::from_fn(|_| Droplet::new(position, random)),
        });
    }

    pub fn realize(&mut self, seconds: f32) -> Vec<LocationSprite> {
        let seconds = seconds * 0.9;
        let mut sprites = Vec::new();
        for (index, entry) in self.0.iter_mut().enumerate() {
            let Some(splash) = entry else { continue };
            if splash.time >= 1.0 {
                *entry = None;
            } else {
                splash.advance(index, seconds, &mut sprites);
            }
        }
        sprites
    }
}

struct Splash {
    time: f32,
    angle: f32,
    particles: [Droplet; PARTICLES_PER_SPLASH],
}

impl Splash {
    fn advance(&mut self, slot: usize, seconds: f32, sprites: &mut Vec<LocationSprite>) {
        let fade = if self.time < 0.1 {
            self.time * 10.0
        } else if self.time > 0.5 {
            1.0 - (self.time - 0.5) / 0.5
        } else {
            1.0
        };
        let alpha = f32::from((fade * 255.0 * 0.2) as u8) / 255.0;
        // The native loop advances the angle at the splash slot index once per droplet.
        let spin = self.particles[slot].spin * seconds;
        for droplet in &mut self.particles {
            droplet.position += droplet.velocity * seconds;
            droplet.velocity.y -= 9.8 * seconds;
            self.angle += spin;
        }
        self.time += seconds * 1.4;
        sprites.extend(
            self.particles
                .iter()
                .enumerate()
                .map(|(index, droplet)| LocationSprite {
                    position: droplet.position.to_array(),
                    angle: if index == slot { self.angle } else { 0.0 },
                    size: droplet.size,
                    frame: 0,
                    shade: 1.0,
                    alpha,
                }),
        );
    }
}

struct Droplet {
    position: Vec3,
    velocity: Vec3,
    spin: f32,
    size: f32,
}

impl Droplet {
    fn new(position: Vec3, random: &mut Random) -> Self {
        let heading = random.next() as f32 * (TAU / RAND_MAX as f32);
        let radius = random.next() as f32 * (0.28 / RAND_MAX as f32);
        let lift = 1.0 + random.next() as f32 * (3.0 / RAND_MAX as f32);
        let (sine, cosine) = heading.sin_cos();
        Self {
            position: position + Vec3::new(radius * sine, 0.0, radius * cosine),
            velocity: Vec3::new(0.3 * sine, lift, 0.3 * cosine),
            spin: ((random.next() & 7) as f32 * (1.0 / 7.0) - 0.5) * 0.2,
            size: 0.5 + random.next() as f32 * (0.5 / RAND_MAX as f32),
        }
    }
}

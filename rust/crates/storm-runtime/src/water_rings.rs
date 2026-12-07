//! The original character water-ring pool and its water-sampled grids.
use crate::{GameDirectory, NativeHost, random::Random, sea::Seas};
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    f32::consts::{FRAC_PI_2, PI},
    rc::Rc,
};
use storm_core::{Entity, EntityDestroy, EntityId, EntityInit, LayerType, Message, Stage, Value};
use storm_formats::texture::Texture;
use storm_render::{
    model::{SurfaceOverlayVertex, WaterRingsDraw},
    texture_paths::TexturePaths,
};
use storm_sim::ship_rocking::SeaSurface;

pub(crate) const CLASS: &str = "WaterRings";
const MAX_RINGS: usize = 25;
const FADE_IN: u32 = 200;
const FADE_OUT: u32 = 1200;
const DURATION: u32 = FADE_IN + FADE_OUT;

pub(crate) struct RingRequest {
    pub(crate) owner: EntityId,
    pub(crate) x: f32,
    pub(crate) z: f32,
    pub(crate) angle: f32,
    pub(crate) moving: bool,
    pub(crate) running: bool,
    pub(crate) swimming: bool,
}

impl RingRequest {
    pub(crate) fn message(&self) -> Result<Message> {
        Message::new(
            "ffflll",
            vec![
                Value::Float(self.x),
                Value::Float(self.z),
                Value::Float(self.angle),
                Value::Long(i32::from(self.moving)),
                Value::Long(i32::from(self.running)),
                Value::Long(i32::from(self.swimming)),
            ],
        )
    }
}

#[derive(Clone, Default)]
pub(crate) struct WaterRings(Rc<RefCell<BTreeMap<u64, WaterRingsDraw>>>);

impl WaterRings {
    pub(crate) fn register(host: &mut NativeHost, game: GameDirectory) -> Result<()> {
        let rings = Self::default();
        let draws = rings.clone();
        let seas = host.seas.clone();
        let paths = host.texture_paths.clone();
        let random = host.random.clone();
        if host.entities.register_class(CLASS, move || {
            Ok(Box::new(Actor {
                id: EntityId::INVALID,
                sea: EntityId::INVALID,
                game: game.clone(),
                seas: seas.clone(),
                paths: paths.clone(),
                random: random.clone(),
                draws: draws.clone(),
                texture: None,
                slots: [None; MAX_RINGS],
            }))
        })? {
            host.water_rings = Some(rings);
        }
        Ok(())
    }

    pub(crate) fn draws(&self, live: impl Fn(EntityId) -> bool) -> Vec<WaterRingsDraw> {
        self.0
            .borrow()
            .iter()
            .filter(|&(&owner, _)| live(EntityId::from_raw(owner)))
            .map(|(_, draw)| draw.clone())
            .collect()
    }
}

struct Actor {
    id: EntityId,
    sea: EntityId,
    game: GameDirectory,
    seas: Option<Seas>,
    paths: Rc<RefCell<TexturePaths>>,
    random: Rc<RefCell<Random>>,
    draws: WaterRings,
    texture: Option<Rc<Texture>>,
    slots: [Option<Ring>; MAX_RINGS],
}

#[derive(Clone, Copy)]
struct Ring {
    x: f32,
    z: f32,
    sin: f32,
    cos: f32,
    age: u32,
}

impl Ring {
    fn grid(
        self,
        surface: &mut impl SeaSurface,
        vertices: &mut Vec<SurfaceOverlayVertex>,
    ) -> Result<()> {
        let age = self.age as f32;
        let fade = if self.age < FADE_IN {
            age / FADE_IN as f32
        } else {
            1.0 - (self.age - FADE_IN) as f32 / FADE_OUT as f32
        };
        let alpha = f32::from((50.0 * fade) as u8) / 255.0;
        let radius = 0.4 + 1.5 * age / DURATION as f32;
        for row in 0..3 {
            for col in 0..3 {
                let gx = col as f32 - 1.0;
                let gz = row as f32 - 1.0;
                let x = self.x + radius * (gx * self.cos + gz * self.sin);
                let z = self.z + radius * (gz * self.cos - gx * self.sin);
                vertices.push(SurfaceOverlayVertex {
                    position: [x, 0.01 + surface.wave_xz(x, z)?, z],
                    uv: [col as f32 * 0.25, row as f32 * 0.5],
                    alpha,
                });
            }
        }
        Ok(())
    }
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        self.id = context.id;
        self.sea = context.manager.first_id("sea").unwrap_or(EntityId::INVALID);
        self.texture = self
            .game
            .load_texture(&self.paths.borrow(), "ring.tga")?
            .map(Rc::new);
        context.manager.set_layer_type(1, LayerType::Realize)?;
        context.manager.add_to_layer(1, context.id, 65551)?;
        Ok(true)
    }

    fn process_message(&mut self, message: &mut Message) -> Result<u64> {
        let Some(slot) = self.slots.iter_mut().find(|slot| slot.is_none()) else {
            return Ok(0);
        };
        let x = message.float()?;
        let z = message.float()?;
        let angle = message.float()?;
        ensure!(
            [x, z, angle].into_iter().all(f32::is_finite),
            "nonfinite water ring"
        );
        let range = FRAC_PI_2 / 1.5;
        let angle = angle + PI + (range * self.random.borrow_mut().unit() - range * 0.5);
        let moving = message.long()? != 0;
        let running = message.long()? != 0;
        let swimming = message.long()? != 0;
        if moving || running || swimming {
            // All three native motion states use the atlas's left half.
            let (sin, cos) = angle.sin_cos();
            *slot = Some(Ring {
                x,
                z,
                sin,
                cos,
                age: 0,
            });
        }
        Ok(0)
    }

    fn process_stage_checked(&mut self, stage: Stage, delta_ms: u32) -> Result<()> {
        if stage != Stage::Realize {
            return Ok(());
        }
        let Some(mut sea) = self.seas.as_ref().and_then(|seas| seas.surface(self.sea)) else {
            self.draws.0.borrow_mut().remove(&self.id.raw());
            return Ok(());
        };
        let mut vertices = Vec::new();
        for slot in &mut self.slots {
            let Some(ring) = slot else { continue };
            if ring.age > DURATION {
                *slot = None;
                continue;
            }
            if self.texture.is_some() {
                ring.grid(&mut sea, &mut vertices)?;
            }
            ring.age = ring.age.saturating_add(delta_ms);
        }
        let mut draws = self.draws.0.borrow_mut();
        if let Some(texture) = self.texture.as_ref().filter(|_| !vertices.is_empty()) {
            draws.insert(
                self.id.raw(),
                WaterRingsDraw {
                    texture: texture.clone(),
                    vertices: vertices.into(),
                },
            );
        } else {
            draws.remove(&self.id.raw());
        }
        Ok(())
    }

    fn destroy(&mut self, _: &mut EntityDestroy<'_>) -> Result<()> {
        self.draws.0.borrow_mut().remove(&self.id.raw());
        Ok(())
    }
}

//! Location-owned lamp swarms and character water-entry particles.
mod splashes;

use crate::{
    GameDirectory, NativeHost,
    random::{RAND_MAX, Random},
};
use anyhow::{Result, bail, ensure};
use glam::Vec3;
use splashes::Splashes;
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::BTreeMap,
    f32::consts::TAU,
    rc::Rc,
};
use storm_core::{
    Entity, EntityDestroy, EntityId, EntityInit, EntityMessage, LayerType, Message, Stage,
};
use storm_formats::texture::Texture;
use storm_render::{
    model::{LocationSprite, LocationSpriteDraw, LocationSpriteMaterial},
    texture_paths::TexturePaths,
};

pub(super) const CLASS: &str = "LocationEffects";
const RADIUS: f32 = 0.6;
const MAX_DISTANCE: f32 = 20.0;

#[derive(Default)]
struct View {
    camera: Cell<[f32; 3]>,
    draws: RefCell<BTreeMap<u64, Draws>>,
}

struct Draws {
    lamp_flies: Option<LocationSpriteDraw>,
    splashes: Option<LocationSpriteDraw>,
}

#[derive(Clone, Default)]
pub(crate) struct Effects(Rc<View>);

impl Effects {
    pub(super) fn register(host: &mut NativeHost, game: GameDirectory) -> Result<()> {
        let effects = Self::default();
        let view = effects.clone();
        let textures = host.texture_paths.clone();
        let random = host.random.clone();
        if host.entities.register_class(CLASS, move || {
            Ok(Box::new(Actor {
                id: EntityId::INVALID,
                view: view.clone(),
                game: game.clone(),
                textures: textures.clone(),
                random: random.clone(),
                fly_atlas: OnceCell::new(),
                splash_atlas: OnceCell::new(),
                lamps: Vec::new(),
                splashes: Splashes::default(),
            }))
        })? {
            host.location_effects = Some(effects);
        }
        Ok(())
    }

    pub(crate) fn set_camera(&self, camera: [f32; 3]) {
        self.0.camera.set(camera);
    }

    pub(crate) fn lamp_flies(&self, id: EntityId) -> Option<LocationSpriteDraw> {
        self.0.draws.borrow().get(&id.raw())?.lamp_flies.clone()
    }

    pub(crate) fn splashes(&self, id: EntityId) -> Option<LocationSpriteDraw> {
        self.0.draws.borrow().get(&id.raw())?.splashes.clone()
    }
}

struct Actor {
    id: EntityId,
    view: Effects,
    game: GameDirectory,
    textures: Rc<RefCell<TexturePaths>>,
    random: Rc<RefCell<Random>>,
    fly_atlas: OnceCell<Option<Rc<Texture>>>,
    splash_atlas: OnceCell<Option<Rc<Texture>>>,
    lamps: Vec<Lamp>,
    splashes: Splashes,
}

impl Actor {
    fn load_atlas(&self, atlas: &OnceCell<Option<Rc<Texture>>>, name: &str) -> Result<()> {
        if atlas.get().is_none() {
            let texture = self.game.load_texture(&self.textures.borrow(), name)?;
            let _ = atlas.set(texture.map(Rc::new));
        }
        Ok(())
    }
}

struct Lamp {
    center: Vec3,
    flies: Vec<Fly>,
}

struct Fly {
    ax: f32,
    ay: f32,
    a: f32,
    kx: f32,
    ky: f32,
    k: f32,
    angle: f32,
    frame: f32,
    sprite: Option<LocationSprite>,
}

impl Lamp {
    fn new(center: Vec3, random: &mut Random) -> Self {
        let count = 1 + (random.next() & 7);
        let speed = |random: &mut Random| {
            let amount = 0.8 + random.next() as f32 * (0.4 / RAND_MAX as f32);
            if random.next() & 1 == 0 {
                amount
            } else {
                -amount
            }
        };
        let flies = (0..count)
            .map(|_| Fly {
                ax: random.scaled(TAU),
                ay: random.scaled(TAU),
                kx: speed(random),
                ky: speed(random),
                a: random.scaled(TAU),
                k: speed(random),
                angle: 0.0,
                frame: (random.next() & 3) as f32,
                sprite: None,
            })
            .collect();
        Self { center, flies }
    }

    fn realize(&mut self, camera: Vec3, seconds: f32) {
        let direction = camera - self.center;
        let distance_squared = direction.length_squared();
        if distance_squared > MAX_DISTANCE * MAX_DISTANCE {
            return;
        }
        let distance = distance_squared.sqrt();
        let direction = direction.normalize_or_zero();
        let alpha = quantize(3.0 * (1.0 - distance / MAX_DISTANCE));
        let dax = seconds * 1.3;
        let day = seconds * 1.4;
        let da = seconds * 5.6;
        for fly in &mut self.flies {
            fly.ax += dax * fly.kx;
            fly.ay += day * fly.ky;
            fly.a += da * fly.k;
            let radius = RADIUS * (1.0 + 0.5 * fly.a.sin() + 0.2 * (fly.a * fly.k * 2.1).cos());
            let (sin_x, cos_x) = fly.ax.sin_cos();
            let (sin_y, cos_y) = fly.ay.sin_cos();
            let offset = Vec3::new(
                radius * sin_x * sin_y,
                radius * cos_x * cos_y,
                radius * sin_x * cos_y,
            );
            let distance_from_lamp = offset.length();
            let mut shade = -offset.normalize_or_zero().dot(direction) + 0.4;
            if distance_from_lamp > RADIUS {
                shade *= 1.0 - (3.0 * (distance_from_lamp - RADIUS) / RADIUS).min(1.0);
            }
            fly.frame += seconds * fly.k * 25.0;
            if fly.frame >= 4.0 {
                fly.frame -= 4.0;
            }
            fly.angle += seconds * fly.k * 3.0;
            fly.sprite = Some(LocationSprite {
                position: (self.center + offset).to_array(),
                angle: fly.angle,
                size: 0.03,
                frame: (fly.frame as i32).rem_euclid(4) as u8,
                shade: quantize(shade),
                alpha,
            });
        }
    }
}

fn quantize(value: f32) -> f32 {
    f32::from((value.clamp(0.0, 1.0) * 255.0) as u8) / 255.0
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        self.id = context.id;
        context.manager.set_layer_type(0, LayerType::Execute)?;
        context.manager.set_layer_type(1, LayerType::Realize)?;
        context.manager.add_to_layer(0, context.id, 10)?;
        context.manager.add_to_layer(1, context.id, 1_000_000)?;
        Ok(true)
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        _: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        match message.string()?.to_ascii_lowercase().as_str() {
            "addfly" => {
                let center = Vec3::new(message.float()?, message.float()?, message.float()?);
                ensure!(center.is_finite(), "nonfinite lamp fly origin");
                self.load_atlas(&self.fly_atlas, "LocEfx/firefly.tga")?;
                self.lamps
                    .push(Lamp::new(center, &mut self.random.borrow_mut()));
            }
            "delflys" => {
                self.lamps.clear();
                if let Some(draws) = self.view.0.draws.borrow_mut().get_mut(&self.id.raw()) {
                    draws.lamp_flies = None;
                }
            }
            "splashes" => {
                let position = Vec3::new(message.float()?, message.float()?, message.float()?);
                // The legacy power argument is consumed but has no effect on the particles.
                message.float()?;
                ensure!(position.is_finite(), "nonfinite character splash origin");
                self.load_atlas(&self.splash_atlas, "LocEfx/chrsplprt.tga")?;
                self.splashes.add(position, &mut self.random.borrow_mut());
            }
            name => bail!("unsupported LocationEffects command {name}"),
        }
        Ok(0)
    }

    fn process_stage_checked(&mut self, stage: Stage, delta: u32) -> Result<()> {
        if stage == Stage::Realize {
            let camera = Vec3::from_array(self.view.0.camera.get());
            let seconds = delta as f32 * 0.001;
            let mut flies = Vec::new();
            for lamp in &mut self.lamps {
                lamp.realize(camera, seconds);
                flies.extend(lamp.flies.iter().filter_map(|fly| fly.sprite));
            }
            let lamp_flies = sprite_draw(&self.fly_atlas, flies, LocationSpriteMaterial::LampFly);
            let splashes = sprite_draw(
                &self.splash_atlas,
                self.splashes.realize(seconds),
                LocationSpriteMaterial::Splash { fog: None },
            );
            let mut active = self.view.0.draws.borrow_mut();
            if lamp_flies.is_none() && splashes.is_none() {
                active.remove(&self.id.raw());
            } else {
                active.insert(
                    self.id.raw(),
                    Draws {
                        lamp_flies,
                        splashes,
                    },
                );
            }
        }
        Ok(())
    }

    fn destroy(&mut self, _: &mut EntityDestroy<'_>) -> Result<()> {
        self.view.0.draws.borrow_mut().remove(&self.id.raw());
        Ok(())
    }
}

fn sprite_draw(
    atlas: &OnceCell<Option<Rc<Texture>>>,
    sprites: Vec<LocationSprite>,
    material: LocationSpriteMaterial,
) -> Option<LocationSpriteDraw> {
    if sprites.is_empty() {
        return None;
    }
    Some(LocationSpriteDraw {
        texture: atlas.get()?.as_ref()?.clone(),
        sprites: sprites.into(),
        material,
    })
}

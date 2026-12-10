//! Native Grass entity and the per-frame GRS blade batches.
use crate::{
    GameDirectory, NativeHost,
    character::Characters,
    model::{DrawPart, Models},
};
use anyhow::{Result, ensure};
use glam::{Vec2, Vec3};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    f32::consts::TAU,
    rc::Rc,
};
use storm_core::{
    Entity, EntityDestroy, EntityId, EntityInit, EntityMessage, LayerType, Message, Stage,
};
use storm_formats::{
    grass::{Blade, GrassPatch},
    texture::Texture,
};
use storm_render::{
    model::{Mesh, ModelAsset, ModelInstance, ModelVertex},
    texture_paths::TexturePaths,
};

pub(crate) const LOAD: i32 = 40666;
pub(crate) const TEXTURE: i32 = 41666;
pub(crate) const PARAMS: i32 = 42666;

#[derive(Clone, Copy, Default)]
pub(crate) struct Conditions {
    pub quality: usize,
    pub lights: Option<bool>,
    pub wind_angle: Option<f32>,
    pub wind_speed: Option<f32>,
}

#[derive(Default)]
struct Shared {
    settings: RefCell<BTreeMap<u64, Conditions>>,
    camera: Cell<[f32; 3]>,
}

#[derive(Clone, Default)]
pub(crate) struct Grass(Rc<Shared>);

impl Grass {
    pub(crate) fn register(host: &mut NativeHost, game: GameDirectory) -> Result<()> {
        let shared = Self::default();
        let state = shared.clone();
        let models = host.models.clone();
        let textures = host.texture_paths.clone();
        let ambient = host.ambient_light.clone();
        let characters = host.characters.clone().unwrap_or_default();
        let weather = host.weather.clone();
        if host.entities.register_class("Grass", move || {
            let Some(models) = models.clone() else {
                anyhow::bail!("Grass requires the MODELR service")
            };
            Ok(Box::new(Actor {
                game: game.clone(),
                models,
                textures: textures.clone(),
                ambient: ambient.clone(),
                view: state.clone(),
                characters: characters.clone(),
                weather: weather.clone(),
                id: EntityId::INVALID,
                location: EntityId::INVALID,
                mesh: None,
                texture: String::new(),
                params: [1.0, 1.0, 0.2, 10.0, 50.0, 0.0],
                wind: Wind::default(),
                previous: BTreeMap::new(),
            }))
        })? {
            host.grass = Some(shared);
        }
        Ok(())
    }

    pub(crate) fn conditions(&self, id: EntityId) -> Option<Conditions> {
        self.0.settings.borrow().get(&id.raw()).copied()
    }

    pub(crate) fn set_conditions(&self, id: EntityId, value: Conditions) {
        if let Some(settings) = self.0.settings.borrow_mut().get_mut(&id.raw()) {
            *settings = value;
        }
    }

    pub(crate) fn set_camera(&self, position: [f32; 3]) {
        self.0.camera.set(position);
    }
}

struct Actor {
    game: GameDirectory,
    models: Models,
    textures: Rc<RefCell<TexturePaths>>,
    ambient: Rc<Cell<Option<[u8; 3]>>>,
    view: Grass,
    characters: Characters,
    weather: Option<crate::weather::Weather>,
    id: EntityId,
    location: EntityId,
    mesh: Option<(EntityId, GrassPatch)>,
    texture: String,
    params: [f32; 6],
    wind: Wind,
    previous: BTreeMap<u64, Vec3>,
}

impl Actor {
    fn clear(&mut self, manager: &mut storm_core::EntityManager) {
        if let Some((id, _)) = self.mesh.take() {
            manager.erase(id);
        }
    }

    fn load(&mut self, path: &str, context: &mut EntityMessage<'_>) -> Result<bool> {
        self.clear(context.manager);
        let Some(bytes) = self.game.read_optional(path, 32 * 1024 * 1024)? else {
            return Ok(false);
        };
        let data = GrassPatch::read(&bytes)?;
        let texture = if self.texture.is_empty() {
            "Grass/grass.tga"
        } else {
            &self.texture
        };
        let Some(texture) = self.game.load_texture(&self.textures.borrow(), texture)? else {
            return Ok(false);
        };
        let id = context.manager.create("MODELR", context.store, None)?;
        if let Err(error) = self.models.set_asset(id, Rc::new(asset(texture)), None) {
            context.manager.erase(id);
            return Err(error);
        }
        self.mesh = Some((id, data));
        Ok(true)
    }

    fn draw(&mut self, input: Conditions) -> Result<()> {
        let Some((id, data)) = &self.mesh else {
            return Ok(());
        };
        let Some(mut draw) = self.models.loaded(*id)? else {
            return Ok(());
        };
        let camera = self.view.0.camera.get();
        let camera = Vec2::new(camera[0], camera[2]);
        let [scale, width, height, near, far, min_lod] = self.params;
        let lighting_scale = if input.lights.unwrap_or(true) {
            2.0
        } else {
            1.0
        };
        let (ambient, light_direction, directional) = self.light(lighting_scale);
        let roster = self.characters.roster();
        self.previous.retain(|id, _| roster.contains_key(id));
        let actors = roster
            .iter()
            .filter(|(_, actor)| actor.location == self.location)
            .map(|(&id, actor)| {
                let position = Vec3::from_array(actor.pose.position);
                (id, position, *self.previous.get(&id).unwrap_or(&position))
            })
            .collect::<Vec<_>>();
        let mut neighbors = Vec::new();
        let mut instances = Vec::new();
        for block in &data.blocks {
            let center = Vec2::from_array(block.center) * scale;
            let distance = center.distance(camera);
            if distance >= far {
                continue;
            }
            let limit = ((distance - near) / (far - near)).max(min_lod) * 3.9999;
            let level = ((limit as usize).max(input.quality)).min(3);
            let fade = (1.0 - (limit - level as f32)).clamp(0.0, 1.0);
            let solid = block.counts.get(level + 1).copied().unwrap_or_default();
            neighbors.clear();
            if input.quality <= 1 {
                let extent = scale * 0.5 + 2.0 * width + 0.9;
                neighbors.extend(actors.iter().filter_map(|&(_, pos, previous)| {
                    let offset = Vec2::new(pos.x, pos.z) - center;
                    (offset.abs().max_element() <= extent
                        && pos.y + 0.9 >= block.heights[0] * scale
                        && pos.y - 0.9 <= block.heights[1] * scale)
                        .then_some((pos, previous))
                }));
            }
            for (i, blade) in data.blades[block.blades.clone()][..block.counts[level]]
                .iter()
                .enumerate()
            {
                let alpha = if i < solid { 1.0 } else { fade };
                let sway = self.wind.sway(blade.position, input.quality, &neighbors);
                if let Some(blade) = instance(
                    blade,
                    [scale, width, height],
                    sway,
                    alpha,
                    directional.map(|color| {
                        color * self.wind.light_tip(light_direction, sway, blade.frame)
                    }),
                ) {
                    instances.push(blade);
                }
            }
        }
        for (id, center, _) in actors {
            self.previous.insert(id, center);
        }
        draw.ambient_light = Some(ambient);
        for (batch, blades) in instances
            .chunks(storm_render::model::MAX_GRASS_INSTANCES)
            .enumerate()
        {
            let mut part = draw.clone();
            part.part = DrawPart::Grass(u8::try_from(batch)?);
            part.instances = Some(Rc::from(blades));
            self.models.queue_draw(part)?;
        }
        Ok(())
    }

    fn light(&self, scale: f32) -> ([u8; 3], Vec2, [f32; 3]) {
        let ambient = self
            .ambient
            .get()
            .unwrap_or([128; 3])
            .map(|v| f32::from(v) / 255.0);
        let default_direction = Vec2::new(0.9, 0.5).normalize();
        let (ambient, light_dir, directional) = match self
            .weather
            .as_ref()
            .and_then(|weather| weather.first_state())
        {
            Some(light) if light.sun_present || light.moon_present => {
                let [x, _, z] = light.light_position;
                let incoming = Vec2::new(-x, -z)
                    .try_normalize()
                    .unwrap_or(default_direction);
                let [_, r, g, b] = light.sun_color.to_be_bytes();
                let sun = [r, g, b].map(|v| (f32::from(v) / 255.0).powf(0.2));
                let luminance = Vec3::from_array(ambient).dot(Vec3::new(0.299, 0.587, 0.114));
                (
                    ambient.map(|v| (0.7 * luminance + 0.3 * v) * 0.8),
                    incoming,
                    sun,
                )
            }
            _ => (ambient, default_direction, [0.3; 3]),
        };
        (
            ambient.map(|v| (v * scale * 255.0).clamp(0.0, 255.0) as u8),
            light_dir,
            directional.map(|value| value * scale),
        )
    }
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        let Some(location) = context.manager.first_id("Location") else {
            return Ok(false);
        };
        self.id = context.id;
        self.location = location;
        context.manager.set_layer_type(0, LayerType::Execute)?;
        context.manager.set_layer_type(1, LayerType::Realize)?;
        context.manager.add_to_layer(0, self.id, 1000)?;
        context.manager.add_to_layer(1, self.id, 1000)?;
        self.view
            .0
            .settings
            .borrow_mut()
            .insert(self.id.raw(), Conditions::default());
        Ok(true)
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        self.view.0.settings.borrow_mut().remove(&self.id.raw());
        self.clear(context.manager);
        Ok(())
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        match message.long()? {
            LOAD => return Ok(u64::from(self.load(message.string()?, context)?)),
            TEXTURE => {
                let name = message.string()?;
                self.texture = if name.len() <= 63 {
                    name.into()
                } else {
                    String::new()
                };
            }
            PARAMS => {
                let mut params = [0.0; 6];
                for value in &mut params {
                    *value = message.float()?;
                }
                ensure!(
                    params.into_iter().all(f32::is_finite)
                        && params[..3].iter().all(|value| *value > 0.0)
                        && params[3] >= 0.0
                        && params[4] > params[3]
                        && (0.0..=1.0).contains(&params[5]),
                    "invalid grass settings"
                );
                self.params = params;
            }
            _ => {}
        }
        Ok(0)
    }

    fn process_stage_checked(&mut self, stage: Stage, delta_ms: u32) -> Result<()> {
        let input = self.view.conditions(self.id).unwrap_or_default();
        if input.quality < 3 {
            match stage {
                Stage::Execute => self.wind.advance(delta_ms, input),
                Stage::Realize => self.draw(input)?,
            }
        }
        Ok(())
    }
}

struct Wind {
    phase: [f32; 7],
    direction: Vec2,
    strength: f32,
    started: u8,
}

impl Default for Wind {
    fn default() -> Self {
        Self {
            phase: [0.1, 0.51, 0.01, -0.2, 0.03, 0.04, 0.08],
            direction: Vec2::Y,
            strength: 0.3,
            started: 0,
        }
    }
}

impl Wind {
    fn advance(&mut self, delta: u32, input: Conditions) {
        self.started = (self.started + 1).min(20);
        if let Some(angle) = input.wind_angle {
            self.direction = Vec2::new(angle.sin(), angle.cos());
        }
        if let Some(speed) = input.wind_speed {
            let requested = (speed.clamp(0.0, 30.0) / 30.0).sqrt();
            if self.started < 20 {
                self.strength = requested;
                self.started += 1;
            } else {
                let weight = (delta as f32 * 0.000001).min(1.0);
                self.strength += (requested - self.strength) * weight;
            }
        }
        let delta = (delta as f32 * 0.001).min(0.05);
        let rates = [
            0.3,
            0.21,
            0.01,
            self.direction.x * 0.52,
            self.direction.y * 0.55,
            0.019,
            0.057,
        ];
        for (phase, rate) in self.phase.iter_mut().zip(rates) {
            *phase += delta * rate;
            if *phase > TAU * 256.0 {
                *phase -= TAU * 256.0;
            }
        }
    }

    fn sway(&self, [x, y, z]: [f32; 3], quality: usize, neighbors: &[(Vec3, Vec3)]) -> Vec2 {
        let [p0, p1, p2, p3, p4, p5, p6] = self.phase;
        let direction = self.direction;
        let strength = self.strength;
        let force10 = strength.powi(10);
        let regular = Vec2::new(
            (x * (0.4 + 0.15 * p1.cos()) + z * 0.06 + p0).sin(),
            (x * 0.11 + z * (0.51 + 0.09 * p2.sin()) + p0).cos(),
        );
        if quality > 1 {
            return regular * (0.01 * strength + 0.1 * strength.powi(2) + force10).min(1.0);
        }
        let root = Vec2::new(x, z);
        let wave = direction.dot(root) * 0.5 + p3 + p4;
        let shape = 0.001 + 0.1 * p5.sin() * (wave * 0.5).sin();
        let cross = (direction.y * x * (shape + 0.01 * p6.sin()) - direction.x * z * shape).cos();
        let power = 5.0 - strength.powi(4) * 4.5;
        let amp = ((0.5 + 0.5 * wave.sin() * cross).powf(power) + 0.5 * force10 + 0.7 * strength)
            .min(1.0)
            * strength.powi(2)
            * 0.8;
        let wind = 0.25 * strength * (1.0 + (p1 + 0.1 * p5.sin()).cos());
        let mut sway =
            (0.9 * regular + direction * (0.8 * (1.0 - 0.999 * force10))) * amp + direction * wind;
        for &(pos, prev) in neighbors {
            if (pos.y - y).abs() >= 0.7 {
                continue;
            }
            let offset = root - Vec2::new(pos.x + prev.x, pos.z + prev.z) * 0.5;
            let distance = offset.length();
            if distance > 0.0 && distance < 0.8 {
                sway = sway.lerp(offset * (0.5 / distance), (1.0 - distance / 0.8).powi(2));
            }
        }
        sway.clamp_length_max(1.2) * 0.4
    }

    fn light_tip(&self, light: Vec2, sway: Vec2, angle: u8) -> f32 {
        let (sin, cos) = (f32::from(angle) * (TAU / 16.0)).sin_cos();
        let face = (-cos * light.x + sin * light.y).abs();
        let multiplier = 0.7 * (1.0 - self.strength.powi(4) * 0.7);
        (0.9 * sway.dot(light).clamp(-0.5, 1.0) + 0.8 * face) * multiplier
    }
}

fn instance(
    blade: &Blade,
    [scale, width, height]: [f32; 3],
    sway: Vec2,
    opacity: f32,
    tip_light: [f32; 3],
) -> Option<ModelInstance> {
    if opacity <= 80.0 / 255.0 {
        return None;
    }
    let width = width * (0.7 + 0.3 * f32::from(blade.width) / 15.0);
    let height = height * (0.6 + 0.4 * f32::from(blade.height) / 15.0);
    let tip = (height - sway.length_squared()).max(0.0).sqrt();
    if tip == 0.0 {
        return None;
    }
    // D3DCOLOR expands the packed blade to W, H, frame, angle.
    let (sin, cos) = (f32::from(blade.frame) * (TAU / 16.0)).sin_cos();
    let [x, y, z] = blade.position.map(|axis| axis * scale);
    let col = f32::from(blade.angle & 3) * 0.25;
    let row = f32::from(blade.angle >> 2) * 0.25;
    let [r, g, b] = tip_light;
    Some(ModelInstance {
        matrix: [
            -sin * width,
            0.0,
            -cos * width,
            0.0,
            sway.x,
            tip,
            sway.y,
            0.0,
            cos,
            0.0,
            -sin,
            0.0,
            x,
            y,
            z,
            1.0,
        ],
        uv: [0.245, -0.245, col, row],
        tint: [r, g, b, opacity],
    })
}

fn asset(texture: Texture) -> ModelAsset {
    let mesh = Mesh {
        lighting: None,
        environment_map: None,
        ship_node: None,
        dynamic: None,
        vertices: [
            ([-0.5, 0.0, 0.0], [0.0, 0.0]),
            ([0.5, 0.0, 0.0], [1.0, 0.0]),
            ([-0.5, 1.0, 0.0], [0.0, 1.0]),
            ([0.5, 1.0, 0.0], [1.0, 1.0]),
        ]
        .map(|(position, uv)| ModelVertex {
            position,
            normal: [0.0, 0.0, 1.0],
            uv,
            color: [1.0; 4],
            uv1: [0.0; 2],
        })
        .into(),
        indices: vec![0, 1, 2, 1, 2, 3],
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
        center: Vec3::ZERO,
        radius: 1.0,
        geometry_files: 0,
        sails: 0,
        rigging_stats: Default::default(),
    }
}

//! Location-owned MODELR instances, GM locators and character navigation data.
use crate::{
    GameDirectory, NativeHost,
    character::Characters,
    model::{DrawPart, Models},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::{RefCell, RefMut},
    collections::BTreeMap,
    rc::Rc,
};
use storm_core::{
    AttributeId, AttributeStore, Entity, EntityDestroy, EntityId, EntityInit, EntityMessage,
    LayerType, Message, ScriptScalar, Stage, Value,
};
use storm_formats::{
    geometry::{Geometry, Label},
    location_patch::LocationPatch,
};

mod collision;
mod eagle;
pub(crate) mod effects;
pub(crate) mod lights;
mod rats;
pub(crate) mod walk;
pub(crate) use collision::{LocationCollisions, TraceMesh};

#[derive(Clone, Default)]
pub(crate) struct LocationNavigation(Rc<RefCell<BTreeMap<u64, SharedLocation>>>);

type SharedLocation = Rc<RefCell<LocationState>>;
struct LocationState {
    patch: Option<Rc<LocationPatch>>,
    jump_patch: Option<Rc<TraceMesh>>,
    effects: EntityId,
    groups: Vec<Group>,
    lights: lights::LocationLights,
    paused: bool,
    draw_bars: bool,
}

impl LocationNavigation {
    pub(crate) fn lights(&self, location: EntityId) -> Option<lights::LocationLights> {
        Some(
            self.0
                .borrow()
                .get(&location.raw())?
                .borrow()
                .lights
                .clone(),
        )
    }

    pub(crate) fn patch(&self, location: EntityId) -> Option<Rc<LocationPatch>> {
        self.0.borrow().get(&location.raw())?.borrow().patch.clone()
    }

    pub(crate) fn jump_patch(&self, location: EntityId) -> Option<Rc<TraceMesh>> {
        self.0
            .borrow()
            .get(&location.raw())?
            .borrow()
            .jump_patch
            .clone()
    }

    pub(crate) fn effects(&self, location: EntityId) -> Option<EntityId> {
        Some(self.0.borrow().get(&location.raw())?.borrow().effects)
    }

    pub(crate) fn paused(&self, location: EntityId) -> bool {
        self.0
            .borrow()
            .get(&location.raw())
            .is_some_and(|scene| scene.borrow().paused)
    }

    pub(crate) fn detector_group(&self, location: EntityId, name: &str) -> Option<Rc<str>> {
        self.0
            .borrow()
            .get(&location.raw())?
            .borrow()
            .groups
            .iter()
            .find(|group| group.name.eq_ignore_ascii_case(name))
            .map(|group| group.name.clone())
    }

    pub(crate) fn nearest_locator(
        &self,
        location: EntityId,
        name: &str,
        [x, y, z]: [f32; 3],
    ) -> Option<(Rc<str>, f32)> {
        let locations = self.0.borrow();
        let state = locations.get(&location.raw())?.borrow();
        let group = state
            .groups
            .iter()
            .find(|group| group.name.as_ref() == name)?;
        group
            .locators
            .iter()
            .filter_map(|locator| {
                let radius = locator.radius.unwrap_or(group.radius);
                let [dx, dy, dz] = [
                    locator.matrix[12] - x,
                    locator.matrix[13] - y,
                    locator.matrix[14] - z,
                ];
                let distance = dx * dx + dz * dz;
                (radius > 0.0 && dy.abs() <= radius && distance < radius * radius)
                    .then_some((locator, distance))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(locator, distance)| (locator.name.clone(), distance))
    }
}

use storm_render::model::LocationLighting;

const ADD_MODEL: i32 = 30100;
const GET_MODEL: i32 = 30101;
const SET_MODEL_LOCATOR: i32 = 30110;
const SET_MODEL_SPIN: i32 = 30111;
const SET_MODEL_UV: i32 = 30112;
const SET_MODEL_ANGLE: i32 = 30115;
const CHARACTER_PATCH: i32 = 30120;
const JUMP_PATCH: i32 = 30122;
const GRASS_PATCH: i32 = 30123;
const GROUP_RADIUS: i32 = 30125;
const LOCATOR_RADIUS: i32 = 30126;
const LOCATOR_EXISTS: i32 = 30127;
const ADD_LIGHT: i32 = 30128;
const UPDATE_LOCATORS: i32 = 30130;
const MODELS_PATH: i32 = 30140;
const TEXTURES_PATH: i32 = 30141;
const LIGHT_PATH: i32 = 30142;
const SHADOW_PATH: i32 = 30143;
const CHECK_ENTRY: i32 = 30150;
const PAUSE: i32 = 30151;
const EXTENDED: i32 = 30155;
const VIEW_STATE_BARS: i32 = 30156;
const MAX_BYTES: usize = 64 * 1024 * 1024;

pub(crate) fn register(
    host: &mut NativeHost,
    game: GameDirectory,
    characters: Characters,
) -> Result<()> {
    let models = host.models.clone();
    let collisions = LocationCollisions::default();
    let factory_collisions = collisions.clone();
    let navigation = LocationNavigation::default();
    let factory_navigation = navigation.clone();
    let factory_game = game.clone();
    let factory_characters = characters.clone();
    let catalog = lights::Catalog::load(&game)?;
    let random = host.random.clone();
    if host.entities.register_class("location", move || {
        Ok(Box::new(Location {
            game: factory_game.clone(),
            models: models.clone(),
            characters: factory_characters.clone(),
            children: Vec::new(),
            motions: BTreeMap::new(),
            grass: None,
            rats: None,
            eagle: None,
            last: None,
            model_path: String::new(),
            texture_path: String::new(),
            lighting: LocationLighting::default(),
            catalog: catalog.clone(),
            random: random.clone(),
            navigation: factory_navigation.clone(),
            state: Rc::new(RefCell::new(LocationState {
                patch: None,
                jump_patch: None,
                effects: EntityId::INVALID,
                groups: Vec::new(),
                lights: lights::LocationLights::default(),
                paused: false,
                draw_bars: true,
            })),
            id: EntityId::INVALID,
            collisions: factory_collisions.clone(),
        }))
    })? {
        rats::register(host, game.clone(), &navigation, &collisions, characters)?;
        effects::Effects::register(host, game.clone())?;
        eagle::register(host, game, &navigation)?;
        host.location_collisions = Some(collisions);
        host.location_navigation = Some(navigation);
    }
    Ok(())
}

struct Location {
    id: EntityId,
    collisions: LocationCollisions,
    navigation: LocationNavigation,
    state: SharedLocation,
    game: GameDirectory,
    models: Option<Models>,
    characters: Characters,
    children: Vec<EntityId>,
    motions: BTreeMap<u64, Motion>,
    grass: Option<EntityId>,
    rats: Option<EntityId>,
    eagle: Option<EntityId>,
    last: Option<EntityId>,
    model_path: String,
    texture_path: String,
    lighting: LocationLighting,
    catalog: lights::Catalog,
    random: Rc<RefCell<crate::random::Random>>,
}

#[derive(Default)]
struct Motion {
    spin: Option<[f32; 3]>,
    slide: Option<Slide>,
}

struct Slide {
    rates: [f32; 4],
    offset: [f32; 4],
}

impl Slide {
    fn advance(&mut self, seconds: f32) -> [f32; 4] {
        for (offset, rate) in self.offset.iter_mut().zip(self.rates) {
            *offset += seconds * rate;
            if *offset > 1.0 {
                *offset -= 1.0;
            } else if *offset < -1.0 {
                *offset += 1.0;
            }
        }
        self.offset
    }
}

struct Group {
    name: Rc<str>,
    radius: f32,
    locators: Vec<Locator>,
}

struct Locator {
    name: Rc<str>,
    matrix: [f32; 16],
    radius: Option<f32>,
}

impl Location {
    fn assets(&self) -> Result<&Models> {
        self.models
            .as_ref()
            .context("location requires the MODELR service")
    }

    fn load_model(
        &self,
        context: &mut EntityMessage<'_>,
        name: &str,
        technique: &str,
        level: u32,
        dynamic_lights: bool,
    ) -> Result<(EntityId, Vec<Label>)> {
        let path = location_model_path(&self.model_path, name)?;
        let bytes = self
            .game
            .read(&format!("RESOURCE/models/{path}.gm"), MAX_BYTES)?;
        let (geometry, collision) = Geometry::read_with_collision(&bytes)?;
        let models = self.assets()?;
        let id = context.manager.create("MODELR", context.store, None)?;
        let load = (|| -> Result<()> {
            // Locator GM files are valid static models without drawable vertices.
            if geometry
                .objects
                .iter()
                .any(|object| object.flags & 1 != 0 && object.triangle_count != 0)
                || geometry.child_labels().next().is_some()
            {
                let part = if technique.eq_ignore_ascii_case("LocationWindows") {
                    DrawPart::LocationWindows
                } else if technique.eq_ignore_ascii_case("LocationWaterFall") {
                    DrawPart::LocationWaterfall
                } else {
                    DrawPart::LocationGeometry
                };
                let mut lighting = self.lighting.clone();
                lighting.authored_diffuse = part == DrawPart::LocationWaterfall;
                models.load_location_into(id, &path, &self.texture_path, &lighting)?;
                models.set_location_part(id, part)?;
                if dynamic_lights {
                    models.set_location_lights(id, self.state.borrow().lights.clone())?;
                }
            }
            context.manager.add_to_layer(1, id, level)?;
            for (layer, priority) in [(26, 10), (18, 10), (27, 100), (28, 100)] {
                context.manager.add_to_layer(layer, id, priority)?;
            }
            Ok(())
        })();
        if let Err(error) = load {
            context.manager.erase(id);
            return Err(error);
        }
        if let Some(collision) = collision {
            self.collisions.add(self.id, id, collision);
        }
        Ok((id, geometry.labels))
    }

    fn load_grass(
        &mut self,
        context: &mut EntityMessage<'_>,
        name: &str,
        texture: &str,
    ) -> Result<bool> {
        if let Some(previous) = self.grass.take() {
            context.manager.erase(previous);
        }
        if name.is_empty() {
            return Ok(true);
        }
        let id = context.manager.create("Grass", context.store, None)?;
        let result = (|| -> Result<bool> {
            if !texture.is_empty() {
                let mut message = Message::new(
                    "ls",
                    vec![
                        Value::Long(crate::grass::TEXTURE),
                        Value::String(texture.into()),
                    ],
                )?;
                context
                    .manager
                    .send_message_with_attributes(id, &mut message, context.store)?;
            }
            let path = format!("RESOURCE/models/{}{name}.grs", self.model_path);
            let mut message = Message::new(
                "ls",
                vec![Value::Long(crate::grass::LOAD), Value::String(path)],
            )?;
            Ok(context
                .manager
                .send_message_with_attributes(id, &mut message, context.store)?
                != 0)
        })();
        if matches!(result, Ok(true)) {
            self.grass = Some(id);
        } else {
            context.manager.erase(id);
        }
        result
    }

    fn add_labels(&mut self, labels: Vec<Label>) {
        let mut state = self.state.borrow_mut();
        for label in labels {
            if label.group.is_empty() || label.name.is_empty() {
                continue;
            }
            let group = if let Some(index) = state
                .groups
                .iter()
                .position(|g| g.name.eq_ignore_ascii_case(&label.group))
            {
                &mut state.groups[index]
            } else {
                state.groups.push(Group {
                    name: label.group.into(),
                    radius: 0.0,
                    locators: Vec::new(),
                });
                state.groups.last_mut().expect("group added")
            };
            if let Some(locator) = group
                .locators
                .iter_mut()
                .find(|l| l.name.eq_ignore_ascii_case(&label.name))
            {
                locator.matrix = label.matrix;
            } else {
                group.locators.push(Locator {
                    name: label.name.into(),
                    matrix: label.matrix,
                    radius: None,
                });
            }
        }
    }

    fn write_locators(&self, store: &mut AttributeStore, root: AttributeId) -> Result<()> {
        if let Some(previous) = store.child(root, "locators") {
            store.delete_class(root, previous)?;
        }
        let root = store.create_path(root, "locators")?;
        for group in &self.state.borrow().groups {
            let group_node = literal_child(store, root, &group.name)?;
            for locator in &group.locators {
                let node = literal_child(store, group_node, &locator.name)?;
                store.set_float(node, Some("radius"), locator.radius.unwrap_or(group.radius))?;
                let matrix = locator.matrix;
                write_vector(store, node, &matrix[12..15])?;
                for (axis, offset) in [("vz", 8), ("vy", 4), ("vx", 0)] {
                    let child = literal_child(store, node, axis)?;
                    write_vector(store, child, &matrix[offset..offset + 3])?;
                }
            }
        }
        Ok(())
    }

    fn locators_mut(&self, name: &str) -> Option<RefMut<'_, Group>> {
        RefMut::filter_map(self.state.borrow_mut(), |state| {
            state
                .groups
                .iter_mut()
                .find(|group| group.name.eq_ignore_ascii_case(name))
        })
        .ok()
    }
}

impl Entity for Location {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        self.id = context.id;
        context.manager.set_layer_type(0, LayerType::Execute)?;
        context.manager.set_layer_type(1, LayerType::Realize)?;
        context.manager.add_to_layer(0, context.id, 10)?;
        context.manager.add_to_layer(1, context.id, 100000)?;
        self.state.borrow_mut().effects =
            context
                .manager
                .create(effects::CLASS, context.store, None)?;
        self.characters.open_location(self.id);
        self.navigation
            .0
            .borrow_mut()
            .insert(self.id.raw(), self.state.clone());
        Ok(true)
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        self.characters.retire_location(self.id, context.manager);
        self.collisions.remove(self.id);
        self.state.borrow().lights.clear();
        self.navigation.0.borrow_mut().remove(&self.id.raw());
        context.manager.erase(self.state.borrow().effects);
        for id in self
            .children
            .drain(..)
            .chain(self.grass.take())
            .chain(self.rats.take())
            .chain(self.eagle.take())
        {
            context.manager.erase(id);
        }
        Ok(())
    }

    fn process_stage_checked(&mut self, stage: Stage, delta: u32) -> Result<()> {
        if stage != Stage::Execute || delta == 0 {
            return Ok(());
        }
        self.state
            .borrow()
            .lights
            .advance(delta, &mut self.random.borrow_mut());
        if self.motions.is_empty() {
            return Ok(());
        }
        let Some(models) = &self.models else {
            return Ok(());
        };
        // The native location clamps model-effect deltas independently of pause.
        let seconds = delta.min(500) as f32 * 0.001;
        for (&id, motion) in &mut self.motions {
            let id = EntityId::from_raw(id);
            let angles = motion.spin.map(|spin| spin.map(|rate| rate * seconds));
            let uv = motion.slide.as_mut().map(|slide| slide.advance(seconds));
            if let Some(matrix) = models.apply_location_motion(id, angles, uv)? {
                self.collisions.place(self.id, id, matrix)?;
            }
        }
        Ok(())
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let success = match message.long()? {
            MODELS_PATH => {
                self.model_path = prefix(message.string()?);
                true
            }
            TEXTURES_PATH => {
                self.texture_path = prefix(message.string()?);
                true
            }
            LIGHT_PATH => {
                self.lighting.vertex_colors = message.string()?.to_owned();
                true
            }
            SHADOW_PATH => {
                self.lighting.shadow_map = message.string()?.to_owned();
                true
            }
            ADD_MODEL => {
                let name = message.string()?.to_owned();
                let technique = message.string()?.to_owned();
                let level = message.long()? as u32;
                let dynamic_lights = message.param_valid() && message.long()? == 1;
                self.last = None;
                match self.load_model(context, &name, &technique, level, dynamic_lights) {
                    Ok((id, labels)) => {
                        self.children.push(id);
                        self.last = Some(id);
                        self.add_labels(labels);
                        true
                    }
                    Err(error) => {
                        eprintln!("Location model {name}: {error:#}");
                        false
                    }
                }
            }
            GET_MODEL => {
                let Some(id) = self.last.filter(|&id| context.manager.is_valid(id)) else {
                    return Ok(0);
                };
                message.script_variable()?.set_entity(id, context.store)?;
                true
            }
            SET_MODEL_LOCATOR => {
                let group = message.string()?.to_owned();
                let name = message.string()?;
                let Some(matrix) = self.locators_mut(&group).and_then(|g| {
                    g.locators
                        .iter()
                        .find(|l| l.name.eq_ignore_ascii_case(name))
                        .map(|l| l.matrix)
                }) else {
                    return Ok(0);
                };
                let Some(id) = self.last.filter(|&id| context.manager.is_valid(id)) else {
                    return Ok(0);
                };
                self.assets()?.set_matrix(id, matrix)?;
                self.collisions.place(self.id, id, matrix)?;
                true
            }
            code @ (SET_MODEL_SPIN | SET_MODEL_ANGLE | SET_MODEL_UV) => {
                let Some(id) = self.last.filter(|&id| context.manager.is_valid(id)) else {
                    return Ok(0);
                };
                match code {
                    SET_MODEL_SPIN => {
                        self.motions.entry(id.raw()).or_default().spin =
                            Some(effect_fields(message)?);
                    }
                    SET_MODEL_UV => {
                        self.motions.entry(id.raw()).or_default().slide = Some(Slide {
                            rates: effect_fields(message)?,
                            offset: [0.0; 4],
                        });
                        self.assets()?
                            .apply_location_motion(id, None, Some([0.0; 4]))?;
                    }
                    _ => {
                        let angles = effect_fields(message)?;
                        if let Some(matrix) =
                            self.assets()?
                                .apply_location_motion(id, Some(angles), None)?
                        {
                            self.collisions.place(self.id, id, matrix)?;
                        }
                    }
                }
                true
            }
            GRASS_PATCH => {
                let name = message.string()?.to_owned();
                let texture = message.string()?;
                self.load_grass(context, &name, texture)?
            }
            CHARACTER_PATCH => {
                let name = message.string()?;
                let path = format!("RESOURCE/models/{}{name}.ptc", self.model_path);
                let loaded = self
                    .game
                    .read(&path, MAX_BYTES)
                    .and_then(|bytes| Ok(LocationPatch::read(&bytes)?));
                match loaded {
                    Ok(patch) => {
                        self.state.borrow_mut().patch = Some(Rc::new(patch));
                        true
                    }
                    Err(error) => {
                        eprintln!("Location patch {name}: {error:#}");
                        false
                    }
                }
            }
            JUMP_PATCH => {
                let name = message.string()?;
                self.state.borrow_mut().jump_patch = None;
                if name.is_empty() {
                    return Ok(0);
                }
                let loaded = location_model_path(&self.model_path, name)
                    .and_then(|path| {
                        self.game
                            .read(&format!("RESOURCE/models/{path}.gm"), MAX_BYTES)
                    })
                    .and_then(|bytes| Ok(Geometry::read_with_collision(&bytes)?.1));
                match loaded {
                    Ok(mesh) => {
                        self.state.borrow_mut().jump_patch = Some(Rc::new(
                            mesh.map_or_else(TraceMesh::default, TraceMesh::new),
                        ));
                        true
                    }
                    Err(error) => {
                        eprintln!("Location jump patch {name}: {error:#}");
                        false
                    }
                }
            }
            GROUP_RADIUS => {
                let Some(mut group) = self.locators_mut(message.string()?) else {
                    return Ok(0);
                };
                group.radius = message.float()?;
                true
            }
            LOCATOR_RADIUS => {
                let Some(mut group) = self.locators_mut(message.string()?) else {
                    return Ok(0);
                };
                let name = message.string()?;
                let Some(locator) = group
                    .locators
                    .iter_mut()
                    .find(|l| l.name.eq_ignore_ascii_case(name))
                else {
                    return Ok(0);
                };
                let radius = message.float()?;
                locator.radius = (radius >= 0.0).then_some(radius);
                true
            }
            LOCATOR_EXISTS => {
                let name = message.string()?;
                self.state
                    .borrow()
                    .groups
                    .iter()
                    .any(|g| g.locators.iter().any(|l| l.name.eq_ignore_ascii_case(name)))
            }
            ADD_LIGHT => {
                let name = message.string()?.to_owned();
                let position = [message.float()?, message.float()?, message.float()?];
                self.state
                    .borrow()
                    .lights
                    .add(&self.catalog, &name, position)?
            }
            UPDATE_LOCATORS => {
                if let Some(root) = context.attributes {
                    self.write_locators(context.store, root)?;
                }
                true
            }
            CHECK_ENTRY => {
                let position = [message.float()?, message.float()?, message.float()?];
                position.into_iter().all(f32::is_finite)
                    && !self.characters.occupied(
                        self.id,
                        EntityId::INVALID,
                        position,
                        context.manager,
                    )
            }
            PAUSE => {
                self.state.borrow_mut().paused = message.long()? != 0;
                true
            }
            VIEW_STATE_BARS => {
                self.state.borrow_mut().draw_bars = message.long()? != 0;
                true
            }
            EXTENDED => {
                let command = message.string()?.to_ascii_lowercase();
                match command.as_str() {
                    "delalllights" => {
                        self.state.borrow().lights.clear();
                        false
                    }
                    "addflys" => {
                        let mut fly = Message::new(
                            "sfff",
                            vec![
                                Value::String("AddFly".into()),
                                Value::Float(message.float()?),
                                Value::Float(message.float()?),
                                Value::Float(message.float()?),
                            ],
                        )?;
                        context.manager.send_message_with_attributes(
                            self.state.borrow().effects,
                            &mut fly,
                            context.store,
                        )?;
                        true
                    }
                    "delflys" => {
                        let mut fly = Message::new("s", vec![Value::String("DelFlys".into())])?;
                        context.manager.send_message_with_attributes(
                            self.state.borrow().effects,
                            &mut fly,
                            context.store,
                        )?;
                        true
                    }
                    "addeagle" => {
                        let id = context.manager.create("LocEagle", context.store, None)?;
                        if id != EntityId::INVALID
                            && let Some(old) = self.eagle.replace(id)
                        {
                            context.manager.erase(old);
                        }
                        true
                    }
                    "addrats" => {
                        let mut count = Message::new("l", vec![Value::Long(message.long()?)])?;
                        let id = context.manager.create("LocRats", context.store, None)?;
                        let result = context.manager.send_message_with_attributes(
                            id,
                            &mut count,
                            context.store,
                        );
                        if matches!(result, Ok(1)) {
                            if let Some(old) = self.rats.replace(id) {
                                context.manager.erase(old);
                            }
                        } else {
                            context.manager.erase(id);
                        }
                        result? != 0
                    }
                    "getpatchmiddlepos" => {
                        let outputs = [
                            message.script_variable()?,
                            message.script_variable()?,
                            message.script_variable()?,
                        ];
                        let center = self
                            .navigation
                            .patch(self.id)
                            .as_deref()
                            .map_or([0.0; 3], LocationPatch::vertex_center);
                        for (output, value) in outputs.into_iter().zip(center) {
                            output.set(ScriptScalar::Float(value))?;
                        }
                        true
                    }
                    "setgrassparams" => {
                        if let Some(id) = self.grass {
                            let mut values = vec![Value::Long(crate::grass::PARAMS)];
                            for _ in 0..6 {
                                values.push(Value::Float(message.float()?));
                            }
                            let mut params = Message::new("lffffff", values)?;
                            context.manager.send_message_with_attributes(
                                id,
                                &mut params,
                                context.store,
                            )?;
                        }
                        false
                    }
                    name => bail!("unsupported location command {name}"),
                }
            }
            code => bail!("unsupported location message {code}"),
        };
        Ok(u64::from(success))
    }
}

fn effect_fields<const N: usize>(message: &mut Message) -> Result<[f32; N]> {
    let mut values = [0.0; N];
    for value in &mut values {
        *value = message.float()?;
    }
    ensure!(
        values.iter().all(|value| value.is_finite()),
        "nonfinite location model effect"
    );
    Ok(values)
}

fn prefix(value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        format!("{}/", value.trim_end_matches(['/', '\\']))
    }
}

fn location_model_path(directory: &str, name: &str) -> Result<String> {
    ensure!(!name.is_empty(), "empty location model name");
    let mut components = Vec::new();
    for path in [directory, name] {
        ensure!(
            !path.starts_with(['/', '\\']) && !path.contains(':'),
            "absolute location model path"
        );
        for component in path.split(['/', '\\']) {
            match component {
                "" | "." => {}
                // Interior backgrounds are authored as siblings of the room.
                ".." => {
                    components
                        .pop()
                        .context("location model path escapes RESOURCE/models")?;
                }
                _ => components.push(component),
            }
        }
    }
    ensure!(!components.is_empty(), "empty location model path");
    Ok(components.join("/"))
}

#[cfg(test)]
#[test]
fn location_model_references_resolve_authored_siblings_inside_models() -> Result<()> {
    assert_eq!(
        location_model_path("locations\\inside\\Residence01/", "..\\inside_back")?,
        "locations/inside/inside_back"
    );
    assert!(location_model_path("locations/inside", "../../../outside").is_err());
    assert!(location_model_path("locations/inside", "D:\\outside").is_err());
    assert!(location_model_path("locations/inside", "\\outside").is_err());
    Ok(())
}

fn literal_child(
    store: &mut AttributeStore,
    parent: AttributeId,
    name: &str,
) -> Result<AttributeId> {
    let index = store.set_attribute(parent, name, None)?;
    store
        .child_at(parent, index)
        .context("missing new locator attribute")
}

fn write_vector(store: &mut AttributeStore, node: AttributeId, vector: &[f32]) -> Result<()> {
    for (axis, value) in ["x", "y", "z"].into_iter().zip(vector) {
        store.set_float(node, Some(axis), *value)?;
    }
    Ok(())
}

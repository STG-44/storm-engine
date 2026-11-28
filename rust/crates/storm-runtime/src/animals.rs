//! The native Animals dispatcher and MODELR-owned fauna draws.
use crate::{
    GameDirectory, NativeHost, config::ini_field, model::Models, random::Random, sea::Seas,
};
use anyhow::{Context, Result, bail};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use storm_core::{
    AttributeId, AttributeStore, Entity, EntityDestroy, EntityId, EntityInit, EntityMessage,
    LayerType, Message, Stage,
};

mod fish;
mod seagulls;
use fish::FishSchools;
use seagulls::Seagulls;

const SEAGULLS_SHOW: i32 = 77100;
const SEAGULLS_HIDE: i32 = 77101;
const SEAGULLS_FRIGHTEN: i32 = 77102;
const SEAGULLS_ADD: i32 = 77103;
const FISH_SHOW: i32 = 77106;
const FISH_HIDE: i32 = 77107;
const BUTTERFLIES_SHOW: i32 = 77108;
const BUTTERFLIES_HIDE: i32 = 77109;
const BUTTERFLIES_TOUCH: i32 = 77110;

#[derive(Clone, Copy, Default)]
struct View {
    camera: [f32; 3],
    sea: Option<EntityId>,
}

#[derive(Clone, Default)]
pub(crate) struct Animals(Rc<Cell<View>>);

impl Animals {
    pub(crate) fn register(host: &mut NativeHost, game: GameDirectory) -> Result<()> {
        let animals = Self::default();
        let view = animals.clone();
        let models = host.models.clone();
        let seas = host.seas.clone();
        let random = host.random.clone();
        if host.entities.register_class("Animals", move || {
            let ini = game.read_optional("RESOURCE/INI/animals.ini", 1024 * 1024)?;
            let text = String::from_utf8_lossy(ini.as_deref().unwrap_or_default());
            Ok(Box::new(Actor {
                models: models
                    .clone()
                    .context("Animals requires the MODELR service")?,
                seas: seas.clone(),
                view: view.clone(),
                random: random.clone(),
                seagulls: Seagulls::new(&text),
                fish: FishSchools::new(&text),
                gull_model: None,
                fish_model: None,
                attributes: None,
            }))
        })? {
            host.animals = Some(animals);
        }
        Ok(())
    }
    pub(crate) fn update_view(&self, host: &NativeHost) {
        let sea = host.entities.first_id("sea");
        let camera = host
            .authored_camera()
            .and_then(|camera| camera.native_pose())
            .map(|(position, _)| position)
            .or_else(|| {
                let [x, z] = host.seas.as_ref()?.surface(sea?)?.camera;
                Some([x, 0.0, z])
            })
            .unwrap_or_default();
        self.0.set(View { camera, sea });
    }
}

struct Actor {
    models: Models,
    seas: Option<Seas>,
    view: Animals,
    random: Rc<RefCell<Random>>,
    seagulls: Seagulls,
    fish: FishSchools,
    gull_model: Option<EntityId>,
    fish_model: Option<EntityId>,
    attributes: Option<AttributeId>,
}

fn load_model(
    models: &Models,
    manager: &mut storm_core::EntityManager,
    store: &mut AttributeStore,
    name: &str,
) -> Result<EntityId> {
    let id = manager.create("MODELR", store, None)?;
    if let Err(error) = models.load_into(id, name, "") {
        manager.erase(id);
        return Err(error);
    }
    Ok(id)
}

fn publish(
    models: &Models,
    id: Option<EntityId>,
    matrices: impl Iterator<Item = [f32; 16]>,
) -> Result<()> {
    if let Some(mut draw) = id.map(|id| models.loaded(id)).transpose()?.flatten() {
        let matrices = matrices.collect::<Vec<_>>();
        if !matrices.is_empty() {
            draw.instances = Some(matrices.into());
            models.queue_draw(draw)?;
        }
    }
    Ok(())
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        self.attributes = context.attributes;
        context.manager.set_layer_type(0, LayerType::Execute)?;
        context.manager.set_layer_type(1, LayerType::Realize)?;
        context.manager.add_to_layer(0, context.id, 77)?;
        context.manager.add_to_layer(1, context.id, 77)?;
        self.gull_model = Some(load_model(
            &self.models,
            context.manager,
            context.store,
            "seagull",
        )?);
        if context.manager.first_id("sea").is_some() {
            self.fish_model = Some(load_model(
                &self.models,
                context.manager,
                context.store,
                "fish01",
            )?);
            self.fish.initialize(&mut self.random.borrow_mut());
        }
        Ok(true)
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        match message.long()? {
            SEAGULLS_SHOW => self.seagulls.enabled = true,
            SEAGULLS_HIDE => self.seagulls.hide(),
            SEAGULLS_FRIGHTEN => self.seagulls.frighten(),
            SEAGULLS_ADD => {
                let origin = [message.float()?, message.float()?, message.float()?];
                anyhow::ensure!(
                    origin.into_iter().all(f32::is_finite),
                    "nonfinite seagull origin"
                );
                self.seagulls.add(origin, &mut self.random.borrow_mut());
            }
            FISH_SHOW => {
                if self.fish_model.is_none() && context.manager.first_id("sea").is_some() {
                    self.fish_model = Some(load_model(
                        &self.models,
                        context.manager,
                        context.store,
                        "fish01",
                    )?);
                    self.fish.initialize(&mut self.random.borrow_mut());
                }
                self.fish.enabled = self.fish_model.is_some();
            }
            FISH_HIDE => self.fish.enabled = false,
            // The stock cabin disables butterflies, which depend on terrain traces.
            BUTTERFLIES_HIDE => (),
            BUTTERFLIES_SHOW => {
                bail!("Animals butterfly flight requires native location collision")
            }
            BUTTERFLIES_TOUCH => {
                // Player movement sends X/Z even with butterflies hidden.
                message.float()?;
                message.float()?;
            }
            _ => (),
        }
        Ok(0)
    }

    fn attribute_changed(&mut self, store: &AttributeStore, changed: AttributeId) -> Result<u32> {
        if let Some(root) = self.attributes
            && store.child(root, "midY") == Some(changed)
        {
            let y = store.as_float(changed, None, 0.0);
            if y.is_finite() {
                self.seagulls.start_y = y;
            }
        }
        Ok(0)
    }

    fn process_stage_checked(&mut self, stage: Stage, delta: u32) -> Result<()> {
        let view = self.view.0.get();
        let mut random = self.random.borrow_mut();
        match stage {
            Stage::Execute => {
                self.seagulls.advance(delta, &mut random);
                self.fish.advance(view.camera, delta, &mut random);
            }
            Stage::Realize => {
                self.seagulls.realize(view.camera, &mut random);
                publish(&self.models, self.gull_model, self.seagulls.matrices())?;
                if self.fish.enabled {
                    if let Some(surface) = view.sea.and_then(|id| self.seas.as_ref()?.surface(id)) {
                        let matrices = self.fish.matrices(&surface)?;
                        publish(&self.models, self.fish_model, matrices.into_iter())?;
                    } else {
                        self.fish.enabled = false;
                    }
                }
            }
        }
        Ok(())
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        for id in [self.gull_model, self.fish_model].into_iter().flatten() {
            context.manager.erase(id);
        }
        Ok(())
    }
}

fn setting<T: std::str::FromStr>(ini: &str, section: &str, key: &str, default: T) -> T {
    ini_field(ini, section, key)
        .and_then(|value| value.split(';').next()?.trim().parse().ok())
        .unwrap_or(default)
}

fn distance(ini: &str, section: &str, key: &str, default: f32) -> f32 {
    let value = setting(ini, section, key, default);
    if value.is_finite() && (0.0..=10_000.0).contains(&value) {
        value
    } else {
        default
    }
}

fn centered(random: &mut Random, width: f32) -> f32 {
    width * random.unit() - width * 0.5
}

fn upper(random: &mut Random, maximum: f32) -> f32 {
    let middle = maximum * 0.5;
    middle + middle * random.unit()
}

fn yaw_matrix(yaw: f32, [x, y, z]: [f32; 3]) -> [f32; 16] {
    let (sin, cos) = yaw.sin_cos();
    [
        cos, 0.0, -sin, 0.0, 0.0, 1.0, 0.0, 0.0, sin, 0.0, cos, 0.0, x, y, z, 1.0,
    ]
}

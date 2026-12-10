//! Static MODELR messages and shared runtime ownership.
use crate::{GameDirectory, NativeHost, Section, Service, ServiceFrame};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use storm_core::{Entity, EntityDestroy, EntityId, EntityInit, Message, Stage};
use storm_render::{
    model::{ModelAsset, ModelInstance, NativeRigFrame, SailDamageSettings, Skeleton},
    texture_paths::TexturePaths,
};
mod render;
pub use render::{AtmosphereDraws, ModelScenes};

pub const LOAD_GEOMETRY: i32 = 20500;
pub const SET_POSITION: i32 = 20506;
pub const SET_TEXTURE_PATH: i32 = 20509;
pub(crate) const IDENTITY: [f32; 16] = [
    1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
];
const MAX_DRAWS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DrawPart {
    Body,
    Character,
    CharacterItem,
    LocationGeometry,
    LocationWindows,
    LocationWaterfall,
    Grass(u8),
    MenuItem(u8, bool),
    Sails,
    Ropes,
    Flags,
    Shrouds(storm_sim::shroud::Kind),
}

#[derive(Clone)]
pub struct Draw {
    pub entity: EntityId,
    pub revision: u64,
    pub asset: Rc<ModelAsset>,
    /// Original CMatrix bytes; renderer coordinate conversion is separate.
    pub matrix: [f32; 16],
    /// Translation for the two original texture stages, U0/V0/U1/V1.
    pub uv_offset: [f32; 4],
    /// Per-instance world transforms in the same native coordinate space.
    pub instances: Option<Rc<[ModelInstance]>>,
    /// Absolute frame in the original character's AN data.
    pub character_frame: Option<f32>,
    pub opacity: f32,
    pub ambient_light: Option<[u8; 3]>,
    pub point_lights: Option<Rc<[storm_render::model::PointLight]>>,
    pub rig: Option<Arc<NativeRigFrame>>,
    pub part: DrawPart,
}
struct State {
    geometry: Option<Rc<ModelAsset>>,
    location_part: DrawPart,
    uv_offset: [f32; 4],
    source: Option<PathBuf>,
    matrix: [f32; 16],
    character_frame: Option<f32>,
    opacity: f32,
    location_lights: Option<crate::location::lights::LocationLights>,
    revision: u64,
}
impl Default for State {
    fn default() -> Self {
        Self {
            geometry: None,
            location_part: DrawPart::Body,
            uv_offset: [0.0; 4],
            source: None,
            matrix: IDENTITY,
            character_frame: None,
            opacity: 1.0,
            location_lights: None,
            revision: 0,
        }
    }
}
struct Shared {
    game: GameDirectory,
    texture_path: RefCell<String>,
    texture_paths: Rc<RefCell<TexturePaths>>,
    ambient_light: Rc<Cell<Option<[u8; 3]>>>,
    camera_hidden: Cell<Option<EntityId>>,
    models: RefCell<BTreeMap<u64, Rc<RefCell<State>>>>,
    draws: RefCell<Vec<Draw>>,
}

/// Native factories share geometry texture-path state but retain independent
/// loaded assets and transforms. Realize records immutable per-frame draws.
#[derive(Clone)]
pub struct Models(Rc<Shared>);
impl Models {
    pub fn register(host: &mut NativeHost, game: GameDirectory) -> Result<Self> {
        let models = Self(Rc::new(Shared {
            game,
            texture_path: RefCell::default(),
            texture_paths: host.texture_paths.clone(),
            ambient_light: host.ambient_light.clone(),
            camera_hidden: Cell::default(),
            models: RefCell::default(),
            draws: RefCell::default(),
        }));
        let factory = models.clone();
        let added = host.entities.register_class("MODELR", move || {
            Ok(Box::new(Actor {
                shared: factory.clone(),
                id: EntityId::INVALID,
                state: Rc::new(RefCell::new(State::default())),
            }))
        })?;
        ensure!(added, "MODELR is already registered");
        host.models = Some(models.clone());
        Ok(models)
    }
    pub fn live_ids(&self) -> Result<Vec<EntityId>> {
        Ok(self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?
            .keys()
            .copied()
            .map(EntityId::from_raw)
            .collect())
    }

    pub(crate) fn hide_for_camera(&self, model: Option<EntityId>) {
        self.0.camera_hidden.set(model);
    }

    pub(crate) fn visible_to_camera(&self, model: EntityId) -> bool {
        self.0.camera_hidden.get() != Some(model)
    }
    pub fn draws(&self) -> Result<Vec<Draw>> {
        Ok(self
            .0
            .draws
            .try_borrow()
            .context("reentrant model draw queue")?
            .clone())
    }
    /// Transfer this frame's asset ownership to the renderer, which may keep it
    /// through submission even after the entity's deferred destruction.
    pub fn take_draws(&self) -> Result<Vec<Draw>> {
        Ok(std::mem::take(
            &mut *self
                .0
                .draws
                .try_borrow_mut()
                .context("reentrant model draw queue")?,
        ))
    }
    pub fn loaded(&self, entity: EntityId) -> Result<Option<Draw>> {
        let models = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let Some(state) = models.get(&entity.raw()) else {
            return Ok(None);
        };
        let state = state.try_borrow().context("reentrant model state")?;
        Ok(state.geometry.as_ref().map(|asset| Draw {
            entity,
            revision: state.revision,
            asset: asset.clone(),
            matrix: state.matrix,
            uv_offset: state.uv_offset,
            instances: None,
            character_frame: state.character_frame,
            opacity: state.opacity,
            ambient_light: self.0.ambient_light.get(),
            point_lights: state.location_lights.as_ref().map(|lights| lights.points()),
            rig: None,
            part: if state.character_frame.is_some() {
                DrawPart::Character
            } else {
                state.location_part
            },
        }))
    }

    pub(crate) fn set_matrix(&self, entity: EntityId, matrix: [f32; 16]) -> Result<()> {
        storm_render::model::native_model_matrix(matrix)?;
        let models = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let state = models.get(&entity.raw()).context("missing model owner")?;
        state
            .try_borrow_mut()
            .context("reentrant model state")?
            .matrix = matrix;
        Ok(())
    }

    pub(crate) fn load_geometry(
        &self,
        name: &str,
        prefix: &str,
    ) -> Result<(PathBuf, Rc<ModelAsset>)> {
        self.load_model_asset(name, |path, game, paths| {
            ModelAsset::load_geometry_with_paths(path, game, prefix, paths)
        })
    }

    pub(crate) fn load_character_item(&self, name: &str) -> Result<(PathBuf, Rc<ModelAsset>)> {
        self.load_model_asset(&format!("Ammo/{name}"), ModelAsset::load_character_item)
    }

    fn load_model_asset(
        &self,
        name: &str,
        load: impl FnOnce(&Path, &Path, &TexturePaths) -> Result<ModelAsset>,
    ) -> Result<(PathBuf, Rc<ModelAsset>)> {
        let path = self.0.game.resolve(&format!("RESOURCE/MODELS/{name}.gm"))?;
        let paths = self
            .0
            .texture_paths
            .try_borrow()
            .context("reentrant renderer texture paths")?;
        let asset = load(&path, self.0.game.root(), &paths)
            .with_context(|| format!("load native MODELR geometry {name}"))?;
        Ok((path, Rc::new(asset)))
    }

    pub(crate) fn load_into(&self, id: EntityId, name: &str, prefix: &str) -> Result<()> {
        let (path, asset) = self.load_geometry(name, prefix)?;
        self.set_asset(id, asset, Some(path))
    }

    pub(crate) fn load_location_into(
        &self,
        id: EntityId,
        name: &str,
        prefix: &str,
        lighting: &storm_render::model::LocationLighting,
    ) -> Result<()> {
        let (path, asset) = self.load_model_asset(name, |path, game, paths| {
            ModelAsset::load_location_geometry(path, game, prefix, paths, lighting)
        })?;
        self.set_asset(id, asset, Some(path))
    }

    pub(crate) fn set_location_part(&self, id: EntityId, part: DrawPart) -> Result<()> {
        let models = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let state = models
            .get(&id.raw())
            .context("missing location model owner")?;
        state
            .try_borrow_mut()
            .context("reentrant model state")?
            .location_part = part;
        Ok(())
    }

    pub(crate) fn set_location_lights(
        &self,
        id: EntityId,
        lights: crate::location::lights::LocationLights,
    ) -> Result<()> {
        let models = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let state = models.get(&id.raw()).context("missing lit model owner")?;
        state
            .try_borrow_mut()
            .context("reentrant model state")?
            .location_lights = Some(lights);
        Ok(())
    }

    pub(crate) fn apply_location_motion(
        &self,
        id: EntityId,
        rotation: Option<[f32; 3]>,
        uv_offset: Option<[f32; 4]>,
    ) -> Result<Option<[f32; 16]>> {
        use glam::Mat4;
        let models = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let Some(state) = models.get(&id.raw()) else {
            return Ok(None);
        };
        let mut state = state.try_borrow_mut().context("reentrant model state")?;
        if let Some(offset) = uv_offset {
            state.uv_offset = offset;
        }
        if let Some([x, y, z]) = rotation {
            // CMatrix composes rz * rx * ry in its row-vector layout.
            let local =
                Mat4::from_rotation_y(y) * Mat4::from_rotation_x(x) * Mat4::from_rotation_z(z);
            state.matrix = (Mat4::from_cols_array(&state.matrix) * local).to_cols_array();
            Ok(Some(state.matrix))
        } else {
            Ok(None)
        }
    }

    pub(crate) fn load_character(
        &self,
        name: &str,
        skeleton: Arc<Skeleton>,
    ) -> Result<(PathBuf, Rc<ModelAsset>)> {
        self.load_animated_geometry(&format!("Characters/{name}"), "characters/", skeleton)
    }

    pub(crate) fn load_animated_geometry(
        &self,
        name: &str,
        prefix: &str,
        skeleton: Arc<Skeleton>,
    ) -> Result<(PathBuf, Rc<ModelAsset>)> {
        let path = self.0.game.resolve(&format!("RESOURCE/MODELS/{name}.gm"))?;
        let paths = self
            .0
            .texture_paths
            .try_borrow()
            .context("reentrant renderer texture paths")?;
        let asset =
            ModelAsset::load_animated_geometry(&path, self.0.game.root(), prefix, &paths, skeleton)
                .with_context(|| format!("load animated model {name}"))?;
        Ok((path, Rc::new(asset)))
    }

    pub(crate) fn set_character_opacity(&self, id: EntityId, opacity: f32) -> Result<()> {
        let registry = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        registry
            .get(&id.raw())
            .context("missing model owner")?
            .try_borrow_mut()
            .context("reentrant model state")?
            .opacity = opacity;
        Ok(())
    }

    pub(crate) fn set_character_frame(&self, id: EntityId, frame: f32) -> Result<()> {
        let registry = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let mut state = registry
            .get(&id.raw())
            .context("missing character model owner")?
            .try_borrow_mut()
            .context("reentrant model state")?;
        state.character_frame = Some(frame);
        Ok(())
    }

    pub(crate) fn set_asset(
        &self,
        id: EntityId,
        asset: Rc<ModelAsset>,
        source: Option<PathBuf>,
    ) -> Result<()> {
        let registry = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let mut state = registry
            .get(&id.raw())
            .context("missing model owner")?
            .try_borrow_mut()
            .context("reentrant model state")?;
        state.revision = state
            .revision
            .checked_add(1)
            .context("model revision overflow")?;
        state.geometry = Some(asset);
        state.source = source;
        state.character_frame = None;
        Ok(())
    }

    pub(crate) fn load_sails(
        &self,
        entity: EntityId,
        damage: SailDamageSettings,
    ) -> Result<(u64, Rc<ModelAsset>)> {
        let (source, revision) = self.overlay_source(entity)?;
        let asset = ModelAsset::load_sails(
            &source,
            self.0.game.root(),
            &self.0.texture_paths.borrow(),
            damage,
        )
        .with_context(|| format!("load cloth from {}", source.display()))?;
        Ok((revision, Rc::new(asset)))
    }

    pub(crate) fn load_ropes(
        &self,
        entity: EntityId,
        settings: storm_sim::rope::Settings,
        texture: Rc<storm_formats::texture::Texture>,
    ) -> Result<(u64, Rc<ModelAsset>)> {
        let (source, revision) = self.overlay_source(entity)?;
        let asset = ModelAsset::load_ropes(&source, settings, texture)
            .with_context(|| format!("load ropes from {}", source.display()))?;
        Ok((revision, Rc::new(asset)))
    }

    pub(crate) fn load_flags(
        &self,
        entity: EntityId,
        grid: [u32; 2],
        texture: Rc<storm_formats::texture::Texture>,
    ) -> Result<(u64, Rc<ModelAsset>)> {
        let (source, revision) = self.overlay_source(entity)?;
        let asset = ModelAsset::load_flags(&source, grid, texture)
            .with_context(|| format!("load flags from {}", source.display()))?;
        Ok((revision, Rc::new(asset)))
    }
    pub(crate) fn load_shrouds(
        &self,
        entity: EntityId,
        kind: storm_sim::shroud::Kind,
        settings: storm_sim::shroud::Settings,
        texture: Rc<storm_formats::texture::Texture>,
    ) -> Result<(u64, Rc<ModelAsset>)> {
        let (source, revision) = self.overlay_source(entity)?;
        let asset = ModelAsset::load_shrouds(&source, kind, settings, texture)
            .with_context(|| format!("load shrouds from {}", source.display()))?;
        Ok((revision, Rc::new(asset)))
    }
    fn overlay_source(&self, entity: EntityId) -> Result<(PathBuf, u64)> {
        let models = self
            .0
            .models
            .try_borrow()
            .context("reentrant model registry")?;
        let state = models
            .get(&entity.raw())
            .context("rigging attachment requires a MODELR entity")?
            .try_borrow()
            .context("reentrant model state")?;
        Ok((
            state
                .source
                .clone()
                .context("rigging attachment has no loaded geometry")?,
            state.revision,
        ))
    }
    pub(crate) fn queue_draw(&self, draw: Draw) -> Result<()> {
        let mut draws = self
            .0
            .draws
            .try_borrow_mut()
            .context("reentrant model draw queue")?;
        ensure!(draws.len() < MAX_DRAWS, "native model draw budget");
        draws.push(draw);
        Ok(())
    }
}
impl Service for Models {
    fn section(&self) -> Section {
        Section::Realize
    }
    fn run_start(&mut self, _: &mut ServiceFrame) -> Result<()> {
        self.0
            .draws
            .try_borrow_mut()
            .context("reentrant model draw queue")?
            .clear();
        Ok(())
    }
    fn run_end(&mut self, _: &mut ServiceFrame) -> Result<()> {
        Ok(())
    }
}
struct Actor {
    shared: Models,
    id: EntityId,
    state: Rc<RefCell<State>>,
}
impl Entity for Actor {
    fn init(&mut self, ctx: &mut EntityInit<'_>) -> Result<bool> {
        self.id = ctx.id;
        let mut models = self
            .shared
            .0
            .models
            .try_borrow_mut()
            .context("reentrant model Init")?;
        ensure!(
            !models.contains_key(&self.id.raw()),
            "duplicate model owner"
        );
        models.insert(self.id.raw(), self.state.clone());
        Ok(true)
    }
    fn process_message(&mut self, message: &mut Message) -> Result<u64> {
        match message.long()? {
            LOAD_GEOMETRY => {
                let name = message.string()?;
                let prefix = self
                    .shared
                    .0
                    .texture_path
                    .try_borrow()
                    .context("reentrant texture path")?;
                self.shared.load_into(self.id, name, &prefix)?;
                Ok(1)
            }
            SET_POSITION => {
                let values = (0..12)
                    .map(|_| message.float())
                    .collect::<Result<Vec<_>>>()?;
                ensure!(
                    values.iter().all(|v| v.is_finite()),
                    "nonfinite native model transform"
                );
                let mut matrix = IDENTITY;
                matrix[12..15].copy_from_slice(&values[..3]);
                matrix[..3].copy_from_slice(&values[3..6]);
                matrix[4..7].copy_from_slice(&values[6..9]);
                matrix[8..11].copy_from_slice(&values[9..12]);
                self.state
                    .try_borrow_mut()
                    .context("reentrant model state")?
                    .matrix = matrix;
                Ok(0)
            }
            SET_TEXTURE_PATH => {
                let path = message.string()?;
                ensure!(
                    path.len() < 256 && !path.contains('\0'),
                    "native geometry texture path budget"
                );
                *self
                    .shared
                    .0
                    .texture_path
                    .try_borrow_mut()
                    .context("reentrant texture path")? = path.to_owned();
                Ok(0)
            }
            code => bail!("MODELR message {code} is not ported"),
        }
    }
    fn process_stage_checked(&mut self, stage: Stage, _: u32) -> Result<()> {
        if stage == Stage::Realize
            && self.shared.visible_to_camera(self.id)
            && let Some(draw) = self.shared.loaded(self.id)?
            && draw.opacity > 0.0
        {
            self.shared.queue_draw(draw)?;
        }
        Ok(())
    }
    fn destroy(&mut self, _: &mut EntityDestroy<'_>) -> Result<()> {
        self.shared
            .0
            .models
            .try_borrow_mut()
            .context("reentrant model destroy")?
            .remove(&self.id.raw());
        self.state
            .try_borrow_mut()
            .context("reentrant model state")?
            .geometry = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests;

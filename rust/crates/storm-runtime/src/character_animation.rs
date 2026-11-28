//! CharacterAnimationKipper keeps the two base animation sets resident.
use crate::{GameDirectory, NativeHost, ScriptEncoding, config::root_fields};
use anyhow::{Context, Result};
use std::{cell::RefCell, rc::Rc};
use storm_core::{Entity, EntityDestroy, EntityId, EntityInit, EntityManager};
use storm_formats::{
    FormatError,
    animation::{Animation, Clip},
};

const CLASS: &str = "CharacterAnimationKipper";
const NAMES: [&str; 2] = ["man", "towngirl"];

pub struct CharacterAnimation {
    pub skeleton: Animation,
    descriptor: String,
}

impl CharacterAnimation {
    pub fn clip(&self, name: &str) -> Result<Clip, FormatError> {
        Clip::from_ini(&self.descriptor, name, self.skeleton.frames)
    }

    fn load(game: &GameDirectory, name: &str) -> Result<Self> {
        let directory = game.directory("RESOURCE/animation")?;
        let bytes = directory.read(&format!("{name}.ani"), 64 * 1024)?;
        let encoding = if std::str::from_utf8(&bytes).is_ok() {
            ScriptEncoding::Utf8
        } else {
            ScriptEncoding::Windows1251
        };
        let descriptor = encoding.decode(&bytes)?;
        let root = root_fields(&descriptor)?;
        let filename = root
            .get("animation")
            .and_then(Option::as_deref)
            .context("missing animation filename in ANI")?;
        let skeleton = Animation::read(&directory.read(filename, 256 * 1024 * 1024)?)?;
        Ok(Self {
            skeleton,
            descriptor,
        })
    }
}

#[derive(Default)]
struct Pins {
    owner: Option<EntityId>,
    assets: [Option<Rc<CharacterAnimation>>; NAMES.len()],
}

#[derive(Clone, Default)]
pub(crate) struct CharacterAnimations(Rc<RefCell<Pins>>);

impl CharacterAnimations {
    pub(crate) fn register(host: &mut NativeHost, game: GameDirectory) -> Result<()> {
        let service = Self::default();
        let actor = service.clone();
        if host.entities.register_class(CLASS, move || {
            Ok(Box::new(Kipper {
                game: game.clone(),
                animations: actor.clone(),
            }))
        })? {
            host.character_animations = Some(service);
        }
        Ok(())
    }

    pub(crate) fn get(
        &self,
        name: &str,
        entities: &EntityManager,
    ) -> Option<Rc<CharacterAnimation>> {
        let index = NAMES
            .iter()
            .position(|known| known.eq_ignore_ascii_case(name))?;
        let pins = self.0.borrow();
        entities.is_valid(pins.owner?).then_some(())?;
        pins.assets[index].clone()
    }
}

struct Kipper {
    game: GameDirectory,
    animations: CharacterAnimations,
}

impl Entity for Kipper {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        if context
            .manager
            .ids(CLASS)
            .into_iter()
            .any(|id| id != context.id)
        {
            return Ok(false);
        }
        let assets = NAMES.map(|name| match CharacterAnimation::load(&self.game, name) {
            Ok(animation) => Some(Rc::new(animation)),
            Err(error) => {
                eprintln!("Character animation {name}: {error:#}");
                None
            }
        });
        *self.animations.0.borrow_mut() = Pins {
            owner: Some(context.id),
            assets,
        };
        Ok(true)
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        let mut pins = self.animations.0.borrow_mut();
        if pins.owner == Some(context.id) {
            *pins = Pins::default();
        }
        Ok(())
    }
}

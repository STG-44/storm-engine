//! CharacterAnimationKipper keeps the two base animation sets resident.
use crate::{
    GameDirectory, NativeHost, ScriptEncoding,
    config::{ini_field, ini_section, root_fields},
};
use anyhow::{Context, Result};
use std::{
    cell::{OnceCell, RefCell},
    rc::Rc,
    sync::Arc,
};
use storm_core::{Entity, EntityDestroy, EntityId, EntityInit, EntityManager};
use storm_formats::{
    FormatError,
    animation::{Animation, Clip},
};
use storm_render::model::Skeleton;

const CLASS: &str = "CharacterAnimationKipper";
const NAMES: [&str; 2] = ["man", "towngirl"];

pub struct CharacterAnimation {
    pub skeleton: Arc<Animation>,
    descriptor: String,
    skinning: OnceCell<Arc<Skeleton>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Action {
    pub(crate) clip: Clip,
    pub(crate) speed: f32,
    pub(crate) repeat: bool,
    reverse: bool,
}

impl Action {
    pub(crate) fn frame(self, seconds: f32, fps: f32, repeat_idle: bool) -> f32 {
        self.frame_at(seconds * fps * self.speed, self.repeat || repeat_idle)
    }

    pub(crate) fn frame_at(self, advance: f32, repeat: bool) -> f32 {
        let span = (self.clip.last - self.clip.first) as f32;
        let position = if span > 0.0 && repeat {
            advance.rem_euclid(span)
        } else {
            advance.min(span)
        };
        if self.reverse {
            self.clip.last as f32 - position
        } else {
            self.clip.first as f32 + position
        }
    }
}

impl CharacterAnimation {
    pub fn clip(&self, name: &str) -> Result<Clip, FormatError> {
        Clip::from_ini(&self.descriptor, name, self.skeleton.frames)
    }

    pub(crate) fn action(&self, name: &str) -> Option<Action> {
        self.action_with_loop_default(name, false)
    }

    pub(crate) fn action_with_loop_default(&self, name: &str, repeat: bool) -> Option<Action> {
        let clip = self.clip(name).ok()?;
        let field = |key| {
            ini_field(&self.descriptor, name, key)
                .map(|text| text.split(';').next().unwrap_or_default().trim())
        };
        let speed = field("speed")
            .and_then(|text| text.parse::<f32>().ok())
            .filter(|speed| speed.is_finite() && *speed >= 0.0)
            .unwrap_or(1.0);
        Some(Action {
            clip,
            speed,
            repeat: field("loop").map_or(repeat, |text| {
                text.eq_ignore_ascii_case("true") || text == "1"
            }),
            reverse: field("type").is_some_and(|text| text.eq_ignore_ascii_case("reverse")),
        })
    }

    pub(crate) fn action_data<const N: usize>(
        &self,
        section: Option<&str>,
        keys: [&str; N],
        mut values: [f32; N],
    ) -> [f32; N] {
        let mut selected = section.is_none();
        for line in self.descriptor.lines().map(str::trim_ascii) {
            if let Some(name) = ini_section(line) {
                if selected {
                    break;
                }
                selected = section.is_some_and(|section| name.eq_ignore_ascii_case(section));
            } else if selected
                && let Some((field, data)) = line.split_once('=')
                && field.trim_ascii().eq_ignore_ascii_case("data")
                && let Some((key, value)) = data
                    .trim_ascii()
                    .strip_prefix('"')
                    .and_then(|s| s.split_once('"'))
                && let Some(index) = keys
                    .iter()
                    .position(|label| key.eq_ignore_ascii_case(label))
                && let Some((value, _)) = value
                    .trim_ascii_start()
                    .strip_prefix(',')
                    .and_then(|s| s.trim_ascii_start().strip_prefix('"'))
                    .and_then(|s| s.split_once('"'))
                && let Ok(value) = value.trim_ascii().parse::<f32>()
                && value.is_finite()
            {
                values[index] = value;
            }
        }
        values
    }

    pub(crate) fn skinning(&self) -> Arc<Skeleton> {
        self.skinning
            .get_or_init(|| {
                Arc::new(Skeleton::new(
                    self.skeleton.clone(),
                    Clip { first: 0, last: 0 },
                ))
            })
            .clone()
    }

    pub(crate) fn load(game: &GameDirectory, name: &str) -> Result<Self> {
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
            skeleton: Arc::new(skeleton),
            descriptor,
            skinning: OnceCell::new(),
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

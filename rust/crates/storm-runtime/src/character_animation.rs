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
        let span = self.span();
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

    pub(crate) fn span(self) -> f32 {
        (self.clip.last - self.clip.first) as f32
    }

    pub(crate) fn crossed_end(self, previous: f32, next: f32) -> bool {
        let span = self.span();
        span > 0.0
            && next >= span
            && if self.repeat {
                previous.div_euclid(span) != next.div_euclid(span)
            } else {
                previous < span
            }
    }
}

#[derive(Clone)]
pub(crate) struct CharacterAction {
    pub(crate) animation: Action,
    cues: Rc<[(f32, ActionCue)]>,
}

pub(crate) enum ActionCue {
    Step,
    Swim,
    Alias(String),
    Body,
    Item(ItemAction, i32),
    GunMount { in_hand: bool },
    ActorMakeShot,
}

#[derive(Clone, Copy)]
pub(crate) enum ItemAction {
    Set,
    Reset,
}

impl ItemAction {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Reset => "reset",
        }
    }

    fn parse(event: &str) -> Option<(Self, i32)> {
        let suffix = event.strip_prefix("itemaction_")?;
        let action = [Self::Set, Self::Reset].into_iter().find(|action| {
            let name = action.name();
            suffix
                .get(..name.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
        })?;
        let tail = &suffix[action.name().len()..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        Some((action, tail[..digits].parse().unwrap_or(-1)))
    }
}

impl CharacterAction {
    pub(crate) fn same_playback(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.cues, &other.cues)
    }

    pub(crate) fn cues(
        &self,
        previous: Option<f32>,
        next: f32,
        looped: bool,
    ) -> impl Iterator<Item = &ActionCue> {
        let span = self.animation.span();
        let (after, through) = if looped && span > 0.0 {
            // A native loop resets the event mask and checks the new cycle.
            let after = previous
                .filter(|previous| previous.div_euclid(span) == next.div_euclid(span))
                .map_or(-1.0, |previous| previous.rem_euclid(span));
            (after, next.rem_euclid(span))
        } else if next < span {
            (previous.unwrap_or(-1.0), next)
        } else {
            // The native player stops before checking events at the end.
            (0.0, -1.0)
        };
        self.cues
            .iter()
            .filter_map(move |(frame, cue)| (after < *frame && *frame <= through).then_some(cue))
    }
}

impl CharacterAnimation {
    pub fn clip(&self, name: &str) -> Result<Clip, FormatError> {
        Clip::from_ini(&self.descriptor, name, self.skeleton.frames)
    }

    pub(crate) fn character_action(&self, name: &str, repeat: bool) -> Option<CharacterAction> {
        self.load_character_action(name, repeat, false)
    }

    pub(crate) fn scripted_action(&self, name: &str, shot: bool) -> Option<CharacterAction> {
        self.load_character_action(name, false, shot)
    }

    fn load_character_action(
        &self,
        name: &str,
        repeat: bool,
        shot: bool,
    ) -> Option<CharacterAction> {
        let animation = self.action_with_loop_default(name, repeat)?;
        let cues = self
            .action_events(name, animation)
            .filter_map(|(name, frame)| {
                let cue =
                    if name.eq_ignore_ascii_case("LStep") || name.eq_ignore_ascii_case("RStep") {
                        ActionCue::Step
                    } else if name.eq_ignore_ascii_case("swim") {
                        ActionCue::Swim
                    } else if name.eq_ignore_ascii_case("Death sound") {
                        ActionCue::Body
                    } else if let Some((action, index)) = ItemAction::parse(name) {
                        ActionCue::Item(action, index)
                    } else if shot && name.eq_ignore_ascii_case("To hand") {
                        ActionCue::GunMount { in_hand: true }
                    } else if shot && name.eq_ignore_ascii_case("To belt") {
                        ActionCue::GunMount { in_hand: false }
                    } else if shot && name.eq_ignore_ascii_case("Fire") {
                        ActionCue::ActorMakeShot
                    } else {
                        let alias = name
                            .strip_prefix("SndAlliace_")
                            .filter(|alias| !alias.is_empty())?;
                        ActionCue::Alias(alias.to_owned())
                    };
                Some((frame, cue))
            })
            .collect();
        Some(CharacterAction { animation, cues })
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

    pub(crate) fn blade_transfer_frame(&self, name: &str, action: Action) -> f32 {
        self.action_events(name, action)
            .filter_map(|(name, frame)| (!handled_before_blade_transfer(name)).then_some(frame))
            .fold(action.span(), f32::min)
    }

    pub(crate) fn jump_pause_frame(&self, action: Action) -> f32 {
        self.action_events("jump", action)
            .filter_map(|(name, frame)| name.eq_ignore_ascii_case("Jump pause").then_some(frame))
            .fold(action.span(), f32::min)
    }

    fn action_events<'a>(
        &'a self,
        name: &'a str,
        action: Action,
    ) -> impl Iterator<Item = (&'a str, f32)> + 'a {
        self.descriptor
            .lines()
            .map(str::trim_ascii)
            .skip_while(move |line| {
                !ini_section(line).is_some_and(|section| section.eq_ignore_ascii_case(name))
            })
            .skip(1)
            .take_while(|line| ini_section(line).is_none())
            .filter_map(move |line| action_event_frame(line, action))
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

fn handled_before_blade_transfer(event: &str) -> bool {
    let event = event.to_ascii_lowercase();
    // Character::ActionEvent reaches the saber transfer after handling these events.
    matches!(
        event.as_str(),
        "" | "lstep"
            | "rstep"
            | "swim"
            | "resact"
            | "attack"
            | "gbattack"
            | "parry start"
            | "parry end"
            | "feint start"
            | "feint end"
            | "recoil start"
            | "recoil end"
            | "death sound"
    ) || event.starts_with("sndalliace_")
        || event.starts_with("itemaction_")
}

fn action_event_frame(line: &str, action: Action) -> Option<(&str, f32)> {
    let (field, data) = line.split_once('=')?;
    if !field.trim_ascii().eq_ignore_ascii_case("event") {
        return None;
    }
    let (event, time) = data.trim_ascii_start().strip_prefix('"')?.split_once('"')?;
    let time = time
        .split(';')
        .next()?
        .trim_ascii_start()
        .strip_prefix(',')?;
    let (frame, direction) = time.split_once(',').unwrap_or((time, ""));
    let direction = direction.trim_ascii();
    if !direction.eq_ignore_ascii_case("always")
        && action.reverse != direction.eq_ignore_ascii_case("reverse")
    {
        return None;
    }
    let span = action.span();
    let frame = frame.trim_ascii();
    let offset = match frame.strip_suffix('%') {
        Some(percent) => span * (percent.parse::<u32>().ok()?.min(100) as f32 / 100.0),
        None => frame.parse::<u32>().ok()? as f32 - action.clip.first as f32,
    }
    .clamp(0.0, span);
    let advance = if action.reverse {
        span - offset
    } else {
        offset
    };
    Some((event, advance))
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

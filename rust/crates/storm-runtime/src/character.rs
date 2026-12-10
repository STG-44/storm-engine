//! Native location character ownership, animated models, and spawn messages.
mod detector;
mod equipment;
mod jump;
mod movement;
mod proximity;
mod supervisor;
mod swimming;

use crate::{
    GameDirectory, NativeHost,
    character_animation::{
        ActionCue, CharacterAction, CharacterAnimation, CharacterAnimations, ItemAction,
    },
    controls::Controls,
    location::{LocationCollisions, LocationNavigation},
    model::{IDENTITY, Models},
    sea::Surface,
    water_rings::{self, RingRequest},
};
use anyhow::{Context, Result, bail};
use detector::Detector;
use equipment::{Equipment, GUN, Socket, weapon_sockets};
use glam::Vec3;
use jump::Jump;
use movement::{Guidance, Input, Motion, Motor};
use std::{
    borrow::Cow,
    cell::{Cell, Ref, RefCell},
    collections::{BTreeMap, VecDeque},
    f32::consts::TAU,
    rc::{Rc, Weak},
};
use storm_core::{
    AttributeId, AttributeStore, Entity, EntityDestroy, EntityId, EntityInit, EntityManager,
    EntityMessage, Message, ScriptScalar, Stage, Value,
};
use storm_formats::{geometry::Geometry, location_patch::LocationPatch};
use swimming::WaterState;

const BLADE_HAND: i32 = 21011;
const SET_MODEL: i32 = 30200;
const GET_MODEL: i32 = 30201;
const GET_POS: i32 = 30202;
const GET_ANGLE: i32 = 30203;
const DISTANCE_2D: i32 = 30204;
const DISTANCE_3D: i32 = 30205;
const TELEPORT: i32 = 30210;
const TELEPORT_ANGLE: i32 = 30211;
const TELEPORT_LOCATOR: i32 = 30212;
const ADD_DETECTOR: i32 = 30220;
const DEL_DETECTOR: i32 = 30221;
const ENTRY: i32 = 30330;
const EXIT: i32 = 30331;
const TURN_BY_LOCATOR: i32 = 30340;
const TURN_BY_CHARACTER: i32 = 30341;
const TURN_BY_POINT: i32 = 30342;
const TURN_ANGLE: i32 = 30343;
const PUSH_ANGLE: i32 = 30344;
const POP_ANGLE: i32 = 30345;
const PLAY_ACTION: i32 = 30350;
const SET_BLADE: i32 = 30360;
const SET_GUN: i32 = 30361;
const FIGHT_LEVEL: i32 = 30362;
const FIND_NEAR: i32 = 30370;
const VISIBLE: i32 = 30371;
const EXTENDED: i32 = 30373;
const SET_TASK: i32 = 30400;
const PUSH_TASK: i32 = 30401;
const POP_TASK: i32 = 30402;
const GET_TASK: i32 = 30403;
const REALIZE: u8 = 1;
const SUN_TRACE: u8 = 18;
const HEIGHT: f32 = 1.8;
const CAN_FIGHT: &str = "Location_CharacterIsFight";
const FIGHT_MODE_CHANGED: &str = "Character_ChangeFightMode";

fn radius(fighting: bool) -> f32 {
    if fighting { 1.5 } else { 0.7 }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Pose {
    pub position: [f32; 3],
    pub angle: f32,
}

impl Pose {
    fn sound_position(self) -> [f32; 3] {
        let [x, y, z] = self.position;
        [x, y + 1.0, z]
    }
}

#[derive(Clone)]
pub(crate) struct CharacterView {
    pub location: EntityId,
    pub model: EntityId,
    pub pose: Pose,
    pub fighting: bool,
    pub in_dialog: bool,
    pub armed: bool,
    pub active_seconds: f64,
    departing: bool,
    head: Option<Socket>,
    animation: Rc<CharacterAnimation>,
    frame: f32,
    render_angle: f32,
    water: WaterState,
}

impl CharacterView {
    pub(crate) fn visual_position(&self) -> [f32; 3] {
        self.water.float_pose(self.pose).position
    }

    pub(crate) fn eyes(&self) -> [f32; 3] {
        let eye = self.animation.skinning().attachment_matrices(
            self.frame,
            pose_matrix(Pose {
                position: self.visual_position(),
                angle: self.render_angle,
            }),
            [self.head],
        )[0];
        eye.map_or_else(
            || {
                let [x, y, z] = self.visual_position();
                [x, y + 1.8, z]
            },
            |matrix| std::array::from_fn(|axis| matrix[12 + axis] - 0.3 * matrix[8 + axis]),
        )
    }
}

#[derive(Default)]
struct CharacterState {
    roster: RefCell<BTreeMap<u64, CharacterView>>,
    rooms: RefCell<BTreeMap<u64, supervisor::Supervisor>>,
    input: Cell<Input>,
    detector_exits: RefCell<BTreeMap<u64, VecDeque<Message>>>,
    fight_mode_callbacks: RefCell<BTreeMap<u64, FightModeCallback>>,
}

#[derive(Clone, Default)]
pub(crate) struct Characters(Rc<CharacterState>);

impl Characters {
    pub(crate) fn register(&self, host: &mut NativeHost, game: GameDirectory) -> Result<()> {
        for class in ["Player", "NPCharacter"] {
            let player = class == "Player";
            let characters = self.clone();
            let models = host.models.clone();
            let navigation = host.location_navigation.clone();
            let collisions = host.location_collisions.clone().unwrap_or_default();
            let animations = host.character_animations.clone();
            let game = game.clone();
            host.entities.register_class(class, move || {
                Ok(Box::new(ActorEntity(Rc::new(RefCell::new(Actor {
                    game: game.clone(),
                    characters: characters.clone(),
                    models: models.clone(),
                    navigation: navigation.clone(),
                    collisions: collisions.clone(),
                    animations: animations.clone(),
                    id: EntityId::INVALID,
                    location: EntityId::INVALID,
                    root: None,
                    model: None,
                    rings: EntityId::INVALID,
                    equipment: Equipment::default(),
                    camera_opacity: 1.0,
                    location_opacity: 1.0,
                    location_fade: None,
                    pose: Pose::default(),
                    published: false,
                    angles: Vec::new(),
                    detectors: Vec::new(),
                    male: true,
                    fight_level: 0.0,
                    task: if player { Task::None } else { Task::Stay },
                    player,
                    motor: Motor::default(),
                    jump: None,
                    water: WaterState::default(),
                    travel: None,
                    tasks: Vec::new(),
                    fight_locked: false,
                    fight_unarmed: false,
                    fighting: false,
                    in_dialog: false,
                    dialogue_pressed: false,
                    active_seconds: 0.0,
                    contact_time: 0.0,
                })))))
            })?;
        }
        host.characters = Some(self.clone());
        Ok(())
    }

    pub(crate) fn pose(&self, id: EntityId) -> Option<Pose> {
        self.roster().get(&id.raw()).map(|view| view.pose)
    }

    pub(crate) fn view(&self, id: EntityId) -> Option<CharacterView> {
        self.roster().get(&id.raw()).cloned()
    }

    pub(crate) fn roster(&self) -> Ref<'_, BTreeMap<u64, CharacterView>> {
        self.0.roster.borrow()
    }

    pub(crate) fn prepare_input(&self, controls: &Controls, locked: Option<EntityId>) {
        self.0.input.set(Input::read(controls, locked));
    }

    pub(crate) fn open_location(&self, id: EntityId) {
        self.0.rooms.borrow_mut().entry(id.raw()).or_default();
    }

    pub(crate) fn owns_location(&self, id: EntityId) -> bool {
        self.0.rooms.borrow().contains_key(&id.raw())
    }

    pub(crate) fn retire_location(&self, location: EntityId, manager: &mut EntityManager) {
        if let Some(room) = self.0.rooms.borrow_mut().remove(&location.raw()) {
            for id in room.ids() {
                manager.erase(id);
            }
        }
    }

    pub(crate) fn location_actors(&self, id: EntityId) -> Option<Vec<EntityId>> {
        Some(self.0.rooms.borrow().get(&id.raw())?.ids().collect())
    }

    pub(crate) fn player_position(&self, location: EntityId) -> Option<[f32; 3]> {
        let rooms = self.0.rooms.borrow();
        rooms.get(&location.raw())?.actors().find_map(|(_, actor)| {
            let actor = actor.upgrade()?;
            let actor = actor.try_borrow().ok()?;
            actor.player.then_some(actor.pose.position)
        })
    }

    pub(crate) fn execute_substep(
        &self,
        location: EntityId,
        patch: Option<&Rc<LocationPatch>>,
        delta: u32,
        manager: &mut EntityManager,
        sea: Option<&Surface>,
        swimming_enabled: bool,
    ) -> Result<CharacterStep> {
        let actors = {
            let rooms = self.0.rooms.borrow();
            let Some(room) = rooms.get(&location.raw()) else {
                return Ok(CharacterStep::default());
            };
            room.actors()
                .filter(|(id, _)| manager.is_valid(*id))
                .filter_map(|(id, actor)| Some((id, actor.upgrade()?)))
                .collect::<Vec<_>>()
        };
        let elapsed = delta as f32 * 0.001;
        let controls = self.0.input.get();
        let swimming_sea = sea.filter(|_| swimming_enabled);
        let mut steps = Vec::with_capacity(actors.len());
        let mut result = CharacterStep::default();
        for (id, actor) in actors {
            let (motion, notice, departing) = {
                let mut actor = actor.try_borrow_mut()?;
                let (mut motion, notice) = actor.prepare_move(patch, controls, elapsed, manager);
                actor.advance_jump(elapsed, swimming_sea, &mut result.effects)?;
                if let Some(ring) = actor.advance_water(motion.as_mut(), elapsed, swimming_sea)? {
                    result.effects.push(CharacterEffect::Ring(ring));
                }
                (motion, notice, actor.departing())
            };
            if let Some(notice) = notice {
                result.events.push(notice.with_actor(id)?);
            }
            steps.push((id, actor, motion, departing));
        }
        supervisor::resolve_contacts(
            steps
                .iter_mut()
                .filter(|(_, _, _, departing)| !departing)
                .filter_map(|(_, _, motion, _)| motion.as_mut().map(|motion| &mut motion.body)),
        );
        for (id, actor, motion, _) in steps {
            let mut actor = actor.try_borrow_mut()?;
            if let Some(notice) = actor.finish_move(
                patch.map(Rc::as_ref),
                motion,
                delta,
                sea,
                swimming_sea,
                &mut result.effects,
            )? {
                result.events.push(notice.with_actor(id)?);
            }
            // Native SetAction removes props before the next clip's cues run.
            if actor
                .model
                .as_mut()
                .is_some_and(Playback::take_action_change)
            {
                actor.equipment.clear_tied(manager);
            }
            actor.check_detectors(elapsed, &mut result.events)?;
            if let Some(event) = actor.advance_location_fade(elapsed)? {
                result.events.push(event);
            }
        }
        Ok(result)
    }

    pub(crate) fn complete_location_fade(
        &self,
        location: EntityId,
        id: EntityId,
        fade: LocationFade,
    ) -> Result<bool> {
        let Some(actor) = self.location_actor(location, id) else {
            return Ok(false);
        };
        let mut actor = actor.try_borrow_mut()?;
        // A preceding script callback may have started a different transition.
        if actor.location_fade != Some(fade) || actor.location_opacity != fade.target() {
            return Ok(false);
        }
        if fade == LocationFade::Entering {
            actor.location_fade = None;
        }
        Ok(true)
    }

    pub(crate) fn update_camera_opacity(
        &self,
        location: EntityId,
        camera: Option<[f32; 3]>,
        delta: u32,
        entities: &EntityManager,
    ) -> Result<()> {
        let rooms = self.0.rooms.borrow();
        let Some(room) = rooms.get(&location.raw()) else {
            return Ok(());
        };
        for (id, actor) in room.actors() {
            if entities.is_valid(id)
                && let Some(actor) = actor.upgrade()
            {
                actor
                    .try_borrow_mut()?
                    .update_camera_opacity(camera, delta)?;
            }
        }
        Ok(())
    }

    pub(crate) fn has_message_callback(&self, actor: EntityId) -> bool {
        self.0.detector_exits.borrow().contains_key(&actor.raw())
            || matches!(
                self.0.fight_mode_callbacks.borrow().get(&actor.raw()),
                Some(FightModeCallback::Request(_) | FightModeCallback::Changed { .. })
            )
    }

    fn take_detector_exit(&self, actor: EntityId) -> Option<(&'static str, Message)> {
        let mut exits = self.0.detector_exits.borrow_mut();
        let queue = exits.get_mut(&actor.raw())?;
        let message = queue.pop_front()?;
        if queue.is_empty() {
            exits.remove(&actor.raw());
        }
        Some((detector::EXIT, message))
    }

    pub(crate) fn next_message_callback(
        &self,
        actor: EntityId,
    ) -> Result<Option<(&'static str, Message)>> {
        let mut callbacks = self.0.fight_mode_callbacks.borrow_mut();
        let event = match callbacks.get(&actor.raw()).copied() {
            Some(FightModeCallback::Request(request)) => {
                callbacks.insert(actor.raw(), FightModeCallback::Checking(request));
                (CAN_FIGHT, Message::new("i", vec![Value::Entity(actor)])?)
            }
            Some(FightModeCallback::Changed { current, previous }) => {
                callbacks.remove(&actor.raw());
                (
                    FIGHT_MODE_CHANGED,
                    Message::new(
                        "ll",
                        vec![
                            Value::Long(i32::from(current)),
                            Value::Long(i32::from(previous)),
                        ],
                    )?,
                )
            }
            _ => return Ok(self.take_detector_exit(actor)),
        };
        Ok(Some(event))
    }

    pub(crate) fn message_callback_result(
        &self,
        id: EntityId,
        event: &str,
        result: Option<storm_script::Value>,
    ) -> Result<()> {
        if event != CAN_FIGHT {
            return Ok(());
        }
        let Some(FightModeCallback::Checking(request)) =
            self.0.fight_mode_callbacks.borrow_mut().remove(&id.raw())
        else {
            return Ok(());
        };
        let actor = self
            .0
            .rooms
            .borrow()
            .get(&request.location.raw())
            .and_then(|room| room.actors().find(|(actor, _)| *actor == id))
            .and_then(|(_, actor)| actor.upgrade());
        let Some(actor) = actor else {
            return Ok(());
        };
        let mut actor = actor.try_borrow_mut()?;
        // DATA::Get accepts script integers, and an absent or differently
        // typed result leaves the stance available.
        let fighting = request.fighting && !matches!(result, Some(storm_script::Value::Int(0)));
        let previous = actor.fighting;
        if actor.can_change_fight_mode(fighting) {
            actor.apply_fight_mode(fighting, request.animated);
            self.0.fight_mode_callbacks.borrow_mut().insert(
                id.raw(),
                FightModeCallback::Changed {
                    current: fighting,
                    previous,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn update_dialogue_action(
        &self,
        location: EntityId,
        manager: &EntityManager,
        activated: bool,
    ) -> Result<Option<(EntityId, EntityId)>> {
        let Some(player) = manager.first_id("Player") else {
            return Ok(None);
        };
        let Some(actor) = self.location_actor(location, player) else {
            return Ok(None);
        };
        let mut actor = actor.try_borrow_mut()?;
        let enabled = matches!(actor.task, Task::None) && !actor.fighting && actor.published;
        // Player::Update resolves the action recorded by the preceding character update.
        let pending = std::mem::replace(&mut actor.dialogue_pressed, enabled && activated);
        if pending && enabled {
            return Ok(actor
                .dialogue_target(manager)
                .map(|target| (target, player)));
        }
        Ok(None)
    }

    fn location_actor(&self, location: EntityId, id: EntityId) -> Option<Rc<RefCell<Actor>>> {
        let rooms = self.0.rooms.borrow();
        let (_, actor) = rooms
            .get(&location.raw())?
            .actors()
            .find(|(actor, _)| *actor == id)?;
        actor.upgrade()
    }

    pub(crate) fn set_animation_gun_mount(
        &self,
        location: EntityId,
        actor: EntityId,
        in_hand: bool,
    ) -> Result<()> {
        if let Some(actor) = self.location_actor(location, actor) {
            actor.try_borrow_mut()?.equipment.draw_gun(in_hand);
        }
        Ok(())
    }

    pub(crate) fn start_player_jump(
        &self,
        location: EntityId,
        patch: &LocationPatch,
        manager: &EntityManager,
    ) -> Result<()> {
        let Some(player) = manager.first_id("Player") else {
            return Ok(());
        };
        if self.0.input.get().locked != Some(player)
            && let Some(actor) = self.location_actor(location, player)
        {
            actor.try_borrow_mut()?.start_jump(patch);
        }
        Ok(())
    }

    pub(crate) fn clear_message_callbacks(&self, actor: EntityId) {
        self.0.detector_exits.borrow_mut().remove(&actor.raw());
        self.0
            .fight_mode_callbacks
            .borrow_mut()
            .remove(&actor.raw());
    }

    pub(crate) fn begin_updates(&self, location: EntityId, elapsed: f32) {
        if let Some(room) = self.0.rooms.borrow_mut().get_mut(&location.raw()) {
            room.begin_updates(elapsed);
        }
    }

    pub(crate) fn next_update(&self, location: EntityId) -> Option<(EntityId, f32)> {
        self.0
            .rooms
            .borrow_mut()
            .get_mut(&location.raw())?
            .next_update()
    }

    pub(crate) fn occupied(
        &self,
        location: EntityId,
        ignore: EntityId,
        position: [f32; 3],
        manager: &EntityManager,
    ) -> bool {
        self.roster().iter().any(|(&id, view)| {
            if view.location != location
                || id == ignore.raw()
                || view.departing
                || !manager.is_valid(EntityId::from_raw(id))
            {
                return false;
            }
            let [dx, dy, dz] =
                std::array::from_fn(|axis| position[axis] - view.pose.position[axis]);
            // Supervisor::CheckPosition compares squared horizontal distance to a scaled radius.
            dy.abs() <= HEIGHT * 0.8 && dx * dx + dz * dz <= radius(view.fighting) * 0.8
        })
    }
}

struct Playback {
    id: EntityId,
    source: Rc<CharacterAnimation>,
    animation_request: Rc<()>,
    idle: Option<CharacterAction>,
    travel: Option<CharacterAction>,
    selected: Option<CharacterAction>,
    stance: Option<StanceTransition>,
    jump: Option<JumpPlayback>,
    last_action: Option<CharacterAction>,
    sockets: [[Option<Socket>; 2]; 3],
    item_sockets: Vec<(String, Option<Socket>)>,
    head: Option<Socket>,
    seconds: f32,
}

impl Playback {
    fn regular_action(&self) -> Option<(&CharacterAction, bool)> {
        self.selected
            .as_ref()
            .or(self.travel.as_ref())
            .map(|clip| (clip, clip.animation.repeat))
            .or_else(|| self.idle.as_ref().map(|clip| (clip, true)))
    }

    fn take_action_change(&mut self) -> bool {
        let active = self
            .stance
            .as_ref()
            .map(|stance| &stance.playback.clip)
            .or_else(|| self.jump.as_ref().map(|jump| &jump.playback.clip))
            .or_else(|| self.regular_action().map(|(clip, _)| clip));
        let changed = active.is_some_and(|clip| {
            self.last_action
                .as_ref()
                .is_none_or(|last| !last.same_playback(clip))
        });
        if changed || active.is_none() {
            self.last_action = active.cloned();
        }
        changed
    }

    fn item_socket(&self, name: &str) -> Option<Socket> {
        self.item_sockets
            .iter()
            .find(|(label, _)| label.eq_ignore_ascii_case(name))
            .and_then(|(_, socket)| *socket)
    }

    fn frame(&self) -> f32 {
        if let Some(stance) = &self.stance {
            return stance.playback.frame();
        }
        if let Some(jump) = &self.jump {
            return jump.playback.frame();
        }
        self.regular_action().map_or(0.0, |(clip, looped)| {
            let animation = clip.animation;
            animation.frame_at(
                self.seconds * self.source.skeleton.fps * animation.speed,
                looped,
            )
        })
    }

    fn advance_jump(
        &mut self,
        seconds: f32,
        airborne: bool,
        position: [f32; 3],
        sea: Option<&Surface>,
        cues: &mut AnimationCues<'_>,
    ) -> Result<()> {
        let Some(jump) = &mut self.jump else {
            return Ok(());
        };
        let animation = jump.playback.clip.animation;
        let span = animation.span();
        let limit = match jump.phase {
            JumpPhase::Flight { pause } if airborne => pause,
            _ => span,
        };
        let next = (jump.playback.advance + seconds * self.source.skeleton.fps * animation.speed)
            .min(limit);
        jump.playback.advance(next, seconds, cues);
        if seconds > 0.0
            && !airborne
            && matches!(jump.phase, JumpPhase::Flight { .. })
            && next >= span
            && let Some(clip) = self
                .source
                .character_action(jump::landing_action(position, sea)?, false)
        {
            self.jump = Some(JumpPlayback {
                playback: PriorityPlayback::new(clip),
                phase: JumpPhase::Landing,
            });
        }
        Ok(())
    }
}

struct PriorityPlayback {
    clip: CharacterAction,
    advance: f32,
    checked_cues: bool,
}

impl PriorityPlayback {
    fn new(clip: CharacterAction) -> Self {
        Self {
            clip,
            advance: 0.0,
            checked_cues: false,
        }
    }

    fn finished(&self) -> bool {
        self.advance >= self.clip.animation.span()
    }

    fn frame(&self) -> f32 {
        self.clip.animation.frame_at(self.advance, false)
    }

    fn advance(&mut self, next: f32, elapsed: f32, cues: &mut AnimationCues<'_>) {
        if elapsed > 0.0 {
            cues.check(
                &self.clip,
                self.checked_cues.then_some(self.advance),
                next,
                false,
            );
            self.checked_cues = true;
        }
        self.advance = next;
    }
}

struct JumpPlayback {
    playback: PriorityPlayback,
    phase: JumpPhase,
}

#[derive(Clone, Copy)]
enum JumpPhase {
    Flight { pause: f32 },
    Landing,
}

struct StanceTransition {
    playback: PriorityPlayback,
    transfer: f32,
    transferred: bool,
}

#[derive(Clone, Copy)]
struct FightModeRequest {
    location: EntityId,
    fighting: bool,
    animated: bool,
}

#[derive(Clone, Copy)]
enum FightModeCallback {
    Request(FightModeRequest),
    Checking(FightModeRequest),
    Changed { current: bool, previous: bool },
}

struct Actor {
    game: GameDirectory,
    characters: Characters,
    models: Option<Models>,
    navigation: Option<LocationNavigation>,
    collisions: LocationCollisions,
    animations: Option<CharacterAnimations>,
    id: EntityId,
    location: EntityId,
    root: Option<AttributeId>,
    model: Option<Playback>,
    rings: EntityId,
    equipment: Equipment,
    camera_opacity: f32,
    location_opacity: f32,
    location_fade: Option<LocationFade>,
    pose: Pose,
    published: bool,
    angles: Vec<f32>,
    detectors: Vec<Detector>,
    male: bool,
    fight_level: f32,
    task: Task,
    player: bool,
    motor: Motor,
    jump: Option<Jump>,
    water: WaterState,
    travel: Option<Travel>,
    tasks: Vec<Task>,
    fight_locked: bool,
    fight_unarmed: bool,
    fighting: bool,
    in_dialog: bool,
    dialogue_pressed: bool,
    active_seconds: f64,
    contact_time: f32,
}

#[derive(Clone, Copy)]
enum Task {
    None,
    Stay,
    Travel { target: [f32; 3], running: bool },
    Follow { target: EntityId, state: Follow },
}

#[derive(Clone, Copy)]
enum Follow {
    Starting,
    Waiting,
    Moving { running: bool },
}

impl Task {
    fn name(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Stay => "Stay",
            Self::Travel { running: false, .. } => "Goto point",
            Self::Travel { running: true, .. } => "Runto point",
            Self::Follow { .. } => "Follow character",
        }
    }
}

#[derive(Clone, Copy)]
struct Travel {
    target: [f32; 3],
    radius: f32,
    running: bool,
}

struct CharacterNotice {
    task: &'static str,
    event: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocationFade {
    Entering,
    Leaving,
}

impl LocationFade {
    fn target(self) -> f32 {
        match self {
            Self::Entering => 1.0,
            Self::Leaving => 0.0,
        }
    }

    fn event(self) -> &'static str {
        match self {
            Self::Entering => "Location_CharacterEntryToLocation",
            Self::Leaving => "Location_CharacterExitFromLocation",
        }
    }
}

pub(crate) struct CharacterEvent {
    pub(crate) actor: EntityId,
    pub(crate) name: &'static str,
    pub(crate) message: Message,
    pub(crate) location_fade: Option<LocationFade>,
}

#[derive(Default)]
pub(crate) struct CharacterStep {
    pub(crate) events: Vec<CharacterEvent>,
    pub(crate) effects: Vec<CharacterEffect>,
}

pub(crate) enum CharacterEffect {
    Sound(Cow<'static, str>, [f32; 3], Option<AnimationOrigin>),
    AnimationEvent(AnimationOrigin, AnimationEvent),
    GunMount {
        origin: AnimationOrigin,
        in_hand: bool,
    },
    Splash([f32; 3]),
    Ring(RingRequest),
}

pub(crate) enum AnimationEvent {
    End,
    Body,
    Item(ItemAction, i32),
    ActorMakeShot,
}

impl AnimationEvent {
    pub(crate) fn message(self, actor: EntityId) -> Result<(&'static str, Message)> {
        let actor = Value::Entity(actor);
        let (name, format, values) = match self {
            Self::End => ("Location_Character_EndAction", "i", vec![actor]),
            Self::Body => ("Event_ChrSnd_Body", "i", vec![actor]),
            Self::ActorMakeShot => ("ActorMakeShot", "i", vec![actor]),
            Self::Item(action, index) => (
                "Location_CharacterItemAction",
                "isl",
                vec![
                    actor,
                    Value::String(action.name().into()),
                    Value::Long(index),
                ],
            ),
        };
        Ok((name, Message::new(format, values)?))
    }
}

impl CharacterEffect {
    pub(crate) fn animation_origin(&self) -> Option<&AnimationOrigin> {
        match self {
            Self::AnimationEvent(origin, _) | Self::GunMount { origin, .. } => Some(origin),
            Self::Sound(_, _, origin) => origin.as_ref(),
            Self::Splash(_) | Self::Ring(_) => None,
        }
    }
}

#[derive(Clone)]
pub(crate) struct AnimationOrigin {
    pub(crate) actor: EntityId,
    // A callback can replace the action before the rest of its cues are dispatched.
    request: Weak<()>,
}

impl AnimationOrigin {
    pub(crate) fn is_current(&self, entities: &EntityManager) -> bool {
        entities.is_valid(self.actor) && self.request.strong_count() != 0
    }
}

struct AnimationCues<'a> {
    origin: AnimationOrigin,
    position: Option<[f32; 3]>,
    step: bool,
    effects: &'a mut Vec<CharacterEffect>,
}

impl AnimationCues<'_> {
    fn check(&mut self, clip: &CharacterAction, previous: Option<f32>, next: f32, looped: bool) {
        let Some(position) = self.position else {
            return;
        };
        for cue in clip.cues(previous, next, looped) {
            let name = match cue {
                ActionCue::Step => {
                    self.step = true;
                    continue;
                }
                ActionCue::Swim => Cow::Borrowed("swiming"),
                ActionCue::Alias(alias) => Cow::Owned(alias.clone()),
                ActionCue::Body => {
                    self.event(AnimationEvent::Body);
                    continue;
                }
                ActionCue::Item(action, index) => {
                    self.event(AnimationEvent::Item(*action, *index));
                    continue;
                }
                ActionCue::GunMount { in_hand } => {
                    self.effects.push(CharacterEffect::GunMount {
                        origin: self.origin.clone(),
                        in_hand: *in_hand,
                    });
                    continue;
                }
                ActionCue::ActorMakeShot => {
                    self.event(AnimationEvent::ActorMakeShot);
                    continue;
                }
            };
            self.sound(name, position);
        }
    }

    fn event(&mut self, event: AnimationEvent) {
        if self.position.is_some() {
            self.effects
                .push(CharacterEffect::AnimationEvent(self.origin.clone(), event));
        }
    }

    fn sound(&mut self, name: Cow<'static, str>, position: [f32; 3]) {
        self.effects.push(CharacterEffect::Sound(
            name,
            position,
            Some(self.origin.clone()),
        ));
    }
}

impl CharacterNotice {
    fn with_actor(self, actor: EntityId) -> Result<CharacterEvent> {
        Ok(CharacterEvent {
            actor,
            name: self.event,
            location_fade: None,
            message: Message::new(
                "si",
                vec![Value::String(self.task.into()), Value::Entity(actor)],
            )?,
        })
    }
}

impl Actor {
    fn can_change_fight_mode(&self, fighting: bool) -> bool {
        self.fighting != fighting
            && !self.fight_locked
            && !self.water.is_swimming()
            && (self.fight_unarmed || self.equipment.saber_equipped())
            && self.model.as_ref().is_none_or(|model| {
                model.jump.is_none()
                    && model
                        .stance
                        .as_ref()
                        .is_none_or(|stance| stance.playback.finished())
            })
    }

    fn request_fight_mode(&mut self, fighting: bool, animated: bool) -> bool {
        let old = self.fighting;
        if self.can_change_fight_mode(fighting) {
            self.characters
                .0
                .fight_mode_callbacks
                .borrow_mut()
                .entry(self.id.raw())
                .or_insert(FightModeCallback::Request(FightModeRequest {
                    location: self.location,
                    fighting,
                    animated,
                }));
        }
        old
    }

    fn apply_fight_mode(&mut self, fighting: bool, animated: bool) {
        self.fighting = fighting;
        let transitioning = if let Some(model) = &mut self.model {
            let name = if fighting {
                "Normal to fight"
            } else {
                "Fight to normal"
            };
            model.stance = animated
                .then(|| model.source.character_action(name, false))
                .flatten()
                .filter(|clip| clip.animation.span() > 0.0)
                .map(|clip| {
                    self.motor.stop(model);
                    model.animation_request = Rc::new(());
                    StanceTransition {
                        transfer: model.source.blade_transfer_frame(name, clip.animation),
                        playback: PriorityPlayback::new(clip),
                        transferred: false,
                    }
                });
            model.stance.is_some()
        } else {
            false
        };
        if !transitioning {
            self.equipment.draw_sabers(fighting);
        }
        self.publish_view();
    }

    fn set_task(&mut self, task: Task, restored: bool) -> bool {
        self.task = match task {
            Task::Follow { target, .. } => Task::Follow {
                target,
                state: Follow::Starting,
            },
            _ => task,
        };
        self.travel = None;
        if !matches!(task, Task::None) && self.can_change_fight_mode(false) {
            self.apply_fight_mode(false, false);
        }
        if let Task::Travel { target, running } = task {
            let patch = self
                .navigation
                .as_ref()
                .and_then(|nav| nav.patch(self.location));
            let Some(patch) = patch.filter(|_| self.published) else {
                return false;
            };
            if patch.find_node(target).is_none() || patch.find_node(self.pose.position).is_none() {
                return false;
            }
            self.travel = Some(Travel {
                target,
                radius: if running && !restored { 0.6 } else { 0.3 },
                running,
            });
        }
        true
    }

    fn dialogue_target(&self, manager: &EntityManager) -> Option<EntityId> {
        if self.fighting || !self.published {
            return None;
        }
        let (sin, cos) = self.pose.angle.sin_cos();
        let field_of_view = 15.0_f32.to_radians().cos();
        let roster = self.characters.roster();
        self.characters
            .location_actors(self.location)?
            .into_iter()
            .filter(|id| *id != self.id && manager.is_valid(*id))
            .filter_map(|id| {
                let view = roster.get(&id.raw())?;
                if view.fighting {
                    return None;
                }
                let [dx, dy, dz] =
                    std::array::from_fn(|axis| view.pose.position[axis] - self.pose.position[axis]);
                let distance = dx.hypot(dz);
                let mid_y = 0.9 - dy;
                if distance == 0.0
                    || distance > 3.0
                    || mid_y.abs() > 2.0
                    || mid_y < -distance
                    || mid_y > 1.8 + distance
                {
                    return None;
                }
                let facing = (dx * sin + dz * cos) / distance;
                (facing >= field_of_view).then_some((distance / facing, id))
            })
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, id)| id)
    }

    fn models(&self) -> Result<&Models> {
        self.models
            .as_ref()
            .context("native character requires MODELR")
    }

    fn publish_view(&self) {
        if self.published
            && let Some(model) = &self.model
        {
            let view = CharacterView {
                location: self.location,
                model: model.id,
                pose: self.pose,
                fighting: self.fighting,
                in_dialog: self.in_dialog,
                armed: self.fight_unarmed || self.equipment.saber_equipped(),
                active_seconds: self.active_seconds,
                departing: self.departing(),
                head: model.head,
                animation: model.source.clone(),
                frame: model.frame(),
                render_angle: self.render_pose().angle,
                water: self.water,
            };
            self.characters
                .0
                .roster
                .borrow_mut()
                .insert(self.id.raw(), view);
        }
    }

    fn render_pose(&self) -> Pose {
        self.motor.render_pose(self.water.float_pose(self.pose))
    }

    fn load_model(
        &mut self,
        context: &mut EntityMessage<'_>,
        name: &str,
        animation: &str,
    ) -> Result<()> {
        let source = match self
            .animations
            .as_ref()
            .and_then(|cache| cache.get(animation, context.manager))
        {
            Some(source) => source,
            None => Rc::new(CharacterAnimation::load(&self.game, animation)?),
        };
        let models = self.models()?;
        let (path, asset) = models.load_character(name, source.skinning())?;
        let bytes = self.game.read(
            &format!("RESOURCE/MODELS/Characters/{name}.gm"),
            64 * 1024 * 1024,
        )?;
        let geometry = Geometry::read(&bytes)?;
        let id = context.manager.create("MODELR", context.store, None)?;
        let idle = source
            .character_action("idle_1", true)
            .or_else(|| source.character_action("idle", true));
        let mut model = Playback {
            id,
            source,
            animation_request: Rc::new(()),
            last_action: idle.clone(),
            idle,
            travel: None,
            selected: None,
            stance: None,
            jump: None,
            sockets: weapon_sockets(&geometry),
            item_sockets: geometry
                .attachment_labels()
                .map(|(name, matrix, bone)| {
                    (
                        name.to_owned(),
                        usize::try_from(bone).ok().map(|bone| (matrix, bone)),
                    )
                })
                .collect(),
            head: geometry.attachment("camera"),
            seconds: 0.0,
        };
        let install = (|| -> Result<()> {
            models.set_asset(id, asset, Some(path))?;
            models.set_character_opacity(id, self.opacity())?;
            if let Some(lights) = self
                .navigation
                .as_ref()
                .and_then(|nav| nav.lights(self.location))
            {
                models.set_location_lights(id, lights)?;
            }
            models.set_character_frame(id, model.frame())?;
            models.set_matrix(id, pose_matrix(self.water.float_pose(self.pose)))?;
            context.manager.add_to_layer(REALIZE, id, 20)?;
            context.manager.add_to_layer(SUN_TRACE, id, 10)?;
            Ok(())
        })();
        if let Err(error) = install {
            context.manager.erase(id);
            return Err(error);
        }
        let actions = self
            .root
            .and_then(|root| context.store.child(root, "actions"));
        self.motor.configure(&mut model, context.store, actions);
        if let Some(old) = self.model.replace(model) {
            context.manager.erase(old.id);
            self.equipment.clear_tied(context.manager);
            self.jump = None;
        }
        context.manager.erase(self.rings);
        self.rings = EntityId::INVALID;
        if context.manager.first_id(water_rings::CLASS).is_none() {
            match context
                .manager
                .create(water_rings::CLASS, context.store, None)
            {
                Ok(id) => self.rings = id,
                Err(error) => eprintln!("Character water rings: {error:#}"),
            }
        }
        self.publish_view();
        Ok(())
    }

    fn position(&mut self, position: [f32; 3], angle: f32) -> Result<bool> {
        let Some(model) = self.model.as_ref() else {
            return Ok(false);
        };
        if !position.into_iter().chain([angle]).all(f32::is_finite) {
            return Ok(false);
        }
        let mut pose = Pose { position, angle };
        if let Some((_, bearing)) = self
            .navigation
            .as_ref()
            .and_then(|nav| nav.patch(self.location))
            .and_then(|patch| patch.find_node(position))
        {
            pose.position[1] = pose.position[1].max(bearing);
        }
        self.models()?.set_matrix(model.id, pose_matrix(pose))?;
        if let Some(model) = &mut self.model {
            model.jump = None;
        }
        self.motor.teleport();
        self.jump = None;
        self.water.clear();
        self.pose = pose;
        self.published = true;
        self.publish_view();
        Ok(true)
    }

    fn locator_group(&self, context: &EntityMessage<'_>, group: &str) -> Option<AttributeId> {
        let root = context.manager.attribute_root(self.location)?;
        context
            .store
            .child(context.store.child(root, "locators")?, group)
    }

    fn locator(&self, context: &EntityMessage<'_>, group: &str, name: &str) -> Option<Pose> {
        if group.is_empty() || name.is_empty() {
            return None;
        }
        let locator = context
            .store
            .child(self.locator_group(context, group)?, name)?;
        let vec = |node| ["x", "y", "z"].map(|axis| context.store.as_float(node, Some(axis), 0.0));
        let [x, _, z] = vec(context.store.child(locator, "vz")?);
        let angle = if x * x + z * z > 0.0000001 {
            x.atan2(z)
        } else {
            0.0
        };
        Some(Pose {
            position: vec(locator),
            angle,
        })
    }

    fn teleport_locator(
        &mut self,
        context: &EntityMessage<'_>,
        group: &str,
        name: &str,
    ) -> Result<bool> {
        let Some(mut pose) = self.locator(context, group, name) else {
            return Ok(false);
        };
        let occupied = |position| {
            self.characters
                .occupied(self.location, self.id, position, context.manager)
        };
        if occupied(pose.position)
            && let Some(patch) = self
                .navigation
                .as_ref()
                .and_then(|nav| nav.patch(self.location))
        {
            for index in 0..10 {
                let (sin, cos) = (index as f32 / 9.0 * TAU).sin_cos();
                let [x, y, z] = pose.position;
                let mut candidate = [x + 1.75 * sin, y, z + 1.75 * cos];
                if let Some((_, floor)) = patch.find_node(candidate)
                    && (floor - y).abs() <= 2.0
                {
                    candidate[1] = floor + 0.01;
                    if !occupied(candidate) {
                        pose.position = candidate;
                        break;
                    }
                }
            }
        }
        self.position(pose.position, pose.angle)
    }

    fn turn(&mut self, angle: f32) -> Result<bool> {
        if !angle.is_finite() {
            return Ok(false);
        }
        let pose = Pose { angle, ..self.pose };
        if let Some(model) = &self.model {
            self.models()?
                .set_matrix(model.id, pose_matrix(self.water.float_pose(pose)))?;
        }
        self.pose = pose;
        self.publish_view();
        Ok(true)
    }

    fn turn_to(&mut self, [x, _, z]: [f32; 3]) -> Result<bool> {
        let x = x - self.pose.position[0];
        let z = z - self.pose.position[2];
        if x == 0.0 && z == 0.0 {
            return Ok(true);
        }
        self.turn(x.atan2(z))
    }
}

struct ActorEntity(Rc<RefCell<Actor>>);

impl Entity for ActorEntity {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        self.0
            .try_borrow_mut()?
            .init(context, Rc::downgrade(&self.0))
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        self.0.try_borrow_mut()?.destroy(context)
    }

    fn attribute_changed(&mut self, store: &AttributeStore, changed: AttributeId) -> Result<u32> {
        self.0.try_borrow_mut()?.attribute_changed(store, changed)
    }

    fn process_stage_checked(&mut self, stage: Stage, _delta: u32) -> Result<()> {
        if stage == Stage::Realize {
            self.0.try_borrow()?.realize()?;
        }
        Ok(())
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        self.0.try_borrow_mut()?.message(message, context)
    }
}

impl Actor {
    fn init(&mut self, context: &mut EntityInit<'_>, handle: Weak<RefCell<Self>>) -> Result<bool> {
        let Some(location) = context.manager.first_id("Location") else {
            return Ok(false);
        };
        let mut rooms = self.characters.0.rooms.borrow_mut();
        let Some(room) = rooms.get_mut(&location.raw()) else {
            return Ok(false);
        };
        self.id = context.id;
        self.location = location;
        self.root = context.attributes;
        context.manager.add_to_layer(REALIZE, self.id, 65550)?;
        room.add(self.id, handle);
        Ok(true)
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        self.characters.clear_message_callbacks(self.id);
        if let Some(model) = self.model.take() {
            context.manager.erase(model.id);
        }
        context.manager.erase(self.rings);
        self.equipment.clear(context.manager);
        self.characters.0.roster.borrow_mut().remove(&self.id.raw());
        if let Some(room) = self
            .characters
            .0
            .rooms
            .borrow_mut()
            .get_mut(&self.location.raw())
        {
            room.remove(self.id);
        }
        Ok(())
    }

    fn attribute_changed(&mut self, store: &AttributeStore, changed: AttributeId) -> Result<u32> {
        if let Some(root) = self.root
            && store.child(root, "actions") == Some(changed)
            && let Some(model) = &mut self.model
        {
            let idle = store
                .lookup_path(changed, "idle.i1")?
                .and_then(|id| store.value(id, None));
            model.idle = idle
                .and_then(|name| model.source.character_action(name, true))
                .or_else(|| model.source.character_action("idle_1", true));
            self.motor.configure(model, store, Some(changed));
            if model.selected.is_none() {
                model.seconds = 0.0;
                model.animation_request = Rc::new(());
            }
        }
        Ok(0)
    }

    fn departing(&self) -> bool {
        self.location_fade == Some(LocationFade::Leaving)
    }

    fn opacity(&self) -> f32 {
        self.camera_opacity * self.location_opacity
    }

    fn sync_model_opacity(&self) -> Result<()> {
        if let (Some(model), Some(models)) = (&self.model, &self.models) {
            models.set_character_opacity(model.id, self.opacity())?;
        }
        Ok(())
    }

    fn advance_location_fade(&mut self, elapsed: f32) -> Result<Option<CharacterEvent>> {
        let Some(fade) = self.location_fade else {
            return Ok(None);
        };
        let target = fade.target();
        let rate = if fade == LocationFade::Entering {
            1.2
        } else {
            -1.2
        };
        self.location_opacity = (self.location_opacity + rate * elapsed).clamp(0.0, 1.0);
        self.sync_model_opacity()?;
        if self.location_opacity != target {
            return Ok(None);
        }
        Ok(Some(CharacterEvent {
            actor: self.id,
            name: fade.event(),
            message: Message::new("i", vec![Value::Entity(self.id)])?,
            location_fade: Some(fade),
        }))
    }

    fn update_camera_opacity(&mut self, camera: Option<[f32; 3]>, delta: u32) -> Result<()> {
        if !self.published {
            return Ok(());
        }
        let [x, _, z] = self.pose.position;
        let near = camera.is_some_and(|[cx, _, cz]| (x - cx).powi(2) + (z - cz).powi(2) < 0.25);
        // Character::Move fades over horizontal distance only, down to 10%.
        let change = delta as f32 * 0.001 * if near { -3.0 } else { 3.0 };
        self.camera_opacity = (self.camera_opacity + change).clamp(0.1, 1.0);
        self.sync_model_opacity()
    }

    fn realize(&self) -> Result<()> {
        let opacity = self.opacity();
        if self.published
            && opacity > 0.0
            && !self.fight_unarmed
            && let (Some(model), Some(models)) = (&self.model, &self.models)
            && models.visible_to_camera(model.id)
        {
            self.equipment
                .realize(models, model, self.render_pose(), opacity)?;
        }
        Ok(())
    }

    fn start_jump(&mut self, patch: &LocationPatch) {
        if !self.published
            || self.in_dialog
            || self.fighting
            || self.jump.is_some()
            || !matches!(self.task, Task::None)
        {
            return;
        }
        let Some(jump_patch) = self
            .navigation
            .as_ref()
            .and_then(|navigation| navigation.jump_patch(self.location))
        else {
            return;
        };
        let Some(model) = &mut self.model else {
            return;
        };
        let Some(jump) = Jump::build(self.pose, patch, &jump_patch, |start, end| {
            self.collisions
                .trace(self.location, start.to_array(), end.to_array())
                .is_some()
        }) else {
            return;
        };
        self.motor.stop(model);
        self.motor.teleport();
        model.selected = None;
        model.stance = None;
        model.animation_request = Rc::new(());
        model.jump = model
            .source
            .character_action("jump", false)
            .map(|clip| JumpPlayback {
                phase: JumpPhase::Flight {
                    pause: model.source.jump_pause_frame(clip.animation),
                },
                playback: PriorityPlayback::new(clip),
            });
        self.jump = Some(jump);
    }

    fn advance_jump(
        &mut self,
        seconds: f32,
        sea: Option<&Surface>,
        effects: &mut Vec<CharacterEffect>,
    ) -> Result<()> {
        let Some(jump) = &mut self.jump else {
            return Ok(());
        };
        if seconds == 0.0 {
            return Ok(());
        }
        if !jump.entered_water
            && self
                .model
                .as_ref()
                .is_some_and(|model| model.jump.is_some())
            && let Some(sea) = sea
        {
            let [x, y, z] = self.pose.position;
            let surface = sea.sample(x, z)?.height;
            if surface > y + 0.01 {
                jump.entered_water = true;
                self.water.enter_from_jump(surface);
                effects.push(CharacterEffect::Sound(
                    "jump_water".into(),
                    self.pose.sound_position(),
                    None,
                ));
                effects.push(CharacterEffect::Splash([x, surface - 0.01, z]));
            }
        }
        let (position, landed) = jump.advance(seconds);
        if landed {
            if !jump.entered_water {
                effects.push(CharacterEffect::Sound(
                    "jump".into(),
                    self.pose.sound_position(),
                    None,
                ));
            }
            self.jump = None;
            self.motor.teleport();
        }
        self.pose.position = position.to_array();
        Ok(())
    }

    fn advance_water(
        &mut self,
        motion: Option<&mut Motion>,
        elapsed: f32,
        sea: Option<&Surface>,
    ) -> Result<Option<RingRequest>> {
        if !self.published {
            return Ok(None);
        }
        let position = motion.as_ref().map_or_else(
            || Vec3::from_array(self.pose.position),
            |motion| motion.body.position,
        );
        let advance = self.water.advance(position, elapsed, sea)?;
        let request = advance.ring.map(|pace| RingRequest {
            owner: self.rings,
            x: position.x,
            z: position.z,
            angle: self.pose.angle,
            moving: motion.as_ref().is_some_and(|motion| motion.body.moving),
            running: pace.run_allowed
                && motion
                    .as_ref()
                    .is_some_and(|motion| motion.running_requested()),
            swimming: pace.swimming,
        });
        if let Some(motion) = motion {
            motion.body.position += advance.drift;
        } else if self.jump.is_some() {
            self.pose.position = (position + advance.drift).to_array();
        }
        Ok(request)
    }

    fn prepare_move(
        &mut self,
        patch: Option<&Rc<LocationPatch>>,
        controls: Input,
        elapsed: f32,
        manager: &EntityManager,
    ) -> (Option<Motion>, Option<CharacterNotice>) {
        let Some(model) = self.model.as_mut().filter(|_| self.published) else {
            return (None, None);
        };
        if self.jump.is_some() {
            return (None, None);
        }
        if elapsed > 0.0
            && model
                .jump
                .as_ref()
                .is_some_and(|jump| jump.playback.finished())
        {
            model.jump = None;
        }
        if elapsed > 0.0
            && model
                .stance
                .as_ref()
                .is_some_and(|stance| stance.playback.finished())
        {
            model.stance = None;
        }
        let Some(patch) = patch else {
            self.motor.stop(model);
            return (None, None);
        };
        if elapsed == 0.0 {
            return (None, None);
        }
        if self.in_dialog
            || model.selected.is_some()
            || model.stance.is_some()
            || model.jump.is_some()
            || controls.locked == Some(self.id)
        {
            self.motor.stop(model);
            return (
                self.motor
                    .propose(&mut self.pose, patch, Input::default(), self.fighting, 0.0),
                None,
            );
        }
        let (input, notice) = if let Task::Follow { target, state } = self.task {
            self.follow(patch, manager, target, state)
        } else if let Some(travel) = self.travel {
            self.travel_input(patch, travel)
        } else if self.player && matches!(self.task, Task::None) {
            (controls, None)
        } else {
            (Input::default(), None)
        };
        (
            self.motor
                .propose(&mut self.pose, patch, input, self.fighting, elapsed),
            notice,
        )
    }

    fn travel_input(
        &mut self,
        patch: &Rc<LocationPatch>,
        travel: Travel,
    ) -> (Input, Option<CharacterNotice>) {
        let task = self.task.name();
        let event = match self.motor.guide(patch, self.pose, travel) {
            Guidance::Input(directions) => return (directions, None),
            Guidance::Arrived => {
                self.task = Task::None;
                "Location_CharacterEndTask"
            }
            Guidance::Blocked => "Location_CharacterTaskFailure",
        };
        self.travel = None;
        (Input::default(), Some(CharacterNotice { task, event }))
    }

    fn follow(
        &mut self,
        patch: &Rc<LocationPatch>,
        manager: &EntityManager,
        target: EntityId,
        state: Follow,
    ) -> (Input, Option<CharacterNotice>) {
        let task = self.task.name();
        let position = {
            let roster = self.characters.roster();
            roster
                .get(&target.raw())
                .filter(|view| {
                    target != self.id && view.location == self.location && manager.is_valid(target)
                })
                .map(|view| view.pose.position)
        };
        let Some(position) = position else {
            self.task = Task::None;
            return (
                Input::default(),
                Some(CharacterNotice {
                    task,
                    event: "Location_CharacterTaskFailure",
                }),
            );
        };
        let distance =
            Vec3::from_array(position).distance_squared(Vec3::from_array(self.pose.position));
        let mut input = Input::default();
        let (state, event) = match state {
            Follow::Starting | Follow::Waiting if distance > 2.5 * 2.5 => (
                Follow::Moving { running: false },
                Some("Location_CharacterFollowGo"),
            ),
            Follow::Starting => (Follow::Waiting, Some("Location_CharacterFollowStay")),
            Follow::Waiting => (Follow::Waiting, None),
            Follow::Moving { running } => {
                let running = distance > 10.0 * 10.0 || running && distance >= 4.0 * 4.0;
                let travel = Travel {
                    target: position,
                    radius: 1.5,
                    running,
                };
                match self.motor.guide(patch, self.pose, travel) {
                    Guidance::Input(directions) => {
                        input = directions;
                        (Follow::Moving { running }, None)
                    }
                    Guidance::Arrived => (Follow::Waiting, Some("Location_CharacterFollowStay")),
                    Guidance::Blocked => (Follow::Waiting, Some("Location_CharacterTaskFailure")),
                }
            }
        };
        self.task = Task::Follow { target, state };
        (input, event.map(|event| CharacterNotice { task, event }))
    }

    fn finish_move(
        &mut self,
        patch: Option<&LocationPatch>,
        motion: Option<Motion>,
        delta: u32,
        sea: Option<&Surface>,
        swimming_sea: Option<&Surface>,
        effects: &mut Vec<CharacterEffect>,
    ) -> Result<Option<CharacterNotice>> {
        let (Some(model), Some(models)) = (&mut self.model, &self.models) else {
            return Ok(None);
        };
        let mut touching = false;
        if let (Some(patch), Some(motion)) = (patch, motion) {
            touching = motion.body.touching;
            self.motor
                .finish(model, &mut self.pose, patch, motion, self.water);
        }
        let elapsed = delta as f32 * 0.001;
        let mut notice = None;
        if self.published {
            if touching {
                self.contact_time += elapsed;
                if self.contact_time > 1.0 {
                    self.contact_time = 0.8;
                    notice = Some(CharacterNotice {
                        task: self.task.name(),
                        event: "Location_CharacterColThreshold",
                    });
                }
            } else {
                self.contact_time = (self.contact_time - elapsed * 0.1).max(0.0);
            }
            let pose = self.motor.render_pose(self.water.float_pose(self.pose));
            models.set_matrix(model.id, pose_matrix(pose))?;
            self.active_seconds += f64::from(delta) * 0.001;
        }
        let sound_position = self.pose.sound_position();
        let mut cues = AnimationCues {
            origin: AnimationOrigin {
                actor: self.id,
                request: Rc::downgrade(&model.animation_request),
            },
            position: self.published.then_some(sound_position),
            step: false,
            effects,
        };
        if model.jump.is_some() {
            model.advance_jump(
                elapsed,
                self.jump.is_some(),
                self.pose.position,
                sea,
                &mut cues,
            )?;
        } else if let Some(stance) = &mut model.stance {
            let before_end = !stance.playback.finished();
            let speed = stance.playback.clip.animation.speed;
            let next = stance.playback.advance + elapsed * model.source.skeleton.fps * speed;
            stance.playback.advance(next, elapsed, &mut cues);
            if (!stance.transferred && next >= stance.transfer)
                || (before_end && stance.playback.finished())
            {
                self.equipment.draw_sabers(self.fighting);
                stance.transferred = true;
            }
        } else {
            if elapsed > 0.0
                && let Some((clip, looped)) = model.regular_action()
            {
                let fps = model.source.skeleton.fps;
                let speed = clip.animation.speed;
                let previous = model.seconds * fps * speed;
                let next = (model.seconds + elapsed) * fps * speed;
                if model.selected.is_some() && clip.animation.crossed_end(previous, next) {
                    cues.event(AnimationEvent::End);
                }
                cues.check(
                    clip,
                    (model.seconds != 0.0).then_some(previous),
                    next,
                    looped,
                );
            }
            model.seconds += elapsed;
        }
        if cues.step && !self.water.is_swimming() {
            let [x, y, z] = self.pose.position;
            let name = match swimming_sea {
                Some(sea) if sea.sample(x, z)?.height > y => "step_water",
                _ => self.motor.ground_step_sound(patch),
            };
            cues.sound(name.into(), sound_position);
        }
        models.set_character_frame(model.id, model.frame())?;
        self.publish_view();
        Ok(notice)
    }

    fn check_detectors(&mut self, elapsed: f32, notices: &mut Vec<CharacterEvent>) -> Result<()> {
        let Some(navigation) = self.navigation.as_ref().filter(|_| self.published) else {
            return Ok(());
        };
        for detector in &mut self.detectors {
            let hit =
                navigation.nearest_locator(self.location, &detector.group, self.pose.position);
            for notice in detector.check(hit, elapsed).into_iter().flatten() {
                let (name, message) = notice.message(self.location, self.id)?;
                notices.push(CharacterEvent {
                    actor: self.id,
                    name,
                    message,
                    location_fade: None,
                });
            }
        }
        Ok(())
    }

    fn message(&mut self, message: &mut Message, context: &mut EntityMessage<'_>) -> Result<u64> {
        if message.format().starts_with('s') {
            return Ok(u64::from(crate::sound::play_character_sound(
                context,
                message.string()?,
                self.pose.sound_position(),
            )?));
        }
        let success = match message.long()? {
            SET_MODEL => {
                let name = message.string()?.to_owned();
                let animation = message.string()?;
                match self.load_model(context, &name, animation) {
                    Ok(()) => true,
                    Err(error) => {
                        eprintln!("Character model {name} / {animation}: {error:#}");
                        false
                    }
                }
            }
            GET_MODEL => {
                let Some(model) = &self.model else {
                    return Ok(0);
                };
                message
                    .script_variable()?
                    .set_entity(model.id, context.store)?;
                true
            }
            GET_POS => {
                for value in self.pose.position {
                    message.script_variable()?.set(ScriptScalar::Float(value))?;
                }
                true
            }
            GET_ANGLE => {
                message
                    .script_variable()?
                    .set(ScriptScalar::Float(self.pose.angle))?;
                true
            }
            code @ (DISTANCE_2D | DISTANCE_3D) => {
                let target = message.entity()?;
                let output = message.script_variable()?;
                let distance = if let Some(other) = self.characters.pose(target) {
                    let [x, y, z] =
                        std::array::from_fn(|axis| other.position[axis] - self.pose.position[axis]);
                    (x * x + z * z + if code == DISTANCE_3D { y * y } else { 0.0 }).sqrt()
                } else {
                    -1.0
                };
                output.set(ScriptScalar::Float(distance))?;
                distance >= 0.0
            }
            code @ (TELEPORT | TELEPORT_ANGLE) => {
                let position = coordinates(message)?;
                let angle = if code == TELEPORT_ANGLE {
                    message.float()?
                } else {
                    self.pose.angle
                };
                self.position(position, angle)?
            }
            code @ (TELEPORT_LOCATOR | ENTRY) => {
                let group = message.string()?.to_owned();
                let name = message.string()?;
                let placed = self.teleport_locator(context, &group, name)?;
                if placed && code == ENTRY {
                    self.location_opacity = 0.0;
                    self.location_fade = Some(LocationFade::Entering);
                    self.sync_model_opacity()?;
                    self.publish_view();
                }
                placed
            }
            EXIT => {
                self.location_fade = Some(LocationFade::Leaving);
                self.publish_view();
                true
            }
            ADD_DETECTOR => {
                let group = message.string()?;
                if group.is_empty()
                    || self.detectors.len() >= 64
                    || self
                        .detectors
                        .iter()
                        .any(|detector| detector.group.eq_ignore_ascii_case(group))
                {
                    false
                } else if let Some(group) = self
                    .navigation
                    .as_ref()
                    .and_then(|navigation| navigation.detector_group(self.location, group))
                {
                    self.detectors.push(Detector::new(group));
                    true
                } else {
                    false
                }
            }
            DEL_DETECTOR => {
                let group = message.string()?;
                if let Some(index) = self
                    .detectors
                    .iter()
                    .position(|detector| detector.group.eq_ignore_ascii_case(group))
                {
                    let mut detector = self.detectors.swap_remove(index);
                    if let Some(notice) = detector.exit(None, 0.0) {
                        let (_, payload) = notice.message(self.location, self.id)?;
                        self.characters
                            .0
                            .detector_exits
                            .borrow_mut()
                            .entry(self.id.raw())
                            .or_default()
                            .push_back(payload);
                    }
                    true
                } else {
                    false
                }
            }
            TURN_BY_LOCATOR => {
                let group = message.string()?.to_owned();
                let name = message.string()?;
                if let Some(pose) = self.locator(context, &group, name) {
                    self.turn_to(pose.position)?
                } else {
                    false
                }
            }
            TURN_BY_CHARACTER => {
                if let Some(pose) = self.characters.pose(message.entity()?) {
                    self.turn_to(pose.position)?
                } else {
                    false
                }
            }
            TURN_BY_POINT => self.turn_to(coordinates(message)?)?,
            TURN_ANGLE => self.turn(message.float()?)?,
            PUSH_ANGLE => {
                if self.angles.len() >= 16 {
                    false
                } else {
                    self.angles.push(self.pose.angle);
                    true
                }
            }
            POP_ANGLE => {
                if let Some(angle) = self.angles.pop() {
                    self.turn(angle)?
                } else {
                    false
                }
            }
            PLAY_ACTION => {
                let name = message.string()?;
                let Some(model) = &mut self.model else {
                    return Ok(0);
                };
                let shot = self
                    .root
                    .and_then(|root| context.store.child(root, "actions"))
                    .and_then(|actions| context.store.value(actions, Some("shot")))
                    .unwrap_or("Shot");
                let next = model
                    .source
                    .scripted_action(name, name.eq_ignore_ascii_case(shot));
                if !name.is_empty() && next.is_none() {
                    return Ok(0);
                }
                model.selected = next;
                model.seconds = 0.0;
                model.animation_request = Rc::new(());
                true
            }
            SET_BLADE => {
                let slot = if message.format() == "llsfll" {
                    message.long()? as usize
                } else {
                    0
                };
                let name = message.string()?.to_owned();
                message.float()?;
                message.long()?;
                message.long()?;
                let equipped = slot < GUN
                    && self.equipment.set(
                        self.models
                            .as_ref()
                            .context("native character requires MODELR")?,
                        context,
                        slot,
                        &name,
                    )?;
                self.publish_view();
                equipped
            }
            SET_GUN => {
                let name = message.string()?;
                self.equipment.set(
                    self.models
                        .as_ref()
                        .context("native character requires MODELR")?,
                    context,
                    GUN,
                    name,
                )?
            }
            FIND_NEAR => {
                self.find_near_characters(message, context)?;
                true
            }
            VISIBLE => {
                let id = message.entity()?;
                context.manager.is_valid(id)
                    && self
                        .characters
                        .view(id)
                        .is_some_and(|target| self.can_see(&target))
            }
            BLADE_HAND => {
                self.equipment.draw_sabers(message.long()? != 0);
                true
            }
            FIGHT_LEVEL => {
                self.fight_level = message.float()?.clamp(0.0, 1.0);
                true
            }
            SET_TASK => {
                let name = message.string()?;
                let task = match name.to_ascii_lowercase().as_str() {
                    "none" => Task::None,
                    "stay" => Task::Stay,
                    kind @ ("goto point" | "runto point") => Task::Travel {
                        target: coordinates(message)?,
                        running: kind == "runto point",
                    },
                    "follow character" => Task::Follow {
                        target: message.entity()?,
                        state: Follow::Starting,
                    },
                    _ => bail!("unported native character task {name}"),
                };
                self.set_task(task, false)
            }
            PUSH_TASK => {
                if self.tasks.len() >= 16 {
                    false
                } else {
                    self.tasks.push(self.task);
                    true
                }
            }
            POP_TASK => {
                if let Some(task) = self.tasks.pop() {
                    self.set_task(task, true)
                } else {
                    false
                }
            }
            GET_TASK => {
                message
                    .script_variable()?
                    .set(ScriptScalar::String(self.task.name().into()))?;
                true
            }
            EXTENDED => match message.string()?.to_ascii_lowercase().as_str() {
                "setsex" => {
                    self.male = message.long()? != 0;
                    true
                }
                "lockfightmode" => {
                    self.fight_locked = message.long()? != 0;
                    true
                }
                "setfightwoweapon" => {
                    self.fight_unarmed = message.long()? != 0;
                    self.publish_view();
                    true
                }
                "setfightmode" => self.request_fight_mode(message.long()? != 0, false),
                "changefightmode" => self.request_fight_mode(message.long()? != 0, true),
                "isfightmode" | "checkfightmode" => self.fighting,
                "finddialogcharacter" => {
                    let index = self
                        .dialogue_target(context.manager)
                        .and_then(|target| context.manager.attribute_root(target))
                        .map_or(u32::MAX, |root| {
                            context.store.as_dword(root, Some("index"), u32::MAX)
                        });
                    return Ok(u64::from(index));
                }
                "indialog" => {
                    self.in_dialog = message.long()? != 0;
                    self.publish_view();
                    true
                }
                "gunbelt" => {
                    self.equipment.draw_gun(message.long()? == 0);
                    false
                }
                "tieitem" => {
                    let index = message.long()?;
                    let name = message.string()?.to_owned();
                    let locator = message.string()?;
                    let (Some(models), Some(playback)) = (&self.models, &self.model) else {
                        return Ok(0);
                    };
                    self.equipment.tie(
                        models,
                        context,
                        index,
                        &name,
                        playback.item_socket(locator),
                    )?;
                    true
                }
                "untieitem" => {
                    self.equipment.untie(context.manager, message.long()?);
                    true
                }
                "issetbalde" => self.equipment.saber_equipped(),
                "isactive" => self.published,
                "isdead" => false,
                "playsound" => crate::sound::play_character_sound(
                    context,
                    message.string()?,
                    self.pose.sound_position(),
                )?,
                "findforvardlocator" => {
                    let group = message.string()?;
                    let name = self.forward_locator(context, group);
                    message
                        .script_variable()?
                        .set(ScriptScalar::String(name.unwrap_or_default().into()))?;
                    name.is_some()
                }
                "disttolocator" => {
                    let group = message.string()?.to_owned();
                    let name = message.string()?.to_owned();
                    let output = message.script_variable()?;
                    let value = self.locator(context, &group, &name).map_or(-1.0, |target| {
                        target
                            .position
                            .into_iter()
                            .zip(self.pose.position)
                            .map(|(a, b)| (a - b).powi(2))
                            .sum::<f32>()
                            .sqrt()
                    });
                    output.set(ScriptScalar::Float(value))?;
                    value >= 0.0
                }
                command => bail!("unported native character command {command}"),
            },
            code => bail!("unported native character message {code}"),
        };
        Ok(u64::from(success))
    }
}

fn coordinates(message: &mut Message) -> Result<[f32; 3]> {
    Ok([message.float()?, message.float()?, message.float()?])
}

fn pose_matrix(pose: Pose) -> [f32; 16] {
    let mut matrix = IDENTITY;
    let (sin, cos) = pose.angle.sin_cos();
    matrix[0] = cos;
    matrix[2] = -sin;
    matrix[8] = sin;
    matrix[10] = cos;
    matrix[12..15].copy_from_slice(&pose.position);
    matrix
}

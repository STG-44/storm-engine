//! PC movement inputs, authored locomotion actions and ground contact.
use super::{CharacterEffect, Playback, Pose, Travel, supervisor::Body, swimming::WaterState};
use crate::{character_animation::Action, controls::Controls, location::walk};
use glam::Vec3;
use std::{
    f32::consts::{PI, TAU},
    rc::{Rc, Weak},
};
use storm_core::{AttributeId, AttributeStore, EntityId};
use storm_formats::location_patch::LocationPatch;

#[derive(Clone, Copy, Default)]
pub(super) struct Input {
    pub locked: Option<EntityId>,
    moving: bool,
    back: bool,
    running: bool,
    strafe: f32,
    turn: f32,
}

impl Input {
    pub fn read(controls: &Controls, locked: Option<EntityId>) -> Self {
        let forward = ["ChrForward", "ChrForward1", "ChrForward2"]
            .iter()
            .any(|name| controls.held(name));
        let back = !forward
            && ["ChrBackward", "ChrBackward1", "ChrBackward2"]
                .iter()
                .any(|name| controls.held(name));
        let signed = |right, left| i32::from(right) as f32 - i32::from(left) as f32;
        let mouse = if controls.active("ChrCamSpecMode") {
            0.0
        } else {
            controls.mouse_axis("ChrTurnH").unwrap_or_default()
        };
        let second = controls
            .mouse_axis("ChrTurnH1")
            .unwrap_or_else(|| f32::from(u8::from(controls.held("ChrTurnH1"))));
        let keys = signed(controls.active("ChrTurnHR"), controls.active("ChrTurnHL"));
        Self {
            locked,
            moving: forward || back,
            back,
            running: !controls.held("ChrRun"),
            strafe: signed(
                controls.held("ChrStrafeRight"),
                controls.held("ChrStrafeLeft"),
            ),
            turn: ((mouse + second + 12.0 * keys) * 0.01).clamp(-0.3, 0.3),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gait {
    Walk,
    BackWalk,
    Run,
    BackRun,
    Up,
    Down,
    BackUp,
    BackDown,
    FightWalk,
    FightRun,
    Swim,
    Idle,
}

impl Gait {
    const ACTIONS: [(&str, &str); 11] = [
        ("walk", "walk"),
        ("backwalk", "back walk"),
        ("run", "run"),
        ("backrun", "back run"),
        ("stsUp", "stairs up"),
        ("stsDown", "stairs down"),
        ("stsUpBack", "back stairs up"),
        ("stsDownBack", "back stairs down"),
        ("fightwalk", "fight walk"),
        ("fightrun", "fight run"),
        ("swim", "swim"),
    ];
}

struct Profile {
    action: Action,
    cues: Vec<(f32, MovementCue)>,
    speed: f32,
    blend: f32,
    turn: f32,
}

enum MovementCue {
    Step,
    Swim,
}

pub(super) enum Guidance {
    Input(Input),
    Arrived,
    Blocked,
}

pub(super) struct Motion {
    pub body: Body,
    start: Vec3,
    forward: Vec3,
    node: usize,
    input: Input,
    elapsed: f32,
}

impl Motion {
    pub(super) fn running_requested(&self) -> bool {
        self.input.running
    }
}

pub(super) struct Motor {
    profiles: [Option<Profile>; Gait::ACTIONS.len()],
    gait: Gait,
    patch: Weak<LocationPatch>,
    node: Option<usize>,
    vy: f32,
    slope: f32,
    strafe_angle: f32,
    strafe_velocity: f32,
    speed: Blend,
    turn: Blend,
    default_turn: f32,
    no_blend: f32,
}

impl Default for Motor {
    fn default() -> Self {
        Self {
            profiles: [const { None }; Gait::ACTIONS.len()],
            gait: Gait::Idle,
            patch: Weak::new(),
            node: None,
            vy: 0.0,
            slope: 1.0,
            strafe_angle: 0.0,
            strafe_velocity: 0.0,
            speed: Blend::constant(0.0),
            turn: Blend::constant(2.0),
            default_turn: 2.0,
            no_blend: 0.0,
        }
    }
}

impl Motor {
    pub fn configure(
        &mut self,
        model: &mut Playback,
        store: &AttributeStore,
        group: Option<AttributeId>,
    ) {
        self.default_turn = model.source.action_data(None, ["Turn speed"], [2.0])[0].max(0.0);
        for (profile, (key, default)) in self.profiles.iter_mut().zip(Gait::ACTIONS) {
            let override_name = group
                .and_then(|group| store.value(group, Some(key)))
                .filter(|name| !name.is_empty());
            let name = override_name.unwrap_or(default);
            *profile = model
                .source
                .action_with_loop_default(name, key == "swim")
                .map(|action| {
                    let [speed, blend, turn] = model.source.action_data(
                        Some(name),
                        ["Walk speed", "Blend time", "Turn speed"],
                        [0.0, 0.2, self.default_turn],
                    );
                    let cues = model
                        .source
                        .action_events(name, action)
                        .filter_map(|(event, frame)| {
                            if event.eq_ignore_ascii_case("LStep")
                                || event.eq_ignore_ascii_case("RStep")
                            {
                                Some((frame, MovementCue::Step))
                            } else if event.eq_ignore_ascii_case("swim") {
                                Some((frame, MovementCue::Swim))
                            } else {
                                None
                            }
                        })
                        .collect();
                    Profile {
                        action,
                        cues,
                        speed,
                        blend: blend.max(0.0),
                        turn: turn.max(0.0),
                    }
                });
        }
        self.stop(model);
        self.no_blend = 1.0;
    }

    pub fn teleport(&mut self) {
        self.node = None;
        self.vy = 0.0;
        self.strafe_angle = 0.0;
        self.strafe_velocity = 0.0;
    }

    pub fn render_pose(&self, mut pose: Pose) -> Pose {
        pose.angle += self.strafe_angle * (PI * 0.25 * 0.8);
        pose
    }

    pub fn queue_movement_sounds(
        &self,
        model: &Playback,
        elapsed: f32,
        sound_position: [f32; 3],
        effects: &mut Vec<CharacterEffect>,
    ) -> bool {
        let Some(profile) = self
            .profiles
            .get(self.gait as usize)
            .and_then(Option::as_ref)
        else {
            return false;
        };
        let action = profile.action;
        if model.selected.is_some() || elapsed == 0.0 {
            return false;
        }
        let span = action.span();
        let fps = model.source.skeleton.fps;
        let previous = model.seconds * fps * action.speed;
        let next = (model.seconds + elapsed) * fps * action.speed;
        let starting = model.seconds == 0.0;
        let (after, through) = if action.repeat && span > 0.0 {
            // The native player clears the event mask on wrap and checks the new cycle.
            let after = if starting || previous.div_euclid(span) != next.div_euclid(span) {
                -1.0
            } else {
                previous.rem_euclid(span)
            };
            (after, next.rem_euclid(span))
        } else if next < span {
            (if starting { -1.0 } else { previous }, next)
        } else {
            return false;
        };
        let mut step = false;
        for (frame, cue) in &profile.cues {
            if after < *frame && *frame <= through {
                match cue {
                    MovementCue::Step => step = true,
                    MovementCue::Swim => {
                        effects.push(CharacterEffect::Sound("swiming", sound_position));
                    }
                }
            }
        }
        step
    }

    pub fn ground_step_sound(&self, patch: Option<&LocationPatch>) -> &'static str {
        let material = patch
            .zip(self.node)
            .and_then(|(patch, node)| {
                let index = usize::from(patch.triangles.get(node)?.material);
                patch.materials.get(index).filter(|_| index < 15)
            })
            .map(|name| name.split(|&byte| byte == 0).next().unwrap_or_default());
        let running = matches!(self.gait, Gait::Run | Gait::FightRun);
        let aliases = [
            (b"snd_wood".as_slice(), ["step_wood", "run_wood"]),
            (b"snd_ground", ["step_ground", "run_ground"]),
            (b"snd_sand", ["step_sand", "run_sand"]),
            (b"snd_stone", ["step_stone", "run_stone"]),
            (b"snd_stairway", ["step_stairway", "run_stairway"]),
            (b"snd_carpet", ["step_carpet", "run_carpet"]),
            (b"snd_church", ["step_church", "run_church"]),
            (b"snd_echo", ["step_echo", "run_echo"]),
            (b"snd_iron", ["step_iron", "run_grass"]),
        ];
        let sounds = aliases
            .iter()
            .find_map(|(name, sounds)| material?.eq_ignore_ascii_case(name).then_some(*sounds))
            .unwrap_or(["step_grass", "run_grass"]);
        sounds[usize::from(running)]
    }

    pub fn stop(&mut self, model: &mut Playback) {
        self.speed = Blend::constant(0.0);
        self.turn = Blend::constant(self.default_turn);
        self.gait = Gait::Idle;
        self.strafe_angle = 0.0;
        self.strafe_velocity = 0.0;
        if model.travel.take().is_some() {
            model.seconds = 0.0;
        }
    }

    pub fn propose(
        &mut self,
        pose: &mut Pose,
        patch: &Rc<LocationPatch>,
        input: Input,
        fighting: bool,
        elapsed: f32,
    ) -> Option<Motion> {
        let node = self.ground_node(patch, *pose)?;
        let speed = self.speed.advance(elapsed);
        let turn = self.turn.advance(elapsed) * elapsed;
        let (sin, cos) = pose.angle.sin_cos();
        let forward = Vec3::new(sin, 0.0, cos);
        let right = Vec3::new(cos, 0.0, -sin);
        let strafe = if input.moving && !(fighting && input.back) {
            input.strafe
        } else {
            0.0
        };
        let easing = elapsed * 8.0;
        let moving = speed.abs() > 0.1;
        let strafe_angle = if moving { strafe * speed.signum() } else { 0.0 };
        self.strafe_angle = approach(self.strafe_angle, strafe_angle, easing);
        let strafe_velocity = if moving || fighting { 0.0 } else { strafe };
        self.strafe_velocity = approach(self.strafe_velocity, strafe_velocity, easing);

        let start = Vec3::from_array(pose.position);
        let position = start
            + forward * (speed * elapsed)
            + right * ((speed.abs() * strafe * 0.8 + self.strafe_velocity * 0.9) * elapsed);
        pose.angle += input.turn.clamp(-turn, turn);
        Some(Motion {
            body: Body {
                position,
                moving: input.moving && !(fighting && input.back),
                fighting,
                touching: false,
            },
            start,
            forward,
            node,
            input,
            elapsed,
        })
    }

    pub fn finish(
        &mut self,
        model: &mut Playback,
        pose: &mut Pose,
        patch: &LocationPatch,
        motion: Motion,
        water: WaterState,
    ) {
        let Motion {
            body,
            start,
            forward,
            node,
            input,
            elapsed,
        } = motion;
        let fighting = body.fighting;
        self.vy -= 9.8 * elapsed;
        let goal = body.position + Vec3::Y * (self.vy * elapsed);
        let step = walk::advance(patch, node, start, goal);
        self.node = Some(step.node);
        pose.position = step.position.to_array();
        if step.bearing || water.is_swimming() {
            self.vy = 0.0;
        }
        let normal =
            Vec3::from_array(patch.normals[usize::from(patch.triangles[step.node].normal)]);
        self.slope += (normal.y - self.slope) * (elapsed * 10.0).min(1.0);
        self.no_blend = (self.no_blend - elapsed).max(0.0);
        let running = input.running && water.can_run();
        let gait = if water.is_swimming() {
            Gait::Swim
        } else if !body.moving {
            Gait::Idle
        } else if fighting {
            if running {
                Gait::FightRun
            } else {
                Gait::FightWalk
            }
        } else if running {
            if input.back { Gait::BackRun } else { Gait::Run }
        } else if self.slope > 0.9 {
            if input.back {
                Gait::BackWalk
            } else {
                Gait::Walk
            }
        } else {
            match (input.back, normal.dot(forward) <= 0.0) {
                (false, true) => Gait::Up,
                (false, false) => Gait::Down,
                (true, true) => Gait::BackUp,
                (true, false) => Gait::BackDown,
            }
        };
        self.select(gait, model);
    }

    fn ground_node(&mut self, patch: &Rc<LocationPatch>, pose: Pose) -> Option<usize> {
        if self.node.is_none() || !self.patch.ptr_eq(&Rc::downgrade(patch)) {
            self.node = patch.find_node(pose.position).map(|(node, _)| node);
            self.patch = Rc::downgrade(patch);
            self.vy = 0.0;
        }
        self.node
    }

    pub fn guide(&mut self, patch: &Rc<LocationPatch>, pose: Pose, travel: Travel) -> Guidance {
        let Some(node) = self.ground_node(patch, pose) else {
            return Guidance::Blocked;
        };
        let Some((destination, floor)) = patch.find_node(travel.target) else {
            return Guidance::Blocked;
        };
        let at = Vec3::from_array(pose.position);
        let to = Vec3::new(travel.target[0], floor, travel.target[2]);
        let Some(waypoint) = walk::next_waypoint(patch, node, at, destination, to) else {
            return Guidance::Blocked;
        };
        let distance = (to.x - at.x).hypot(to.z - at.z);
        if distance < travel.radius && (to.y - at.y).abs() < 1.8 {
            return Guidance::Arrived;
        }
        let mut direction = waypoint - at;
        direction.y = 0.0;
        if direction.length_squared() == 0.0 {
            direction = Vec3::new(to.x - at.x, 0.0, to.z - at.z);
        }
        let length = direction.length();
        if length == 0.0 {
            return Guidance::Blocked;
        }
        let (sin, cos) = pose.angle.sin_cos();
        let limit = 0.9 - 0.1 * ((length - 0.5) / 1.5).clamp(0.0, 1.0);
        let alignment = (direction.x * sin + direction.z * cos) / length;
        Guidance::Input(Input {
            moving: alignment >= limit,
            running: travel.running && distance >= 1.5,
            turn: (direction.x.atan2(direction.z) - pose.angle + PI).rem_euclid(TAU) - PI,
            ..Input::default()
        })
    }

    fn select(&mut self, gait: Gait, model: &mut Playback) {
        if self.gait == gait {
            if gait == Gait::Swim
                && let Some(action) = model.travel.filter(|action| !action.repeat)
                && model.seconds * model.source.skeleton.fps * action.speed >= action.span()
            {
                model.seconds = 0.0;
            }
            return;
        }
        self.gait = gait;
        let profile = self.profiles.get(gait as usize).and_then(Option::as_ref);
        let blend = if self.no_blend > 0.0 {
            0.0
        } else {
            profile.map_or(0.2, |profile| profile.blend)
        };
        self.speed
            .retarget(profile.map_or(0.0, |profile| profile.speed), blend);
        self.turn.retarget(
            profile.map_or(self.default_turn, |profile| profile.turn),
            blend * 0.1,
        );
        model.travel = profile.map(|profile| profile.action);
        model.seconds = 0.0;
    }
}

fn approach(current: f32, goal: f32, amount: f32) -> f32 {
    current + (goal - current).clamp(-amount, amount)
}

struct Blend {
    current: f32,
    start: f32,
    distance: f32,
    progress: f32,
    rate: f32,
}

impl Blend {
    fn constant(value: f32) -> Self {
        Self {
            current: value,
            start: value,
            distance: 0.0,
            progress: 1.0,
            rate: 0.0,
        }
    }

    fn retarget(&mut self, target: f32, seconds: f32) {
        self.start = self.current;
        self.distance = target - self.start;
        self.progress = if seconds > 0.0 { 0.0 } else { 1.0 };
        self.rate = if seconds > 0.0 { 1.0 / seconds } else { 0.0 };
    }

    fn advance(&mut self, elapsed: f32) -> f32 {
        self.progress = (self.progress + elapsed * self.rate).min(1.0);
        self.current = self.start + self.progress.powf(0.1) * self.distance;
        self.current
    }
}

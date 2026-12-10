//! The script-owned location camera and its native follow, eye and fixed views.
mod follow;

use crate::{GameDirectory, NativeHost, character::CharacterView, controls::Controls};
use anyhow::{Result, bail};
use follow::Follow;
use glam::{Mat4, Vec3};
use std::{cell::RefCell, collections::BTreeMap, f32::consts::PI, rc::Rc};
use storm_core::{
    Entity, EntityDestroy, EntityId, EntityInit, EntityManager, EntityMessage, Message,
};
use storm_render::model::OrbitCamera;

const CLASS: &str = "locationcamera";
const DEFAULT_FOV: f32 = (1.57 + 1.0) * 0.5;
const CLIP: [f32; 2] = [0.1, 4000.0];
const LOOK_HEIGHT: f32 = 1.8 * 0.8;
const TARGET: i32 = 30500;
const FOLLOW: i32 = 30510;
const POINT: i32 = 30512;
const LOCK_TILT: i32 = 30513;
const FREE: i32 = 30514;
const SLEEP: i32 = 30520;
const RADIUS: i32 = 30521;
const PERSPECTIVE: i32 = 30530;

#[derive(Clone, Copy)]
struct Optics {
    multiplier: f32,
    clip: [f32; 2],
}

impl Optics {
    fn load(game: &GameDirectory) -> Result<Self> {
        let fields = if game.resolve_optional("engine.ini")?.is_some() {
            crate::config::root_fields(&crate::config::configuration_text(game)?)?
        } else {
            BTreeMap::new()
        };
        let positive = |name: &str| {
            fields
                .get(name)?
                .as_deref()?
                .split([';', ' ', '\t'])
                .next()?
                .parse::<f32>()
                .ok()
                .filter(|value| value.is_finite() && *value > 0.0)
        };
        let near = positive("nearclipplane").unwrap_or(CLIP[0]);
        let far = positive("farclipplane").unwrap_or(CLIP[1]);
        Ok(Self {
            multiplier: positive("fov_multiplier").unwrap_or(1.0),
            clip: if near < far { [near, far] } else { CLIP },
        })
    }
}

#[derive(Clone, Default)]
pub(crate) struct Cameras(Rc<RefCell<BTreeMap<u64, Rc<RefCell<Camera>>>>>);

impl Cameras {
    pub(crate) fn register(host: &mut NativeHost, game: &GameDirectory) -> Result<()> {
        let cameras = Self::default();
        let registered = cameras.clone();
        let models = host.models.clone();
        let optics = Optics::load(game)?;
        host.entities.register_class(CLASS, move || {
            Ok(Box::new(Actor {
                cameras: registered.clone(),
                camera: Rc::new(RefCell::new(Camera::new(optics))),
                models: models.clone(),
            }))
        })?;
        host.location_cameras = Some(cameras);
        Ok(())
    }

    fn get(&self, id: EntityId) -> Option<Rc<RefCell<Camera>>> {
        self.0.borrow().get(&id.raw()).cloned()
    }

    pub(crate) fn view(&self, entities: &EntityManager) -> Option<OrbitCamera> {
        let camera = self.get(entities.first_id(CLASS)?)?;
        let camera = camera.borrow();
        (entities.is_valid(camera.location) && entities.is_valid(camera.target))
            .then(|| camera.view.clone())
            .flatten()
    }

    pub(crate) fn movement_locked(&self, entities: &EntityManager) -> Option<EntityId> {
        let camera = self.get(entities.first_id(CLASS)?)?;
        let camera = camera.borrow();
        (!camera.sleeping && matches!(camera.mode, Mode::Free) && entities.is_valid(camera.target))
            .then_some(camera.target)
    }

    pub(crate) fn execute(
        &self,
        id: EntityId,
        host: &NativeHost,
        delta_ms: u32,
    ) -> Result<Option<([f32; 3], [f32; 3])>> {
        let Some(camera) = self.get(id) else {
            return Ok(None);
        };
        let mut camera = camera.borrow_mut();
        let character = host
            .characters
            .as_ref()
            .filter(|_| {
                host.entities.is_valid(camera.target) && host.entities.is_valid(camera.location)
            })
            .and_then(|characters| characters.view(camera.target))
            .filter(|character| character.location == camera.location);
        let Some(character) = character else {
            camera.view = None;
            if let Some(models) = &host.models {
                models.hide_for_camera(None);
            }
            return Ok(None);
        };
        if camera.sleeping
            || host
                .location_navigation
                .as_ref()
                .is_some_and(|navigation| navigation.paused(camera.location))
        {
            return Ok(None);
        }
        let collision = host
            .location_collisions
            .as_ref()
            .map(|collision| (collision, camera.location));
        let elapsed = delta_ms as f32 * 0.001;
        let (shot, from_eyes) = camera.update(&character, &host.controls, elapsed, collision);
        let fov = camera.fov;
        let lens = camera.shuttle.advance(elapsed, fov);
        let up =
            Mat4::from_rotation_y((shot.focus.x - shot.eye.x).atan2(shot.focus.z - shot.eye.z))
                .transform_vector3(Mat4::from_rotation_z(lens.roll).transform_vector3(Vec3::Y));
        if (shot.focus - shot.eye).cross(up).length_squared() <= 1e-10 {
            return Ok(None);
        }
        let view = OrbitCamera::from_native_view(
            shot.eye.to_array(),
            shot.focus.to_array(),
            up.to_array(),
            (lens.fov * camera.optics.multiplier).clamp(0.001, PI - 0.001),
            camera.optics.clip,
        )?;
        let pose = view
            .native_pose()
            .map(|(position, [pitch, yaw, _])| (position, [pitch, yaw, 0.0]));
        camera.view = Some(view);
        if let Some(models) = &host.models {
            models.hide_for_camera(from_eyes.then_some(character.model));
        }
        Ok(pose)
    }
}

#[derive(Clone, Copy)]
struct Shot {
    eye: Vec3,
    focus: Vec3,
}

impl Shot {
    fn lerp(self, next: Self, fraction: f32) -> Self {
        Self {
            eye: self.eye.lerp(next.eye, fraction),
            focus: self.focus.lerp(next.focus, fraction),
        }
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Follow,
    Point { eye: Vec3, focus: Option<Vec3> },
    Free,
}

struct Camera {
    location: EntityId,
    target: EntityId,
    view: Option<OrbitCamera>,
    current: Option<Shot>,
    morph: Option<(Shot, f32)>,
    mode: Mode,
    follow: Follow,
    sleeping: bool,
    eye_mode: bool,
    was_eye_mode: bool,
    locked_tilt: Option<f32>,
    tilt: f32,
    tilt_velocity: f32,
    free_pan: f32,
    free_tilt: f32,
    radius: f32,
    fov: f32,
    optics: Optics,
    shuttle: Shuttle,
}

impl Camera {
    fn new(optics: Optics) -> Self {
        Self {
            location: EntityId::INVALID,
            target: EntityId::INVALID,
            view: None,
            current: None,
            morph: None,
            mode: Mode::Follow,
            follow: Follow::default(),
            sleeping: false,
            eye_mode: false,
            was_eye_mode: false,
            locked_tilt: None,
            tilt: 0.4,
            tilt_velocity: 0.0,
            free_pan: 0.0,
            free_tilt: 0.0,
            radius: 3.0,
            fov: DEFAULT_FOV,
            optics,
            shuttle: Shuttle::default(),
        }
    }

    fn update(
        &mut self,
        character: &CharacterView,
        controls: &Controls,
        elapsed: f32,
        collisions: Option<(&crate::location::LocationCollisions, EntityId)>,
    ) -> (Shot, bool) {
        let character_pos = Vec3::from_array(character.visual_position());
        let focus = character_pos + Vec3::Y * LOOK_HEIGHT;
        let old_tilt = self.tilt;
        let vertical_axis = -0.05 * controls.mouse_axis("ChrCamTurnV").unwrap_or_default();
        let in_eye_mode = self.eye_mode && !character.fighting;
        let gain = if in_eye_mode { 3.0 } else { 10.0 * elapsed };
        let damping = if in_eye_mode { 20.8 } else { 8.0 };
        self.tilt_velocity += gain * vertical_axis;
        self.tilt = (self.tilt + self.tilt_velocity * elapsed).clamp(-1.0, 0.75);
        self.tilt_velocity *= 1.0 - (damping * elapsed).min(1.0);
        self.tilt_velocity = self.tilt_velocity.clamp(-2.0, 2.0);
        let mut from_eyes = false;
        let shot = match self.mode {
            Mode::Follow => {
                if !character.fighting
                    && !character.in_dialog
                    && controls.activated("ChrCamCameraSwitch")
                {
                    self.eye_mode = !self.eye_mode;
                }
                if let Some(tilt) = self.locked_tilt {
                    self.eye_mode = false;
                    self.tilt = tilt;
                } else if controls.activated("ChrCamNormalize") {
                    self.tilt = if self.eye_mode { 0.0 } else { 0.2 };
                }
                from_eyes = self.eye_mode && !character.in_dialog && !character.fighting;
                if from_eyes {
                    let eye = Vec3::from_array(character.eyes());
                    Shot {
                        eye,
                        focus: eye + looking(character.pose.angle, -self.tilt),
                    }
                } else {
                    if self.was_eye_mode
                        || self
                            .current
                            .is_some_and(|last| character_pos.distance_squared(last.eye) >= 144.0)
                    {
                        self.follow.reset();
                    }
                    let special = controls.held("ChrCamSpecMode");
                    let yaw = if special {
                        self.follow.yaw
                            + (0.05 * controls.mouse_axis("ChrCamTurnH").unwrap_or_default())
                                .clamp(-1.0, 1.0)
                    } else {
                        character.pose.angle
                    };
                    let mut eye =
                        self.follow
                            .update(focus, yaw, self.tilt, self.radius, elapsed, collisions);
                    eye.y = eye.y.max(character_pos.y + 0.5 * LOOK_HEIGHT);
                    Shot { eye, focus }
                }
            }
            Mode::Point { eye, focus: forced } => {
                self.tilt = old_tilt;
                self.tilt_velocity = 0.0;
                Shot {
                    eye,
                    focus: forced.map_or(focus, |point| point + Vec3::Y * LOOK_HEIGHT),
                }
            }
            Mode::Free => {
                let horizontal_axis =
                    (0.005 * controls.mouse_axis("ChrTurnH").unwrap_or_default()).clamp(-1.0, 1.0);
                self.free_pan += horizontal_axis;
                self.free_tilt = (self.free_tilt - vertical_axis * 0.1).clamp(-PI * 0.4, PI * 0.4);
                let direction = looking(self.free_pan, self.free_tilt);
                let mut eye = self.current.map_or(focus, |old| old.eye);
                let movement = (i32::from(controls.raw_pressed(1))
                    - i32::from(controls.raw_pressed(2))) as f32;
                let boost = if controls.raw_pressed(17) { 10.0 } else { 1.0 }
                    * if controls.raw_pressed(16) { 4.0 } else { 1.0 };
                if !controls.raw_pressed(144) {
                    eye += direction * movement * boost * elapsed * 5.0;
                }
                Shot {
                    eye,
                    focus: eye + direction,
                }
            }
        };
        self.was_eye_mode = from_eyes;
        let shot = if let Some((previous, transition)) = &mut self.morph {
            let blended = previous.lerp(shot, *transition);
            *transition += elapsed;
            if *transition >= 1.0 {
                self.morph = None;
            }
            blended
        } else {
            shot
        };
        self.current = Some(shot);
        (shot, from_eyes)
    }

    fn change_mode(&mut self, mode: Mode, instant: bool) {
        self.morph = if instant {
            None
        } else {
            self.current.map(|current| (current, 0.0))
        };
        self.mode = mode;
    }
}

fn looking(yaw: f32, elevation: f32) -> Vec3 {
    let (sin, cos) = yaw.sin_cos();
    let (elevation_sin, elevation_cos) = elevation.sin_cos();
    Vec3::new(elevation_cos * sin, elevation_sin, elevation_cos * cos)
}

#[derive(Clone, Copy)]
struct Lens {
    fov: f32,
    roll: f32,
}

#[derive(Default)]
struct Shuttle(Option<ShuttleState>);

struct ShuttleState {
    duration: f32,
    elapsed: f32,
    fov: Oscillator,
    roll: Oscillator,
}

struct Oscillator {
    min: f32,
    max: f32,
    speed: f32,
    value: f32,
    rising: bool,
}

impl Oscillator {
    fn advance(&mut self, elapsed: f32) -> f32 {
        if self.rising {
            self.value += self.speed * elapsed;
            if self.value >= self.max {
                self.value = self.max;
                self.rising = false;
            }
        } else {
            self.value -= self.speed * elapsed;
            if self.value <= self.min {
                self.value = self.min;
                self.rising = true;
            }
        }
        self.value
    }
}

impl Shuttle {
    fn configure(&mut self, message: &mut Message, fov: f32) -> Result<bool> {
        let speed = message.float()?;
        let duration = message.float()?;
        let min = message.float()? * fov;
        let max = message.float()? * fov;
        let roll_speed = message.float()?;
        let roll_max = message.float()?;
        if ![speed, duration, min, max, roll_speed, roll_max]
            .into_iter()
            .all(f32::is_finite)
            || min <= 0.0
            || max >= PI
            || min > max
            || speed < 0.0
            || roll_speed < 0.0
            || roll_max < 0.0
        {
            return Ok(false);
        }
        let previous = self.0.as_ref();
        self.0 = Some(ShuttleState {
            duration,
            elapsed: 0.0,
            fov: Oscillator {
                min,
                max,
                speed: speed * fov,
                value: previous.map_or(fov, |state| state.fov.value),
                rising: previous.is_none_or(|state| state.fov.rising),
            },
            roll: Oscillator {
                min: -roll_max,
                max: roll_max,
                speed: roll_speed,
                value: previous.map_or(0.0, |state| state.roll.value),
                rising: previous.is_none_or(|state| state.roll.rising),
            },
        });
        Ok(true)
    }

    fn advance(&mut self, elapsed: f32, fov: f32) -> Lens {
        if let Some(state) = &mut self.0 {
            state.elapsed += elapsed;
            if state.duration <= 0.0 || state.elapsed < state.duration {
                return Lens {
                    fov: state.fov.advance(elapsed),
                    roll: state.roll.advance(elapsed),
                };
            }
        }
        self.0 = None;
        Lens { fov, roll: 0.0 }
    }
}

struct Actor {
    cameras: Cameras,
    camera: Rc<RefCell<Camera>>,
    models: Option<crate::model::Models>,
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        let Some(location) = context.manager.first_id("location") else {
            return Ok(false);
        };
        self.camera.borrow_mut().location = location;
        context.manager.add_to_layer(0, context.id, 0)?;
        self.cameras
            .0
            .borrow_mut()
            .insert(context.id.raw(), self.camera.clone());
        Ok(true)
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        self.cameras.0.borrow_mut().remove(&context.id.raw());
        if let Some(models) = &self.models {
            models.hide_for_camera(None);
        }
        Ok(())
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let mut camera = self.camera.borrow_mut();
        let success = match message.long()? {
            TARGET => {
                let target = message.entity()?;
                if !context.manager.is_valid(target) {
                    return Ok(0);
                }
                camera.target = target;
                true
            }
            FOLLOW => {
                if !matches!(camera.mode, Mode::Follow) {
                    camera.change_mode(Mode::Follow, false);
                }
                true
            }
            code @ (POINT | -4) => {
                let eye = vector(message)?;
                let instant = message.long()? != 0;
                let focus = if code == -4 {
                    Some(vector(message)?)
                } else {
                    None
                };
                if !eye.is_finite() || focus.is_some_and(|value| !value.is_finite()) {
                    return Ok(0);
                }
                camera.change_mode(Mode::Point { eye, focus }, instant);
                true
            }
            LOCK_TILT => {
                let tilt = message.float()?;
                if !tilt.is_finite() {
                    return Ok(0);
                }
                camera.locked_tilt = Some(tilt);
                true
            }
            FREE => {
                camera.change_mode(Mode::Free, true);
                true
            }
            SLEEP => {
                camera.sleeping = message.long()? != 0;
                true
            }
            RADIUS => {
                let radius = message.float()?;
                if !radius.is_finite() || radius < 0.1 {
                    return Ok(0);
                }
                camera.radius = radius;
                true
            }
            PERSPECTIVE => {
                let fov = message.float()?;
                if !(0.0 < fov && fov < PI) {
                    return Ok(0);
                }
                camera.fov = fov;
                true
            }
            -1 => {
                let fov = camera.fov;
                camera.shuttle.configure(message, fov)?
            }
            30511 => false, // The original LOOK message has no dispatch case.
            code => bail!("unported native location camera message {code}"),
        };
        Ok(u64::from(success))
    }
}

fn vector(message: &mut Message) -> Result<Vec3> {
    Ok(Vec3::new(
        message.float()?,
        message.float()?,
        message.float()?,
    ))
}

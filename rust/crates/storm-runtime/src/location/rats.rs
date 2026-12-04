//! LocRats and the patch-following motion used by LocLife.
use super::{LocationCollisions, LocationNavigation, walk};
use crate::{
    GameDirectory, NativeHost,
    character::Characters,
    character_animation::{Action, CharacterAnimation},
    model::Models,
    random::Random,
};
use anyhow::{Context, Result};
use glam::{Mat4, Vec3};
use std::{cell::RefCell, rc::Rc};
use storm_core::{Entity, EntityDestroy, EntityId, EntityInit, EntityMessage, Message, Stage};
use storm_formats::location_patch::LocationPatch;

const MAX_RATS: usize = 32;
const MODEL: &str = "Animals/rat";
const REALIZE: u8 = 1;

pub(super) fn register(
    host: &mut NativeHost,
    game: GameDirectory,
    navigation: &LocationNavigation,
    collisions: &LocationCollisions,
    characters: Characters,
) -> Result<()> {
    let models = host.models.clone();
    let random = host.random.clone();
    let navigation = navigation.clone();
    let collisions = collisions.clone();
    host.entities.register_class("LocRats", move || {
        // The original constructs all 32 LocRat slots before receiving a count.
        let idle = std::array::from_fn(|_| random.borrow_mut().range(1.0, 4.0));
        Ok(Box::new(Group {
            game: game.clone(),
            navigation: navigation.clone(),
            collisions: collisions.clone(),
            characters: characters.clone(),
            models: models.clone(),
            random: random.clone(),
            location: EntityId::INVALID,
            idle,
            clips: None,
            rats: Vec::new(),
        }))
    })?;
    Ok(())
}

struct Group {
    game: GameDirectory,
    navigation: LocationNavigation,
    collisions: LocationCollisions,
    characters: Characters,
    models: Option<Models>,
    random: Rc<RefCell<Random>>,
    location: EntityId,
    idle: [f32; MAX_RATS],
    clips: Option<Clips>,
    rats: Vec<Rat>,
}

impl Entity for Group {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        let Some(location) = context.manager.first_id("location") else {
            return Ok(false);
        };
        self.location = location;
        context.manager.add_to_layer(REALIZE, context.id, 100000)?;
        Ok(true)
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let count = message.long()?.clamp(1, MAX_RATS as i32) as usize;
        if !context.manager.is_valid(self.location) {
            return Ok(0);
        }
        let (Some(models), Some(patch)) = (&self.models, self.navigation.patch(self.location))
        else {
            return Ok(1);
        };
        let assets = (|| {
            let source = CharacterAnimation::load(&self.game, "rat")?;
            let clips = Clips::load(&source)?;
            let (_, asset) = models.load_animated_geometry(MODEL, "animals/", source.skinning())?;
            Ok::<_, anyhow::Error>((clips, asset))
        })();
        let (clips, asset) = match assets {
            Ok(assets) => assets,
            Err(error) => {
                // LocRats accepts the count even when an individual LocLife init fails.
                eprintln!("Location rats: {error:#}");
                return Ok(1);
            }
        };

        let ground = Ground {
            patch: &patch,
            collisions: &self.collisions,
            location: self.location,
        };
        let mut random = self.random.borrow_mut();
        let mut rats = Vec::with_capacity(count);
        let result = (|| {
            for &idle in &self.idle[..count] {
                let Some((_, position)) = ground.random_point(&mut random) else {
                    break;
                };
                let mut rat = Rat::new(position, idle, &clips);
                let Some((_, matrix)) = ground.place(&mut rat) else {
                    continue;
                };
                rat.yaw = random.scaled(628.0 / 100.0);
                let model = context.manager.create("MODELR", context.store, None)?;
                rat.model = model;
                rats.push(rat);
                models.set_asset(model, asset.clone(), None)?;
                models.set_matrix(model, matrix)?;
                models.set_character_frame(
                    model,
                    clips.actions[Clip::IdleStand as usize].frame_at(0.0, false),
                )?;
                context.manager.add_to_layer(REALIZE, model, 20)?;
            }
            Ok::<_, anyhow::Error>(())
        })();
        if let Err(error) = result {
            for rat in rats {
                context.manager.erase(rat.model);
            }
            return Err(error);
        }
        for rat in std::mem::replace(&mut self.rats, rats) {
            context.manager.erase(rat.model);
        }
        self.clips = Some(clips);
        Ok(1)
    }

    fn process_stage_checked(&mut self, stage: Stage, delta: u32) -> Result<()> {
        if stage != Stage::Realize {
            return Ok(());
        }
        let (Some(models), Some(clips), Some(patch)) = (
            &self.models,
            &self.clips,
            self.navigation.patch(self.location),
        ) else {
            return Ok(());
        };
        let ground = Ground {
            patch: &patch,
            collisions: &self.collisions,
            location: self.location,
        };
        let player = self
            .characters
            .player_position(self.location)
            .map(Vec3::from_array);
        let seconds = delta as f32 * 0.001;
        let mut random = self.random.borrow_mut();
        for rat in &mut self.rats {
            if let Some(matrix) = rat.update(&ground, clips, player, seconds, &mut random) {
                models.set_matrix(rat.model, matrix)?;
            }
            let action = clips.actions[rat.action as usize];
            models.set_character_frame(rat.model, action.frame_at(rat.progress, false))?;
        }
        Ok(())
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        for rat in self.rats.drain(..) {
            context.manager.erase(rat.model);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Clip {
    IdleStand,
    Idle,
    Eat,
    Run,
    PanicRun,
}

struct Clips {
    actions: [Action; 5],
    fps: f32,
}

impl Clips {
    fn load(source: &CharacterAnimation) -> Result<Self> {
        let action = |name| {
            source
                .action_with_loop_default(name, true)
                .with_context(|| format!("missing rat animation action {name}"))
        };
        Ok(Self {
            actions: [
                action("idle_stand")?,
                action("idle")?,
                action("eat")?,
                action("run")?,
                action("panic_run")?,
            ],
            fps: source.skeleton.fps,
        })
    }
}

struct Ground<'a> {
    patch: &'a LocationPatch,
    collisions: &'a LocationCollisions,
    location: EntityId,
}

impl Ground<'_> {
    fn random_point(&self, random: &mut Random) -> Option<(usize, Vec3)> {
        let count = self.patch.triangles.len();
        if count == 0 {
            return None;
        }
        let node = random.next() as usize % count;
        let [a, b, c] = self.patch.triangles[node]
            .vertices
            .map(|index| Vec3::from_array(self.patch.vertices[usize::from(index)]));
        Some((node, (a + b + c) * (1.0 / 3.0)))
    }

    fn place(&self, rat: &mut Rat) -> Option<(usize, [f32; 16])> {
        let (node, center) = self.patch.find_node(rat.position.to_array())?;
        let (sin, cos) = rat.yaw.sin_cos();
        let forward = Vec3::new(sin, 0.0, cos);
        let floor = |offset: f32| {
            self.patch
                .find_node((rat.position + forward * offset).to_array())
                .map_or(center, |(_, height)| height)
        };
        let front = floor(0.1);
        let back = floor(-0.1);
        let position = &mut rat.position;
        position.y = center.max(front).max(back);
        if let Some(hit) = self.collisions.trace(
            self.location,
            (*position + Vec3::Y * 0.2).to_array(),
            (*position - Vec3::Y * 0.2).to_array(),
        ) {
            position.y += 0.2 - 0.4 * hit;
        }
        position.y += 0.05;
        let direction = (0.2 * forward + Vec3::Y * (front - back)).normalize();
        let right = Vec3::Y.cross(direction).normalize();
        let up = direction.cross(right);
        let matrix = Mat4::from_cols(
            right.extend(0.0),
            up.extend(0.0),
            direction.extend(0.0),
            position.extend(1.0),
        );
        Some((node, matrix.to_cols_array()))
    }
}

#[derive(Clone, Copy)]
struct Movement {
    node: usize,
    target: Vec3,
    remaining: f32,
    panic: bool,
}

struct Rat {
    model: EntityId,
    position: Vec3,
    yaw: f32,
    movement: Option<Movement>,
    speed: f32,
    idle: f32,
    action: Clip,
    progress: f32,
    playback_speed: f32,
    playing: bool,
}

impl Rat {
    fn new(position: Vec3, idle: f32, clips: &Clips) -> Self {
        Self {
            model: EntityId::INVALID,
            position,
            yaw: 0.0,
            movement: None,
            speed: 1.2,
            idle,
            action: Clip::IdleStand,
            progress: 0.0,
            playback_speed: clips.actions[Clip::IdleStand as usize].speed,
            playing: true,
        }
    }

    fn play(&mut self, clip: Clip, speed: Option<f32>, clips: &Clips) {
        if self.action != clip {
            self.action = clip;
            self.progress = 0.0;
            self.playback_speed = clips.actions[clip as usize].speed;
        }
        if let Some(speed) = speed {
            self.playback_speed = speed;
        }
        self.playing = true;
    }

    fn update(
        &mut self,
        ground: &Ground<'_>,
        clips: &Clips,
        player: Option<Vec3>,
        seconds: f32,
        random: &mut Random,
    ) -> Option<[f32; 16]> {
        if self.playing {
            let action = clips.actions[self.action as usize];
            let span = (action.clip.last - action.clip.first) as f32;
            self.progress += seconds * clips.fps * self.playback_speed;
            if span > 0.0 && self.progress >= span {
                self.progress = if action.repeat {
                    self.progress % span
                } else {
                    span
                };
                if self.movement.is_none() {
                    self.idle = random.range(1.0, 3.0);
                    self.playing = false;
                } else {
                    self.playing = action.repeat;
                }
            }
        }
        let near = |point: Vec3, radius: f32| {
            player.is_some_and(|p| {
                (p.x - point.x).powi(2) + (p.z - point.z).powi(2) < radius * radius
            })
        };
        let Some(mut movement) = self.movement else {
            if near(self.position, 1.0) {
                self.start_move(ground, clips, true, random);
            } else if self.idle > 0.0 {
                self.idle -= seconds;
                if self.idle <= 0.0 {
                    let choice = random.unit();
                    if choice < 0.7 {
                        let clip = if choice < 0.4 {
                            Clip::Idle
                        } else if choice < 0.6 {
                            Clip::Eat
                        } else {
                            Clip::IdleStand
                        };
                        self.play(clip, Some(self.speed), clips);
                    } else {
                        self.start_move(ground, clips, false, random);
                    }
                }
            } else {
                self.idle = random.range(1.0, 3.0);
            }
            return None;
        };
        let (node, matrix) = match ground.place(self) {
            Some(placed) => placed,
            None => {
                let (_, position) = ground.random_point(random)?;
                self.position = position;
                let placed = ground.place(self)?;
                self.yaw = random.scaled(628.0 / 100.0);
                placed
            }
        };
        let waypoint = (node != movement.node)
            .then(|| {
                walk::next_waypoint(
                    ground.patch,
                    node,
                    self.position,
                    movement.node,
                    movement.target,
                )
            })
            .flatten();
        let Some(direction) = waypoint
            .map(|target| (target - self.position).with_y(0.0))
            .and_then(Vec3::try_normalize)
        else {
            self.stop_move(random);
            return Some(matrix);
        };
        self.yaw = direction.x.atan2(direction.z);
        self.position += direction * (seconds * 1.6 * self.speed);
        movement.remaining -= seconds;
        if movement.remaining <= 0.0 {
            self.stop_move(random);
            return Some(matrix);
        }
        if movement.panic && !near(self.position, 4.0) {
            movement.panic = false;
            self.speed = 1.0;
            self.play(Clip::Run, None, clips);
        } else if !movement.panic && near(self.position, 2.0) {
            movement.panic = true;
            movement.remaining += random.range(2.0, 5.0);
            self.speed = 2.2;
            self.play(Clip::PanicRun, None, clips);
        }
        self.movement = Some(movement);
        Some(matrix)
    }

    fn start_move(&mut self, ground: &Ground<'_>, clips: &Clips, panic: bool, random: &mut Random) {
        if let Some((node, target)) = ground.random_point(random) {
            self.movement = Some(Movement {
                node,
                target,
                panic,
                remaining: random.range(3.0, 13.0),
            });
            self.play(
                if panic { Clip::PanicRun } else { Clip::Run },
                Some(self.speed),
                clips,
            );
            self.speed = if panic { 2.2 } else { 1.0 };
        }
    }

    fn stop_move(&mut self, random: &mut Random) {
        self.movement = None;
        self.idle = random.range(0.5, 1.5);
        self.speed = 1.0;
        self.playing = false;
    }
}

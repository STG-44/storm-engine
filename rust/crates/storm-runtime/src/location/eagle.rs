//! LocEagle's animated flight around the walk patch center.
use super::LocationNavigation;
use crate::{
    GameDirectory, NativeHost,
    character_animation::{Action, CharacterAnimation},
    model::Models,
    random::Random,
};
use anyhow::{Context, Result};
use glam::{Mat4, Vec3};
use std::{cell::RefCell, rc::Rc};
use storm_core::{Entity, EntityDestroy, EntityId, EntityInit, Stage};

pub(super) fn register(
    host: &mut NativeHost,
    game: GameDirectory,
    navigation: &LocationNavigation,
) -> Result<()> {
    let models = host.models.clone();
    let random = host.random.clone();
    let navigation = navigation.clone();
    host.entities.register_class("LocEagle", move || {
        let angle = random.borrow_mut().scaled(6.5);
        Ok(Box::new(Eagle {
            game: game.clone(),
            models: models.clone(),
            navigation: navigation.clone(),
            random: random.clone(),
            center: Vec3::ZERO,
            orbit: Orbit {
                angle,
                height: 0.0,
                height_delta: 0.0,
                time: 1.0,
                rate: 1.0,
                turn_rate: 1.0,
                turn_timer: 0.0,
            },
            flight: None,
        }))
    })?;
    Ok(())
}

struct Eagle {
    game: GameDirectory,
    models: Option<Models>,
    navigation: LocationNavigation,
    random: Rc<RefCell<Random>>,
    center: Vec3,
    orbit: Orbit,
    flight: Option<Flight>,
}

struct Flight {
    model: EntityId,
    action: Action,
    fps: f32,
    seconds: f32,
}

impl Entity for Eagle {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        let (Some(location), Some(models)) = (context.manager.first_id("location"), &self.models)
        else {
            return Ok(false);
        };
        let assets = (|| {
            let animation = CharacterAnimation::load(&self.game, "eagle")?;
            let action = animation
                .action_with_loop_default("flight", true)
                .context("missing eagle flight action")?;
            let (_, asset) =
                models.load_animated_geometry("Animals/eagle", "animals/", animation.skinning())?;
            Ok::<_, anyhow::Error>((action, animation.skeleton.fps, asset))
        })();
        let (action, fps, asset) = match assets {
            Ok(assets) => assets,
            Err(error) => {
                eprintln!("Location eagle: {error:#}");
                return Ok(false);
            }
        };
        self.center = self
            .navigation
            .patch(location)
            .map_or(Vec3::ZERO, |patch| Vec3::from_array(patch.vertex_center()))
            + Vec3::Y * 30.0;
        let model = context.manager.create("MODELR", context.store, None)?;
        self.flight = Some(Flight {
            model,
            action,
            fps,
            seconds: 0.0,
        });
        models.set_asset(model, asset, None)?;
        models.set_character_frame(model, action.frame(0.0, fps, false))?;
        context.manager.add_to_layer(1, model, 20)?;
        context.manager.add_to_layer(0, context.id, 10)?;
        Ok(true)
    }

    fn process_stage_checked(&mut self, stage: Stage, delta: u32) -> Result<()> {
        if stage == Stage::Execute
            && let (Some(flight), Some(models)) = (&mut self.flight, &self.models)
        {
            let seconds = delta as f32 * 0.001;
            self.orbit.advance(seconds, &mut self.random.borrow_mut());
            let (sin, cos) = self.orbit.angle.sin_cos();
            let mut pose = Mat4::from_rotation_y(self.orbit.angle + 157.0 / 100.0);
            pose.w_axis =
                (self.center + Vec3::new(20.0 * sin, self.orbit.height, 20.0 * cos)).extend(1.0);
            models.set_matrix(flight.model, pose.to_cols_array())?;
            flight.seconds += seconds;
            models.set_character_frame(
                flight.model,
                flight.action.frame(flight.seconds, flight.fps, false),
            )?;
        }
        Ok(())
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        if let Some(flight) = self.flight.take() {
            context.manager.erase(flight.model);
        }
        Ok(())
    }
}

struct Orbit {
    angle: f32,
    height: f32,
    height_delta: f32,
    time: f32,
    rate: f32,
    turn_rate: f32,
    turn_timer: f32,
}

impl Orbit {
    fn advance(&mut self, seconds: f32, random: &mut Random) {
        self.time += self.rate * seconds;
        if self.time >= 1.0 {
            self.height_delta = (random.next() & 15) as f32 * (2.0 / 15.0) - 1.0 - self.height;
            self.time = 0.0;
            self.rate = random.range(2.0, 22.0).recip();
            // The original chooses a radial delta but never applies it.
            let _radial_draw = random.next();
        }
        self.turn_timer -= seconds;
        if self.turn_timer <= 0.0 {
            if random.next() & 3 != 0 {
                self.turn_timer = random.range(10.0, 20.0);
                self.turn_rate = 1.0;
            } else {
                self.turn_timer = random.range(1.0, 3.0);
                self.turn_rate = 0.4;
                self.time = 0.0;
                self.rate = random.range(1.0, 2.0).recip();
                self.height_delta = -1.0 - self.height;
            }
        }
        self.angle += seconds * self.turn_rate * 0.1;
        self.height += self.height_delta * self.rate * seconds;
    }
}

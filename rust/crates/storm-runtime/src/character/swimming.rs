//! PTC keeps the character's physical position while SEA supplies the swimming height.
use super::{HEIGHT, Pose};
use crate::sea::Surface;
use anyhow::Result;
use glam::Vec3;

const WADE_DEPTH: f32 = 0.2;
const WAVE_DRIFT_DEPTH: f32 = 0.6 * HEIGHT;
const SWIM_DEPTH: f32 = 0.8 * HEIGHT;
const SWIM_HYSTERESIS: f32 = 0.03;
const SWIM_TRANSITION_SECONDS: f32 = 0.8;
const RING_INTERVAL_SECONDS: f32 = 0.15;

#[derive(Clone, Copy, Default)]
pub(super) struct WaterState {
    swim_height: Option<f32>,
    run_disabled: bool,
    transition: f32,
    steps: f32,
}

#[derive(Default)]
pub(super) struct WaterAdvance {
    pub(super) drift: Vec3,
    pub(super) ring: Option<RingPace>,
}

pub(super) struct RingPace {
    pub(super) run_allowed: bool,
    pub(super) swimming: bool,
}

impl WaterState {
    pub fn is_swimming(self) -> bool {
        self.swim_height.is_some()
    }

    pub fn can_run(self) -> bool {
        !self.run_disabled
    }

    pub fn float_pose(self, mut pose: Pose) -> Pose {
        if let Some(height) = self.swim_height {
            pose.position[1] = height;
        }
        pose
    }

    pub fn enter_from_jump(&mut self, height: f32) {
        self.swim_height = Some(height);
    }

    pub fn clear(&mut self) {
        *self = Self {
            steps: self.steps,
            ..Self::default()
        };
    }

    pub fn advance(
        &mut self,
        at: Vec3,
        seconds: f32,
        sea: Option<&Surface>,
    ) -> Result<WaterAdvance> {
        let Some(sea) = sea else {
            self.clear();
            return Ok(WaterAdvance::default());
        };
        if seconds == 0.0 {
            return Ok(WaterAdvance::default());
        }
        if self.transition > 0.0 {
            self.transition -= seconds;
            return Ok(WaterAdvance::default());
        }

        let wave = sea.sample(at.x, at.z)?;
        let depth = wave.height - at.y;
        let was_swimming = self.is_swimming();
        self.run_disabled = depth > WADE_DEPTH;
        let mut advance = WaterAdvance::default();
        if depth > 0.0 {
            self.steps += seconds;
            if self.steps > RING_INTERVAL_SECONDS {
                self.steps = 0.0;
                advance.ring = Some(RingPace {
                    run_allowed: self.can_run(),
                    swimming: was_swimming,
                });
            }
        }
        let threshold = SWIM_DEPTH
            + if was_swimming {
                -SWIM_HYSTERESIS
            } else {
                SWIM_HYSTERESIS
            };
        self.swim_height = (depth > threshold).then_some(wave.height - SWIM_DEPTH);
        if self.is_swimming() != was_swimming {
            self.transition = SWIM_TRANSITION_SECONDS;
        }
        if depth <= WAVE_DRIFT_DEPTH {
            return Ok(advance);
        }
        let level = self.swim_height.unwrap_or(wave.height);
        let factor = (5.0 * (level - at.y - WAVE_DRIFT_DEPTH) * seconds).min(2.0);
        let [nx, _, nz] = wave.normal;
        advance.drift = Vec3::new(nx, 0.0, nz) * factor;
        Ok(advance)
    }
}

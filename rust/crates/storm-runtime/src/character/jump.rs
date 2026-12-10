//! Player jump tracks from the authored jump model and PTC landing surface.
use super::Pose;
use crate::{
    location::{TraceMesh, walk},
    sea::Surface,
};
use anyhow::Result;
use glam::Vec3;
use storm_formats::location_patch::LocationPatch;

const MAX_POINTS: usize = 50;
const TIMESTEP: f32 = 5.0 / MAX_POINTS as f32;
const SPEED: f32 = 3.3;
const WATER_LANDING_DEPTH: f32 = 0.8;

pub(super) fn landing_action([x, y, z]: [f32; 3], sea: Option<&Surface>) -> Result<&'static str> {
    if let Some(sea) = sea
        && sea.sample(x, z)?.height - y > WATER_LANDING_DEPTH
    {
        Ok("fall_water")
    } else {
        Ok("fall_land")
    }
}

pub(super) struct Jump {
    points: Vec<Vec3>,
    landing: Vec3,
    duration: f32,
    elapsed: f32,
    pub entered_water: bool,
}

impl Jump {
    pub fn build(
        pose: Pose,
        patch: &LocationPatch,
        jump_patch: &TraceMesh,
        obstacle: impl Fn(Vec3, Vec3) -> bool,
    ) -> Option<Self> {
        let mut position = Vec3::from_array(pose.position);
        let top = position + Vec3::Y;
        let ground = walk::trace_segment(patch, top, position - Vec3::Y)?;
        position.y = top.y - 2.0 * (ground - 0.1);

        let (sin, cos) = pose.angle.sin_cos();
        let mut velocity = SPEED * Vec3::new(sin, 1.0, cos);
        let mut points = Vec::with_capacity(MAX_POINTS);
        for i in 0..MAX_POINTS {
            points.push(position);
            let delta = velocity * TIMESTEP;
            velocity.y -= 9.8 * TIMESTEP;
            let start = position - delta * 0.001;
            let end = position + delta * 1.001;
            if let Some(hit) = walk::trace_segment(patch, start, end).filter(|hit| *hit < 1.0) {
                let landing = start + (end - start) * hit + 0.01 * Vec3::Y;
                let above = landing + 10.0 * Vec3::Y;
                let below = landing - 20.0 * Vec3::Y;
                if let Some(hit) = jump_patch.trace(above, below).filter(|hit| *hit < 1.0) {
                    let offset = above + (below - above) * hit - landing;
                    if offset.length() > 0.1 {
                        let correction = offset / points.len() as f32;
                        for point in points.iter_mut().skip(1) {
                            *point += correction;
                        }
                    }
                }
                return Some(Self {
                    points,
                    landing,
                    duration: (i as f32 + hit) * TIMESTEP,
                    elapsed: 0.0,
                    entered_water: false,
                });
            }
            if obstacle(start, end) {
                return None;
            }
            position += delta;
        }
        None
    }

    pub fn advance(&mut self, seconds: f32) -> (Vec3, bool) {
        self.elapsed += seconds;
        if self.elapsed >= self.duration {
            return (self.landing, true);
        }
        let key = self.elapsed / TIMESTEP;
        let last = self.points.len() - 1;
        let start = (key as usize).min(last);
        let next = (start + 1).min(last);
        let blend = (key - start as f32).clamp(0.0, (next - start) as f32);
        (self.points[start].lerp(self.points[next], blend), false)
    }
}

//! Original two-bone GM skinning and AN walk clips over original deck links.
use super::ModelVertex;
use anyhow::{Result, ensure};
use glam::{Mat3, Mat4, Quat, Vec3};
use std::sync::Arc;
use storm_formats::{
    animation::{Animation, Clip},
    geometry::Vertex,
    waypoints::DeckGraph,
};

#[derive(Debug)]
pub struct Skeleton {
    pub animation: Arc<Animation>,
    pub walk: Clip,
    inverse_bind: Vec<Mat4>,
    native_rotations: Option<Vec<[f32; 4]>>,
}
impl Skeleton {
    pub fn new(animation: impl Into<Arc<Animation>>, walk: Clip) -> Self {
        let animation = animation.into();
        // Zero keys are used in original assets such as Rat.an. The native
        // unnormalized blend is required for these tracks.
        let native_rotations = animation.rotations.contains(&[0.0; 4]).then(|| {
            animation
                .rotations
                .iter()
                .map(|key| key.map(quantize_rotation))
                .collect::<Vec<_>>()
        });
        let mut bind = vec![Mat4::IDENTITY; animation.parents.len()];
        for &i in &animation.order {
            let first = i * animation.frames;
            let position = Vec3::from_array(animation.bind_positions[i]);
            let local = if let Some(keys) = &native_rotations {
                raw_rotation(keys[first], position)
            } else {
                Mat4::from_rotation_translation(
                    Quat::from_array(animation.rotations[first]).normalize(),
                    position,
                )
            };
            bind[i] = animation.parents[i].map_or(local, |p| bind[p] * local);
        }
        let inverse_bind = if native_rotations.is_some() {
            bind.into_iter()
                .map(|matrix| {
                    let rotation = Mat3::from_mat4(matrix).transpose();
                    Mat4::from_mat3_translation(rotation, -(rotation * matrix.w_axis.truncate()))
                })
                .collect()
        } else {
            bind.into_iter().map(|matrix| matrix.inverse()).collect()
        };
        Self {
            animation,
            walk,
            inverse_bind,
            native_rotations,
        }
    }
    fn palette(&self, seconds: f32) -> Vec<Mat4> {
        let a = &self.animation;
        let span = (self.walk.last - self.walk.first) as f32;
        let frame = self.walk.first as f32
            + if span > 0.0 {
                seconds.rem_euclid(span / a.fps) * a.fps
            } else {
                0.0
            };
        self.frame_palette(frame)
    }

    fn frame_palette(&self, frame: f32) -> Vec<Mat4> {
        let a = &self.animation;
        let frame = frame.min((a.frames - 1) as f32);
        let first = frame.floor() as usize;
        let next = (first + 1).min(a.frames - 1);
        let k = frame.fract();
        let mut result = vec![Mat4::IDENTITY; a.parents.len()];
        for &i in &a.order {
            let offset = i * a.frames;
            let position = if i == 0 {
                Vec3::from_array(a.root_positions[first])
                    .lerp(Vec3::from_array(a.root_positions[next]), k)
            } else {
                Vec3::from_array(a.bind_positions[i])
            };
            let local = if let Some(keys) = &self.native_rotations {
                raw_rotation(
                    blend_rotation(keys[offset + first], keys[offset + next], k),
                    position,
                )
            } else {
                let q = |f| Quat::from_array(a.rotations[offset + f]).normalize();
                Mat4::from_rotation_translation(q(first).slerp(q(next), k), position)
            };
            result[i] = a.parents[i].map_or(local, |p| result[p] * local);
        }
        for (i, matrix) in result.iter_mut().enumerate() {
            *matrix *= self.inverse_bind[i];
        }
        result
    }

    pub fn attachment_matrices<const N: usize>(
        &self,
        frame: f32,
        model: [f32; 16],
        sockets: [Option<([f32; 16], usize)>; N],
    ) -> [Option<[f32; 16]>; N] {
        let palette = self.frame_palette(frame);
        let world = Mat4::from_cols_array(&model);
        let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        sockets.map(|entry| {
            let (mut matrix, bone) = entry?;
            let bone = palette.get(bone)?;
            [matrix[3], matrix[7], matrix[11], matrix[15]] = [0.0, 0.0, 0.0, 1.0];
            // Keep the character's mirrored X position and the item's handedness.
            Some((world * mirror * bone * Mat4::from_cols_array(&matrix) * mirror).to_cols_array())
        })
    }
}

fn quantize_rotation(value: f32) -> f32 {
    let angle = f64::from(value.clamp(-1.0, 1.0)).asin() / std::f64::consts::FRAC_PI_2;
    let compressed = (angle as f32 * 32767.0).trunc();
    (compressed * (1.0 / 32767.0) * std::f32::consts::FRAC_PI_2).sin()
}

fn blend_rotation(first: [f32; 4], next: [f32; 4], weight: f32) -> [f32; 4] {
    let dot = first.iter().zip(next).map(|(a, b)| a * b).sum::<f32>();
    let cosine = f64::from(dot.abs().min(1.0));
    let weight = f64::from(weight);
    let (a, b) = if 1.0 - cosine > 0.1 {
        let angle = cosine.acos();
        let scale = angle.sin().recip();
        (
            (angle * (1.0 - weight)).sin() * scale,
            (angle * weight).sin() * scale,
        )
    } else {
        (1.0 - weight, weight)
    };
    let a = if dot < 0.0 { -a } else { a };
    std::array::from_fn(|i| (f64::from(first[i]) * a + f64::from(next[i]) * b) as f32)
}

fn raw_rotation([x, y, z, w]: [f32; 4], position: Vec3) -> Mat4 {
    // Quaternion::GetMatrix operates on raw components without normalizing.
    let (xx, xy, xz) = (x * x * 2.0, x * y * 2.0, x * z * 2.0);
    let (yy, yz, zz) = (y * y * 2.0, y * z * 2.0, z * z * 2.0);
    let (wx, wy, wz) = (w * x * 2.0, w * y * 2.0, w * z * 2.0);
    Mat4::from_cols(
        Vec3::new(1.0 - (yy + zz), xy + wz, xz - wy).extend(0.0),
        Vec3::new(xy - wz, 1.0 - (xx + zz), yz + wx).extend(0.0),
        Vec3::new(xz + wy, yz - wx, 1.0 - (xx + yy)).extend(0.0),
        position.extend(1.0),
    )
}

#[cfg(test)]
#[test]
fn zero_ani_keys_use_the_native_raw_quaternion_transform() {
    let skeleton = Skeleton::new(
        Animation {
            frames: 2,
            fps: 15.0,
            parents: vec![None],
            bind_positions: vec![[0.0; 3]],
            root_positions: vec![[0.0; 3]; 2],
            rotations: vec![[0.0; 4], [0.0, 0.0, 1.0, 0.0]],
            order: vec![0],
        },
        Clip { first: 0, last: 1 },
    );
    let x = |frame| skeleton.frame_palette(frame)[0].transform_vector3(Vec3::X);
    assert_eq!(x(0.0), Vec3::X);
    assert!(x(0.5).length() < 1e-6);
    assert!((x(1.0) + Vec3::X).length() < 1e-6);
}

/// Authored two-bone character vertices in GM space, without a crew patrol.
#[derive(Clone, Debug)]
pub struct CharacterSkin {
    skeleton: Arc<Skeleton>,
    vertices: Arc<[Vertex]>,
    placement: Mat4,
}

impl CharacterSkin {
    pub(super) fn new(
        skeleton: Arc<Skeleton>,
        vertices: &[Vertex],
        placement: Mat4,
    ) -> Result<Self> {
        let count = skeleton.animation.parents.len();
        ensure!(
            vertices
                .iter()
                .all(|v| v.skin.as_ref().is_some_and(|skin| {
                    skin.bones.iter().all(|&bone| usize::from(bone) < count)
                })),
            "character GM bone is outside its AN skeleton"
        );
        Ok(Self {
            skeleton,
            vertices: vertices.into(),
            // MODELR's animated vertex conversion flips X before view-space Z reflection.
            placement: placement * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0)),
        })
    }

    pub(super) fn len(&self) -> usize {
        self.vertices.len()
    }

    pub fn deform(&self, out: &mut [ModelVertex], frame: f32) -> Result<()> {
        ensure!(
            out.len() == self.vertices.len() && frame.is_finite() && frame >= 0.0,
            "invalid character skin frame"
        );
        let palette = self.skeleton.frame_palette(frame);
        let normal_matrix = self.placement.inverse().transpose();
        for (from, to) in self.vertices.iter().zip(out) {
            let skin = from.skin.as_ref().expect("checked character skin");
            let [a, b] = skin.bones.map(|bone| palette[usize::from(bone)]);
            let position = Vec3::from_array(from.position);
            let normal = Vec3::from_array(from.normal);
            let weight = skin.weight;
            let point = a
                .transform_point3(position)
                .lerp(b.transform_point3(position), 1.0 - weight);
            let normal = a
                .transform_vector3(normal)
                .lerp(b.transform_vector3(normal), 1.0 - weight);
            to.position = self.placement.transform_point3(point).to_array();
            to.normal = normal_matrix
                .transform_vector3(normal)
                .normalize_or_zero()
                .to_array();
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct Patrol {
    pub points: Vec<Vec3>,
    lengths: Vec<f32>,
    pub length: f32,
}
impl Patrol {
    pub fn from_graph(graph: &DeckGraph, id: usize) -> Result<Self> {
        let starts = graph
            .points
            .iter()
            .enumerate()
            .filter(|(_, p)| p.kind == 0)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        ensure!(
            !starts.is_empty(),
            "crew graph has no normal starting point"
        );
        let start = starts[(id * 7) % starts.len()];
        let mut adjacency = vec![Vec::new(); graph.points.len()];
        for &[a, b] in &graph.links {
            if [a, b]
                .into_iter()
                .any(|i| (5..=9).contains(&graph.points[i].kind))
            {
                continue;
            }
            adjacency[a].push(b);
            adjacency[b].push(a);
        }
        for a in &mut adjacency {
            if !a.is_empty() {
                let n = a.len();
                a.rotate_left(id % n);
            }
        }
        fn visit(i: usize, adj: &[Vec<usize>], seen: &mut [bool], out: &mut Vec<usize>) {
            seen[i] = true;
            out.push(i);
            for &next in &adj[i] {
                if !seen[next] {
                    visit(next, adj, seen, out);
                    out.push(i);
                }
            }
        }
        let mut path = Vec::new();
        visit(
            start,
            &adjacency,
            &mut vec![false; graph.points.len()],
            &mut path,
        );
        let points = path
            .into_iter()
            .map(|i| Vec3::from_array(graph.points[i].position))
            .collect::<Vec<_>>();
        let lengths = points
            .windows(2)
            .map(|p| p[0].distance(p[1]))
            .collect::<Vec<_>>();
        let length = lengths.iter().sum();
        Ok(Self {
            points,
            lengths,
            length,
        })
    }
    pub fn sample(&self, seconds: f32) -> (Vec3, Vec3) {
        if self.length < 0.001 {
            return (self.points[0], Vec3::Z);
        }
        let mut distance = seconds.rem_euclid(self.length / 1.3) * 1.3;
        for (i, &length) in self.lengths.iter().enumerate() {
            if length > 0.0001 && distance <= length {
                return (
                    self.points[i].lerp(self.points[i + 1], distance / length),
                    (self.points[i + 1] - self.points[i]).normalize(),
                );
            }
            distance -= length;
        }
        (self.points[0], Vec3::Z)
    }
}

#[derive(Clone, Debug)]
pub struct CrewPatch {
    pub skeleton: Arc<Skeleton>,
    pub source: Arc<Vec<Vertex>>,
    pub route: Arc<Patrol>,
    pub phase: f32,
}
impl CrewPatch {
    pub fn deform(&self, out: &mut [ModelVertex], seconds: f32) -> Result<()> {
        ensure!(
            seconds.is_finite() && out.len() == self.source.len(),
            "invalid crew frame"
        );
        let palette = self.skeleton.palette(seconds + self.phase);
        let (position, direction) = self.route.sample(seconds + self.phase);
        let placement = Mat4::from_scale(Vec3::new(1.0, 1.0, -1.0))
            * Mat4::from_translation(position)
            * Mat4::from_rotation_y(direction.x.atan2(direction.z))
            * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        for (source, dest) in self.source.iter().zip(out) {
            let skin = source
                .skin
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("crew vertex has no skin weights"))?;
            let [a, b] = skin.bones.map(|b| {
                palette
                    .get(b as usize)
                    .copied()
                    .ok_or_else(|| anyhow::anyhow!("crew bone is outside skeleton"))
            });
            let (a, b) = (a?, b?);
            let w = skin.weight;
            let position = Vec3::from_array(source.position);
            let normal = Vec3::from_array(source.normal);
            *dest = ModelVertex {
                uv1: [0.0; 2],
                position: placement
                    .transform_point3(
                        a.transform_point3(position) * w + b.transform_point3(position) * (1.0 - w),
                    )
                    .to_array(),
                normal: placement
                    .transform_vector3(
                        a.transform_vector3(normal) * w + b.transform_vector3(normal) * (1.0 - w),
                    )
                    .normalize_or_zero()
                    .to_array(),
                uv: source.uv,
                color: [1.0; 4],
            };
        }
        Ok(())
    }
}

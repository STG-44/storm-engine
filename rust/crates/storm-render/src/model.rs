//! Native model preview: original mesh hierarchy/textures, preview cloth and water.
mod assets;
mod astronomy;
pub use astronomy::{AstronomyRenderer, CelestialDraw, CelestialSprite};
mod crew;
mod effects;
mod location_sprites;
pub use location_sprites::{
    LocationSprite, LocationSpriteDraw, LocationSpriteFog, LocationSpriteMaterial,
    LocationSpriteRenderer,
};
mod managed_particles;
mod native_sea;
mod ocean;
pub use ocean::OceanRenderer;
mod coast_foam;
pub use coast_foam::{
    CoastFoamDraw, CoastFoamRenderer, SurfaceOverlayVertex, WaterRingRenderer, WaterRingsDraw,
};
mod rain;
pub use rain::{RainBlock, RainDraw, RainRenderer};
mod sky;
pub use sky::{SkyDraw, SkyFaces, SkyRenderer, sky_fog_positions};
mod sun_glow;
pub use sun_glow::{
    Flare, FlareDraw, LightningDraw, OverflowDraw, SunDraw, SunRenderer, SunSprite,
};
mod particle_replay;
mod particle_world;
pub use particle_world::WorldEmitter;
mod particle_manager;
pub use particle_manager::{ParticleDefinition, ParticleLibrary, ParticleManager};
mod particle_style;
pub use particle_replay::{BirthStats, MotionStats, ParticleStream};
pub use particle_style::{MAX_PARTICLE_LIFETIME, MotionProfile, ParticleStyle};
pub use storm_formats::particles::profile_key as particle_profile_key;
pub mod rig_buffers;
mod rigging;
mod sail_damage;
mod sails;
pub use sail_damage::{SailDamageMaterial, SailDamageSettings, SailImpact, original_sail_speed};
mod ship;
pub use crew::{CharacterSkin, CrewPatch, Patrol, Skeleton};
pub use effects::{DynamicMesh, ParticlePatch};
pub use rigging::{
    FlagOrigin, FlagPatch, LocatorEnd, LocatorRope, NativeShroud, RigMesh, RiggingConfig,
    RiggingStats,
};
pub use ship::ParticleProjectInfo;
pub use ship::{
    FireEmission, FirePoint, MAX_PARTICLE_INSTANCES, MAX_PARTICLE_VERTICES, NativeRigFrame,
    ShipAsset, ShipNode, ShipState, mast_falls_with, part_number,
};
#[cfg(test)]
mod presentation_tests;
#[cfg(test)]
mod tests;
use crate::Gpu;
use anyhow::{Context, Result, ensure};
pub use assets::{
    LayeredLighting, LoadOptions, LocationLighting, Mesh, ModelAsset, read_asset_bytes,
};
use glam::{Mat4, Vec3};
pub use sails::{SailOrigin, SailPatch, SailShape, SailWind};
use storm_formats::texture::{CubeTexture, Mip};
use wgpu::util::DeviceExt;

pub const MODEL_SHADER: &str = include_str!("model.wgsl");
pub const MAX_CONFIGURED_SCENES: usize = 112;
pub const MAX_MODEL_INSTANCES: usize = 400;
pub const MAX_GRASS_INSTANCES: usize = 65_536;

/// One static model placement and its texture-atlas rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelInstance {
    pub matrix: [f32; 16],
    /// UV scale in X/Y followed by the X/Y offsets.
    pub uv: [f32; 4],
    pub tint: [f32; 4],
}

impl From<[f32; 16]> for ModelInstance {
    fn from(matrix: [f32; 16]) -> Self {
        Self {
            matrix,
            uv: [1.0, 1.0, 0.0, 0.0],
            tint: [1.0; 4],
        }
    }
}
pub const OCEAN_SHADER: &str = concat!(
    include_str!("waves.wgsl"),
    "\n",
    include_str!("native_sea.wgsl"),
    "\n",
    include_str!("ocean_preview.wgsl"),
    "\n",
    include_str!("ocean.wgsl")
);
pub const CONFIGURED_OCEAN_SHADER: &str = concat!(
    include_str!("waves.wgsl"),
    "\n",
    include_str!("native_sea.wgsl"),
    "\n",
    include_str!("ocean_bump.wgsl"),
    "\n",
    include_str!("ocean.wgsl")
);

const MODEL_ATTRIBUTES: [wgpu::VertexAttribute; 5] =
    wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Float32x2,3=>Float32x4,9=>Float32x2];

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct ModelVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub uv1: [f32; 2],
}

/// GM vertices already use the renderer's Z reflection. Conjugate the original
/// row-vector CMatrix bytes by that reflection for a runtime MODELR root.
pub fn native_model_matrix(mut matrix: [f32; 16]) -> Result<Mat4> {
    ensure!(
        matrix.iter().all(|v| v.is_finite()),
        "nonfinite native model matrix"
    );
    ensure!(
        matrix[3] == 0.0 && matrix[7] == 0.0 && matrix[11] == 0.0 && matrix[15] == 1.0,
        "native model matrix must be affine"
    );
    for (i, value) in matrix.iter_mut().enumerate() {
        if (i / 4 == 2) != (i % 4 == 2) {
            *value = -*value;
        }
    }
    let matrix = Mat4::from_cols_array(&matrix);
    let determinant = matrix.determinant();
    ensure!(
        determinant.is_finite() && determinant.abs() > 1e-8,
        "singular native model matrix"
    );
    Ok(matrix)
}

/// Rigid transform in renderer coordinates; no ship physics is implemented here.
#[derive(Clone, Copy, Default)]
pub struct ModelPose {
    pub translation: [f32; 3],
    pub yaw: f32,
    /// Right-handed rotations about local X then Z: T * Ry * Rx * Rz.
    pub pitch: f32,
    pub roll: f32,
}
impl ModelPose {
    /// Preview T*Ry*Rx*Rz with pinned trig and scalar operation order.
    /// This adapter is separate from the native CMatrix/entity accumulation.
    pub fn pinned_matrix(self) -> Result<[f32; 16]> {
        ensure!(
            self.translation
                .into_iter()
                .chain([self.yaw, self.pitch, self.roll])
                .all(f32::is_finite),
            "invalid pinned model pose"
        );
        let (sy, cy) = (libm::sinf(self.yaw), libm::cosf(self.yaw));
        let (sx, cx) = (libm::sinf(self.pitch), libm::cosf(self.pitch));
        let (sz, cz) = (libm::sinf(self.roll), libm::cosf(self.roll));
        Ok([
            cy * cz + sy * sx * sz,
            cx * sz,
            -sy * cz + cy * sx * sz,
            0.0,
            -cy * sz + sy * sx * cz,
            cx * cz,
            sy * sz + cy * sx * cz,
            0.0,
            sy * cx,
            -sx,
            cy * cx,
            0.0,
            self.translation[0],
            self.translation[1],
            self.translation[2],
            1.0,
        ])
    }
    pub fn matrix(self) -> Result<Mat4> {
        ensure!(
            self.translation.iter().all(|v| v.is_finite())
                && [self.yaw, self.pitch, self.roll]
                    .iter()
                    .all(|v| v.is_finite()),
            "invalid model pose"
        );
        Ok(Mat4::from_translation(Vec3::from_array(self.translation))
            * Mat4::from_rotation_y(self.yaw)
            * Mat4::from_rotation_x(self.pitch)
            * Mat4::from_rotation_z(self.roll))
    }
    pub fn transform_point(self, point: Vec3) -> Result<Vec3> {
        Ok(self.matrix()?.transform_point3(point))
    }
}

#[derive(Clone)]
pub struct OrbitCamera {
    authored: Option<AuthoredCamera>,
    native_sail_math: bool,
    native_sea_view: bool,
    pub target: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
    pub radius: f32,
}
#[derive(Clone)]
struct AuthoredCamera {
    position: [f32; 3],
    angles: [f32; 3],
    view: [f32; 16],
    horizontal_fov: f32,
    clip: [f32; 2],
}

impl OrbitCamera {
    pub fn new(asset: &ModelAsset) -> Self {
        Self::from_bounds(asset.center, asset.radius)
    }
    pub fn from_bounds(center: Vec3, radius: f32) -> Self {
        Self {
            authored: None,
            native_sail_math: false,
            native_sea_view: false,
            target: center,
            yaw: 0.85,
            pitch: 0.27,
            distance: radius * 2.2,
            radius,
        }
    }
    /// InterfaceBackScene uses a GM locator, offset back by 0.1 native units.
    pub fn from_native_locator(
        matrix: [f32; 16],
        horizontal_fov: f32,
        clip: [f32; 2],
    ) -> Result<Self> {
        native_model_matrix(matrix)?;
        let forward = Vec3::from_slice(&matrix[8..11]);
        let position = Vec3::from_slice(&matrix[12..15]) - 0.1 * forward;
        Self::from_native_basis(matrix, position, horizontal_fov, clip)
    }

    pub fn from_native_view(
        position: [f32; 3],
        target: [f32; 3],
        up: [f32; 3],
        horizontal_fov: f32,
        clip: [f32; 2],
    ) -> Result<Self> {
        let position = Vec3::from_array(position);
        let forward = (Vec3::from_array(target) - position).normalize_or_zero();
        let right = Vec3::from_array(up).cross(forward).normalize_or_zero();
        let up = forward.cross(right);
        let basis = Mat4::from_cols(
            right.extend(0.0),
            up.extend(0.0),
            forward.extend(0.0),
            position.extend(1.0),
        )
        .to_cols_array();
        native_model_matrix(basis)?;
        Self::from_native_basis(basis, position, horizontal_fov, clip)
    }

    fn from_native_basis(
        matrix: [f32; 16],
        position: Vec3,
        horizontal_fov: f32,
        clip: [f32; 2],
    ) -> Result<Self> {
        ensure!(
            horizontal_fov > 0.0
                && horizontal_fov < std::f32::consts::PI
                && clip[0] > 0.0
                && clip[1].is_finite()
                && clip[0] < clip[1],
            "invalid authored camera lens"
        );
        let forward = Vec3::from_slice(&matrix[8..11]);
        let angles = if forward.y.abs() < 1.0 {
            [
                (-forward.y).asin(),
                forward.x.atan2(forward.z),
                matrix[1].atan2(matrix[5]),
            ]
        } else {
            let sign = -forward.y.signum();
            [
                sign * std::f32::consts::FRAC_PI_2,
                0.0,
                sign * matrix[2].atan2(matrix[0]),
            ]
        };
        let [pitch, yaw, roll] = angles;
        let rotation = Mat4::from_euler(glam::EulerRot::YXZ, yaw, pitch, roll);
        let mut world = rotation.to_cols_array();
        world[12..15].copy_from_slice(&position.to_array());
        let view = storm_sim::sea::camera::transpose(world)?;
        let reflected = |v: Vec3| Vec3::new(v.x, v.y, -v.z);
        let mut camera = Self::from_bounds(reflected(position + rotation.z_axis.truncate()), 1.0);
        camera.authored = Some(AuthoredCamera {
            position: position.to_array(),
            angles,
            view,
            horizontal_fov,
            clip,
        });
        Ok(camera)
    }

    pub fn native_pose(&self) -> Option<([f32; 3], [f32; 3])> {
        self.authored
            .as_ref()
            .map(|camera| (camera.position, camera.angles))
    }

    /// Hit the original menu model with the 300-unit camera-space pointer ray.
    pub fn hits_menu_model(
        &self,
        viewport: [u32; 2],
        pointer: [f64; 2],
        matrix: [f32; 16],
        asset: &ModelAsset,
    ) -> Result<bool> {
        let [width, height] = viewport;
        let [x, y] = pointer;
        if !(0.0..f64::from(width)).contains(&x) || !(0.0..f64::from(height)).contains(&y) {
            return Ok(false);
        }
        let view = self.uniform(width, height, 0.0)?;
        let inverse = Mat4::from_cols_array_2d(&view.inverse_view_projection);
        let transform = native_model_matrix(matrix)?.inverse();
        let eye = self.eye()?;
        let point = inverse.project_point3(Vec3::new(
            2.0 * x as f32 / width as f32 - 1.0,
            1.0 - 2.0 * y as f32 / height as f32,
            0.0,
        ));
        let direction = (point - eye) / self.authored.as_ref().map_or(1.0, |camera| camera.clip[0]);
        let origin = transform.transform_point3(eye);
        let direction = transform.transform_vector3(direction * 300.0);
        Ok(asset.meshes.iter().any(|mesh| {
            mesh.indices.chunks_exact(3).any(|triangle| {
                let [a, b, c] = [triangle[0], triangle[1], triangle[2]]
                    .map(|index| Vec3::from_array(mesh.vertices[index as usize].position));
                menu_triangle_hit(origin, direction, a, b, c)
            })
        }))
    }

    /// Centre-screen swept test shot; the camera and target are world positions.
    pub fn shot_segment(&self) -> (Vec3, Vec3) {
        let direction = Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        );
        (
            self.target + direction * self.distance,
            self.target - direction * self.radius * 2.0,
        )
    }
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw += dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(0.08, 1.4);
    }
    pub fn zoom(&mut self, delta: f32) {
        self.distance =
            (self.distance * (-delta * 0.12).exp()).clamp(self.radius * 0.25, self.radius * 12.0);
    }
    pub fn set_native_sail_math(&mut self, enabled: bool) {
        self.native_sail_math = enabled;
    }
    pub fn set_native_sea_view(&mut self, enabled: bool) {
        self.native_sea_view = enabled;
        if enabled {
            self.native_sail_math = true;
        }
    }
    /// Native view derived from the exact orbit used by the staged GPU view.
    pub fn sea_view(&self) -> Result<storm_sim::sea::camera::Matrix> {
        if let Some(camera) = &self.authored {
            return Ok(camera.view);
        }
        let eye = self.eye()?;
        Ok(storm_sim::sea::camera::build_view(
            [eye.x, eye.y, -eye.z],
            [self.target.x, self.target.y, -self.target.z],
            [0.0, 1.0, 0.0],
        )?
        .0)
    }
    fn eye(&self) -> Result<Vec3> {
        if let Some(camera) = &self.authored {
            let [x, y, z] = camera.position;
            return Ok(Vec3::new(x, y, -z));
        }
        ensure!(
            self.target.is_finite()
                && self.yaw.is_finite()
                && self.pitch.is_finite()
                && self.distance.is_finite()
                && self.distance > 0.0
                && self.radius.is_finite()
                && self.radius > 0.0,
            "invalid orbit camera"
        );
        if self.native_sail_math {
            return Ok(Vec3::from_array(storm_sim::sail_lod::orbit_eye(
                self.target.to_array(),
                self.yaw,
                self.pitch,
                self.distance,
            )?));
        }
        let direction = Vec3::new(
            self.yaw.sin() * self.pitch.cos(),
            self.pitch.sin(),
            self.yaw.cos() * self.pitch.cos(),
        );
        Ok(self.target + direction * self.distance)
    }
    /// The eye and vertical field of view used by the actual GPU camera.
    pub fn sail_view(&self) -> Result<storm_sim::sail_lod::Camera> {
        Ok(storm_sim::sail_lod::Camera {
            eye: if self.native_sea_view {
                let p = storm_sim::sea::camera::Camera::from_view(self.sea_view()?)?.eye;
                [p[0], p[1], -p[2]]
            } else {
                self.eye()?.to_array()
            },
            perspective: storm_sim::sail_lod::VERTICAL_FOV,
        })
    }
    fn uniform(&self, width: u32, height: u32, seconds: f32) -> Result<CameraUniform> {
        ensure!(
            width > 0 && height > 0 && seconds.is_finite(),
            "invalid model frame parameters"
        );
        ensure!(
            self.target.is_finite()
                && self.yaw.is_finite()
                && self.pitch.is_finite()
                && self.distance.is_finite()
                && self.distance > 0.0
                && self.radius.is_finite()
                && self.radius > 0.0,
            "invalid orbit camera"
        );
        let mut eye = self.eye()?;
        let view = if let Some(camera) = &self.authored {
            Mat4::from_cols_array(&storm_sim::sea::camera::reflect_view(camera.view))
        } else if self.native_sea_view {
            let native = self.sea_view()?;
            let p = storm_sim::sea::camera::Camera::from_view(native)?.eye;
            eye = Vec3::new(p[0], p[1], -p[2]);
            Mat4::from_cols_array(&storm_sim::sea::camera::reflect_view(native))
        } else {
            glam::camera::rh::view::look_at_mat4(eye, self.target, Vec3::Y)
        };
        let aspect = width as f32 / height as f32;
        let (fov, near, far) = self.authored.as_ref().map_or(
            (
                storm_sim::sail_lod::VERTICAL_FOV,
                (self.radius * 0.002).max(0.01),
                self.radius * 100.0,
            ),
            |camera| {
                (
                    2.0 * ((camera.horizontal_fov / 2.0).tan() / aspect).atan(),
                    camera.clip[0],
                    camera.clip[1],
                )
            },
        );
        let projection = glam::camera::rh::proj::directx::perspective(fov, aspect, near, far);
        let matrix = projection * view;
        ensure!(
            matrix.is_finite() && matrix.inverse().is_finite(),
            "invalid camera projection"
        );
        Ok(CameraUniform {
            view_projection: matrix.to_cols_array_2d(),
            inverse_view_projection: matrix.inverse().to_cols_array_2d(),
            eye_time: [eye.x, eye.y, eye.z, seconds],
            light: [-0.45, 0.8, 0.4, self.radius],
            light_count: [0; 4],
            point_lights: [GpuPointLight::default(); MAX_MODEL_POINT_LIGHTS],
        })
    }
}

fn menu_triangle_hit(origin: Vec3, ray: Vec3, a: Vec3, b: Vec3, c: Vec3) -> bool {
    let edge = b - a;
    let other = c - a;
    let cross = ray.cross(other);
    let det = edge.dot(cross);
    if det.abs() <= 1e-7 {
        return false;
    }
    let d = origin - a;
    let u = d.dot(cross) / det;
    let cross = d.cross(edge);
    let v = ray.dot(cross) / det;
    let t = other.dot(cross) / det;
    u >= 0.0 && v >= 0.0 && u + v <= 1.0 && (0.0..=1.0).contains(&t)
}

pub const MAX_MODEL_POINT_LIGHTS: usize = 7;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointLight {
    pub position: [f32; 3],
    pub rgb: [f32; 3],
    pub range: f32,
    pub attenuation: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuPointLight {
    position_range: [f32; 4],
    color_constant: [f32; 4],
    attenuation: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct CameraUniform {
    view_projection: [[f32; 4]; 4],
    inverse_view_projection: [[f32; 4]; 4],
    eye_time: [f32; 4],
    light: [f32; 4],
    light_count: [u32; 4],
    point_lights: [GpuPointLight; MAX_MODEL_POINT_LIGHTS],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ObjectUniform {
    matrix: [[f32; 4]; 4],
    damage: [u32; 3],
    ambient: u32,
    uv_offset: [f32; 4],
    appearance: [f32; 4],
}
impl ObjectUniform {
    fn new(matrix: Mat4, mask: u16, triangle: bool, ambient: u32, uv_offset: [f32; 4]) -> Self {
        Self {
            matrix: matrix.to_cols_array_2d(),
            damage: [u32::from(mask), u32::from(triangle), 0],
            ambient,
            uv_offset,
            appearance: [1.0, 0.0, 0.0, 0.0],
        }
    }
    fn character_opacity(mut self, opacity: f32) -> Self {
        // AnimationBlend reads the eight-bit alpha of D3DRS_TEXTUREFACTOR.
        self.appearance[0] = (opacity * 255.0).floor() / 255.0;
        self
    }
    fn native_normals(mut self, enabled: bool) -> Self {
        self.damage[2] |= u32::from(enabled);
        self
    }
    fn baked_lighting(mut self, lighting: Option<LayeredLighting>) -> Self {
        if let Some(lighting) = lighting {
            self.damage[2] |= 2 | (u32::from(lighting.detail.is_some()) << 2);
        }
        self
    }
    fn environment_reflection(mut self, enabled: bool) -> Self {
        self.damage[2] |= u32::from(enabled) << 3;
        self
    }
}
const OBJECT_BYTES: usize = std::mem::size_of::<ObjectUniform>();

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct WaveUniform {
    // X/Z wave numbers, angular frequency, amplitude; phase in a separate vec4.
    components: [[f32; 4]; 2],
    phases: [f32; 4],
}
impl From<storm_sim::Waves> for WaveUniform {
    fn from(waves: storm_sim::Waves) -> Self {
        let components = waves.components();
        Self {
            components: components.map(|c| {
                [
                    c.k.x as f32,
                    c.k.y as f32,
                    c.omega as f32,
                    c.amplitude as f32,
                ]
            }),
            phases: [
                components[0].phase as f32,
                components[1].phase as f32,
                0.0,
                0.0,
            ],
        }
    }
}
struct DrawMesh {
    damage_mask: u16,
    native_topology: bool,
    normal_count: u32,
    ship_node: Option<String>,
    dynamic: Option<(DynamicMesh, Vec<ModelVertex>)>,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    count: u32,
    texture: usize,
    lighting: Option<LayeredLighting>,
    environment_reflection: bool,
    sail: Option<(SailPatch, Vec<ModelVertex>)>,
    rigging: Option<(RigMesh, Vec<ModelVertex>)>,
    rigging_culled: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Material {
    Opaque,
    CharacterItem,
    Character { blend_depth_write: Option<bool> },
    Menu,
    LocationGeometry,
    LocationWindows,
    LocationWaterfall,
    Grass,
}

impl Material {
    fn transparent(self) -> bool {
        self.transparent_location()
            || matches!(
                self,
                Self::Character {
                    blend_depth_write: Some(_)
                }
            )
    }

    fn transparent_location(self) -> bool {
        matches!(self, Self::LocationWindows | Self::LocationWaterfall)
    }
}

pub struct ModelScene {
    material: Material,
    sail_pipelines: [wgpu::RenderPipeline; 2],
    particle_pipeline: wgpu::RenderPipeline,
    ship: ShipAsset,
    ship_state: ShipState,
    pose_stride: u32,
    pose_bytes: Vec<u8>,
    pipeline: wgpu::RenderPipeline,
    instances: Option<InstanceBuffer>,
    ocean: wgpu::RenderPipeline,
    camera_layout: wgpu::BindGroupLayout,
    camera_buffer: wgpu::Buffer,
    pose_buffer: wgpu::Buffer,
    pose: ModelPose,
    model_root: Option<Mat4>,
    character_frame: f32,
    character_opacity: f32,
    ambient: u32,
    uv_offset: [f32; 4],
    waves: storm_sim::Waves,
    point_light_count: u32,
    point_lights: [GpuPointLight; MAX_MODEL_POINT_LIGHTS],
    rig: storm_sim::RigState,
    native_sail_geometry: bool,
    native_pose_math: bool,
    wave_buffer: wgpu::Buffer,
    sea_map_buffer: wgpu::Buffer,
    sea_uniform_buffer: wgpu::Buffer,
    native_sea: Option<storm_sim::sea::Surface>,
    camera_group: wgpu::BindGroup,
    textures: Vec<wgpu::BindGroup>,
    meshes: Vec<DrawMesh>,
    depth: wgpu::TextureView,
    size: (u32, u32),
    particle_history: std::sync::Arc<storm_sim::pose_history::PoseHistory>,
}

struct InstanceBuffer {
    capacity: usize,
    buffer: wgpu::Buffer,
    count: u32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct GpuInstance {
    matrix: [f32; 16],
    uv: [f32; 4],
    tint: [f32; 4],
}

fn depth_view(device: &wgpu::Device, width: u32, height: u32) -> wgpu::TextureView {
    device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("Model depth"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&Default::default())
}

fn opaque_depth() -> wgpu::DepthStencilState {
    wgpu::DepthStencilState {
        format: wgpu::TextureFormat::Depth32Float,
        depth_write_enabled: Some(true),
        depth_compare: Some(wgpu::CompareFunction::LessEqual),
        stencil: Default::default(),
        bias: Default::default(),
    }
}

enum Water<'a> {
    None,
    Fleet,
    Configured(&'a mut OceanRenderer, &'a storm_sim::sea::Surface),
}

#[derive(Default)]
pub struct Atmosphere<'a> {
    pub coast_foam: Option<(&'a mut CoastFoamRenderer, &'a [CoastFoamDraw])>,
    pub water_rings: Option<(&'a mut WaterRingRenderer, &'a [WaterRingsDraw])>,
    pub rain: Option<(&'a mut RainRenderer, &'a [RainDraw])>,
    pub sun: Option<(&'a mut SunRenderer, &'a [SunDraw])>,
    pub lightning: Option<(&'a mut SunRenderer, &'a [LightningDraw])>,
    pub astronomy: Option<(&'a mut AstronomyRenderer, &'a [CelestialDraw])>,
    pub sky: Option<(&'a mut SkyRenderer, &'a SkyDraw)>,
    pub lamp_flies: Option<(&'a mut LocationSpriteRenderer, &'a LocationSpriteDraw)>,
    pub character_splashes: Option<(&'a mut LocationSpriteRenderer, &'a LocationSpriteDraw)>,
}

pub(crate) fn upload_texture(
    gpu: &Gpu,
    source: &storm_formats::texture::Texture,
) -> Result<wgpu::TextureView> {
    Ok(upload_texture_storage(gpu, source, &[])?.create_view(&Default::default()))
}

fn upload_texture_storage(
    gpu: &Gpu,
    source: &storm_formats::texture::Texture,
    view_formats: &[wgpu::TextureFormat],
) -> Result<wgpu::Texture> {
    let h = source.header;
    ensure!(
        h.width <= gpu.device.limits().max_texture_dimension_2d
            && h.height <= gpu.device.limits().max_texture_dimension_2d,
        "decoded texture exceeds GPU dimensions"
    );
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Decoded original texture"),
        size: wgpu::Extent3d {
            width: h.width,
            height: h.height,
            depth_or_array_layers: 1,
        },
        mip_level_count: source.mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats,
    });
    upload_mips(gpu, &texture, 0, &source.mips);
    Ok(texture)
}

fn upload_environment_map(gpu: &Gpu, cube: Option<&CubeTexture>) -> Result<wgpu::TextureView> {
    let (size, levels) = cube.map_or((1, 1), |cube| (cube.header.width, cube.header.mips));
    ensure!(
        size <= gpu.device.limits().max_texture_dimension_2d,
        "decoded cube map exceeds GPU dimensions"
    );
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Character equipment environment map"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 6,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if let Some(cube) = cube {
        for (layer, mips) in cube.faces.iter().enumerate() {
            upload_mips(gpu, &texture, layer as u32, mips);
        }
    }
    Ok(texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::Cube),
        ..Default::default()
    }))
}

fn upload_mips(gpu: &Gpu, texture: &wgpu::Texture, layer: u32, mips: &[Mip]) {
    for (level, mip) in mips.iter().enumerate() {
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d {
                    x: 0,
                    y: 0,
                    z: layer,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &mip.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(mip.width * 4),
                rows_per_image: Some(mip.height),
            },
            wgpu::Extent3d {
                width: mip.width,
                height: mip.height,
                depth_or_array_layers: 1,
            },
        );
    }
}

fn model_camera_group(
    device: &wgpu::Device,
    camera_layout: &wgpu::BindGroupLayout,
    camera_buffer: &wgpu::Buffer,
    pose_buffer: &wgpu::Buffer,
    wave_buffer: &wgpu::Buffer,
    sea_map_buffer: &wgpu::Buffer,
    sea_uniform_buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("Model camera"),
        layout: camera_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: camera_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: pose_buffer,
                    offset: 0,
                    size: std::num::NonZeroU64::new(OBJECT_BYTES as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wave_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: sea_map_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: sea_uniform_buffer.as_entire_binding(),
            },
        ],
    })
}

impl ModelScene {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat, asset: &ModelAsset) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::Opaque, 0)
    }

    pub fn character_animation(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        asset: &ModelAsset,
        blend_depth_write: Option<bool>,
    ) -> Result<Self> {
        Self::with_material(
            gpu,
            format,
            asset,
            Material::Character { blend_depth_write },
            0,
        )
    }

    pub fn character_item(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        asset: &ModelAsset,
    ) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::CharacterItem, 0)
    }

    pub fn menu(gpu: &Gpu, format: wgpu::TextureFormat, asset: &ModelAsset) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::Menu, 0)
    }

    pub fn location_geometry(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        asset: &ModelAsset,
    ) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::LocationGeometry, 0)
    }

    pub fn location_windows(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        asset: &ModelAsset,
    ) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::LocationWindows, 0)
    }

    pub fn location_waterfall(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        asset: &ModelAsset,
    ) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::LocationWaterfall, 0)
    }

    pub fn instanced(gpu: &Gpu, format: wgpu::TextureFormat, asset: &ModelAsset) -> Result<Self> {
        ensure!(
            asset.meshes.iter().all(|mesh| mesh.sail.is_none()
                && mesh.rigging.is_none()
                && mesh.dynamic.is_none()),
            "instanced models require static geometry"
        );
        Self::with_material(gpu, format, asset, Material::Opaque, MAX_MODEL_INSTANCES)
    }

    pub fn grass(gpu: &Gpu, format: wgpu::TextureFormat, asset: &ModelAsset) -> Result<Self> {
        Self::with_material(gpu, format, asset, Material::Grass, MAX_GRASS_INSTANCES)
    }

    fn with_material(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        asset: &ModelAsset,
        material: Material,
        instance_capacity: usize,
    ) -> Result<Self> {
        let instanced = instance_capacity != 0;
        asset.ship_state.validate(&asset.ship)?;
        sail_damage::validate_holes(
            &asset.ship_state,
            asset
                .meshes
                .iter()
                .enumerate()
                .filter_map(|(i, m)| m.sail.as_ref().map(|p| (i, p))),
        )?;
        ensure!(asset.meshes.len() <= 4096, "too many model draw meshes");
        let pose_stride = (OBJECT_BYTES as u32)
            .div_ceil(gpu.device.limits().min_uniform_buffer_offset_alignment)
            * gpu.device.limits().min_uniform_buffer_offset_alignment;
        let pose_bytes = vec![0u8; pose_stride as usize * (asset.meshes.len() + 1)];
        let device = &gpu.device;
        let camera_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Model camera layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let character_item = material == Material::CharacterItem;
        let mut texture_entries = vec![
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ];
        if character_item {
            texture_entries.push(wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::Cube,
                    multisampled: false,
                },
                count: None,
            });
        }
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("Model texture layout"),
            entries: &texture_entries,
        });
        let camera_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Orbit camera"),
            size: std::mem::size_of::<CameraUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pose_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Rigid model pose"),
            size: pose_bytes.len() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let wave_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Shared wave coefficients"),
            contents: bytemuck::bytes_of(&WaveUniform::from(storm_sim::Waves::default())),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let sea_map_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Native SEA prepared maps"),
            size: (6 * storm_sim::sea::CELLS * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sea_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Native SEA parameters"),
            contents: bytemuck::bytes_of(&native_sea::Uniform::default()),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let camera_group = model_camera_group(
            device,
            &camera_layout,
            &camera_buffer,
            &pose_buffer,
            &wave_buffer,
            &sea_map_buffer,
            &sea_uniform_buffer,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Original texture sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let flag_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Flag atlas sampler without cross-cell mip bleeding"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            lod_max_clamp: 0.0,
            ..Default::default()
        });
        let fallback_mask = SailDamageMaterial::fixture();
        let mask_view = upload_texture(
            gpu,
            asset
                .sail_damage
                .as_ref()
                .map_or(&fallback_mask.texture, |m| &m.texture),
        )?;
        let hole_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Original damaged sail mirror-U sampler"),
            address_mode_u: wgpu::AddressMode::MirrorRepeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let fallback_cube = character_item
            .then(|| upload_environment_map(gpu, None))
            .transpose()?;
        let cube_views = asset
            .environment_maps
            .iter()
            .filter(|_| character_item)
            .map(|cube| upload_environment_map(gpu, Some(cube)))
            .collect::<Result<Vec<_>>>()?;
        let encoded_layers = |mesh: &Mesh| {
            if character_item {
                Some((mesh.texture, mesh.environment_map))
            } else if matches!(material, Material::Character { .. }) {
                Some((mesh.texture, None))
            } else {
                mesh.lighting
                    .map(|lighting| (mesh.texture, lighting.detail))
            }
        };
        let encoded_format = wgpu::TextureFormat::Rgba8Unorm;
        let encoded_ids = asset
            .meshes
            .iter()
            .filter_map(encoded_layers)
            .flat_map(|(base, auxiliary)| {
                std::iter::once(base).chain(auxiliary.filter(|_| !character_item))
            })
            .collect::<std::collections::BTreeSet<_>>();
        let mut views = Vec::new();
        let mut encoded_views = std::collections::BTreeMap::new();
        for (index, source) in asset.textures.iter().enumerate() {
            let encoded = encoded_ids.contains(&index);
            let allowed = [encoded_format];
            let texture =
                upload_texture_storage(gpu, source, if encoded { &allowed } else { &[] })?;
            views.push(texture.create_view(&Default::default()));
            if encoded {
                encoded_views.insert(
                    index,
                    texture.create_view(&wgpu::TextureViewDescriptor {
                        format: Some(encoded_format),
                        ..Default::default()
                    }),
                );
            }
        }
        let make_material = |texture_id: usize,
                             base: &wgpu::TextureView,
                             auxiliary: &wgpu::TextureView,
                             cube: Option<&wgpu::TextureView>| {
            let is_flag = asset.meshes.iter().any(|mesh| {
                mesh.texture == texture_id && matches!(mesh.rigging, Some(RigMesh::Flag(_)))
            });
            let mut entries = vec![
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(base),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(if is_flag {
                        &flag_sampler
                    } else {
                        &sampler
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(auxiliary),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: wgpu::BindingResource::Sampler(&hole_sampler),
                },
            ];
            if let Some(cube) = cube {
                entries.push(wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(cube),
                });
            }
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Model material"),
                layout: &texture_layout,
                entries: &entries,
            })
        };
        let mut textures = views
            .iter()
            .enumerate()
            .map(|(index, view)| {
                let base = if material == Material::Grass {
                    encoded_views.get(&index).unwrap_or(view)
                } else {
                    view
                };
                make_material(index, base, &mask_view, fallback_cube.as_ref())
            })
            .collect::<Vec<_>>();
        let mut layered_textures = std::collections::BTreeMap::new();
        for mesh in &asset.meshes {
            let Some((base, auxiliary)) = encoded_layers(mesh) else {
                continue;
            };
            ensure!(
                mesh.sail.is_none(),
                "layered textures cannot share a sail material"
            );
            let base_view = encoded_views
                .get(&base)
                .context("invalid layered model base texture")?;
            let (auxiliary_view, cube) = if character_item {
                let cube = auxiliary
                    .map(|index| {
                        cube_views
                            .get(index)
                            .context("invalid character equipment cube map")
                    })
                    .transpose()?
                    .or(fallback_cube.as_ref());
                (&mask_view, cube)
            } else {
                let detail = auxiliary
                    .map(|index| {
                        encoded_views
                            .get(&index)
                            .context("invalid location detail texture")
                    })
                    .transpose()?
                    .unwrap_or(&mask_view);
                (detail, None)
            };
            layered_textures
                .entry((base, auxiliary))
                .or_insert_with(|| {
                    let index = textures.len();
                    textures.push(make_material(base, base_view, auxiliary_view, cube));
                    index
                });
        }
        let depth = Some(opaque_depth());
        let target = Some(wgpu::ColorTargetState {
            format,
            blend: (!matches!(
                material,
                Material::Opaque
                    | Material::CharacterItem
                    | Material::Character {
                        blend_depth_write: None
                    }
                    | Material::LocationGeometry
            ))
            .then_some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Original model preview"),
            source: wgpu::ShaderSource::Wgsl(MODEL_SHADER.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("Model pipeline layout"),
            bind_group_layouts: &[Some(&camera_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let mut vertex_buffers = vec![Some(wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<ModelVertex>() as u64,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &MODEL_ATTRIBUTES,
        })];
        if instanced {
            const INSTANCE_ATTRIBUTES: [wgpu::VertexAttribute; 6] = wgpu::vertex_attr_array![4 => Float32x4, 5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 10 => Float32x4];
            vertex_buffers.push(Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<GpuInstance>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &INSTANCE_ATTRIBUTES,
            }));
        }
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Original model pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(match material {
                    Material::Grass => "grass_vertex",
                    _ if instanced => "instanced_vertex",
                    _ => "vertex_main",
                }),
                compilation_options: Default::default(),
                buffers: &vertex_buffers,
            },
            primitive: if material == Material::LocationGeometry || material.transparent_location()
            {
                // GM indices keep their screen-space order after the model and
                // view Z reflections. D3DCULL_CCW keeps clockwise front faces.
                wgpu::PrimitiveState {
                    front_face: wgpu::FrontFace::Cw,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                }
            } else {
                Default::default()
            },
            depth_stencil: depth.clone().map(|mut state| {
                if material.transparent_location()
                    || matches!(
                        material,
                        Material::Character {
                            blend_depth_write: Some(false)
                        }
                    )
                {
                    state.depth_write_enabled = Some(false);
                }
                state
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(match material {
                    Material::Opaque | Material::LocationGeometry => "fragment_main",
                    Material::CharacterItem => "character_item_fragment",
                    Material::Character { .. } => "character_animation_fragment",
                    Material::Menu => "menu_fragment",
                    Material::LocationWindows => "location_windows_fragment",
                    Material::LocationWaterfall => "location_waterfall_fragment",
                    Material::Grass => "grass_fragment",
                }),
                compilation_options: Default::default(),
                targets: std::slice::from_ref(&target),
            }),
            multiview_mask: None,
            cache: None,
        });
        let make_sail_pipeline = |entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vertex_main"),
                    compilation_options: Default::default(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: std::mem::size_of::<ModelVertex>() as u64,
                        step_mode: wgpu::VertexStepMode::Vertex,
                        attributes: &MODEL_ATTRIBUTES,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    cull_mode: None,
                    ..Default::default()
                },
                depth_stencil: depth.clone(),
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let sail_pipelines = [
            make_sail_pipeline("sail_intact_fragment"),
            make_sail_pipeline("sail_hole_fragment"),
        ];
        let particle_target = Some(wgpu::ColorTargetState {
            format,
            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
            write_mask: wgpu::ColorWrites::ALL,
        });
        let mut particle_depth = depth.clone();
        particle_depth.as_mut().unwrap().depth_write_enabled = Some(false);
        let particle_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Ship fire and smoke"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex_main"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: std::mem::size_of::<ModelVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &MODEL_ATTRIBUTES,
                })],
            },
            primitive: wgpu::PrimitiveState {
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: particle_depth,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("particle_fragment"),
                compilation_options: Default::default(),
                targets: &[particle_target],
            }),
            multiview_mask: None,
            cache: None,
        });
        let ocean = ocean::pipeline(gpu, format, &camera_layout, None, depth);
        let mut meshes = Vec::new();
        for source in &asset.meshes {
            let vertices = bytemuck::cast_slice(&source.vertices);
            let indices = bytemuck::cast_slice(&source.indices);
            ensure!(
                vertices.len() as u64 <= device.limits().max_buffer_size
                    && indices.len() as u64 <= device.limits().max_buffer_size,
                "model buffer exceeds GPU limit"
            );
            ensure!(
                source.indices.len() <= u32::MAX as usize && source.texture < views.len(),
                "invalid model draw"
            );
            meshes.push(DrawMesh {
                damage_mask: 0,
                native_topology: false,
                normal_count: source.indices.len() as u32,
                vertices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("GM vertices"),
                    contents: vertices,
                    usage: wgpu::BufferUsages::VERTEX
                        | if source.sail.is_some()
                            || source.rigging.is_some()
                            || source.dynamic.is_some()
                        {
                            wgpu::BufferUsages::COPY_DST
                        } else {
                            wgpu::BufferUsages::empty()
                        },
                }),
                indices: device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("GM triangles"),
                    contents: indices,
                    usage: wgpu::BufferUsages::INDEX
                        | if source.sail.is_some() {
                            wgpu::BufferUsages::COPY_DST
                        } else {
                            wgpu::BufferUsages::empty()
                        },
                }),
                count: source.indices.len() as u32,
                texture: encoded_layers(source)
                    .map_or(source.texture, |layers| layered_textures[&layers]),
                lighting: source.lighting,
                environment_reflection: character_item && source.environment_map.is_some(),
                sail: source.sail.clone().map(|s| (s, source.vertices.clone())),
                rigging: source.rigging.clone().map(|r| (r, source.vertices.clone())),
                rigging_culled: false,
                dynamic: source.dynamic.clone().map(|d| (d, source.vertices.clone())),
                ship_node: source.ship_node.clone(),
            });
        }
        Ok(Self {
            material,
            sail_pipelines,
            particle_pipeline,
            ship: asset.ship.clone(),
            ship_state: asset.ship_state.clone(),
            pose_stride,
            pose_bytes,
            pipeline,
            instances: instanced.then(|| InstanceBuffer {
                capacity: instance_capacity,
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Native model instance matrices"),
                    size: (std::mem::size_of::<GpuInstance>() * instance_capacity) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                count: 0,
            }),
            ocean,
            camera_layout,
            camera_buffer,
            pose_buffer,
            pose: ModelPose::default(),
            waves: storm_sim::Waves::default(),
            rig: storm_sim::RigState::uniform(1.0),
            native_sail_geometry: false,
            native_pose_math: false,
            model_root: None,
            character_frame: 0.0,
            character_opacity: 1.0,
            ambient: 0,
            uv_offset: [0.0; 4],
            point_light_count: 0,
            point_lights: [GpuPointLight::default(); MAX_MODEL_POINT_LIGHTS],
            wave_buffer,
            sea_map_buffer,
            sea_uniform_buffer,
            native_sea: None,
            camera_group,
            textures,
            meshes,
            depth: depth_view(device, 1, 1),
            size: (1, 1),
            particle_history: Default::default(),
        })
    }
    pub fn set_native_pose_math(&mut self, enabled: bool) {
        self.native_pose_math = enabled;
    }
    pub fn set_native_instances(&mut self, gpu: &Gpu, placements: &[ModelInstance]) -> Result<()> {
        let instances = self
            .instances
            .as_mut()
            .context("expected instanced model scene")?;
        ensure!(
            placements.len() <= instances.capacity,
            "native model instance budget"
        );
        let transforms = placements
            .iter()
            .map(|placement| {
                ensure!(
                    placement
                        .uv
                        .iter()
                        .chain(&placement.tint)
                        .all(|value| value.is_finite()),
                    "nonfinite instance atlas rectangle or tint"
                );
                Ok(GpuInstance {
                    matrix: native_model_matrix(placement.matrix)?.to_cols_array(),
                    uv: placement.uv,
                    tint: placement.tint,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        if !transforms.is_empty() {
            gpu.queue
                .write_buffer(&instances.buffer, 0, bytemuck::cast_slice(&transforms));
        }
        instances.count = transforms.len() as u32;
        Ok(())
    }
    pub fn set_ambient_light(&mut self, rgb: Option<[u8; 3]>) {
        self.ambient = rgb.map_or(0, |[r, g, b]| u32::from_be_bytes([255, r, g, b]));
    }
    pub fn set_point_lights(&mut self, lights: impl IntoIterator<Item = PointLight>) {
        self.point_light_count = 0;
        for (target, light) in self.point_lights.iter_mut().zip(
            lights
                .into_iter()
                .filter(|light| light.range > 0.0 && light.rgb != [0.0; 3]),
        ) {
            let [x, y, z] = light.position;
            let [r, g, b] = light.rgb;
            let [constant, linear, quadratic] = light.attenuation;
            *target = GpuPointLight {
                position_range: [x, y, -z, light.range],
                color_constant: [r, g, b, constant],
                attenuation: [linear, quadratic, 0.0, 0.0],
            };
            self.point_light_count += 1;
        }
    }
    pub fn set_uv_offset(&mut self, offset: [f32; 4]) {
        self.uv_offset = offset;
    }
    pub fn set_character_opacity(&mut self, opacity: f32) {
        self.character_opacity = opacity.clamp(0.0, 1.0);
    }

    pub fn set_character_frame(&mut self, frame: f32) {
        self.character_frame = frame;
    }
    fn pose_matrix(&self) -> Result<Mat4> {
        if let Some(matrix) = self.model_root {
            return Ok(matrix);
        }
        if self.native_pose_math {
            Ok(Mat4::from_cols_array(&self.pose.pinned_matrix()?))
        } else {
            self.pose.matrix()
        }
    }
    pub fn set_pose(&mut self, pose: ModelPose) -> Result<()> {
        pose.matrix()?;
        self.pose = pose;
        Ok(())
    }
    pub fn set_native_model_matrix(&mut self, matrix: Option<[f32; 16]>) -> Result<()> {
        self.model_root = matrix.map(native_model_matrix).transpose()?;
        Ok(())
    }
    pub fn set_ship_state(&mut self, state: ShipState) -> Result<()> {
        state.validate(&self.ship)?;
        sail_damage::validate_holes(
            &state,
            self.meshes
                .iter()
                .enumerate()
                .filter_map(|(i, m)| m.sail.as_ref().map(|(p, _)| (i, p))),
        )?;
        self.ship_state = state;
        Ok(())
    }
    pub fn set_waves(&mut self, waves: storm_sim::Waves) -> Result<()> {
        waves.validate()?;
        self.waves = waves;
        self.native_sea = None;
        Ok(())
    }
    pub fn set_native_sea(&mut self, surface: storm_sim::sea::Surface) -> Result<()> {
        surface.validate()?;
        self.native_sea = Some(surface);
        Ok(())
    }
    pub fn set_flags(&mut self, selection: storm_sim::FlagSelection) -> Result<()> {
        rigging::select_flags(
            self.meshes
                .iter_mut()
                .filter_map(|m| m.rigging.as_mut().map(|(r, _)| r)),
            selection,
        )
    }
    pub fn set_rig_state(&mut self, rig: storm_sim::RigState) -> Result<()> {
        rig.validate()?;
        self.rig = rig;
        Ok(())
    }
    /// Inspect the static original full grid; this does not execute goWave or rolling LOD.
    pub fn set_native_sail_geometry(&mut self, enabled: bool) {
        self.native_sail_geometry = enabled;
    }
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        seconds: f32,
        camera: &OrbitCamera,
        wind: SailWind,
    ) -> Result<()> {
        Self::draw_fleet(
            std::slice::from_mut(self),
            gpu,
            encoder,
            target,
            width,
            height,
            seconds,
            camera,
            wind,
        )
    }
    /// All opaque ships share depth, followed by their particle draws in one pass.
    /// Each scene keeps separate GPU buffers and replay/history state.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_fleet(
        scenes: &mut [Self],
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        seconds: f32,
        camera: &OrbitCamera,
        wind: SailWind,
    ) -> Result<()> {
        Self::draw_collection(
            scenes,
            gpu,
            encoder,
            target,
            width,
            height,
            seconds,
            camera,
            wind,
            Water::Fleet,
            Atmosphere::default(),
        )
    }
    /// Runtime static models without the preview ocean. Empty registered scenes
    /// clear the frame, including after the final entity is released.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_models(
        scenes: &mut [Self],
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        seconds: f32,
        camera: &OrbitCamera,
        wind: SailWind,
    ) -> Result<()> {
        Self::draw_collection(
            scenes,
            gpu,
            encoder,
            target,
            width,
            height,
            seconds,
            camera,
            wind,
            Water::None,
            Atmosphere::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_models_with_sea(
        scenes: &mut [Self],
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: [u32; 2],
        seconds: f32,
        camera: &OrbitCamera,
        renderer: &mut OceanRenderer,
        surface: &storm_sim::sea::Surface,
    ) -> Result<()> {
        Self::draw_configured(
            scenes,
            gpu,
            encoder,
            target,
            size,
            seconds,
            camera,
            Some((renderer, surface)),
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_configured(
        scenes: &mut [Self],
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: [u32; 2],
        seconds: f32,
        camera: &OrbitCamera,
        sea: Option<(&mut OceanRenderer, &storm_sim::sea::Surface)>,
        rain: Option<(&mut RainRenderer, &[RainDraw])>,
    ) -> Result<()> {
        Self::draw_configured_with_atmosphere(
            scenes,
            gpu,
            encoder,
            target,
            size,
            seconds,
            camera,
            sea,
            Atmosphere {
                rain,
                ..Atmosphere::default()
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_configured_with_atmosphere(
        scenes: &mut [Self],
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        size: [u32; 2],
        seconds: f32,
        camera: &OrbitCamera,
        sea: Option<(&mut OceanRenderer, &storm_sim::sea::Surface)>,
        atmosphere: Atmosphere<'_>,
    ) -> Result<()> {
        Self::draw_collection(
            scenes,
            gpu,
            encoder,
            target,
            size[0],
            size[1],
            seconds,
            camera,
            SailWind {
                speed: 0.0,
                ..Default::default()
            },
            sea.map_or(Water::None, |(renderer, surface)| {
                Water::Configured(renderer, surface)
            }),
            atmosphere,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_collection(
        scenes: &mut [Self],
        gpu: &Gpu,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        width: u32,
        height: u32,
        seconds: f32,
        camera: &OrbitCamera,
        wind: SailWind,
        mut water: Water<'_>,
        Atmosphere {
            coast_foam,
            water_rings,
            mut rain,
            mut sun,
            mut lightning,
            mut astronomy,
            mut sky,
            mut lamp_flies,
            mut character_splashes,
        }: Atmosphere<'_>,
    ) -> Result<()> {
        let valid_count = if matches!(&water, Water::Fleet) {
            (1..=16).contains(&scenes.len())
        } else {
            scenes.len() <= MAX_CONFIGURED_SCENES
        };
        ensure!(valid_count, "model scene count exceeds renderer capacity");
        if scenes.is_empty()
            && matches!(&water, Water::None)
            && rain.is_none()
            && sun.is_none()
            && lightning.is_none()
            && astronomy.is_none()
            && sky.is_none()
            && lamp_flies.is_none()
            && character_splashes.is_none()
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Empty runtime model scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            return Ok(());
        }
        let mut total = 0usize;
        for scene in scenes.iter_mut() {
            scene.sync_particle_profiles(gpu)?;
            for mesh in &scene.meshes {
                if let Some((d, _)) = &mesh.dynamic
                    && d.particle()
                {
                    total = total
                        .checked_add(d.frame_vertex_count(&scene.ship_state, seconds)?)
                        .ok_or_else(|| anyhow::anyhow!("fleet particle budget overflow"))?;
                    ensure!(
                        total <= MAX_PARTICLE_VERTICES,
                        "fleet particle vertex budget"
                    );
                }
            }
        }
        for scene in scenes.iter_mut() {
            scene.prepare_frame(gpu, width, height, seconds, camera, wind)?;
        }
        let painted_sky = sky.as_ref().is_some_and(|(_, draw)| draw.has_textures());
        let sea_horizon = painted_sky && matches!(&water, Water::Configured(..));
        let mut coast_foam = coast_foam.filter(|_| matches!(&water, Water::Configured(..)));
        let mut water_rings = water_rings.filter(|_| matches!(&water, Water::Configured(..)));
        if let Water::Configured(renderer, surface) = &mut water {
            renderer.prepare(
                gpu,
                [width, height],
                seconds,
                camera,
                surface,
                scenes.is_empty(),
                sea_horizon,
            )?;
            if let Some((renderer, draws)) = &mut coast_foam {
                renderer.prepare(
                    gpu,
                    [width, height],
                    seconds,
                    camera,
                    draws,
                    (*surface).clone(),
                )?;
            }
            if let Some((renderer, draws)) = &mut water_rings {
                renderer.prepare(gpu, [width, height], seconds, camera, draws)?;
            }
        }
        let atmosphere_depth = scenes.is_empty() && matches!(&water, Water::None);
        if let Some((renderer, draws)) = &mut rain {
            renderer.prepare(
                gpu,
                [width, height],
                seconds,
                camera,
                draws,
                atmosphere_depth,
            )?;
        }
        if let Some((renderer, draws)) = &mut sun {
            renderer.prepare(
                gpu,
                [width, height],
                seconds,
                camera,
                draws,
                atmosphere_depth && rain.is_none(),
                sky.as_ref().map(|(_, draw)| *draw),
            )?;
        }
        if let Some((renderer, draws)) = &mut astronomy {
            renderer.prepare(
                gpu,
                [width, height],
                seconds,
                camera,
                draws,
                atmosphere_depth && rain.is_none() && sun.is_none(),
            )?;
        }
        if let Some((renderer, draw)) = &mut sky {
            renderer.prepare(
                gpu,
                [width, height],
                seconds,
                camera,
                draw,
                atmosphere_depth && rain.is_none() && sun.is_none() && astronomy.is_none(),
            )?;
        }
        if let Some((renderer, draws)) = &mut lightning {
            renderer.prepare_lightning(
                gpu,
                [width, height],
                seconds,
                camera,
                draws,
                atmosphere_depth
                    && rain.is_none()
                    && sun.is_none()
                    && astronomy.is_none()
                    && sky.is_none(),
            )?;
        }
        let mut needs_sprite_depth = atmosphere_depth
            && rain.is_none()
            && sun.is_none()
            && astronomy.is_none()
            && sky.is_none()
            && lightning.is_none();
        for (renderer, draw) in [&mut lamp_flies, &mut character_splashes]
            .into_iter()
            .flatten()
        {
            renderer.prepare(
                gpu,
                [width, height],
                seconds,
                camera,
                draw,
                needs_sprite_depth,
            )?;
            needs_sprite_depth = false;
        }
        let depth = if let Some(scene) = scenes.first() {
            &scene.depth
        } else if let Water::Configured(renderer, _) = &water {
            renderer.depth().expect("prepared SEA depth")
        } else if let Some((renderer, _)) = &rain {
            renderer.depth().expect("prepared rain depth")
        } else if let Some((renderer, _)) = &sun {
            renderer.depth().expect("prepared sun depth")
        } else if let Some((renderer, _)) = &astronomy {
            renderer.depth().expect("prepared astronomy depth")
        } else if let Some((renderer, _)) = &sky {
            renderer.depth().expect("prepared sky depth")
        } else if let Some((renderer, _)) = &lightning {
            renderer.depth().expect("prepared lightning depth")
        } else {
            lamp_flies
                .as_ref()
                .or(character_splashes.as_ref())
                .and_then(|(renderer, _)| renderer.depth())
                .expect("prepared location sprite depth")
        };
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("Original model and water"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        if let Some((renderer, draw)) = &sky {
            renderer.encode_faces(&mut pass, false, sea_horizon);
            if painted_sky && draw.celestial {
                if let Some((renderer, _)) = &astronomy {
                    renderer.encode(&mut pass);
                }
                if let Some((renderer, _)) = &sun {
                    renderer.encode(&mut pass, true);
                }
                renderer.encode_faces(&mut pass, true, false);
            }
            renderer.encode_fog(&mut pass, sea_horizon);
        }
        match &water {
            Water::None => {}
            Water::Fleet => {
                pass.set_bind_group(0, &scenes[0].camera_group, &[0]);
                pass.set_pipeline(&scenes[0].ocean);
                pass.draw(0..3, 0..1);
            }
            Water::Configured(renderer, _) => renderer.encode(&mut pass),
        }
        for particles in [false, true] {
            for scene in scenes.iter().filter(|scene| !scene.material.transparent()) {
                scene.encode_meshes(&mut pass, seconds, particles);
            }
            if !particles {
                for scene in scenes.iter().filter(|scene| scene.material.transparent()) {
                    scene.encode_meshes(&mut pass, seconds, false);
                }
            }
            if !particles && let Some((renderer, _)) = &coast_foam {
                renderer.encode(&mut pass);
            }
            if !particles && let Some((renderer, _)) = &water_rings {
                renderer.encode(&mut pass);
            }
            if !particles && !painted_sky && sky.as_ref().is_none_or(|(_, draw)| draw.celestial) {
                if let Some((renderer, _)) = &astronomy {
                    renderer.encode(&mut pass);
                }
                if let Some((renderer, _)) = &sun {
                    renderer.encode(&mut pass, true);
                }
            }
        }
        if let Some((renderer, _)) = &sun {
            renderer.encode(&mut pass, false);
        }
        if let Some((renderer, _)) = &lightning {
            renderer.encode(&mut pass, true);
            renderer.encode(&mut pass, false);
        }
        if let Some((renderer, _)) = &rain {
            renderer.encode(&mut pass);
        }
        if let Some((renderer, _)) = &lamp_flies {
            renderer.encode(&mut pass);
        }
        if let Some((renderer, _)) = &character_splashes {
            renderer.encode(&mut pass);
        }
        Ok(())
    }
    fn encode_meshes(&self, pass: &mut wgpu::RenderPass<'_>, seconds: f32, particles: bool) {
        let instance_count = if let Some(instances) = &self.instances {
            if particles || instances.count == 0 {
                return;
            }
            pass.set_vertex_buffer(1, instances.buffer.slice(..));
            instances.count
        } else {
            1
        };
        pass.set_pipeline(if particles {
            &self.particle_pipeline
        } else {
            &self.pipeline
        });
        for (i, mesh) in self.meshes.iter().enumerate() {
            if mesh.dynamic.as_ref().is_some_and(|(d, _)| d.particle()) != particles {
                continue;
            }
            if mesh
                .dynamic
                .as_ref()
                .is_some_and(|(d, _)| !d.visible(&self.ship_state, seconds))
            {
                continue;
            }
            if mesh
                .ship_node
                .as_deref()
                .is_some_and(|n| self.ship.hidden(n, &self.ship_state, seconds))
            {
                continue;
            }
            if mesh.rigging_culled
                || mesh
                    .rigging
                    .as_ref()
                    .is_some_and(|(rig, _)| matches!(rig,RigMesh::Flag(f) if !f.is_visible()))
            {
                continue;
            }
            pass.set_bind_group(1, &self.textures[mesh.texture], &[]);
            pass.set_bind_group(
                0,
                &self.camera_group,
                &[((i + 1) as u32) * self.pose_stride],
            );
            pass.set_vertex_buffer(0, mesh.vertices.slice(..));
            pass.set_index_buffer(mesh.indices.slice(..), wgpu::IndexFormat::Uint32);
            if mesh.sail.is_some() {
                // SAIL::Realize draws the damaged region with mirror U first.
                if mesh.normal_count < mesh.count {
                    pass.set_pipeline(&self.sail_pipelines[1]);
                    pass.draw_indexed(mesh.normal_count..mesh.count, 0, 0..1);
                }
                if mesh.normal_count > 0 {
                    pass.set_pipeline(&self.sail_pipelines[0]);
                    pass.draw_indexed(0..mesh.normal_count, 0, 0..1);
                }
            } else {
                pass.set_pipeline(if particles {
                    &self.particle_pipeline
                } else {
                    &self.pipeline
                });
                pass.draw_indexed(0..mesh.count, 0, 0..instance_count);
            }
        }
    }
    fn prepare_frame(
        &mut self,
        gpu: &Gpu,
        width: u32,
        height: u32,
        seconds: f32,
        camera: &OrbitCamera,
        wind: SailWind,
    ) -> Result<()> {
        self.sync_particle_profiles(gpu)?;
        let mut uniform = camera.uniform(width, height, seconds)?;
        uniform.light_count[0] = self.point_light_count;
        uniform.point_lights = self.point_lights;
        let base = self.pose_matrix()?;
        let [eye_x, eye_y, eye_z, _] = uniform.eye_time;
        let camera_eye = Vec3::new(eye_x, eye_y, eye_z);
        let wind = self
            .ship_state
            .native_rig
            .as_ref()
            .and_then(|frame| frame.flag_wind)
            .unwrap_or(wind);
        wind.validate()?;
        // Cloth currently accepts horizontal wind only: project the inverse rigid
        // rotation into local XZ, including pitch/roll, rather than subtracting yaw.
        let direction = Vec3::new(wind.direction.sin(), 0.0, wind.direction.cos());
        let inverse_pose = base.inverse();
        let local = inverse_pose.transform_vector3(direction) * wind.speed;
        let local_wind = SailWind {
            direction: local.x.atan2(local.z),
            speed: local.x.hypot(local.z).min(40.0),
        };
        let eye = inverse_pose.transform_point3(camera_eye);
        let distance_squared = camera_eye.distance_squared(base.w_axis.truncate());
        let has_xps = self
            .meshes
            .iter()
            .any(|m| matches!(&m.dynamic,Some((DynamicMesh::Particles(p),_)) if p.style.is_some()));
        let history = if let Some(history) = &self.ship_state.particle_history {
            history.clone()
        } else {
            if has_xps {
                let sample = self.pose.sample(f64::from(seconds));
                let reset = self.particle_history.read()?.last().is_some_and(|s| {
                    s.seconds > sample.seconds || (s.seconds == sample.seconds && *s != sample)
                });
                if reset {
                    self.particle_history = Default::default();
                }
                self.particle_history.record(sample)?;
            }
            self.particle_history.clone()
        };
        let mut particle_vertices = 0usize;
        for mesh in &self.meshes {
            if let Some((dynamic, _)) = &mesh.dynamic
                && dynamic.particle()
            {
                let needed = dynamic.frame_vertex_count(&self.ship_state, seconds)?;
                particle_vertices = particle_vertices
                    .checked_add(needed)
                    .ok_or_else(|| anyhow::anyhow!("particle frame overflow"))?;
                ensure!(
                    particle_vertices <= MAX_PARTICLE_VERTICES,
                    "particle scene exceeds vertex budget"
                );
                ensure!(
                    (needed * std::mem::size_of::<ModelVertex>()) as u64
                        <= gpu.device.limits().max_buffer_size
                        && (needed / 4 * 6 * 4) as u64 <= gpu.device.limits().max_buffer_size,
                    "particle frame exceeds GPU buffer limit"
                );
            }
        }
        for mesh in &mut self.meshes {
            if let Some((dynamic, vertices)) = &mut mesh.dynamic {
                if dynamic.particle() {
                    let needed = dynamic.frame_vertex_count(&self.ship_state, seconds)?;
                    vertices.resize(needed, bytemuck::Zeroable::zeroed());
                    mesh.count = (needed / 4 * 6) as u32;
                    if u64::from(mesh.count) * 4 > mesh.indices.size() {
                        let indices = ParticlePatch::quad_indices(needed / 4);
                        mesh.indices =
                            gpu.device
                                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                    label: Some("Particle instance triangles"),
                                    contents: bytemuck::cast_slice(&indices),
                                    usage: wgpu::BufferUsages::INDEX,
                                });
                    }
                }
                if let DynamicMesh::Character(skin) = dynamic {
                    skin.deform(vertices, self.character_frame)?;
                } else if let DynamicMesh::Particles(patch) = dynamic
                    && patch.style.is_some()
                {
                    patch.deform(
                        vertices,
                        seconds,
                        wind,
                        Vec3::new(
                            uniform.eye_time[0],
                            uniform.eye_time[1],
                            uniform.eye_time[2],
                        ),
                        &self.ship,
                        &self.ship_state,
                        Some(&history),
                    )?;
                } else {
                    dynamic.deform(
                        vertices,
                        seconds,
                        local_wind,
                        eye,
                        &self.ship,
                        &self.ship_state,
                    )?;
                }
                let bytes = bytemuck::cast_slice(vertices);
                if bytes.len() as u64 > mesh.vertices.size() {
                    mesh.vertices =
                        gpu.device
                            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                                label: Some("Particle instance vertices"),
                                contents: bytes,
                                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                            });
                } else if !bytes.is_empty() {
                    gpu.queue.write_buffer(&mesh.vertices, 0, bytes);
                }
            }
        }
        for (index, mesh) in self.meshes.iter_mut().enumerate() {
            if let Some((patch, vertices)) = &mut mesh.sail {
                let mask = self.ship_state.sail_holes.get(&index).copied().unwrap_or(0);
                if let Some(topology) = self
                    .ship_state
                    .native_rig
                    .as_ref()
                    .and_then(|r| r.cloth_indices.get(&index))
                {
                    let indices = topology.packed()?;
                    ensure!(
                        (indices.len() * 4) as u64 <= mesh.indices.size(),
                        "native topology exceeds persistent index buffer"
                    );
                    mesh.normal_count = topology.normal_count;
                    mesh.count = indices.len() as u32;
                    mesh.native_topology = true;
                    gpu.queue
                        .write_buffer(&mesh.indices, 0, bytemuck::cast_slice(&indices));
                } else if mask != mesh.damage_mask || mesh.native_topology {
                    let topology = patch.original_indices(mask);
                    mesh.count = topology.indices.len() as u32;
                    mesh.native_topology = false;
                    mesh.normal_count = topology.normal_count;
                    mesh.damage_mask = mask;
                    gpu.queue.write_buffer(
                        &mesh.indices,
                        0,
                        bytemuck::cast_slice(&topology.indices),
                    );
                }
                if let Some(native) = self
                    .ship_state
                    .native_rig
                    .as_ref()
                    .and_then(|r| r.cloth.get(&index))
                {
                    patch.deform_native_vertices(vertices, native)?;
                } else if self.native_sail_geometry {
                    patch.deform_native_geometry(vertices, mask)?;
                } else {
                    patch.deform_with_damage(
                        vertices,
                        local_wind,
                        seconds,
                        self.ship_state
                            .native_rig
                            .as_ref()
                            .and_then(|r| r.sails.get(&index).copied())
                            .unwrap_or(self.rig.deployed(patch.tier) as f32),
                        mask,
                    )?;
                }
                gpu.queue
                    .write_buffer(&mesh.vertices, 0, bytemuck::cast_slice(vertices));
            }
        }
        if self.size != (width, height) {
            self.depth = depth_view(&gpu.device, width, height);
            self.size = (width, height);
        }
        for (index, mesh) in self.meshes.iter_mut().enumerate() {
            if let Some((rigging, vertices)) = &mut mesh.rigging {
                if let RigMesh::Flag(flag) = rigging
                    && let Some(texture) = self
                        .ship_state
                        .native_rig
                        .as_ref()
                        .and_then(|r| r.flags.get(&index))
                {
                    flag.set_texture(*texture)?;
                }
                let native_shroud = matches!(rigging, RigMesh::NativeShroud(_));
                mesh.rigging_culled = !rigging
                    .visible_from(distance_squared, storm_sim::sail_lod::VERTICAL_FOV)
                    || (native_shroud
                        && self
                            .ship_state
                            .native_rig
                            .as_ref()
                            .is_some_and(|frame| frame.removed_shrouds.contains(&index)));
                if mesh.rigging_culled || native_shroud {
                    continue;
                }
                rigging.deform_with_frame(
                    vertices,
                    local_wind,
                    seconds,
                    self.rig,
                    self.ship_state.native_rig.as_deref(),
                )?;
                rigging.follow_damage(vertices, &self.ship, &self.ship_state, seconds);
                gpu.queue
                    .write_buffer(&mesh.vertices, 0, bytemuck::cast_slice(vertices));
            }
        }
        gpu.queue
            .write_buffer(&self.camera_buffer, 0, bytemuck::bytes_of(&uniform));
        gpu.queue.write_buffer(
            &self.wave_buffer,
            0,
            bytemuck::bytes_of(&WaveUniform::from(self.waves)),
        );
        let sea_uniform = if let Some(surface) = &self.native_sea {
            gpu.queue.write_buffer(
                &self.sea_map_buffer,
                0,
                bytemuck::cast_slice(surface.maps()),
            );
            native_sea::Uniform::from(surface)
        } else {
            native_sea::Uniform::default()
        };
        gpu.queue.write_buffer(
            &self.sea_uniform_buffer,
            0,
            bytemuck::bytes_of(&sea_uniform),
        );
        self.pose_bytes[..OBJECT_BYTES].copy_from_slice(bytemuck::bytes_of(
            &ObjectUniform::new(base, 0, false, self.ambient, self.uv_offset)
                .native_normals(self.model_root.is_some()),
        ));
        for (i, mesh) in self.meshes.iter().enumerate() {
            let transform = mesh
                .ship_node
                .as_deref()
                .and_then(|n| self.ship.transform(n, &self.ship_state, seconds))
                .unwrap_or_default();
            let offset = (i + 1) * self.pose_stride as usize;
            self.pose_bytes[offset..offset + OBJECT_BYTES].copy_from_slice(bytemuck::bytes_of(
                &ObjectUniform::new(
                    if matches!(&mesh.dynamic,Some((DynamicMesh::Particles(p),_)) if p.style.is_some()) {Mat4::IDENTITY} else {base * transform},
                    self.ship_state.sail_holes.get(&i).copied().unwrap_or(0),
                    mesh.sail.as_ref().is_some_and(|(p, _)| p.is_triangle()),
                    self.ambient,
                    self.uv_offset,
                ).native_normals(self.model_root.is_some())
                    .baked_lighting(mesh.lighting)
                    .environment_reflection(mesh.environment_reflection)
                    .character_opacity(self.character_opacity),
            ));
        }
        gpu.queue
            .write_buffer(&self.pose_buffer, 0, &self.pose_bytes);
        Ok(())
    }
}

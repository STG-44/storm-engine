use super::{Gpu, OrbitCamera, opaque_depth, upload_texture};
use anyhow::{Result, ensure};
use glam::{Mat4, Vec3};
use std::{
    collections::BTreeMap,
    ops::Range,
    rc::{Rc, Weak},
};
use storm_formats::texture::Texture;
use storm_sim::{
    coast_foam::{MAX_DRAW_VERTICES, Strip},
    sea::Surface,
    ship_rocking::SeaSurface,
};

#[derive(Clone)]
pub struct CoastFoamDraw {
    pub texture: Rc<Texture>,
    pub strip: Strip,
    pub height: f32,
    pub max_distance: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SurfaceOverlayVertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub alpha: f32,
}

#[derive(Clone)]
pub struct WaterRingsDraw {
    pub texture: Rc<Texture>,
    /// One contiguous 3x3 native grid per ring.
    pub vertices: Rc<[SurfaceOverlayVertex]>,
}

struct Batch {
    texture: usize,
    indices: Range<u32>,
    vertex: i32,
}

struct SurfaceOverlay {
    pipeline: wgpu::RenderPipeline,
    camera: wgpu::Buffer,
    view: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    textures: BTreeMap<usize, (Weak<Texture>, wgpu::BindGroup)>,
    vertices: Option<wgpu::Buffer>,
    indices: Option<wgpu::Buffer>,
    batches: Vec<Batch>,
}

impl SurfaceOverlay {
    fn new(
        gpu: &Gpu,
        format: wgpu::TextureFormat,
        fragment: &str,
        primitive: wgpu::PrimitiveState,
    ) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("../coast_foam.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Water surface overlay"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<SurfaceOverlayVertex>() as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2, 2 => Float32],
                })],
                compilation_options: Default::default(),
            },
            primitive,
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..opaque_depth()
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fragment),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let camera = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Water overlay view projection"),
            size: 64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Water overlay view"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: camera.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            camera,
            view,
            sampler,
            textures: BTreeMap::new(),
            vertices: None,
            indices: None,
            batches: Vec::new(),
        }
    }

    fn begin(&mut self) {
        self.batches.clear();
        self.textures
            .retain(|_, (source, _)| source.strong_count() != 0);
    }

    fn texture(&mut self, gpu: &Gpu, texture: &Rc<Texture>) -> Result<usize> {
        let key = Rc::as_ptr(texture) as usize;
        if let std::collections::btree_map::Entry::Vacant(entry) = self.textures.entry(key) {
            let view = upload_texture(gpu, texture)?;
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Water overlay material"),
                layout: &self.pipeline.get_bind_group_layout(1),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            entry.insert((Rc::downgrade(texture), group));
        }
        Ok(key)
    }

    fn upload(
        &mut self,
        gpu: &Gpu,
        native_projection: Mat4,
        vertices: &[SurfaceOverlayVertex],
        indices: &[u16],
    ) -> Result<()> {
        gpu.queue.write_buffer(
            &self.camera,
            0,
            bytemuck::bytes_of(&native_projection.to_cols_array_2d()),
        );
        upload(
            gpu,
            &mut self.vertices,
            wgpu::BufferUsages::VERTEX,
            bytemuck::cast_slice(vertices),
        )?;
        upload(
            gpu,
            &mut self.indices,
            wgpu::BufferUsages::INDEX,
            bytemuck::cast_slice(indices),
        )
    }

    fn encode(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let (Some(vertices), Some(indices)) = (&self.vertices, &self.indices) {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.view, &[]);
            pass.set_vertex_buffer(0, vertices.slice(..));
            pass.set_index_buffer(indices.slice(..), wgpu::IndexFormat::Uint16);
            for batch in &self.batches {
                pass.set_bind_group(1, &self.textures[&batch.texture].1, &[]);
                pass.draw_indexed(batch.indices.clone(), batch.vertex, 0..1);
            }
        }
    }
}

pub struct CoastFoamRenderer(SurfaceOverlay);

impl CoastFoamRenderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        Self(SurfaceOverlay::new(
            gpu,
            format,
            "fragment",
            Default::default(),
        ))
    }

    pub(super) fn prepare(
        &mut self,
        gpu: &Gpu,
        size: [u32; 2],
        seconds: f32,
        camera: &OrbitCamera,
        draws: &[CoastFoamDraw],
        mut sea: Surface,
    ) -> Result<()> {
        let view = camera.uniform(size[0], size[1], seconds)?;
        let eye = Vec3::from_slice(&view.eye_time[..3]);
        let native_projection = Mat4::from_cols_array_2d(&view.view_projection)
            * Mat4::from_scale(Vec3::new(1.0, 1.0, -1.0));
        self.0.begin();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for draw in draws {
            if !visible(draw, eye, native_projection) {
                continue;
            }
            let layers = draw.strip.layers(draw.height, |x, z| sea.wave_xz(x, z))?;
            if layers.is_empty() {
                continue;
            }
            let first = indices.len() as u32;
            indices.extend(draw.strip.layout().indices.iter().copied());
            let indices = first..indices.len() as u32;
            let key = self.0.texture(gpu, &draw.texture)?;
            for layer in layers {
                ensure!(
                    layer.len() <= MAX_DRAW_VERTICES - vertices.len(),
                    "coastal foam frame vertex budget"
                );
                self.0.batches.push(Batch {
                    texture: key,
                    indices: indices.clone(),
                    vertex: vertices.len() as i32,
                });
                vertices.extend(layer.iter().map(|vertex| SurfaceOverlayVertex {
                    position: vertex.position,
                    uv: vertex.uv,
                    alpha: f32::from(vertex.alpha) / 255.0,
                }));
            }
        }
        self.0.upload(gpu, native_projection, &vertices, &indices)
    }

    pub(super) fn encode(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.0.encode(pass);
    }
}

pub struct WaterRingRenderer(SurfaceOverlay);

impl WaterRingRenderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        Self(SurfaceOverlay::new(
            gpu,
            format,
            "ring_fragment",
            wgpu::PrimitiveState {
                front_face: wgpu::FrontFace::Cw,
                cull_mode: Some(wgpu::Face::Back),
                ..Default::default()
            },
        ))
    }

    pub(super) fn prepare(
        &mut self,
        gpu: &Gpu,
        size: [u32; 2],
        seconds: f32,
        camera: &OrbitCamera,
        draws: &[WaterRingsDraw],
    ) -> Result<()> {
        const GRID: [u16; 24] = [
            0, 3, 4, 0, 4, 1, 1, 4, 5, 1, 5, 2, 3, 6, 7, 3, 7, 4, 4, 7, 8, 4, 8, 5,
        ];
        let view = camera.uniform(size[0], size[1], seconds)?;
        let projection = Mat4::from_cols_array_2d(&view.view_projection)
            * Mat4::from_scale(Vec3::new(1.0, 1.0, -1.0));
        self.0.begin();
        let mut vertices = Vec::new();
        let mut indices = Vec::new();
        for draw in draws {
            let count = draw.vertices.len();
            ensure!(
                count.is_multiple_of(9) && count <= 25 * 9,
                "invalid water ring grids"
            );
            ensure!(
                count <= MAX_DRAW_VERTICES - vertices.len(),
                "water ring frame vertex budget"
            );
            let first = indices.len() as u32;
            for start in (0..count as u16).step_by(9) {
                indices.extend(GRID.iter().map(|index| start + index));
            }
            let texture = self.0.texture(gpu, &draw.texture)?;
            self.0.batches.push(Batch {
                texture,
                indices: first..indices.len() as u32,
                vertex: vertices.len() as i32,
            });
            vertices.extend_from_slice(&draw.vertices);
        }
        self.0.upload(gpu, projection, &vertices, &indices)
    }

    pub(super) fn encode(&self, pass: &mut wgpu::RenderPass<'_>) {
        self.0.encode(pass);
    }
}

fn visible(draw: &CoastFoamDraw, eye: Vec3, projection: Mat4) -> bool {
    let layout = draw.strip.layout();
    let [x, z] = layout.origin;
    if eye.distance(Vec3::new(x, 0.0, -z)) > draw.max_distance {
        return false;
    }
    let mut outside = [true; 4];
    for &[x, z] in layout.boundary.iter() {
        let p = projection * Vec3::new(x, 0.0, z).extend(1.0);
        let planes = [p.w + p.x, p.w - p.x, p.w + p.y, p.w - p.y];
        for (outside, distance) in outside.iter_mut().zip(planes) {
            *outside &= distance < 0.0;
        }
    }
    !outside.into_iter().any(|plane| plane)
}

fn upload(
    gpu: &Gpu,
    slot: &mut Option<wgpu::Buffer>,
    usage: wgpu::BufferUsages,
    bytes: &[u8],
) -> Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let size = (bytes.len() as u64).next_power_of_two();
    ensure!(
        size <= gpu.device.limits().max_buffer_size,
        "water overlay GPU buffer limit"
    );
    if slot.as_ref().is_none_or(|buffer| buffer.size() < size) {
        *slot = Some(gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Water overlay geometry"),
            size,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }));
    }
    if let Some(buffer) = slot {
        gpu.queue.write_buffer(buffer, 0, bytes);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        create_instance,
        model::{Atmosphere, ModelScene, OceanRenderer},
        render_offscreen_with,
    };
    use std::sync::Arc;
    use storm_sim::sea::{Frames, Parameters, Sea};

    #[test]
    #[ignore = "requires a native GPU or software Vulkan"]
    fn water_rings_blend_the_atlas_above_the_sea_and_respect_its_depth() -> Result<()> {
        let instance = create_instance(wgpu::Backends::PRIMARY)?;
        let gpu = pollster::block_on(Gpu::request(&instance, None))?;
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let mut ocean = OceanRenderer::new(&gpu, format);
        let mut renderer = WaterRingRenderer::new(&gpu, format);
        let camera = OrbitCamera::from_bounds(Vec3::ZERO, 3.0);
        let sea = Sea::new(
            Arc::new(Frames::fixture()),
            Parameters {
                amplitude: [0.0; 2],
                ..Parameters::default()
            },
        )?;
        let mut tx = [0u32, 4, 1, 1, 21, 16].map(u32::to_le_bytes).concat();
        tx.extend([
            0, 0, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255, 0, 255, 0, 255,
        ]);
        let texture = Rc::new(Texture::read(&tx)?);
        let size = [101, 71];
        let mut capture = |elevation: f32, opacity: f32| {
            let vertices = (0..9)
                .map(|index| {
                    let col = (index % 3) as f32;
                    let row = (index / 3) as f32;
                    SurfaceOverlayVertex {
                        position: [col - 1.0, elevation, row - 1.0],
                        uv: [col * 0.25, row * 0.5],
                        alpha: opacity,
                    }
                })
                .collect::<Vec<_>>();
            let draws = [WaterRingsDraw {
                texture: texture.clone(),
                vertices: vertices.into(),
            }];
            render_offscreen_with(&gpu, size[0], size[1], 0.0, |encoder, target| {
                ModelScene::draw_configured_with_atmosphere(
                    &mut [],
                    &gpu,
                    encoder,
                    target,
                    size,
                    0.0,
                    &camera,
                    Some((&mut ocean, sea.surface())),
                    Atmosphere {
                        water_rings: Some((&mut renderer, &draws)),
                        ..Atmosphere::default()
                    },
                )
            })
        };
        let transparent = capture(0.01, 0.0)?;
        let submerged = capture(-0.2, 0.2)?;
        assert_eq!(transparent.rgba, submerged.rgba);
        let above = capture(0.01, 0.2)?;
        let center = ((size[1] / 2) * size[0] + size[0] / 2) as usize * 4;
        let original = &transparent.rgba[center..center + 4];
        let ring = &above.rgba[center..center + 4];
        assert!(
            ring[0] > original[0] + 20,
            "original={original:?}, ring={ring:?}"
        );
        assert!(
            ring[1] <= original[1],
            "original={original:?}, ring={ring:?}"
        );
        assert_eq!(&transparent.rgba[..4], &above.rgba[..4]);
        Ok(())
    }
}

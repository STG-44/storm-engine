use super::{Gpu, OrbitCamera, depth_view, opaque_depth, upload_texture};
use anyhow::{Result, ensure};
use glam::Mat4;
use std::rc::{Rc, Weak};
use storm_formats::texture::Texture;

#[derive(Clone)]
pub struct LampFlyDraw {
    pub texture: Rc<Texture>,
    pub sprites: Rc<[LampFly]>,
}

#[derive(Clone, Copy, Debug)]
pub struct LampFly {
    /// Original Storm world coordinates.
    pub position: [f32; 3],
    pub angle: f32,
    /// Column in the original four-frame atlas.
    pub frame: u8,
    /// Original diffuse shade byte normalized to 0..=1.
    pub shade: f32,
    /// Original diffuse alpha byte normalized to 0..=1.
    pub alpha: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    position_angle: [f32; 4],
    shade_alpha_u: [f32; 3],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct View {
    projection: [[f32; 4]; 4],
    right: [f32; 4],
    up: [f32; 4],
}

pub struct LampFlyRenderer {
    pipeline: wgpu::RenderPipeline,
    view: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    texture: Option<(Weak<Texture>, wgpu::BindGroup)>,
    instances: Vec<Instance>,
    buffer: Option<wgpu::Buffer>,
    depth: Option<([u32; 2], wgpu::TextureView)>,
}

impl LampFlyRenderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("../lamp_flies.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Lamp flies"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x3],
                })],
                compilation_options: Default::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                depth_write_enabled: Some(false),
                ..opaque_depth()
            }),
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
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
        let view = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Lamp fly camera"),
            size: size_of::<View>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Lamp fly camera"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: view.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Lamp fly atlas"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Self {
            pipeline,
            view,
            view_group,
            sampler,
            texture: None,
            instances: Vec::new(),
            buffer: None,
            depth: None,
        }
    }

    pub(super) fn prepare(
        &mut self,
        gpu: &Gpu,
        size: [u32; 2],
        seconds: f32,
        camera: &OrbitCamera,
        draw: &LampFlyDraw,
        standalone: bool,
    ) -> Result<()> {
        let projection = camera.uniform(size[0], size[1], seconds)?.view_projection;
        if standalone && self.depth.as_ref().is_none_or(|(old, _)| *old != size) {
            self.depth = Some((size, depth_view(&gpu.device, size[0], size[1])));
        }
        self.instances.clear();
        if draw.sprites.is_empty() {
            return Ok(());
        }
        let count = draw.sprites.len() as u64;
        let stride = size_of::<Instance>() as u64;
        let limit = (gpu.device.limits().max_buffer_size / stride).min(u64::from(u32::MAX));
        ensure!(count <= limit, "lamp fly instance limit");
        let rows = Mat4::from_cols_array_2d(&projection).transpose();
        // Original quads span 0.03 world units in the camera's plane.
        let axes = [rows.x_axis, rows.y_axis]
            .map(|row| (0.015 * row.truncate().normalize()).extend(0.0).to_array());
        let view = View {
            projection,
            right: axes[0],
            up: axes[1],
        };
        self.instances.reserve(draw.sprites.len());
        for sprite in draw.sprites.iter() {
            let [x, y, z] = sprite.position;
            let position_angle = [x, y, -z, sprite.angle];
            ensure!(
                position_angle.iter().all(|value| value.is_finite())
                    && (0.0..=1.0).contains(&sprite.shade)
                    && (0.0..=1.0).contains(&sprite.alpha)
                    && sprite.frame < 4,
                "invalid lamp fly sprite"
            );
            self.instances.push(Instance {
                position_angle,
                shade_alpha_u: [sprite.shade, sprite.alpha, 0.25 * f32::from(sprite.frame)],
            });
        }
        gpu.queue
            .write_buffer(&self.view, 0, bytemuck::bytes_of(&view));
        let bytes = count * stride;
        let buffer = if let Some(buffer) = self.buffer.as_ref().filter(|b| b.size() >= bytes) {
            buffer
        } else {
            self.buffer
                .insert(gpu.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("Lamp fly sprites"),
                    size: count.next_power_of_two().min(limit) * stride,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }))
        };
        gpu.queue
            .write_buffer(buffer, 0, bytemuck::cast_slice(&self.instances));
        if !self
            .texture
            .as_ref()
            .is_some_and(|(source, _)| source.ptr_eq(&Rc::downgrade(&draw.texture)))
        {
            let texture = upload_texture(gpu, &draw.texture)?;
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("Lamp fly atlas"),
                layout: &self.pipeline.get_bind_group_layout(1),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&texture),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.texture = Some((Rc::downgrade(&draw.texture), group));
        }
        Ok(())
    }

    pub(super) fn depth(&self) -> Option<&wgpu::TextureView> {
        self.depth.as_ref().map(|(_, view)| view)
    }

    pub(super) fn encode(&self, pass: &mut wgpu::RenderPass<'_>) {
        if !self.instances.is_empty()
            && let (Some(buffer), Some((_, texture))) = (&self.buffer, &self.texture)
        {
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.view_group, &[]);
            pass.set_bind_group(1, texture, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..4, 0..self.instances.len() as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::Atmosphere, *};
    use crate::{create_instance, model::ModelScene, render_offscreen_with};

    #[test]
    #[ignore = "requires a native GPU or software Vulkan"]
    fn lamp_flies_use_atlas_alpha_and_share_scene_depth() -> Result<()> {
        let instance = create_instance(wgpu::Backends::PRIMARY)?;
        let gpu = pollster::block_on(Gpu::request(&instance, None))?;
        let size = [128, 128];
        let camera = OrbitCamera::from_native_view(
            [0.0; 3],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            1.0,
            [0.01, 10.0],
        )?;
        let mut tx = [0u32, 16, 4, 1, 21, 256].map(u32::to_le_bytes).concat();
        for _ in 0..4 {
            for alpha in [0, 128, 255, 255] {
                for _ in 0..4 {
                    tx.extend([0, 0, 255, alpha]);
                }
            }
        }
        let foreground = LampFly {
            position: [0.0, 0.0, 0.75],
            angle: 0.3,
            frame: 1,
            shade: 1.0,
            alpha: 1.0,
        };
        let draw = LampFlyDraw {
            texture: Rc::new(Texture::read(&tx)?),
            sprites: Rc::from([
                foreground,
                LampFly {
                    position: [0.0, 0.0, 1.0],
                    frame: 2,
                    shade: 0.0,
                    alpha: 0.5,
                    ..foreground
                },
                LampFly {
                    position: [0.12, 0.0, 0.75],
                    frame: 0,
                    ..foreground
                },
                LampFly {
                    position: [-0.12, 0.0, 0.75],
                    frame: 3,
                    shade: 0.5,
                    ..foreground
                },
            ]),
        };
        let mut renderer = LampFlyRenderer::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb);
        let frame = render_offscreen_with(&gpu, size[0], size[1], 0.0, |encoder, target| {
            ModelScene::draw_configured_with_atmosphere(
                &mut [],
                &gpu,
                encoder,
                target,
                size,
                0.0,
                &camera,
                None,
                Atmosphere {
                    lamp_flies: Some((&mut renderer, &draw)),
                    ..Atmosphere::default()
                },
            )
        })?;
        let center = 4 * (64 * size[0] as usize + 64);
        let [r, g, b, a] = frame.rgba[center..][..4].try_into().unwrap();
        // Half-opaque white receives a half-opaque black fly behind it, yielding
        // 0.25 linear light. The red atlas contributes only opacity.
        assert!((134..=140).contains(&r));
        assert_eq!([g, b, a], [r, r, 255]);
        assert!(
            frame
                .rgba
                .chunks_exact(4)
                .any(|p| p == [128, 128, 128, 255])
        );
        assert!(frame.rgba.chunks_exact(4).filter(|p| p[0] > 0).count() < 65);

        let occluded = render_offscreen_with(&gpu, size[0], size[1], 0.0, |encoder, target| {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Opaque foreground"),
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
                    view: renderer.depth().unwrap(),
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(0.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            renderer.encode(&mut pass);
            Ok(())
        })?;
        assert!(occluded.rgba.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
        Ok(())
    }
}

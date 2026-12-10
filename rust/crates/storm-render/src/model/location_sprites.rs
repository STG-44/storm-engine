use super::{Gpu, OrbitCamera, depth_view, opaque_depth, upload_texture};
use anyhow::{Result, ensure};
use glam::Mat4;
use std::rc::{Rc, Weak};
use storm_formats::texture::Texture;

#[derive(Clone)]
pub struct LocationSpriteDraw {
    pub texture: Rc<Texture>,
    pub sprites: Rc<[LocationSprite]>,
    pub material: LocationSpriteMaterial,
}

#[derive(Clone, Copy)]
pub enum LocationSpriteMaterial {
    LampFly,
    Splash { fog: Option<LocationSpriteFog> },
}

#[derive(Clone, Copy)]
pub struct LocationSpriteFog {
    pub color: [u8; 3],
    pub density: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct LocationSprite {
    /// Original Storm world coordinates.
    pub position: [f32; 3],
    pub angle: f32,
    pub size: f32,
    /// Column in the original texture.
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
    shade_alpha_column_size: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct View {
    projection: [[f32; 4]; 4],
    right: [f32; 4],
    up: [f32; 4],
    fog: [f32; 4],
    material: [f32; 4],
}

pub struct LocationSpriteRenderer {
    pipeline: wgpu::RenderPipeline,
    view: wgpu::Buffer,
    view_group: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    texture: Option<(Weak<Texture>, wgpu::BindGroup)>,
    instances: Vec<Instance>,
    buffer: Option<wgpu::Buffer>,
    depth: Option<([u32; 2], wgpu::TextureView)>,
}

impl LocationSpriteRenderer {
    pub fn new(gpu: &Gpu, format: wgpu::TextureFormat) -> Self {
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::include_wgsl!("../location_sprites.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Location sprites"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Instance>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4],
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
            label: Some("Location sprite camera"),
            size: size_of::<View>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Location sprite camera"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: view.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Location sprite atlas"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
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
        draw: &LocationSpriteDraw,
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
        ensure!(count <= limit, "location sprite instance limit");
        let rows = Mat4::from_cols_array_2d(&projection).transpose();
        let axes =
            [rows.x_axis, rows.y_axis].map(|row| row.truncate().normalize().extend(0.0).to_array());
        let (columns, splash, fog) = match draw.material {
            LocationSpriteMaterial::LampFly => (4, 0.0, None),
            LocationSpriteMaterial::Splash { fog } => (1, 1.0, fog),
        };
        let fog = fog.map_or([0.0; 4], |fog| {
            let [r, g, b] = fog.color.map(|component| f32::from(component) / 255.0);
            [r, g, b, fog.density.max(0.0)]
        });
        let view = View {
            projection,
            right: axes[0],
            up: axes[1],
            fog,
            material: [1.0 / f32::from(columns), splash, 0.0, 0.0],
        };
        self.instances.reserve(draw.sprites.len());
        for sprite in draw.sprites.iter() {
            let [x, y, z] = sprite.position;
            let position_angle = [x, y, -z, sprite.angle];
            ensure!(
                position_angle.iter().all(|value| value.is_finite())
                    && (0.0..=1.0).contains(&sprite.shade)
                    && (0.0..=1.0).contains(&sprite.alpha)
                    && sprite.size.is_finite()
                    && sprite.size > 0.0
                    && sprite.frame < columns,
                "invalid location sprite"
            );
            self.instances.push(Instance {
                position_angle,
                shade_alpha_column_size: [
                    sprite.shade,
                    sprite.alpha,
                    f32::from(sprite.frame),
                    sprite.size,
                ],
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
                    label: Some("Location sprite sprites"),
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
                label: Some("Location sprite atlas"),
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
    fn character_splashes_use_texture_color_and_depth_fog() -> Result<()> {
        let instance = create_instance(wgpu::Backends::PRIMARY)?;
        let gpu = pollster::block_on(Gpu::request(&instance, None))?;
        let camera = OrbitCamera::from_native_view(
            [0.0; 3],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            1.0,
            [0.01, 10.0],
        )?;
        let mut tx = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
        tx.extend([0, 0, 255, 128]);
        let mut draw = LocationSpriteDraw {
            texture: Rc::new(Texture::read(&tx)?),
            sprites: Rc::from([LocationSprite {
                position: [0.0, 0.0, 2.0],
                angle: 0.0,
                size: 1.0,
                frame: 0,
                shade: 1.0,
                alpha: 0.5,
            }]),
            material: LocationSpriteMaterial::Splash { fog: None },
        };
        let mut renderer = LocationSpriteRenderer::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb);
        let mut render = |draw: &LocationSpriteDraw| {
            render_offscreen_with(&gpu, 64, 64, 0.0, |encoder, target| {
                ModelScene::draw_configured_with_atmosphere(
                    &mut [],
                    &gpu,
                    encoder,
                    target,
                    [64, 64],
                    0.0,
                    &camera,
                    None,
                    Atmosphere {
                        character_splashes: Some((&mut renderer, draw)),
                        ..Atmosphere::default()
                    },
                )
            })
        };
        let center = 4 * (32 * 64 + 32);
        let unlit = render(&draw)?;
        assert!((134..=140).contains(&unlit.rgba[center]));
        assert_eq!(&unlit.rgba[center + 1..center + 4], [0, 0, 255]);
        draw.material = LocationSpriteMaterial::Splash {
            fog: Some(LocationSpriteFog {
                color: [0, 0, 255],
                density: 2.0f32.ln() / 2.0,
            }),
        };
        let fogged = render(&draw)?;
        let [r, g, b, a] = fogged.rgba[center..][..4].try_into().unwrap();
        assert!((97..=102).contains(&r) && (97..=102).contains(&b));
        assert_eq!([g, a], [0, 255]);
        Ok(())
    }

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
        let foreground = LocationSprite {
            position: [0.0, 0.0, 0.75],
            angle: 0.3,
            size: 0.03,
            frame: 1,
            shade: 1.0,
            alpha: 1.0,
        };
        let draw = LocationSpriteDraw {
            texture: Rc::new(Texture::read(&tx)?),
            material: LocationSpriteMaterial::LampFly,
            sprites: Rc::from([
                foreground,
                LocationSprite {
                    position: [0.0, 0.0, 1.0],
                    frame: 2,
                    shade: 0.0,
                    alpha: 0.5,
                    ..foreground
                },
                LocationSprite {
                    position: [0.12, 0.0, 0.75],
                    frame: 0,
                    ..foreground
                },
                LocationSprite {
                    position: [-0.12, 0.0, 0.75],
                    frame: 3,
                    shade: 0.5,
                    ..foreground
                },
            ]),
        };
        let mut renderer = LocationSpriteRenderer::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb);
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
        let [x, y, z] = draw.sprites[3].position;
        let projection =
            Mat4::from_cols_array_2d(&camera.uniform(size[0], size[1], 0.0)?.view_projection);
        let ndc = projection.project_point3(glam::Vec3::new(x, y, -z));
        let x = ((0.5 + ndc.x * 0.5) * size[0] as f32) as usize;
        let y = ((0.5 - ndc.y * 0.5) * size[1] as f32) as usize;
        let gray = 4 * (y * size[0] as usize + x);
        let [r, g, b, a] = frame.rgba[gray..][..4].try_into().unwrap();
        // The shaded fly stays gray and retains half-intensity across sRGB backends.
        assert!((126..=130).contains(&r), "unexpected fly shade {r}");
        assert_eq!([g, b, a], [r, r, 255]);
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

use crate::Gpu;
use std::sync::{Arc, Weak};
use storm_sim::sea::{Bump, BumpVolume, FRAMES, SIDE};

pub(super) struct BumpBinding {
    pub layout: wgpu::BindGroupLayout,
    pub group: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    uniform: wgpu::Buffer,
    source: Weak<BumpVolume>,
}

impl BumpBinding {
    pub fn new(gpu: &Gpu) -> Self {
        let device = &gpu.device;
        let visibility = wgpu::ShaderStages::FRAGMENT;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("SEA bump volume bindings"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D3,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("SEA repeating bump sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SEA bump phase and scale"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let empty = volume_texture(gpu, None);
        let group = bind(gpu, &layout, &empty, &sampler, &uniform);
        Self {
            layout,
            group,
            sampler,
            uniform,
            source: Weak::new(),
        }
    }

    pub fn prepare(&mut self, gpu: &Gpu, bump: Option<&Bump>) {
        let fields = bump.map_or([0.0; 4], |bump| {
            let volume = bump.volume();
            let source = Arc::downgrade(volume);
            if !self.source.ptr_eq(&source) {
                let texture = volume_texture(gpu, Some(volume));
                self.group = bind(gpu, &self.layout, &texture, &self.sampler, &self.uniform);
                self.source = source;
            }
            [
                bump.scale,
                bump.phase,
                1.0,
                f32::from(u8::from(bump.simple)),
            ]
        });
        gpu.queue
            .write_buffer(&self.uniform, 0, bytemuck::bytes_of(&fields));
    }
}

fn volume_texture(gpu: &Gpu, volume: Option<&BumpVolume>) -> wgpu::TextureView {
    let [side, depth] = if volume.is_some() {
        [SIDE as u32, FRAMES as u32]
    } else {
        [1, 1]
    };
    let size = wgpu::Extent3d {
        width: side,
        height: side,
        depth_or_array_layers: depth,
    };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("SEA animated bump normal volume"),
        size,
        mip_level_count: volume.map_or(1, |volume| volume.mips.len() as u32),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if let Some(volume) = volume {
        for (level, bytes) in volume.mips.iter().enumerate() {
            let level = level as u32;
            let side = side >> level;
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(side * 4),
                    rows_per_image: Some(side),
                },
                wgpu::Extent3d {
                    width: side,
                    height: side,
                    depth_or_array_layers: depth >> level,
                },
            );
        }
    }
    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn bind(
    gpu: &Gpu,
    layout: &wgpu::BindGroupLayout,
    volume: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    uniform: &wgpu::Buffer,
) -> wgpu::BindGroup {
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("SEA bump volume"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(volume),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: uniform.as_entire_binding(),
            },
        ],
    })
}

use super::*;

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn character_item_uses_base_alpha_to_blend_view_dependent_reflections() -> Result<()> {
    let mut asset = ModelAsset::sail_demo()?;
    let mut base = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
    base.extend([0, 255, 0, 0]);
    asset.textures[0] = storm_formats::texture::Texture::read(&base)?;
    let mut environment = [storm_formats::TxHeader::CUBEMAP, 1, 1, 1, 21, 4]
        .map(u32::to_le_bytes)
        .concat();
    // TX stores +Z first (blue) and -Z third (red).
    for [b, g, r] in [[255, 0, 0], [0; 3], [0, 0, 255], [0; 3], [0; 3], [0; 3]] {
        environment.extend([b, g, r, 255]);
    }
    asset
        .environment_maps
        .push(CubeTexture::read(&environment)?);
    asset.meshes = vec![assets::Mesh {
        lighting: None,
        environment_map: Some(0),
        ship_node: None,
        dynamic: None,
        vertices: [[-1.0, -1.0, 0.0], [0.0, 1.0, 0.0], [1.0, -1.0, 0.0]]
            .map(|position| ModelVertex {
                position,
                normal: [0.0, 0.0, 1.0],
                uv: [0.5; 2],
                uv1: [0.5; 2],
                color: [1.0; 4],
            })
            .into(),
        indices: vec![0, 1, 2],
        texture: 0,
        sail: None,
        rigging: None,
    }];
    let instance = crate::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(Gpu::request(&instance, None))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let render = |mut scene: ModelScene, eye_z| -> Result<[u8; 4]> {
        scene.set_native_model_matrix(Some(Mat4::IDENTITY.to_cols_array()))?;
        let camera = OrbitCamera::from_native_view(
            [0.0, 0.0, eye_z],
            [0.0; 3],
            [0.0, 1.0, 0.0],
            1.3,
            [0.1, 50.0],
        )?;
        let image = crate::render_models_offscreen(&gpu, &mut [scene], &camera, 192, 108, 0.0)?;
        let center = (54 * 192 + 96) * 4;
        Ok(image.rgba[center..center + 4].try_into().unwrap())
    };
    let render_item =
        |asset: &ModelAsset, eye_z| render(ModelScene::character_item(&gpu, format, asset)?, eye_z);

    let green = [0, 255, 0, 255];
    assert_ne!(render(ModelScene::new(&gpu, format, &asset)?, -4.0)?, green);
    assert_eq!(render_item(&asset, -4.0)?, green);

    asset.textures[0].mips[0].rgba[3] = 128;
    let [r, g, b, a] = render_item(&asset, -4.0)?;
    assert!(
        r > 100 && (125..=129).contains(&g) && b < 25,
        "{r}, {g}, {b}"
    );
    assert_eq!(a, 255);

    let mut faded = ModelScene::character_animation(&gpu, format, &asset, Some(false))?;
    faded.set_character_opacity(0.25);
    let [r, g, b, a] = render(faded, -4.0)?;
    assert!(
        r == 0 && (134..=138).contains(&g) && b == 0 && a == 255,
        "{r}, {g}, {b}, {a}"
    );

    asset.textures[0].mips[0].rgba[3] = 255;
    let [r, g, b, a] = render_item(&asset, -4.0)?;
    assert!(
        r > 210 && g == 0 && b < 45 && a == 255,
        "{r}, {g}, {b}, {a}"
    );
    let [r, g, b, a] = render_item(&asset, 4.0)?;
    assert!(
        r < 45 && g == 0 && b > 210 && a == 255,
        "{r}, {g}, {b}, {a}"
    );

    asset.meshes[0].environment_map = None;
    asset.environment_maps.clear();
    assert_eq!(render_item(&asset, -4.0)?, green);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn location_geometry_keeps_only_clockwise_faces() -> Result<()> {
    let mut asset = ModelAsset::sail_demo()?;
    let mut texture = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
    texture.extend([0, 255, 0, 255]);
    asset.textures[0] = storm_formats::texture::Texture::read(&texture)?;
    let left = [[-1.5, -0.6, 0.0], [-0.9, 0.6, 0.0], [-0.3, -0.6, 0.0]];
    let right = left.map(|[x, y, z]| [x + 1.8, y, z]);
    asset.meshes = vec![assets::Mesh {
        lighting: None,
        environment_map: None,
        ship_node: None,
        dynamic: None,
        vertices: left
            .into_iter()
            .chain(right)
            .map(|position| ModelVertex {
                position,
                normal: [0.0, 0.0, 1.0],
                uv: [0.5; 2],
                uv1: [0.5; 2],
                color: [1.0; 4],
            })
            .collect(),
        indices: vec![0, 1, 2, 3, 5, 4],
        texture: 0,
        sail: None,
        rigging: None,
    }];
    let instance = crate::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(Gpu::request(&instance, None))?;
    let camera = OrbitCamera::from_native_view(
        [0.0, 0.0, -4.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        1.3,
        [0.1, 50.0],
    )?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let capture = |scene: &mut ModelScene| -> Result<[usize; 2]> {
        scene.set_native_model_matrix(Some(Mat4::IDENTITY.to_cols_array()))?;
        let image = crate::render_offscreen_with(&gpu, 192, 108, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                192,
                108,
                0.0,
                &camera,
                SailWind::default(),
            )
        })?;
        let mut halves = [0; 2];
        for (index, pixel) in image.rgba.chunks_exact(4).enumerate() {
            if pixel[0] == 0 && pixel[1] > 120 && pixel[2] == 0 {
                halves[(index % 192) / 96] += 1;
            }
        }
        Ok(halves)
    };
    let [left, right] = capture(&mut ModelScene::new(&gpu, format, &asset)?)?;
    assert!(left > 100 && right > 100);
    let [front, back] = capture(&mut ModelScene::location_geometry(&gpu, format, &asset)?)?;
    assert_eq!([front, back], [left, 0]);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn location_point_light_uses_native_position_normal_range_and_attenuation() -> Result<()> {
    let mut asset = ModelAsset::sail_demo()?;
    let mut texture = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
    texture.extend([255; 4]);
    asset.textures[0] = storm_formats::texture::Texture::read(&texture)?;
    asset.meshes = vec![assets::Mesh {
        lighting: None,
        environment_map: None,
        ship_node: None,
        dynamic: None,
        vertices: [[-1.0, -1.0, 0.0], [0.0, 1.0, 0.0], [1.0, -1.0, 0.0]]
            .map(|position| ModelVertex {
                uv1: [0.5; 2],
                position,
                normal: [0.0, 0.0, 1.0],
                uv: [0.5; 2],
                color: [1.0; 4],
            })
            .into(),
        indices: vec![0, 1, 2],
        texture: 0,
        sail: None,
        rigging: None,
    }];
    let instance = crate::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(Gpu::request(&instance, None))?;
    let camera = OrbitCamera::from_native_view(
        [0.0, 0.0, -4.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        1.3,
        [0.1, 50.0],
    )?;
    let mut scene =
        ModelScene::location_geometry(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset)?;
    scene.set_native_model_matrix(Some(Mat4::IDENTITY.to_cols_array()))?;
    let mut capture = |light| -> Result<[u8; 4]> {
        scene.set_point_lights(light);
        let image = crate::render_offscreen_with(&gpu, 192, 108, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                192,
                108,
                0.0,
                &camera,
                SailWind::default(),
            )
        })?;
        let offset = (54 * 192 + 96) * 4;
        Ok(image.rgba[offset..offset + 4].try_into()?)
    };
    let baseline = capture(None)?;
    let blue = PointLight {
        position: [0.0, 0.0, -2.0],
        rgb: [0.0, 0.0, 0.45],
        range: 5.0,
        attenuation: [1.0, 0.0, 0.0],
    };
    let front = capture(Some(blue))?;
    let dim = capture(Some(PointLight {
        attenuation: [1.0, 0.0, 0.5],
        ..blue
    }))?;
    let rear = capture(Some(PointLight {
        position: [0.0, 0.0, 2.0],
        ..blue
    }))?;
    let outside = capture(Some(PointLight { range: 1.0, ..blue }))?;
    assert_eq!(&front[..2], &baseline[..2]);
    assert!(front[2] > dim[2] && dim[2] > baseline[2]);
    assert_eq!(rear, baseline);
    assert_eq!(outside, baseline);
    assert_eq!(capture(None)?, baseline);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn static_instances_render_each_placement_and_can_be_hidden() -> Result<()> {
    let mut asset = ModelAsset::sail_demo()?;
    asset.meshes = vec![assets::Mesh {
        lighting: None,
        environment_map: None,
        ship_node: None,
        dynamic: None,
        vertices: [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.0, 0.5, 0.0]]
            .map(|position| ModelVertex {
                uv1: [0.0; 2],
                position,
                normal: [0.0, 0.0, 1.0],
                uv: [0.5; 2],
                color: [1.0; 4],
            })
            .into(),
        indices: vec![0, 1, 2],
        texture: 0,
        sail: None,
        rigging: None,
    }];
    let instance = crate::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(Gpu::request(&instance, None))?;
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let camera = OrbitCamera::from_native_locator(
        Mat4::from_translation(Vec3::new(0.0, 0.0, -5.0)).to_cols_array(),
        1.3,
        [0.1, 50.0],
    )?;
    let identity = Mat4::IDENTITY.to_cols_array();
    let translated = Mat4::from_translation(Vec3::new(1.7, 0.0, 0.0)).to_cols_array();
    let mut single = ModelScene::new(&gpu, format, &asset)?;
    let mut batch = ModelScene::instanced(&gpu, format, &asset)?;
    single.set_native_model_matrix(Some(identity))?;
    batch.set_native_model_matrix(Some(identity))?;
    let capture = |scene: &mut ModelScene| {
        crate::render_offscreen_with(&gpu, 192, 108, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                192,
                108,
                0.0,
                &camera,
                SailWind::default(),
            )
        })
        .map(|frame| frame.rgba)
    };
    let empty = capture(&mut batch)?;
    let original = capture(&mut single)?;
    assert_ne!(empty, original);
    batch.set_native_instances(&gpu, &[identity.into()])?;
    assert_eq!(capture(&mut batch)?, original);
    batch.set_native_instances(&gpu, &[identity.into(), translated.into()])?;
    let two = capture(&mut batch)?;
    let changed = |pixels: &[u8]| {
        pixels
            .chunks_exact(4)
            .zip(empty.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
    };
    assert!(changed(&two) > changed(&original) * 3 / 2);
    batch.set_native_instances(&gpu, &[])?;
    assert_eq!(capture(&mut batch)?, empty);

    let mut texture = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
    texture.extend([255; 4]);
    asset.textures[0] = storm_formats::texture::Texture::read(&texture)?;
    let mut grass = ModelScene::grass(&gpu, format, &asset)?;
    grass.set_native_model_matrix(Some(identity))?;
    grass.set_ambient_light(Some([0, 204, 0]));
    let mut blade = ModelInstance {
        tint: [0.0, 0.0, 0.0, 1.0],
        ..identity.into()
    };
    grass.set_native_instances(&gpu, &[blade])?;
    let image = capture(&mut grass)?;
    let green_pixels = image
        .chunks_exact(4)
        .filter(|pixel| pixel[0] == 0 && pixel[1] >= 200 && pixel[2] == 0)
        .count();
    assert!(green_pixels > 100);
    blade.tint[3] = 0.3;
    grass.set_native_instances(&gpu, &[blade])?;
    assert_eq!(capture(&mut grass)?, empty);
    Ok(())
}

#[test]
fn native_model_roots_preserve_full_affine_coordinates_through_the_render_z_reflection() {
    let native = [
        2.0, 0.0, 0.0, 0.0, 0.5, 1.0, 0.0, 0.0, 0.0, 0.0, 3.0, 0.0, 4.0, 5.0, 6.0, 1.0,
    ];
    let converted = native_model_matrix(native).unwrap();
    for point in [[0.0, 0.0, 0.0], [1.0, 2.0, 3.0], [-2.0, 4.0, -1.0]] {
        let world = Mat4::from_cols_array(&native).transform_point3(point.into());
        let render = converted.transform_point3(Vec3::new(point[0], point[1], -point[2]));
        assert_eq!(render, Vec3::new(world.x, world.y, -world.z));
    }
    let mut invalid = native;
    invalid[0] = f32::NAN;
    assert!(native_model_matrix(invalid).is_err());
    invalid = native;
    invalid[15] = 0.0;
    assert!(native_model_matrix(invalid).is_err());
    invalid = native;
    invalid[10] = 0.0;
    assert!(native_model_matrix(invalid).is_err());
}

#[test]
fn native_lod_camera_uses_exactly_the_eye_and_fov_of_the_gpu_view() {
    let a = ModelAsset::ship_demo().unwrap();
    let mut c = OrbitCamera::new(&a);
    c.set_native_sail_math(true);
    for yaw in [-2.5, 0.0, 1.2] {
        for pitch in [-0.1, 0.4, 1.4] {
            c.yaw = yaw;
            c.pitch = pitch;
            let v = c.sail_view().unwrap();
            let u = c.uniform(641, 361, 1.5).unwrap();
            assert_eq!(
                v.eye.map(f32::to_bits),
                std::array::from_fn::<_, 3, _>(|i| u.eye_time[i].to_bits())
            );
            assert_eq!(v.perspective.to_bits(), 45_f32.to_radians().to_bits());
        }
    }
    c.distance = f32::NAN;
    assert!(c.sail_view().is_err());
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn camera_selected_sail_grids_update_live_index_ranges_and_restore_near_buffers() {
    let asset = ModelAsset::ship_demo().unwrap();
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let camera = OrbitCamera::new(&asset);
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let frame = |rows, columns| {
        let mut frame = NativeRigFrame::default();
        for (i, p) in asset
            .meshes
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.sail.as_ref().map(|p| (i, p)))
        {
            let (m, s) = p.native_geometry(0).unwrap();
            let mut v = storm_sim::sail_geometry::fill(&m, s, [1.0; 2]).unwrap();
            let mut input = p.native_wave_input(0).unwrap();
            input.rows = rows;
            input.columns = columns;
            storm_sim::sail_wave::advance(
                &mut Default::default(),
                &m,
                &mut v,
                input,
                &[0.0, 1.0, -1.0],
                Default::default(),
                17,
            )
            .unwrap();
            frame.sails.insert(i, 1.0);
            frame.cloth.insert(i, v);
            frame.cloth_indices.insert(
                i,
                storm_sim::sail_topology::fill(
                    m.kind,
                    false,
                    storm_sim::sail_topology::Grid { rows, columns },
                    341,
                )
                .unwrap(),
            );
        }
        frame
    };
    let mut capture = |frame: Option<NativeRigFrame>| {
        let mut state = asset.ship_state.clone();
        state.native_rig = frame.map(std::sync::Arc::new);
        scene.set_ship_state(state).unwrap();
        let image = crate::render_offscreen_with(&gpu, 321, 181, 0.0, |e, t| {
            scene.draw(
                &gpu,
                e,
                t,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed: 0.0,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
        .rgba;
        let counts = scene
            .meshes
            .iter()
            .filter(|m| m.sail.is_some())
            .map(|m| (m.count, m.normal_count))
            .collect::<Vec<_>>();
        (image, counts)
    };
    let ordinary = capture(None);
    let near = capture(Some(frame(17, 13)));
    let far = capture(Some(frame(5, 4)));
    assert_ne!(near.0, far.0);
    assert!(far.1.iter().all(|(n, _)| matches!(n, 48 | 72)));
    assert_eq!(near, capture(Some(frame(17, 13))));
    assert_eq!(ordinary, capture(None));
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn native_rope_output_frames_change_live_lines_and_restore_previous_buffers() {
    let mut asset = ModelAsset::ship_demo().unwrap();
    asset.add_sail_rope_fixture().unwrap();
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let camera = OrbitCamera::new(&asset);
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let capture = |scene: &mut ModelScene| {
        crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed: 0.0,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
        .rgba
    };
    let ordinary = capture(&mut scene);
    let mut frame = NativeRigFrame::default();
    for patch in asset.meshes.iter().filter_map(|m| m.sail.as_ref()) {
        let origin = patch.origin.as_ref().unwrap();
        let h = patch.native_geometry(0).unwrap().0.hard_points;
        frame
            .rope_points
            .entry(origin.node.clone())
            .or_default()
            .insert(
                origin.group.clone(),
                h.map(|p| Some([p[0] + 2.0, p[1] - 1.0, p[2] + 0.5])),
            );
    }
    let mut state = asset.ship_state.clone();
    state.native_rig = Some(std::sync::Arc::new(frame));
    scene.set_ship_state(state).unwrap();
    let native = capture(&mut scene);
    assert_ne!(ordinary, native);
    scene.set_ship_state(asset.ship_state).unwrap();
    assert_eq!(ordinary, capture(&mut scene));
}

#[test]
fn pinned_free_mast_axes_keep_zero_wind_gravity_in_world_space() {
    let asset = ModelAsset::ship_demo().unwrap();
    let patch = asset
        .meshes
        .iter()
        .find_map(|m| m.sail.as_ref().filter(|s| !s.is_triangle()))
        .unwrap();
    let mut state = asset.ship_state.clone();
    state.broken_masts.insert(2, 0.75);
    state.native_rig = Some(std::sync::Arc::new(NativeRigFrame {
        pinned_cloth_fall: true,
        ..Default::default()
    }));
    for seconds in [0.75, 1.0, 1.75, 3.5] {
        for yaw in [-1.2, 0.0, 0.75] {
            let root = ModelPose {
                yaw,
                pitch: 0.1,
                roll: -0.2,
                ..Default::default()
            }
            .matrix()
            .unwrap();
            let delta = asset.ship.transform("rey_b2", &state, seconds).unwrap();
            let transform = root * delta;
            let axes = ShipAsset::posed_axes(patch.native_drive(0).axes, transform.to_cols_array());
            let local = storm_sim::sail_free::local_direction(storm_sim::sail_free::Parameters {
                axes,
                ..Default::default()
            })
            .unwrap();
            let world = transform.transform_vector3(Vec3::from_array(local));
            assert!((world - Vec3::NEG_Y).length() < 0.000001);
        }
    }
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn free_native_grids_and_coarse_hole_ranges_restore_the_previous_scene() {
    let asset = ModelAsset::ship_demo().unwrap();
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let camera = OrbitCamera::new(&asset);
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut state = asset.ship_state.clone();
    let mut frame = NativeRigFrame {
        pinned_cloth_fall: true,
        ..Default::default()
    };
    for (mesh, patch) in asset
        .meshes
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.sail.as_ref().map(|s| (i, s)))
    {
        let (m, sphere) = patch.native_geometry(0).unwrap();
        let input = patch.native_wave_input(0).unwrap();
        let mut grid = storm_sim::sail_geometry::fill(&m, sphere, [1.0; 2]).unwrap();
        let mut points = storm_sim::sail_wave::State {
            points: [[1.0, -1.0, 0.5]; 20],
            ..Default::default()
        };
        for _ in 0..12 {
            storm_sim::sail_free::advance(
                &mut points,
                &m,
                &mut grid,
                storm_sim::sail_free::Parameters {
                    height: input.height,
                    ..Default::default()
                },
                storm_sim::sail_free::Draws {
                    values: &[16383; 16],
                    maximum: 32767,
                },
            )
            .unwrap();
        }
        let t = storm_sim::sail_topology::fill(
            m.kind,
            false,
            storm_sim::sail_topology::Grid {
                rows: 5,
                columns: 4,
            },
            4095,
        )
        .unwrap();
        frame.sails.insert(mesh, 1.0);
        frame.cloth.insert(mesh, grid);
        frame.cloth_indices.insert(mesh, t);
    }
    let mut capture = |state: ShipState| {
        scene.set_ship_state(state).unwrap();
        let rgba = crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed: 0.0,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
        .rgba;
        let counts = scene
            .meshes
            .iter()
            .filter(|m| m.sail.is_some())
            .map(|m| (m.count, m.normal_count))
            .collect::<Vec<_>>();
        (rgba, counts)
    };
    let ordinary = capture(state.clone());
    state.native_rig = Some(std::sync::Arc::new(frame));
    let free = capture(state.clone());
    assert_ne!(ordinary.0, free.0);
    assert!(
        free.1
            .iter()
            .all(|(n, normal)| matches!(n, 48 | 72) && *normal == 0)
    );
    assert_eq!(ordinary, capture(asset.ship_state));
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn rolled_native_topology_changes_persistent_ranges_and_restores_full_buffers() {
    let asset = ModelAsset::sail_demo().unwrap();
    let frame = |rolled, mask| {
        let mut frame = NativeRigFrame::default();
        for (mesh, patch) in asset
            .meshes
            .iter()
            .enumerate()
            .filter_map(|(i, m)| m.sail.as_ref().map(|s| (i, s)))
        {
            let (mut m, sphere) = patch.native_geometry(0).unwrap();
            m.rolling = rolled;
            let mut grid = storm_sim::sail_geometry::fill(&m, sphere, [1.0; 2]).unwrap();
            if rolled {
                storm_sim::sail_roll::advance(
                    &mut Default::default(),
                    &m,
                    &mut grid,
                    storm_sim::sail_roll::Parameters {
                        height: patch.native_wave_input(0).unwrap().height,
                        ..Default::default()
                    },
                    &[0.0, 1.0, -1.0],
                    6,
                )
                .unwrap();
            }
            use storm_sim::sail_topology::{self, Grid};
            frame.cloth_indices.insert(
                mesh,
                sail_topology::fill(
                    m.kind,
                    rolled,
                    if rolled { Grid::ROLLED } else { Grid::NEAR },
                    mask,
                )
                .unwrap(),
            );
            frame.sails.insert(mesh, if rolled { 0.0 } else { 1.0 });
            frame.cloth.insert(mesh, grid);
        }
        frame
    };
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let camera = OrbitCamera::new(&asset);
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut capture = |frame: Option<NativeRigFrame>| {
        let mut state = asset.ship_state.clone();
        state.native_rig = frame.map(std::sync::Arc::new);
        scene.set_ship_state(state).unwrap();
        let rgba = crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed: 0.0,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
        .rgba;
        let counts = scene
            .meshes
            .iter()
            .filter(|m| m.sail.is_some())
            .map(|m| (m.count, m.normal_count))
            .collect::<Vec<_>>();
        (rgba, counts)
    };
    let ordinary = capture(None);
    let full = capture(Some(frame(false, 0)));
    let rolled = capture(Some(frame(true, 0)));
    assert_ne!(full.0, rolled.0);
    assert!(
        rolled
            .1
            .iter()
            .all(|(n, normal)| matches!(n, 93 | 288) && n == normal)
    );
    let damaged = capture(Some(frame(true, 4095)));
    assert!(
        damaged
            .1
            .iter()
            .any(|(n, normal)| *n == 288 && *normal == 0)
    );
    assert_eq!(full, capture(Some(frame(false, 0))));
    assert_eq!(ordinary, capture(None));
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn attached_native_wave_frames_update_existing_buffers_and_restore_preview() {
    let mut asset = ModelAsset::sail_demo().unwrap();
    let mut frame = NativeRigFrame::default();
    for (i, patch) in asset
        .meshes
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.sail.as_ref().map(|s| (i, s)))
    {
        let (motion, sphere) = patch.native_geometry(0).unwrap();
        let mut grid = storm_sim::sail_geometry::fill(&motion, sphere, [1.0; 2]).unwrap();
        let mut input = patch.native_wave_input(0).unwrap();
        input.local_wind = [0.7, 0.0, 0.5];
        storm_sim::sail_wave::advance(
            &mut Default::default(),
            &motion,
            &mut grid,
            input,
            &[1.0, 0.0, -1.0],
            Default::default(),
            17,
        )
        .unwrap();
        frame.sails.insert(i, 1.0);
        frame.cloth.insert(i, grid);
    }
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let camera = OrbitCamera::new(&asset);
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut capture = |state: ShipState, speed| {
        scene.set_ship_state(state).unwrap();
        crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
        .rgba
    };
    let ordinary = capture(asset.ship_state.clone(), 12.0);
    asset.ship_state.native_rig = Some(std::sync::Arc::new(frame));
    let native = capture(asset.ship_state.clone(), 0.0);
    assert_ne!(ordinary, native);
    assert_eq!(native, capture(asset.ship_state.clone(), 40.0));
    for grid in std::sync::Arc::make_mut(asset.ship_state.native_rig.as_mut().unwrap())
        .cloth
        .values_mut()
    {
        for v in grid {
            v.position[2] += 1.0;
        }
    }
    assert_ne!(native, capture(asset.ship_state.clone(), 0.0));
    asset.ship_state.native_rig = None;
    assert_eq!(ordinary, capture(asset.ship_state, 12.0));
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn native_static_geometry_reuses_the_scene_ignores_preview_wind_and_restores() {
    let asset = ModelAsset::sail_demo().unwrap();
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let camera = OrbitCamera::new(&asset);
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut capture = |native, speed| {
        scene.set_native_sail_geometry(native);
        crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
        .rgba
    };
    let ordinary = capture(false, 12.0);
    let native = capture(true, 0.0);
    assert_eq!(native, capture(true, 40.0));
    assert_ne!(native, ordinary);
    assert_eq!(ordinary, capture(false, 12.0));
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn flags_wave_in_persistent_buffers_and_stay_visible_when_sails_are_furled() {
    let mut asset = ModelAsset::rigging_demo().unwrap();
    asset.meshes.retain(|m| m.sail.is_none());
    asset.textures[2].mips[0]
        .rgba
        .chunks_exact_mut(4)
        .for_each(|p| p.copy_from_slice(&[255, 0, 0, 255]));
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let mut camera = OrbitCamera::new(&asset);
    camera.yaw = 0.0;
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut capture = |time, speed, mode| {
        scene
            .set_rig_state(storm_sim::RigState::for_mode(mode))
            .unwrap();
        crate::render_offscreen_with(&gpu, 321, 181, time, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                time,
                &camera,
                SailWind {
                    speed,
                    direction: std::f32::consts::FRAC_PI_2,
                },
            )
        })
        .unwrap()
    };
    let mask = |frame: &crate::Frame| {
        frame
            .rgba
            .chunks_exact(4)
            .map(|p| {
                if p[0] > 100 && p[1] < 20 && p[2] < 20 {
                    p[0]
                } else {
                    0
                }
            })
            .collect::<Vec<_>>()
    };
    let first = mask(&capture(0.0, 12.0, storm_sim::SailMode::Full));
    assert!(first.iter().filter(|&&v| v > 0).count() > 100);
    assert_ne!(first, mask(&capture(1.0, 12.0, storm_sim::SailMode::Full)));
    assert_eq!(
        first,
        mask(&capture(0.0, 12.0, storm_sim::SailMode::Furled))
    );
    assert_eq!(
        mask(&capture(0.0, 0.0, storm_sim::SailMode::Full)),
        mask(&capture(5.0, 0.0, storm_sim::SailMode::Full))
    );
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn persistent_flag_atlas_switches_nations_and_hides_without_rebuilding_the_scene() {
    use storm_sim::{FlagNation, FlagSelection, FlagTexture, ShipFlagState};
    let mut asset = ModelAsset::rigging_demo().unwrap();
    asset
        .meshes
        .retain(|m| matches!(m.rigging, Some(RigMesh::Flag(_))));
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut camera = OrbitCamera::new(&asset);
    camera.yaw = 0.0;
    let mut capture = |selection| {
        scene.set_flags(selection).unwrap();
        crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed: 0.0,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
    };
    let fallback = capture(FlagSelection::Fallback);
    let dominant = |frame: &crate::Frame, channel: usize| {
        frame
            .rgba
            .chunks_exact(4)
            .filter(|p| {
                p[channel] > 60
                    && (0..3)
                        .filter(|&i| i != channel)
                        .all(|i| p[channel] as u16 > p[i] as u16 * 3)
            })
            .count()
    };
    assert!(dominant(&fallback, 0) > 30);
    for (nation, channel) in [
        (FlagNation::England, 1),
        (FlagNation::France, 2),
        (FlagNation::Holland, 0),
    ] {
        let frame = capture(FlagSelection::Ship(ShipFlagState {
            nation,
            ..Default::default()
        }));
        assert!(
            dominant(&frame, channel) > 30,
            "{} must sample its atlas column",
            nation.name()
        );
        if channel != 0 {
            assert_eq!(dominant(&frame, 0), 0);
        }
    }
    let hidden = capture(FlagSelection::Override(FlagTexture::Hidden));
    assert_eq!(dominant(&hidden, 0), 0);
    assert_eq!(dominant(&hidden, 1), 0);
    assert_eq!(dominant(&hidden, 2), 0);
    assert_eq!(fallback.rgba, capture(FlagSelection::Fallback).rgba);
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn normal_mode_keeps_normal_sails_full_and_gathers_only_full_only_sails() {
    let mut asset = ModelAsset::sail_demo().unwrap();
    asset.textures[0].mips[0]
        .rgba
        .chunks_exact_mut(4)
        .for_each(|p| p.copy_from_slice(&[255, 0, 0, 255]));
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut camera = OrbitCamera::new(&asset);
    camera.yaw = 0.0;
    let mut capture = |mode| {
        scene
            .set_rig_state(storm_sim::RigState::for_mode(mode))
            .unwrap();
        crate::render_offscreen_with(&gpu, 321, 181, 0.0, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                0.0,
                &camera,
                SailWind {
                    speed: 0.0,
                    direction: 0.0,
                },
            )
        })
        .unwrap()
    };
    let mask = |frame: &crate::Frame, left: bool| {
        frame
            .rgba
            .chunks_exact(4)
            .enumerate()
            .filter(|(i, _)| (i % 321 < 160) == left)
            .map(|(_, p)| {
                if p[0] > 100 && p[1] < 20 && p[2] < 20 {
                    p[0]
                } else {
                    0
                }
            })
            .collect::<Vec<_>>()
    };
    let full = capture(storm_sim::SailMode::Full);
    let normal = capture(storm_sim::SailMode::Normal);
    let furled = capture(storm_sim::SailMode::Furled);
    assert_eq!(
        mask(&normal, true),
        mask(&full, true),
        "normal sail must retain its whole surface"
    );
    assert_eq!(
        mask(&normal, false),
        mask(&furled, false),
        "full-only sail must be completely gathered"
    );
    assert_ne!(mask(&normal, true), mask(&furled, true));
    assert_ne!(mask(&normal, false), mask(&full, false));
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn persistent_sail_buffers_furl_both_shapes_and_restore_the_full_rig() {
    let mut asset = ModelAsset::sail_demo().unwrap();
    asset.textures[0].mips[0]
        .rgba
        .chunks_exact_mut(4)
        .for_each(|p| p.copy_from_slice(&[255, 0, 0, 255]));
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let mut scene = ModelScene::new(&gpu, wgpu::TextureFormat::Rgba8UnormSrgb, &asset).unwrap();
    let mut camera = OrbitCamera::new(&asset);
    camera.yaw = 0.0;
    let mut capture = |deployment, time, speed| {
        scene.set_rig_state(storm_sim::RigState::uniform(f64::from(deployment)))?;
        crate::render_offscreen_with(&gpu, 321, 181, time, |encoder, target| {
            scene.draw(
                &gpu,
                encoder,
                target,
                321,
                181,
                time,
                &camera,
                SailWind {
                    speed,
                    direction: 0.0,
                },
            )
        })
    };
    let mask = |frame: &crate::Frame| {
        frame
            .rgba
            .chunks_exact(4)
            .map(|p| {
                if p[0] > 100 && p[1] < 20 && p[2] < 20 {
                    p[0]
                } else {
                    0
                }
            })
            .collect::<Vec<_>>()
    };
    let full = mask(&capture(1.0, 0.0, 0.0).unwrap());
    let half = mask(&capture(0.5, 0.0, 0.0).unwrap());
    let furled = mask(&capture(0.0, 0.0, 0.0).unwrap());
    for left in [true, false] {
        let count = |pixels: &[u8]| {
            pixels
                .iter()
                .enumerate()
                .filter(|&(i, &p)| p != 0 && (i % 321 < 160) == left)
                .count()
        };
        assert!(count(&full) > 300);
        assert!(count(&half) < count(&full) * 2 / 3);
        assert!(count(&half) > count(&full) / 3);
        assert!(count(&furled) > 0 && count(&furled) < count(&full) / 8);
    }
    assert_eq!(
        furled,
        mask(&capture(0.0, 7.0, 40.0).unwrap()),
        "furled cloth must stay still in changing wind/time"
    );
    assert_eq!(
        full,
        mask(&capture(1.0, 0.0, 0.0).unwrap()),
        "reusing buffers must restore both surfaces"
    );
    assert!(capture(f32::NAN, 0.0, 0.0).is_err());
}

#[test]
fn tilted_pose_keeps_bow_pitch_and_starboard_roll_signs_after_z_reflection() {
    for heading in [0.0, 0.7, 2.4] {
        let translation = Vec3::new(30.0, 1.0, -20.0);
        let pose = ModelPose {
            translation: translation.to_array(),
            yaw: heading + std::f32::consts::PI,
            pitch: 0.1,
            roll: -0.2,
        };
        let bow = pose.transform_point(-Vec3::Z).unwrap() - translation;
        let starboard = pose.transform_point(-Vec3::X).unwrap() - translation;
        assert!(bow.y > 0.09 && starboard.y > 0.19);
        assert!(bow.dot(Vec3::new(heading.sin(), 0.0, heading.cos())) > 0.98);
        let up = pose.transform_point(Vec3::Y).unwrap() - translation;
        assert!(bow.dot(up).abs() < 1e-5 && starboard.dot(up).abs() < 1e-5);
    }
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn displaced_water_depth_occludes_a_submerged_surface() {
    // A red horizontal plate alternates below a crest and above a trough.
    // Only geometry pixels count; animated shading alone cannot pass the test.
    let mut asset = ModelAsset::sail_demo().unwrap();
    asset.textures[0].mips[0]
        .rgba
        .chunks_exact_mut(4)
        .for_each(|p| p.copy_from_slice(&[255, 0, 0, 255]));
    asset.meshes = vec![Mesh {
        lighting: None,
        environment_map: None,
        vertices: [
            [-1.0, 0.0, -1.0],
            [1.0, 0.0, -1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, 1.0],
        ]
        .map(|position| ModelVertex {
            uv1: [0.0; 2],
            position,
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            color: [1.0; 4],
        })
        .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: 0,
        sail: None,
        rigging: None,
        ship_node: None,
        dynamic: None,
    }];
    asset.center = Vec3::ZERO;
    asset.radius = 4.0;
    let camera = OrbitCamera::new(&asset);
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let waves = storm_sim::Waves {
        height_m: 4.0,
        direction: 0.0,
    };
    let capture = |time| {
        crate::render_sailing_offscreen(
            &gpu,
            &asset,
            &camera,
            SailWind::default(),
            ModelPose::default(),
            waves,
            storm_sim::RigState::uniform(1.0),
            257,
            145,
            time,
        )
        .unwrap()
    };
    let red = |f: &crate::Frame| {
        f.rgba
            .chunks_exact(4)
            .filter(|p| p[0] > 100 && p[1] < 20 && p[2] < 20)
            .count()
    };
    assert_eq!(
        red(&capture(0.0)),
        0,
        "plate must be hidden under the crest"
    );
    assert!(
        red(&capture(3.0)) > 100,
        "plate must emerge above the trough"
    );
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn water_shader_agrees_with_cpu_height_and_gradient() {
    let instance = crate::create_instance(wgpu::Backends::PRIMARY).unwrap();
    let gpu = pollster::block_on(Gpu::request(&instance, None)).unwrap();
    let shader = gpu
        .device
        .create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Wave agreement probe"),
            source: wgpu::ShaderSource::Wgsl(
                concat!(
                    include_str!("../waves.wgsl"),
                    r#"
@group(0) @binding(3) var<storage, read_write> output: array<vec4<f32>>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = f32(id.x);
    output[id.x] = vec4(wave_surface(vec2(i * 0.71, i * -0.37), 360.0 + i * 0.29), 0.0);
}
"#
                )
                .into(),
            ),
        });
    let pipeline = gpu
        .device
        .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &shader,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
    for height_m in [0.0, 4.0] {
        let waves = storm_sim::Waves {
            height_m,
            direction: 0.83,
        };
        let uniform = gpu
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents: bytemuck::bytes_of(&WaveUniform::from(waves)),
                usage: wgpu::BufferUsages::UNIFORM,
            });
        let output = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64 * 16,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 64 * 16,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 64 * 16);
        gpu.queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        gpu.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .unwrap();
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        let mapped = readback.slice(..).get_mapped_range().unwrap();
        for (i, result) in bytemuck::cast_slice::<u8, [f32; 4]>(&mapped)
            .iter()
            .enumerate()
        {
            let i = i as f64;
            let (h, g) = waves.sample(glam::DVec2::new(i * 0.71, i * -0.37), 360.0 + i * 0.29);
            for (gpu, cpu) in result[..3].iter().zip([h, g.x, g.y]) {
                assert!(
                    (f64::from(*gpu) - cpu).abs() < 0.0002,
                    "GPU {gpu}, CPU {cpu}"
                );
            }
        }
        drop(mapped);
        readback.unmap();
    }
}

#[test]
fn staged_sea_camera_uses_native_view_and_same_gpu_eye_and_lod_eye() {
    let asset = ModelAsset::sail_demo().unwrap();
    let mut camera = OrbitCamera::new(&asset);
    camera.set_native_sea_view(true);
    for distance in [20.0, 160.0, 800.0] {
        camera.distance = distance;
        let view = camera.sea_view().unwrap();
        let native = storm_sim::sea::camera::Camera::from_view(view).unwrap();
        let eye = [native.eye[0], native.eye[1], -native.eye[2]];
        assert_eq!(
            camera.sail_view().unwrap().eye.map(f32::to_bits),
            eye.map(f32::to_bits)
        );
        let uniform = camera.uniform(641, 361, 1.5).unwrap();
        assert_eq!(
            uniform.eye_time[..3]
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>(),
            eye.map(f32::to_bits)
        );
        let m = Mat4::from_cols_array(&storm_sim::sea::camera::reflect_view(view));
        assert!(m.transform_point3(Vec3::from_array(eye)).length() < 0.001);
    }
}

#[test]
fn authored_camera_picks_the_menu_triangle_with_the_render_projection() -> Result<()> {
    let mut asset = ModelAsset::sail_demo()?;
    let mesh = &mut asset.meshes[0];
    let mut vertex = mesh.vertices[0];
    mesh.vertices = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.0, 0.5, 0.0]]
        .into_iter()
        .map(|position| {
            vertex.position = position;
            vertex
        })
        .collect();
    mesh.indices = vec![0, 1, 2];
    asset.meshes.truncate(1);
    let locator = Mat4::from_translation(Vec3::new(0.0, 0.0, -2.0)).to_cols_array();
    let camera = OrbitCamera::from_native_locator(locator, 1.287, [0.115, 8000.0])?;
    let matrix = Mat4::IDENTITY.to_cols_array();
    assert_eq!(camera.native_pose().unwrap().0, [0.0, 0.0, -2.1]);
    for size in [[800, 600], [1920, 1080]] {
        let center = size.map(|side| f64::from(side) / 2.0);
        assert!(camera.hits_menu_model(size, center, matrix, &asset)?);
        assert!(!camera.hits_menu_model(size, [0.0, 0.0], matrix, &asset)?);
        let distant = Mat4::from_translation(Vec3::new(0.0, 0.0, 400.0)).to_cols_array();
        assert!(!camera.hits_menu_model(size, center, distant, &asset)?);
    }
    Ok(())
}

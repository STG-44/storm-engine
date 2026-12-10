use super::*;
use crate::{Engine, Phase};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};
use storm_core::{AttributeStore, Value as Field};
use storm_script::{Host, Runtime};

static NEXT: AtomicU64 = AtomicU64::new(0);
struct Files(PathBuf);
impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn word(bytes: &[u8], i: usize) -> usize {
    u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap()) as usize
}
fn set(bytes: &mut [u8], i: usize, n: usize) {
    bytes[4 * i..4 * i + 4].copy_from_slice(&(n as u32).to_le_bytes());
}

// Extend the licensed upstream cannon fixture with hierarchy/locator metadata.
// Native static models must ignore incomplete cloth locators, while the preview
// continues to diagnose them. Geometry and material records stay original.
fn labelled(source: &[u8]) -> Vec<u8> {
    with_labels(
        source,
        &[
            ("geometry", "yard", [2.0, 0.0, 0.0]),
            ("sailt1", "sail1", [0.0, 0.0, 0.0]),
        ],
    )
}

fn with_labels(source: &[u8], extra: &[(&str, &str, [f32; 3])]) -> Vec<u8> {
    let mut header = source[..72].to_vec();
    let names_end = 72 + word(source, 2);
    let table_end = names_end + word(source, 3) * 4;
    let labels_start =
        table_end + word(source, 4) * 4 + word(source, 5) * 56 + word(source, 6) * 80;
    let labels_end = labels_start + word(source, 7) * 108;
    let mut names = source[72..names_end].to_vec();
    let mut offsets = Vec::new();
    let mut labels = Vec::new();
    let mut names_by_id = std::collections::BTreeMap::new();
    for i in 0..word(source, 3) {
        let offset = word(&source[names_end..table_end], i);
        let name = names[offset..].split(|&byte| byte == 0).next().unwrap();
        names_by_id.insert(name.to_vec(), offset);
    }
    let mut intern = |name: &str| {
        *names_by_id
            .entry(name.as_bytes().to_vec())
            .or_insert_with(|| {
                let offset = names.len();
                names.extend_from_slice(name.as_bytes());
                names.push(0);
                offsets.extend_from_slice(&(offset as u32).to_le_bytes());
                offset
            })
    };
    for &(group, name, position) in extra {
        let group_id = intern(group);
        let name_id = intern(name);
        let mut label = vec![0u8; 108];
        set(&mut label, 0, group_id);
        set(&mut label, 1, name_id);
        let mut matrix = IDENTITY;
        matrix[12..15].copy_from_slice(&position);
        for (i, v) in matrix.into_iter().enumerate() {
            label[(3 + i) * 4..(4 + i) * 4].copy_from_slice(&v.to_le_bytes());
        }
        labels.extend(label);
    }
    set(&mut header, 2, names.len());
    set(&mut header, 3, word(source, 3) + offsets.len() / 4);
    set(&mut header, 7, word(source, 7) + extra.len());
    [
        header,
        names,
        source[names_end..table_end].to_vec(),
        offsets,
        source[table_end..labels_end].to_vec(),
        labels,
        source[labels_end..].to_vec(),
    ]
    .concat()
}
fn fixture() -> Result<Files> {
    let root = std::env::temp_dir().join(format!(
        "storm-model-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&root)?;
    let files = Files(root);
    std::fs::create_dir_all(files.0.join("RESOURCE/MODELS"))?;
    std::fs::create_dir_all(files.0.join("RESOURCE/Textures/alternate"))?;
    let source = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tools/modding-tool/Meshes/cannon_x.gm"),
    )?;
    std::fs::write(files.0.join("RESOURCE/MODELS/root.gm"), labelled(&source))?;
    std::fs::write(files.0.join("RESOURCE/MODELS/root_yard.gm"), &source)?;
    // Reuse only texture names from upstream; pixels are newly generated.
    let geometry = storm_formats::geometry::Geometry::read(&source)?;
    for name in geometry.textures {
        let name = if name.ends_with(".tx") {
            name
        } else {
            format!("{name}.tx")
        };
        for (prefix, color) in [("", [0u8, 0, 255, 255]), ("alternate/", [0, 255, 0, 255])] {
            let path = files
                .0
                .join("RESOURCE/Textures")
                .join(format!("{prefix}{}", name.replace('\\', "/")));
            std::fs::create_dir_all(path.parent().unwrap())?;
            let mut tx = [0u32, 1, 1, 1, 21, 4]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .collect::<Vec<_>>();
            tx.extend(color);
            std::fs::write(path, tx)?;
        }
    }
    Ok(files)
}

fn write_wave_frames(root: &std::path::Path) -> Result<()> {
    use storm_sim::sea::{CELLS, FRAMES};

    let waves = root.join("RESOURCE/Sea");
    std::fs::create_dir_all(&waves)?;
    let mut tga = vec![0; 18 + CELLS * 4];
    tga[2] = 2;
    tga[12] = 128;
    tga[14] = 128;
    tga[16] = 32;
    for pixel in tga[18..].chunks_exact_mut(4) {
        pixel.copy_from_slice(&[160, 175, 250, 255]);
    }
    for index in 0..FRAMES {
        std::fs::write(waves.join(format!("sea{index:04}.tga")), &tga)?;
    }
    Ok(())
}

#[test]
fn original_animals_messages_publish_batched_gulls_and_wave_relative_fish() -> Result<()> {
    let files = fixture()?;
    let resource = files.0.join("RESOURCE");
    for name in ["seagull", "fish01"] {
        std::fs::copy(
            resource.join("MODELS/root_yard.gm"),
            resource.join(format!("MODELS/{name}.gm")),
        )?;
    }
    std::fs::create_dir_all(resource.join("INI"))?;
    std::fs::write(
        resource.join("INI/animals.ini"),
        "[seagulls]\nadd count=25\ndistance=0\nheight=0\n[fish schools]\ncount=30\ndistance=5\n",
    )?;
    write_wave_frames(&files.0)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object sea, animals;
        #event_handler("hide","Hide");
        #event_handler("show","Show");
        #event_handler("delete","Delete");
        void Main() {
            CreateEntity(&sea,"sea");
            LayerAddObject(1,&sea,10);
            CreateEntity(&animals,"Animals");
            animals.midY = 7.0;
            SendMessage(animals,"l",77109);
            SendMessage(animals,"lff",77110,10.0,30.0);
            SendMessage(animals,"l",77106);
            SendMessage(animals,"lfff",77103,10.0,20.0,30.0);
        }
        void Hide() {
            SendMessage(animals,"l",77101);
            SendMessage(animals,"l",77107);
        }
        void Show() {
            SendMessage(animals,"l",77100);
        }
        void Delete() { DeleteClass(&animals); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::with_random_seed(31)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(16)?;
    let first = models.draws()?;
    assert_eq!(first.len(), 2);
    assert_eq!(models.live_ids()?.len(), 2);
    let birds = first[0]
        .instances
        .as_deref()
        .context("missing gull batch")?;
    assert_eq!(birds.len(), 25);
    assert!(birds.iter().all(|placement| placement.matrix[13] == 47.0));
    let fish = first[1]
        .instances
        .as_deref()
        .context("missing fish batch")?;
    assert_eq!(fish.len(), 30);
    let surface = engine.host.sea_draw().context("missing published sea")?;
    for placement in fish {
        let matrix = placement.matrix;
        assert_eq!(
            matrix[13],
            surface.sample(matrix[12], matrix[14])?.height - 0.05
        );
    }
    engine.frame(80)?;
    let moved = models.draws()?;
    for (before, after) in first.iter().zip(&moved) {
        assert!(Rc::ptr_eq(&before.asset, &after.asset));
        assert_ne!(before.instances, after.instances);
    }
    engine.emit_event("hide", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert!(models.draws()?.is_empty());
    engine.emit_event("show", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    let restarted = models.draws()?;
    assert_eq!(restarted.len(), 1);
    assert!(Rc::ptr_eq(&first[0].asset, &restarted[0].asset));
    assert_eq!(restarted[0].instances.as_ref().unwrap().len(), 25);
    engine.emit_event("delete", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    assert!(models.draws()?.is_empty());
    assert!(models.live_ids()?.is_empty());
    Ok(())
}

#[test]
fn original_butterfly_messages_draw_paired_wings_and_location_model_collisions() -> Result<()> {
    let files = fixture()?;
    let resource = files.0.join("RESOURCE");
    std::fs::copy(
        resource.join("MODELS/root_yard.gm"),
        resource.join("MODELS/seagull.gm"),
    )?;
    let mut mesh = vec![0; 72];
    mesh[..4].copy_from_slice(b"50.1");
    set(&mut mesh, 1, 2);
    mesh.extend([1_u32, 6, 2].into_iter().flat_map(u32::to_le_bytes));
    mesh.extend([0; 24]);
    for points in [
        [
            [-20.0_f32, 2.0, -20.0],
            [20.0, 2.0, -20.0],
            [0.0, 2.0, 20.0],
        ],
        [[0.5_f32, 0.0, -10.0], [0.5, 8.0, 0.0], [0.5, 0.0, 10.0]],
    ] {
        mesh.extend(points.into_iter().flatten().flat_map(f32::to_le_bytes));
    }
    for index in 0..6 {
        mesh.extend([index, 0, 0]);
    }
    std::fs::write(resource.join("MODELS/terrain.gm"), mesh)?;
    std::fs::create_dir_all(resource.join("INI"))?;
    std::fs::write(
        resource.join("INI/animals.ini"),
        "[butterflies]\ncount=3\ndistance=0\n",
    )?;
    let mut texture = [0_u32, 4, 4, 1, 21, 64]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    texture.extend([255; 64]);
    std::fs::write(resource.join("Textures/butter.tga.tx"), texture)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object location, animals;
        #event_handler("hide", "Hide");
        #event_handler("erase", "Erase");
        void Main() {
            CreateEntity(&location, "Location");
            SendMessage(location,"lssl",30100,"terrain","",99);
            CreateEntity(&animals, "Animals");
            SendMessage(animals,"l",77101);
            SendMessage(animals,"l",77108);
            SendMessage(animals,"lff",77110,0.0,0.0);
        }
        void Hide() { SendMessage(animals,"l",77109); }
        void Erase() { DeleteClass(&animals); DeleteClass(&location); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::with_random_seed(31)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let location = engine
        .host
        .entities
        .first_id("location")
        .context("location")?;
    let collisions = engine
        .host
        .location_collisions
        .clone()
        .context("collisions")?;
    assert_eq!(
        collisions.trace(location, [0.0, 10.0, -1.0], [0.0, -10.0, -1.0]),
        Some(0.4)
    );
    assert_eq!(
        collisions.trace(location, [0.0, 3.0, 0.0], [1.0, 3.0, 0.0]),
        Some(0.5)
    );
    assert_eq!(
        collisions.trace(location, [40.0, 10.0, 0.0], [40.0, -10.0, 0.0]),
        None
    );
    let first = models.draws()?;
    assert_eq!(first.len(), 1);
    let wings = first[0].instances.as_deref().context("wings")?;
    assert_eq!(wings.len(), 6);
    for pair in wings.chunks_exact(2) {
        assert_eq!(pair[0].uv, pair[1].uv);
        assert_eq!(&pair[0].uv[..2], &[0.25, 0.25]);
        assert_eq!(&pair[0].matrix[12..15], &pair[1].matrix[12..15]);
        assert_ne!(pair[0].matrix, pair[1].matrix);
    }
    engine.frame(260)?;
    assert_ne!(first[0].instances, models.draws()?[0].instances);
    engine.emit_event("hide", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert!(models.draws()?.is_empty());
    engine.emit_event("erase", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    assert!(models.live_ids()?.is_empty());
    assert_eq!(
        collisions.trace(location, [0.0, 10.0, 0.0], [0.0, -10.0, 0.0]),
        None
    );
    Ok(())
}

#[test]
fn original_character_groups_roundtrip_and_decay_relation_state() -> Result<()> {
    struct Member;
    impl Entity for Member {}
    let files = fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, groups, raider, ally, victim;
        #event_handler("report", "Report");
        #event_handler("restore", "Restore");
        void Main() {
            CreateEntity(&loc,"location");
            CreateEntity(&groups,"CharactersGroups");
            CreateEntity(&raider,"NPCharacter");
            CreateEntity(&ally,"NPCharacter");
            CreateEntity(&victim,"NPCharacter");
            SendMessage(groups,"sis","MoveChr",victim,"Victim");
            SendMessage(groups,"ss","RegistryGroup","obsolete");
            SendMessage(groups,"sis","MoveChr",ally,"Ally");
            SendMessage(groups,"sis","MoveChr",raider,"Raider");
            SendMessage(groups,"ssss","SetRelation","victim","ally","friend");
            SendMessage(groups,"sssf","SetAlarmDown","raider","victim",0.5);
            SendMessage(groups,"ss","ReleaseGroup","obsolete");
            SendMessage(groups,"sss","Attack","raider","victim");
            SendMessage(groups,"s","SaveData");
            Trace("saved="+groups.savedata.r0002.name1+"/"+groups.savedata.r0002.name2+"/"+groups.savedata.r0002.curState);
            Report();
        }
        void Report() {
            Trace("hostile="+sti(SendMessage(groups,"sii","IsEnemy",raider,victim))+"/"+sti(SendMessage(groups,"sii","IsEnemy",ally,raider)));
        }
        void Restore() {
            SendMessage(groups,"s","LoadDataRelations");
            Report();
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    host.entities
        .register_class("NPCharacter", || Ok(Box::new(Member)))?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = trace.clone();
    host.set_trace_sink(move |text| {
        log.borrow_mut().push(text.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.frame(0)?;
    engine.frame(2200)?;
    engine.emit_event("report", &mut Message::new("", vec![])?)?;
    engine.emit_event("restore", &mut Message::new("", vec![])?)?;
    assert_eq!(
        *trace.borrow(),
        [
            "saved=Raider/Victim/3",
            "hostile=1/1",
            "hostile=0/1",
            "hostile=1/1",
        ]
    );
    Ok(())
}

fn player_fixture() -> Result<Files> {
    let files = fixture()?;
    let resource = files.0.join("RESOURCE");
    let characters = resource.join("MODELS/Characters");
    let textures = resource.join("Textures/Characters");
    let ammo = resource.join("MODELS/Ammo");
    let ammo_textures = resource.join("Textures/Ammo");
    let animations = resource.join("animation");
    for directory in [&characters, &textures, &ammo, &ammo_textures, &animations] {
        std::fs::create_dir_all(directory)?;
    }
    for entry in std::fs::read_dir(resource.join("Textures"))? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), textures.join(entry.file_name()))?;
            std::fs::copy(entry.path(), ammo_textures.join(entry.file_name()))?;
        }
    }
    let original = std::fs::read(resource.join("MODELS/root_yard.gm"))?;
    std::fs::write(ammo.join("saber.gm"), &original)?;
    assert_eq!(word(&original, 10), 1);
    let descriptor = 72
        + word(&original, 2)
        + 4 * (word(&original, 3) + word(&original, 4))
        + 56 * word(&original, 5)
        + 80 * word(&original, 6)
        + 108 * word(&original, 7)
        + 104 * word(&original, 8)
        + 6 * word(&original, 9);
    assert_eq!(word(&original[descriptor..], 0), 0);
    let old_size = word(&original[descriptor..], 1);
    let start = descriptor + 8;
    let end = start + old_size;
    let mut animated = original[..start].to_vec();
    set(&mut animated, descriptor / 4, 4);
    set(&mut animated, descriptor / 4 + 1, old_size / 36 * 44);
    for vertex in original[start..end].chunks_exact(36) {
        animated.extend(&vertex[..12]);
        animated.extend(1.0_f32.to_le_bytes());
        animated.extend(0_u32.to_le_bytes());
        animated.extend(&vertex[12..]);
    }
    animated.extend(&original[end..]);
    std::fs::write(
        characters.join("Hero.gm"),
        with_labels(
            &animated,
            &[
                ("sockets", "Saber_belt", [0.4, 0.8, 0.0]),
                ("sockets", "Saber_hand", [-0.25, 1.3, 0.0]),
                ("head", "CAMERA", [0.0, 1.65, 0.0]),
            ],
        ),
    )?;
    write_hero_skeleton(
        &animations,
        &[[0.0; 3], [0.3, 0.0, 0.0], [0.6, 0.0, 0.0], [0.9, 0.0, 0.0]],
    )?;
    std::fs::write(
        animations.join("hero.ani"),
        "animation=hero.an\n[idle_1]\nstart_time=0\nend_time=2\n[gesture]\nstart_time=2\nend_time=3\ntype=reverse\n",
    )?;
    let mut empty = [0; 72];
    empty[..4].copy_from_slice(b"50.1");
    std::fs::write(
        resource.join("MODELS/locators.gm"),
        with_labels(&empty, &[("rld", "entry", [1.0, 4.0, -2.0])]),
    )?;
    Ok(files)
}

fn write_hero_skeleton(directory: &std::path::Path, keys: &[[f32; 3]]) -> Result<()> {
    let mut skeleton = [keys.len() as u32, 1, 10.0_f32.to_bits(), u32::MAX]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    for pos in std::iter::once([0.0_f32; 3]).chain(keys.iter().copied()) {
        skeleton.extend(pos.into_iter().flat_map(f32::to_le_bytes));
    }
    for _ in keys {
        skeleton.extend(
            [0.0_f32, 0.0, 0.0, 1.0]
                .into_iter()
                .flat_map(f32::to_le_bytes),
        );
    }
    std::fs::write(directory.join("hero.an"), skeleton)?;
    Ok(())
}

fn quay_fixture() -> Result<Files> {
    let files = player_fixture()?;
    let resource = files.0.join("RESOURCE");
    let mut header = [0_u32; 19];
    header[0] = u32::from_le_bytes(*b"PTC ");
    header[2] = u32::from_le_bytes(*b"1.00");
    header[6..13].copy_from_slice(&[2, 4, 1, 1, 1, 2, 1]);
    header[16] = 8.0_f32.to_bits();
    header[18] = 10.0_f32.to_bits();
    let mut patch = header
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    let none = u16::MAX;
    for triangle in [
        [0, 2, 1, 0, none, 1, none, 0],
        [1, 2, 3, 0, 0, none, none, 0],
    ] {
        patch.extend(triangle.into_iter().flat_map(u16::to_le_bytes));
    }
    for vertex in [
        [0.0_f32; 3],
        [8.0, 0.0, 0.0],
        [0.0, 0.0, 10.0],
        [8.0, 0.0, 10.0],
        [0.0, 1.0, 0.0],
    ] {
        patch.extend(vertex.into_iter().flat_map(f32::to_le_bytes));
    }
    patch.extend([0_u32, 2].into_iter().flat_map(u32::to_le_bytes));
    patch.extend([0, 0, 1, 0, 0xf7, 0xfc]);
    std::fs::write(resource.join("MODELS/quay.ptc"), &patch)?;
    let first_routes = patch.len() - 2;
    patch[first_routes..].fill(0xff);
    std::fs::write(resource.join("MODELS/quay_disconnected.ptc"), patch)?;
    std::fs::write(
        resource.join("animation/hero.ani"),
        r#"animation=hero.an
        data = "Turn speed", "5.5"
        [idle_1]
        start_time=0
        end_time=1
        [walk]
        loop=true
        start_time=1
        end_time=2
        data = "Blend time", "0.3"
        data = "Walk speed", "1.8"
        [run]
        loop=true
        start_time=2
        end_time=3
        data = "Walk speed", "5.5"
        [back walk]
        loop=true
        type=reverse
        start_time=1
        end_time=2
        data = "Walk speed", "-1.0"
        "#,
    )?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    Ok(files)
}

fn inclined_quay_fixture(high: f32, low: f32) -> Result<Files> {
    let files = quay_fixture()?;
    let path = files.0.join("RESOURCE/MODELS/quay.ptc");
    let mut patch = std::fs::read(&path)?;
    patch[56..60].copy_from_slice(&low.to_le_bytes());
    patch[68..72].copy_from_slice(&high.to_le_bytes());
    let vertices_start = 76 + 2 * 16;
    for (i, y) in [high, high, low, low].into_iter().enumerate() {
        let y_offset = vertices_start + i * 12 + 4;
        patch[y_offset..y_offset + 4].copy_from_slice(&y.to_le_bytes());
    }
    let normal = glam::Vec3::new(0.0, 1.0, (high - low) / 10.0).normalize();
    let normal_start = vertices_start + 4 * 12;
    for (i, component) in normal.to_array().into_iter().enumerate() {
        let offset = normal_start + i * 4;
        patch[offset..offset + 4].copy_from_slice(&component.to_le_bytes());
    }
    std::fs::write(path, patch)?;
    Ok(files)
}

fn animated_animal_fixture(resource: &std::path::Path, model: &str, actions: &str) -> Result<()> {
    std::fs::create_dir_all(resource.join("MODELS/Animals"))?;
    std::fs::create_dir_all(resource.join("Textures/Animals"))?;
    std::fs::copy(
        resource.join("MODELS/Characters/Hero.gm"),
        resource.join(format!("MODELS/Animals/{model}.gm")),
    )?;
    for entry in std::fs::read_dir(resource.join("Textures/Characters"))? {
        let entry = entry?;
        std::fs::copy(
            entry.path(),
            resource.join("Textures/Animals").join(entry.file_name()),
        )?;
    }
    std::fs::write(
        resource.join(format!("animation/{model}.ani")),
        format!("animation=hero.an\n{actions}"),
    )?;
    Ok(())
}

#[test]
fn location_rats_animate_on_the_patch_and_leave_with_the_location() -> Result<()> {
    let files = quay_fixture()?;
    animated_animal_fixture(
        &files.0.join("RESOURCE"),
        "Rat",
        r#"
        [idle_stand]
        start_time=0
        end_time=1
        loop=false
        [idle]
        start_time=0
        end_time=1
        [eat]
        start_time=0
        end_time=1
        [run]
        start_time=1
        end_time=2
        [panic_run]
        start_time=2
        end_time=3
        "#,
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player;
        #event_handler("crowd", "Crowd");
        #event_handler("leave", "Leave");
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"ls",30120,"quay");
            SendMessage(loc,"lsl",30155,"AddRats",0);
            CreateEntity(&player,"Player");
            SendMessage(player,"lss",30200,"hero","hero");
            SendMessage(player,"lffff",30211,7.0,0.0,9.0,0.0);
        }
        void Crowd() { SendMessage(loc,"lsl",30155,"AddRats",48); }
        void Leave() { DeleteClass(&loc); }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::with_random_seed(2026)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let pack = engine
        .host
        .entities
        .first_id("LocRats")
        .context("missing LocRats")?;
    let player = engine
        .host
        .entities
        .first_id("Player")
        .context("missing player")?;
    let player_model = engine
        .host
        .characters
        .as_ref()
        .and_then(|characters| characters.view(player))
        .context("missing player view")?
        .model;
    let rat_draws = || -> Result<Vec<_>> {
        Ok(models
            .draws()?
            .into_iter()
            .filter(|draw| draw.entity != player_model)
            .collect())
    };
    let [rat] = &rat_draws()?[..] else {
        anyhow::bail!("the minimum count must produce one rat");
    };
    let rat_id = rat.entity;
    let [x, y, z] = rat.matrix[12..15].try_into()?;
    assert!((0.05..0.051).contains(&y));
    assert_eq!(rat.character_frame, Some(0.0));
    let mut place = Message::new(
        "lffff",
        vec![
            Field::Long(30211),
            Field::Float(x),
            Field::Float(0.0),
            Field::Float(z),
            Field::Float(0.0),
        ],
    )?;
    Host::world(&engine.host)
        .update(|attrs| engine.host.send_message(player, &mut place, attrs))?;
    let mut panic_run = false;
    let mut changed_position = false;
    for _ in 0..30 {
        engine.frame(50)?;
        let rat = models
            .loaded(rat_id)?
            .context("rat model retired while active")?;
        panic_run |= rat
            .character_frame
            .is_some_and(|frame| (2.0..3.0).contains(&frame));
        changed_position |= (rat.matrix[12] - x).hypot(rat.matrix[14] - z) > 0.1;
    }
    assert!(panic_run && changed_position);

    engine.emit_event("crowd", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    assert!(!engine.host.entities.is_valid(pack));
    assert!(!models.live_ids()?.contains(&rat_id));
    // The completed frame may retain a draw queued before deferred teardown.
    engine.frame(0)?;
    let draws = rat_draws()?;
    assert_eq!(draws.len(), 32);
    assert!(
        draws
            .iter()
            .all(|rat| Rc::ptr_eq(&rat.asset, &draws[0].asset))
    );
    let replacement = engine
        .host
        .entities
        .first_id("LocRats")
        .context("missing replacement")?;
    engine.emit_event("leave", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    assert!(!engine.host.entities.is_valid(replacement));
    assert!(models.live_ids()?.is_empty());
    engine.frame(0)?;
    assert!(models.draws()?.is_empty());
    Ok(())
}

#[test]
fn location_eagle_flies_around_the_authored_patch_center() -> Result<()> {
    let files = quay_fixture()?;
    animated_animal_fixture(
        &files.0.join("RESOURCE"),
        "Eagle",
        "[flight]\nstart_time=0\nend_time=3\n",
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc;
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"ls",30120,"quay");
            SendMessage(loc,"ls",30155,"AddEagle");
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::with_random_seed(2026)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    assert_eq!(engine.host.entities.ids("LocEagle").len(), 1);
    let initial = models.draws()?.pop().context("missing eagle draw")?;
    let [x, y, z]: [f32; 3] = initial.matrix[12..15].try_into()?;
    assert!(((x - 4.0).hypot(z - 5.0) - 20.0).abs() < 0.001);
    assert_eq!(y, 30.0);
    assert_eq!(initial.character_frame, Some(0.0));
    engine.frame(50)?;
    let active = models.draws()?.pop().context("missing flying eagle")?;
    assert_eq!(active.entity, initial.entity);
    assert_eq!(active.character_frame, Some(0.5));
    assert!((active.matrix[12] - x).hypot(active.matrix[14] - z) > 0.01);
    let location = engine
        .host
        .entities
        .first_id("location")
        .context("missing location")?;
    engine.host.entities.erase(location);
    engine.frame(0)?;
    assert!(engine.host.entities.ids("LocEagle").is_empty());
    assert!(models.live_ids()?.is_empty());
    Ok(())
}

#[test]
fn location_detectors_deliver_native_entry_dwell_and_exit_messages() -> Result<()> {
    let files = quay_fixture()?;
    let mut empty = [0; 72];
    empty[..4].copy_from_slice(b"50.1");
    std::fs::write(
        files.0.join("RESOURCE/MODELS/doors.gm"),
        with_labels(
            &empty,
            &[
                ("Reload", "a", [2.0, 0.0, 2.0]),
                ("Reload", "b", [3.0, 0.0, 2.0]),
                ("Reload", "upper_floor", [1.5, 2.0, 2.0]),
            ],
        ),
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player;
        #event_handler("Location_CharacterEntryToLocator", "Enter");
        #event_handler("Location_CharacterInLocator", "Stay");
        #event_handler("Location_CharacterExitFromLocator", "Exit");
        #event_handler("Control Activation", "Action");
        #event_handler("approach", "Approach");
        #event_handler("switch", "MoveToOther");
        #event_handler("leave", "Leave");
        #event_handler("remove", "Remove");
        string active;
        void Main() {
            CreateEntity(&loc,"location");
            loc.name = "Quay";
            SendMessage(loc,"lssl",30100,"doors","",10);
            SendMessage(loc,"lsf",30125,"reload",1.0);
            SendMessage(loc,"ls",30120,"quay");
            CreateEntity(&player,"Player");
            player.name = "Charles";
            SendMessage(player,"lss",30200,"hero","hero");
            SendMessage(player,"lffff",30211,1.0,0.0,2.0,0.0);
            SendMessage(player,"ls",30220,"RELOAD");
            MapControl(CreateControl("ChrAction"),1);
        }
        void Approach() { SendMessage(player,"lffff",30211,1.5,0.0,2.0,0.0); }
        void MoveToOther() { SendMessage(player,"lffff",30211,3.0,0.0,2.0,0.0); }
        void Leave() { SendMessage(player,"lffff",30211,6.0,0.0,2.0,0.0); }
        void Remove() { SendMessage(player,"ls",30221,"reload"); Trace("returned"); }
        void Enter() {
            aref site = GetEventData();
            aref actor = GetEventData();
            string group = GetEventData();
            active = GetEventData();
            float distance = GetEventData();
            float expected = 0.0;
            if (active == "a") expected = 0.25;
            if (distance == expected) {
                Trace("enter " + site.name + " " + actor.name + " " + group + " " + active);
            }
        }
        void Stay() {
            aref site = GetEventData();
            aref actor = GetEventData();
            string group = GetEventData();
            string door = GetEventData();
            float distance = GetEventData();
            float time = GetEventData();
            if (time > 1.0 && distance == 0.25) Trace("stay " + door);
        }
        void Exit() {
            aref site = GetEventData();
            aref actor = GetEventData();
            string group = GetEventData();
            string door = GetEventData();
            float timeOrDistance = GetEventData();
            if (door == "a" && timeOrDistance == 0.0) {
                float time = GetEventData();
                if (time > 1.0) Trace("switch dwell");
            }
            Trace("exit " + door);
            active = "";
        }
        void Action() {
            string key = GetEventData();
            if (key == "ChrAction" && active != "") Trace("action " + active);
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    Models::register(&mut host, game.clone())?;
    let traces = Rc::new(RefCell::new(Vec::new()));
    let recorded = traces.clone();
    host.set_trace_sink(move |line| {
        recorded.borrow_mut().push(line.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    let mut no_args = Message::new("", vec![])?;
    engine.frame(0)?;
    assert!(traces.borrow().is_empty(), "strict horizontal boundary");
    engine.emit_event("approach", &mut no_args)?;
    for _ in 0..14 {
        engine.frame(100)?;
    }
    engine.emit_event("switch", &mut no_args)?;
    engine.control_input(crate::ControlInput::Button {
        code: 1,
        pressed: true,
    });
    engine.frame(100)?;
    engine.emit_event("leave", &mut no_args)?;
    engine.control_input(crate::ControlInput::Button {
        code: 1,
        pressed: false,
    });
    engine.frame(100)?;
    engine.emit_event("switch", &mut no_args)?;
    engine.frame(100)?;
    engine.emit_event("remove", &mut no_args)?;
    engine.frame(100)?;
    assert_eq!(
        &*traces.borrow(),
        &[
            "enter Quay Charles Reload a",
            "stay a",
            "switch dwell",
            "exit a",
            "enter Quay Charles Reload b",
            "action b",
            "exit b",
            "enter Quay Charles Reload b",
            "exit b",
            "returned",
        ]
    );
    Ok(())
}

#[test]
fn native_pc_controls_move_and_animate_the_player_on_a_connected_patch() -> Result<()> {
    let files = quay_fixture()?;
    let animation = files.0.join("RESOURCE/animation/hero.ani");
    let descriptor = std::fs::read_to_string(&animation)?
        .replace("[walk]", "[walk]\nevent=\"LStep\",0%,normal")
        .replace("[run]", "[run]\nevent=\"RStep\",0%,normal")
        .replace(
            "[back walk]",
            "[back walk]\nevent=\"LStep\",100%,reverse\nevent=\"swim\",100%,normal",
        );
    std::fs::write(animation, descriptor)?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, visitor, sound;
        #event_handler("place", "Place");
        #event_handler("dialog", "Dialog");
        #event_handler("replace_location", "ReplaceLocation");
        void Spawn() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"ls",30120,"quay");
            CreateEntity(&player,"Player");
            SendMessage(player,"lss",30200,"hero","hero");
            SendMessage(player,"lffff",30211,2.0,0.0,2.0,0.0);
        }
        void Main() {
            CreateEntity(&sound, "Sound");
            Spawn();
            CreateEntity(&visitor,"NPCharacter");
            MapControl(CreateControl("ChrForward"),87);
            MapControl(CreateControl("ChrBackward"),83);
            MapControl(CreateControl("ChrRun"),16);
            MapControl(CreateControl("ChrStrafeRight"),68);
            MapControl(CreateControl("ChrTurnH"),256);
        }
        void Place() { SendMessage(player,"lffff",30211,7.8,0.0,6.0,0.0); }
        void Dialog() { SendMessage(player,"lsl",30373,"InDialog",true); }
        void ReplaceLocation() { DeleteClass(&loc); Spawn(); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let sounds = record_character_sounds(&mut host)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let button = |engine: &mut crate::Engine, code, pressed| {
        engine.control_input(crate::ControlInput::Button { code, pressed });
    };
    let position = |engine: &crate::Engine| {
        let id = engine.host.entities.first_id("Player").unwrap();
        engine.host.characters.as_ref().unwrap().pose(id).unwrap()
    };
    let frames = |engine: &mut crate::Engine, steps, delta| -> Result<()> {
        for _ in 0..steps {
            engine.frame(delta)?;
        }
        Ok(())
    };
    engine.frame(0)?;
    button(&mut engine, 16, true);
    button(&mut engine, 87, true);
    engine.frame(0)?;
    assert!(sounds.borrow().is_empty());
    frames(&mut engine, 3, 100)?;
    let walk = position(&engine);
    assert!(
        (walk.position[2] - 2.36).abs() < 1e-5,
        "walk position {:?}, frame {:?}",
        walk.position,
        models.draws()?[0].character_frame
    );
    assert!((1.0..2.0).contains(&models.draws()?[0].character_frame.unwrap()));
    assert_eq!(sounds.borrow().as_slice(), ["step_grass"; 3]);
    sounds.borrow_mut().clear();
    button(&mut engine, 16, false);
    engine.frame(0)?;
    frames(&mut engine, 3, 100)?;
    let run = position(&engine);
    assert!(run.position[2] - walk.position[2] > 1.1);
    assert!((2.0..3.0).contains(&models.draws()?[0].character_frame.unwrap()));
    assert_eq!(sounds.borrow().as_slice(), ["run_grass"; 3]);
    sounds.borrow_mut().clear();
    button(&mut engine, 87, false);
    button(&mut engine, 83, true);
    button(&mut engine, 16, true);
    engine.frame(0)?;
    frames(&mut engine, 2, 100)?;
    let reversing = position(&engine);
    frames(&mut engine, 3, 100)?;
    assert!(position(&engine).position[2] < reversing.position[2]);
    assert_eq!(sounds.borrow().as_slice(), ["step_grass"; 5]);

    engine.emit_event("place", &mut Message::new("", vec![])?)?;
    button(&mut engine, 83, false);
    button(&mut engine, 87, true);
    button(&mut engine, 68, true);
    engine.frame(0)?;
    frames(&mut engine, 6, 100)?;
    let edge = position(&engine);
    assert!(
        edge.position[0] < 8.0 && edge.position[0] > 7.98,
        "{:?}",
        edge.position
    );
    assert!(edge.position[2] > 6.5, "{:?}", edge.position);
    assert_eq!(edge.position[1], 0.0001);
    assert_eq!(&models.draws()?[0].matrix[12..15], &edge.position);
    engine.control_input(crate::ControlInput::MouseMotion { x: 20.0, y: 0.0 });
    engine.frame(0)?;
    engine.frame(50)?;
    let turned = position(&engine);
    assert!((turned.angle - 0.2).abs() < 1e-5);
    engine.emit_event("dialog", &mut Message::new("", vec![])?)?;
    frames(&mut engine, 4, 100)?;
    assert_eq!(position(&engine).position, turned.position);
    let departing_player = engine.host.entities.first_id("Player").unwrap();
    let departing_visitor = engine.host.entities.first_id("NPCharacter").unwrap();
    let old_model = models.draws()?[0].entity;
    engine.emit_event("replace_location", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    assert!(!engine.host.entities.is_valid(departing_player));
    assert!(!engine.host.entities.is_valid(departing_visitor));
    assert!(!models.live_ids()?.contains(&old_model));
    assert_eq!(position(&engine).position, [2.0, 0.0001, 2.0]);
    Ok(())
}

fn record_character_sounds(host: &mut crate::NativeHost) -> Result<Rc<RefCell<Vec<String>>>> {
    struct SoundRecorder(Rc<RefCell<Vec<String>>>);

    impl storm_core::Entity for SoundRecorder {
        fn process_message(&mut self, message: &mut Message) -> Result<u64> {
            assert_eq!(message.long()?, 77003);
            let alias = message.string()?.to_owned();
            assert_eq!(message.long()?, 1);
            assert_eq!(message.long()?, 1);
            for _ in 0..4 {
                assert_eq!(message.long()?, 0);
            }
            for _ in 0..3 {
                assert!(message.float()?.is_finite());
            }
            self.0.borrow_mut().push(alias);
            Ok(1)
        }
    }

    let sounds = Rc::new(RefCell::new(Vec::new()));
    let receiver = Rc::clone(&sounds);
    assert!(
        host.entities
            .register_class("Sound", move || Ok(Box::new(SoundRecorder(Rc::clone(
                &receiver
            )))))?
    );
    Ok(sounds)
}

#[test]
fn native_player_wades_swims_and_walks_back_out_of_the_sea() -> Result<()> {
    let files = inclined_quay_fixture(1.0, -3.0)?;
    write_wave_frames(&files.0)?;
    write_ring_texture(&files.0)?;
    let patch_path = files.0.join("RESOURCE/MODELS/quay.ptc");
    let mut patch = std::fs::read(&patch_path)?;
    patch[8..12].copy_from_slice(b"1.01");
    let mut materials = [0u8; 260];
    materials[..4].copy_from_slice(&1u32.to_le_bytes());
    materials[4..12].copy_from_slice(b"sNd_WoOd");
    patch.extend(materials);
    std::fs::write(patch_path, patch)?;
    let animation = files.0.join("RESOURCE/animation/hero.ani");
    let mut descriptor = std::fs::read_to_string(&animation)?
        .replace(
            "[walk]",
            "[walk]\nspeed=0.45\nevent=\"LStep\",25%,normal\nevent=\"RStep\",40%,normal",
        )
        .replace(
            "[run]",
            "[run]\nspeed=0.45\nevent=\"LStep\",25%,normal\nevent=\"RStep\",40%,normal",
        );
    descriptor.push_str(
        "\n[quay_stroke]\nstart_time=2\nend_time=3\nspeed=0.35\nloop=false\n\
         data=\"Blend time\",\"0.4\"\ndata=\"Walk speed\",\"0.8\"\n\
         data=\"Turn speed\",\"5.5\"\nevent=\"swim\",25%,normal\n",
    );
    std::fs::write(animation, descriptor)?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, water, sound;
        #event_handler("wave_high", "RaiseWave");
        #event_handler("wave_base", "RestoreWave");
        #event_handler("erase_swimmer", "EraseSwimmer");
        void EraseSwimmer() { DeleteClass(&player); }
        void RaiseWave() {
            water.Sea2.Amp1 = 1.0;
            water.MaxSeaHeight = 2.0;
        }
        void RestoreWave() {
            water.Sea2.Amp1 = 0.8;
            water.MaxSeaHeight = 2.0;
        }
        void Main() {
            CreateEntity(&sound, "Sound");
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            CreateEntity(&water, "sea");
            LayerAddObject(1, &water, 65530);
            water.Sea2.Amp1 = 0.8;
            water.Sea2.Amp2 = 0.0;
            water.MaxSeaHeight = 2.0;
            player.actions.swim = "quay_stroke";
            CreateEntity(&player, "Player");
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lffff", 30211, 2.0, 0.0, 1.0, 0.0);
            MapControl(CreateControl("ChrForward"), 87);
            MapControl(CreateControl("ChrTurnH"), 256);
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let sounds = record_character_sounds(&mut host)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let player = engine.host.entities.first_id("Player").unwrap();
    let ring_owner = engine.host.entities.first_id("WaterRings").unwrap();
    let sea = engine.host.entities.first_id("sea").unwrap();
    let view = |engine: &crate::Engine| {
        engine
            .host
            .characters
            .as_ref()
            .unwrap()
            .view(player)
            .unwrap()
    };
    let forward = |engine: &mut crate::Engine, pressed| {
        engine.control_input(crate::ControlInput::Button { code: 87, pressed });
    };
    let height = engine
        .host
        .sea_surface(sea)
        .unwrap()
        .sample(2.0, 1.0)?
        .height;
    let surface_y = height - 0.8 * 1.8;
    assert!(view(&engine).pose.position[1] > height);
    assert!(engine.host.water_rings_draws().is_empty());
    assert!(sounds.borrow().is_empty());
    forward(&mut engine, true);
    engine.frame(0)?;
    engine.frame(100)?;
    assert_eq!(
        sounds.borrow().as_slice(),
        ["run_wood"],
        "position {:?}, clip frame {:?}",
        view(&engine).pose.position,
        models.draws()?[0].character_frame
    );
    for _ in 0..40 {
        engine.frame(100)?;
        if view(&engine).pose.position[2] >= 3.0 {
            break;
        }
    }
    let wading = view(&engine).pose.position;
    assert!((3.0..3.5).contains(&wading[2]));
    assert_eq!(view(&engine).visual_position(), wading);
    engine.frame(100)?;
    let distance = view(&engine).pose.position[2] - wading[2];
    assert!((0.16..0.20).contains(&distance), "{distance}");
    assert!((1.0..2.0).contains(&models.draws()?[0].character_frame.unwrap()));
    assert!(!engine.host.water_rings_draws().is_empty());
    {
        let sounds = sounds.borrow();
        assert!(
            sounds.iter().any(|alias| alias == "step_water"),
            "{sounds:?}"
        );
        assert!(
            sounds
                .iter()
                .all(|alias| matches!(alias.as_str(), "run_wood" | "step_water"))
        );
    }

    for _ in 0..50 {
        engine.frame(100)?;
        if (view(&engine).visual_position()[1] - surface_y).abs() < 1e-4 {
            break;
        }
    }
    let swimming = view(&engine);
    assert!(swimming.pose.position[1] < surface_y);
    assert!((swimming.visual_position()[1] - surface_y).abs() < 1e-4);
    let y = models.draws()?[0].matrix[13];
    assert!((y - surface_y).abs() < 1e-4);

    forward(&mut engine, false);
    sounds.borrow_mut().clear();
    for _ in 0..6 {
        engine.frame(100)?;
    }
    let stroke_start = view(&engine).pose.position[2];
    let mut stroke_restarted = false;
    for _ in 0..5 {
        engine.frame(100)?;
        let frame = models.draws()?[0].character_frame.unwrap();
        assert!((2.0..=3.0).contains(&frame));
        stroke_restarted |= frame < 2.95;
    }
    assert!(stroke_restarted);
    assert!((view(&engine).pose.position[2] - stroke_start - 0.4).abs() < 1e-4);
    {
        let sounds = sounds.borrow();
        assert!(
            sounds.len() >= 3 && sounds.iter().all(|alias| alias == "swiming"),
            "{sounds:?}"
        );
    }

    let mut event = Message::new("", vec![])?;
    for (name, raised) in [("wave_high", true), ("wave_base", false)] {
        engine.emit_event(name, &mut event)?;
        for _ in 0..10 {
            engine.frame(100)?;
            let y = view(&engine).visual_position()[1];
            if (raised && y > surface_y + 0.08) || (!raised && (y - surface_y).abs() < 1e-4) {
                break;
            }
        }
        let [x, y, z] = view(&engine).visual_position();
        let wave = engine.host.sea_surface(sea).unwrap().sample(x, z)?.height;
        assert!((y - (wave - 0.8 * 1.8)).abs() < 1e-4);
        assert!((models.draws()?[0].matrix[13] - y).abs() < 1e-4);
    }

    for _ in 0..11 {
        engine.control_input(crate::ControlInput::MouseMotion { x: 30.0, y: 0.0 });
        engine.frame(100)?;
    }
    engine.frame(100)?;
    assert!(view(&engine).pose.angle.cos() < -0.95);
    forward(&mut engine, true);
    for _ in 0..65 {
        engine.frame(100)?;
        let character = view(&engine);
        if character.pose.position[1] > height {
            break;
        }
    }
    let ashore = view(&engine);
    assert!(
        ashore.pose.position[1] > height,
        "{:?}",
        ashore.pose.position
    );
    assert_eq!(ashore.visual_position(), ashore.pose.position);
    assert_eq!(models.draws()?[0].matrix[13], ashore.pose.position[1]);
    engine.emit_event("erase_swimmer", &mut event)?;
    engine.frame(0)?;
    assert!(!engine.host.entities.is_valid(ring_owner));
    assert!(engine.host.water_rings_draws().is_empty());
    Ok(())
}

fn write_ring_texture(root: &std::path::Path) -> Result<()> {
    let textures = root.join("RESOURCE/Textures");
    std::fs::create_dir_all(&textures)?;
    let mut texture = [0u32, 2, 1, 1, 21, 8].map(u32::to_le_bytes).concat();
    texture.extend([0xff; 8]);
    std::fs::write(textures.join("ring.tga.tx"), texture)?;
    Ok(())
}

#[test]
fn native_water_rings_expand_follow_the_surface_and_reuse_expired_slots() -> Result<()> {
    let files = fixture()?;
    write_wave_frames(&files.0)?;
    write_ring_texture(&files.0)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object water, rings;
        #event_handler("fill_rings", "Fill");
        #event_handler("rise", "Rise");
        #event_handler("erase_rings", "Erase");
        void Main() {
            CreateEntity(&water, "sea");
            LayerAddObject(1, &water, 65530);
            water.Sea2.Amp1 = 0.4;
            water.Sea2.Amp2 = 0.0;
            water.MaxSeaHeight = 2.0;
            CreateEntity(&rings, "WaterRings");
            SendMessage(rings, "ffflll", 9.0, 9.0, 0.0, false, false, false);
        }
        void Fill() {
            for (int i = 0; i < 26; i++) {
                SendMessage(rings, "ffflll", makefloat(i), 3.0, 0.0, false, false, true);
            }
        }
        void Rise() {
            water.Sea2.Amp1 = 0.8;
            water.MaxSeaHeight = 2.0;
        }
        void Erase() { DeleteClass(&rings); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let host = NativeHost::new()?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.frame(0)?;
    assert!(engine.host.water_rings_draws().is_empty());
    let mut msg = Message::new("", Vec::new())?;
    engine.emit_event("fill_rings", &mut msg)?;
    engine.frame(200)?;
    let initial = engine.host.water_rings_draws();
    assert_eq!(initial.len(), 1);
    let vertices = &initial[0].vertices;
    assert_eq!(vertices.len(), 25 * 9);
    assert!(vertices.iter().all(|vertex| vertex.alpha == 0.0));
    assert_eq!(vertices[0].uv, [0.0, 0.0]);
    assert_eq!(vertices[8].uv, [0.5, 1.0]);
    assert_eq!(vertices[24 * 9 + 4].position[0], 24.0);
    let start_xz = |idx: usize| {
        let [x, _, z] = vertices[idx].position;
        glam::Vec2::new(x, z)
    };
    assert!((start_xz(4).distance(start_xz(1)) - 0.4).abs() < 1e-5);
    let initial_y = vertices[4].position[1];

    engine.emit_event("rise", &mut msg)?;
    engine.frame(600)?;
    let visible = engine.host.water_rings_draws();
    let center = visible[0].vertices[4];
    assert_eq!(center.alpha, 50.0 / 255.0);
    assert!(center.position[1] > initial_y + 0.2);
    let corner = visible[0].vertices[1].position;
    assert!(
        (glam::Vec2::new(corner[0], corner[2]).distance(start_xz(4))
            - (0.4 + 1.5 * 200.0 / 1400.0))
            .abs()
            < 1e-5
    );
    engine.frame(600)?;
    assert_eq!(
        engine.host.water_rings_draws()[0].vertices[4].alpha,
        25.0 / 255.0
    );
    engine.frame(100)?;
    assert_eq!(engine.host.water_rings_draws()[0].vertices[4].alpha, 0.0);
    engine.frame(0)?;
    assert!(engine.host.water_rings_draws().is_empty());

    engine.emit_event("fill_rings", &mut msg)?;
    engine.frame(100)?;
    assert_eq!(engine.host.water_rings_draws()[0].vertices.len(), 25 * 9);
    engine.emit_event("erase_rings", &mut msg)?;
    assert!(engine.host.water_rings_draws().is_empty());
    Ok(())
}

#[test]
fn native_jump_recovery_selects_the_landing_clip_from_sea_depth() -> Result<()> {
    let files = inclined_quay_fixture(2.0, -2.0)?;
    write_wave_frames(&files.0)?;
    let resource = files.0.join("RESOURCE");
    let animations = resource.join("animation");
    write_hero_skeleton(&animations, &[[0.0; 3]; 10])?;
    std::fs::write(
        animations.join("hero.ani"),
        r#"animation=hero.an
        [idle_1]
        start_time=0
        end_time=1
        [walk]
        start_time=1
        end_time=2
        loop=true
        data = "Walk speed", "1.8"
        [jump]
        start_time=2
        end_time=4
        event = "Jump pause",50%,always
        [fall_land]
        start_time=5
        end_time=7
        speed=0.3
        loop=false
        [fall_water]
        start_time=7
        end_time=9
        speed=0.3
        loop=false
        "#,
    )?;
    let model_dir = resource.join("MODELS");
    std::fs::copy(
        model_dir.join("locators.gm"),
        model_dir.join("quay_jump.gm"),
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, water;
        #event_handler("shallow", "Shallow");
        void Shallow() { SendMessage(player, "lffff", 30211, 2.0, 0.0, 3.0, 0.0); }
        void Main() {
            loc.swimming = 0;
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            SendMessage(loc, "ls", 30122, "quay_jump");
            CreateEntity(&water, "sea");
            LayerAddObject(1, &water, 65530);
            water.Sea2.Amp1 = 0.1;
            water.Sea2.Amp2 = 0.0;
            water.MaxSeaHeight = 2.0;
            CreateEntity(&player, "Player");
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lffff", 30211, 2.0, 0.0, 4.5, 0.0);
            MapControl(CreateControl("ChrJump"), 84);
            MapControl(CreateControl("ChrForward"), 87);
            MapControl(CreateControl("ChrRun"), 16);
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let player = engine.host.entities.first_id("Player").unwrap();
    let sea = engine.host.entities.first_id("sea").unwrap();
    let pose = |engine: &crate::Engine| {
        engine
            .host
            .characters
            .as_ref()
            .unwrap()
            .pose(player)
            .unwrap()
    };
    let frame = || -> Result<f32> { Ok(models.draws()?[0].character_frame.unwrap()) };
    let press = |engine: &mut crate::Engine, code, pressed| {
        engine.control_input(crate::ControlInput::Button { code, pressed });
    };
    press(&mut engine, 16, true);
    for (deep, first_frame) in [(true, 7.0), (false, 5.0)] {
        if !deep {
            engine.emit_event("shallow", &mut Message::new("", vec![])?)?;
        }
        press(&mut engine, 84, true);
        let mut saw_pause = false;
        for _ in 0..20 {
            engine.frame(100)?;
            let frame = frame()?;
            saw_pause |= frame == 3.0;
            if frame == first_frame {
                break;
            }
        }
        assert!(saw_pause);
        assert_eq!(frame()?, first_frame);
        let [x, y, z] = pose(&engine).position;
        let depth = engine.host.sea_surface(sea).unwrap().sample(x, z)?.height - y;
        assert!(depth > 0.0 && (depth > 0.8) == deep, "depth {depth}");
        assert!(engine.host.character_splashes_draw().is_none());
        press(&mut engine, 84, false);
        press(&mut engine, 87, true);
        for _ in 0..4 {
            engine.frame(100)?;
            assert!((pose(&engine).position[2] - z).abs() < 1e-5);
        }
        assert!(frame()? > first_frame);
        for _ in 0..9 {
            engine.frame(100)?;
        }
        assert!(pose(&engine).position[2] > z + 0.1);
        press(&mut engine, 87, false);
        engine.frame(100)?;
    }
    Ok(())
}

#[test]
fn native_jump_uses_the_location_patch_and_triggers_one_splash_at_the_sea_surface() -> Result<()> {
    let files = inclined_quay_fixture(2.0, -2.0)?;
    write_wave_frames(&files.0)?;
    let resource = files.0.join("RESOURCE");
    let models_dir = resource.join("MODELS");
    std::fs::copy(
        models_dir.join("locators.gm"),
        models_dir.join("quay_jump.gm"),
    )?;
    let animation = resource.join("animation/hero.ani");
    let mut descriptor = std::fs::read_to_string(&animation)?;
    descriptor.push_str("\n[jump]\nstart_time=1\nend_time=3\nevent=\"Jump pause\",50%,always\n");
    std::fs::write(animation, descriptor)?;
    let splash_dir = resource.join("Textures/LocEfx");
    std::fs::create_dir_all(&splash_dir)?;
    let mut texture = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
    texture.extend([0xff; 4]);
    std::fs::write(splash_dir.join("chrsplprt.tga.tx"), texture)?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, water, sound;
        #event_handler("enable_jump", "Enable");
        #event_handler("disable_swimming", "DisableSwimming");
        #event_handler("remove_jump", "RemoveJump");
        void Enable() { SendMessage(loc, "ls", 30122, "quay_jump"); }
        void RemoveJump() { SendMessage(loc, "ls", 30122, ""); }
        void DisableSwimming() {
            loc.swimming = 0;
            SendMessage(player, "lffff", 30211, 2.0, 0.0, 4.5, 0.0);
        }
        void Main() {
            CreateEntity(&sound, "Sound");
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            CreateEntity(&water, "sea");
            LayerAddObject(1, &water, 65530);
            water.Sea2.Amp1 = 0.1;
            water.Sea2.Amp2 = 0.0;
            water.MaxSeaHeight = 2.0;
            CreateEntity(&player, "Player");
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lffff", 30211, 2.0, 0.0, 4.5, 0.0);
            MapControl(CreateControl("ChrJump"), 84);
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let sounds = record_character_sounds(&mut host)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let player = engine.host.entities.first_id("Player").unwrap();
    let location = engine.host.entities.first_id("location").unwrap();
    let wall = engine.host.entities.first_id("MODELR").unwrap();
    let position = |engine: &crate::Engine| {
        engine
            .host
            .characters
            .as_ref()
            .unwrap()
            .pose(player)
            .unwrap()
            .position
    };
    let button = |engine: &mut crate::Engine, pressed| {
        engine.control_input(crate::ControlInput::Button { code: 84, pressed });
    };
    let mut event = Message::new("", vec![])?;
    button(&mut engine, true);
    engine.frame(100)?;
    engine.frame(100)?;
    engine.frame(100)?;
    assert_eq!(position(&engine)[2], 4.5);
    assert!(engine.host.character_splashes_draw().is_none());

    button(&mut engine, false);
    engine.frame(100)?;
    engine.emit_event("enable_jump", &mut event)?;
    assert!(
        engine
            .host
            .location_navigation
            .as_ref()
            .unwrap()
            .jump_patch(location)
            .is_some()
    );
    let collisions = engine.host.location_collisions.clone().unwrap();
    collisions.add(
        location,
        wall,
        storm_formats::geometry::CollisionMesh {
            vertices: [
                [0.0, -2.0, 5.0],
                [8.0, -2.0, 5.0],
                [0.0, 5.0, 5.0],
                [8.0, 5.0, 5.0],
            ]
            .into(),
            triangles: vec![[0, 1, 2], [1, 3, 2]],
        },
    );
    button(&mut engine, true);
    for _ in 0..3 {
        engine.frame(100)?;
    }
    assert_eq!(position(&engine)[2], 4.5);
    collisions.retain(location, |model| model != wall);
    button(&mut engine, false);
    engine.frame(100)?;

    button(&mut engine, true);
    engine.frame(100)?;
    engine.frame(100)?;
    engine.frame(100)?;
    let rising = position(&engine);
    assert!(rising[1] > 0.6 && rising[2] > 4.8, "{rising:?}");
    assert!(engine.host.character_splashes_draw().is_none());
    engine.frame(100)?;
    assert_eq!(models.draws()?[0].character_frame, Some(2.0));
    assert!(sounds.borrow().is_empty());

    let mut saw_splash = false;
    for _ in 0..17 {
        let [x, y, z] = position(&engine);
        let sea = engine
            .host
            .sea_surface(engine.host.entities.first_id("sea").unwrap())
            .unwrap();
        let wave = sea.sample(x, z)?.height;
        engine.frame(100)?;
        if let Some(draw) = engine.host.character_splashes_draw() {
            assert_eq!(draw.sprites.len(), 64);
            if !saw_splash {
                assert!(wave > y + 0.01);
                assert!(draw.sprites.iter().all(|sprite| {
                    let [px, py, pz] = sprite.position;
                    glam::Vec2::new(px - x, pz - z).length() < 0.31
                        && ((wave - 0.01)..=(wave + 0.36)).contains(&py)
                }));
            }
            saw_splash = true;
        }
    }
    assert!(saw_splash);
    let landed = position(&engine);
    assert!(landed[1] < -0.2 && landed[2] > 7.5, "{landed:?}");
    assert!(engine.host.character_splashes_draw().is_none());
    assert_eq!(sounds.borrow().as_slice(), ["jump_water"]);

    button(&mut engine, false);
    engine.frame(100)?;
    engine.emit_event("disable_swimming", &mut event)?;
    button(&mut engine, true);
    for _ in 0..20 {
        engine.frame(100)?;
        assert!(engine.host.character_splashes_draw().is_none());
    }
    assert!((position(&engine)[2] - landed[2]).abs() < 0.001);
    assert_eq!(sounds.borrow().as_slice(), ["jump_water", "jump"]);
    engine.emit_event("remove_jump", &mut event)?;
    assert!(
        engine
            .host
            .location_navigation
            .as_ref()
            .unwrap()
            .jump_patch(location)
            .is_none()
    );
    Ok(())
}

#[test]
fn native_player_action_emits_dialogue_indices_once_for_the_facing_character() -> Result<()> {
    let files = quay_fixture()?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, visitor, bystander;
        #event_handler("dlgReady", "StartConversation");
        #event_handler("fight", "Fight");
        #event_handler("stand", "Stand");
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            CreateEntity(&player, "Player");
            player.index = 0;
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lffff", 30211, 3.0, 0.0, 3.0, 0.0);
            CreateEntity(&visitor, "NPCharacter");
            visitor.index = 21;
            SendMessage(visitor, "lss", 30200, "hero", "hero");
            SendMessage(visitor, "lffff", 30211, 3.0, 0.0, 5.0, 0.0);
            CreateEntity(&bystander, "NPCharacter");
            bystander.index = 22;
            SendMessage(bystander, "lss", 30200, "hero", "hero");
            SendMessage(bystander, "lffff", 30211, 4.5, 0.0, 3.0, 0.0);
            MapControl(CreateControl("ChrAction"),1);
        }
        void StartConversation() {
            int speaker = GetEventData();
            int initiator = GetEventData();
            Trace("dialogue=" + speaker + "/" + initiator);
        }
        void Fight() {
            SendMessage(player, "lsl", 30373, "SetFightWOWeapon", true);
            SendMessage(player, "lsl", 30373, "SetFightMode", true);
        }
        void Stand() { SendMessage(player, "lsl", 30373, "SetFightMode", false); }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::new()));
    let log = trace.clone();
    host.set_trace_sink(move |line| {
        log.borrow_mut().push(line.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models)?;
    engine.frame(16)?;
    let click = |engine: &mut crate::Engine, pressed| {
        engine.control_input(crate::ControlInput::Button { code: 1, pressed });
    };
    click(&mut engine, true);
    engine.frame(16)?;
    assert!(trace.borrow().is_empty());
    engine.frame(16)?;
    assert!(trace.borrow().is_empty());
    engine.frame(16)?;
    assert_eq!(&*trace.borrow(), &["dialogue=21/0"]);
    engine.frame(250)?;
    assert_eq!(trace.borrow().len(), 1);

    click(&mut engine, false);
    engine.frame(16)?;
    click(&mut engine, true);
    engine.frame(16)?;
    engine.frame(16)?;
    engine.emit_event("fight", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    engine.emit_event("stand", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert_eq!(trace.borrow().len(), 1);

    click(&mut engine, false);
    engine.frame(16)?;
    click(&mut engine, true);
    engine.frame(16)?;
    engine.frame(250)?;
    assert_eq!(&*trace.borrow(), &["dialogue=21/0", "dialogue=21/0"]);
    Ok(())
}

#[test]
fn native_character_contact_pushes_characters_without_leaving_the_walk_patch() -> Result<()> {
    let files = quay_fixture()?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, visitor;
        #event_handler("edge", "Edge");
        #event_handler("separate_heights", "SeparateHeights");
        #event_handler("fight_contact", "FightContact");
        #event_handler("Location_CharacterColThreshold", "Contact");
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            CreateEntity(&player, "Player");
            CreateEntity(&visitor, "NPCharacter");
            player.id = "player";
            visitor.id = "visitor";
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(visitor, "lss", 30200, "hero", "hero");
            SendMessage(player, "lffff", 30211, 3.0, 0.0, 6.0, 0.0);
            SendMessage(visitor, "lffff", 30211, 3.0, 0.0, 6.8, 0.0);
            MapControl(CreateControl("ChrForward"),87);
            MapControl(CreateControl("ChrRun"),16);
        }
        void Edge() {
            SendMessage(player, "lffff", 30211, 3.0, 0.0, 9.3, 0.0);
            SendMessage(visitor, "lffff", 30211, 3.0, 0.0, 9.999, 0.0);
        }
        void SeparateHeights() {
            SendMessage(player, "lffff", 30211, 3.0, 0.0, 6.0, 0.0);
            SendMessage(visitor, "lffff", 30211, 3.0, 3.0, 6.18, 0.0);
        }
        void FightContact() {
            SendMessage(player, "lsl", 30373, "SetFightWOWeapon", true);
            SendMessage(visitor, "lsl", 30373, "SetFightWOWeapon", true);
            SendMessage(player, "lsl", 30373, "SetFightMode", true);
            SendMessage(visitor, "lsl", 30373, "SetFightMode", true);
            SendMessage(player, "lsl", 30373, "InDialog", true);
            SendMessage(visitor, "lsl", 30373, "InDialog", true);
            SendMessage(player, "lffff", 30211, 3.0, 0.0, 6.0, 0.0);
            SendMessage(visitor, "lffff", 30211, 3.0, 0.0, 6.8, 0.0);
        }
        void Contact() {
            string task = GetEventData();
            aref actor = GetEventData();
            Trace(actor.id + ":" + task);
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::new()));
    let log = trace.clone();
    host.set_trace_sink(move |line| {
        log.borrow_mut().push(line.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let hero = engine.host.entities.first_id("Player").unwrap();
    let npc = engine.host.entities.first_id("NPCharacter").unwrap();
    let characters = engine.host.characters.clone().unwrap();
    let position = |id| characters.pose(id).unwrap().position;
    for code in [16, 87] {
        engine.control_input(crate::ControlInput::Button {
            code,
            pressed: true,
        });
    }
    engine.frame(0)?;
    engine.frame(100)?;
    engine.frame(100)?;
    assert!(
        (position(hero)[2] - 6.108).abs() < 1e-5,
        "{:?}",
        position(hero)
    );
    assert!(
        (position(npc)[2] - 6.808).abs() < 1e-5,
        "{:?}",
        position(npc)
    );

    engine.emit_event("separate_heights", &mut Message::new("", vec![])?)?;
    engine.frame(100)?;
    assert!(
        (position(hero)[2] - 6.18).abs() < 1e-5,
        "{:?}",
        position(hero)
    );
    assert!(
        (position(npc)[2] - 6.18).abs() < 1e-5,
        "{:?}",
        position(npc)
    );
    assert!(position(npc)[1] > 1.8);

    engine.emit_event("edge", &mut Message::new("", vec![])?)?;
    for _ in 0..80 {
        engine.frame(16)?;
    }
    assert!(position(npc)[2] < 10.0 && position(npc)[2] > 9.99);
    assert!(position(hero)[2] > 9.25 && position(hero)[2] < 9.5);
    assert!(trace.borrow().iter().any(|line| line == "player:None"));
    assert!(trace.borrow().iter().any(|line| line == "visitor:Stay"));
    for id in [hero, npc] {
        let actor = characters.view(id).unwrap();
        let draw = models
            .draws()?
            .into_iter()
            .find(|draw| draw.entity == actor.model)
            .unwrap();
        assert_eq!(&draw.matrix[12..15], &position(id));
        assert_eq!(position(id)[1], 0.0001);
    }
    engine.emit_event("fight_contact", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert!((position(npc)[2] - position(hero)[2] - 1.5).abs() < 1e-5);
    Ok(())
}

#[test]
fn native_npc_returns_from_a_route_and_reports_an_unreachable_point_to_script() -> Result<()> {
    let files = quay_fixture()?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, citizen;
        int phase;
        #event_handler("CharacterUpdate", "UpdateCitizen");
        #event_handler("Location_CharacterEndTask", "Reached");
        #event_handler("Location_CharacterTaskFailure", "Failed");
        #event_handler("break_route", "BreakRoute");
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            citizen.id = "citizen";
            CreateEntity(&citizen, "NPCharacter");
            SendMessage(citizen, "lss", 30200, "hero", "hero");
            SendMessage(citizen, "lffff", 30211, 2.0, 0.0, 2.0, 0.0);
        }
        void UpdateCitizen() {
            aref actor = GetEventData();
            float elapsed = GetEventData();
            if (phase == 0 && elapsed > 0) {
                phase = 1;
                if (actor.id == "citizen" && SendMessage(actor, "lsfff", 30400, "Goto point", 6.0, 0.0, 4.0))
                    Trace("started");
            }
        }
        void Reached() {
            string task = GetEventData();
            aref actor = GetEventData();
            float x, y, z;
            SendMessage(actor, "leee", 30202, &x, &y, &z);
            if (task == "Goto point" && x > 5.5 && z > 3.5) {
                Trace("reached");
                SendMessage(actor, "lsfff", 30400, "Runto point", 2.0, 0.0, 2.0);
            }
            if (task == "Runto point" && x < 2.65 && z < 2.65) Trace("returned");
        }
        void BreakRoute() {
            SendMessage(loc, "ls", 30120, "quay_disconnected");
            SendMessage(citizen, "lsfff", 30400, "Goto point", 6.0, 0.0, 4.0);
        }
        void Failed() {
            string task = GetEventData();
            aref actor = GetEventData();
            if (task == "Goto point" && actor.id == "citizen") Trace("unreachable");
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::new()));
    let log = trace.clone();
    host.set_trace_sink(move |line| {
        log.borrow_mut().push(line.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    for _ in 0..100 {
        engine.frame(100)?;
    }
    assert_eq!(*trace.borrow(), ["started", "reached", "returned"]);
    engine.emit_event("break_route", &mut Message::new("", vec![])?)?;
    for _ in 0..10 {
        engine.frame(100)?;
    }
    assert_eq!(
        *trace.borrow(),
        ["started", "reached", "returned", "unreachable"]
    );
    Ok(())
}

#[test]
fn native_follower_pursues_a_live_target_and_reports_the_original_events() -> Result<()> {
    let files = quay_fixture()?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, hero, leader;
        #event_handler("Location_CharacterFollowGo", "FollowGo");
        #event_handler("Location_CharacterFollowStay", "FollowStay");
        #event_handler("Location_CharacterTaskFailure", "FollowFailed");
        #event_handler("move_far", "MoveFar");
        #event_handler("park", "Park");
        #event_handler("restore", "Restore");
        #event_handler("remove_target", "RemoveTarget");
        #event_handler("report_task", "ReportTask");
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            CreateEntity(&hero, "Player");
            CreateEntity(&leader, "NPCharacter");
            hero.id = "follower";
            SendMessage(hero, "lss", 30200, "hero", "hero");
            SendMessage(leader, "lss", 30200, "hero", "hero");
            SendMessage(hero, "lffff", 30211, 1.0, 0.0, 1.0, 0.0);
            SendMessage(leader, "lffff", 30211, 1.0, 0.0, 3.0, 0.0);
            SendMessage(hero, "lsi", 30400, "Follow character", leader);
            MapControl(CreateControl("ChrForward"),87);
        }
        void FollowGo() {
            string task = GetEventData();
            aref who = GetEventData();
            if (who.id == "follower" && task == "Follow character") Trace("go");
        }
        void FollowStay() {
            string task = GetEventData();
            aref who = GetEventData();
            if (who.id == "follower" && task == "Follow character") Trace("stay");
        }
        void FollowFailed() {
            string task = GetEventData();
            aref who = GetEventData();
            if (who.id == "follower" && task == "Follow character") Trace("failed");
        }
        void MoveFar() { SendMessage(leader, "lffff", 30211, 7.8, 0.0, 9.7, 0.0); }
        void Park() {
            SendMessage(hero, "l", 30401);
            SendMessage(hero, "ls", 30400, "Stay");
            SendMessage(leader, "lffff", 30211, 1.0, 0.0, 3.0, 0.0);
        }
        void Restore() { SendMessage(hero, "l", 30402); }
        void RemoveTarget() { DeleteClass(&leader); }
        void ReportTask() {
            string task;
            SendMessage(hero, "le", 30403, &task);
            Trace(task);
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::new()));
    let log = trace.clone();
    host.set_trace_sink(move |line| {
        log.borrow_mut().push(line.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let hero = engine.host.entities.first_id("Player").unwrap();
    let characters = engine.host.characters.clone().unwrap();
    let position = || characters.pose(hero).unwrap().position;
    let actor_model = characters.view(hero).unwrap().model;
    let control = |engine: &mut crate::Engine, pressed| {
        engine.control_input(crate::ControlInput::Button { code: 87, pressed });
    };
    let fire = |engine: &mut crate::Engine, event| {
        engine
            .emit_event(event, &mut Message::new("", vec![])?)
            .map(|_| ())
    };
    control(&mut engine, true);
    for _ in 0..12 {
        engine.frame(50)?;
    }
    assert_eq!(*trace.borrow(), ["stay"]);
    assert_eq!(position(), [1.0, 0.0001, 1.0]);
    control(&mut engine, false);

    fire(&mut engine, "move_far")?;
    let mut ran = false;
    let mut walked_after_run = false;
    for _ in 0..220 {
        engine.frame(50)?;
        let frame = models
            .draws()?
            .into_iter()
            .find(|draw| draw.entity == actor_model)
            .and_then(|draw| draw.character_frame)
            .unwrap();
        ran |= (2.0..3.0).contains(&frame);
        walked_after_run |= ran && (1.0..2.0).contains(&frame);
    }
    assert!(ran && walked_after_run);
    let near = position();
    assert!((near[0] - 7.8).hypot(near[2] - 9.7) <= 1.5, "{near:?}");
    assert_eq!(*trace.borrow(), ["stay", "go", "stay"]);
    fire(&mut engine, "report_task")?;
    fire(&mut engine, "park")?;
    for _ in 0..12 {
        engine.frame(50)?;
    }
    assert_eq!(position(), near);
    fire(&mut engine, "restore")?;
    engine.frame(50)?;
    fire(&mut engine, "remove_target")?;
    for _ in 0..12 {
        engine.frame(50)?;
    }
    fire(&mut engine, "report_task")?;
    assert_eq!(
        *trace.borrow(),
        [
            "stay",
            "go",
            "stay",
            "Follow character",
            "go",
            "failed",
            "None"
        ]
    );
    Ok(())
}

#[test]
fn native_nearby_query_grows_the_script_array_and_respects_sight() -> Result<()> {
    let files = quay_fixture()?;
    let mut empty = [0u8; 72];
    empty[..4].copy_from_slice(b"50.1");
    std::fs::write(
        files.0.join("RESOURCE/MODELS/routes.gm"),
        with_labels(
            &empty,
            &[
                ("goto", "side", [6.0, 0.0, 4.0]),
                ("goto", "advance", [4.5, 0.0, 7.0]),
                ("goto", "occupied", [3.0, 0.0, 8.0]),
            ],
        ),
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, hero, near, far, behind, found[2];
        #event_handler("sight", "Sight");
        void Spawn(ref citizen, int index, float z) {
            CreateEntity(citizen, "NPCharacter");
            citizen.index = index;
            SendMessage(citizen, "lss", 30200, "hero", "hero");
            SendMessage(citizen, "lffff", 30211, 3.0, 0.0, z, 0.0);
        }
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "ls", 30120, "quay");
            SendMessage(loc, "lssl", 30100, "routes", "", 10);
            SendMessage(loc, "l", 30130);
            CreateEntity(&hero, "Player");
            SendMessage(hero, "lss", 30200, "hero", "hero");
            SendMessage(hero, "lffff", 30211, 3.0, 0.0, 4.0, 0.0);
            Spawn(&far, 40, 8.0);
            Spawn(&behind, 30, 1.0);
            Spawn(&near, 15, 5.5);
            string waypoint;
            if (SendMessage(hero, "lsse", 30373, "FindForvardLocator", "goto", &waypoint)
                && waypoint == "advance") Trace("free waypoint");
            int n;
            SendMessage(hero, "leeffffll", 30370, &found, &n, 6.0, -1.0, -1.0, 0.0, false, true);
            if (n == 3 && GetArraySize(&found) == 3
                && found[0].index == "15" && found[1].index == "30" && found[2].index == "40"
                && stf(found[0].dist) == 1.5 && stf(found[0].dx) == 0.0
                && stf(found[0].dy) == 0.9 && stf(found[0].dz) == 1.5) Trace("sorted");
        }
        void Sight() {
            int n;
            SendMessage(hero, "leeffffll", 30370, &found, &n, 6.0, -1.0, 60.0, 0.01, true, true);
            if (n == 1 && found[0].index == "15") Trace("visible");
            if (SendMessage(hero, "li", 30371, near) && !SendMessage(hero, "li", 30371, far))
                Trace("occluded");
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::new()));
    let log = trace.clone();
    host.set_trace_sink(move |line| {
        log.borrow_mut().push(line.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models)?;
    engine.frame(0)?;
    let location = engine.host.entities.first_id("location").unwrap();
    engine.host.location_collisions.as_ref().unwrap().add(
        location,
        EntityId::INVALID,
        storm_formats::geometry::CollisionMesh {
            vertices: vec![[0.0, 0.0, 7.0], [6.0, 0.0, 7.0], [3.0, 5.0, 7.0]],
            triangles: vec![[0, 1, 2]],
        },
    );
    engine.emit_event("sight", &mut Message::new("", vec![])?)?;
    assert_eq!(
        *trace.borrow(),
        ["free waypoint", "sorted", "visible", "occluded"]
    );
    Ok(())
}

#[test]
fn native_character_targets_expire_clear_and_follow_sight_and_hearing() -> Result<()> {
    let files = player_fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, groups, hero, ally, enemy;
        int alarmActive;
        #event_handler("CharacterGroup_UpdateAlarm", "ReadAlarm");
        #event_handler("aged", "Aged");
        #event_handler("sight", "Sight");
        #event_handler("hearing", "Hearing");
        #event_handler("unload", "Unload");
        void Main() {
            CreateEntity(&loc,"location");
            CreateEntity(&groups,"CharactersGroups");
            CreateEntity(&hero,"Player");
            CreateEntity(&ally,"NPCharacter");
            CreateEntity(&enemy,"NPCharacter");
            SendMessage(hero,"lss",30200,"hero","hero");
            SendMessage(ally,"lss",30200,"hero","hero");
            SendMessage(enemy,"lss",30200,"hero","hero");
            SendMessage(hero,"lffff",30211,0.0,4.0,0.0,0.0);
            SendMessage(ally,"lffff",30211,1.5,4.0,0.0,0.0);
            SendMessage(enemy,"lffff",30211,0.0,4.0,3.0,0.0);
            SendMessage(enemy,"llsfll",30360,0,"saber",0.1,0,0);
            enemy.index = 41;
            SendMessage(groups,"sis","MoveChr",hero,"Player");
            SendMessage(groups,"sis","MoveChr",ally,"Player");
            SendMessage(groups,"sis","MoveChr",enemy,"Guard");
            SendMessage(groups,"ssss","SetRelation","Player","Guard","enemy");
            SendMessage(groups,"ssf","SetGroupLook","Player",0.0);
            SendMessage(groups,"ssf","SetGroupHear","Player",0.0);
            SendMessage(groups,"ssf","SetGroupLook","Guard",0.0);
            SendMessage(groups,"ssf","SetGroupHear","Guard",0.0);
            SendMessage(groups,"siif","AddTarget",hero,enemy,0.1);
            Report("manual",hero);
            Report("alerted",ally);
            if (stf(groups.distance) > 3.3 && stf(groups.distance) < 3.4) Trace("distance");
            SendMessage(groups,"s","ClearAllTargets");
            Report("clear",hero);
            Report("clear ally",ally);
            SendMessage(groups,"siif","AddTarget",hero,enemy,0.1);
        }
        void ReadAlarm() {
            float alarm = GetEventData();
            int active = GetEventData();
            if (alarm > 0.9) alarmActive = active;
        }
        void Report(string label, aref who) {
            int best = -1;
            SendMessage(groups,"sie","GetTrg",who,&best);
            int valid = sti(SendMessage(groups,"sii","VldTrg",who,enemy));
            Trace(label+"="+best+"/"+valid);
        }
        void Aged() {
            Trace("alarm="+alarmActive);
            Report("expired",hero);
        }
        void Sight() {
            SendMessage(groups,"ssf","SetGroupLook","Player",6.0);
            SendMessage(groups,"si","UpdChrTrg",hero);
            Report("seen",hero);
            SendMessage(groups,"s","ClearAllTargets");
            SendMessage(enemy,"lffff",30211,0.0,4.0,-3.0,0.0);
            SendMessage(groups,"si","UpdChrTrg",hero);
            Report("behind",hero);
        }
        void Hearing() {
            SendMessage(groups,"ssf","SetGroupHear","Player",4.0);
            SendMessage(groups,"s","ResetWaveTime");
        }
        void Unload() {
            Report("heard",hero);
            SendMessage(groups,"si","UnloadCharacter",enemy);
            Report("unloaded",hero);
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::with_random_seed(44)?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = trace.clone();
    host.set_trace_sink(move |message| {
        log.borrow_mut().push(message.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models)?;
    engine.frame(0)?;
    engine.frame(200)?;
    for event in ["aged", "sight", "hearing"] {
        engine.emit_event(event, &mut Message::new("", vec![])?)?;
    }
    for _ in 0..8 {
        engine.frame(16)?;
    }
    engine.emit_event("unload", &mut Message::new("", vec![])?)?;
    assert_eq!(
        *trace.borrow(),
        [
            "manual=41/1",
            "alerted=41/1",
            "distance",
            "clear=-1/0",
            "clear ally=-1/0",
            "alarm=1",
            "expired=-1/0",
            "seen=41/1",
            "behind=-1/0",
            "heard=41/1",
            "unloaded=-1/0",
        ]
    );
    Ok(())
}

#[test]
fn animated_fight_mode_checks_script_permission_and_transfers_the_saber() -> Result<()> {
    let files = player_fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("RESOURCE/animation/hero.ani"),
        r#"animation=hero.an
        [idle_1]
        start_time=0
        end_time=2
        [Normal to fight]
        start_time=0
        end_time=3
        speed=2
        event="Blade to hand", 2, normal
        event="LStep", 0, normal
        event="SndAlliace_sword_out", 1, normal
        event="Ignored in forward playback", 0, reverse
        event="Move blade", 1, normal
        [Fight to normal]
        start_time=0
        end_time=3
        type=reverse
        event="Ignored in reverse playback", 3, normal
        event="SndAlliace_sword_sh", 75%, reverse
        event="RStep", 50%, always
        [scripted thrust]
        start_time=0
        end_time=3
        loop=true
        event="SndAlliace_attack_thrust1", 2, normal
        event="SndAlliace_wrong_direction", 2, reverse
        event="sndalliace_wrong_prefix", 2, normal
        event="SndAlliace_", 2, normal
        "#,
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, sound;
        bool allowFight;
        #event_handler("tryDraw", "TryDraw");
        #event_handler("draw", "Draw");
        #event_handler("putAway", "PutAway");
        #event_handler("thrust", "Thrust");
        #event_handler("stop_action", "StopAction");
        #event_handler("Location_CharacterIsFight", "CanFight");
        #event_handler("Character_ChangeFightMode", "StanceChanged");
        void Main() {
            CreateEntity(&sound, "Sound");
            CreateEntity(&loc,"location");
            SendMessage(loc,"lssll",30100,"locators","",10,0);
            SendMessage(loc,"l",30130);
            player.index = 19;
            CreateEntity(&player,"Player");
            SendMessage(player,"lss",30200,"hero","hero");
            SendMessage(player,"llsfll",30360,0,"saber",0.1,0,0);
            SendMessage(player,"lss",30212,"RLD","Entry");
        }
        bool CanFight() {
            aref actor = GetEventData();
            if (actor.index == 19) Trace("policy");
            if (SendMessage(player,"ls",30373,"IsFightMode")) Trace("was fighting");
            return allowFight;
        }
        void StanceChanged() {
            int current = GetEventData();
            int previous = GetEventData();
            if (current == 1 && previous == 0) Trace("drew");
            if (current == 0 && previous == 1) Trace("put away");
        }
        void TryDraw() {
            if (!SendMessage(player,"lsl",30373,"ChangeFightMode",true)
                && !SendMessage(player,"ls",30373,"IsFightMode")) Trace("denied");
        }
        void Draw() {
            allowFight = true;
            if (!SendMessage(player,"lsl",30373,"ChangeFightMode",true)
                && SendMessage(player,"ls",30373,"IsFightMode")) Trace("entered");
        }
        void PutAway() {
            allowFight = false;
            if (SendMessage(player,"lsl",30373,"ChangeFightMode",false)) Trace("old stance");
        }
        void Thrust() { SendMessage(player,"ls",30350,"scripted thrust"); }
        void StopAction() { SendMessage(player,"ls",30350,""); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let sounds = record_character_sounds(&mut host)?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = trace.clone();
    host.set_trace_sink(move |message| {
        log.borrow_mut().push(message.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let assert_pose = |in_hand: bool, frame: f32| -> Result<()> {
        let draws = models.draws()?;
        let [actor, saber] = &draws[..] else {
            anyhow::bail!("expected a character with one saber");
        };
        assert!((actor.character_frame.context("missing character frame")? - frame).abs() < 1e-4);
        let saber_y = if in_hand { 5.3 } else { 4.8 };
        assert!((saber.matrix[13] - saber_y).abs() < 1e-4);
        Ok(())
    };
    engine.frame(0)?;
    engine.emit_event("tryDraw", &mut Message::new("", vec![])?)?;
    engine.emit_event("draw", &mut Message::new("", vec![])?)?;
    engine.frame(25)?;
    assert_pose(false, 0.5)?;
    assert_eq!(sounds.borrow().as_slice(), ["step_grass"]);
    engine.emit_event("putAway", &mut Message::new("", vec![])?)?;
    engine.frame(30)?;
    assert_pose(true, 1.1)?;
    assert_eq!(sounds.borrow().as_slice(), ["step_grass", "sword_out"]);
    for _ in 0..4 {
        engine.frame(25)?;
    }
    assert_pose(true, 3.0)?;
    engine.emit_event("putAway", &mut Message::new("", vec![])?)?;
    for _ in 0..4 {
        engine.frame(25)?;
    }
    assert_pose(true, 2.0)?;
    assert_eq!(
        sounds.borrow().as_slice(),
        ["step_grass", "sword_out", "sword_sh"]
    );
    for _ in 0..8 {
        engine.frame(25)?;
    }
    assert_pose(false, 0.0)?;
    assert_eq!(
        sounds.borrow().as_slice(),
        ["step_grass", "sword_out", "sword_sh", "step_grass"]
    );
    assert_eq!(
        *trace.borrow(),
        [
            "policy",
            "denied",
            "policy",
            "drew",
            "entered",
            "old stance",
            "policy",
            "was fighting",
            "put away",
            "old stance",
        ]
    );
    sounds.borrow_mut().clear();
    let mut event = Message::new("", vec![])?;
    engine.emit_event("thrust", &mut event)?;
    engine.frame(150)?;
    assert!(sounds.borrow().is_empty());
    engine.frame(50)?;
    engine.frame(0)?;
    assert_eq!(sounds.borrow().as_slice(), ["attack_thrust1"]);
    engine.frame(310)?;
    assert_eq!(
        sounds.borrow().as_slice(),
        ["attack_thrust1", "attack_thrust1"]
    );
    engine.emit_event("stop_action", &mut event)?;
    engine.frame(500)?;
    assert_eq!(sounds.borrow().len(), 2);
    Ok(())
}

#[test]
fn scripted_character_animation_dispatches_body_and_end_callbacks() -> Result<()> {
    let files = player_fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("RESOURCE/animation/hero.ani"),
        r#"animation=hero.an
        [idle_1]
        start_time=0
        end_time=2
        [fall]
        start_time=0
        end_time=3
        event="dEaTh SoUnD", 1, normal
        [cycle]
        loop=true
        type=reverse
        start_time=0
        end_time=3
        event="Death sound", 3, reverse
        "#,
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player;
        bool stop_on_end;
        #event_handler("fall", "Fall");
        #event_handler("cycle", "Cycle");
        #event_handler("finish_cycle", "FinishCycle");
        void Main() {
            SetEventHandler("Event_ChrSnd_Body", "Body", 0);
            SetEventHandler("Location_Character_EndAction", "End", 0);
            CreateEntity(&loc, "location");
            SendMessage(loc, "lssll", 30100, "locators", "", 10, 0);
            SendMessage(loc, "l", 30130);
            player.index = 19;
            CreateEntity(&player, "Player");
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lss", 30212, "RLD", "Entry");
        }
        void Fall() { SendMessage(player, "ls", 30350, "fall"); }
        void Cycle() { SendMessage(player, "ls", 30350, "cycle"); }
        void FinishCycle() { stop_on_end = true; }
        void Body() {
            aref actor = GetEventData();
            if(actor.index == 19) Trace("body");
        }
        void End() {
            aref actor = GetEventData();
            if(actor.index == 19) Trace("end");
            if(stop_on_end) SendMessage(actor, "ls", 30350, "");
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&trace);
    host.set_trace_sink(move |message| {
        log.borrow_mut().push(message.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models)?;
    let mut event = Message::new("", vec![])?;
    engine.frame(0)?;
    let actor = engine.host.entities.first_id("Player").unwrap();
    assert!(
        engine
            .host
            .characters
            .as_ref()
            .unwrap()
            .view(actor)
            .is_some()
    );
    engine.emit_event("fall", &mut event)?;
    engine.frame(50)?;
    assert!(trace.borrow().is_empty());
    engine.frame(60)?;
    assert_eq!(trace.borrow().as_slice(), ["body"]);
    engine.frame(200)?;
    engine.frame(500)?;
    assert_eq!(trace.borrow().as_slice(), ["body", "end"]);

    trace.borrow_mut().clear();
    engine.emit_event("cycle", &mut event)?;
    engine.frame(50)?;
    assert_eq!(trace.borrow().as_slice(), ["body"]);
    engine.frame(260)?;
    assert_eq!(trace.borrow().as_slice(), ["body", "end", "body"]);
    engine.emit_event("finish_cycle", &mut event)?;
    engine.frame(300)?;
    engine.frame(500)?;
    assert_eq!(trace.borrow().as_slice(), ["body", "end", "body", "end"]);
    Ok(())
}

#[test]
fn character_item_cues_attach_a_model_at_an_animated_locator_and_remove_it() -> Result<()> {
    let files = player_fixture()?;
    let resource = files.0.join("RESOURCE");
    let hand_items = resource.join("MODELS/Ammo/HandsItems");
    std::fs::create_dir_all(&hand_items)?;
    // Add EnvAmmo to stage 1 of the single-UV GM. This technique generates its UVs.
    let mut gm = std::fs::read(resource.join("MODELS/Ammo/saber.gm"))?;
    let name_offset = word(&gm, 2);
    let names_end = 72 + name_offset;
    let materials = names_end + 4 * (word(&gm, 3) + word(&gm, 4));
    assert_eq!(word(&gm, 4), 1);
    set(&mut gm[materials..], 7, 2);
    set(&mut gm[materials..], 11, 1);
    gm.splice(materials..materials, (name_offset as u32).to_le_bytes());
    let env_name = b"EnvAmmo.tga\0";
    gm.splice(names_end..names_end, env_name.iter().copied());
    set(&mut gm, 2, name_offset + env_name.len());
    set(&mut gm, 4, 2);
    std::fs::write(hand_items.join("Cup.gm"), gm)?;
    let env_path = resource.join("Textures/Ammo/EnvAmmo.tga.tx");
    let mut env = [storm_formats::TxHeader::CUBEMAP, 1, 1, 1, 21, 4]
        .map(u32::to_le_bytes)
        .concat();
    env.extend([11, 22, 33, 255].repeat(6));
    std::fs::write(&env_path, env)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        resource.join("animation/hero.ani"),
        r#"animation=hero.an
        [idle_1]
        start_time=0
        end_time=2
        [drink]
        start_time=0
        end_time=3
        event="itemaction_set", 0, normal
        event="itemaction_set1", 1, normal
        event="itemaction_SET1", 50%, normal
        event="itemaction_Reset1extra", 2, normal
        [carry]
        start_time=0
        end_time=3
        loop=true
        event="itemaction_set2", 0, normal
        "#,
    )?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player;
        #event_handler("drink", "Drink");
        #event_handler("carry", "Carry");
        #event_handler("interrupt", "Interrupt");
        #event_handler("delete_actor", "DeleteActor");
        void Main() {
            SetEventHandler("Location_CharacterItemAction", "ItemAction", 0);
            CreateEntity(&loc, "location");
            SendMessage(loc, "lssll", 30100, "locators", "", 10, 0);
            SendMessage(loc, "l", 30130);
            player.index = 19;
            CreateEntity(&player, "Player");
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lss", 30212, "RLD", "Entry");
        }
        void Drink() { SendMessage(player, "ls", 30350, "drink"); }
        void Carry() { SendMessage(player, "ls", 30350, "carry"); }
        void Interrupt() { SendMessage(player, "ls", 30350, ""); }
        void DeleteActor() { DeleteClass(&player); }
        void ItemAction() {
            aref actor = GetEventData();
            string action = GetEventData();
            int index = GetEventData();
            if (actor.index != 19) return;
            Trace(action + ":" + index);
            if (index < 0) return;
            if (action == "set") SendMessage(actor, "lslss", 30373, "TieItem", index,
                                             "HandsItems\cup", "cAmErA");
            if (action == "reset") SendMessage(actor, "lsl", 30373, "UntieItem", index);
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = Rc::clone(&trace);
    host.set_trace_sink(move |message| {
        log.borrow_mut().push(message.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let actor_model = models.draws()?[0].entity;
    let item = || -> Result<Option<Draw>> {
        let items = models
            .draws()?
            .into_iter()
            .filter(|draw| draw.entity != actor_model)
            .collect::<Vec<_>>();
        assert!(items.len() <= 1, "the same item index was drawn twice");
        Ok(items.into_iter().next())
    };
    let mut event = Message::new("", vec![])?;
    engine.emit_event("drink", &mut event)?;
    engine.frame(50)?;
    assert!(item()?.is_none());
    assert_eq!(trace.borrow().as_slice(), ["set:-1"]);
    engine.frame(60)?;
    let cup = item()?.context("cup at the first item marker")?;
    assert_eq!(cup.part, DrawPart::CharacterItem);
    let environment = cup.asset.meshes[0].environment_map.context("GM stage 1")?;
    assert_eq!(
        cup.asset.environment_maps[environment].faces[0][0].rgba,
        [33, 22, 11, 255]
    );
    assert!((cup.matrix[12] - 0.67).abs() < 1e-5);
    assert!((cup.matrix[13] - 5.65).abs() < 1e-5);
    assert_eq!(cup.matrix[14], -2.0);
    engine.frame(50)?;
    let moved_cup = item()?.context("cup at the second item marker")?;
    assert_eq!(moved_cup.entity, cup.entity);
    assert!(moved_cup.matrix[12] < cup.matrix[12] - 0.1);
    engine.frame(50)?;
    assert!(item()?.is_none());
    assert!(!engine.host.entities.is_valid(cup.entity));
    assert_eq!(
        trace.borrow().as_slice(),
        ["set:-1", "set:1", "set:1", "reset:1"]
    );

    engine.emit_event("carry", &mut event)?;
    engine.frame(50)?;
    let carried = item()?.context("cup in the looping carry action")?.entity;
    engine.frame(300)?;
    assert_eq!(item()?.unwrap().entity, carried);
    engine.emit_event("interrupt", &mut event)?;
    engine.frame(0)?;
    assert!(item()?.is_none());
    assert!(!engine.host.entities.is_valid(carried));

    engine.emit_event("carry", &mut event)?;
    engine.frame(50)?;
    let carried = item()?.unwrap().entity;
    engine.emit_event("delete_actor", &mut event)?;
    engine.frame(0)?;
    assert!(!engine.host.entities.is_valid(carried));
    assert!(models.draws()?.iter().all(|draw| draw.entity != carried));
    engine.frame(0)?;
    assert!(models.draws()?.is_empty());
    std::fs::remove_file(env_path)?;
    let (_, without_map) = models.load_character_item("HandsItems/cup")?;
    assert!(without_map.meshes[0].environment_map.is_none());
    Ok(())
}

#[test]
fn scripted_shot_cues_switch_the_pistol_and_stop_when_the_script_replaces_the_action() -> Result<()>
{
    let files = player_fixture()?;
    let resource = files.0.join("RESOURCE");
    let hero = resource.join("MODELS/Characters/Hero.gm");
    std::fs::write(
        &hero,
        with_labels(
            &std::fs::read(&hero)?,
            &[
                ("sockets", "gun_belt", [0.35, 0.6, 0.0]),
                ("sockets", "gun_hand", [-0.3, 1.4, 0.0]),
            ],
        ),
    )?;
    std::fs::copy(
        resource.join("MODELS/Ammo/saber.gm"),
        resource.join("MODELS/Ammo/Pistol.gm"),
    )?;
    std::fs::write(
        resource.join("animation/hero.ani"),
        r#"animation=hero.an
        [idle_1]
        start_time=0
        end_time=2
        [Shot]
        start_time=0
        end_time=3
        event="To hand", 25%, normal
        event="Fire", 50%, normal
        event="To belt", 75%, normal
        [Other]
        start_time=0
        end_time=3
        event="To hand", 25%, normal
        event="Fire", 50%, normal
        [CustomShot]
        start_time=0
        end_time=3
        event="TO HAND", 1, normal
        event="fire", 2, normal
        event="To belt", 2, normal
        "#,
    )?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, actor;
        int interrupt;
        #event_handler("other", "Other");
        #event_handler("shot", "Shot");
        #event_handler("custom", "Custom");
        #event_handler("stow", "Stow");
        #event_handler("ActorMakeShot", "OnShot");
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "lssll", 30100, "locators", "", 10, 0);
            SendMessage(loc, "l", 30130);
            actor.index = 19;
            CreateEntity(&actor, "NPCharacter");
            SendMessage(actor, "lss", 30200, "hero", "hero");
            SendMessage(actor, "lss", 30212, "RLD", "Entry");
            SendMessage(actor, "ls", 30361, "Pistol");
        }
        void Other() { SendMessage(actor, "ls", 30350, "Other"); }
        void Shot() { SendMessage(actor, "ls", 30350, "shot"); }
        void Custom() {
            actor.actions.shot = "customshot";
            interrupt = 1;
            SendMessage(actor, "ls", 30350, "CustomShot");
        }
        void Stow() { SendMessage(actor, "lsl", 30373, "GunBelt", true); }
        void OnShot() {
            aref shooter = GetEventData();
            if (shooter.index == 19) Trace("ActorMakeShot");
            if (interrupt) SendMessage(shooter, "ls", 30350, "idle_1");
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = trace.clone();
    host.set_trace_sink(move |line| {
        sink.borrow_mut().push(line.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let pistol = || -> Result<Draw> {
        let draws = models.draws()?;
        assert_eq!(draws.len(), 2);
        assert_eq!(draws[1].part, DrawPart::CharacterItem);
        Ok(draws[1].clone())
    };
    engine.frame(0)?;
    let pistol_id = pistol()?.entity;
    let check_mount = |height: f32| -> Result<()> {
        let pistol = pistol()?;
        assert_eq!(pistol.entity, pistol_id);
        assert!(
            (pistol.matrix[13] - height).abs() < 1e-5,
            "{:?}",
            pistol.matrix
        );
        Ok(())
    };
    check_mount(4.6)?;
    let mut event = Message::new("", vec![])?;
    engine.emit_event("other", &mut event)?;
    engine.frame(220)?;
    check_mount(4.6)?;
    assert!(trace.borrow().is_empty());

    engine.emit_event("shot", &mut event)?;
    engine.frame(74)?;
    check_mount(4.6)?;
    engine.frame(2)?;
    check_mount(5.4)?;
    assert!(trace.borrow().is_empty());
    engine.frame(75)?;
    check_mount(5.4)?;
    assert_eq!(trace.borrow().as_slice(), ["ActorMakeShot"]);
    engine.frame(75)?;
    check_mount(4.6)?;

    engine.emit_event("custom", &mut event)?;
    engine.frame(102)?;
    check_mount(5.4)?;
    engine.frame(100)?;
    check_mount(5.4)?; // The callback discarded the remaining belt cue in that substep.
    assert_eq!(
        trace.borrow().as_slice(),
        ["ActorMakeShot", "ActorMakeShot"]
    );
    engine.emit_event("stow", &mut event)?;
    engine.frame(0)?;
    check_mount(4.6)?;
    Ok(())
}

#[test]
fn character_entry_and_exit_fade_before_notifying_the_script() -> Result<()> {
    let files = player_fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, actor, camera;
        #event_handler("arrive", "Arrive");
        #event_handler("bad_locator", "BadLocator");
        #event_handler("far", "Far");
        #event_handler("leave", "Leave");
        #event_handler("Location_CharacterEntryToLocation", "OnEntry");
        #event_handler("Location_CharacterExitFromLocation", "OnExit");

        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "lssll", 30100, "locators", "", 10, 0);
            SendMessage(loc, "l", 30130);
            actor.index = 19;
            CreateEntity(&actor, "NPCharacter");
            SendMessage(actor, "lss", 30200, "hero", "hero");
            SendMessage(actor, "lss", 30212, "RLD", "Entry");
            SendMessage(actor, "llsfll", 30360, 0, "saber", 0.1, 0, 0);
            CreateEntity(&camera, "LocationCamera");
            SendMessage(camera, "li", 30500, actor);
            Far();
        }

        void Arrive() {
            SendMessage(actor, "lss", 30330, "RLD", "Entry");
            SendMessage(actor, "lslss", 30373, "TieItem", 1, "saber", "CAMERA");
            SendMessage(camera, "lffflfff", -4, 1.1, 6.0, -2.1, 1, 1.0, 5.0, -2.0);
        }

        void BadLocator() {
            if (!SendMessage(actor, "lss", 30330, "RLD", "Missing")) Trace("invalid entry");
        }

        void Far() {
            SendMessage(camera, "lffflfff", -4, 2.2, 6.0, -3.2, 1, 1.0, 5.0, -2.0);
        }

        void Leave() {
            SendMessage(actor, "l", 30331);
        }

        void OnEntry() {
            aref entered = GetEventData();
            if (entered.index == 19) Trace("entry complete");
        }

        void OnExit() {
            aref leaving = GetEventData();
            object body;
            if (leaving.index == 19
                && IsEntity(actor)
                && SendMessage(leaving, "le", 30201, &body)
                && IsEntity(body)) {
                Trace("exit before removal");
            }
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let sink = trace.clone();
    host.set_trace_sink(move |message| {
        sink.borrow_mut().push(message.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let check = |count: usize, opacity: f32| -> Result<()> {
        let draws = models.draws()?;
        assert_eq!(draws.len(), count);
        for draw in draws {
            assert!(
                (draw.opacity - opacity).abs() < 1e-5,
                "opacity {}",
                draw.opacity
            );
        }
        Ok(())
    };

    engine.frame(0)?;
    let actor = engine
        .host
        .entities
        .first_id("NPCharacter")
        .context("actor")?;
    check(2, 1.0)?;
    let mut event = Message::new("", vec![])?;
    engine.emit_event("arrive", &mut event)?;
    engine.frame(0)?;
    check(0, 0.0)?;
    engine.frame(100)?;
    check(3, 0.084)?;
    let owned: Vec<_> = models.draws()?.iter().map(|draw| draw.entity).collect();

    engine.emit_event("bad_locator", &mut event)?;
    engine.emit_event("far", &mut event)?;
    engine.frame(400)?;
    check(3, 0.6)?;
    engine.frame(333)?;
    check(3, 0.9996)?;
    assert_eq!(trace.borrow().as_slice(), ["invalid entry"]);
    engine.frame(1)?;
    check(3, 1.0)?;
    assert_eq!(
        trace.borrow().as_slice(),
        ["invalid entry", "entry complete"]
    );

    engine.emit_event("leave", &mut event)?;
    engine.frame(400)?;
    check(3, 0.52)?;
    engine.emit_event("leave", &mut event)?;
    engine.frame(433)?;
    check(3, 0.0004)?;
    assert!(engine.host.entities.is_valid(actor));
    assert_eq!(
        trace.borrow().as_slice(),
        ["invalid entry", "entry complete"]
    );
    engine.frame(1)?;
    check(0, 0.0)?;
    assert!(!engine.host.entities.is_valid(actor));
    assert!(owned.iter().all(|&id| !engine.host.entities.is_valid(id)));
    engine.frame(100)?;
    assert_eq!(
        trace.borrow().as_slice(),
        ["invalid entry", "entry complete", "exit before removal"]
    );
    Ok(())
}

#[test]
fn a_nearby_camera_fades_the_character_and_equipment_together() -> Result<()> {
    let files = player_fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, camera;
        #event_handler("near", "Near");
        #event_handler("edge", "Edge");
        #event_handler("far", "Far");
        void Main() {
            CreateEntity(&loc, "location");
            SendMessage(loc, "lssll", 30100, "locators", "", 10, 0);
            SendMessage(loc, "l", 30130);
            CreateEntity(&player, "Player");
            SendMessage(player, "lss", 30200, "hero", "hero");
            SendMessage(player, "lss", 30212, "RLD", "Entry");
            SendMessage(player, "llsfll", 30360, 0, "saber", 0.1, 0, 0);
            CreateEntity(&camera, "LocationCamera");
            SendMessage(camera, "li", 30500, player);
            Far();
        }
        void Near() {
            SendMessage(player, "lslss", 30373, "TieItem", 1, "saber", "CAMERA");
            SendMessage(camera, "lffflfff", -4, 1.1, 6.0, -2.1, 1, 1.0, 5.0, -2.0);
        }
        void Edge() {
            SendMessage(camera, "lffflfff", -4, 1.5, 6.0, -2.0, 1, 1.0, 5.0, -2.0);
        }
        void Far() {
            SendMessage(camera, "lffflfff", -4, 2.2, 6.0, -3.2, 1, 1.0, 5.0, -2.0);
        }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let check = |count: usize, opacity: f32| -> Result<()> {
        let draws = models.draws()?;
        assert_eq!(draws.len(), count);
        assert_eq!(draws[0].part, DrawPart::Character);
        for draw in &draws[1..] {
            assert_eq!(draw.part, DrawPart::CharacterItem);
        }
        for draw in draws {
            assert!(
                (draw.opacity - opacity).abs() < 1e-5,
                "opacity {}",
                draw.opacity
            );
        }
        Ok(())
    };
    engine.frame(0)?;
    check(2, 1.0)?;
    let mut event = Message::new("", vec![])?;
    engine.emit_event("near", &mut event)?;
    engine.frame(100)?;
    check(3, 0.7)?;
    engine.frame(400)?;
    check(3, 0.1)?;
    engine.emit_event("edge", &mut event)?;
    engine.frame(100)?;
    check(3, 0.4)?;
    engine.emit_event("far", &mut event)?;
    engine.frame(250)?;
    check(3, 1.0)?;
    Ok(())
}

#[test]
fn native_player_loads_and_poses_the_character_model_at_a_location_locator() -> Result<()> {
    let files = player_fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, player, model, camera;
        float reportedX;
        #event_handler("gesture", "Gesture");
        #event_handler("unload", "Unload");
        #event_handler("cameraRequested", "CameraRequested");
        #event_handler("readCamera", "ReadCamera");
        #event_handler("CameraPosAng", "CameraPosAng");
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"lssll",30100,"locators","",10,0);
            SendMessage(loc,"l",30130);
            CreateEntity(&player,"Player");
            SendMessage(player,"lss",30200,"hero","hero");
            SendMessage(player,"llsfll",30360,0,"saber",0.1,0,0);
            SendMessage(player,"le",30201,&model);
            SendMessage(player,"lss",30212,"RLD","Entry");
            float x,y,z;
            SendMessage(player,"leee",30202,&x,&y,&z);
            if (IsEntity(model) && x == 1.0 && y == 4.0 && z == -2.0) Trace("spawned");
            if (!SendMessage(loc,"lfff",30150,1.7,4.0,-2.0)
                && SendMessage(loc,"lfff",30150,1.8,4.0,-2.0)
                && SendMessage(loc,"lfff",30150,1.0,5.5,-2.0)) Trace("free entry");
            SendMessage(player,"lsl",30373,"LockFightMode",true);
            SendMessage(player,"lsl",30373,"SetFightMode",true);
            if (!SendMessage(player,"ls",30373,"IsFightMode")) Trace("fight locked");
            SendMessage(player,"lsl",30373,"LockFightMode",false);
            SendMessage(player,"lsl",30373,"SetFightMode",true);
            if (!SendMessage(loc,"lfff",30150,2.05,4.0,-2.0)
                && SendMessage(loc,"lfff",30150,2.1,4.0,-2.0)) Trace("fight entry");
            SendMessage(player,"lsl",30373,"SetFightMode",false);
            SendMessage(player,"ls",30400,"None");
            SendMessage(player,"l",30401);
            SendMessage(player,"ls",30400,"Stay");
            SendMessage(player,"l",30402);
            string task;
            SendMessage(player,"le",30403,&task);
            if (task == "None") Trace("task restored");
            CreateEntity(&camera,"locationcamera");
            SendMessage(camera,"li",30500,player);
            SendMessage(camera,"l",30510);
            MapControl(CreateControl("ChrCamCameraSwitch"),9);
        }
        void Gesture() {
            SendMessage(player,"ls",30350,"gesture");
            SendMessage(player,"ll",21011,1);
        }
        void Unload() {
            DeleteClass(&player);
            if (SendMessage(loc,"lfff",30150,1.0,4.0,-2.0)) Trace("entry cleared");
        }
        void CameraRequested() { SendMessage(camera,"lfffl",30512,6.0,7.0,8.0,1); }
        void CameraPosAng() { reportedX = GetEventData(); }
        float ReadCamera() { return reportedX; }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = trace.clone();
    host.set_trace_sink(move |text| {
        log.borrow_mut().push(text.into());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    assert_eq!(
        *trace.borrow(),
        [
            "spawned",
            "free entry",
            "fight locked",
            "fight entry",
            "task restored"
        ]
    );
    let (eye, _) = engine
        .host
        .authored_camera()
        .and_then(|view| view.native_pose())
        .context("follow camera")?;
    assert!((eye[0] - 1.0).abs() < 1e-5 && (eye[2] + 2.0 + 3.0 * 0.4_f32.cos()).abs() < 1e-5);
    assert_eq!(engine.host.sound.as_ref().unwrap().listener_position(), eye);
    let draws = models.draws()?;
    assert_eq!(draws.len(), 2);
    let [first, saber] = &draws[..] else {
        unreachable!()
    };
    assert_eq!(first.part, DrawPart::Character);
    assert_eq!(&first.matrix[12..15], &[1.0, 4.0, -2.0]);
    assert_eq!(first.character_frame, Some(0.0));
    assert_eq!(saber.part, DrawPart::CharacterItem);
    assert_eq!(saber.character_frame, None);
    assert_eq!(&saber.matrix[12..15], &[0.6, 4.8, -2.0]);
    engine.emit_event("gesture", &mut Message::new("", vec![])?)?;
    engine.frame(50)?;
    let posed = models.draws()?;
    let [second, drawn_saber] = &posed[..] else {
        unreachable!()
    };
    assert_eq!(second.character_frame, Some(2.5));
    assert_eq!(drawn_saber.entity, saber.entity);
    assert!((drawn_saber.matrix[12] - 0.5).abs() < 1e-5);
    assert_eq!(&drawn_saber.matrix[13..15], &[5.3, -2.0]);
    let mesh = second
        .asset
        .meshes
        .iter()
        .find(|mesh| {
            matches!(
                mesh.dynamic,
                Some(storm_render::model::DynamicMesh::Character(_))
            )
        })
        .context("skinned mesh")?;
    let Some(storm_render::model::DynamicMesh::Character(skin)) = &mesh.dynamic else {
        unreachable!()
    };
    let mut later = mesh.vertices.clone();
    skin.deform(&mut later, 2.5)?;
    assert!((later[0].position[0] - mesh.vertices[0].position[0] + 0.75).abs() < 1e-5);
    engine.control_input(crate::ControlInput::Button {
        code: 9,
        pressed: true,
    });
    engine.frame(0)?;
    engine.frame(0)?;
    let (eye, _) = engine
        .host
        .authored_camera()
        .and_then(|view| view.native_pose())
        .context("eye camera")?;
    assert!(
        (eye[0] - 0.25).abs() < 1e-5 && (eye[1] - 5.65).abs() < 1e-5 && (eye[2] + 2.3).abs() < 1e-5,
        "eye camera at {eye:?}"
    );
    assert!(models.draws()?.is_empty());
    engine.emit_event("cameraRequested", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    let (eye, _) = engine
        .host
        .authored_camera()
        .and_then(|view| view.native_pose())
        .context("fixed camera")?;
    assert_eq!(eye, [6.0, 7.0, 8.0]);
    assert_eq!(models.draws()?.len(), 2);
    assert!(matches!(
        engine.emit_event("readCamera", &mut Message::new("", vec![])?)?,
        Some(storm_script::Value::Float(6.0))
    ));
    engine.emit_event("unload", &mut Message::new("", vec![])?)?;
    assert_eq!(
        trace.borrow().last().map(String::as_str),
        Some("entry cleared")
    );
    engine.frame(16)?;
    assert!(!models.live_ids()?.contains(&first.entity));
    assert!(!models.live_ids()?.contains(&saber.entity));
    engine.frame(16)?;
    assert!(models.draws()?.is_empty());
    assert!(engine.host.authored_camera().is_none());
    Ok(())
}

#[test]
fn configured_sails_and_ropes_follow_cloth_and_have_independent_lifetimes() -> Result<()> {
    let files = fixture()?;
    let root = files.0.join("RESOURCE");
    let body = std::fs::read(root.join("MODELS/root_yard.gm"))?;
    std::fs::write(
        root.join("MODELS/ship.gm"),
        with_labels(
            &body,
            &[
                ("geometry", "spars", [0.0, 6.0, 0.0]),
                ("rigging", "ropeb5", [-1.0, 0.0, 1.0]),
                ("rigging", "falb6", [-1.0, 0.0, -1.0]),
                ("rigging", "ropeb7", [0.0, 2.0, 0.0]),
            ],
        ),
    )?;
    std::fs::write(
        root.join("MODELS/ship_spars.gm"),
        with_labels(
            &body,
            &[
                ("sailt1", "sail1", [0.0, 0.0, 0.0]),
                ("sailt1", "sail2", [4.0, -2.0, 0.0]),
                ("sailt1", "sail3", [0.0, -3.0, 0.0]),
                ("sailn2", "sail1", [0.0, 0.0, 0.0]),
                ("sailn2", "sail2", [4.0, 0.0, 0.0]),
                ("sailn2", "sail3", [4.0, -3.0, 0.0]),
                ("sailn2", "sail4", [0.0, -3.0, 0.0]),
                ("sailn2", "sail0", [2.0, -1.5, 0.4]),
                ("sailn2", "ropee5", [4.0, -3.0, 0.0]),
                ("rigging", "fale6", [1.0, 0.0, 0.0]),
            ],
        ),
    )?;
    std::fs::create_dir(root.join("INI"))?;
    std::fs::write(
        root.join("INI/rigging.ini"),
        "[SAILS]\nWINDVECTOR_QNT = 200\nROLLINGSPEED = 0.01\n",
    )?;
    std::fs::create_dir(root.join("Textures/Ships"))?;
    let mut canvas = [0u32, 1, 1, 1, 21, 4]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    canvas.extend([240, 240, 240, 255]);
    std::fs::write(root.join("Textures/Ships/parus_common.tga.tx"), &canvas)?;
    std::fs::write(root.join("Textures/sail_rope.tga.tx"), &canvas)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object ship, cloth, lines, missing, weather;
        float maximum, speed, fallback;
        void Main() {
            CreateEntity(&weather,"Weather");
            weather.wind.angle=1.0;
            weather.wind.speed=10.0;
            CreateEntity(&ship,"MODELR");
            CreateEntity(&missing,"MODELR");
            CreateEntity(&cloth,"Sail");
            CreateEntity(&lines,"Rope");
            cloth.MinSpeed=0.05;
            SendMessage(ship,"ls",20500,"ship");
            SendMessage(cloth,"liil",40000,ship,ship,1);
            SendMessage(lines,"lii",40100,ship,ship);
            LayerAddObject(0,cloth,0);
            LayerAddObject(0,lines,1);
            LayerAddObject(1,ship,0);
            LayerAddObject(1,cloth,1);
            LayerAddObject(1,lines,2);
            SetEventHandler("request","Request",0);
            SetEventHandler("remove","Remove",0);
            SetEventHandler("cut","Cut",0);
            SetEventHandler("unrig","Unrig",0);
            SetEventHandler("maximum","MaxSpeed",0);
            SetEventHandler("fallback","FallbackSpeed",0);
        }
        void Request() {
            float value=GetEventData();
            SendMessage(cloth,"lief",40002,ship,&speed,value);
            SendMessage(cloth,"lie",40024,ship,&maximum);
            SendMessage(cloth,"lief",40002,missing,&fallback,1.0);
        }
        void Remove(){ SendMessage(cloth,"li",40030,ship); }
        void Cut(){ SendMessage(lines,"lil",40101,ship,5); }
        void Unrig(){ SendMessage(lines,"li",40102,ship); }
        float MaxSpeed(){ return maximum; }
        float FallbackSpeed(){ return fallback; }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let step = |engine: &mut Engine, delta| -> Result<(Arc<NativeRigFrame>, Arc<NativeRigFrame>)> {
        engine.frame(delta)?;
        let draws = models.take_draws()?;
        let [body, cloth, ropes] = draws.as_slice() else {
            bail!("expected separate body, cloth and rope draws");
        };
        assert_eq!(body.entity, cloth.entity);
        assert_eq!(body.entity, ropes.entity);
        assert_eq!(
            [body.part, cloth.part, ropes.part],
            [DrawPart::Body, DrawPart::Sails, DrawPart::Ropes]
        );
        assert_eq!(ropes.asset.rigging_stats.ropes, 2);
        assert_eq!(ropes.asset.rigging_stats.unmatched_ropes, 1);
        assert_eq!(body.asset.sails, 0);
        assert_eq!(cloth.asset.sails, 2);
        assert_eq!(cloth.asset.meshes.len(), 2);
        assert!(cloth.asset.meshes.iter().all(|mesh| mesh.sail.is_some()));
        assert_eq!(
            cloth.asset.meshes[0]
                .sail
                .as_ref()
                .unwrap()
                .native_limit_point(),
            Some([2.0, -1.5, 0.4])
        );
        Ok((
            cloth.rig.clone().context("missing cloth frame")?,
            ropes.rig.clone().context("missing rope frame")?,
        ))
    };
    let (full, full_ropes) = step(&mut engine, 16)?;
    assert!(full.sails.values().all(|&value| value == 1.0));
    assert_eq!(
        full.cloth.values().map(Vec::len).collect::<Vec<_>>(),
        [221, 153]
    );
    let (next, _) = step(&mut engine, 16)?;
    assert_ne!(next.cloth, full.cloth);

    let request = |engine: &mut Engine, value| {
        engine.emit_event(
            "request",
            &mut Message::new("f", vec![Field::Float(value)])?,
        )
    };
    let event = |engine: &mut Engine, name| engine.emit_event(name, &mut Message::new("", vec![])?);
    request(&mut engine, 0.5)?;
    let (folding, _) = step(&mut engine, 50)?;
    assert_eq!(
        folding.sails.values().copied().collect::<Vec<_>>(),
        [0.5, 1.0]
    );
    let (partial, partial_ropes) = step(&mut engine, 100)?;
    assert_eq!(
        partial.sails.values().copied().collect::<Vec<_>>(),
        [0.0, 1.0]
    );
    assert_ne!(partial.cloth_indices[&0], full.cloth_indices[&0]);
    assert_eq!(partial.cloth_indices[&1], full.cloth_indices[&1]);
    assert_eq!(full_ropes.ropes[&5].ends[0], [-1.0, 0.0, 1.0]);
    assert_eq!(partial_ropes.ropes[&5].ends[1], [4.0, 6.0, 0.0]);
    assert_ne!(
        full_ropes.ropes[&5].ends[1],
        partial_ropes.ropes[&5].ends[1]
    );
    assert_eq!(
        full_ropes.ropes[&1006].ends,
        partial_ropes.ropes[&1006].ends
    );
    assert!(matches!(
        event(&mut engine, "maximum")?,
        Some(storm_script::Value::Float(1.0))
    ));
    assert!(matches!(
        event(&mut engine, "fallback")?,
        Some(storm_script::Value::Float(0.05))
    ));

    request(&mut engine, 0.0)?;
    let (furled, _) = step(&mut engine, 110)?;
    assert!(furled.sails.values().all(|&value| value == 0.0));
    request(&mut engine, 1.0)?;
    step(&mut engine, 110)?;
    let (reopened, _) = step(&mut engine, 16)?;
    assert!(reopened.sails.values().all(|&value| value == 1.0));

    event(&mut engine, "cut")?;
    let (_, ropes) = step(&mut engine, 16)?;
    assert_eq!(ropes.ropes.keys().copied().collect::<Vec<_>>(), [1006]);
    event(&mut engine, "remove")?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    assert_eq!(draws.len(), 2);
    let ropes = &draws[1].rig.as_ref().unwrap().ropes;
    assert_eq!(ropes.keys().copied().collect::<Vec<_>>(), [1006]);
    event(&mut engine, "unrig")?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    assert_eq!(draws.len(), 1);
    assert!(draws[0].rig.is_none());
    engine.shutdown()
}
const PROGRAM: &str = r#"
object a,b;int frames;
void Main(){
 CreateEntity(&a,"MODELR");CreateEntity(&b,"modelr");
 SendMessage(a,"ls",20500,"ROOT");SendMessage(b,"ls",20500,"root");
 SendMessage(a,"lffffffffffff",20506,1.0,2.0,3.0,1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0);
 LayerAddObject(1,a,0);LayerAddObject(1,b,1);SetEventHandler("frame","Tick",0);
}
void Tick(){frames++;
 if(frames==2){SendMessage(a,"ls",20509,"alternate\");SendMessage(b,"ls",20500,"root");}
 if(frames==3)DeleteClass(a);
 if(frames==4)LayerFreeze(1,1);
}
"#;

#[test]
fn configured_ship_and_town_flags_use_script_atlas_replies() -> Result<()> {
    let files = fixture()?;
    let root = files.0.join("RESOURCE");
    let body = std::fs::read(root.join("MODELS/root_yard.gm"))?;
    std::fs::write(
        root.join("MODELS/flagship.gm"),
        with_labels(
            &body,
            &[
                ("flag1", "f1", [0.0, 5.0, 0.0]),
                ("flag1", "f2", [2.0, 5.0, 0.0]),
                ("flag1", "f3", [2.0, 4.0, 0.0]),
                ("flag1", "f4", [0.0, 4.0, 0.0]),
                ("sflag2", "f1", [0.0, 6.0, 0.0]),
                ("sflag2", "f2", [2.0, 5.5, 0.0]),
                ("sflag2", "f3", [0.0, 5.0, 0.0]),
            ],
        ),
    )?;
    std::fs::create_dir(root.join("INI"))?;
    std::fs::write(
        root.join("INI/rigging.ini"),
        "[FLAGS]\nTextureName=atlas.tga\nTextureCountColumn=4\nTextureCountRow=8\n",
    )?;
    let mut atlas = [0u32, 4, 8, 1, 21, 128]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect::<Vec<_>>();
    atlas.extend([255; 128]);
    std::fs::write(root.join("Textures/atlas.tga.tx"), atlas)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object ship, town, flag, weather;
        int cell[2], townColumn, shipCalls, townCalls;
        void Main() {
            CreateEntity(&weather,"Weather");
            weather.wind.angle=1.0;
            weather.wind.speed=9.0;
            CreateEntity(&ship,"MODELR");
            CreateEntity(&town,"MODELR");
            CreateEntity(&flag,"Flag");
            ship.index=19;
            SendMessage(ship,"ls",20500,"flagship");
            SendMessage(town,"ls",20500,"flagship");
            SetEventHandler("GetRiggingData","SelectFlag",0);
            SetEventHandler("remove_flags","RemoveFlags",0);
            SetEventHandler("calls","Calls",0);
            SendMessage(flag,"lili",40200,ship,2,ship);
            SendMessage(flag,"lil",40202,town,3);
            LayerAddObject(0,flag,0);
            LayerAddObject(1,ship,0);
            LayerAddObject(1,town,1);
            LayerAddObject(1,flag,2);
        }
        ref SelectFlag() {
            string request=GetEventData();
            int triangle=GetEventData(), nation=GetEventData(), special=GetEventData();
            if(request=="GetShipFlagTexNum") {
                aref character=GetEventData();
                shipCalls=shipCalls+1;
                cell[0]=nation;
                cell[1]=makeint(character.index)-17;
                if(special==1 && triangle==1){cell[1]=-1;}
                return &cell;
            }
            townCalls=townCalls+1;
            townColumn=nation;
            return &townColumn;
        }
        int Calls(){ return shipCalls*10+townCalls; }
        void RemoveFlags(){ SendMessage(flag,"li",40201,ship); }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    let flags = draws
        .iter()
        .filter(|draw| draw.part == DrawPart::Flags)
        .collect::<Vec<_>>();
    let cell = |column, row| storm_sim::FlagTexture::Cell(storm_sim::FlagCell { column, row });
    assert_eq!(flags.len(), 2);
    assert_eq!(flags[0].asset.rigging_stats.flags, 2);
    let ship = flags[0].rig.as_ref().unwrap();
    assert_eq!(ship.flags[&0], cell(2, 2));
    assert_eq!(ship.flags[&1], storm_sim::FlagTexture::Hidden);
    assert_eq!(ship.flag_wind.unwrap().speed, 9.0);
    assert!(
        flags[1]
            .rig
            .as_ref()
            .unwrap()
            .flags
            .values()
            .all(|&t| t == cell(3, 0))
    );
    assert!(matches!(
        engine.emit_event("calls", &mut Message::new("", vec![])?)?,
        Some(storm_script::Value::Int(22))
    ));
    engine.emit_event("remove_flags", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    assert_eq!(draws.len(), 3);
    assert!(matches!(
        engine.emit_event("calls", &mut Message::new("", vec![])?)?,
        Some(storm_script::Value::Int(22))
    ));
    engine.shutdown()
}

#[test]
fn configured_shroud_variants_follow_models_and_retire_by_mast_and_group() -> Result<()> {
    use storm_render::model::RigMesh;
    use storm_sim::shroud::Kind;

    let files = fixture()?;
    let root = files.0.join("RESOURCE");
    let body = std::fs::read(root.join("MODELS/root_yard.gm"))?;
    std::fs::write(
        root.join("MODELS/rigged.gm"),
        with_labels(
            &body,
            &[
                ("geometry", "mast1", [0.0, 4.0, 0.0]),
                ("geometry", "mast2", [1.0, 8.0, 0.0]),
                ("shrouds", "vant1l", [-2.0, 1.0, 1.0]),
                ("shrouds", "vant1r", [-2.0, 1.0, -1.0]),
                ("shrouds", "vant2l", [2.0, 1.0, 1.0]),
                ("shrouds", "vant2r", [2.0, 1.0, -1.0]),
                ("shrouds", "vanx10l", [-1.0, 1.0, 1.0]),
                ("shrouds", "vanx10r", [-1.0, 1.0, -1.0]),
                ("shrouds", "vanz3l", [1.0, 1.0, 1.0]),
                ("shrouds", "vanz3r", [1.0, 1.0, -1.0]),
                ("shrouds", "vanz4l", [1.0, 1.0, 1.0]),
            ],
        ),
    )?;
    std::fs::write(
        root.join("MODELS/rigged_mast1.gm"),
        with_labels(
            &body,
            &[
                ("shrouds", "vant1u", [0.0, 0.5, 0.0]),
                ("shrouds", "vanx10u", [0.0, 0.0, 0.0]),
            ],
        ),
    )?;
    std::fs::write(
        root.join("MODELS/rigged_mast2.gm"),
        with_labels(
            &body,
            &[
                ("shrouds", "vant2u", [0.0, 0.5, 0.0]),
                ("shrouds", "vanz3u", [0.0, 0.0, 0.0]),
            ],
        ),
    )?;
    std::fs::create_dir(root.join("INI"))?;
    std::fs::write(
        root.join("INI/rigging.ini"),
        "[VANTS]\nTextureName=vant.tga\nfRopeQuant=5\n\
         [VANTS_L]\nTextureName=vanx.tga\nfRopeQuant=3\n\
         [VANTS_Z]\nTextureName=vanz.tga\nfRopeQuant=2\n",
    )?;
    for (name, color) in [
        ("vant", [0, 0, 255, 255]),
        ("vanx", [0, 255, 0, 255]),
        ("vanz", [255, 0, 0, 255]),
    ] {
        let mut tx = [0u32, 1, 1, 1, 21, 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        tx.extend(color);
        std::fs::write(root.join("Textures").join(format!("{name}.tga.tx")), tx)?;
    }
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object ship, standard, narrow, light;
        void Main() {
            CreateEntity(&ship,"MODELR");
            CreateEntity(&standard,"Vant");
            CreateEntity(&narrow,"VantL");
            CreateEntity(&light,"VantZ");
            SendMessage(ship,"ls",20500,"rigged");
            SendMessage(standard,"lii",40300,ship,ship);
            SendMessage(narrow,"lii",40300,ship,ship);
            SendMessage(light,"lii",40300,ship,ship);
            LayerAddObject(0,standard,1);
            LayerAddObject(0,narrow,1);
            LayerAddObject(0,light,1);
            LayerAddObject(1,ship,1);
            LayerAddObject(1,standard,2);
            LayerAddObject(1,narrow,2);
            LayerAddObject(1,light,2);
            SetEventHandler("move_model","Move",0);
            SetEventHandler("detach_mast","Detach",0);
            SetEventHandler("delete_group","DelGroup",0);
            SetEventHandler("reload_model","Reload",0);
        }
        void Move(){ SendMessage(ship,"lffffffffffff",20506,2.0,3.0,4.0,1.0,0.0,0.0,0.0,1.0,0.0,0.0,0.0,1.0); }
        void Detach(){ SendMessage(standard,"lis",40302,ship,"MAST1"); }
        void DelGroup(){ SendMessage(narrow,"li",40301,ship); }
        void Reload(){ SendMessage(ship,"ls",20500,"rigged"); }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    let [body, standard, narrow, light] = draws.as_slice() else {
        bail!("expected hull and three independent shroud classes");
    };
    for (draw, kind, vertex_count, color) in [
        (standard, Kind::Vant, 73, [255, 0, 0, 255]),
        (narrow, Kind::VantL, 49, [0, 255, 0, 255]),
        (light, Kind::VantZ, 37, [0, 0, 255, 255]),
    ] {
        assert_eq!(draw.entity, body.entity);
        assert_eq!(draw.part, DrawPart::Shrouds(kind));
        assert_eq!(draw.asset.textures[1].mips[0].rgba, color);
        assert!(
            draw.asset
                .meshes
                .iter()
                .all(|mesh| mesh.vertices.len() == vertex_count)
        );
    }
    let Some(RigMesh::NativeShroud(shroud)) = &narrow.asset.meshes[0].rigging else {
        bail!("expected native shroud mesh");
    };
    assert_eq!(shroud.number, 10);
    assert_eq!(shroud.mast_node, "mast1");
    assert_eq!(
        standard.asset.meshes[1].vertices[0].position,
        [1.0, 8.5, 0.0]
    );
    assert_eq!(light.asset.rigging_stats.incomplete_shrouds, 1);

    let event = |engine: &mut Engine, name| engine.emit_event(name, &mut Message::new("", vec![])?);
    event(&mut engine, "move_model")?;
    event(&mut engine, "detach_mast")?;
    event(&mut engine, "delete_group")?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    let [body, standard, light] = draws.as_slice() else {
        bail!("expected hull and two remaining shroud groups");
    };
    assert_eq!(
        standard
            .rig
            .as_ref()
            .unwrap()
            .removed_shrouds
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [0]
    );
    assert_eq!(&body.matrix[12..15], &[2.0, 3.0, 4.0]);
    assert_eq!(body.matrix, standard.matrix);
    assert_eq!(body.matrix, light.matrix);
    event(&mut engine, "reload_model")?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    assert_eq!(draws.len(), 1);
    assert_eq!(draws[0].revision, 2);
    engine.shutdown()
}

#[test]
fn configured_renderer_shares_texture_paths_and_keeps_reference_counted_slots() -> Result<()> {
    let files = fixture()?;
    for name in ["ui", "ui/alternate", "ui/top", "ui/corrupt"] {
        let root = files.0.join("RESOURCE/Textures").join(name);
        std::fs::create_dir_all(&root)?;
        let mut bytes = [0u32, 1, 1, 1, 21, 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        bytes.extend([255u8, 0, 0, 255]);
        std::fs::write(
            root.join("Panel.tga.tx"),
            if name == "ui/corrupt" {
                &bytes[..1]
            } else {
                &bytes
            },
        )?;
    }
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"#libriary "DX9RENDER_SCRIPT_LIBRIARY"
        native int SetTexturePath(int level, string folder);
        native int GetTexture(string name);
        native void ReleaseTexture(int id);
        object a,b;
        void Main() {
            Trace("bad-level="+SetTexturePath(4,"ignored"));
            SetTexturePath(0,"alternate\");
            SetTexturePath(3,"missing\");
            int first=GetTexture("UI\PANEL.TGA");
            int again=GetTexture("ui\panel.tga");
            Trace("same="+first+":"+again);
            ReleaseTexture(first);
            SetTexturePath(3,"top\");
            int top=GetTexture("ui\panel.tga");
            Trace("top="+top);
            ReleaseTexture(top);
            SetTexturePath(3,"corrupt\");
            int fallback=GetTexture("ui\panel.tga");
            Trace("fallback="+fallback);
            ReleaseTexture(fallback);
            int explicit=GetTexture("ui\panel.tga.tx");
            Trace("suffix="+explicit);
            ReleaseTexture(explicit);
            ReleaseTexture(again);
            int missing=GetTexture("ui\not-present.tga");
            Trace("missing="+missing);
            ReleaseTexture(missing);
            SetTexturePath(3,"");
            CreateEntity(&a,"MODELR");
            SendMessage(a,"ls",20500,"root");
            SetTexturePath(0,"");
            CreateEntity(&b,"MODELR");
            SendMessage(b,"ls",20500,"root");
            int reused=GetTexture("ui\panel.tga");
            Trace("reused="+reused);
            ReleaseTexture(reused);
        }"#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let trace = Rc::new(RefCell::new(Vec::new()));
    let output = trace.clone();
    host.set_trace_sink(move |text| {
        output.borrow_mut().push(text.to_owned());
        Ok(())
    });
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.frame(0)?;
    assert_eq!(
        *trace.borrow(),
        [
            "bad-level=0",
            "same=0:0",
            "top=1",
            "fallback=0",
            "suffix=1",
            "missing=-1",
            "reused=0"
        ],
    );
    let ids = models.live_ids()?;
    assert_eq!(ids.len(), 2);
    for (id, color) in ids.into_iter().zip([[0, 255, 0, 255], [255, 0, 0, 255]]) {
        let draw = models.loaded(id)?.context("missing fixture draw")?;
        assert!(draw.asset.textures.len() > 1);
        assert!(
            draw.asset
                .textures
                .iter()
                .skip(1)
                .all(|t| t.mips[0].rgba == color)
        );
    }
    assert!(
        engine
            .host
            .call("releasetexture", &[storm_script::Value::Int(0)])
            .is_err()
    );
    assert!(
        engine
            .host
            .call(
                "gettexture",
                &[storm_script::Value::String("../escape".into())]
            )
            .is_err()
    );
    engine.shutdown()?;
    Ok(())
}

#[test]
fn original_model_messages_load_static_hierarchies_into_the_shared_script_runtime() -> Result<()> {
    let files = fixture()?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game)?;
    let mut engine = Engine::from_runtime(Runtime::compile(PROGRAM)?, host);
    engine.register_service(models.clone())?;
    engine.frame(16)?;
    let ids = models.live_ids()?;
    assert_eq!(ids.len(), 2);
    let first = models.take_draws()?;
    assert_eq!(first.len(), 2);
    assert_eq!(first[0].entity, ids[0]);
    assert_eq!(first[1].entity, ids[1]);
    let mut matrix = IDENTITY;
    matrix[12..15].copy_from_slice(&[1.0, 2.0, 3.0]);
    assert_eq!(first[0].matrix.map(f32::to_bits), matrix.map(f32::to_bits));
    for draw in &first {
        assert_eq!(draw.revision, 1);
        assert_eq!(draw.asset.geometry_files, 2);
        assert_eq!(draw.asset.sails, 0);
        assert!(draw.asset.textures.len() > 1);
        assert!(
            draw.asset
                .meshes
                .iter()
                .all(|m| m.sail.is_none() && m.rigging.is_none() && m.dynamic.is_none())
        );
        assert!(
            draw.asset
                .textures
                .iter()
                .skip(1)
                .all(|t| t.mips[0].rgba == [255, 0, 0, 255])
        );
    }
    engine.frame(16)?;
    let second = models.take_draws()?;
    assert_eq!(second[0].revision, 1);
    assert_eq!(second[1].revision, 2);
    assert!(Rc::ptr_eq(&first[0].asset, &second[0].asset));
    assert!(!Rc::ptr_eq(&first[1].asset, &second[1].asset));
    assert!(
        second[1]
            .asset
            .textures
            .iter()
            .skip(1)
            .all(|t| t.mips[0].rgba == [0, 255, 0, 255])
    );
    assert!(
        first[1]
            .asset
            .textures
            .iter()
            .skip(1)
            .all(|t| t.mips[0].rgba == [255, 0, 0, 255])
    );
    engine.frame(16)?;
    let third = models.take_draws()?;
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].entity, ids[1]);
    assert!(models.loaded(ids[0])?.is_none());
    assert_eq!(models.live_ids()?, [ids[1]]);
    engine.frame(0)?;
    assert!(models.take_draws()?.is_empty());
    assert!(models.loaded(ids[1])?.is_some());
    engine.shutdown()?;
    assert!(models.live_ids()?.is_empty());
    // The old immutable snapshot remains valid for an already submitted frame.
    assert_eq!(first[0].asset.geometry_files, 2);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn location_techniques_change_the_pixels_of_an_existing_model() -> Result<()> {
    let files = fixture()?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"#libriary "scriptLocationLibrary"
        native void ExecuteTechnique(string name);
        object model;
        #event_handler("residence","Residence");
        void Main() {
            ExecuteTechnique("amb_jail");
            CreateEntity(&model,"MODELR");
            SendMessage(&model,"ls",20500,"root");
            LayerAddObject(1,&model,0);
        }
        void Residence() { ExecuteTechnique("amb_residence"); }"#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    let instance = storm_render::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(storm_render::Gpu::request(&instance, None))?;
    let mut scenes = ModelScenes::default();
    engine.frame(0)?;
    let jail = models.take_draws()?;
    assert_eq!(jail[0].ambient_light, Some([0x20, 0x20, 0x1c]));
    let live = models.live_ids()?;
    scenes.prepare(&gpu, &jail, &live)?;
    let dark = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    engine.emit_event("residence", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    let residence = models.take_draws()?;
    assert_eq!(residence[0].ambient_light, Some([0x85, 0x85, 0x80]));
    assert!(Rc::ptr_eq(&jail[0].asset, &residence[0].asset));
    scenes.prepare(&gpu, &residence, &live)?;
    let light = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    let red = |frame: &storm_render::Frame| -> u32 {
        frame
            .rgba
            .chunks_exact(4)
            .map(|pixel| u32::from(pixel[0]))
            .sum()
    };
    assert!(red(&dark) > 0 && red(&light) > red(&dark));
    assert_eq!(scenes.cached(), 1);
    scenes.prepare(&gpu, &jail, &live)?;
    assert_eq!(dark.rgba, scenes.offscreen(&gpu, 320, 240, 0.0)?.rgba);
    engine.shutdown()?;
    Ok(())
}

#[test]
fn location_grass_reads_blades_obeys_quality_and_retires_its_draw() -> Result<()> {
    let files = fixture()?;
    let resource = files.0.join("RESOURCE");
    let atlas = resource.join("Textures/Grass");
    std::fs::create_dir_all(&atlas)?;
    let mut tex = [0u32, 1, 1, 1, 21, 4].map(u32::to_le_bytes).concat();
    tex.extend([0, 255, 0, 255]);
    std::fs::write(atlas.join("grass.tga.tx"), tex)?;
    let mut patch = b"Grss1.00".to_vec();
    for value in [1u32, 1, 0, 0, 2, 0, 2, 1, 1, 1, 0, 0] {
        patch.extend(value.to_le_bytes());
    }
    patch.extend([8, 16, 0xf8, 0x42, 0, 0, 0, 0]);
    patch.extend([24, 16, 0x8f, 0xc2, 0, 0, 0, 0]);
    std::fs::write(resource.join("MODELS/patch.grs"), &patch)?;
    let decoded = storm_formats::grass::GrassPatch::read(&patch)?;
    assert_eq!(decoded.blades[0].position, [0.25, 0.0, 0.5]);
    assert!(storm_formats::grass::GrassPatch::read(&patch[..patch.len() - 1]).is_err());
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc;
        int quality;
        #event_handler("GOpt_GetGrassQuality", "GrassQuality");
        #event_handler("EWhr_GetWindAngle", "Angle");
        #event_handler("EWhr_GetWindSpeed", "Speed");
        #event_handler("lower", "Lower");
        #event_handler("hide", "Hide");
        #event_handler("clear", "Clear");
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"lss",30123,"patch","");
            SendMessage(loc,"lsffffff",30155,"SetGrassParams",1.0,1.0,0.5,10.0,50.0,0.0);
        }
        int GrassQuality() { return quality; }
        float Angle() { return 1.0; }
        float Speed() { return 8.0; }
        void Lower() { quality = 2; }
        void Hide() { quality = 3; }
        void Clear() { SendMessage(loc,"lss",30123,"",""); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    let [grass] = &draws[..] else {
        anyhow::bail!("missing grass draw")
    };
    assert_eq!(grass.part, DrawPart::Grass(0));
    let full = grass.instances.as_ref().context("grass placement")?;
    assert_eq!(full.len(), 2);
    assert_eq!(full[0].uv, [0.245, -0.245, 0.0, 0.25]);
    assert_eq!(&full[0].matrix[12..15], &[0.25, 0.0, 0.5]);

    engine.emit_event("lower", &mut Message::new("", vec![])?)?;
    engine.frame(200)?;
    let lower = models.take_draws()?;
    let reduced = lower[0]
        .instances
        .as_ref()
        .context("lower-density grass draw")?;
    assert_eq!(reduced.len(), 1);
    assert_ne!(reduced[0].matrix[4..7], full[0].matrix[4..7]);
    engine.emit_event("hide", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert!(models.take_draws()?.is_empty());
    engine.emit_event("clear", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert!(engine.host.entities.first_id("Grass").is_none());
    assert!(models.live_ids()?.is_empty());
    Ok(())
}

fn layered_location_fixture() -> Result<Files> {
    let files = fixture()?;
    let resource = files.0.join("RESOURCE");
    let folder = resource.join("MODELS/Locations/Port");
    std::fs::create_dir_all(&folder)?;
    let source = std::fs::read(resource.join("MODELS/root_yard.gm"))?;
    let mut header = source[..72].to_vec();
    let names_end = 72 + word(&header, 2);
    let textures = names_end + word(&header, 3) * 4;
    assert_eq!(
        (word(&header, 4), word(&header, 5), word(&header, 10)),
        (1, 1, 1)
    );
    let materials = textures + 4;
    let objects = materials + 56;
    let buffers = objects
        + 80 * word(&header, 6)
        + 108 * word(&header, 7)
        + 104 * word(&header, 8)
        + 6 * word(&header, 9);
    let vertex_data = buffers + 8;
    assert_eq!(word(&source[buffers..], 0), 0);
    let vertex_count = word(&source[buffers..], 1) / 36;

    let shadow_name = b"Shadow.tga\0";
    let name_offset = word(&header, 2);
    set(&mut header, 2, name_offset + shadow_name.len());
    set(&mut header, 4, 2);
    let mut material = source[materials..objects].to_vec();
    set(&mut material, 7, 2);
    set(&mut material, 11, 1);
    let mut gm = header;
    gm.extend_from_slice(&source[72..names_end]);
    gm.extend_from_slice(shadow_name);
    gm.extend_from_slice(&source[names_end..materials]);
    gm.extend_from_slice(&(name_offset as u32).to_le_bytes());
    gm.extend_from_slice(&material);
    gm.extend_from_slice(&source[objects..buffers]);
    gm.extend_from_slice(&1u32.to_le_bytes());
    gm.extend_from_slice(&((vertex_count * 44) as u32).to_le_bytes());
    let vertex_end = vertex_data + vertex_count * 36;
    for vertex in source[vertex_data..vertex_end].chunks_exact(36) {
        gm.extend_from_slice(vertex);
        gm.extend_from_slice(&0.75_f32.to_le_bytes());
        gm.extend_from_slice(&0.5_f32.to_le_bytes());
    }
    gm.extend_from_slice(&source[vertex_end..]);
    std::fs::write(folder.join("Town.gm"), gm)?;
    std::fs::write(
        folder.join("town_DAY14.COL"),
        [128, 128, 128, 255].repeat(vertex_count),
    )?;
    let shadow_dir = resource.join("Textures/LIGHTING/Day4/Locations/Port");
    std::fs::create_dir_all(&shadow_dir)?;
    let mut shadow = [0u32, 2, 1, 1, 21, 8].map(u32::to_le_bytes).concat();
    shadow.extend([255, 255, 255, 255, 64, 64, 64, 255]);
    std::fs::write(shadow_dir.join("SHADOW.tga.tx"), shadow)?;

    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc;
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"ls",30140,"locations\Port");
            SendMessage(loc,"ls",30142,"Day14");
            SendMessage(loc,"ls",30143,"day4");
            SendMessage(loc,"lssl",30100,"town","",20);
        }
    "#,
    )?;
    Ok(files)
}

fn load_layered_location(files: &Files) -> Result<(Vec<Draw>, Vec<EntityId>)> {
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    Ok((models.take_draws()?, models.live_ids()?))
}

#[test]
fn native_location_uses_authored_shadow_directory_uv_and_diffuse_colors() -> Result<()> {
    let fixture = layered_location_fixture()?;
    let (draws, _) = load_layered_location(&fixture)?;
    let [town] = &draws[..] else {
        anyhow::bail!("town model did not load")
    };
    let mesh = &town.asset.meshes[0];
    let detail = mesh
        .lighting
        .context("native material")?
        .detail
        .context("shadow texture")?;
    assert_eq!(
        town.asset.textures[detail].mips[0].rgba,
        [255, 255, 255, 255, 64, 64, 64, 255]
    );
    assert!(mesh.vertices.iter().all(|v| {
        v.uv1 == [0.75, 0.5] && v.color == [128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0]
    }));
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn native_location_blends_second_uv_shadow_with_col_on_the_gpu() -> Result<()> {
    let files = layered_location_fixture()?;
    let (draws, live) = load_layered_location(&files)?;
    let instance = storm_render::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(storm_render::Gpu::request(&instance, None))?;
    let mut scenes = ModelScenes::default();
    scenes.prepare(&gpu, &draws, &live)?;
    let picture = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    let correct = picture
        .rgba
        .chunks_exact(4)
        .filter(|pixel| (127..=130).contains(&pixel[0]) && pixel[1..] == [0, 0, 255])
        .count();
    assert!(
        correct > 100,
        "expected encoded half-red from two MODULATE2X stages, counted {correct} pixels"
    );
    Ok(())
}

#[test]
fn scripted_location_lights_fade_near_camera_and_clear_from_live_models() -> Result<()> {
    let files = fixture()?;
    let ini = files.0.join("RESOURCE/INI");
    std::fs::create_dir_all(&ini)?;
    std::fs::write(
        ini.join("lights.ini"),
        "[Candle]\nr = 1.0\ng = 0.0\nb = 0.0\nrange = 4.0\natt0 = 1.0\natt2 = 0.0\n",
    )?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc;
        #event_handler("clear", "ClearLights");
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"lssll",30100,"root_yard","DLightModel",10,1);
            SendMessage(loc,"lssl",30100,"root_yard","",11);
            for (int i=1; i<=8; i++) {
                SendMessage(loc,"lsfff",30128,"candle",0.0,0.0,MakeFloat(i));
            }
            SendMessage(loc,"lsfff",30128,"unknown",0.0,0.0,0.0);
        }
        void ClearLights() { SendMessage(loc,"ls",30155,"DelAllLights"); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    let [dynamic, static_model] = &draws[..] else {
        anyhow::bail!("expected one model of each lighting mode")
    };
    assert!(static_model.point_lights.is_none());
    let lights = dynamic.point_lights.as_deref().context("point lights")?;
    assert_eq!(lights.len(), 8);
    assert_eq!(lights[0].position, [0.0, 0.0, 1.0]);
    assert_eq!(lights[0].range, 4.0);
    assert_eq!(lights[0].attenuation, [1.0, 0.0, 0.0]);
    assert!(
        lights[..7]
            .iter()
            .all(|light| light.rgb == [4.0 / 255.0, 0.0, 0.0])
    );
    assert_eq!(lights[7].rgb, [0.0; 3]);

    engine.frame(16)?;
    let draws = models.take_draws()?;
    assert_eq!(
        draws[0].point_lights.as_deref().unwrap()[0].rgb[0],
        8.0 / 255.0
    );
    engine.emit_event("clear", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    let draws = models.take_draws()?;
    assert!(draws[0].point_lights.as_deref().unwrap().is_empty());
    Ok(())
}

#[test]
fn location_animate_models_preserve_local_rotation_and_reset_both_uv_stages() -> Result<()> {
    let files = fixture()?;
    let mut empty = [0; 72];
    empty[..4].copy_from_slice(b"50.1");
    let locators = with_labels(&empty, &[("mill", "fan", [1.0, 2.0, 3.0])]);
    std::fs::write(files.0.join("RESOURCE/MODELS/locators.gm"), locators)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc;
        #event_handler("reset", "Reset");
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"lssl",30100,"locators","",10);
            SendMessage(loc,"lssl",30100,"root_yard","",11);
            SendMessage(loc,"lss",30110,"mill","fan");
            SendMessage(loc,"lfff",30115,0.0,0.0,0.2);
            SendMessage(loc,"lfff",30111,0.0,0.0,0.4);
            SendMessage(loc,"lssl",30100,"root_yard","LocationWaterFall",12);
            SendMessage(loc,"lffff",30112,1.5,-0.5,0.5,-1.5);
            SendMessage(loc,"ll",30151,1);
        }
        void Reset() { SendMessage(loc,"lffff",30112,0.0,0.0,0.0,0.0); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let first = models.take_draws()?;
    let [fan, fountain] = &first[..] else {
        anyhow::bail!("missing location models")
    };
    assert_eq!(fountain.part, DrawPart::LocationWaterfall);
    assert_eq!(fountain.uv_offset, [0.0; 4]);
    assert_eq!(&fan.matrix[12..15], &[1.0, 2.0, 3.0]);
    assert!((fan.matrix[1] - 0.2_f32.sin()).abs() < 1e-6);

    engine.frame(750)?;
    let second = models.take_draws()?;
    assert_eq!(second[1].uv_offset, [0.75, -0.25, 0.25, -0.75]);
    assert_eq!(&second[0].matrix[12..15], &[1.0, 2.0, 3.0]);
    assert!((second[0].matrix[1] - 0.4_f32.sin()).abs() < 1e-6);
    engine.frame(500)?;
    assert_eq!(models.take_draws()?[1].uv_offset, [0.5, -0.5, 0.5, -0.5]);
    engine.emit_event("reset", &mut Message::new("", vec![])?)?;
    engine.frame(16)?;
    assert_eq!(models.take_draws()?[1].uv_offset, [0.0; 4]);
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn location_waterfall_scrolls_detail_opacity_without_modulating_base_rgb() -> Result<()> {
    let files = layered_location_fixture()?;
    let path = files
        .0
        .join("RESOURCE/Textures/LIGHTING/Day4/Locations/Port/SHADOW.tga.tx");
    let mut shadow = std::fs::read(&path)?;
    shadow[28..32].copy_from_slice(&[0, 0, 0, 32]);
    std::fs::write(path, shadow)?;
    let source = files.0.join("main.c");
    let script = std::fs::read_to_string(&source)?
        .replace("\"town\",\"\",20", "\"town\",\"LocationWaterFall\",20");
    std::fs::write(source, script)?;
    let (mut draws, live) = load_layered_location(&files)?;
    assert_eq!(draws[0].part, DrawPart::LocationWaterfall);
    let instance = storm_render::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(storm_render::Gpu::request(&instance, None))?;
    let mut scenes = ModelScenes::default();
    scenes.prepare(&gpu, &draws, &live)?;
    let faint = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    draws[0].uv_offset = [0.0, 0.0, 0.5, 0.0];
    scenes.prepare(&gpu, &draws, &live)?;
    let bright = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    let reds = faint
        .rgba
        .chunks_exact(4)
        .zip(bright.rgba.chunks_exact(4))
        .filter(|(faint, bright)| {
            faint[0] > 50
                && faint[0] < 185
                && bright[0] >= 250
                && faint[1] == 0
                && bright[1] == 0
                && faint[2] == 0
                && bright[2] == 0
        })
        .count();
    assert!(
        reds > 100,
        "expected opaque red after shifting the detail alpha, counted {reds}"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn authored_location_windows_blend_low_alpha_over_opaque_models() -> Result<()> {
    let files = fixture()?;
    let geometry = storm_formats::geometry::Geometry::read(&std::fs::read(
        files.0.join("RESOURCE/MODELS/root_yard.gm"),
    )?)?;
    for name in geometry.textures {
        let name = name.replace('\\', "/");
        let name = if name.ends_with(".tx") {
            name
        } else {
            format!("{name}.tx")
        };
        let mut pixels: Vec<_> = [0u32, 1, 1, 1, 21, 4]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        // BGRA8 blue at 12.5%. The opaque material would discard it.
        pixels.extend([255, 0, 0, 32]);
        std::fs::write(
            files.0.join("RESOURCE/Textures/alternate").join(name),
            pixels,
        )?;
    }
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc;
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"ls",30141,"alternate");
            SendMessage(loc,"lssl",30100,"root_yard","locationwindows",10);
            SendMessage(loc,"ls",30141,"");
            SendMessage(loc,"lssl",30100,"root_yard","",20);
        }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let draws = models.draws()?;
    assert_eq!(draws.len(), 2);
    assert_eq!(draws[0].part, DrawPart::LocationWindows);
    assert_eq!(draws[1].part, DrawPart::LocationGeometry);

    let instance = storm_render::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(storm_render::Gpu::request(&instance, None))?;
    let live = models.live_ids()?;
    let mut scenes = ModelScenes::default();
    scenes.prepare(&gpu, &draws, &live)?;
    let through_glass = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    scenes.prepare(&gpu, &draws[1..], &live)?;
    let bare_model = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    let blended_pixels = through_glass
        .rgba
        .chunks_exact(4)
        .zip(bare_model.rgba.chunks_exact(4))
        .filter(|(glass, bare)| {
            bare[2] == 0 && glass[2] > 10 && glass[0] > 10 && glass[0] < bare[0]
        })
        .count();
    assert!(
        blended_pixels > 100,
        "expected blue glass over the red model, counted {blended_pixels} pixels"
    );
    Ok(())
}

#[test]
#[ignore = "requires a native GPU or software Vulkan"]
fn script_model_reloads_change_real_gpu_pixels_and_owner_removal_releases_cached_scenes()
-> Result<()> {
    let files = fixture()?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, GameDirectory::open(&files.0)?)?;
    let mut engine = Engine::from_runtime(Runtime::compile(PROGRAM)?, host);
    engine.register_service(models.clone())?;
    let instance = storm_render::create_instance(wgpu::Backends::PRIMARY)?;
    let gpu = pollster::block_on(storm_render::Gpu::request(&instance, None))?;
    let mut scenes = ModelScenes::default();
    engine.frame(16)?;
    let draws = models.take_draws()?;
    let red = draws[1].clone();
    scenes.prepare(&gpu, std::slice::from_ref(&red), &models.live_ids()?)?;
    let before = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    assert!(
        before
            .rgba
            .chunks_exact(4)
            .filter(|p| p[0] > p[1] && p[0] > p[2])
            .count()
            > 20
    );
    let mut moved = red.clone();
    moved.matrix[12] += red.asset.radius;
    scenes.prepare(&gpu, &[moved], &models.live_ids()?)?;
    assert_ne!(before.rgba, scenes.offscreen(&gpu, 320, 240, 0.0)?.rgba);
    scenes.prepare(&gpu, std::slice::from_ref(&red), &models.live_ids()?)?;
    assert_eq!(before.rgba, scenes.offscreen(&gpu, 320, 240, 0.0)?.rgba);
    engine.frame(16)?;
    let green = models.take_draws()?[1].clone();
    scenes.prepare(&gpu, std::slice::from_ref(&green), &models.live_ids()?)?;
    let after = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    assert_ne!(before.rgba, after.rgba);
    assert_eq!(scenes.cached(), 1);
    assert!(
        after
            .rgba
            .chunks_exact(4)
            .filter(|p| p[1] > p[0] && p[1] > p[2])
            .count()
            > 20
    );
    let mut bad = green.clone();
    bad.matrix[0] = f32::NAN;
    assert!(scenes.prepare(&gpu, &[bad], &models.live_ids()?).is_err());
    assert_eq!(after.rgba, scenes.offscreen(&gpu, 320, 240, 0.0)?.rgba);
    scenes.prepare(&gpu, std::slice::from_ref(&red), &models.live_ids()?)?;
    assert_eq!(before.rgba, scenes.offscreen(&gpu, 320, 240, 0.0)?.rgba);
    engine.shutdown()?;
    // A new manager may reuse the same ID/revision. Cache identity must also
    // follow the actual asset, even if a caller retains the preceding snapshot.
    let mut next_host = NativeHost::new()?;
    let next_models = Models::register(&mut next_host, GameDirectory::open(&files.0)?)?;
    let next_program = PROGRAM.replace(
        "SendMessage(b,\"ls\",20500,\"root\");",
        "SendMessage(a,\"ls\",20509,\"alternate\\\");SendMessage(b,\"ls\",20500,\"root\");",
    );
    let mut next = Engine::from_runtime(Runtime::compile(&next_program)?, next_host);
    next.register_service(next_models.clone())?;
    next.frame(16)?;
    let fresh = next_models.take_draws()?[1].clone();
    assert_eq!(fresh.entity, red.entity);
    assert_eq!(fresh.revision, red.revision);
    assert!(!Rc::ptr_eq(&fresh.asset, &red.asset));
    scenes.prepare(&gpu, &[fresh], &next_models.live_ids()?)?;
    assert_eq!(after.rgba, scenes.offscreen(&gpu, 320, 240, 0.0)?.rgba);
    next.shutdown()?;
    scenes.prune(&next_models.live_ids()?);
    assert_eq!(scenes.cached(), 0);
    scenes.prepare(&gpu, &[], &[])?;
    let empty = scenes.offscreen(&gpu, 320, 240, 0.0)?;
    assert!(empty.rgba.chunks_exact(4).all(|p| p == [0, 0, 0, 255]));
    if let Some(folder) = std::env::var_os("STORM_MODEL_CAPTURE_DIR") {
        let folder = PathBuf::from(folder);
        std::fs::create_dir_all(&folder)?;
        before.save_png(&folder.join("runtime-model-before.png"))?;
        after.save_png(&folder.join("runtime-model-after.png"))?;
        empty.save_png(&folder.join("runtime-model-empty.png"))?;
    }
    Ok(())
}

#[test]
fn location_loads_models_locators_and_the_walk_patch_through_native_messages() -> Result<()> {
    let files = fixture()?;
    let folder = files.0.join("RESOURCE/MODELS/decks/cabin");
    std::fs::create_dir_all(&folder)?;
    std::fs::copy(
        files.0.join("RESOURCE/MODELS/root_yard.gm"),
        folder.join("body.gm"),
    )?;
    let mut empty = [0u8; 72];
    empty[..4].copy_from_slice(b"50.1");
    let labels = with_labels(&empty, &[("rld", "entry", [1.25, 4.0, -3.5])]);
    std::fs::write(folder.join("locators.gm"), labels)?;
    let mut header = [0u32; 19];
    header[0] = u32::from_le_bytes(*b"PTC ");
    header[2] = u32::from_le_bytes(*b"1.00");
    header[6..13].copy_from_slice(&[1, 3, 1, 1, 1, 1, 1]);
    header[16] = 1.0_f32.to_bits();
    header[18] = 1.0_f32.to_bits();
    let mut patch: Vec<_> = header.into_iter().flat_map(u32::to_le_bytes).collect();
    patch.extend(
        [0_u16, 1, 2, 0, u16::MAX, u16::MAX, u16::MAX, 0]
            .into_iter()
            .flat_map(u16::to_le_bytes),
    );
    for vertex in [
        [0.0_f32, 0.0, 0.0],
        [1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0],
    ] {
        patch.extend(vertex.into_iter().flat_map(f32::to_le_bytes));
    }
    patch.extend([0_u32, 1].into_iter().flat_map(u32::to_le_bytes));
    patch.extend([0, 0, 0xff]);
    std::fs::write(folder.join("walk.ptc"), &patch)?;
    std::fs::write(folder.join("truncated.ptc"), &patch[..patch.len() - 1])?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object loc, last;
        #event_handler("unload","Unload");
        void Main() {
            CreateEntity(&loc,"location");
            SendMessage(loc,"ls",30140,"decks\cabin");
            SendMessage(loc,"ls",30141,"alternate");
            Trace("locators="+sti(SendMessage(loc,"lssll",30100,"locators","",10,0)));
            Trace("model="+sti(SendMessage(loc,"lssl",30100,"body","",20)));
            Trace("owner="+sti(SendMessage(loc,"le",30101,&last))+":"+IsEntity(last));
            Trace("place="+sti(SendMessage(loc,"lss",30110,"RLD","ENTRY")));
            loc.locators_radius.rld = 2.0;
            loc.locators_radius.rld.entry = 0.75;
            aref radii;
            makearef(radii, loc.locators_radius);
            aref group = GetAttributeN(radii, 0);
            aref label = GetAttributeN(group, 0);
            SendMessage(loc,"lsf",30125,GetAttributeName(group),stf(""+group));
            SendMessage(loc,"lssf",30126,GetAttributeName(group),GetAttributeName(label),stf(""+label));
            Trace("patch="+sti(SendMessage(loc,"ls",30120,"walk")));
            float x, y, z;
            SendMessage(loc,"lseee",30155,"GetPatchMiddlePos",&x,&y,&z);
            int center = 0;
            if (x==1.0/3.0 && y==0.0 && z==1.0/3.0) center = 1;
            Trace("center="+center);
            Trace("badpatch="+sti(SendMessage(loc,"ls",30120,"truncated")));
            SendMessage(loc,"l",30130);
            int entry = 0;
            if (stf(loc.locators.rld.entry.x)==1.25 && stf(loc.locators.rld.entry.radius)==0.75 && stf(loc.locators.rld.entry.vz.z)==1.0) entry = 1;
            Trace("entry="+entry);
        }
        void Unload() { DeleteClass(&loc); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let trace = Rc::new(RefCell::new(Vec::<String>::new()));
    let log = trace.clone();
    host.set_trace_sink(move |message| {
        log.borrow_mut().push(message.to_owned());
        Ok(())
    });
    let mut engine =
        crate::Startup::load(&game)?.engine(&game, crate::ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    assert_eq!(
        *trace.borrow(),
        [
            "locators=1",
            "model=1",
            "owner=1:1",
            "place=1",
            "patch=1",
            "center=1",
            "badpatch=0",
            "entry=1"
        ]
    );
    assert_eq!(models.live_ids()?.len(), 2);
    let draws = models.draws()?;
    assert_eq!(draws.len(), 1);
    assert_eq!(&draws[0].matrix[12..15], &[1.25, 4.0, -3.5]);
    engine.emit_event("unload", &mut Message::new("", vec![])?)?;
    engine.frame(0)?;
    assert!(models.live_ids()?.is_empty());
    Ok(())
}

#[test]
fn static_model_loading_rejects_preview_texture_fallbacks_and_checked_message_failures_preserve_assets()
-> Result<()> {
    let files = fixture()?;
    let game = GameDirectory::open(&files.0)?;
    let path = game.resolve("RESOURCE/MODELS/root.gm")?;
    assert!(
        ModelAsset::load(
            &path,
            &storm_render::model::LoadOptions {
                game_dir: Some(files.0.clone()),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(ModelAsset::load_geometry(&path, &files.0, "missing/").is_err());
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game)?;
    let mut attributes = AttributeStore::default();
    let id = Host::create_entity(&mut host, "MODELR", &mut attributes, None)?;
    let send = |host: &mut NativeHost, code: i32, text: &str| {
        Host::send_message(
            host,
            id,
            &mut Message::new("ls", vec![Field::Long(code), Field::String(text.into())]).unwrap(),
            &mut AttributeStore::default(),
        )
    };
    assert_eq!(send(&mut host, LOAD_GEOMETRY, "root")?, 1);
    let old = models.loaded(id)?.unwrap();
    assert!(send(&mut host, LOAD_GEOMETRY, "../outside").is_err());
    assert!(send(&mut host, 20501, "animation").is_err());
    send(&mut host, SET_TEXTURE_PATH, "missing/")?;
    assert!(send(&mut host, LOAD_GEOMETRY, "root").is_err());
    let current = models.loaded(id)?.unwrap();
    assert_eq!(current.revision, 1);
    assert!(Rc::ptr_eq(&old.asset, &current.asset));
    Host::delete_entity(&mut host, id)?;
    host.entities.new_lifecycle()?;
    assert!(models.live_ids()?.is_empty());
    Ok(())
}

#[test]
fn native_stage_errors_reach_the_engine_owner_without_running_later_stages() -> Result<()> {
    struct Failing;
    impl Entity for Failing {
        fn process_stage_checked(&mut self, stage: Stage, _: u32) -> Result<()> {
            if stage == Stage::Execute {
                bail!("native stage error");
            }
            panic!("Realize must not follow failed Execute");
        }
    }
    let mut host = NativeHost::new()?;
    host.entities
        .register_class("failing_stage", || Ok(Box::new(Failing)))?;
    let source = "object a;void Main(){CreateEntity(&a,\"failing_stage\");LayerAddObject(0,a,0);LayerAddObject(1,a,0);}";
    let mut engine = Engine::from_runtime(Runtime::compile(source)?, host);
    assert!(format!("{:#}", engine.frame(16).unwrap_err()).contains("native stage error"));
    assert_eq!(engine.phase(), Phase::Faulted);
    assert!(engine.frame(16).is_err());
    engine.shutdown()?;
    assert!(engine.host.entities.all_ids().is_empty());
    Ok(())
}

#[test]
fn configured_back_scene_places_models_and_dispatches_the_selected_command() -> Result<()> {
    use crate::{ControlInput, ScriptEncoding, Startup};

    let files = fixture()?;
    let root = files.0.join("RESOURCE");
    let texture_prefix = root.join("Textures/MainMenu");
    let body = std::fs::read(root.join("MODELS/root_yard.gm"))?;
    for texture in storm_formats::geometry::Geometry::read(&body)?.textures {
        let name = if texture.ends_with(".tx") {
            texture
        } else {
            format!("{texture}.tx")
        };
        let name = name.replace('\\', "/");
        let destination = texture_prefix.join(&name);
        std::fs::create_dir_all(destination.parent().unwrap())?;
        std::fs::copy(root.join("Textures").join(&name), destination)?;
    }
    std::fs::write(
        root.join("MODELS/root_locators.gm"),
        with_labels(
            &body,
            &[
                ("locators", "CAMERA", [0.0, 1.0, -5.0]),
                ("locators", "first", [-1.0, 0.0, 0.0]),
                ("locators", "second", [1.0, 0.0, 0.0]),
                ("locators", "ship", [5.0, 0.0, -2.0]),
            ],
        ),
    )?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object scene, menu, ship;
        string command;
        int cameraCalls;
        #event_handler("CameraPosAng","Camera");
        #event_handler("backgroundcommand","Command");
        #event_handler("state","State");
        #event_handler("selected","Selected");
        #event_handler("erase","Erase");

        void Main() {
            CreateEntity(&scene,"InterfaceBackScene");
            LayerAddObject(0,&scene,-1);
            LayerAddObject(1,&scene,1000);
            SendMessage(&scene,"ls",0,"root");
            SendMessage(&scene,"ls",1,"camera");
            SendMessage(&scene,"lsa",2,"Ship",&ship);
            menu.first.locname = "first";
            menu.first.sel = "root_yard";
            menu.first.norm = "root_yard";
            menu.first.event = "New";
            menu.second.locname = "second";
            menu.second.sel = "root_yard";
            menu.second.norm = "root_yard";
            menu.second.event = "Exit";
            SendMessage(&scene,"lla",3,0,&menu);
            MapControl(CreateControl("IDown"),40);
            MapControl(CreateControl("IAction"),13);
        }
        void Camera() { cameraCalls++; }
        void Command() { command = GetEventData(); }
        string State() { return command + ":" + cameraCalls + ":" + sti(ship.Ship.Pos.x); }
        int Selected() { return sti(SendMessage(&scene,"l",5)); }
        void Erase() { DeleteClass(&scene); }
    "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::new()?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine = Startup::load(&game)?.engine(&game, ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let camera = engine.host.authored_camera().context("menu camera")?;
    assert_eq!(camera.native_pose(), Some(([0.0, 1.0, -5.1], [0.0; 3])));
    let draws = models.draws()?;
    assert_eq!(draws.len(), 3);
    assert_eq!(draws[1].part, DrawPart::MenuItem(0, true));
    assert_eq!(draws[2].part, DrawPart::MenuItem(1, false));
    assert_eq!(&draws[2].matrix[12..15], &[1.0, 0.0, 0.0]);

    engine.control_input(ControlInput::Button {
        code: 40,
        pressed: true,
    });
    engine.frame(1)?;
    engine.frame(1)?;
    assert_eq!(models.draws()?[2].part, DrawPart::MenuItem(1, true));
    let mut event = Message::new("", vec![])?;
    assert_eq!(
        engine.emit_event("selected", &mut event)?,
        Some(storm_script::Value::Int(1))
    );
    engine.control_input(ControlInput::Button {
        code: 13,
        pressed: true,
    });
    engine.frame(1)?;
    engine.frame(1)?;
    assert_eq!(
        engine.emit_event("state", &mut event)?,
        Some(storm_script::Value::String(":10:5".into())),
    );
    engine.frame(1)?;
    assert_eq!(
        engine.emit_event("state", &mut event)?,
        Some(storm_script::Value::String("Exit:12:5".into())),
    );
    engine.emit_event("erase", &mut event)?;
    engine.frame(1)?;
    assert!(engine.host.authored_camera().is_none());
    assert!(models.draws()?.is_empty());
    Ok(())
}

#[test]
fn configured_ship_mounts_after_nested_script_callbacks_and_executes_on_sea() -> Result<()> {
    use crate::{ScriptEncoding, Startup};
    use storm_core::LayerType;

    let files = fixture()?;
    let models_dir = files.0.join("RESOURCE/MODELS/Ships/TestBoat");
    std::fs::create_dir_all(&models_dir)?;
    std::fs::copy(
        files.0.join("RESOURCE/MODELS/root_yard.gm"),
        models_dir.join("TestBoat.gm"),
    )?;
    write_wave_frames(&files.0)?;
    std::fs::write(files.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        files.0.join("main.c"),
        r#"
        object water, ship, design;
        string callbacks;
        float requested;
        #event_handler("Ship_StartLoad","StartShip");
        #event_handler("SeaGetLayers","Layers");
        #event_handler("ShpCreate","CreatedShip");
        #event_handler("Ship_EndLoad","FinishShip");
        #event_handler("status","Status");
        #event_handler("position","Position");
        #event_handler("erase","Erase");

        void Main() {
            CreateEntity(&water,"Sea");
            LayerAddObject(1,&water,65530);
            water.Sea2.Amp1=1.0;
            water.Sea2.Amp2=0.0;
            water.MaxSeaHeight=1.0;
            design.Name="TestBoat";
            design.WaterLine=0.4;
            design.InertiaAccelerationZ=1.0;
            design.InertiaBrakingZ=0.2;
            ship.index=17;
            ship.Ship.Pos.x=5.0;
            ship.Ship.Pos.z=12.0;
            ship.Ship.Ang.y=0.0;
            ship.Ship.Immersion=0.1;
            ship.Ship.Speed.z=2.0;
            CreateEntity(&ship,"SHIP");
            SendMessage(&ship,"laa",50300,&ship,&design);
            SendMessage(&ship,"le",50325,&requested);
            SendMessage(&ship,"llffffff",50308,0,0.0,0.0,2.0,0.0,0.0,0.0);
        }
        void StartShip() { aref ch=GetEventData(); callbacks="start"+sti(ch.index); }
        void Layers() {
            aref e=GetEventData();
            callbacks=callbacks+":layers";
            SendMessage(e,"lll",51015,2,3);
        }
        void CreatedShip() { int i=GetEventData(); callbacks=callbacks+":create"+i; }
        void FinishShip() { callbacks=callbacks+":end"; }
        string Status() { return callbacks+":"+sti(requested); }
        float Position() { return stf(ship.Ship.Pos.z); }
        void Erase() { DeleteClass(&ship); }
        "#,
    )?;
    let game = GameDirectory::open(&files.0)?;
    let mut host = NativeHost::with_random_seed(7)?;
    let models = Models::register(&mut host, game.clone())?;
    let mut engine = Startup::load(&game)?.engine(&game, ScriptEncoding::Utf8, host)?;
    engine.register_service(models.clone())?;
    engine.frame(0)?;
    let ship = engine.host.entities.first_id("SHIP").unwrap();
    assert_eq!(engine.host.entities.layer_ids(LayerType::Execute), [ship]);
    let [model] = models.live_ids()?.try_into().unwrap();
    let mut event = Message::new("", vec![])?;
    assert_eq!(
        engine.emit_event("status", &mut event)?,
        Some(storm_script::Value::String(
            "start17:layers:create17:end:1".into()
        )),
    );
    let first = models.draws()?;
    assert_eq!(first.len(), 1);
    assert_eq!([first[0].matrix[12], first[0].matrix[14]], [5.0, 12.0]);
    assert!((first[0].matrix[13] - (160.0 / 255.0 - 0.5)).abs() < 1e-6);
    engine.frame(100)?;
    let Some(storm_script::Value::Float(z)) = engine.emit_event("position", &mut event)? else {
        panic!("missing world ship position");
    };
    assert!(z > 12.0);
    assert_eq!(models.draws()?[0].matrix[14], 12.0);
    engine.frame(100)?;
    assert!(models.draws()?[0].matrix[14] > 12.0);
    engine.emit_event("erase", &mut event)?;
    engine.frame(0)?;
    assert!(!engine.host.entities.is_valid(model));
    assert!(models.live_ids()?.is_empty() && models.draws()?.is_empty());
    Ok(())
}

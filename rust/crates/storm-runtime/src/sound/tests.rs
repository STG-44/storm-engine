use super::*;
use crate::{ScriptEncoding, Startup};
use std::{
    num::{NonZeroU16, NonZeroU32},
    path::PathBuf,
    time::{Duration, Instant},
};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_tone(path: &std::path::Path, channels: u16) -> Result<()> {
    let block_align = channels * 2;
    let data_size = 4800u32 * u32::from(block_align);
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + data_size).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes()); // PCM
    wav.extend(channels.to_le_bytes());
    wav.extend(48000u32.to_le_bytes());
    wav.extend((48000 * u32::from(block_align)).to_le_bytes());
    wav.extend(block_align.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data_size.to_le_bytes());
    for _ in 0..data_size / 2 {
        wav.extend(16384i16.to_le_bytes());
    }
    std::fs::write(path, wav)?;
    Ok(())
}

#[test]
fn configured_sound_routes_stereo_and_positional_commands_through_the_mixer() -> Result<()> {
    let temp =
        Scratch(std::env::temp_dir().join(format!("storm-sound-test-{}", std::process::id())));
    std::fs::create_dir(&temp.0)?;
    std::fs::create_dir_all(temp.0.join("RESOURCE/Sounds/Music"))?;
    std::fs::create_dir_all(temp.0.join("RESOURCE/INI/Aliases"))?;
    std::fs::write(temp.0.join("engine.ini"), "run=main.c\n")?;
    std::fs::write(
        temp.0.join("main.c"),
        r#"
        object Sound;
        int id, thunder_id;
        #event_handler("scheme","Scheme");
        #event_handler("reset","Reset");
        #event_handler("stop_one","StopOne");
        #event_handler("stop_all","StopAll");
        #event_handler("thunder","Thunder");
        #event_handler("turn_listener","TurnListener");
        #event_handler("move_emitter","MoveEmitter");
        #event_handler("move_listener","MoveListener");
        #event_handler("change_range","ChangeRange");
        #event_handler("character_sound","CharacterSound");
        void Main() {
            CreateEntity(&Sound,"SOUND");
            id = SendMessage(&Sound,"lsllll",77003,"music\tone.wav",4,1,0,1);
        }
        void Scheme() { SendMessage(&Sound,"ls",77014,"test"); }
        void Reset() { SendMessage(&Sound,"l",77013); }
        void StopOne() { SendMessage(&Sound,"lll",77004,id,20); }
        void StopAll() { SendMessage(&Sound,"lll",77004,0,0); }
        void Thunder() {
            thunder_id = SendMessage(&Sound,"lsllllllfffff",77003,"thunder",1,1,0,1,0,0,6.0,0.0,0.0,100.0,200.0);
        }
        void TurnListener() {
            SendMessage(&Sound,"lffffff",77002,0.0,0.0,-1.0,0.0,1.0,0.0);
        }
        void MoveEmitter() {
            SendMessage(&Sound,"lllfff",77007,thunder_id,3,6.0,0.0,12.0);
        }
        void MoveListener() {
            SendMessage(&Sound,"lfff",77001,6.0,0.0,11.0);
        }
        void ChangeRange() {
            SendMessage(&Sound,"lllf",77007,thunder_id,2,0.0);
            SendMessage(&Sound,"lllf",77007,thunder_id,1,2.0);
        }
        void CharacterSound() {
            object loc, speaker;
            CreateEntity(&loc, "location");
            CreateEntity(&speaker, "NPCharacter");
            SendMessage(speaker, "s", "thunder");
            SendMessage(speaker, "lss", 30373, "PlaySound", "thunder");
        }
        "#,
    )?;
    std::fs::write(
        temp.0.join("RESOURCE/INI/sound_scheme.ini"),
        "[test]\nch_loop=tone_alias\n",
    )?;
    std::fs::write(
        temp.0.join("RESOURCE/INI/Aliases/test.ini"),
        "[tone_alias]\nname=music\\tone.wav\n",
    )?;
    std::fs::write(
        temp.0.join("RESOURCE/INI/Aliases/sound_alias.ini"),
        "[thunder]\nname=thunder.wav\nminDistance=2.0\nmaxDistance=10.0\n",
    )?;
    write_tone(&temp.0.join("RESOURCE/Sounds/Music/Tone.WAV"), 2)?;
    write_tone(&temp.0.join("RESOURCE/Sounds/Thunder.WAV"), 1)?;

    let game = GameDirectory::open(&temp.0)?;
    let mut host = NativeHost::with_random_seed(0)?;
    let sound = Sound::register(&mut host, game.clone())?.unwrap();
    let (mixer, mut samples) =
        rodio::mixer::mixer(NonZeroU16::new(2).unwrap(), NonZeroU32::new(48000).unwrap());
    sound.0.borrow_mut().output = Output::Test(mixer);
    let mut engine = Startup::load(&game)?.engine(&game, ScriptEncoding::Utf8, host)?;
    engine.register_service(sound.clone())?;
    engine.frame(0)?;
    let id = engine.host.entities.first_id("sound").unwrap();
    assert!(
        engine
            .host
            .entities
            .layer_ids(storm_core::LayerType::Realize)
            .contains(&id)
    );
    let count = || sound.0.borrow().voices.iter().flatten().count();
    assert_eq!(count(), 1);
    assert_eq!([samples.next(), samples.next()], [Some(0.25); 2]);
    let mut message = Message::new("", vec![])?;
    engine.emit_event("scheme", &mut message)?;
    engine.emit_event("reset", &mut message)?;
    engine.frame(0)?;
    assert_eq!(count(), 1);
    engine.emit_event("scheme", &mut message)?;
    engine.frame(0)?;
    assert_eq!(count(), 2);
    assert_eq!(samples.by_ref().take(1000).fold(0.0_f32, f32::max), 0.5);
    engine.emit_event("reset", &mut message)?;
    engine.emit_event("stop_one", &mut message)?;
    engine.frame(10)?;
    assert_eq!(count(), 2);
    engine.frame(10)?;
    assert_eq!(count(), 1);
    assert_eq!(
        samples
            .by_ref()
            .skip(500)
            .take(1000)
            .fold(0.0_f32, f32::max),
        0.25
    );
    engine.emit_event("stop_all", &mut message)?;
    engine.frame(0)?;
    assert_eq!(count(), 0);
    // The audio callback observes stopped players on its next control tick.
    for _ in 0..500 {
        samples.next();
    }
    for _ in 0..500 {
        assert_eq!(samples.next().unwrap_or(0.0), 0.0);
    }
    engine.emit_event("thunder", &mut message)?;
    assert_eq!(count(), 1);
    {
        let state = sound.0.borrow();
        let spatial = state
            .voices
            .iter()
            .flatten()
            .next()
            .unwrap()
            .spatial
            .as_ref()
            .unwrap();
        assert_eq!(spatial.emitter.position, Vec3::X * 6.0);
        assert_eq!(spatial.emitter.min_distance, 2.0);
        assert_eq!(spatial.emitter.max_distance, 10.0);
    }
    let mut peaks = || {
        // All windows begin on a stereo frame after one gain update.
        let mut peak = [0.0_f32; 2];
        for _ in samples.by_ref().take(1000) {}
        for _ in 0..1024 {
            for channel in &mut peak {
                *channel = (*channel).max(samples.next().unwrap());
            }
        }
        peak
    };
    assert_eq!(peaks(), [0.0, 0.125]);
    engine.emit_event("turn_listener", &mut message)?;
    assert_eq!(peaks(), [0.125, 0.0]);
    engine.emit_event("move_emitter", &mut message)?;
    assert_eq!(peaks(), [0.0, 0.0]);
    engine.emit_event("move_listener", &mut message)?;
    assert_eq!(peaks(), [0.25 * 0.5_f32.sqrt(); 2]);
    engine.emit_event("change_range", &mut message)?;
    assert_eq!(peaks(), [0.125 * 0.5_f32.sqrt(); 2]);
    engine.emit_event("stop_all", &mut message)?;
    engine.emit_event("character_sound", &mut message)?;
    assert_eq!(count(), 2);
    for voice in sound.0.borrow().voices.iter().flatten() {
        assert_eq!(voice.spatial.as_ref().unwrap().emitter.position, Vec3::Y);
    }
    engine.shutdown()?;
    Ok(())
}

#[test]
#[ignore = "requires original sound resources and a desktop audio device"]
fn original_ogg_reaches_the_desktop_audio_device() -> Result<()> {
    let root = std::env::var_os("STORM_AUDIO_GAME_DIR").context("set STORM_AUDIO_GAME_DIR")?;
    let game = GameDirectory::open(root)?;
    let mut sound = State::new(game, Rc::new(RefCell::new(Random::new(0))));
    let id = sound.try_play(
        "music\\military.ogg",
        Playback {
            kind: STREAMED_STEREO,
            category: 2,
            paused: false,
            looped: false,
            fade_ms: 0,
            volume: 0.12,
            emitter: Emitter::default(),
        },
    )?;
    assert_eq!(id, 1);
    let player = &sound.voices[0].as_ref().unwrap().player;
    let start = Instant::now();
    while player.get_pos() < Duration::from_millis(80) && start.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(player.get_pos() >= Duration::from_millis(80));
    sound.stop(id, 0);
    assert!(sound.voices[0].is_none());
    Ok(())
}

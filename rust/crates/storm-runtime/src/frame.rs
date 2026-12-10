use crate::{ControlInput, NativeHost, character::CharacterEffect};
use anyhow::{Result, ensure};
use storm_core::{EntityId, LayerType, Message, Stage, Value as MessageValue};
use storm_render::Frame;
use storm_script::{Limits, Runtime, Value};

type ScreenshotSource<'a> = dyn FnMut(&NativeHost) -> Result<Option<Frame>> + 'a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    All,
    Execute,
    Realize,
}
pub struct ServiceFrame {
    pub delta_ms: u32,
    pub skip_frame: bool,
}
pub trait Service {
    fn section(&self) -> Section;
    fn run_start(&mut self, frame: &mut ServiceFrame) -> Result<()>;
    fn run_end(&mut self, frame: &mut ServiceFrame) -> Result<()>;
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Ready,
    Running,
    Faulted,
    Stopped,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameResult {
    pub continued: bool,
    pub skipped: bool,
    pub posted_events: usize,
}

/// Common script/entity frame owner. Window, controls, state loading and game
/// services attach here; no preview class or diagnostic shader is registered.
pub struct Engine {
    pub host: NativeHost,
    runtime: Runtime,
    services: Vec<Box<dyn Service>>,
    limits: Limits,
    startup_instructions: u64,
    phase: Phase,
    exit_requested: bool,
    exit_event_emitted: bool,
}
impl Engine {
    pub fn from_runtime(runtime: Runtime, host: NativeHost) -> Self {
        Self {
            runtime,
            host,
            services: Vec::new(),
            limits: Limits::default(),
            startup_instructions: Limits::default().instructions,
            phase: Phase::Ready,
            exit_requested: false,
            exit_event_emitted: false,
        }
    }
    pub(crate) fn with_startup_instructions(mut self, instructions: u64) -> Self {
        self.startup_instructions = instructions;
        self
    }
    pub fn phase(&self) -> Phase {
        self.phase
    }
    pub fn sources(&self) -> &[String] {
        self.runtime.sources()
    }
    pub fn register_service(&mut self, service: impl Service + 'static) -> Result<()> {
        ensure!(
            self.phase == Phase::Ready,
            "register services before first frame"
        );
        ensure!(self.services.len() < 256, "native service budget");
        self.services.push(Box::new(service));
        Ok(())
    }
    pub fn request_exit(&mut self) {
        self.exit_requested = true;
    }
    pub fn control_input(&mut self, input: ControlInput) {
        self.host.controls.input(input);
    }
    pub fn mouse_wheel(&mut self, steps: i32) -> Result<()> {
        self.control_input(ControlInput::MouseWheel(steps));
        if self.phase == Phase::Running && steps != 0 {
            let mut message = Message::new("l", vec![MessageValue::Long(i32::from(steps as i16))])?;
            self.emit_event("evMouseWeel", &mut message)?;
        }
        Ok(())
    }
    /// Platform events arrive between frames, after Main has initialized the
    /// program. Native stage-to-script reentrancy remains a separate boundary.
    pub fn emit_event(&mut self, name: &str, message: &mut Message) -> Result<Option<Value>> {
        ensure!(
            self.phase == Phase::Running,
            "platform events require a running engine"
        );
        let result = self
            .runtime
            .emit(name, message, &mut self.host, self.limits);
        if result.is_err() {
            self.phase = Phase::Faulted;
        }
        result
    }
    fn services(&mut self, section: Section, start: bool, frame: &mut ServiceFrame) -> Result<()> {
        // SERVICES_LIST adds at its head: newest services are visited first.
        for service in self.services.iter_mut().rev() {
            if service.section() == section {
                if start {
                    service.run_start(frame)?;
                } else {
                    service.run_end(frame)?;
                }
            }
        }
        Ok(())
    }
    fn event(&mut self, name: &str) -> Result<()> {
        self.runtime.emit(
            name,
            &mut Message::new("", vec![])?,
            &mut self.host,
            self.limits,
        )?;
        Ok(())
    }
    fn process_controls(&mut self, delta_ms: u32) -> Result<()> {
        self.host.controls.advance(delta_ms);
        let mut id = 0;
        while id < self.host.controls.len() {
            if let Some((event, name)) = self.host.controls.edge(id) {
                let mut message = Message::new("s", vec![MessageValue::String(name.to_owned())])?;
                self.runtime
                    .emit(event, &mut message, &mut self.host, self.limits)?;
            }
            id += 1;
        }
        Ok(())
    }
    fn execute_grass(&mut self, id: EntityId) -> Result<()> {
        let Some(grass) = self.host.grass.clone() else {
            return Ok(());
        };
        let Some(mut settings) = grass.conditions(id) else {
            return Ok(());
        };
        if settings.lights.is_none() {
            settings.lights = Some(
                self.grass_event("GOpt_isGrassLightsOn")?
                    .and_then(|value| value.integer().ok())
                    .unwrap_or(1)
                    == 1,
            );
        }
        settings.quality = self
            .grass_event("GOpt_GetGrassQuality")?
            .and_then(|value| value.integer().ok())
            .unwrap_or(0)
            .clamp(0, 3) as usize;
        if settings.quality < 3 {
            let wind = self
                .host
                .weather
                .as_ref()
                .and_then(|weather| weather.wind());
            let scalar = |value| match value {
                Value::Float(value) if value.is_finite() => Some(value),
                Value::Int(value) => Some(value as f32),
                _ => None,
            };
            settings.wind_angle = self
                .grass_event("EWhr_GetWindAngle")?
                .and_then(scalar)
                .or_else(|| wind.map(|(angle, _)| angle));
            settings.wind_speed = self
                .grass_event("EWhr_GetWindSpeed")?
                .and_then(scalar)
                .or_else(|| wind.map(|(_, speed)| speed));
        }
        grass.set_conditions(id, settings);
        Ok(())
    }

    fn grass_event(&mut self, event: &str) -> Result<Option<Value>> {
        self.runtime
            .emit(
                event,
                &mut Message::new("", vec![])?,
                &mut self.host,
                self.limits,
            )?
            .map(|value| value.resolved())
            .transpose()
    }

    fn execute_entities(&mut self, delta_ms: u32) -> Result<()> {
        if let Some(characters) = &self.host.characters {
            let locked = self
                .host
                .location_cameras
                .as_ref()
                .and_then(|cameras| cameras.movement_locked(&self.host.entities));
            characters.prepare_input(&self.host.controls, locked);
        }
        if let Some(animals) = &self.host.animals {
            animals.update_view(&self.host);
        }
        for id in self.host.entities.layer_ids(LayerType::Execute) {
            self.execute_grass(id)?;
            self.execute_land(id)?;
            if let Some(cameras) = &self.host.location_cameras
                && self.host.entities.is_valid(id)
                && let Some((position, angles)) = cameras.execute(id, &self.host, delta_ms)?
            {
                let mut message = Message::new(
                    "ffffff",
                    position
                        .into_iter()
                        .chain(angles)
                        .map(MessageValue::Float)
                        .collect(),
                )?;
                self.runtime
                    .emit("CameraPosAng", &mut message, &mut self.host, self.limits)?;
            }
            if let Some(ships) = self.host.ships.clone()
                && self.host.entities.is_valid(id)
                && ships.owns(id)
            {
                let world = storm_script::Host::world(&self.host);
                if let Some(mut message) =
                    world.read(|store| ships.update_event(id, delta_ms, store))??
                {
                    self.runtime.emit(
                        "Shp_UpdParams",
                        &mut message,
                        &mut self.host,
                        self.limits,
                    )?;
                }
                world
                    .update(|store| ships.execute(id, delta_ms, &mut self.host.entities, store))?;
            }
            if let Some(flags) = self.host.flags.clone() {
                for request in flags.take_requests(id) {
                    let reply = if let Some(mut message) = request.message(&self.host.entities)? {
                        self.runtime.emit(
                            "GetRiggingData",
                            &mut message,
                            &mut self.host,
                            self.limits,
                        )?
                    } else {
                        None
                    };
                    flags.apply_reply(request, reply)?;
                }
            }
            if self.host.controls.activated("BIFastCommand") {
                let action = self
                    .host
                    .log_and_actions_state(id)
                    .filter(|state| state.visible)
                    .and_then(|state| state.active_name.clone());
                if let Some(action) = action {
                    let mut message = Message::new("s", vec![MessageValue::String(action)])?;
                    self.runtime.emit(
                        "BI_FastCommand",
                        &mut message,
                        &mut self.host,
                        self.limits,
                    )?;
                }
            }
            self.host
                .entities
                .process_entity_stage(id, Stage::Execute, delta_ms)?;
            self.execute_location_characters(id, delta_ms)?;
            if let Some((alarm, active)) = self.host.character_group_alarms.take(id) {
                let mut message = Message::new(
                    "fl",
                    vec![
                        MessageValue::Float(alarm),
                        MessageValue::Long(i32::from(active)),
                    ],
                )?;
                self.runtime.emit(
                    "CharacterGroup_UpdateAlarm",
                    &mut message,
                    &mut self.host,
                    self.limits,
                )?;
            }
            self.execute_dialog(id, delta_ms)?;
            if let Some(scenes) = &self.host.back_scenes
                && let Some(notices) = scenes.execute(id, &self.host.controls)?
            {
                for command in notices.commands {
                    self.runtime.post_native_event(
                        "backgroundcommand",
                        1,
                        Message::new("s", vec![MessageValue::String(command)])?,
                    )?;
                }
                if let Some((position, angles)) = notices.camera {
                    let mut message = Message::new(
                        "ffffff",
                        position
                            .into_iter()
                            .chain(angles)
                            .map(MessageValue::Float)
                            .collect(),
                    )?;
                    // SetCamera with an explicit FOV calls the two-argument form first.
                    for _ in 0..2 {
                        message.move_to_start();
                        self.runtime.emit(
                            "CameraPosAng",
                            &mut message,
                            &mut self.host,
                            self.limits,
                        )?;
                    }
                }
                if notices.selection_changed {
                    let mut message = Message::new("l", vec![MessageValue::Long(2)])?;
                    self.runtime
                        .emit("ISound", &mut message, &mut self.host, self.limits)?;
                }
            }
            if let Some(hour) = self
                .host
                .weather
                .as_ref()
                .and_then(|weather| weather.take_time_update(id))
            {
                let mut message = Message::new("f", vec![MessageValue::Float(hour)])?;
                self.runtime.emit(
                    "WeatherTimeUpdate",
                    &mut message,
                    &mut self.host,
                    self.limits,
                )?;
            }
            if let Some(notifications) = self
                .host
                .interfaces
                .as_ref()
                .and_then(|interfaces| interfaces.take_fader_notifications(id))
            {
                if notifications.erase {
                    self.host.entities.erase(id);
                }
                for event in notifications.events() {
                    let message = Message::new(
                        "li",
                        vec![
                            MessageValue::Long(i32::from(notifications.fade_in)),
                            MessageValue::Entity(id),
                        ],
                    )?;
                    self.runtime.post_native_event(event, 0, message)?;
                }
            }
            if self.host.entities.is_valid(id)
                && let Some(event) = self
                    .host
                    .interfaces
                    .as_ref()
                    .and_then(|interfaces| interfaces.take_video_event(id))
            {
                self.event(event)?;
            }
        }
        Ok(())
    }

    fn execute_location_characters(&mut self, location: EntityId, delta_ms: u32) -> Result<()> {
        let Some(characters) = self.host.characters.clone().filter(|_| {
            self.host.entities.is_valid(location)
                && !self
                    .host
                    .location_navigation
                    .as_ref()
                    .is_some_and(|nav| nav.paused(location))
        }) else {
            return Ok(());
        };
        if !characters.owns_location(location) {
            return Ok(());
        }
        let delta = delta_ms.min(500);
        let world = storm_script::Host::world(&self.host);
        let can_swim = world.read(|store| {
            self.host
                .entities
                .attribute_root(location)
                .is_none_or(|root| store.as_dword(root, Some("swimming"), 1) != 0)
        })?;
        let sea = self
            .host
            .entities
            .first_id("sea")
            .and_then(|id| self.host.sea_surface(id));
        let mut message = Message::new("f", vec![MessageValue::Float(delta as f32 * 0.001)])?;
        self.runtime.emit(
            "CharactersStateUpdate",
            &mut message,
            &mut self.host,
            self.limits,
        )?;
        let mut dialogue_activated = self.host.controls.activated("ChrAction");
        let mut jump_activated = self.host.controls.activated("ChrJump");
        let mut remaining = delta;
        loop {
            if !self.host.entities.is_valid(location) {
                return Ok(());
            }
            let step = remaining.min(100);
            let patch = self
                .host
                .location_navigation
                .as_ref()
                .and_then(|nav| nav.patch(location));
            let movement = characters.execute_substep(
                location,
                patch.as_ref(),
                step,
                &mut self.host.entities,
                sea.as_ref(),
                can_swim,
            )?;
            let location_effects = self
                .host
                .location_navigation
                .as_ref()
                .and_then(|nav| nav.effects(location))
                .unwrap_or(EntityId::INVALID);
            for effect in movement.effects {
                if !self.host.entities.is_valid(location) {
                    return Ok(());
                }
                if effect
                    .animation_origin()
                    .is_some_and(|origin| !origin.is_current(&self.host.entities))
                {
                    continue;
                }
                let (target, mut message) = match effect {
                    CharacterEffect::Sound(name, position, _) => {
                        let Some(sound) = self.host.entities.first_id("Sound") else {
                            continue;
                        };
                        (
                            sound,
                            crate::sound::character_sound_message(&name, position)?,
                        )
                    }
                    CharacterEffect::AnimationEvent(origin, event) => {
                        let (name, mut message) = event.message(origin.actor)?;
                        self.runtime
                            .emit(name, &mut message, &mut self.host, self.limits)?;
                        continue;
                    }
                    CharacterEffect::GunMount { origin, in_hand } => {
                        characters.set_animation_gun_mount(location, origin.actor, in_hand)?;
                        continue;
                    }
                    CharacterEffect::Ring(ring) => (ring.owner, ring.message()?),
                    CharacterEffect::Splash([x, y, z]) => (
                        location_effects,
                        Message::new(
                            "sffff",
                            vec![
                                MessageValue::String("Splashes".into()),
                                MessageValue::Float(x),
                                MessageValue::Float(y),
                                MessageValue::Float(z),
                                MessageValue::Float(1.0),
                            ],
                        )?,
                    ),
                };
                if self.host.entities.is_valid(target) {
                    world.update(|store| {
                        self.host
                            .entities
                            .send_message_with_attributes(target, &mut message, store)
                    })?;
                }
            }
            for mut event in movement.events {
                if !self.host.entities.is_valid(location) {
                    return Ok(());
                }
                if !self.host.entities.is_valid(event.actor) {
                    continue;
                }
                if let Some(fade) = event.location_fade
                    && !characters.complete_location_fade(location, event.actor, fade)?
                {
                    continue;
                }
                let callback =
                    self.runtime
                        .emit(event.name, &mut event.message, &mut self.host, self.limits);
                if event.location_fade == Some(crate::character::LocationFade::Leaving) {
                    self.host.entities.erase(event.actor);
                }
                callback?;
            }
            if step > 0
                && self.host.entities.is_valid(location)
                && std::mem::take(&mut jump_activated)
                && let Some(patch) = patch.as_deref()
            {
                characters.start_player_jump(location, patch, &self.host.entities)?;
            }
            if step > 0
                && self.host.entities.is_valid(location)
                && let Some((target, player)) = characters.update_dialogue_action(
                    location,
                    &self.host.entities,
                    std::mem::take(&mut dialogue_activated),
                )?
            {
                let indices = world.read(|store| {
                    [target, player].map(|id| {
                        let root = self.host.entities.attribute_root(id)?;
                        let index = store.as_dword(root, Some("index"), u32::MAX) as i32;
                        (index >= 0).then_some(index)
                    })
                })?;
                if let [Some(target), Some(player)] = indices {
                    let mut message = Message::new(
                        "ll",
                        vec![MessageValue::Long(target), MessageValue::Long(player)],
                    )?;
                    self.runtime
                        .emit("dlgReady", &mut message, &mut self.host, self.limits)?;
                }
            }
            if remaining <= 100 {
                break;
            }
            remaining -= step;
        }
        if !self.host.entities.is_valid(location) {
            return Ok(());
        }
        // Native PostUpdate uses the remaining substep and visits up to five actors.
        characters.begin_updates(location, remaining as f32 * 0.001);
        for _ in 0..5 {
            let Some((actor, elapsed)) = characters.next_update(location) else {
                break;
            };
            if self.host.entities.is_valid(actor) {
                let mut message = Message::new(
                    "if",
                    vec![MessageValue::Entity(actor), MessageValue::Float(elapsed)],
                )?;
                self.runtime
                    .emit("CharacterUpdate", &mut message, &mut self.host, self.limits)?;
            }
        }
        Ok(())
    }

    fn execute_land(&mut self, id: EntityId) -> Result<()> {
        use crate::interface::land::{ABILITY_ICONS, Action, COMMAND_SELECT};
        let Some(interfaces) = self
            .host
            .interfaces
            .clone()
            .filter(|interface| self.host.entities.is_valid(id) && interface.owns_land(id))
        else {
            return Ok(());
        };
        let world = storm_script::Host::world(&self.host);
        let action =
            world.update(|store| interfaces.land_control(id, store, &self.host.controls))?;
        match action {
            Some(Action::Refresh { character, mode }) => {
                for (enabled, event) in [
                    (mode & COMMAND_SELECT != 0, "BI_SetPossibleCommands"),
                    (mode & ABILITY_ICONS != 0, "evntSetUsingAbility"),
                ] {
                    if enabled {
                        let mut payload = Message::new("l", vec![MessageValue::Long(character)])?;
                        self.runtime
                            .emit(event, &mut payload, &mut self.host, self.limits)?;
                    }
                }
                world.read(|store| interfaces.land_refresh(id, store))?;
            }
            Some(Action::Select {
                name,
                target,
                locator,
                has_options,
            }) => {
                let mut mode = 0;
                if has_options {
                    let mut payload = Message::new("s", vec![MessageValue::String(name.clone())])?;
                    if let Some(value) = self.runtime.emit(
                        "BI_CommandEndChecking",
                        &mut payload,
                        &mut self.host,
                        self.limits,
                    )? {
                        mode = value.resolved()?.integer()?;
                    }
                }
                self.land_command_sound("activate")?;
                if mode <= 0 {
                    let character = world
                        .read(|store| interfaces.land_character(id, store))?
                        .unwrap_or(-1);
                    let mut payload = Message::new(
                        "lsls",
                        vec![
                            MessageValue::Long(character),
                            MessageValue::String(name),
                            MessageValue::Long(target),
                            MessageValue::String(locator),
                        ],
                    )?;
                    self.runtime.emit(
                        "BI_LaunchCommand",
                        &mut payload,
                        &mut self.host,
                        self.limits,
                    )?;
                }
                if mode >= 0 && self.host.entities.is_valid(id) {
                    world.update(|store| interfaces.land_complete(id, store, mode))?;
                }
            }
            Some(Action::Sound(name)) => self.land_command_sound(name)?,
            None => {}
        }
        Ok(())
    }

    fn land_command_sound(&mut self, name: &str) -> Result<()> {
        let mut payload = Message::new("s", vec![MessageValue::String(name.into())])?;
        self.runtime.emit(
            "evntBattleCommandSound",
            &mut payload,
            &mut self.host,
            self.limits,
        )?;
        Ok(())
    }
    fn execute_dialog(&mut self, id: storm_core::EntityId, delta_ms: u32) -> Result<()> {
        let Some(interfaces) = self
            .host
            .interfaces
            .clone()
            .filter(|_| self.host.entities.is_valid(id))
        else {
            return Ok(());
        };
        let Some(revision) = interfaces.active_dialog_revision(id) else {
            return Ok(());
        };
        let active = |engine: &Self| {
            engine.host.entities.is_valid(id)
                && interfaces.active_dialog_revision(id) == Some(revision)
        };
        let world = storm_script::Host::world(&self.host);
        let pending = world.update(|store| interfaces.take_button_events(id, delta_ms, store))?;
        for (name, mut message) in pending {
            if !active(self) {
                return Ok(());
            }
            self.runtime
                .emit(&name, &mut message, &mut self.host, self.limits)?;
        }
        if active(self) {
            let input =
                world.update(|store| interfaces.button_input(id, &self.host.controls, store))?;
            for (name, mut message) in input {
                if !active(self) {
                    break;
                }
                self.runtime
                    .emit(&name, &mut message, &mut self.host, self.limits)?;
            }
        }
        Ok(())
    }

    fn realize_entities(
        &mut self,
        delta_ms: u32,
        real_delta_ms: u32,
        screenshot: &mut ScreenshotSource<'_>,
    ) -> Result<()> {
        if let Some(animals) = &self.host.animals {
            animals.update_view(&self.host);
        }
        let camera_pose = self
            .host
            .authored_camera()
            .and_then(|camera| camera.native_pose());
        if let (Some(sound), Some((position, angles))) = (&self.host.sound, camera_pose) {
            sound.set_camera(position, angles);
        }
        let camera_position = camera_pose.map(|(position, _)| position);
        if let (Some(characters), Some(location)) = (
            &self.host.characters,
            self.host.entities.first_id("location"),
        ) && !self
            .host
            .location_navigation
            .as_ref()
            .is_some_and(|nav| nav.paused(location))
        {
            characters.update_camera_opacity(
                location,
                camera_position,
                delta_ms.min(500),
                &self.host.entities,
            )?;
        }
        if let Some(effects) = &self.host.location_effects {
            effects.set_camera(camera_position.unwrap_or_default());
        }
        if let Some(grass) = &self.host.grass
            && let Some(position) = camera_position
        {
            grass.set_camera(position);
        }
        if let Some(location) = self.host.entities.first_id("location")
            && let Some(lights) = self
                .host
                .location_navigation
                .as_ref()
                .and_then(|navigation| navigation.lights(location))
        {
            lights.realize(camera_position.unwrap_or_default(), delta_ms);
        }
        let astronomy = self.host.entities.first_id("Astronomy");
        let mut astronomy_realized = false;
        for id in self.host.entities.layer_ids(LayerType::Realize) {
            if Some(id) != astronomy || !astronomy_realized {
                self.host
                    .entities
                    .process_entity_stage(id, Stage::Realize, delta_ms)?;
                astronomy_realized |= Some(id) == astronomy;
            }
            if self.host.entities.is_valid(id)
                && let Some(interfaces) = &self.host.interfaces
                && interfaces.dialog_active(id)
            {
                storm_script::Host::world(&self.host)
                    .read(|store| interfaces.realize_dialog(id, store, delta_ms))?;
            }
            if self.host.entities.is_valid(id)
                && let Some(interfaces) = &self.host.interfaces
                && interfaces.owns_land(id)
            {
                storm_script::Host::world(&self.host)
                    .read(|store| interfaces.realize_land(id, store, delta_ms))??;
            }
            if let Some(interfaces) = self.host.interfaces.clone().filter(|interfaces| {
                self.host.entities.is_valid(id) && interfaces.owns_conversation(id)
            }) {
                let world = storm_script::Host::world(&self.host);
                let event = world.update(|store| {
                    interfaces.conversation_control(id, store, &self.host.controls, real_delta_ms)
                })?;
                if let Some(event) = event {
                    self.event(event)?;
                }
                if self.host.entities.is_valid(id) {
                    world.read(|store| interfaces.realize_conversation(id, store))??;
                }
            }
            if let Some((fog, celestial)) = self
                .host
                .skies
                .as_ref()
                .and_then(|sky| sky.stage_request(id))
            {
                if fog.borrow().dirty {
                    let colors = self.sky_fog_colors()?;
                    let mut fog = fog.borrow_mut();
                    fog.dirty = false;
                    fog.colors = colors;
                }
                if celestial
                    && !astronomy_realized
                    && let Some(astronomy) = astronomy
                {
                    self.host
                        .entities
                        .process_entity_stage(astronomy, Stage::Realize, delta_ms)?;
                    astronomy_realized = true;
                }
            }
            if let Some(event) = self
                .host
                .interfaces
                .as_ref()
                .and_then(|interfaces| interfaces.take_timer_event(id))
            {
                self.event(&event)?;
            }
            if self.host.entities.is_valid(id)
                && let Some(interfaces) = &self.host.interfaces
                && interfaces.screenshot_pending(id)
            {
                // Original SCRSHOTER flushes the scene at this point in Realize
                // and sends the event before later layers and control edges.
                let captured = screenshot(&self.host).and_then(|frame| {
                    let Some(frame) = frame else {
                        return Ok(false);
                    };
                    interfaces.finish_screenshot(id, frame)?;
                    Ok(true)
                });
                match captured {
                    Ok(true) => {}
                    Ok(false) => storm_script::Host::trace(
                        &mut self.host,
                        "ERROR!!! screen shot create error",
                    )?,
                    Err(error) => {
                        storm_script::Host::trace(
                            &mut self.host,
                            &format!("ERROR!!! screen shot create error: {error:#}"),
                        )?;
                    }
                }
                self.event("makescrshot")?;
            }
        }
        Ok(())
    }

    fn sky_fog_colors(&mut self) -> Result<Option<std::rc::Rc<[[u8; 4]]>>> {
        let positions = storm_render::model::sky_fog_positions();
        let mut colors = Vec::with_capacity(positions.len());
        for &[x, y, z] in positions {
            let mut message = Message::new(
                "fff",
                [x, y, z].into_iter().map(MessageValue::Float).collect(),
            )?;
            let result =
                self.runtime
                    .emit("WhrCalcFogColor", &mut message, &mut self.host, self.limits)?;
            let color = match result {
                Some(Value::Int(color)) => color.to_be_bytes(),
                None if colors.is_empty() => return Ok(None),
                _ => anyhow::bail!("WhrCalcFogColor must return a packed color"),
            };
            let [a, r, g, b] = color;
            colors.push([r, g, b, a]);
        }
        Ok(Some(colors.into()))
    }
    /// Retains the supported CoreImpl::Run order. State loading, clock
    /// globals, Steam callbacks and dynamic service creation remain separate ports.
    pub fn frame(&mut self, delta_ms: u32) -> Result<FrameResult> {
        self.frame_with_screenshot(delta_ms, &mut |_| Ok(None))
    }
    pub fn frame_with_screenshot(
        &mut self,
        delta_ms: u32,
        screenshot: &mut ScreenshotSource<'_>,
    ) -> Result<FrameResult> {
        self.frame_with_deltas(delta_ms, None, screenshot)
    }
    /// The native TIMER's fixed delta overrides script time scaling while
    /// input still advances by the measured interval.
    pub fn frame_with_timer(&mut self, timer: &crate::clock::Timer) -> Result<FrameResult> {
        self.frame_with_timer_and_screenshot(timer, &mut |_| Ok(None))
    }
    pub fn frame_with_timer_and_screenshot(
        &mut self,
        timer: &crate::clock::Timer,
        screenshot: &mut ScreenshotSource<'_>,
    ) -> Result<FrameResult> {
        let clock = timer.snapshot();
        self.frame_with_deltas(
            clock.real_delta_ms,
            clock.fixed.then_some(clock.fixed_value),
            screenshot,
        )
    }
    fn frame_with_deltas(
        &mut self,
        real_delta_ms: u32,
        fixed_delta: Option<u32>,
        screenshot: &mut ScreenshotSource<'_>,
    ) -> Result<FrameResult> {
        ensure!(
            matches!(self.phase, Phase::Ready | Phase::Running),
            "engine cannot run after fault or shutdown"
        );
        if self.exit_requested {
            return Ok(FrameResult {
                continued: false,
                skipped: false,
                posted_events: 0,
            });
        }
        let scale = self.host.time_scale.get();
        let delta_ms = match fixed_delta {
            Some(delta) => delta,
            None if scale == 1.0 => real_delta_ms,
            None => (real_delta_ms as f32 * scale) as u32,
        };
        let result = self.frame_inner(delta_ms, real_delta_ms, screenshot);
        if result.is_err() {
            self.phase = Phase::Faulted;
        }
        result
    }
    fn frame_inner(
        &mut self,
        delta_ms: u32,
        real_delta_ms: u32,
        screenshot: &mut ScreenshotSource<'_>,
    ) -> Result<FrameResult> {
        self.host.delta_ms = delta_ms;
        if let Some(interfaces) = &self.host.interfaces {
            interfaces.begin_frame();
        }
        if let Some(seas) = &self.host.seas {
            seas.begin_frame();
        }
        if let Some(foams) = &self.host.coast_foams {
            foams.begin_frame();
        }
        if let Some(rain) = &self.host.rain {
            rain.clear_draws();
        }
        if let Some(sun) = &self.host.sun_glow {
            sun.clear_draws();
        }
        if let Some(astronomy) = &self.host.astronomy {
            astronomy.begin_frame();
        }
        if let Some(lightning) = &self.host.lightning {
            lightning.begin_frame();
        }
        if let Some(sky) = &self.host.skies {
            sky.begin_frame();
        }
        if self.phase == Phase::Ready {
            if self.host.interfaces.is_some()
                && let Some(Value::Object(render)) =
                    self.runtime.global("Render", &mut self.host)?
                && let Some(interfaces) = &self.host.interfaces
            {
                interfaces.initialize_render_attributes(&render)?;
            }
            let limits = Limits {
                instructions: self.startup_instructions,
                ..self.limits
            };
            self.runtime.call("Main", &[], &mut self.host, limits)?;
            self.phase = Phase::Running;
        }
        let posted_events = self
            .runtime
            .advance_frame(delta_ms, &mut self.host, self.limits)?;
        self.event("frame")?;
        let mut context = ServiceFrame {
            delta_ms,
            skip_frame: false,
        };
        self.services(Section::All, true, &mut context)?;
        if context.skip_frame {
            return Ok(FrameResult {
                continued: true,
                skipped: true,
                posted_events,
            });
        }
        self.services(Section::Execute, true, &mut context)?;
        self.execute_entities(delta_ms)?;
        self.services(Section::Execute, false, &mut context)?;
        self.services(Section::Realize, true, &mut context)?;
        self.realize_entities(delta_ms, real_delta_ms, screenshot)?;
        self.services(Section::Realize, false, &mut context)?;
        self.process_controls(real_delta_ms)?;
        self.host.entities.new_lifecycle()?;
        if let Some(ship_lights) = &self.host.ship_lights {
            ship_lights.retain_owners(|id| self.host.entities.is_valid(id));
        }
        self.services(Section::All, false, &mut context)?;
        Ok(FrameResult {
            continued: true,
            skipped: false,
            posted_events,
        })
    }
    /// ExitApplication is the original application event. Entity cleanup here
    /// uses the checked deferred-destruction API, not native EraseAll semantics.
    pub fn shutdown(&mut self) -> Result<()> {
        if self.phase == Phase::Stopped {
            return Ok(());
        }
        let event = if self.phase != Phase::Ready
            && self.runtime.is_initialized()
            && !self.exit_event_emitted
        {
            self.exit_event_emitted = true;
            self.event("ExitApplication")
        } else {
            Ok(())
        };
        for id in self.host.entities.all_ids() {
            self.host.entities.erase(id);
        }
        if let Some(interfaces) = &self.host.interfaces {
            interfaces.clear_draws();
        }
        if let Some(seas) = &self.host.seas {
            seas.begin_frame();
        }
        if let Some(foams) = &self.host.coast_foams {
            foams.begin_frame();
        }
        if let Some(rain) = &self.host.rain {
            rain.clear_draws();
        }
        if let Some(sun) = &self.host.sun_glow {
            sun.clear_draws();
        }
        if let Some(astronomy) = &self.host.astronomy {
            astronomy.begin_frame();
        }
        if let Some(lightning) = &self.host.lightning {
            lightning.begin_frame();
        }
        if let Some(sky) = &self.host.skies {
            sky.begin_frame();
        }
        let cleanup = self.host.entities.new_lifecycle();
        let cleanup = cleanup.and_then(|()| {
            ensure!(
                self.host.entities.all_ids().is_empty(),
                "entities were created during shutdown"
            );
            Ok(())
        });
        self.phase = if cleanup.is_ok() {
            Phase::Stopped
        } else {
            Phase::Faulted
        };
        event.and(cleanup)
    }
}

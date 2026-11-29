//! The script-owned land battle interface and its original command callbacks.
mod commands;
mod signs;

use super::{Interfaces, Shared, load_texture};
use crate::controls::Controls;
use anyhow::{Result, bail};
use commands::CommandMenu;
pub(crate) use commands::{ABILITY_ICONS, COMMAND_SELECT};
use std::{collections::BTreeMap, rc::Rc};
use storm_core::{
    AttributeId, AttributeStore, Entity, EntityDestroy, EntityId, EntityInit, EntityMessage,
    Message,
};
use storm_formats::texture::Texture;

const START: i32 = 46100;
const END: i32 = 46101;
const SHOW: i32 = 46102;
const MESSAGE_ICONS: i32 = 46103;
const ICON_TEXTURE: i32 = 46104;
const MAKE_COMMAND: i32 = 46105;
const ADD_TEXTURE: i32 = 46007;
const COMMAND_MODE: i32 = 46013;
const REFRESH: i32 = 46050;
const MAX_IMAGES: usize = 128;
const MAX_SLOTS: usize = 10;

pub(crate) enum Action {
    Refresh {
        character: i32,
        mode: i32,
    },
    Select {
        name: String,
        target: i32,
        locator: String,
        has_options: bool,
    },
    Sound(&'static str),
}

pub(super) struct Land {
    root: Option<AttributeId>,
    visible: bool,
    commands: CommandMenu,
    textures: BTreeMap<String, Option<Rc<Texture>>>,
    alarm: signs::Alarm,
}

impl Land {
    fn new(root: Option<AttributeId>, store: &AttributeStore) -> Self {
        let parameters = root.and_then(|root| store.child(root, "Parameters"));
        Self {
            root,
            visible: number(store, parameters, "DoShowCommandos", 1) != 0,
            commands: CommandMenu::new(root, store),
            textures: BTreeMap::new(),
            alarm: signs::Alarm::default(),
        }
    }

    fn image(&mut self, shared: &Shared, path: &str) -> Result<Option<Rc<Texture>>> {
        if path.is_empty() {
            return Ok(None);
        }
        let key = path.replace('\\', "/").to_ascii_lowercase();
        if let Some(cached) = self.textures.get(&key) {
            return Ok(cached.clone());
        }
        let image = load_texture(shared, path)?.map(Rc::new);
        if self.textures.len() == MAX_IMAGES {
            self.textures.clear();
        }
        self.textures.insert(key, image.clone());
        Ok(image)
    }

    fn character(&self, store: &AttributeStore) -> i32 {
        signs::slots(store, self.root)
            .first()
            .map_or(-1, |&node| number(store, Some(node), "chrindex", -1))
    }
}

impl Interfaces {
    pub(crate) fn owns_land(&self, id: EntityId) -> bool {
        self.0.land.borrow().contains_key(&id.raw())
    }

    pub(crate) fn land_character(&self, id: EntityId, store: &AttributeStore) -> Option<i32> {
        Some(self.0.land.borrow().get(&id.raw())?.character(store))
    }

    pub(crate) fn land_control(
        &self,
        id: EntityId,
        store: &mut AttributeStore,
        controls: &Controls,
    ) -> Result<Option<Action>> {
        let mut entries = self.0.land.borrow_mut();
        let Some(land) = entries.get_mut(&id.raw()).filter(|land| land.visible) else {
            return Ok(None);
        };
        if land.commands.mode == 0 {
            if !controls.activated("LICommandsActivate") {
                return Ok(None);
            }
            land.commands.set_mode(land.root, store, COMMAND_SELECT)?;
        } else if controls.activated("BICommandsConfirm") {
            if let Some(action) = land.commands.confirm() {
                return Ok(Some(action));
            }
            land.commands.set_mode(land.root, store, 0)?;
            return Ok(None);
        } else if controls.activated("BICommandsCancel") {
            let mode = land.commands.cancel();
            land.commands.set_mode(land.root, store, mode)?;
        } else if controls.activated("BICommandsLeft") && land.commands.step(-1) {
            return Ok(Some(Action::Sound("left")));
        } else if controls.activated("BICommandsRight") && land.commands.step(1) {
            return Ok(Some(Action::Sound("right")));
        }
        Ok(
            (land.commands.dirty && land.commands.mode != 0).then(|| Action::Refresh {
                character: land.character(store),
                mode: land.commands.mode,
            }),
        )
    }

    pub(crate) fn land_refresh(&self, id: EntityId, store: &AttributeStore) {
        if let Some(land) = self.0.land.borrow_mut().get_mut(&id.raw()) {
            land.commands.refresh(land.root, store);
        }
    }

    pub(crate) fn land_complete(
        &self,
        id: EntityId,
        store: &mut AttributeStore,
        mode: i32,
    ) -> Result<()> {
        let mut entries = self.0.land.borrow_mut();
        if let Some(land) = entries.get_mut(&id.raw()) {
            land.commands.set_mode(land.root, store, mode.max(0))?;
        }
        Ok(())
    }

    pub(crate) fn realize_land(
        &self,
        id: EntityId,
        store: &AttributeStore,
        delta: u32,
    ) -> Result<()> {
        let mut entries = self.0.land.borrow_mut();
        let Some(land) = entries.get_mut(&id.raw()).filter(|land| land.visible) else {
            return Ok(());
        };
        let viewport = self.0.viewport()?.map(|value| value as i32);
        let mut draws = signs::draw(land, &self.0, store, viewport, delta)?;
        commands::draw(land, &self.0, store, viewport, &mut draws)?;
        self.0
            .draws
            .borrow_mut()
            .extend(draws.into_iter().map(|draw| (id, draw)));
        Ok(())
    }
}

pub(super) struct Actor {
    shared: Rc<Shared>,
    id: EntityId,
}

impl Actor {
    pub(super) fn new(shared: Rc<Shared>) -> Self {
        Self {
            shared,
            id: EntityId::INVALID,
        }
    }
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        self.id = context.id;
        let land = Land::new(context.attributes, context.store);
        self.shared.land.borrow_mut().insert(self.id.raw(), land);
        Ok(true)
    }

    fn destroy(&mut self, context: &mut EntityDestroy<'_>) -> Result<()> {
        self.shared.land.borrow_mut().remove(&context.id.raw());
        self.shared
            .draws
            .borrow_mut()
            .retain(|(owner, _)| *owner != self.id);
        Ok(())
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let mut entries = self.shared.land.borrow_mut();
        let Some(land) = entries.get_mut(&self.id.raw()) else {
            return Ok(0);
        };
        match message.long()? {
            START | REFRESH => land.commands.dirty = true,
            END => {}
            SHOW => {
                land.visible = message.long()? != 0;
                if !land.visible {
                    self.shared
                        .draws
                        .borrow_mut()
                        .retain(|(owner, _)| *owner != self.id);
                }
            }
            MESSAGE_ICONS => {
                message.script_variable()?;
            }
            ICON_TEXTURE => {
                // The original switch has no handler for this legacy message.
            }
            MAKE_COMMAND => {
                if message.string()?.eq_ignore_ascii_case("cancel") {
                    let mode = land.commands.cancel();
                    land.commands.set_mode(land.root, context.store, mode)?;
                }
            }
            COMMAND_MODE => {
                if land.visible {
                    for _ in 0..4 {
                        message.long()?;
                    }
                }
            }
            ADD_TEXTURE => {
                let name = message.string()?.to_owned();
                let [columns, rows] = [message.long()?, message.long()?];
                return Ok(land.commands.add_texture(name, columns, rows));
            }
            code => bail!("unported native land interface message {code}"),
        }
        Ok(0)
    }
}

fn path(store: &AttributeStore, root: Option<AttributeId>, name: &str) -> Option<AttributeId> {
    store.lookup_path(root?, name).ok()?
}

fn value<'a>(store: &'a AttributeStore, node: Option<AttributeId>, name: &str) -> Option<&'a str> {
    store.value(node?, Some(name))
}

fn number(store: &AttributeStore, node: Option<AttributeId>, name: &str, default: i32) -> i32 {
    node.map_or(default, |node| {
        store.as_dword(node, Some(name), default as u32) as i32
    })
}

fn float(store: &AttributeStore, node: Option<AttributeId>, name: &str, default: f32) -> f32 {
    node.map_or(default, |node| store.as_float(node, Some(name), default))
        .clamp(-100_000.0, 100_000.0)
}

fn numbers<const N: usize>(text: Option<&str>, mut defaults: [f32; N]) -> [f32; N] {
    for (field, output) in text
        .into_iter()
        .flat_map(|value| value.split(','))
        .zip(&mut defaults)
    {
        if let Ok(value) = field.trim().parse::<f32>()
            && value.is_finite()
        {
            *output = value;
        }
    }
    defaults
}

fn rgba(argb: i32) -> [u8; 4] {
    let [alpha, red, green, blue] = argb.to_be_bytes();
    [red, green, blue, alpha]
}

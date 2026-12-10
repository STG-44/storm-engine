//! World dialogue panel driven by the original Dialog.Text, Links and CurrentNode.
mod presentation;

use super::{Interfaces, Shared};
use crate::controls::Controls;
use anyhow::{Result, bail};
use presentation::Presentation;
use std::rc::Rc;
use storm_core::{
    AttributeId, AttributeStore, Entity, EntityDestroy, EntityId, EntityInit, EntityMessage,
    Message,
};

const TEXT_LIMIT: usize = 16_384;
const LINK_LIMIT: usize = 64;

#[derive(PartialEq, Eq)]
struct Link {
    text: String,
    target: Option<String>,
}

pub(super) struct Session {
    root: Option<AttributeId>,
    style: Presentation,
    speaker: String,
    text: String,
    links: Vec<Link>,
    page: usize,
    selected: usize,
    last_target: String,
    unfade_ms: u32,
    exiting: bool,
}

impl Session {
    fn new(root: Option<AttributeId>, style: Presentation) -> Self {
        Self {
            root,
            style,
            speaker: String::new(),
            text: String::new(),
            links: Vec::new(),
            page: 0,
            selected: 0,
            last_target: String::new(),
            unfade_ms: 0,
            exiting: false,
        }
    }

    fn update(&mut self, store: &AttributeStore) {
        let Some(root) = self.root else { return };
        let text = store.value(root, Some("Text")).unwrap_or_default();
        let links = store
            .child(root, "Links")
            .and_then(|id| store.get(id))
            .map_or_else(Vec::new, |node| {
                node.children()
                    .iter()
                    .take(LINK_LIMIT)
                    .filter_map(|&link| {
                        let text = store.value(link, None)?.chars().take(TEXT_LIMIT).collect();
                        let target = store.value(link, Some("go")).map(str::to_owned);
                        Some(Link { text, target })
                    })
                    .collect()
            });
        let text = text.chars().take(TEXT_LIMIT).collect::<String>();
        if text != self.text || links != self.links {
            self.text = text;
            self.links = links;
            self.page = 0;
            self.selected = 0;
        }
    }

    fn control(
        &mut self,
        store: &mut AttributeStore,
        controls: &Controls,
        canvas: [i32; 2],
    ) -> Result<Option<&'static str>> {
        if controls.activated("DlgCancel") {
            return Ok(Some("DialogCancel"));
        }
        let pages = self.style.pages(&self.text, canvas).len().max(1);
        self.page = self.page.min(pages - 1);
        if controls.activated("DlgScrollUp") {
            self.page = self.page.saturating_sub(1);
        }
        if controls.activated("DlgScrollDown") {
            self.page = (self.page + 1).min(pages - 1);
        }
        if self.page + 1 == pages {
            if ["DlgUp", "DlgUp2", "DlgUp3"]
                .iter()
                .any(|name| controls.activated(name))
            {
                self.selected = self.selected.saturating_sub(1);
            }
            if ["DlgDown", "DlgDown2", "DlgDown3"]
                .iter()
                .any(|name| controls.activated(name))
            {
                self.selected = (self.selected + 1).min(self.links.len().saturating_sub(1));
            }
        }
        if !["DlgAction", "DlgAction1", "DlgAction2"]
            .iter()
            .any(|name| controls.activated(name))
        {
            return Ok(None);
        }
        if self.page + 1 < pages {
            self.page += 1;
            return Ok(None);
        }
        let (Some(root), Some(link)) = (self.root, self.links.get(self.selected)) else {
            return Ok(None);
        };
        if let Some(target) = link
            .target
            .as_ref()
            .filter(|target| !target.eq_ignore_ascii_case(&self.last_target))
        {
            store.set_attribute(root, "CurrentNode", Some(target))?;
            self.last_target.clone_from(target);
            Ok(Some("DialogEvent"))
        } else if !self.exiting {
            self.exiting = true;
            Ok(Some("EmergencyDialogExit"))
        } else {
            Ok(None)
        }
    }
}

impl Interfaces {
    pub(crate) fn owns_conversation(&self, id: EntityId) -> bool {
        self.0.conversations.borrow().contains_key(&id.raw())
    }

    pub(crate) fn conversation_control(
        &self,
        id: EntityId,
        store: &mut AttributeStore,
        controls: &Controls,
        real_delta: u32,
    ) -> Result<Option<&'static str>> {
        let mut sessions = self.0.conversations.borrow_mut();
        let Some(session) = sessions.get_mut(&id.raw()) else {
            return Ok(None);
        };
        if session.unfade_ms < 1000 {
            session.unfade_ms = session.unfade_ms.saturating_add(real_delta).min(1000);
            self.0.time_scale.set(session.unfade_ms as f32 / 1000.0);
        }
        session.update(store);
        session.control(store, controls, self.0.viewport()?.map(|axis| axis as i32))
    }

    pub(crate) fn realize_conversation(&self, id: EntityId, store: &AttributeStore) -> Result<()> {
        let mut sessions = self.0.conversations.borrow_mut();
        let Some(session) = sessions.get_mut(&id.raw()) else {
            return Ok(());
        };
        session.update(store);
        let draws = session
            .style
            .draw(session, self.0.viewport()?.map(|axis| axis as i32));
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
        let style = Presentation::load(&self.shared)?;
        self.shared
            .conversations
            .borrow_mut()
            .insert(self.id.raw(), Session::new(context.attributes, style));
        self.shared.time_scale.set(0.0);
        Ok(true)
    }

    fn destroy(&mut self, _: &mut EntityDestroy<'_>) -> Result<()> {
        self.shared
            .conversations
            .borrow_mut()
            .remove(&self.id.raw());
        self.shared
            .draws
            .borrow_mut()
            .retain(|(owner, _)| *owner != self.id);
        self.shared.time_scale.set(1.0);
        Ok(())
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let role = message.long()?;
        if role != 0 && role != 1 {
            bail!("unported native dialogue message {role}")
        }
        let actor = message.entity()?;
        message.entity()?;
        if role == 1
            && let Some(session) = self
                .shared
                .conversations
                .borrow_mut()
                .get_mut(&self.id.raw())
        {
            session.speaker =
                context
                    .manager
                    .attribute_root(actor)
                    .map_or_else(String::new, |root| {
                        ["name", "lastname"]
                            .into_iter()
                            .filter_map(|field| context.store.value(root, Some(field)))
                            .filter(|text| !text.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ")
                    });
        }
        Ok(0)
    }
}

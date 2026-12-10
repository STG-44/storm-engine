//! ActivePerkShower displays the script's ordered active-perk atlas entries.
use super::{Shared, load_texture};
use anyhow::{Result, bail};
use std::rc::Rc;
use storm_core::{
    AttributeId, AttributeStore, Entity, EntityDestroy, EntityId, EntityInit, EntityMessage,
    Message, Stage,
};
use storm_formats::texture::Texture;
use storm_render::interface_text::{InterfaceDraw, PictureColor, PictureDraw};

const MAX_ENTRIES: usize = 128;

struct Atlas {
    texture: Option<Rc<Texture>>,
    columns: u32,
    rows: u32,
}

impl Atlas {
    fn uv(&self, index: u32) -> Option<[f32; 4]> {
        if index >= self.columns.checked_mul(self.rows)? {
            return None;
        }
        let [u, v] = [index % self.columns, index / self.columns];
        let [columns, rows] = [self.columns as f32, self.rows as f32];
        Some([
            u as f32 / columns,
            v as f32 / rows,
            (u + 1) as f32 / columns,
            (v + 1) as f32 / rows,
        ])
    }
}

struct Layout {
    right: i32,
    top: i32,
    width: i32,
    height: i32,
    x_stride: i32,
    y_stride: i32,
    columns: usize,
    rows: usize,
}

impl Layout {
    fn read(node: AttributeId, store: &AttributeStore) -> Self {
        let number = |group, name, fallback| {
            store
                .child(node, group)
                .map_or(fallback, |id| {
                    store.as_dword(id, Some(name), fallback as u32) as i32
                })
                .clamp(-100_000, 100_000)
        };
        let left = number("PosRect", "left", 488);
        let right = number("PosRect", "right", 624);
        let top = number("PosRect", "top", 192);
        let bottom = number("PosRect", "bottom", 464);
        let width = number("IconSize", "horz", 64).max(1);
        let height = number("IconSize", "vert", 64).max(1);
        let x_stride = (width + number("IconSpace", "horz", 4)).max(1);
        let y_stride = (height + number("IconSpace", "vert", 4)).max(1);
        Self {
            right,
            top,
            width,
            height,
            x_stride,
            y_stride,
            columns: ((right - left) / x_stride).clamp(1, MAX_ENTRIES as i32) as usize,
            rows: ((bottom - top) / y_stride).clamp(1, MAX_ENTRIES as i32) as usize,
        }
    }

    fn rect(&self, index: usize) -> [f32; 4] {
        let x = self.right - (index / self.rows) as i32 * self.x_stride;
        let y = self.top + (index % self.rows) as i32 * self.y_stride;
        [x - self.width, y, x, y + self.height].map(|value| value as f32)
    }
}

pub(super) struct Actor {
    shared: Rc<Shared>,
    id: EntityId,
    root: Option<AttributeId>,
    atlases: Vec<Atlas>,
    icons: Vec<(usize, u32)>,
    layout: Option<Layout>,
}

impl Actor {
    pub(super) fn new(shared: Rc<Shared>) -> Self {
        Self {
            shared,
            id: EntityId::INVALID,
            root: None,
            atlases: Vec::new(),
            icons: Vec::new(),
            layout: None,
        }
    }
}

impl Entity for Actor {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        let Some(root) = context.attributes else {
            return Ok(false);
        };
        let store = &*context.store;
        let Some(atlases) = store.child(root, "Textures").and_then(|id| store.get(id)) else {
            return Ok(false);
        };
        let Some(layout) = store.child(root, "ShowParam") else {
            return Ok(false);
        };
        if atlases.children().is_empty() {
            return Ok(false);
        }
        self.id = context.id;
        self.root = Some(root);
        self.layout = Some(Layout::read(layout, store));
        for &node in atlases.children().iter().take(MAX_ENTRIES) {
            let name = store.value(node, Some("file")).unwrap_or_default();
            let texture = if name.is_empty() {
                None
            } else {
                load_texture(&self.shared, name)?.map(Rc::new)
            };
            self.atlases.push(Atlas {
                texture,
                columns: store.as_dword(node, Some("horz"), 1),
                rows: store.as_dword(node, Some("vert"), 1),
            });
        }
        if let Some(list) = store
            .lookup_path(root, "PerkList.list")?
            .and_then(|id| store.get(id))
        {
            self.icons.extend(
                list.children()
                    .iter()
                    .take(MAX_ENTRIES)
                    .map(|&node| icon(store, node)),
            );
        }
        Ok(true)
    }

    fn destroy(&mut self, _: &mut EntityDestroy<'_>) -> Result<()> {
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
        match message.long()? {
            47000 => {
                let action = message.string()?.to_owned();
                let entry = icon(context.store, message.attribute()?);
                if action.eq_ignore_ascii_case("add")
                    && !self.icons.contains(&entry)
                    && self.icons.len() < MAX_ENTRIES
                {
                    self.icons.push(entry);
                } else if action.eq_ignore_ascii_case("del") {
                    self.icons.retain(|&value| value != entry);
                }
            }
            47001 => {
                if let Some(node) = self
                    .root
                    .and_then(|root| context.store.child(root, "ShowParam"))
                {
                    self.layout = Some(Layout::read(node, context.store));
                }
            }
            code => bail!("unported native active perk message {code}"),
        }
        Ok(0)
    }

    fn process_stage_checked(&mut self, stage: Stage, _: u32) -> Result<()> {
        let Some(layout) = &self.layout else {
            return Ok(());
        };
        if stage != Stage::Realize || self.icons.is_empty() {
            return Ok(());
        }
        let canvas = self.shared.viewport()?.map(|axis| axis as i32);
        let mut draws = self.shared.draws.borrow_mut();
        let mut entries = self
            .icons
            .iter()
            .take(layout.columns * layout.rows)
            .enumerate()
            .collect::<Vec<_>>();
        entries.sort_by_key(|(_, (atlas, _))| *atlas);
        for (index, &(atlas, picture)) in entries {
            if let Some(atlas) = self.atlases.get(atlas)
                && let Some(uv) = atlas.uv(picture)
                && let Some(texture) = &atlas.texture
            {
                draws.push((
                    self.id,
                    InterfaceDraw::Picture(PictureDraw {
                        texture: texture.clone(),
                        canvas,
                        rect: layout.rect(index),
                        uv,
                        rgba: [255; 4],
                        color: PictureColor::Modulate,
                    }),
                ));
            }
        }
        Ok(())
    }
}

fn icon(store: &AttributeStore, node: AttributeId) -> (usize, u32) {
    (
        store.as_dword(node, Some("texture"), 0) as usize,
        store.as_dword(node, Some("pic_idx"), 0),
    )
}

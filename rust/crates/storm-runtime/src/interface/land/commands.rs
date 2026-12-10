use super::{Action, Land, Shared, float, number, numbers, path, rgba, signs, value};
use anyhow::Result;
use storm_core::{AttributeId, AttributeStore};
use storm_render::interface_text::{Alignment, InterfaceDraw, PictureColor, PictureDraw, TextDraw};

pub(crate) const COMMAND_SELECT: i32 = 32;
pub(crate) const ABILITY_ICONS: i32 = 1024;
const USER_ICONS: i32 = 512;
const MAX_COMMANDS: usize = 128;

struct Atlas {
    name: String,
    columns: i32,
    rows: i32,
}

impl Atlas {
    fn uv(&self, index: i32) -> Option<[f32; 4]> {
        if !(0..self.columns.checked_mul(self.rows)?).contains(&index) {
            return None;
        }
        let [u, v] = [index % self.columns, index / self.columns];
        let scale = [self.columns as f32, self.rows as f32];
        Some([
            u as f32 / scale[0],
            v as f32 / scale[1],
            (u + 1) as f32 / scale[0],
            (v + 1) as f32 / scale[1],
        ])
    }
}

struct Icon {
    atlas: usize,
    normal: i32,
    selected: i32,
    command: String,
    target: i32,
    locator: String,
    note: String,
}

impl Icon {
    fn new(store: &AttributeStore, node: AttributeId, target: Option<usize>) -> Option<Self> {
        let field = |name, default| number(store, Some(node), name, default);
        let text = |name| store.value(node, Some(name)).unwrap_or_default().to_owned();
        let (tex, pic, selected) = if target.is_some() {
            ("tex", "pic", "selpic")
        } else {
            ("texNum", "picNum", "selPicNum")
        };
        Some(Self {
            atlas: usize::try_from(field(tex, -1)).ok()?,
            normal: field(pic, 0),
            selected: field(selected, 0),
            command: text("event"),
            target: target.map_or(0, |index| (index + 1) as i32),
            locator: target.map_or_else(String::new, |_| text("name")),
            note: text("note"),
        })
    }
}

pub(super) struct CommandMenu {
    pub mode: i32,
    pub dirty: bool,
    atlases: Vec<Atlas>,
    icons: Vec<Icon>,
    selection: usize,
    start: usize,
    visible_icons: usize,
    command: String,
}

impl CommandMenu {
    pub(super) fn new(root: Option<AttributeId>, store: &AttributeStore) -> Self {
        let mut menu = Self {
            mode: 0,
            dirty: false,
            atlases: Vec::new(),
            icons: Vec::new(),
            selection: 0,
            start: 0,
            visible_icons: 5,
            command: String::new(),
        };
        if let Some(list) =
            path(store, root, "CommandTextures.list").and_then(|list| store.get(list))
        {
            for &entry in list.children().iter().take(MAX_COMMANDS) {
                let name = value(store, Some(entry), "name")
                    .unwrap_or_default()
                    .to_owned();
                menu.add_texture(
                    name,
                    number(store, Some(entry), "xsize", 1),
                    number(store, Some(entry), "ysize", 1),
                );
            }
        }
        menu
    }

    pub(super) fn add_texture(&mut self, name: String, columns: i32, rows: i32) -> u64 {
        if name.is_empty() || columns <= 0 || rows <= 0 || self.atlases.len() >= MAX_COMMANDS {
            return u64::from(u32::MAX);
        }
        let id = self.atlases.len() as u64;
        self.atlases.push(Atlas {
            name,
            columns,
            rows,
        });
        id
    }

    pub(super) fn set_mode(
        &mut self,
        root: Option<AttributeId>,
        store: &mut AttributeStore,
        mode: i32,
    ) -> Result<()> {
        if let Some(root) = root {
            store.set_dword(root, Some("ComState"), u32::from(mode != 0))?;
        }
        if mode != self.mode {
            self.mode = mode;
            self.selection = 0;
            self.start = 0;
            self.dirty = true;
        }
        if mode == 0 {
            self.command.clear();
        }
        Ok(())
    }

    pub(super) fn refresh(&mut self, root: Option<AttributeId>, store: &AttributeStore) {
        self.icons.clear();
        for (bit, group) in [
            (COMMAND_SELECT, "Commands"),
            (USER_ICONS, "UserIcons"),
            (ABILITY_ICONS, "AbilityIcons"),
        ] {
            if self.mode & bit == 0 {
                continue;
            }
            let Some(nodes) = path(store, root, group).and_then(|node| store.get(node)) else {
                continue;
            };
            for (index, &node) in nodes.children().iter().enumerate().take(MAX_COMMANDS) {
                if number(store, Some(node), "enable", 0) != 0
                    && let Some(icon) = Icon::new(store, node, (bit == USER_ICONS).then_some(index))
                {
                    self.icons.push(icon);
                }
            }
        }
        if let Some(cancel) =
            path(store, root, "Commands.Cancel").and_then(|node| Icon::new(store, node, None))
        {
            self.icons.push(cancel);
        }
        self.icons.retain(|icon| {
            self.atlases
                .get(icon.atlas)
                .is_some_and(|atlas| atlas.uv(icon.normal).is_some())
        });
        self.visible_icons = number(
            store,
            path(store, root, "CommandList"),
            "CommandMaxIconQuantity",
            5,
        )
        .clamp(1, MAX_COMMANDS as i32) as usize;
        self.selection = self.selection.min(self.icons.len().saturating_sub(1));
        self.start = self.start.min(self.selection);
        self.dirty = false;
    }

    pub(super) fn confirm(&mut self) -> Option<Action> {
        let icon = self.icons.get(self.selection)?;
        let has_options = !icon.command.is_empty();
        if has_options {
            self.command.clone_from(&icon.command);
        }
        Some(Action::Select {
            name: self.command.clone(),
            target: icon.target,
            locator: icon.locator.clone(),
            has_options,
        })
    }

    pub(super) fn step(&mut self, amount: isize) -> bool {
        let next = self.selection.saturating_add_signed(amount);
        if next == self.selection || next >= self.icons.len() {
            return false;
        }
        self.selection = next;
        if next < self.start {
            self.start = next;
        } else if next >= self.start + self.visible_icons {
            self.start = next + 1 - self.visible_icons;
        }
        true
    }

    pub(super) fn cancel(&mut self) -> i32 {
        let had_command = !self.command.is_empty();
        self.command.clear();
        self.selection = 0;
        self.start = 0;
        if had_command && self.mode != COMMAND_SELECT {
            COMMAND_SELECT
        } else {
            0
        }
    }
}

pub(super) fn draw(
    land: &mut Land,
    shared: &Shared,
    store: &AttributeStore,
    canvas: [i32; 2],
    draws: &mut Vec<InterfaceDraw>,
) -> Result<()> {
    if land.commands.mode == 0 {
        return Ok(());
    }
    let config = path(store, land.root, "CommandList");
    let sign = path(store, land.root, "ManSign");
    let top = signs::sign_center(store, sign, 0)[1]
        + float(store, sign, "commandlistverticaloffset", -48.0);
    let left = float(store, config, "CommandIconLeft", 120.0);
    let width = float(store, config, "CommandIconWidth", 64.0).max(0.0);
    let height = float(store, config, "CommandIconHeight", 64.0).max(0.0);
    let stride = width + float(store, config, "CommandIconSpace", 8.0);
    let menu = &land.commands;
    let sprites: Vec<_> = menu
        .icons
        .iter()
        .enumerate()
        .skip(menu.start)
        .take(menu.visible_icons)
        .filter_map(|(index, icon)| {
            let atlas = menu.atlases.get(icon.atlas)?;
            let picture = if index == menu.selection {
                icon.selected
            } else {
                icon.normal
            };
            let uv = atlas.uv(picture).or_else(|| atlas.uv(icon.normal))?;
            Some((index - menu.start, atlas.name.clone(), uv))
        })
        .collect();
    for (position, name, uv) in sprites {
        let Some(texture) = land.image(shared, &name)? else {
            continue;
        };
        let x = left + position as f32 * stride;
        draws.push(InterfaceDraw::Picture(PictureDraw {
            texture,
            canvas,
            rect: [x, top, x + width, top + height],
            uv,
            rgba: [255; 4],
            color: PictureColor::Modulate,
        }));
    }
    let note = land
        .commands
        .icons
        .get(land.commands.selection)
        .map(|icon| icon.note.as_str())
        .unwrap_or_default();
    let font_name = value(store, config, "CommandNoteFont").unwrap_or_default();
    if !note.is_empty()
        && !font_name.is_empty()
        && let Some(font) = crate::interface::dialog::load_font(shared, font_name)?
    {
        let offset = numbers(value(store, config, "CommandNoteOffset"), [0.0; 2]);
        draws.push(InterfaceDraw::Text(TextDraw {
            font,
            canvas,
            text: note.to_owned(),
            position: [(left + offset[0]) as i32, (top + offset[1]) as i32],
            vertical_anchor: None,
            alignment: Alignment::Left,
            shadow: true,
            scale: float(store, config, "CommandNoteScale", 1.0).clamp(0.0, 16.0),
            rgba: rgba(number(store, config, "CommandNoteColor", -1)),
        }));
    }
    Ok(())
}

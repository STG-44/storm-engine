use super::{Land, MAX_IMAGES, MAX_SLOTS, Shared, float, number, numbers, path, rgba, value};
use anyhow::Result;
use storm_core::{AttributeId, AttributeStore};
use storm_render::interface_text::{Alignment, InterfaceDraw, PictureColor, PictureDraw, TextDraw};

pub(super) const FULL_UV: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const NEUTRAL: i32 = 0xff80_8080_u32 as i32;

pub(super) fn slots(store: &AttributeStore, root: Option<AttributeId>) -> Vec<AttributeId> {
    let Some(icons) = path(store, root, "data.icons") else {
        return Vec::new();
    };
    (0..MAX_SLOTS)
        .filter_map(|index| store.child(icons, &format!("id{index}")))
        .collect()
}

pub(super) fn sign_center(
    store: &AttributeStore,
    sign: Option<AttributeId>,
    slot: usize,
) -> [f32; 2] {
    let [_, height] = numbers(value(store, sign, "backiconsize"), [128.0; 2]);
    let center = value(store, sign, &format!("iconoffset{}", slot + 1));
    numbers(center, [20.0, 20.0 + (height + 10.0) * slot as f32])
}

#[derive(Default)]
pub(super) struct Alarm {
    phase: f32,
    falling: bool,
}

impl Alarm {
    fn tint(&mut self, store: &AttributeStore, sign: Option<AttributeId>, delta: u32) -> [u8; 4] {
        let seconds = delta as f32 * 0.001;
        if self.falling {
            let duration = float(store, sign, "alarmdowntime", 1.5).max(0.001);
            self.phase = (self.phase - seconds / duration).max(0.0);
            self.falling = self.phase > 0.0;
        } else {
            let duration = float(store, sign, "alarmuptime", 0.5).max(0.001);
            self.phase = (self.phase + seconds / duration).min(1.0);
            self.falling = self.phase >= 1.0;
        }
        let low = rgba(number(store, sign, "alarmlowcolor", 0x40a8_1c1c));
        let high = rgba(number(
            store,
            sign,
            "alarmhighcolor",
            0xffa8_1c1c_u32 as i32,
        ));
        std::array::from_fn(|i| {
            (f32::from(low[i]) + self.phase * (f32::from(high[i]) - f32::from(low[i]))) as u8
        })
    }
}

struct Picture<'a> {
    name: &'a str,
    uv: [f32; 4],
    offset: [f32; 2],
    size: [f32; 2],
    rgba: [u8; 4],
}

impl<'a> Picture<'a> {
    fn load(
        store: &'a AttributeStore,
        sign: Option<AttributeId>,
        texture: &str,
        attributes: &str,
        tint: i32,
        default_size: [f32; 2],
    ) -> Self {
        Self {
            name: value(store, sign, texture).unwrap_or_default(),
            uv: numbers(value(store, sign, &format!("{attributes}uv")), FULL_UV),
            offset: numbers(value(store, sign, &format!("{attributes}offset")), [0.0; 2]),
            size: numbers(
                value(store, sign, &format!("{attributes}iconsize")),
                default_size,
            ),
            rgba: rgba(tint),
        }
    }

    fn draw(
        &self,
        land: &mut Land,
        shared: &Shared,
        canvas: [i32; 2],
        center: [f32; 2],
        crop: [f32; 4],
    ) -> Result<Option<InterfaceDraw>> {
        let [width, height] = self.size;
        if width <= 0.0 || height <= 0.0 || self.rgba[3] == 0 {
            return Ok(None);
        }
        let Some(texture) = land.image(shared, self.name)? else {
            return Ok(None);
        };
        let left = center[0] + self.offset[0] - width * 0.5;
        let top = center[1] + self.offset[1] - height * 0.5;
        let uv_width = self.uv[2] - self.uv[0];
        let uv_height = self.uv[3] - self.uv[1];
        Ok(Some(InterfaceDraw::Picture(PictureDraw {
            texture,
            canvas,
            rect: [
                left + width * crop[0],
                top + height * crop[1],
                left + width * crop[2],
                top + height * crop[3],
            ],
            uv: [
                self.uv[0] + uv_width * crop[0],
                self.uv[1] + uv_height * crop[1],
                self.uv[0] + uv_width * crop[2],
                self.uv[1] + uv_height * crop[3],
            ],
            rgba: self.rgba,
            color: PictureColor::Modulate,
        })))
    }
}

pub(super) fn draw(
    land: &mut Land,
    shared: &Shared,
    store: &AttributeStore,
    canvas: [i32; 2],
    delta: u32,
) -> Result<Vec<InterfaceDraw>> {
    let sign = path(store, land.root, "ManSign");
    let tint = |name| number(store, sign, name, NEUTRAL);
    let portrait_offset = numbers(value(store, sign, "manfaceoffset"), [0.0; 2]);
    let portrait_size = numbers(value(store, sign, "manfaceiconsize"), [64.0; 2]);
    let background = Picture::load(
        store,
        sign,
        "backtexturename",
        "back",
        tint("backcolor"),
        [128.0; 2],
    );
    let health = Picture::load(
        store,
        sign,
        "manstatetexturename",
        "manhp",
        tint("manstatecolor"),
        [128.0; 2],
    );
    let mut energy = Picture::load(
        store,
        sign,
        "manstatetexturename",
        "manenergy",
        tint("manstatecolor"),
        [128.0; 2],
    );
    energy.uv = numbers(value(store, sign, "manenegryuv"), energy.uv);
    energy.offset = numbers(value(store, sign, "manenegryoffset"), energy.offset);
    let charge_background = Picture::load(
        store,
        sign,
        "gunchargetexturename",
        "guncharge",
        tint("gunchargebackcolor"),
        [128.0; 2],
    );
    let charge = Picture::load(
        store,
        sign,
        "gunchargetexturename",
        "guncharge",
        tint("gunchargecolor"),
        [128.0; 2],
    );
    let reload = Picture::load(
        store,
        sign,
        "gunreloadtexturename",
        "gunreload",
        tint("gunreloadbackcolor"),
        [0.0; 2],
    );
    let charge_levels = numbers(value(store, sign, "gunchargeprogress"), [0.0; 16]);
    let mut draws = Vec::new();
    let icons = slots(store, land.root);
    for (slot, icon) in icons.iter().copied().enumerate() {
        let center = sign_center(store, sign, slot);
        let portrait = Picture {
            name: store.value(icon, Some("texture")).unwrap_or_default(),
            uv: numbers(store.value(icon, Some("uv")), FULL_UV),
            offset: portrait_offset,
            size: portrait_size,
            rgba: rgba(tint("manfacecolor")),
        };
        draws.extend(portrait.draw(land, shared, canvas, center, FULL_UV)?);
        let fraction = float(store, Some(icon), "gunprogress", 0.0).clamp(0.0, 1.0);
        draws.extend(reload.draw(land, shared, canvas, center, [0.0, 0.0, fraction, 1.0])?);
        draws.extend(background.draw(land, shared, canvas, center, FULL_UV)?);
        if slot == 0 && number(store, path(store, land.root, "data"), "alarm", 0) != 0 {
            let mut alarm = Picture::load(
                store,
                sign,
                "alarmtexturename",
                "alarm",
                NEUTRAL,
                [128.0; 2],
            );
            alarm.rgba = land.alarm.tint(store, sign, delta);
            draws.extend(alarm.draw(land, shared, canvas, center, FULL_UV)?);
        }
        for (picture, progress) in [(&health, "health"), (&energy, "energy")] {
            let fraction = float(store, Some(icon), progress, 0.0).clamp(0.0, 1.0);
            draws.extend(picture.draw(
                land,
                shared,
                canvas,
                center,
                [0.0, 1.0 - fraction, 1.0, 1.0],
            )?);
        }
        for (picture, field) in [(&charge_background, "shootMax"), (&charge, "shootCur")] {
            let index = number(store, Some(icon), field, 0) as usize;
            let fraction = charge_levels
                .get(index)
                .copied()
                .unwrap_or_default()
                .clamp(0.0, 1.0);
            draws.extend(picture.draw(land, shared, canvas, center, [0.0, 0.0, fraction, 1.0])?);
        }
    }
    if let Some(images) = path(store, land.root, "imageslist").and_then(|node| store.get(node)) {
        for &image in images.children().iter().take(MAX_IMAGES) {
            let Some(texture) = land.image(
                shared,
                store.value(image, Some("texture")).unwrap_or_default(),
            )?
            else {
                continue;
            };
            draws.push(InterfaceDraw::Picture(PictureDraw {
                texture,
                canvas,
                rect: numbers(store.value(image, Some("pos")), [0.0; 4]),
                uv: numbers(store.value(image, Some("uv")), FULL_UV),
                rgba: rgba(number(store, Some(image), "color", -1)),
                color: PictureColor::Modulate,
            }));
        }
    }
    if let Some(texts) = path(store, land.root, "textinfo").and_then(|node| store.get(node)) {
        for &node in texts.children().iter().take(MAX_IMAGES) {
            let text = store.value(node, Some("text")).unwrap_or_default();
            let font = store.value(node, Some("font")).unwrap_or_default();
            if text.is_empty() || font.is_empty() {
                continue;
            }
            if let Some(font) = crate::interface::dialog::load_font(shared, font)? {
                let pos = store.child(node, "pos");
                let alignment = match store.value(node, Some("align")) {
                    Some("left") => Alignment::Left,
                    Some("right") => Alignment::Right,
                    _ => Alignment::Center,
                };
                draws.push(InterfaceDraw::Text(TextDraw {
                    font,
                    text: text.to_owned(),
                    canvas,
                    position: [number(store, pos, "x", 0), number(store, pos, "y", 0)],
                    vertical_anchor: None,
                    scale: float(store, Some(node), "scale", 1.0).clamp(0.0, 16.0),
                    alignment,
                    shadow: number(store, Some(node), "shadow", 0) != 0,
                    rgba: rgba(number(store, Some(node), "color", -1)),
                }));
            }
        }
    }
    Ok(draws)
}

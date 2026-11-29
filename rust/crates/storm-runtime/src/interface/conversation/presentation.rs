use super::Session;
use crate::{
    config::{ini_field, ini_integer},
    interface::{
        Shared,
        dialog::{color, decode, load_font, nodes::wrap},
        load_texture,
    },
};
use anyhow::Result;
use std::rc::Rc;
use storm_formats::texture::Texture;
use storm_render::interface_text::{
    Alignment, BitmapFont, InterfaceDraw, PictureColor, PictureDraw, TextDraw,
};

const FULL_UV: [f32; 4] = [0.0, 0.0, 1.0, 1.0];
const WHITE: [u8; 4] = [255; 4];

struct Style {
    font: Option<Rc<BitmapFont>>,
    tint: [u8; 4],
    scale: f32,
}

impl Style {
    fn line_height(&self, y_scale: f32) -> f32 {
        let height = self
            .font
            .as_ref()
            .map_or(20.0, |font| font.height as f32 * font.pc_scale);
        (height * self.scale * y_scale).trunc().max(1.0)
    }

    fn width(&self, text: &str, y_scale: f32) -> i32 {
        let width = self.font.as_ref().map_or_else(
            || (text.chars().count() * 9) as i32,
            |font| font.text_width(text),
        );
        (width as f32 * self.scale * y_scale).trunc() as i32
    }

    fn lines(&self, text: &str, viewport: Viewport, width: f32) -> Vec<String> {
        wrap::lines(text, width.max(1.0) as i32, |span| {
            self.width(span, viewport.scale[1])
        })
    }

    fn text(
        &self,
        text: &str,
        viewport: Viewport,
        at: [f32; 2],
        tint: [u8; 4],
    ) -> Option<InterfaceDraw> {
        let font = self.font.as_ref()?.clone();
        if text.is_empty() {
            return None;
        }
        Some(InterfaceDraw::Text(TextDraw {
            font,
            text: text.to_owned(),
            canvas: viewport.canvas,
            position: at.map(|axis| axis as i32),
            vertical_anchor: None,
            scale: (self.scale * viewport.scale[1]).clamp(0.0, 16.0),
            alignment: Alignment::Left,
            shadow: true,
            rgba: tint,
        }))
    }
}

#[derive(Clone, Copy)]
struct Viewport {
    canvas: [i32; 2],
    scale: [f32; 2],
    translate: [f32; 2],
}

pub(super) struct Presentation {
    texture: Option<Rc<Texture>>,
    base: [f32; 2],
    offset: [f32; 2],
    outer: [f32; 4],
    borders: [f32; 4],
    background_uv: [[f32; 4]; 9],
    name_uv: [[f32; 4]; 3],
    name_size: [f32; 3],
    name_offset: [f32; 2],
    name_text_offset: [f32; 2],
    divider_uv: [f32; 4],
    divider_height: f32,
    divider_offset: f32,
    arrow_uv: [[[f32; 4]; 2]; 2],
    arrow_size: [f32; 2],
    arrow_offset: [f32; 3],
    speech: Style,
    response: Style,
    name: Style,
    selected: [u8; 4],
    speech_lines: usize,
    response_lines: usize,
}

impl Presentation {
    pub(super) fn load(shared: &Shared) -> Result<Self> {
        let ini = shared
            .game
            .read_optional("resource/ini/dialog.ini", 128 * 1024)?
            .map(|bytes| decode(&bytes))
            .transpose()?
            .unwrap_or_default();
        let back = |key| ini_field(&ini, "BACKPARAM", key);
        let dialog = |key| ini_field(&ini, "DIALOG", key);
        let button = |key| ini_field(&ini, "BUTTON", key);
        let style = |font, scale, tint, default_font, default_tint| -> Result<Style> {
            Ok(Style {
                font: load_font(shared, dialog(font).unwrap_or(default_font))?,
                tint: tint_value(dialog(tint), default_tint),
                scale: scalar(dialog(scale), 1.0).clamp(0.0, 16.0),
            })
        };
        let texture = back("texture").unwrap_or("dialog/interface.tga");
        let base = fields(back("baseScreenSize"), [800.0, 600.0]);
        Ok(Self {
            texture: load_texture(shared, texture)?.map(Rc::new),
            base: base.map(|axis| axis.max(1.0)),
            offset: fields(back("baseScreenOffset"), [0.0; 2]),
            outer: fields(back("backPosition"), [40.0, 540.0, 760.0, 580.0]),
            borders: fields(back("backBorderOffset"), [6.0; 4]),
            background_uv: [
                "uvLeftTop",
                "uvTop",
                "uvRightTop",
                "uvLeft",
                "uvCenter",
                "uvRight",
                "uvLeftBottom",
                "uvBottom",
                "uvRightBottom",
            ]
            .map(|key| fields(back(key), FULL_UV)),
            name_uv: ["uvChrNameLeft", "uvChrNameCenter", "uvChrNameRight"]
                .map(|key| fields(back(key), FULL_UV)),
            name_size: [
                scalar(back("ChrNameLeftWidth"), 16.0),
                scalar(back("ChrNameHeight"), 32.0),
                scalar(back("ChrNameRightWidth"), 16.0),
            ],
            name_offset: fields(back("chrNameOffset"), [0.0, -32.0]),
            name_text_offset: fields(dialog("charnameoffset"), [6.0, -26.0]),
            divider_uv: fields(back("uvDivider"), FULL_UV),
            divider_height: scalar(back("dividerHeight"), 8.0),
            divider_offset: scalar(back("dividerOffsetX"), 8.0),
            arrow_uv: [["uvUpNormal", "uvUpLight"], ["uvDownNormal", "uvDownLight"]]
                .map(|keys| keys.map(|key| fields(button(key), FULL_UV))),
            arrow_size: fields(button("buttonSize"), [0.0; 2]),
            arrow_offset: ["rightoffset", "topoffset", "bottomoffset"]
                .map(|key| scalar(button(key), 0.0)),
            speech: style(
                "mainfont",
                "mainFontScale",
                "mainFontColor",
                "DIALOG2",
                [210, 227, 227, 255],
            )?,
            response: style(
                "subfont",
                "subFontScale",
                "subFontColor",
                "DIALOG3",
                [128, 128, 128, 255],
            )?,
            name: style(
                "charnamefont",
                "charnamescale",
                "charnamecolor",
                "DIALOG2",
                WHITE,
            )?,
            selected: tint_value(dialog("subFontColorSelect"), WHITE),
            speech_lines: limit(dialog("maxtextlines")),
            response_lines: limit(dialog("maxlinkslines")),
        })
    }

    fn viewport(&self, canvas: [i32; 2]) -> Viewport {
        let basis: [f32; 2] =
            std::array::from_fn(|axis| (self.base[axis] + self.offset[axis]).max(1.0));
        Viewport {
            canvas,
            scale: std::array::from_fn(|axis| canvas[axis] as f32 / basis[axis]),
            translate: std::array::from_fn(|axis| self.offset[axis] / basis[axis]),
        }
    }

    pub(super) fn pages(&self, text: &str, canvas: [i32; 2]) -> Vec<Vec<String>> {
        if text.is_empty() {
            return Vec::new();
        }
        let viewport = self.viewport(canvas);
        let width = self.content_width(viewport) - 40.0;
        let normalized = text.replace("\\N", "\\n");
        let mut blocks = normalized.split("\\n").peekable();
        let mut pages = Vec::new();
        while let Some(block) = blocks.next() {
            let block = if blocks.peek().is_some() {
                format!("{block}...")
            } else {
                block.to_owned()
            };
            pages.extend(
                self.speech
                    .lines(&block, viewport, width)
                    .chunks(self.speech_lines)
                    .map(<[String]>::to_vec),
            );
        }
        pages
    }

    fn content_width(&self, viewport: Viewport) -> f32 {
        (self.outer[2] - self.outer[0] - self.borders[0] - self.borders[2] - 8.0)
            * viewport.scale[0]
    }

    pub(super) fn draw(&self, session: &Session, canvas: [i32; 2]) -> Vec<InterfaceDraw> {
        let mut draws = Vec::new();
        let viewport = self.viewport(canvas);
        let [sx, sy] = viewport.scale;
        let [dx, dy] = viewport.translate;
        let pages = self.pages(&session.text, canvas);
        let rows = pages
            .get(session.page)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let content_x = (self.outer[0] + self.borders[0] + 4.0) * sx + dx;
        let combined_width = self.content_width(viewport);
        let responses = if session.page + 1 >= pages.len() {
            let width = combined_width - 2.0 * (content_x + 20.0);
            session
                .links
                .iter()
                .enumerate()
                .flat_map(|(i, link)| {
                    self.response
                        .lines(&link.text, viewport, width)
                        .into_iter()
                        .map(move |line| (i, line))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let selected_last = responses
            .iter()
            .rposition(|(i, _)| *i == session.selected)
            .unwrap_or(0);
        let offset = (selected_last + 1).saturating_sub(self.response_lines);
        let shown = responses
            .iter()
            .skip(offset)
            .take(self.response_lines)
            .collect::<Vec<_>>();
        let divider = if shown.is_empty() {
            0.0
        } else {
            self.divider_height * sy
        };
        let speech_height = self.speech.line_height(sy);
        let response_height = (self.response.line_height(sy) * 0.9).trunc().max(1.0);
        let total_height =
            rows.len() as f32 * speech_height + shown.len() as f32 * response_height + divider;
        let bottom = self.outer[3] * sy + dy;
        let bottom_inner = bottom - self.borders[3] * sy;
        let text_y = bottom_inner - total_height - 12.0 * sy;
        let top_inner = text_y - 12.0 * sy;
        let xs = [
            self.outer[0] * sx + dx,
            (self.outer[0] + self.borders[0]) * sx + dx,
            (self.outer[2] - self.borders[2]) * sx + dx,
            self.outer[2] * sx + dx,
        ];
        let ys = [
            top_inner - self.borders[1] * sy,
            top_inner,
            bottom_inner,
            bottom,
        ];
        for (row, vertical) in ys.windows(2).enumerate() {
            for (col, horizontal) in xs.windows(2).enumerate() {
                self.picture(
                    &mut draws,
                    canvas,
                    [horizontal[0], vertical[0], horizontal[1], vertical[1]],
                    self.background_uv[row * 3 + col],
                );
            }
        }
        let name_x = xs[0] + self.name_offset[0] * sx;
        let name_y = ys[0] + self.name_offset[1] * sy;
        let widths = [
            self.name_size[0] * sx,
            self.name.width(&session.speaker, sy) as f32 + 4.0,
            self.name_size[2] * sx,
        ];
        let mut x = name_x;
        if !session.speaker.is_empty() {
            for (width, uv) in widths.into_iter().zip(self.name_uv) {
                self.picture(
                    &mut draws,
                    canvas,
                    [x, name_y, x + width, name_y + self.name_size[1] * sy],
                    uv,
                );
                x += width;
            }
        }
        let separator_y = text_y + rows.len() as f32 * speech_height;
        if divider > 0.0 {
            let inset = self.divider_offset * sx;
            self.picture(
                &mut draws,
                canvas,
                [
                    xs[1] + inset,
                    separator_y,
                    xs[2] - inset,
                    separator_y + divider,
                ],
                self.divider_uv,
            );
        }
        let has_up = session.page > 0 || offset > 0;
        let has_down = session.page + 1 < pages.len() || offset + shown.len() < responses.len();
        let [arrow_w, arrow_h] = [self.arrow_size[0] * sx, self.arrow_size[1] * sy];
        let arrow_right = xs[2] - self.arrow_offset[0] * sx;
        for (show, uv, arrow_y) in [
            (
                has_up,
                self.arrow_uv[0][0],
                ys[1] + self.arrow_offset[1] * sy,
            ),
            (
                has_down,
                self.arrow_uv[1][0],
                ys[2] - self.arrow_offset[2] * sy - arrow_h,
            ),
        ] {
            if show && arrow_w > 0.0 && arrow_h > 0.0 {
                self.picture(
                    &mut draws,
                    canvas,
                    [
                        arrow_right - arrow_w,
                        arrow_y,
                        arrow_right,
                        arrow_y + arrow_h,
                    ],
                    uv,
                );
            }
        }
        draws.extend(self.name.text(
            &session.speaker,
            viewport,
            [
                xs[0] + self.name_text_offset[0] * sx,
                ys[0] + self.name_text_offset[1] * sy,
            ],
            self.name.tint,
        ));
        for (index, row) in rows.iter().enumerate() {
            draws.extend(self.speech.text(
                row,
                viewport,
                [content_x + 20.0, text_y + index as f32 * speech_height],
                self.speech.tint,
            ));
        }
        for (index, (link, row)) in shown.into_iter().enumerate() {
            let tint = if *link == session.selected {
                self.selected
            } else {
                self.response.tint
            };
            draws.extend(self.response.text(
                row,
                viewport,
                [
                    content_x + 20.0,
                    separator_y + divider + index as f32 * response_height,
                ],
                tint,
            ));
        }
        draws
    }

    fn picture(
        &self,
        draws: &mut Vec<InterfaceDraw>,
        canvas: [i32; 2],
        rect: [f32; 4],
        uv: [f32; 4],
    ) {
        if let Some(texture) = &self.texture {
            draws.push(InterfaceDraw::Picture(PictureDraw {
                texture: texture.clone(),
                canvas,
                rect,
                uv,
                rgba: WHITE,
                color: PictureColor::Modulate,
            }));
        }
    }
}

fn fields<const N: usize>(text: Option<&str>, mut fallback: [f32; N]) -> [f32; N] {
    for (field, output) in text
        .into_iter()
        .flat_map(|value| value.split(','))
        .zip(&mut fallback)
    {
        *output = scalar(Some(field), *output);
    }
    fallback
}

fn scalar(text: Option<&str>, fallback: f32) -> f32 {
    text.and_then(|value| value.split(';').next())
        .and_then(|value| value.trim().parse::<f32>().ok())
        .filter(|value| value.is_finite())
        .map_or(fallback, |value| value.clamp(-100_000.0, 100_000.0))
}

fn tint_value(text: Option<&str>, fallback: [u8; 4]) -> [u8; 4] {
    text.and_then(|value| ini_integer(value).ok())
        .map_or(fallback, color)
}

fn limit(text: Option<&str>) -> usize {
    text.and_then(|value| ini_integer(value).ok())
        .unwrap_or(5)
        .clamp(1, 32) as usize
}

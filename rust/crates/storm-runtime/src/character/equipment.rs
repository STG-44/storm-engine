use super::{Models, Playback, pose_matrix};
use crate::model::DrawPart;
use anyhow::Result;
use storm_core::{EntityId, EntityManager, EntityMessage};
use storm_formats::geometry::Geometry;

pub(super) const GUN: usize = 2;
const MAX_TIED_ITEMS: usize = 10;
const MOUNTS: [[&str; 2]; 3] = [
    ["Saber_belt", "Saber_hand"],
    ["sabergun_belt", "sabergun_hand"],
    ["gun_belt", "gun_hand"],
];
pub(super) type Socket = ([f32; 16], usize);

pub(super) fn weapon_sockets(geometry: &Geometry) -> [[Option<Socket>; 2]; 3] {
    MOUNTS.map(|mounts| mounts.map(|mount| geometry.attachment(mount)))
}

#[derive(Default)]
pub(super) struct Equipment {
    models: [Option<EntityId>; 3],
    tied: [Option<TiedItem>; MAX_TIED_ITEMS],
    sabers_in_hand: bool,
    gun_in_hand: bool,
}

#[derive(Clone, Copy)]
struct TiedItem {
    index: i32,
    model: EntityId,
    socket: Option<Socket>,
}

impl Equipment {
    pub(super) fn set(
        &mut self,
        models: &Models,
        context: &mut EntityMessage<'_>,
        slot: usize,
        name: &str,
    ) -> Result<bool> {
        let Some(item) = self.models.get_mut(slot) else {
            return Ok(false);
        };
        if let Some(old) = item.take() {
            context.manager.erase(old);
        }
        *item = load_item_model(models, context, name)?;
        Ok(true)
    }

    pub(super) fn tie(
        &mut self,
        models: &Models,
        context: &mut EntityMessage<'_>,
        index: i32,
        name: &str,
        socket: Option<Socket>,
    ) -> Result<()> {
        if index < 0 || self.tied.iter().flatten().any(|item| item.index == index) {
            return Ok(());
        }
        if let Some(slot) = self.tied.iter_mut().find(|slot| slot.is_none())
            && let Some(model) = load_item_model(models, context, name)?
        {
            *slot = Some(TiedItem {
                index,
                model,
                socket,
            });
        }
        Ok(())
    }

    pub(super) fn untie(&mut self, entities: &mut EntityManager, index: i32) {
        if let Some(item) = self
            .tied
            .iter_mut()
            .find(|slot| slot.is_some_and(|item| item.index == index))
            .and_then(Option::take)
        {
            entities.erase(item.model);
        }
    }

    pub(super) fn clear_tied(&mut self, entities: &mut EntityManager) {
        for item in self.tied.iter_mut().filter_map(Option::take) {
            entities.erase(item.model);
        }
    }

    pub(super) fn saber_equipped(&self) -> bool {
        self.models[..GUN].iter().any(Option::is_some)
    }

    pub(super) fn draw_sabers(&mut self, in_hand: bool) {
        self.sabers_in_hand = in_hand;
    }

    pub(super) fn draw_gun(&mut self, in_hand: bool) {
        self.gun_in_hand = in_hand;
    }

    pub(super) fn clear(&mut self, entities: &mut EntityManager) {
        for id in self.models.iter_mut().filter_map(Option::take) {
            entities.erase(id);
        }
        self.clear_tied(entities);
    }

    pub(super) fn realize(
        &self,
        models: &Models,
        playback: &Playback,
        pose: super::Pose,
    ) -> Result<()> {
        if self.models.iter().all(Option::is_none) && self.tied.iter().all(Option::is_none) {
            return Ok(());
        }
        let attachments: [(Option<EntityId>, Option<Socket>); MOUNTS.len() + MAX_TIED_ITEMS] =
            std::array::from_fn(|slot| {
                if let Some(id) = self.models.get(slot).copied() {
                    let drawn = usize::from(if slot == GUN {
                        self.gun_in_hand
                    } else {
                        self.sabers_in_hand
                    });
                    (id, id.and(playback.sockets[slot][drawn]))
                } else {
                    self.tied[slot - MOUNTS.len()]
                        .map_or((None, None), |item| (Some(item.model), item.socket))
                }
            });
        let matrices = playback.source.skinning().attachment_matrices(
            playback.frame(),
            pose_matrix(pose),
            attachments.map(|(_, socket)| socket),
        );
        for (slot, ((id, _), matrix)) in attachments.into_iter().zip(matrices).enumerate() {
            if let (Some(id), Some(matrix)) = (id, matrix)
                && let Some(mut draw) = models.loaded(id)?
            {
                draw.matrix = matrix;
                draw.part = if slot < MOUNTS.len() {
                    DrawPart::Character
                } else {
                    DrawPart::CharacterItem
                };
                models.queue_draw(draw)?;
            }
        }
        Ok(())
    }
}

fn load_item_model(
    models: &Models,
    context: &mut EntityMessage<'_>,
    name: &str,
) -> Result<Option<EntityId>> {
    if name.is_empty() {
        return Ok(None);
    }
    let (path, asset) = match models.load_geometry(&format!("Ammo/{name}"), "ammo/") {
        Ok(model) => model,
        Err(error) => {
            eprintln!("Character equipment {name}: {error:#}");
            return Ok(None);
        }
    };
    let id = context.manager.create("MODELR", context.store, None)?;
    if let Err(error) = models.set_asset(id, asset, Some(path)) {
        context.manager.erase(id);
        return Err(error);
    }
    Ok(Some(id))
}

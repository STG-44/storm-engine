use super::{Models, Playback, pose_matrix};
use crate::model::DrawPart;
use anyhow::Result;
use storm_core::{EntityId, EntityManager, EntityMessage};
use storm_formats::geometry::Geometry;

pub(super) const GUN: usize = 2;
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
    sabers_in_hand: bool,
    gun_in_hand: bool,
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
        if name.is_empty() {
            return Ok(true);
        }
        let (path, asset) = match models.load_geometry(&format!("Ammo/{name}"), "ammo/") {
            Ok(model) => model,
            Err(error) => {
                eprintln!("Character equipment {name}: {error:#}");
                return Ok(true);
            }
        };
        let id = context.manager.create("MODELR", context.store, None)?;
        if let Err(error) = models.set_asset(id, asset, Some(path)) {
            context.manager.erase(id);
            return Err(error);
        }
        *item = Some(id);
        Ok(true)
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
    }

    pub(super) fn realize(
        &self,
        models: &Models,
        playback: &Playback,
        pose: super::Pose,
    ) -> Result<()> {
        if self.models.iter().all(Option::is_none) {
            return Ok(());
        }
        let sockets: [Option<Socket>; 3] = std::array::from_fn(|slot| {
            let drawn = usize::from(if slot == GUN {
                self.gun_in_hand
            } else {
                self.sabers_in_hand
            });
            self.models[slot].and(playback.sockets[slot][drawn])
        });
        let matrices = playback.source.skinning().attachment_matrices(
            playback.frame(),
            pose_matrix(pose),
            sockets,
        );
        for (id, matrix) in self.models.into_iter().zip(matrices) {
            if let (Some(id), Some(matrix)) = (id, matrix)
                && let Some(mut draw) = models.loaded(id)?
            {
                draw.matrix = matrix;
                draw.part = DrawPart::Character;
                models.queue_draw(draw)?;
            }
        }
        Ok(())
    }
}

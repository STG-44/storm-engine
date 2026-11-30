//! Location queries used by the original character AI scripts.
use super::{Actor, CharacterView, HEIGHT, radius};
use anyhow::Result;
use glam::{Vec2, Vec3};
use storm_core::{EntityId, EntityMessage, Message, ScriptScalar};

impl Actor {
    pub(super) fn find_near_characters(
        &self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<()> {
        let results = message.script_variable()?;
        let count = message.script_variable()?;
        let search_radius = message.float()?;
        let vertical_angle = message.float()?;
        let horizontal_angle = message.float()?;
        let near_plane = message.float()?;
        let check_visibility = message.long()? != 0;
        let sort = message.long()? != 0;
        if search_radius < 0.0 {
            return count.set(ScriptScalar::Int(0));
        }

        let height_range = if vertical_angle > 0.0 {
            (vertical_angle.to_radians() * 0.5).sin().clamp(0.0, 1.0)
        } else {
            1.0
        };
        let (edge_sin, edge_cos) = (horizontal_angle.to_radians() * 0.5).sin_cos();
        let (sin, cos) = self.pose.angle.sin_cos();
        let forward = Vec2::new(sin, cos);
        let right = Vec2::new(cos, -sin);
        let position = Vec3::from_array(self.pose.position);
        let roster = self.characters.roster();
        let mut found = self
            .characters
            .location_actors(self.location)
            .unwrap_or_default()
            .into_iter()
            .filter(|id| *id != self.id && context.manager.is_valid(*id))
            .filter_map(|id| {
                let target = roster.get(&id.raw())?;
                let offset = Vec3::from_array(target.pose.position) - position;
                let horizontal = Vec2::new(offset.x, offset.z);
                let squared_distance = horizontal.length_squared();
                let dy = HEIGHT * 0.5 - offset.y;
                let vertical_gap = 0.0_f32.max(-dy).max(dy - HEIGHT);
                if squared_distance > search_radius * search_radius
                    || vertical_gap * vertical_gap > squared_distance * height_range * height_range
                {
                    return None;
                }
                if horizontal_angle > 0.0 && squared_distance > 1.0 {
                    let target_radius = radius(target.fighting);
                    let ahead = horizontal.dot(forward);
                    let side = horizontal.dot(right);
                    if (side * edge_cos).abs() > ahead * edge_sin + target_radius
                        || ahead < near_plane
                    {
                        return None;
                    }
                }
                Some((id, target, squared_distance, [offset.x, dy, offset.z]))
            })
            .collect::<Vec<_>>();
        if sort {
            found.sort_by(|a, b| a.2.total_cmp(&b.2));
        }
        if found.len() > results.elements()? {
            results.resize(i32::try_from(found.len())?, context.store)?;
        }

        let mut visible = 0;
        for (slot, (id, target, squared_distance, [dx, dy, dz])) in found.into_iter().enumerate() {
            let Some(root) = context.manager.attribute_root(id) else {
                continue;
            };
            if check_visibility && !self.can_see(target) {
                continue;
            }
            let index = context.store.value(root, Some("index")).map(str::to_owned);
            // The original preserves the candidate's slot when visibility rejects a neighbor.
            let result = results
                .element(i32::try_from(slot)?)?
                .attributes(context.store)?;
            context
                .store
                .set_attribute(result, "index", index.as_deref())?;
            for (field, value) in [
                ("dist", squared_distance.sqrt()),
                ("dx", dx),
                ("dy", dy),
                ("dz", dz),
            ] {
                context
                    .store
                    .set_attribute(result, field, Some(&format!("{value:.6}")))?;
            }
            visible += 1;
        }
        count.set(ScriptScalar::Int(visible))
    }

    pub(super) fn can_see(&self, target: &CharacterView) -> bool {
        if target.location != self.location {
            return false;
        }
        let eye = Vec3::from_array(self.pose.position) + Vec3::Y * (HEIGHT * 0.9);
        let (sin, cos) = target.pose.angle.sin_cos();
        let side = Vec3::new(cos, 0.0, -sin) * 0.3;
        let base = Vec3::from_array(target.pose.position);
        let offset = Vec3::Y * (HEIGHT * 0.8);
        [
            Vec3::Y * (HEIGHT * 0.97),
            Vec3::Y * (HEIGHT * 0.67),
            Vec3::Y * (HEIGHT * 0.37),
            offset + side,
            offset - side,
        ]
        .into_iter()
        .any(|offset| {
            self.collisions
                .trace(self.location, eye.to_array(), (base + offset).to_array())
                .is_none_or(|fraction| fraction >= 1.0)
        })
    }

    pub(super) fn forward_locator<'a>(
        &self,
        context: &'a EntityMessage<'_>,
        group: &str,
    ) -> Option<&'a str> {
        let store = &context.store;
        let locators = store.get(self.locator_group(context, group)?)?.children();
        let [x, _, z] = self.pose.position;
        let (sin, cos) = self.pose.angle.sin_cos();
        let facing = Vec2::new(sin, cos);
        let position =
            |locator| ["x", "y", "z"].map(|axis| store.as_float(locator, Some(axis), 0.0));
        let occupied = |point| {
            self.characters
                .occupied(self.location, EntityId::INVALID, point, context.manager)
        };
        let select = |skip_occupied| {
            let mut best = None;
            for (slot, locator) in locators.iter().copied().enumerate() {
                let point = position(locator);
                let direction = Vec2::new(point[0] - x, point[2] - z);
                if direction == Vec2::ZERO || skip_occupied && occupied(point) {
                    continue;
                }
                let alignment = direction.normalize().dot(facing);
                // The native selector replaces slot zero with the next eligible locator.
                if best.is_none_or(|(index, score, _)| index == 0 || alignment > score) {
                    best = Some((slot, alignment, locator));
                }
            }
            best.map(|(_, _, locator)| locator)
        };
        let mut locator = select(false)?;
        if occupied(position(locator)) {
            locator = select(true)?;
        }
        store.name(locator)
    }
}

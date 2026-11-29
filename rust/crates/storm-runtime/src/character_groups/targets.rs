//! CharacterGroups target memory, sight and hearing.
use super::{Attitude, Groups};
use crate::character::{CharacterView, Pose};
use anyhow::Result;
use glam::Vec3;
use std::collections::BTreeMap;
use storm_core::{EntityId, EntityMessage, Message, ScriptScalar};

const CAPACITY: usize = 32;
const HEIGHT: f32 = 1.8;
const SCAN_INTERVAL: f32 = 0.5;
type Roster = BTreeMap<u64, CharacterView>;

#[derive(Clone, Copy)]
pub(super) struct Target {
    id: EntityId,
    seen: f64,
    lifetime: f64,
}

#[derive(Clone)]
pub(super) struct Targets {
    pub(super) entries: BTreeMap<u64, Vec<Target>>,
    pub(super) wave: f32,
    next: Option<usize>,
}

impl Default for Targets {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            wave: 10.0,
            next: None,
        }
    }
}

impl Targets {
    pub(super) fn remove(&mut self, id: EntityId) {
        self.entries.remove(&id.raw());
        self.entries.retain(|_, entries| {
            entries.retain(|target| target.id != id);
            !entries.is_empty()
        });
    }
}

impl Groups {
    fn actor<'a>(&self, roster: &'a Roster, id: EntityId) -> Option<&'a CharacterView> {
        roster
            .get(&id.raw())
            .filter(|view| view.location == self.location)
    }

    fn relation_between(&self, a: EntityId, b: EntityId) -> Option<(usize, usize)> {
        self.member_index(a).zip(self.member_index(b))
    }

    fn remember(
        &mut self,
        id: EntityId,
        actor: &CharacterView,
        enemy: EntityId,
        lifetime: f32,
    ) -> bool {
        let Some((a, b)) = self.relation_between(id, enemy).filter(|(a, b)| a != b) else {
            return false;
        };
        let relation = self.relation_mut(a, b);
        relation.attacked();
        if relation.alarmed != Attitude::Enemy {
            return false;
        }

        let entries = self.targets.entries.entry(id.raw()).or_default();
        if let Some(existing) = entries.iter_mut().find(|target| target.id == enemy) {
            existing.seen = actor.active_seconds;
            return true;
        }
        if entries.len() == CAPACITY {
            return false;
        }
        let lifetime = if lifetime < 0.0 {
            3.0 + (self.random.borrow_mut().next() & 7) as f32
        } else {
            lifetime
        };
        entries.push(Target {
            id: enemy,
            seen: actor.active_seconds,
            lifetime: f64::from(lifetime),
        });
        true
    }

    fn prune_targets(&mut self, roster: &Roster, id: EntityId) {
        let Some(mut entries) = self.targets.entries.remove(&id.raw()) else {
            return;
        };
        let Some(actor) = self.actor(roster, id) else {
            return;
        };
        let mut n = 0;
        while n < entries.len() {
            let target = entries[n];
            let retained = actor.active_seconds - target.seen < target.lifetime
                && self.actor(roster, target.id).is_some()
                && self
                    .relation_between(id, target.id)
                    .is_some_and(|(a, b)| self.relation(a, b).current == Attitude::Enemy);
            if retained {
                n += 1;
            } else {
                entries.swap_remove(n);
            }
        }
        if !entries.is_empty() {
            self.targets.entries.insert(id.raw(), entries);
        }
    }

    pub(super) fn prune_all_targets(&mut self, roster: &Roster) {
        let owners = self.targets.entries.keys().copied().collect::<Vec<_>>();
        for owner in owners {
            self.prune_targets(roster, EntityId::from_raw(owner));
        }
    }

    pub(super) fn player_alarm(&self, roster: &Roster) -> (f32, bool) {
        let Some(player) = self.index("Player") else {
            return (0.0, false);
        };
        let mut alarm = 0.0_f32;
        let mut active = false;
        for (i, group) in self.groups.iter().enumerate() {
            if i == player || group.members.is_empty() {
                continue;
            }
            let relation = self.relation(player, i);
            if relation.current == Attitude::Enemy {
                alarm = alarm.max(relation.alarm);
                active |= relation.active
                    && group
                        .members
                        .iter()
                        .any(|&member| self.actor(roster, member).is_some_and(|v| v.armed));
            }
        }
        (alarm, active)
    }

    pub(super) fn scan_next(&mut self, seconds: f32, roster: &Roster) {
        self.targets.wave += seconds;
        if let Some(next) = self.targets.next {
            if let Some((&raw, _)) = roster
                .iter()
                .filter(|(_, view)| view.location == self.location)
                .nth(next)
            {
                self.targets.next = Some(next + 1);
                self.scan(roster, EntityId::from_raw(raw));
            } else {
                self.targets.next = None;
                self.targets
                    .entries
                    .retain(|raw, _| roster.contains_key(raw));
            }
        } else if self.targets.wave >= SCAN_INTERVAL {
            self.targets.wave = 0.0;
            self.targets.next = Some(0);
        }
    }

    fn scan(&mut self, roster: &Roster, id: EntityId) {
        self.prune_targets(roster, id);
        let (Some(actor), Some(group)) = (self.actor(roster, id), self.member_index(id)) else {
            return;
        };
        let [sight, hearing, _] = self.groups[group].ranges;
        for (radius, visual) in [(sight, true), (hearing, false)] {
            let mut found = Vec::new();
            for (&raw, view) in roster {
                let enemy = EntityId::from_raw(raw);
                if enemy == id || view.location != self.location {
                    continue;
                }
                if self
                    .member_index(enemy)
                    .is_some_and(|other| self.relation(group, other).current == Attitude::Enemy)
                    && in_range(actor.pose, view, radius, visual)
                    && (!visual || self.visible(actor.pose, view.pose))
                    && self.remember(id, actor, enemy, -1.0)
                {
                    found.push(enemy);
                }
            }
            self.alert_friends(roster, id, actor, group, &found, true);
        }
    }

    fn alert_friends(
        &mut self,
        roster: &Roster,
        id: EntityId,
        actor: &CharacterView,
        group: usize,
        enemies: &[EntityId],
        respect_priority: bool,
    ) {
        if enemies.is_empty() {
            return;
        }
        let radius = self.groups[group].ranges[2];
        for (&raw, view) in roster {
            let ally = EntityId::from_raw(raw);
            if ally == id || view.location != self.location {
                continue;
            }
            let Some(other) = self.member_index(ally) else {
                continue;
            };
            if self.relation(group, other).current != Attitude::Friend
                || !in_range(actor.pose, view, radius, false)
                || !self.visible(actor.pose, view.pose)
            {
                continue;
            }
            for &enemy in enemies {
                let Some(target_group) = self.member_index(enemy) else {
                    continue;
                };
                if respect_priority
                    && group != other
                    && self.relation(other, target_group).current == Attitude::Friend
                    && self.groups[target_group].priority >= self.groups[group].priority
                {
                    continue;
                }
                self.remember(ally, view, enemy, -1.0);
            }
        }
    }

    fn visible(&self, source: Pose, target: Pose) -> bool {
        let start = Vec3::from_array(source.position) + Vec3::Y * (HEIGHT * 0.9);
        let (sin, cos) = target.angle.sin_cos();
        let right = Vec3::new(0.3 * cos, 0.0, -0.3 * sin);
        let target = Vec3::from_array(target.position);
        [
            Vec3::Y * (HEIGHT * 0.97),
            Vec3::Y * (HEIGHT * 0.67),
            Vec3::Y * (HEIGHT * 0.37),
            Vec3::Y * (HEIGHT * 0.8) + right,
            Vec3::Y * (HEIGHT * 0.8) - right,
        ]
        .into_iter()
        .any(|offset| {
            self.collisions
                .trace(
                    self.location,
                    start.to_array(),
                    (target + offset).to_array(),
                )
                .is_none_or(|fraction| fraction >= 1.0)
        })
    }

    pub(super) fn target_message(
        &mut self,
        command: &str,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let id = message.entity()?;
        if !context.manager.is_valid(id) {
            return Ok(0);
        }
        let characters = self.characters.clone();
        let roster = characters.roster();
        let Some(actor) = self.actor(&roster, id) else {
            return Ok(0);
        };
        match command {
            "vldtrg" => {
                let enemy = message.entity()?;
                let Some(target) = self
                    .actor(&roster, enemy)
                    .filter(|_| context.manager.is_valid(enemy))
                else {
                    return Ok(0);
                };
                if let Some(root) = context.attributes {
                    let distance = Vec3::from_array(actor.pose.position)
                        .distance(Vec3::from_array(target.pose.position));
                    context.store.set_float(root, Some("distance"), distance)?;
                }
                self.prune_targets(&roster, id);
                Ok(u64::from(self.targets.entries.get(&id.raw()).is_some_and(
                    |targets| targets.iter().any(|target| target.id == enemy),
                )))
            }
            "gettrg" => {
                let output = message.script_variable()?;
                self.prune_targets(&roster, id);
                let Some(entries) = self.targets.entries.get(&id.raw()) else {
                    return Ok(0);
                };
                let source = Vec3::from_array(actor.pose.position);
                let target = entries
                    .iter()
                    .filter_map(|entry| {
                        let target = self.actor(&roster, entry.id)?;
                        (target.armed && context.manager.is_valid(entry.id)).then(|| {
                            (
                                source.distance_squared(Vec3::from_array(target.pose.position)),
                                entry.id,
                            )
                        })
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .map_or(entries[0].id, |(_, id)| id);
                if !context.manager.is_valid(target) {
                    return Ok(0);
                }
                let index = context.manager.attribute_root(target).map_or(-1, |root| {
                    context.store.as_dword(root, Some("index"), u32::MAX) as i32
                });
                output.set(ScriptScalar::Int(index))?;
                Ok(1)
            }
            "addtarget" => {
                let enemy = message.entity()?;
                if let Some((a, b)) = self.relation_between(id, enemy).filter(|(a, b)| a != b)
                    && self.relation(a, b).current == Attitude::Enemy
                    && context.manager.is_valid(enemy)
                    && self.actor(&roster, enemy).is_some()
                {
                    self.remember(id, actor, enemy, message.float()?);
                    self.alert_friends(&roster, id, actor, a, &[enemy], false);
                }
                Ok(1)
            }
            "updchrtrg" => {
                self.scan(&roster, id);
                Ok(1)
            }
            _ => unreachable!(),
        }
    }
}

fn in_range(source: Pose, target: &CharacterView, radius: f32, visual: bool) -> bool {
    let [x, y, z] =
        (Vec3::from_array(target.pose.position) - Vec3::from_array(source.position)).to_array();
    let distance = x * x + z * z;
    let vertical_gap = (y.abs() - HEIGHT * 0.5).max(0.0);
    if distance > radius * radius || vertical_gap * vertical_gap > distance {
        return false;
    }
    if !visual || distance <= 1.0 {
        return true;
    }
    let (sin, cos) = source.angle.sin_cos();
    let forward = x * sin + z * cos;
    let side = x * cos - z * sin;
    let (sin50, cos50) = 50.0_f32.to_radians().sin_cos();
    let target_radius = if target.fighting { 1.5 } else { 0.7 };
    forward >= 0.05 && forward * sin50 - side.abs() * cos50 >= -target_radius
}

//! Location-owned character groups and the original relationship save table.
use crate::{NativeHost, character::Characters, location::LocationCollisions, random::Random};
use anyhow::{Result, ensure};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
use storm_core::{
    Entity, EntityDestroy, EntityId, EntityInit, EntityManager, EntityMessage, LayerType, Message,
    Stage,
};

mod save;
mod targets;

pub(crate) const CLASS: &str = "CharactersGroups";
const ALARM_DECAY: f32 = 0.02;
const MAX_GROUPS: usize = 256;

#[derive(Clone, Default)]
pub(crate) struct Alarms(Rc<RefCell<BTreeMap<u64, (f32, bool)>>>);

impl Alarms {
    pub(crate) fn take(&self, id: EntityId) -> Option<(f32, bool)> {
        self.0.borrow_mut().remove(&id.raw())
    }
}

pub(crate) fn register(host: &mut NativeHost) -> Result<()> {
    let characters = host.characters.clone().unwrap_or_default();
    let collisions = host.location_collisions.clone().unwrap_or_default();
    let alarms = host.character_group_alarms.clone();
    let random = host.random.clone();
    host.entities.register_class(CLASS, move || {
        Ok(Box::new(Groups {
            groups: Vec::new(),
            id: EntityId::INVALID,
            location: EntityId::INVALID,
            characters: characters.clone(),
            collisions: collisions.clone(),
            alarms: alarms.clone(),
            random: random.clone(),
            targets: targets::Targets::default(),
        }))
    })?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Attitude {
    Friend = 1,
    Neutral = 2,
    Enemy = 3,
}

impl Attitude {
    fn from_command(text: &str) -> Option<Self> {
        if text.eq_ignore_ascii_case("friend") {
            Some(Self::Friend)
        } else if text.eq_ignore_ascii_case("neitral") {
            Some(Self::Neutral)
        } else if text.eq_ignore_ascii_case("enemy") {
            Some(Self::Enemy)
        } else {
            None
        }
    }

    fn from_save(value: u32, fallback: Self) -> Self {
        match value {
            1 => Self::Friend,
            2 => Self::Neutral,
            3 => Self::Enemy,
            _ => fallback,
        }
    }
}

#[derive(Clone, Copy)]
struct Relation {
    alarm: f32,
    decay: f32,
    low: f32,
    high: f32,
    active: bool,
    current: Attitude,
    alarmed: Attitude,
    relaxed: Attitude,
}

impl Default for Relation {
    fn default() -> Self {
        Self {
            alarm: 0.0,
            decay: ALARM_DECAY,
            low: 0.3,
            high: 0.7,
            active: false,
            current: Attitude::Neutral,
            alarmed: Attitude::Enemy,
            relaxed: Attitude::Neutral,
        }
    }
}

impl Relation {
    fn own_group() -> Self {
        Self {
            alarm: 0.0,
            decay: 0.0,
            low: 0.0,
            high: 10.0,
            active: false,
            current: Attitude::Friend,
            alarmed: Attitude::Friend,
            relaxed: Attitude::Friend,
        }
    }

    fn set_attitude(&mut self, requested: Option<Attitude>) {
        use Attitude::{Enemy, Friend, Neutral};
        match requested {
            Some(Friend) => {
                *self = Self {
                    current: Friend,
                    ..Self::default()
                }
            }
            Some(Neutral) => {
                *self = Self {
                    active: self.active,
                    ..Self::default()
                }
            }
            Some(Enemy) => {
                *self = Self {
                    alarm: 1.0,
                    active: true,
                    current: Enemy,
                    alarmed: Enemy,
                    relaxed: Enemy,
                    ..Self::own_group()
                };
            }
            None => {
                self.alarmed = Enemy;
                self.relaxed = Neutral;
            }
        }
        if self.active {
            self.current = self.alarmed;
        }
    }

    fn check_thresholds(&mut self) {
        if self.alarm <= self.low {
            self.active = false;
        }
        if self.alarm >= self.high {
            self.active = true;
        }
    }

    fn update_attitude(&mut self) {
        let was_active = self.active;
        self.check_thresholds();
        if was_active != self.active {
            self.current = if self.active {
                self.alarmed
            } else {
                self.relaxed
            };
        }
    }

    fn attacked(&mut self) {
        self.alarm = 1.0;
        if self.alarm >= self.high {
            self.active = true;
        }
        if self.active {
            self.current = self.alarmed;
        }
    }
}

#[derive(Clone)]
struct Group {
    name: String,
    ranges: [f32; 3],
    priority: i32,
    members: Vec<EntityId>,
    // One row of a symmetric matrix. The last entry is the same-group relation.
    relations: Vec<Relation>,
}

#[derive(Clone)]
struct Groups {
    groups: Vec<Group>,
    id: EntityId,
    location: EntityId,
    characters: Characters,
    collisions: LocationCollisions,
    alarms: Alarms,
    random: Rc<RefCell<Random>>,
    targets: targets::Targets,
}

impl Groups {
    fn index(&self, name: &str) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.name.eq_ignore_ascii_case(name))
    }

    fn insert(&mut self, name: &str) -> Result<usize> {
        if let Some(index) = self.index(name) {
            return Ok(index);
        }
        let index = self.groups.len();
        ensure!(index < MAX_GROUPS, "character group limit exceeded");
        let mut relations = vec![Relation::default(); index];
        relations.push(Relation::own_group());
        self.groups.push(Group {
            name: name.to_owned(),
            ranges: [15.0, 2.5, 5.0],
            priority: 10,
            members: Vec::new(),
            relations,
        });
        Ok(index)
    }

    fn remove(&mut self, index: usize) {
        self.groups.swap_remove(index);
        let end = self.groups.len();
        if index < end {
            let (moved, rest) = self.groups[index..]
                .split_first_mut()
                .expect("swapped group");
            for (other, group) in (index + 1..end).zip(rest) {
                group.relations[index] = moved.relations[other];
            }
            moved.relations[index] = moved.relations[end];
            moved.relations.truncate(index + 1);
        }
    }

    fn relation(&self, a: usize, b: usize) -> Relation {
        self.groups[a.max(b)].relations[a.min(b)]
    }

    fn relation_mut(&mut self, a: usize, b: usize) -> &mut Relation {
        &mut self.groups[a.max(b)].relations[a.min(b)]
    }

    fn registered_pair(&mut self, message: &mut Message) -> Result<(usize, usize)> {
        let left = message.string()?.to_owned();
        let right = message.string()?;
        Ok((self.insert(&left)?, self.insert(right)?))
    }

    fn existing_pair(&self, message: &mut Message) -> Result<Option<(usize, usize)>> {
        let left = self.index(message.string()?);
        let right = self.index(message.string()?);
        Ok(left.zip(right).filter(|(a, b)| a != b))
    }

    fn prune_members(&mut self, manager: &EntityManager, removed: EntityId) {
        for group in &mut self.groups {
            group
                .members
                .retain(|&member| member != removed && manager.is_valid(member));
        }
    }

    fn member_group(&self, id: EntityId, manager: &EntityManager) -> Option<usize> {
        if !manager.is_valid(id) {
            return None;
        }
        self.member_index(id)
    }

    fn member_index(&self, id: EntityId) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.members.contains(&id))
    }

    fn attack(&mut self, attacker: usize, victim: usize) {
        self.relation_mut(attacker, victim).attacked();
        for ally in 0..self.groups.len() {
            if ally != attacker
                && ally != victim
                && self.relation(victim, ally).current == Attitude::Friend
            {
                self.relation_mut(attacker, ally).attacked();
            }
        }
    }
}

impl Entity for Groups {
    fn init(&mut self, context: &mut EntityInit<'_>) -> Result<bool> {
        let Some(location) = context.manager.first_id("location") else {
            return Ok(false);
        };
        self.location = location;
        self.id = context.id;
        self.insert("")?;
        context.manager.set_layer_type(0, LayerType::Execute)?;
        context.manager.add_to_layer(0, context.id, 10)?;
        Ok(true)
    }

    fn destroy(&mut self, _: &mut EntityDestroy<'_>) -> Result<()> {
        self.alarms.take(self.id);
        Ok(())
    }

    fn process_stage(&mut self, stage: Stage, delta_ms: u32) {
        if stage != Stage::Execute {
            return;
        }
        let seconds = delta_ms as f32 * 0.001;
        let mut deactivated = false;
        for relation in self
            .groups
            .iter_mut()
            .flat_map(|group| &mut group.relations)
        {
            let was_active = relation.active;
            relation.alarm = (relation.alarm - seconds * relation.decay).max(0.0);
            relation.update_attitude();
            deactivated |= was_active && !relation.active;
        }
        let characters = self.characters.clone();
        let roster = characters.roster();
        if deactivated {
            self.prune_all_targets(&roster);
        }
        self.alarms
            .0
            .borrow_mut()
            .insert(self.id.raw(), self.player_alarm(&roster));
        self.scan_next(seconds, &roster);
    }

    fn process_message_with_context(
        &mut self,
        message: &mut Message,
        context: &mut EntityMessage<'_>,
    ) -> Result<u64> {
        let command = message.string()?.to_ascii_lowercase();
        match command.as_str() {
            "registrygroup" => {
                self.insert(message.string()?)?;
            }
            "releasegroup" => {
                if let Some(index) = self.index(message.string()?) {
                    self.remove(index);
                }
            }
            "setgrouplook" | "setgrouphear" | "setgroupsay" | "setgrouppriority" => {
                let Some(index) = self.index(message.string()?) else {
                    return Ok(0);
                };
                let group = &mut self.groups[index];
                match command.as_str() {
                    "setgrouplook" => group.ranges[0] = message.float()?.max(0.0),
                    "setgrouphear" => group.ranges[1] = message.float()?.max(0.0),
                    "setgroupsay" => group.ranges[2] = message.float()?.max(0.0),
                    _ => group.priority = message.long()?,
                }
            }
            "setrelation" => {
                let (a, b) = self.registered_pair(message)?;
                if a != b {
                    let attitude = Attitude::from_command(message.string()?);
                    self.relation_mut(a, b).set_attitude(attitude);
                }
            }
            "setalarmreaction" => {
                let (a, b) = self.registered_pair(message)?;
                if a != b {
                    let alarmed =
                        Attitude::from_command(message.string()?).unwrap_or(Attitude::Enemy);
                    let relaxed =
                        Attitude::from_command(message.string()?).unwrap_or(Attitude::Neutral);
                    let relation = self.relation_mut(a, b);
                    relation.alarmed = alarmed;
                    relation.relaxed = relaxed;
                    if relation.active {
                        relation.current = alarmed;
                    }
                }
            }
            "setalarm" | "setalarmdown" => {
                let Some((a, b)) = self.existing_pair(message)? else {
                    return Ok(0);
                };
                let value = message.float()?;
                let relation = self.relation_mut(a, b);
                if command == "setalarm" {
                    relation.alarm = value.clamp(0.0, 1.0);
                    // The native setter updates only the alarm flag.
                    relation.check_thresholds();
                } else {
                    relation.decay = if value < 0.0 { ALARM_DECAY } else { value };
                }
            }
            "attack" => {
                let (attacker, victim) = self.registered_pair(message)?;
                self.attack(attacker, victim);
            }
            "movechr" => {
                let id = message.entity()?;
                if !context.manager.is_valid(id) {
                    return Ok(0);
                }
                let index = self.insert(message.string()?)?;
                self.prune_members(context.manager, id);
                self.groups[index].members.push(id);
            }
            "isenemy" => {
                let a = self.member_group(message.entity()?, context.manager);
                let b = self.member_group(message.entity()?, context.manager);
                return Ok(u64::from(a.zip(b).is_some_and(|(a, b)| {
                    self.relation(a, b).current == Attitude::Enemy
                })));
            }
            "unloadcharacter" => {
                let id = message.entity()?;
                self.prune_members(context.manager, id);
                self.targets.remove(id);
            }
            "deleteemptygroups" => {
                self.prune_members(context.manager, EntityId::INVALID);
                while let Some(index) = self
                    .groups
                    .iter()
                    .position(|group| group.members.is_empty())
                {
                    self.remove(index);
                }
            }
            "savedata" => {
                if let Some(root) = context.attributes {
                    self.save(context.store, root)?;
                }
            }
            "loaddatarelations" => {
                if let Some(saved) = context
                    .attributes
                    .and_then(|root| context.store.child(root, "savedata"))
                {
                    let mut updated = self.clone();
                    updated.load(context.store, saved)?;
                    *self = updated;
                }
            }
            "restorestates" => {
                for group in &mut self.groups {
                    let pairs = group.relations.len() - 1;
                    for relation in &mut group.relations[..pairs] {
                        if relation.decay > 0.0 {
                            relation.alarm = 0.0;
                        }
                        relation.update_attitude();
                    }
                }
            }
            "clearalltargets" => self.targets.entries.clear(),
            "resetwavetime" => self.targets.wave = 1000.0,
            "vldtrg" | "gettrg" | "addtarget" | "updchrtrg" => {
                return self.target_message(&command, message, context);
            }
            _ => return Ok(0),
        }
        Ok(1)
    }
}

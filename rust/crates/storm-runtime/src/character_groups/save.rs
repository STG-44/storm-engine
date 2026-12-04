use super::{Attitude, Group, Groups, Relation};
use anyhow::{Context, Result};
use storm_core::{AttributeId, AttributeStore};

const GROUP_FIELDS: [[&str; 5]; 2] = [
    ["name1", "look1", "hear1", "say1", "prt1"],
    ["name2", "look2", "hear2", "say2", "prt2"],
];

impl Groups {
    pub(super) fn save(&self, store: &mut AttributeStore, root: AttributeId) -> Result<()> {
        let snapshot = store.create_root()?;
        let result = (|| {
            self.write_rows(store, snapshot)?;
            let previous = store.child(root, "savedata");
            let destination = match previous {
                Some(id) => id,
                None => store.create_path(root, "savedata")?,
            };
            let copy = store.replace_with_copy(destination, snapshot);
            if copy.is_err() && previous.is_none() {
                store.delete_class(root, destination)?;
            }
            copy
        })();
        store.drop_root(snapshot)?;
        result
    }

    fn write_rows(&self, store: &mut AttributeStore, snapshot: AttributeId) -> Result<()> {
        for (i, left) in self.groups.iter().enumerate() {
            for (j, right) in self.groups[..i].iter().enumerate() {
                let index = i * (i - 1) / 2 + j;
                let row = store.create_path(snapshot, &format!("r{index:04}"))?;
                write_group(store, row, left, 0)?;
                write_group(store, row, right, 1)?;
                let relation = left.relations[j];
                for (field, value) in [
                    ("alarm", relation.alarm),
                    ("alarmdown", relation.decay),
                    ("alarmmin", relation.low),
                    ("alarmmax", relation.high),
                ] {
                    store.set_float(row, Some(field), value)?;
                }
                for (field, value) in [
                    ("isactive", u32::from(relation.active)),
                    ("curState", relation.current as u32),
                    ("actState", relation.alarmed as u32),
                    ("relState", relation.relaxed as u32),
                ] {
                    store.set_dword(row, Some(field), value)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn load(&mut self, store: &AttributeStore, snapshot: AttributeId) -> Result<()> {
        for &row in store
            .get(snapshot)
            .context("missing saved character groups")?
            .children()
        {
            let [left, right] =
                GROUP_FIELDS.map(|fields| store.value(row, Some(fields[0])).unwrap_or(""));
            let left = self.insert(left)?;
            let right = self.insert(right)?;
            // Self-relations have no saved row in the original format.
            if left == right {
                continue;
            }
            read_group(store, row, &mut self.groups[left], 0);
            read_group(store, row, &mut self.groups[right], 1);
            let state = self.relation_mut(left, right);
            *state = read_relation(store, row, *state);
        }
        Ok(())
    }
}

fn write_group(
    store: &mut AttributeStore,
    row: AttributeId,
    group: &Group,
    side: usize,
) -> Result<()> {
    let [name, look, hear, say, priority] = GROUP_FIELDS[side];
    store.set_attribute(row, name, Some(&group.name))?;
    for (field, value) in [look, hear, say].into_iter().zip(group.ranges) {
        store.set_float(row, Some(field), value)?;
    }
    store.set_dword(row, Some(priority), group.priority as u32)?;
    Ok(())
}

fn read_group(store: &AttributeStore, row: AttributeId, group: &mut Group, side: usize) {
    let [_, look, hear, say, priority] = GROUP_FIELDS[side];
    for (range, field) in group.ranges.iter_mut().zip([look, hear, say]) {
        *range = store.as_float(row, Some(field), *range);
    }
    group.priority = store.as_dword(row, Some(priority), group.priority as u32) as i32;
}

fn read_relation(store: &AttributeStore, row: AttributeId, old: Relation) -> Relation {
    let float = |field, default| store.as_float(row, Some(field), default);
    let attitude = |field, default, fallback| {
        Attitude::from_save(store.as_dword(row, Some(field), default as u32), fallback)
    };
    Relation {
        alarm: float("alarm", old.alarm).max(0.0),
        decay: float("alarmdown", old.decay),
        low: float("alarmmin", old.low),
        high: float("alarmmax", old.high),
        active: store.as_dword(row, Some("isactive"), u32::from(old.active)) != 0,
        current: attitude("curState", old.current, Attitude::Neutral),
        alarmed: attitude("actState", old.alarmed, Attitude::Enemy),
        relaxed: attitude("relState", old.relaxed, Attitude::Neutral),
    }
}

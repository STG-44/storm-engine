//! Character::Detector state and the original entry, dwell and exit messages.
use anyhow::Result;
use std::rc::Rc;
use storm_core::{EntityId, Message, Value};

pub(super) struct Detector {
    pub(super) group: Rc<str>,
    last: Option<Rc<str>>,
    time_inside: f32,
    since_update: f32,
}

pub(super) struct Notice {
    group: Rc<str>,
    locator: Rc<str>,
    kind: Kind,
}

enum Kind {
    Enter(f32),
    Stay(f32, f32),
    Exit(Option<f32>, f32),
}

pub(super) const EXIT: &str = "Location_CharacterExitFromLocator";

impl Detector {
    pub(super) fn new(group: Rc<str>) -> Self {
        Self {
            group,
            last: None,
            time_inside: 0.0,
            since_update: 0.0,
        }
    }

    pub(super) fn check(
        &mut self,
        nearest: Option<(Rc<str>, f32)>,
        elapsed: f32,
    ) -> [Option<Notice>; 2] {
        let Some((locator, distance)) = nearest else {
            return [self.exit(None, elapsed), None];
        };
        if self.last.as_deref() == Some(&*locator) {
            self.time_inside += elapsed;
            if self.since_update > 1.0 {
                self.since_update = 0.0;
                return [
                    Some(Notice {
                        group: self.group.clone(),
                        locator,
                        kind: Kind::Stay(distance, self.time_inside),
                    }),
                    None,
                ];
            }
            self.since_update += elapsed;
            return [None, None];
        }
        // Switching directly to another cylinder includes its squared
        // distance in the outgoing exit payload.
        let departure = self.exit(Some(distance), elapsed);
        self.last = Some(locator.clone());
        self.time_inside = 0.0;
        self.since_update = 0.0;
        [
            departure,
            Some(Notice {
                group: self.group.clone(),
                locator,
                kind: Kind::Enter(distance),
            }),
        ]
    }

    pub(super) fn exit(&mut self, distance: Option<f32>, elapsed: f32) -> Option<Notice> {
        Some(Notice {
            group: self.group.clone(),
            locator: self.last.take()?,
            kind: Kind::Exit(distance, self.time_inside + elapsed),
        })
    }
}

impl Notice {
    pub(super) fn message(
        self,
        location: EntityId,
        actor: EntityId,
    ) -> Result<(&'static str, Message)> {
        let mut values = vec![
            Value::Entity(location),
            Value::Entity(actor),
            Value::String(self.group.to_string()),
            Value::String(self.locator.to_string()),
        ];
        let (event, format) = match self.kind {
            Kind::Enter(distance) => {
                values.push(Value::Float(distance));
                ("Location_CharacterEntryToLocator", "iissf")
            }
            Kind::Stay(distance, time) => {
                values.extend([Value::Float(distance), Value::Float(time)]);
                ("Location_CharacterInLocator", "iissff")
            }
            Kind::Exit(distance, time) => {
                values.extend(distance.map(Value::Float));
                values.push(Value::Float(time));
                (
                    EXIT,
                    if distance.is_some() {
                        "iissff"
                    } else {
                        "iissf"
                    },
                )
            }
        };
        Ok((event, Message::new(format, values)?))
    }
}

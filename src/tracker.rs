use std::collections::{BTreeMap, HashMap};

use combatlog::record::{Actor, Member, Record};
use meter_core::capture::protocol18::{Element, Value as Wire, WireMessage};
use meter_core::cs::Guid;

use crate::decode::Direction;
use crate::params;

const HEALTH_UPDATE: i64 = 6;
const HEALTH_UPDATES: i64 = 7;
const NEW_CHARACTER: i64 = 29;
const NEW_MOB: i64 = 123;
const PARTY_LIST: i64 = 230;
const PARTY_DISBANDED: i64 = 231;
const PARTY_JOINED: i64 = 232;
const PARTY_LEFT: i64 = 234;
const JOIN: i64 = 2;
const CHANGE_CLUSTER: i64 = 41;

/// Every message Albion Meter reads, plus the whole party event range.
pub fn tracked(wire: &WireMessage) -> bool {
    match (wire.kind, params::code(wire)) {
        (4, Some(code)) => matches!(code, 6 | 7 | 18 | 26 | 29 | 30 | 44 | 74 | 90 | 123 | 165 | 670 | 228..=244),
        (3, Some(code)) => matches!(code, 2 | 41 | 143 | 237),
        (2, Some(code)) => matches!(code, 24 | 30 | 225 | 227 | 237),
        _ => false,
    }
}

#[derive(Default)]
pub struct Totals {
    pub damage: f64,
    pub healing: f64,
    pub taken: f64,
    pub targets: BTreeMap<String, f64>,
}

#[derive(Default)]
pub struct Tracker {
    entities: HashMap<i64, Actor>,
    party: Vec<Member>,
    me: Option<String>,
    pub totals: BTreeMap<String, Totals>,
    pub hits: u64,
    pub notes: Vec<String>,
}

fn guid(value: Option<&Wire>) -> Option<String> {
    value.and_then(Wire::as_guid).map(|g| g.to_string())
}

fn text(value: Option<&Wire>) -> Option<String> {
    value.and_then(Wire::as_str).map(str::to_owned)
}

fn number(element: Option<Element>) -> Option<f64> {
    match element? {
        Element::Value(Wire::Float(v)) => Some(f64::from(*v)),
        Element::Value(Wire::Double(v)) => Some(*v),
        Element::Value(v) => v.integer().map(|v| v as f64),
        Element::Byte(b) => Some(f64::from(b)),
        Element::Other => None,
    }
}

impl Tracker {
    pub fn party_names(&self) -> Vec<&str> {
        self.party.iter().map(|m| m.name.as_str()).collect()
    }

    fn in_party(&self, guid: Option<&str>) -> bool {
        let Some(guid) = guid else { return false };
        self.party.iter().any(|m| m.guid == guid) || self.me.as_deref() == Some(guid)
    }

    fn actor(&self, object: Option<i64>) -> Actor {
        let Some(object) = object else { return Actor { kind: "unknown".into(), ..Default::default() } };
        match self.entities.get(&object) {
            Some(actor) => Actor { party: self.in_party(actor.guid.as_deref()), ..actor.clone() },
            None => Actor { id: Some(object), kind: "unknown".into(), ..Default::default() },
        }
    }

    fn party_record(&self, t: i64, event: &str) -> Record {
        Record::Party { t, event: event.into(), members: self.party.clone() }
    }

    pub fn observe(&mut self, t: i64, direction: Direction, wire: &WireMessage, out: &mut Vec<Record>) {
        if direction != Direction::In {
            return;
        }
        let field = |key: u8| wire.get(key);
        match (wire.kind, params::code(wire)) {
            (3, Some(JOIN)) if wire.return_code == Some(0) => {
                let (Some(object), Some(id), Some(name)) = (wire.integer(0), guid(field(1)), text(field(2))) else { return };
                self.entities.clear();
                self.entities.insert(object, Actor { id: Some(object), kind: "player".into(), name: Some(name.clone()), guid: Some(id.clone()), mob: None, party: true });
                self.me = Some(id.clone());
                let map = text(field(8));
                self.notes.push(format!("joined {} as {name}", map.as_deref().unwrap_or("?")));
                out.push(Record::Join { t, object, guid: id, name, guild: text(field(58)), alliance: text(field(79)), map });
            }
            (3, Some(CHANGE_CLUSTER)) if wire.return_code == Some(0) => {
                out.push(Record::Leave { t, destination: text(field(0)) });
            }
            (4, Some(NEW_CHARACTER)) => {
                let Some(object) = wire.integer(0) else { return };
                let id = guid(field(7));
                let actor = Actor { id: Some(object), kind: "player".into(), name: text(field(1)), party: self.in_party(id.as_deref()), guid: id, mob: None };
                out.push(Record::Entity { t, actor: actor.clone(), guild: text(field(8)), alliance: text(field(51)) });
                self.entities.insert(object, actor);
            }
            (4, Some(NEW_MOB)) => {
                let Some(object) = wire.integer(0) else { return };
                let mob = wire.integer(1);
                let actor = Actor { id: Some(object), kind: "mob".into(), name: mob.map(|m| format!("mob {m}")), guid: None, mob, party: false };
                out.push(Record::Entity { t, actor: actor.clone(), guild: None, alliance: None });
                self.entities.insert(object, actor);
            }
            (4, Some(code @ (HEALTH_UPDATE | HEALTH_UPDATES))) => self.health(t, code == HEALTH_UPDATE, wire, out),
            (4, Some(PARTY_LIST)) => {
                let (Some(bytes), Some(names)) = (field(8).and_then(Wire::as_bytes), field(9)) else { return };
                if bytes.len() % 16 != 0 || names.array_len() != Some(bytes.len() / 16) {
                    return;
                }
                self.party = bytes
                    .as_chunks::<16>()
                    .0
                    .iter()
                    .enumerate()
                    .filter_map(|(i, chunk)| Some(Member { guid: Guid(*chunk).to_string(), name: names.element(i).as_str()?.to_owned() }))
                    .collect();
                self.notes.push(format!("party: {}", self.party_names().join(", ")));
                out.push(self.party_record(t, "list"));
            }
            (4, Some(PARTY_DISBANDED)) => {
                self.party.clear();
                self.notes.push("party disbanded".into());
                out.push(self.party_record(t, "disbanded"));
            }
            (4, Some(PARTY_JOINED)) => {
                let (Some(id), Some(name)) = (guid(field(1)), text(field(2))) else { return };
                self.party.retain(|m| m.guid != id);
                self.party.push(Member { guid: id, name: name.clone() });
                self.notes.push(format!("{name} joined the party"));
                out.push(self.party_record(t, "joined"));
            }
            (4, Some(PARTY_LEFT)) => {
                let Some(id) = guid(field(1)) else { return };
                if self.me.as_deref() == Some(id.as_str()) {
                    self.party.clear();
                    self.notes.push("you left the party".into());
                } else if let Some(gone) = self.party.iter().position(|m| m.guid == id) {
                    let member = self.party.remove(gone);
                    self.notes.push(format!("{} left the party", member.name));
                }
                out.push(self.party_record(t, "left"));
            }
            _ => {}
        }
    }

    fn health(&mut self, t: i64, single: bool, wire: &WireMessage, out: &mut Vec<Record>) {
        let target = wire.integer(0);
        let count = if single { 1 } else { wire.get(2).and_then(Wire::array_len).unwrap_or(0) };
        for index in 0..count {
            let part = |key: u8| -> Option<Element> {
                let value = wire.get(key)?;
                if single {
                    Some(Element::Value(value))
                } else {
                    value.array_len().filter(|&len| index < len).map(|_| value.element(index))
                }
            };
            let Some(delta) = number(part(2)).filter(|d| *d != 0.0 && d.is_finite()) else { continue };
            let source = self.actor(part(6).and_then(Element::integer));
            let target = self.actor(target);
            self.hits += 1;
            let totals = self.totals.entry(source.label()).or_default();
            if delta < 0.0 {
                totals.damage -= delta;
                *totals.targets.entry(target.label()).or_default() -= delta;
                self.totals.entry(target.label()).or_default().taken -= delta;
            } else {
                totals.healing += delta;
            }
            out.push(Record::Hit {
                t,
                effect: if delta < 0.0 { "damage" } else { "heal" }.into(),
                value: delta.abs(),
                spell: part(7).and_then(Element::integer),
                source,
                target,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(code: i16, mut params: Vec<(u8, Wire<'static>)>) -> WireMessage<'static> {
        params.push((252, Wire::from(code)));
        WireMessage::new(4, 1, None, params)
    }

    fn run(tracker: &mut Tracker, wire: WireMessage<'static>) -> Vec<Record> {
        let mut out = Vec::new();
        tracker.observe(1, Direction::In, &wire, &mut out);
        out
    }

    #[test]
    fn hits_name_the_source_and_the_target() {
        let mut tracker = Tracker::default();
        run(&mut tracker, WireMessage::new(3, 1, Some(0), vec![(0, Wire::from(10i64)), (1, Wire::from(vec![7u8; 16])), (2, Wire::from("Hero")), (253, Wire::from(2i16))]));
        run(&mut tracker, event(123, vec![(0, Wire::from(50i64)), (1, Wire::from(812i32))]));
        let out = run(&mut tracker, event(6, vec![(0, Wire::from(50i64)), (2, Wire::from(-120.0f32)), (6, Wire::from(10i64)), (7, Wire::from(1500i32))]));
        let Record::Hit { effect, value, spell, source, target, .. } = &out[0] else { panic!("not a hit: {out:?}") };
        assert_eq!((effect.as_str(), *value, *spell), ("damage", 120.0, Some(1500)));
        assert_eq!(source.name.as_deref(), Some("Hero"));
        assert!(source.party);
        assert_eq!(target.mob, Some(812));
        assert_eq!(tracker.totals["Hero"].damage, 120.0);
        assert_eq!(tracker.totals["Hero"].targets["mob 812"], 120.0);
    }

    #[test]
    fn batched_updates_are_split() {
        let mut tracker = Tracker::default();
        let wire = event(7, vec![
            (0, Wire::from(50i64)),
            (2, Wire::Array(vec![Wire::from(-10.0f32), Wire::from(25.0f32)].into())),
            (6, Wire::Array(vec![Wire::from(1i64), Wire::from(2i64)].into())),
        ]);
        let out = run(&mut tracker, wire);
        assert_eq!(out.len(), 2);
        let Record::Hit { effect, source, .. } = &out[1] else { panic!() };
        assert_eq!(effect, "heal");
        assert_eq!(source.id, Some(2));
    }

    #[test]
    fn the_party_follows_its_events() {
        let mut tracker = Tracker::default();
        let mut ids = vec![1u8; 16];
        ids.extend([2u8; 16]);
        let out = run(&mut tracker, event(230, vec![(8, Wire::from(ids)), (9, Wire::Array(vec![Wire::from("A"), Wire::from("B")].into()))]));
        assert!(matches!(&out[0], Record::Party { members, .. } if members.len() == 2));
        run(&mut tracker, event(234, vec![(1, Wire::from(vec![1u8; 16]))]));
        assert_eq!(tracker.party_names(), ["B"]);
        run(&mut tracker, event(232, vec![(1, Wire::from(vec![3u8; 16])), (2, Wire::from("C"))]));
        assert_eq!(tracker.party_names(), ["B", "C"]);
    }

    #[test]
    fn outgoing_casts_and_party_requests_are_kept() {
        let request = |code: i16| WireMessage::new(2, 1, None, vec![(253, Wire::from(code))]);
        assert!(tracked(&request(24)));
        assert!(tracked(&request(227)));
        assert!(!tracked(&request(1)));
        assert!(tracked(&event(670, vec![])));
    }
}

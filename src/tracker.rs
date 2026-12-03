use std::collections::{BTreeMap, HashMap};

use meter_core::capture::protocol18::{Element, Value as Wire, WireMessage};
use meter_core::cs::Guid;
use serde_json::{Value, json};

use crate::decode::Direction;
use crate::log;

const HEALTH_UPDATE: i64 = 6;
const HEALTH_UPDATES: i64 = 7;
const CAST: i64 = 18;
const NEW_CHARACTER: i64 = 29;
const EQUIPMENT_CHANGED: i64 = 90;
const NEW_MOB: i64 = 123;
const KILLED: i64 = 165;
const PARTY_LIST: i64 = 230;
const PARTY_DISBANDED: i64 = 231;
const PARTY_JOINED: i64 = 232;
const PARTY_LEFT: i64 = 234;
const PARTY_OBJECT: i64 = 670;
const JOIN: i64 = 2;
const CHANGE_CLUSTER: i64 = 41;

pub fn tracked(wire: &WireMessage) -> bool {
    match (wire.kind, log::code(wire)) {
        (4, Some(code)) => matches!(code, HEALTH_UPDATE | HEALTH_UPDATES | CAST | NEW_CHARACTER | EQUIPMENT_CHANGED | NEW_MOB | KILLED | PARTY_OBJECT | 228..=244),
        (3, Some(code)) => matches!(code, JOIN | CHANGE_CLUSTER),
        _ => false,
    }
}

#[derive(Clone)]
struct Entity {
    kind: &'static str,
    name: String,
    guid: Option<String>,
    mob: Option<i64>,
}

#[derive(Clone)]
struct Member {
    guid: String,
    name: String,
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
    entities: HashMap<i64, Entity>,
    party: Vec<Member>,
    me: Option<(i64, String, String)>,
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

    fn in_party(&self, entity: Option<&Entity>) -> bool {
        let Some(guid) = entity.and_then(|e| e.guid.as_deref()) else { return false };
        self.party.iter().any(|m| m.guid == guid) || self.me.as_ref().is_some_and(|me| me.1 == guid)
    }

    fn label(&self, object: Option<i64>) -> Value {
        let Some(object) = object else { return Value::Null };
        match self.entities.get(&object) {
            Some(e) => json!({ "id": object, "kind": e.kind, "name": e.name, "guid": e.guid, "mob": e.mob, "party": self.in_party(Some(e)) }),
            None => json!({ "id": object, "kind": "unknown" }),
        }
    }

    fn name(&self, object: Option<i64>) -> String {
        match object.and_then(|o| self.entities.get(&o)) {
            Some(e) => e.name.clone(),
            None => object.map_or_else(|| "?".into(), |o| format!("#{o}")),
        }
    }

    fn party_record(&self, time: i64, event: &str) -> Value {
        let members: Vec<Value> = self.party.iter().map(|m| json!({ "guid": m.guid, "name": m.name })).collect();
        json!({ "t": time, "type": "party", "event": event, "members": members })
    }

    pub fn observe(&mut self, time: i64, direction: Direction, wire: &WireMessage, out: &mut Vec<Value>) {
        if direction != Direction::In {
            return;
        }
        let field = |key: u8| wire.get(key);
        match (wire.kind, log::code(wire)) {
            (3, Some(JOIN)) if wire.return_code == Some(0) => {
                let (Some(object), Some(id), Some(name)) = (wire.integer(0), guid(field(1)), text(field(2))) else { return };
                self.entities.clear();
                self.entities.insert(object, Entity { kind: "player", name: name.clone(), guid: Some(id.clone()), mob: None });
                self.me = Some((object, id.clone(), name.clone()));
                self.notes.push(format!("joined as {name}"));
                out.push(json!({
                    "t": time, "type": "join", "object": object, "guid": id, "name": name,
                    "guild": text(field(58)), "alliance": text(field(79)), "map": field(8).map(log::value_json),
                }));
            }
            (4, Some(NEW_CHARACTER)) => {
                let Some(object) = wire.integer(0) else { return };
                let entity = Entity { kind: "player", name: text(field(1)).unwrap_or_default(), guid: guid(field(7)), mob: None };
                out.push(json!({
                    "t": time, "type": "entity", "id": object, "kind": "player", "name": entity.name, "guid": entity.guid,
                    "guild": text(field(8)), "alliance": text(field(51)),
                }));
                self.entities.insert(object, entity);
            }
            (4, Some(NEW_MOB)) => {
                let Some(object) = wire.integer(0) else { return };
                let mob = wire.integer(1);
                let name = mob.map_or_else(|| "mob".into(), |m| format!("mob {m}"));
                out.push(json!({ "t": time, "type": "entity", "id": object, "kind": "mob", "mob": mob }));
                self.entities.insert(object, Entity { kind: "mob", name, guid: None, mob });
            }
            (4, Some(code @ (HEALTH_UPDATE | HEALTH_UPDATES))) => self.health(time, code == HEALTH_UPDATE, wire, out),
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
                out.push(self.party_record(time, "list"));
            }
            (4, Some(PARTY_DISBANDED)) => {
                self.party.clear();
                self.notes.push("party disbanded".into());
                out.push(self.party_record(time, "disbanded"));
            }
            (4, Some(PARTY_JOINED)) => {
                let (Some(id), Some(name)) = (guid(field(1)), text(field(2))) else { return };
                self.party.retain(|m| m.guid != id);
                self.party.push(Member { guid: id, name: name.clone() });
                self.notes.push(format!("{name} joined the party"));
                out.push(self.party_record(time, "joined"));
            }
            (4, Some(PARTY_LEFT)) => {
                let Some(id) = guid(field(1)) else { return };
                if self.me.as_ref().is_some_and(|me| me.1 == id) {
                    self.party.clear();
                    self.notes.push("you left the party".into());
                } else if let Some(gone) = self.party.iter().position(|m| m.guid == id) {
                    let member = self.party.remove(gone);
                    self.notes.push(format!("{} left the party", member.name));
                }
                out.push(self.party_record(time, "left"));
            }
            _ => {}
        }
    }

    fn health(&mut self, time: i64, single: bool, wire: &WireMessage, out: &mut Vec<Value>) {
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
            let source = part(6).and_then(Element::integer);
            let spell = part(7).and_then(Element::integer);
            self.hits += 1;
            let source_name = self.name(source);
            let target_name = self.name(target);
            let totals = self.totals.entry(source_name.clone()).or_default();
            if delta < 0.0 {
                totals.damage -= delta;
                *totals.targets.entry(target_name.clone()).or_default() -= delta;
                self.totals.entry(target_name).or_default().taken -= delta;
            } else {
                totals.healing += delta;
            }
            out.push(json!({
                "t": time, "type": "hit", "effect": if delta < 0.0 { "damage" } else { "heal" },
                "value": delta.abs(), "delta": delta, "spell": spell,
                "source": self.label(source), "target": self.label(target),
            }));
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

    fn run(tracker: &mut Tracker, wire: WireMessage<'static>) -> Vec<Value> {
        let mut out = Vec::new();
        tracker.observe(1, Direction::In, &wire, &mut out);
        out
    }

    #[test]
    fn hits_name_the_source_and_the_target() {
        let mut tracker = Tracker::default();
        let hero = vec![7u8; 16];
        run(&mut tracker, WireMessage::new(3, 1, Some(0), vec![(0, Wire::from(10i64)), (1, Wire::from(hero.clone())), (2, Wire::from("Hero")), (253, Wire::from(2i16))]));
        run(&mut tracker, event(123, vec![(0, Wire::from(50i64)), (1, Wire::from(812i32))]));
        let out = run(&mut tracker, event(6, vec![(0, Wire::from(50i64)), (2, Wire::from(-120.0f32)), (6, Wire::from(10i64)), (7, Wire::from(1500i32))]));
        assert_eq!(out[0]["type"], "hit");
        assert_eq!(out[0]["effect"], "damage");
        assert_eq!(out[0]["value"], 120.0);
        assert_eq!(out[0]["source"]["name"], "Hero");
        assert_eq!(out[0]["source"]["party"], true);
        assert_eq!(out[0]["target"]["mob"], 812);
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
        assert_eq!(out[1]["effect"], "heal");
        assert_eq!(out[1]["source"]["id"], 2);
    }

    #[test]
    fn the_party_follows_its_events() {
        let mut tracker = Tracker::default();
        let mut ids = vec![1u8; 16];
        ids.extend([2u8; 16]);
        let out = run(&mut tracker, event(230, vec![(8, Wire::from(ids)), (9, Wire::Array(vec![Wire::from("A"), Wire::from("B")].into()))]));
        assert_eq!(out[0]["members"].as_array().unwrap().len(), 2);
        run(&mut tracker, event(234, vec![(1, Wire::from(vec![1u8; 16]))]));
        assert_eq!(tracker.party_names(), ["B"]);
        run(&mut tracker, event(232, vec![(1, Wire::from(vec![3u8; 16])), (2, Wire::from("C"))]));
        assert_eq!(tracker.party_names(), ["B", "C"]);
    }
}

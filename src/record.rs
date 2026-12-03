use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const EXTENSION: &str = "msgpack.zst";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Actor {
    pub id: Option<i64>,
    pub kind: String,
    pub name: Option<String>,
    pub guid: Option<String>,
    pub mob: Option<i64>,
    pub party: bool,
}

impl Actor {
    pub fn label(&self) -> String {
        match (&self.name, self.id) {
            (Some(name), _) if !name.is_empty() => name.clone(),
            (_, Some(id)) => format!("#{id}"),
            _ => "?".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub guid: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Record {
    Session {
        t: i64,
        version: String,
        source: String,
    },
    Packet {
        t: i64,
        dir: String,
        kind: String,
        code: Option<i64>,
        result: Option<i64>,
        params: serde_json::Value,
    },
    Join {
        t: i64,
        object: i64,
        guid: String,
        name: String,
        guild: Option<String>,
        alliance: Option<String>,
        map: Option<String>,
    },
    Leave {
        t: i64,
        destination: Option<String>,
    },
    Entity {
        t: i64,
        actor: Actor,
        guild: Option<String>,
        alliance: Option<String>,
    },
    Party {
        t: i64,
        event: String,
        members: Vec<Member>,
    },
    Hit {
        t: i64,
        effect: String,
        value: f64,
        spell: Option<i64>,
        source: Actor,
        target: Actor,
    },
    End {
        t: i64,
    },
}

impl Record {
    pub fn time(&self) -> i64 {
        match self {
            Record::Session { t, .. }
            | Record::Packet { t, .. }
            | Record::Join { t, .. }
            | Record::Leave { t, .. }
            | Record::Entity { t, .. }
            | Record::Party { t, .. }
            | Record::Hit { t, .. }
            | Record::End { t } => *t,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Record::Session { .. } => "session",
            Record::Packet { .. } => "packet",
            Record::Join { .. } => "join",
            Record::Leave { .. } => "leave",
            Record::Entity { .. } => "entity",
            Record::Party { .. } => "party",
            Record::Hit { .. } => "hit",
            Record::End { .. } => "end",
        }
    }
}

pub struct Writer {
    out: zstd::Encoder<'static, BufWriter<File>>,
    pub records: u64,
    pending: bool,
}

impl Writer {
    pub fn create(path: &Path) -> io::Result<Self> {
        let file = BufWriter::with_capacity(1 << 16, File::create(path)?);
        Ok(Self { out: zstd::Encoder::new(file, 3)?, records: 0, pending: false })
    }

    pub fn write(&mut self, record: &Record) {
        if rmp_serde::encode::write_named(&mut self.out, record).is_ok() {
            self.records += 1;
            self.pending = true;
        }
    }

    /// Ends the current zstd block and hands it to the OS, so everything written so far survives a crash. The
    /// compression window carries over, so frequent flushes cost little size.
    pub fn flush(&mut self) {
        if std::mem::take(&mut self.pending) {
            let _ = self.out.flush();
        }
    }

    pub fn finish(self) -> io::Result<()> {
        self.out.finish()?.flush()
    }
}

pub struct Reader {
    input: zstd::Decoder<'static, BufReader<File>>,
}

impl Reader {
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self { input: zstd::Decoder::new(File::open(path)?)? })
    }
}

impl Iterator for Reader {
    type Item = Record;

    /// Stops at the end of the file, or at a record cut short (a capture that was killed).
    fn next(&mut self) -> Option<Record> {
        let mut probe = [0u8; 1];
        match self.input.read(&mut probe) {
            Ok(1) => {}
            _ => return None,
        }
        let chained = (&probe[..]).chain(&mut self.input);
        let mut decoder = rmp_serde::Deserializer::new(chained);
        Record::deserialize(&mut decoder).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_survive_a_round_trip() {
        let dir = std::env::temp_dir().join(format!("combatlog-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("round.msgpack.zst");
        let hit = Record::Hit {
            t: 5,
            effect: "damage".into(),
            value: 120.5,
            spell: Some(1500),
            source: Actor { id: Some(10), kind: "player".into(), name: Some("Hero".into()), party: true, ..Default::default() },
            target: Actor { id: Some(50), kind: "mob".into(), mob: Some(812), ..Default::default() },
        };
        let packet = Record::Packet { t: 6, dir: "in".into(), kind: "event".into(), code: Some(6), result: None, params: serde_json::json!({ "0": 50, "2": -120.5 }) };
        let mut writer = Writer::create(&path).unwrap();
        writer.write(&hit);
        writer.write(&packet);
        writer.finish().unwrap();
        let read: Vec<Record> = Reader::open(&path).unwrap().collect();
        assert_eq!(read, vec![hit, packet]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn records_can_be_read_while_the_file_is_still_open() {
        let dir = std::env::temp_dir().join(format!("combatlog-live-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("live.msgpack.zst");
        let mut writer = Writer::create(&path).unwrap();
        for t in 0..3 {
            writer.write(&Record::End { t });
            writer.flush();
            assert_eq!(Reader::open(&path).unwrap().count(), t as usize + 1);
        }
        drop(writer);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_cut_short_keeps_what_was_flushed() {
        let dir = std::env::temp_dir().join(format!("combatlog-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cut.msgpack.zst");
        let mut writer = Writer::create(&path).unwrap();
        for t in 0..100 {
            writer.write(&Record::End { t });
        }
        writer.flush();
        std::mem::forget(writer);
        let read: Vec<Record> = Reader::open(&path).unwrap().collect();
        assert_eq!(read.len(), 100);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

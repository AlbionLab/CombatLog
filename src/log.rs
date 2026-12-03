use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use meter_core::capture::protocol18::{Value as Wire, WireMessage};
use serde_json::{Map, Value, json};

pub struct Log {
    path: PathBuf,
    out: BufWriter<File>,
    pub lines: u64,
}

impl Log {
    pub fn create(dir: &Path, name: &str) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(name);
        let out = BufWriter::with_capacity(1 << 16, File::create(&path)?);
        Ok(Self { path, out, lines: 0 })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&mut self, record: Value) {
        if serde_json::to_writer(&mut self.out, &record).is_ok() && self.out.write_all(b"\n").is_ok() {
            self.lines += 1;
        }
    }

    pub fn flush(&mut self) {
        let _ = self.out.flush();
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        self.flush();
    }
}

pub fn kind(wire: &WireMessage) -> &'static str {
    match wire.kind {
        2 => "request",
        3 => "response",
        4 => "event",
        _ => "other",
    }
}

pub fn code(wire: &WireMessage) -> Option<i64> {
    wire.integer(if wire.kind == 4 { 252 } else { 253 })
}

pub fn message(wire: &WireMessage) -> Value {
    let mut params = Map::new();
    for (key, value) in wire.parameters.iter() {
        params.insert(key.to_string(), value_json(value));
    }
    let mut out = json!({ "kind": kind(wire), "code": code(wire), "params": params });
    if let Some(result) = wire.return_code {
        out["result"] = json!(result);
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn float(value: f64) -> Value {
    serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
}

pub fn value_json(value: &Wire) -> Value {
    match value {
        Wire::Null => Value::Null,
        Wire::Bool(v) => json!(v),
        Wire::Byte(v) => json!(v),
        Wire::Short(v) => json!(v),
        Wire::Int(v) => json!(v),
        Wire::Long(v) => json!(v),
        Wire::Float(v) => float(f64::from(*v)),
        Wire::Double(v) => float(*v),
        Wire::String(v) => json!(v),
        Wire::Bytes(v) => match value.as_guid() {
            Some(guid) => json!({ "guid": guid.to_string() }),
            None => json!({ "hex": hex(v) }),
        },
        Wire::Bools(count, bits) => Value::Array((0..*count).map(|i| json!(bits[i / 8] & (1 << (i % 8)) != 0)).collect()),
        Wire::Array(items) => Value::Array(items.iter().map(value_json).collect()),
        Wire::Map(pairs) => Value::Array(pairs.iter().map(|(k, v)| json!([value_json(k), value_json(v)])).collect()),
        Wire::Opaque(code, bytes) => json!({ "type": code, "hex": hex(bytes) }),
        Wire::Opaques(code, items) => json!({ "type": code, "items": items.iter().map(|b| hex(b)).collect::<Vec<_>>() }),
        Wire::Message(inner) => inner.first().map_or(Value::Null, message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_become_plain_json() {
        let wire = WireMessage::new(4, 1, None, vec![(0, Wire::from(42i32)), (2, Wire::from(-150.5f32)), (5, Wire::bools(&[true, false, true])), (252, Wire::from(6i16))]);
        let out = message(&wire);
        assert_eq!(out["kind"], "event");
        assert_eq!(out["code"], 6);
        assert_eq!(out["params"]["0"], 42);
        assert_eq!(out["params"]["2"], -150.5);
        assert_eq!(out["params"]["5"], json!([true, false, true]));
    }

    #[test]
    fn sixteen_bytes_read_as_a_guid() {
        let out = value_json(&Wire::from(vec![1u8; 16]));
        assert_eq!(out["guid"], "01010101-0101-0101-0101-010101010101");
        assert_eq!(value_json(&Wire::from(vec![0xabu8, 0x01]))["hex"], "ab01");
    }
}

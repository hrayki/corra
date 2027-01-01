use std::sync::Mutex;

use rusqlite::Connection;
use rusqlite::functions::{Context, FunctionFlags};
use rusqlite::types::Value;
use zstd::bulk::{Compressor, Decompressor};

pub const DATA_COLUMN: &str = "data TEXT GENERATED ALWAYS AS (CASE typeof(packed) WHEN 'blob' THEN unpack(packed) ELSE packed END) VIRTUAL";
pub const WORTH_PACKING: u32 = 1024;

const LEVEL: i32 = 3;
const LONGEST: usize = 1 << 30;

fn failed(e: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> rusqlite::Error {
    rusqlite::Error::UserFunctionError(e.into())
}

fn text<'a>(ctx: &'a Context<'_>) -> rusqlite::Result<&'a str> {
    Ok(ctx.get_raw(0).as_str()?)
}

pub fn teach(c: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_INNOCUOUS;
    let packing = Mutex::new(Compressor::new(LEVEL).map_err(failed)?);
    c.create_scalar_function("pack", 1, flags, move |ctx| {
        let text = text(ctx)?;
        if text.len() >= WORTH_PACKING as usize {
            let packed = packing.lock().unwrap().compress(text.as_bytes());
            let packed = packed.map_err(failed)?;
            if packed.len() < text.len() / 4 * 3 {
                return Ok(Value::Blob(packed));
            }
        }
        Ok(Value::Text(text.to_string()))
    })?;
    let unpacking = Mutex::new(Decompressor::new().map_err(failed)?);
    c.create_scalar_function("unpack", 1, flags, move |ctx| {
        let packed = ctx.get_raw(0).as_blob()?;
        let bytes = unpacking.lock().unwrap().decompress(packed, LONGEST);
        String::from_utf8(bytes.map_err(failed)?).map_err(failed)
    })
}

pub fn open(path: impl AsRef<std::path::Path>) -> rusqlite::Result<Connection> {
    let c = Connection::open(path)?;
    teach(&c)?;
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_event_is_kept_packed_and_reads_as_the_text_it_was() {
        let c = open(":memory:").unwrap();
        crate::schema::create(&c).unwrap();
        c.pragma_update(None, "foreign_keys", false).unwrap();
        let long = serde_json::json!({ "id": "é", "output": "the same line\n".repeat(1000) });
        let mut seed = 7u32;
        let noise: String = (0..3000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                char::from(b'!' + (seed >> 24) as u8 % 90)
            })
            .collect();
        let texts = [long.to_string(), "{\"id\":\"short\"}".into(), noise];
        for (seq, text) in (0i64..).zip(&texts) {
            c.execute(
                "INSERT INTO events(thread, seq, ts, kind, packed) VALUES ('t', ?1, 0, 'k', pack(?2))",
                rusqlite::params![seq, text],
            )
            .unwrap();
        }
        let rows: Vec<(String, i64, String)> = c
            .prepare("SELECT typeof(packed), octet_length(packed), data FROM events ORDER BY seq")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(rows.iter().map(|r| &r.2).eq(&texts));
        let kinds: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
        assert_eq!(kinds, ["blob", "text", "text"]);
        assert!(rows[0].1 < 200, "{} bytes", rows[0].1);
        let found = "SELECT seq FROM events WHERE json_extract(data, '$.id') = 'é' AND data LIKE '%same line%'";
        assert_eq!(c.query_row(found, [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    }
}

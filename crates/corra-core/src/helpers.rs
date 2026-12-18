pub fn json<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "null".into())
}

pub fn parse<T: serde::de::DeserializeOwned + Default>(s: Option<String>) -> T {
    s.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn from_json<T: serde::de::DeserializeOwned>(column: usize, s: String) -> rusqlite::Result<T> {
    serde_json::from_str(&s).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, Box::new(e))
    })
}

pub trait Readable<T> {
    fn readable(self, what: &str) -> rusqlite::Result<Vec<T>>;
}

impl<T, I: Iterator<Item = rusqlite::Result<T>>> Readable<T> for I {
    fn readable(self, what: &str) -> rusqlite::Result<Vec<T>> {
        let mut out = Vec::new();
        for row in self {
            match row {
                Ok(v) => out.push(v),
                Err(
                    e @ (rusqlite::Error::FromSqlConversionFailure(..)
                    | rusqlite::Error::InvalidColumnType(..)
                    | rusqlite::Error::IntegralValueOutOfRange(..)),
                ) => tracing::warn!("skipped a row of {what} that can't be read: {e}"),
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }
}

pub fn uuid(s: String) -> uuid::Uuid {
    s.parse().unwrap_or_default()
}

pub fn opt_uuid(s: Option<String>) -> Option<uuid::Uuid> {
    s.and_then(|s| s.parse().ok())
}

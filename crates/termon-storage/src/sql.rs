//! Conversions between domain values and their SQLite text representations.

use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use uuid::Uuid;

use crate::error::{Result, StorageError};

pub(crate) fn now() -> OffsetDateTime {
    // Store whole seconds in UTC so round-trips compare equal.
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now)
}

pub(crate) fn format_time(value: OffsetDateTime) -> Result<String> {
    value
        .format(&Rfc3339)
        .map_err(|error| StorageError::Corrupt(format!("unformattable timestamp: {error}")))
}

pub(crate) fn parse_time(value: &str) -> Result<OffsetDateTime> {
    OffsetDateTime::parse(value, &Rfc3339)
        .map_err(|error| StorageError::Corrupt(format!("timestamp {value:?}: {error}")))
}

pub(crate) fn parse_uuid(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|error| StorageError::Corrupt(format!("id {value:?}: {error}")))
}

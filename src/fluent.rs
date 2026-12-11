use crate::{
    error::{Result, WireError, require},
    mapping,
    otlp::Event,
};
use flate2::read::MultiGzDecoder;
use rmpv::Value;
use std::io::{Cursor, ErrorKind, Read};

pub const MAX_FRAME: usize = 256 * 1024;
pub const GENEVA_FRAME_LIMIT: usize = 65_360;
const MAX_RECORDS: usize = 512;

pub fn read_value(bytes: &[u8]) -> Result<Option<(Value, usize)>> {
    let mut cursor = Cursor::new(bytes);
    match rmpv::decode::read_value_with_max_depth(&mut cursor, 32) {
        Ok(value) => {
            let consumed = cursor.position() as usize;
            require(
                consumed <= MAX_FRAME,
                "MessagePack frame exceeds safety limit",
            )?;
            Ok(Some((value, consumed)))
        }
        Err(rmpv::decode::Error::InvalidMarkerRead(error))
        | Err(rmpv::decode::Error::InvalidDataRead(error))
            if error.kind() == ErrorKind::UnexpectedEof =>
        {
            require(
                bytes.len() < MAX_FRAME,
                "incomplete frame exceeds safety limit",
            )?;
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

pub fn decode(frame: &Value) -> Result<Vec<Event>> {
    let parts = frame
        .as_array()
        .ok_or(WireError::Invalid("Fluent frame must be an array"))?;
    require(
        (2..=3).contains(&parts.len()),
        "invalid Fluent frame length",
    )?;
    let tag = parts[0]
        .as_str()
        .ok_or(WireError::Invalid("Fluent tag must be UTF-8 text"))?;
    let options = parts.get(2).map(mapping::map).transpose()?;
    if let Some(options) = options {
        require(
            mapping::get(options, "chunk").is_none(),
            "acknowledged Fluent chunks are not supported",
        )?;
    }
    let compression = options
        .and_then(|options| mapping::get(options, "compressed"))
        .map(|value| {
            value
                .as_str()
                .ok_or(WireError::Invalid("invalid Fluent compression option"))
        })
        .transpose()?;
    require(
        matches!(compression, None | Some("text") | Some("gzip")),
        "unsupported Fluent compression",
    )?;
    match &parts[1] {
        Value::Array(entries) => {
            require(compression != Some("gzip"), "gzip requires packed entries")?;
            require(entries.len() <= MAX_RECORDS, "too many Fluent records")?;
            entries.iter().map(|value| entry(tag, value)).collect()
        }
        Value::Binary(bytes) => packed(tag, bytes, compression),
        Value::String(bytes) => packed(tag, bytes.as_bytes(), compression),
        _ => Err(WireError::Invalid("unsupported Fluent payload")),
    }
}

fn entry(tag: &str, value: &Value) -> Result<Event> {
    let entry = value
        .as_array()
        .filter(|value| value.len() == 2)
        .ok_or(WireError::Invalid("invalid Fluent entry"))?;
    mapping::record(tag, &entry[0], &entry[1])
}

fn packed(tag: &str, bytes: &[u8], compression: Option<&str>) -> Result<Vec<Event>> {
    let mut inflated = Vec::new();
    let bytes = if compression == Some("gzip") {
        MultiGzDecoder::new(bytes)
            .take((MAX_FRAME + 1) as u64)
            .read_to_end(&mut inflated)?;
        require(
            inflated.len() <= MAX_FRAME,
            "gzip expansion exceeds safety limit",
        )?;
        inflated.as_slice()
    } else {
        bytes
    };
    let mut remaining = bytes;
    let mut result = Vec::new();
    while !remaining.is_empty() {
        require(result.len() < MAX_RECORDS, "too many packed Fluent records")?;
        let (value, consumed) =
            read_value(remaining)?.ok_or(WireError::Invalid("truncated packed Fluent entry"))?;
        result.push(entry(tag, &value)?);
        remaining = &remaining[consumed..];
    }
    Ok(result)
}

use crate::{
    error::{Result, WireError, require},
    otlp::{self, AnyValue, ArrayValue, KeyValue, KeyValueList, Resource, any_value},
};
use opentelemetry_proto::tonic::{
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
    trace::v1::{ResourceSpans, ScopeSpans, Span, Status, span},
};
use rmpv::Value;
use std::collections::BTreeSet;

pub type Map = Vec<(Value, Value)>;

pub fn map(value: &Value) -> Result<&Map> {
    let entries = value
        .as_map()
        .ok_or(WireError::Invalid("expected a record map"))?;
    let mut keys = BTreeSet::new();
    for (key, _) in entries {
        let key = key
            .as_str()
            .ok_or(WireError::Invalid("map key must be UTF-8 text"))?;
        require(keys.insert(key), "duplicate record key")?;
    }
    Ok(entries)
}

pub fn get<'a>(map: &'a Map, key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(name, _)| name.as_str() == Some(key))
        .map(|(_, value)| value)
}

fn text<'a>(map: &'a Map, key: &str) -> Result<Option<&'a str>> {
    get(map, key)
        .map(|value| {
            value
                .as_str()
                .ok_or(WireError::Invalid("expected a UTF-8 string field"))
        })
        .transpose()
}

pub fn any(value: &Value) -> Result<AnyValue> {
    let value = match value {
        Value::Nil => return Ok(AnyValue::default()),
        Value::Boolean(value) => any_value::Value::BoolValue(*value),
        Value::Integer(value) => match value.as_i64() {
            Some(value) => any_value::Value::IntValue(value),
            None => any_value::Value::StringValue(value.to_string()),
        },
        Value::F32(value) => {
            require(value.is_finite(), "non-finite attribute")?;
            any_value::Value::DoubleValue(f64::from(*value))
        }
        Value::F64(value) => {
            require(value.is_finite(), "non-finite attribute")?;
            any_value::Value::DoubleValue(*value)
        }
        Value::String(value) => any_value::Value::StringValue(
            value
                .as_str()
                .ok_or(WireError::Invalid("invalid UTF-8 string"))?
                .to_owned(),
        ),
        Value::Binary(value) => any_value::Value::BytesValue(value.clone()),
        Value::Array(values) => any_value::Value::ArrayValue(ArrayValue {
            values: values.iter().map(any).collect::<Result<_>>()?,
        }),
        Value::Map(_) => any_value::Value::KvlistValue(KeyValueList {
            values: attributes(map(value)?, &[])?,
        }),
        Value::Ext(-1 | 0, _) => {
            let nanos = timestamp(value)?;
            let dt = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(nanos))
                .map_err(|_| WireError::Invalid("timestamp outside RFC3339 range"))?;
            let formatted = if dt.nanosecond() == 0 {
                format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
                    dt.year(),
                    dt.month() as u8,
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second(),
                )
            } else {
                let frac = format!("{:09}", dt.nanosecond());
                let frac = frac.trim_end_matches('0');
                format!(
                    "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{frac}Z",
                    dt.year(),
                    dt.month() as u8,
                    dt.day(),
                    dt.hour(),
                    dt.minute(),
                    dt.second(),
                )
            };
            any_value::Value::StringValue(formatted)
        }
        Value::Ext(_, _) => return Err(WireError::Invalid("unsupported attribute extension")),
    };
    Ok(AnyValue { value: Some(value) })
}

fn attributes(map: &Map, excluded: &[&str]) -> Result<Vec<KeyValue>> {
    map.iter()
        .filter(|(key, _)| !excluded.contains(&key.as_str().unwrap_or("")))
        .map(|(key, value)| {
            Ok(otlp::attribute(
                key.as_str()
                    .ok_or(WireError::Invalid("invalid attribute key"))?,
                any(value)?,
            ))
        })
        .collect()
}

pub fn timestamp(value: &Value) -> Result<u64> {
    if let Some(seconds) = value.as_u64() {
        return seconds
            .checked_mul(1_000_000_000)
            .ok_or(WireError::Invalid("timestamp overflows Unix nanoseconds"));
    }
    if let Some(value) = value.as_str() {
        let time =
            time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                .map_err(|_| WireError::Invalid("invalid RFC3339 timestamp"))?;
        return u64::try_from(time.unix_timestamp_nanos())
            .map_err(|_| WireError::Invalid("timestamp outside Unix nanosecond range"));
    }
    if let Value::Ext(kind, bytes) = value {
        let (seconds, nanos) = match (*kind, bytes.as_slice()) {
            (-1, [a, b, c, d]) => (u64::from(u32::from_be_bytes([*a, *b, *c, *d])), 0),
            (-1, [a, b, c, d, e, f, g, h]) => {
                let packed = u64::from_be_bytes([*a, *b, *c, *d, *e, *f, *g, *h]);
                (packed & 0x3_ffff_ffff, packed >> 34)
            }
            (-1, [a, b, c, d, e, f, g, h, i, j, k, l]) => {
                let seconds = i64::from_be_bytes([*e, *f, *g, *h, *i, *j, *k, *l]);
                (
                    u64::try_from(seconds)
                        .map_err(|_| WireError::Invalid("pre-epoch timestamp"))?,
                    u64::from(u32::from_be_bytes([*a, *b, *c, *d])),
                )
            }
            // Fluent EventTime: seconds followed by nanoseconds.
            (0, [a, b, c, d, e, f, g, h]) => (
                u64::from(u32::from_be_bytes([*a, *b, *c, *d])),
                u64::from(u32::from_be_bytes([*e, *f, *g, *h])),
            ),
            _ => return Err(WireError::Invalid("unsupported timestamp extension")),
        };
        require(nanos < 1_000_000_000, "invalid nanoseconds component")?;
        return seconds
            .checked_mul(1_000_000_000)
            .and_then(|seconds| seconds.checked_add(nanos))
            .ok_or(WireError::Invalid("timestamp overflows Unix nanoseconds"));
    }
    Err(WireError::Invalid("unsupported timestamp"))
}

pub fn id(value: &str, bytes: usize) -> Result<Vec<u8>> {
    require(value.len() == bytes * 2, "invalid trace/span ID length")?;
    let result = value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16);
            let low = (pair[1] as char).to_digit(16);
            high.zip(low)
                .map(|(high, low)| (high * 16 + low) as u8)
                .ok_or(WireError::Invalid("invalid hexadecimal trace/span ID"))
        })
        .collect::<Result<Vec<_>>>()?;
    require(result.iter().any(|byte| *byte != 0), "zero trace/span ID")?;
    Ok(result)
}

fn correlation(map: &Map, key: &str, bytes: usize, required: bool) -> Result<Vec<u8>> {
    match text(map, key)? {
        Some(value) => id(value, bytes),
        None if !required => Ok(Vec::new()),
        None => Err(WireError::Invalid("span is missing a required ID")),
    }
}

fn resource(map: &Map) -> Result<Option<Resource>> {
    let mut attrs = Vec::new();
    for (target, aliases) in [
        ("service.name", ["env_cloud_role", "cloud.role"]),
        (
            "service.instance.id",
            ["env_cloud_roleInstance", "cloud.roleInstance"],
        ),
    ] {
        for key in aliases {
            if let Some(value) = text(map, key)? {
                attrs.push(otlp::attribute(target, otlp::string(value)));
                break;
            }
        }
    }
    Ok(Some(Resource {
        attributes: attrs,
        ..Default::default()
    }))
}

pub fn record(tag: &str, time: &Value, value: &Value) -> Result<otlp::Event> {
    let fields = map(value)?;
    let is_span = tag == "Span"
        || ["env_dt_traceId", "env_dt_spanId", "startTime"]
            .iter()
            .all(|key| get(fields, key).is_some());
    if is_span {
        trace(fields, time)
    } else {
        log(tag, fields, time)
    }
}

fn log(tag: &str, fields: &Map, time: &Value) -> Result<otlp::Event> {
    let mut attrs = attributes(
        fields,
        &[
            "env_time",
            "body",
            "severityNumber",
            "severityText",
            "env_dt_traceId",
            "env_dt_spanId",
        ],
    )?;
    attrs.push(otlp::attribute("geneva.table", otlp::string(tag)));
    let severity = get(fields, "severityNumber")
        .map(|value| {
            value
                .as_u64()
                .filter(|value| *value <= 24)
                .ok_or(WireError::Invalid("invalid OTLP severity number"))
        })
        .transpose()?
        .unwrap_or(0);
    Ok(otlp::Event::Log(ResourceLogs {
        resource: resource(fields)?,
        scope_logs: vec![ScopeLogs {
            scope: otlp::scope(),
            log_records: vec![LogRecord {
                time_unix_nano: timestamp(get(fields, "env_time").unwrap_or(time))?,
                severity_number: severity as i32,
                severity_text: text(fields, "severityText")?.unwrap_or("").into(),
                body: get(fields, "body").map(any).transpose()?,
                attributes: attrs,
                trace_id: correlation(fields, "env_dt_traceId", 16, false)?,
                span_id: correlation(fields, "env_dt_spanId", 8, false)?,
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    }))
}

fn trace(fields: &Map, time: &Value) -> Result<otlp::Event> {
    let start = timestamp(
        get(fields, "startTime").ok_or(WireError::Invalid("span is missing startTime"))?,
    )?;
    let end = timestamp(get(fields, "env_time").unwrap_or(time))?;
    require(end >= start, "span ends before it starts")?;
    let kind = match get(fields, "kind") {
        None => 1,
        Some(value) => match value.as_u64() {
            Some(kind @ 0..=4) => (kind + 1) as i32,
            _ => return Err(WireError::Invalid("invalid .NET ActivityKind")),
        },
    };
    let success = get(fields, "success")
        .map(|value| {
            value
                .as_bool()
                .ok_or(WireError::Invalid("invalid span success"))
        })
        .transpose()?;
    let links = get(fields, "links")
        .map(|value| {
            value
                .as_array()
                .ok_or(WireError::Invalid("links must be an array"))?
                .iter()
                .map(|value| {
                    let link = map(value)?;
                    Ok(span::Link {
                        trace_id: correlation(link, "toTraceId", 16, true)?,
                        span_id: correlation(link, "toSpanId", 8, true)?,
                        attributes: attributes(link, &["toTraceId", "toSpanId"])?,
                        ..Default::default()
                    })
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?
        .unwrap_or_default();
    let events = get(fields, "events")
        .map(|value| {
            value
                .as_array()
                .ok_or(WireError::Invalid("events must be an array"))?
                .iter()
                .map(|value| {
                    let event = map(value)?;
                    Ok(span::Event {
                        time_unix_nano: timestamp(
                            get(event, "time").ok_or(WireError::Invalid("event missing time"))?,
                        )?,
                        name: text(event, "name")?
                            .ok_or(WireError::Invalid("event missing name"))?
                            .into(),
                        attributes: attributes(event, &["time", "name"])?,
                        ..Default::default()
                    })
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?
        .unwrap_or_default();
    Ok(otlp::Event::Trace(ResourceSpans {
        resource: resource(fields)?,
        scope_spans: vec![ScopeSpans {
            scope: otlp::scope(),
            spans: vec![Span {
                trace_id: correlation(fields, "env_dt_traceId", 16, true)?,
                span_id: correlation(fields, "env_dt_spanId", 8, true)?,
                parent_span_id: correlation(fields, "parentId", 8, false)?,
                trace_state: text(fields, "traceState")?.unwrap_or("").into(),
                name: text(fields, "name")?
                    .ok_or(WireError::Invalid("span is missing name"))?
                    .into(),
                kind,
                start_time_unix_nano: start,
                end_time_unix_nano: end,
                status: Some(Status {
                    code: match success {
                        Some(true) => 1,
                        Some(false) => 2,
                        None => 0,
                    },
                    message: text(fields, "statusMessage")?.unwrap_or("").into(),
                }),
                links,
                events,
                attributes: attributes(
                    fields,
                    &[
                        "env_dt_traceId",
                        "env_dt_spanId",
                        "env_time",
                        "startTime",
                        "parentId",
                        "traceState",
                        "name",
                        "kind",
                        "success",
                        "statusMessage",
                        "links",
                        "events",
                    ],
                )?,
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    }))
}

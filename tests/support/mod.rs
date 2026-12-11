#![allow(
    dead_code,
    reason = "wire fixtures are shared by independent test binaries"
)]

use rmpv::Value;

pub fn map(fields: &[(&str, Value)]) -> Value {
    Value::Map(
        fields
            .iter()
            .map(|(key, value)| (Value::from(*key), value.clone()))
            .collect(),
    )
}

pub fn time(seconds: u64, nanos: u32) -> Value {
    let mut bytes = nanos.to_be_bytes().to_vec();
    bytes.extend_from_slice(&(seconds as i64).to_be_bytes());
    Value::Ext(-1, bytes)
}

pub fn log(body: impl Into<Value>) -> Value {
    map(&[
        ("env_time", time(1_700_000_000, 123_456_700)),
        ("body", body.into()),
        ("severityNumber", 9.into()),
        ("severityText", "Information".into()),
        ("env_cloud_role", "probe-service".into()),
        ("env_cloud_roleInstance", "probe-instance".into()),
        ("env_dt_traceId", "0123456789abcdef0123456789abcdef".into()),
        ("env_dt_spanId", "0123456789abcdef".into()),
        ("env_properties", map(&[("custom", 42.into())])),
    ])
}

pub fn span() -> Value {
    map(&[
        ("env_time", time(1_700_000_001, 123_456_700)),
        ("startTime", time(1_700_000_000, 123_456_700)),
        ("env_dt_traceId", "0123456789abcdef0123456789abcdef".into()),
        ("env_dt_spanId", "0123456789abcdef".into()),
        ("parentId", "abcdef0123456789".into()),
        ("name", "probe-span".into()),
        ("kind", 1.into()),
        ("success", false.into()),
        ("statusMessage", "synthetic error".into()),
        ("env_cloud_role", "probe-service".into()),
        (
            "links",
            Value::Array(vec![map(&[
                ("toTraceId", "abcdef0123456789abcdef0123456789".into()),
                ("toSpanId", "abcdef0123456789".into()),
            ])]),
        ),
    ])
}

pub fn fluent(tag: &str, records: Vec<Value>) -> Value {
    Value::Array(vec![
        tag.into(),
        Value::Array(
            records
                .into_iter()
                .map(|record| Value::Array(vec![time(1_700_000_000, 0), record]))
                .collect(),
        ),
        map(&[("TimeFormat", "DateTime".into())]),
    ])
}

pub fn pack(value: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, value).unwrap();
    bytes
}

pub fn tlv(tag: u8, value: &[u8]) -> Vec<u8> {
    let mut result = vec![tag];
    result.extend_from_slice(&(value.len() as u16).to_le_bytes());
    result.extend_from_slice(value);
    result
}

pub fn dimension_bytes(dimensions: &[(&str, &str)]) -> Vec<u8> {
    let mut result = (dimensions.len() as u16).to_le_bytes().to_vec();
    for value in dimensions
        .iter()
        .map(|(key, _)| key)
        .chain(dimensions.iter().map(|(_, value)| value))
    {
        result.extend_from_slice(&(value.len() as u16).to_le_bytes());
        result.extend_from_slice(value.as_bytes());
    }
    result
}

pub fn mdm_with(dimensions: &[(&str, &str)], values: Vec<Vec<u8>>) -> Vec<u8> {
    let mut body = Vec::new();
    for field in [
        tlv(3, b"probe.counter"),
        tlv(1, b"local-dev"),
        tlv(2, b"Probe"),
        tlv(4, &dimension_bytes(dimensions)),
    ]
    .into_iter()
    .chain(values)
    {
        body.extend_from_slice(&field);
    }
    let mut result = 70_u16.to_le_bytes().to_vec();
    result.extend_from_slice(&(body.len() as u16).to_le_bytes());
    result.extend(body);
    result
}

pub fn metric_value(value: u64) -> Vec<u8> {
    let mut result = 133_444_736_001_234_567_u64.to_le_bytes().to_vec();
    result.extend_from_slice(&value.to_le_bytes());
    tlv(5, &result)
}

pub fn mdm() -> Vec<u8> {
    mdm_with(
        &[("cloud.role", "probe-service"), ("region", "local")],
        vec![metric_value(7)],
    )
}

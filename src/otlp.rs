use opentelemetry_proto::tonic::{
    common::v1::InstrumentationScope, logs::v1::ResourceLogs, metrics::v1::ResourceMetrics,
    trace::v1::ResourceSpans,
};
use prost::Message;

pub use opentelemetry_proto::tonic::{
    common::v1::{AnyValue, ArrayValue, KeyValue, KeyValueList, any_value},
    resource::v1::Resource,
};

#[derive(Debug, Clone)]
pub enum Event {
    Log(ResourceLogs),
    Trace(ResourceSpans),
    Metric(ResourceMetrics),
}

impl Event {
    pub fn encoded_len(&self) -> usize {
        match self {
            Self::Log(value) => value.encoded_len(),
            Self::Trace(value) => value.encoded_len(),
            Self::Metric(value) => value.encoded_len(),
        }
    }
}

pub fn scope() -> Option<InstrumentationScope> {
    Some(InstrumentationScope {
        name: "montblanc.geneva".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        ..Default::default()
    })
}

pub fn string(value: impl Into<String>) -> AnyValue {
    AnyValue {
        value: Some(any_value::Value::StringValue(value.into())),
    }
}

pub fn attribute(key: impl Into<String>, value: AnyValue) -> KeyValue {
    KeyValue {
        key: key.into(),
        value: Some(value),
    }
}

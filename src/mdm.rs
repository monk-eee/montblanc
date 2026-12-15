use crate::{
    error::{Result, WireError, require},
    otlp::{self, Event, Resource},
};
use opentelemetry_proto::tonic::metrics::v1::{
    AggregationTemporality, Exemplar, Gauge, Histogram, HistogramDataPoint, Metric,
    NumberDataPoint, ResourceMetrics, ScopeMetrics, exemplar, metric, number_data_point,
};
use std::collections::{BTreeMap, BTreeSet};

const FILETIME_EPOCH: u64 = 116_444_736_000_000_000;

pub struct Decoded {
    pub event: Event,
    pub warnings: Vec<&'static str>,
}

pub fn decode(frame: &[u8], strict: bool) -> Result<Decoded> {
    let mut input = Input(frame);
    require(
        input.u16()? == 70,
        "unsupported MDM envelope event (expected TLV 70)",
    )?;
    let length = usize::from(input.u16()?);
    require(length == input.0.len(), "MDM envelope length mismatch")?;
    let mut fields = BTreeMap::new();
    while !input.0.is_empty() {
        let tag = input.byte()?;
        let length = usize::from(input.u16()?);
        require(
            matches!(tag, 1..=6 | 8 | 12 | 15),
            "unsupported MDM TLV payload type",
        )?;
        require(
            fields.insert(tag, input.take(length)?).is_none(),
            "duplicate MDM TLV payload",
        )?;
    }
    let account = utf8(required(&fields, 1)?)?;
    let namespace = utf8(required(&fields, 2)?)?;
    let name = utf8(required(&fields, 3)?)?;
    require(!name.is_empty(), "empty MDM metric name")?;
    let dimensions = dimensions(required(&fields, 4)?)?;
    let mut warnings = Vec::new();
    if dimensions.len() > 10 {
        warnings.push("Geneva metric has more than ten dimensions");
    }
    if name.len() > 255
        || !name.as_bytes()[0].is_ascii_alphabetic()
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-/".contains(&byte))
    {
        warnings.push("metric name exceeds Geneva/OTel naming limits");
    }
    if dimensions
        .iter()
        .any(|(key, value)| key.chars().count() > 256 || value.chars().count() > 1024)
    {
        warnings.push("Geneva metric dimension exceeds its size limit");
    }
    require(
        !strict || warnings.is_empty(),
        "strict Geneva metric validation failed",
    )?;
    let exemplars = fields
        .get(&15)
        .map(|bytes| exemplars(bytes))
        .transpose()?
        .unwrap_or_default();
    let attrs = dimensions
        .iter()
        .map(|(key, value)| otlp::attribute(*key, otlp::string(*value)))
        .collect::<Vec<_>>();
    let numeric = [5, 6, 8]
        .iter()
        .filter_map(|tag| fields.get(tag).map(|value| (*tag, *value)))
        .collect::<Vec<_>>();
    require(
        numeric.len() == 1,
        "MDM metric needs exactly one numeric payload",
    )?;
    let (tag, bytes) = numeric[0];
    let mut data = Input(bytes);
    let data = if tag == 8 {
        let count = u64::from(data.u32()?);
        require(data.u32()? == 0, "invalid histogram padding")?;
        let timestamp = filetime(data.u64()?)?;
        let sum = data.u64()? as f64;
        let min = data.u64()? as f64;
        let max = data.u64()? as f64;
        data.finish()?;
        require(min <= max, "histogram min exceeds max")?;
        let mut buckets = Input(required(&fields, 12)?);
        let pair_count = buckets.u16()?;
        // Geneva MDM TLV 12 encodes sparse (u64 bound, u32 count) pairs; .NET's Geneva
        // exporter can emit them unsorted or with duplicate truncated u64 bounds (for example
        // sub-second float durations truncated to 0). Merge and sort them so OTLP explicit
        // bounds are always strictly increasing without dropping the histogram.
        let mut merged = BTreeMap::<u64, u64>::new();
        let mut total = 0_u64;
        for _ in 0..pair_count {
            let bound = buckets.u64()?;
            let bucket_count = u64::from(buckets.u32()?);
            total = total
                .checked_add(bucket_count)
                .ok_or(WireError::Invalid("histogram count overflow"))?;
            let entry = merged.entry(bound).or_insert(0);
            *entry = entry
                .checked_add(bucket_count)
                .ok_or(WireError::Invalid("histogram count overflow"))?;
        }
        buckets.finish()?;
        require(total == count, "histogram buckets disagree with count")?;
        let bounds = merged.keys().map(|&bound| bound as f64).collect();
        let mut counts: Vec<u64> = merged.values().copied().collect();
        counts.push(0);
        let mut attrs = attrs;
        attrs.push(otlp::attribute(
            "geneva.histogram.bounds",
            otlp::string("exporter-encoded"),
        ));
        metric::Data::Histogram(Histogram {
            aggregation_temporality: AggregationTemporality::Delta as i32,
            data_points: vec![HistogramDataPoint {
                attributes: attrs,
                time_unix_nano: timestamp,
                count,
                sum: Some(sum),
                min: Some(min),
                max: Some(max),
                explicit_bounds: bounds,
                bucket_counts: counts,
                exemplars,
                ..Default::default()
            }],
        })
    } else {
        require(
            !fields.contains_key(&12),
            "scalar metric has histogram buckets",
        )?;
        let timestamp = filetime(data.u64()?)?;
        let value = if tag == 5 {
            let value = data.u64()?;
            match i64::try_from(value) {
                Ok(value) => number_data_point::Value::AsInt(value),
                Err(_) => {
                    return Err(WireError::Invalid(
                        "unsigned metric exceeds OTLP signed integer range",
                    ));
                }
            }
        } else {
            number_data_point::Value::AsDouble(data.double()?)
        };
        data.finish()?;
        metric::Data::Gauge(Gauge {
            data_points: vec![NumberDataPoint {
                attributes: attrs,
                time_unix_nano: timestamp,
                value: Some(value),
                exemplars,
                ..Default::default()
            }],
        })
    };
    let mut resource = vec![
        otlp::attribute("geneva.account", otlp::string(account)),
        otlp::attribute("geneva.namespace", otlp::string(namespace)),
    ];
    for (key, value) in dimensions {
        if matches!(key, "cloud.role" | "env_cloud_role") {
            require(
                !resource.iter().any(|field| field.key == "service.name"),
                "ambiguous metric cloud.role",
            )?;
            resource.push(otlp::attribute("service.name", otlp::string(value)));
        }
        if matches!(key, "cloud.roleInstance" | "env_cloud_roleInstance") {
            resource.push(otlp::attribute("service.instance.id", otlp::string(value)));
        }
    }
    Ok(Decoded {
        event: Event::Metric(ResourceMetrics {
            resource: Some(Resource {
                attributes: resource,
                ..Default::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: otlp::scope(),
                metrics: vec![Metric {
                    name: name.into(),
                    data: Some(data),
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        }),
        warnings,
    })
}

fn required<'a>(fields: &BTreeMap<u8, &'a [u8]>, tag: u8) -> Result<&'a [u8]> {
    fields
        .get(&tag)
        .copied()
        .ok_or(WireError::Invalid("missing required MDM TLV field"))
}

fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| WireError::Invalid("invalid MDM UTF-8"))
}

fn dimensions(bytes: &[u8]) -> Result<Vec<(&str, &str)>> {
    let mut input = Input(bytes);
    let count = usize::from(input.u16()?);
    require(count <= 256, "dimension count exceeds safety limit")?;
    let mut keys = Vec::new();
    let mut unique = BTreeSet::new();
    for _ in 0..count {
        let key = input.string()?;
        require(
            !key.is_empty() && unique.insert(key),
            "empty/duplicate metric dimension",
        )?;
        keys.push(key);
    }
    let result = keys
        .into_iter()
        .map(|key| Ok((key, input.string()?)))
        .collect::<Result<_>>()?;
    input.finish()?;
    Ok(result)
}

fn filetime(value: u64) -> Result<u64> {
    value
        .checked_sub(FILETIME_EPOCH)
        .and_then(|ticks| ticks.checked_mul(100))
        .ok_or(WireError::Invalid("FILETIME outside Unix nanosecond range"))
}

fn exemplars(bytes: &[u8]) -> Result<Vec<Exemplar>> {
    let mut input = Input(bytes);
    require(
        input.byte()? == 0,
        "unsupported exemplar collection version",
    )?;
    let count = input.signed_varint()?;
    require(
        (0..=128).contains(&count),
        "exemplar count exceeds safety limit",
    )?;
    let mut result = Vec::new();
    for _ in 0..count {
        require(input.byte()? == 0, "unsupported exemplar version")?;
        let length = usize::from(input.byte()?);
        require(length >= 3, "invalid exemplar length")?;
        let mut item = Input(input.take(length - 2)?);
        let flags = item.byte()?;
        require(flags & !0x0f == 0, "unsupported exemplar flags")?;
        let value = if flags & 1 != 0 {
            exemplar::Value::AsInt(item.signed_varint()?)
        } else {
            exemplar::Value::AsDouble(item.double()?)
        };
        let labels = item.byte()?;
        let time_unix_nano = if flags & 2 != 0 { item.u64()? } else { 0 };
        let trace_id = if flags & 8 != 0 {
            item.take(16)?.to_vec()
        } else {
            Vec::new()
        };
        let span_id = if flags & 4 != 0 {
            item.take(8)?.to_vec()
        } else {
            Vec::new()
        };
        let mut filtered_attributes = Vec::new();
        for _ in 0..labels {
            let key = item.base128_string()?;
            let value = item.base128_string()?;
            filtered_attributes.push(otlp::attribute(key, otlp::string(value)));
        }
        item.finish()?;
        result.push(Exemplar {
            filtered_attributes,
            time_unix_nano,
            value: Some(value),
            trace_id,
            span_id,
        });
    }
    input.finish()?;
    Ok(result)
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8]> {
        require(length <= self.0.len(), "truncated MDM payload")?;
        let (head, tail) = self.0.split_at(length);
        self.0 = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.take(N)?
            .try_into()
            .map_err(|_| WireError::Invalid("invalid fixed-width MDM field"))
    }

    fn byte(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn double(&mut self) -> Result<f64> {
        let value = f64::from_le_bytes(self.array()?);
        require(value.is_finite(), "non-finite MDM value")?;
        Ok(value)
    }

    fn string(&mut self) -> Result<&'a str> {
        let length = usize::from(self.u16()?);
        utf8(self.take(length)?)
    }

    fn signed_varint(&mut self) -> Result<i64> {
        let first = self.byte()?;
        let negative = first & 0x40 != 0;
        let mut value = u64::from(first & 0x3f);
        let mut more = first & 0x80 != 0;
        let mut shift = 6;
        while more {
            require(shift < 63, "exemplar varint overflow")?;
            let byte = self.byte()?;
            let part = u64::from(byte & 0x7f);
            require(part <= u64::MAX >> shift, "exemplar varint overflow")?;
            value |= part << shift;
            more = byte & 0x80 != 0;
            shift += 7;
        }
        if negative && value == 1_u64 << 63 {
            return Ok(i64::MIN);
        }
        let value =
            i64::try_from(value).map_err(|_| WireError::Invalid("exemplar value overflow"))?;
        Ok(if negative { -value } else { value })
    }

    fn base128_string(&mut self) -> Result<&'a str> {
        let mut length = 0_usize;
        for shift in (0..21).step_by(7) {
            let byte = self.byte()?;
            length |= usize::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return utf8(self.take(length)?);
            }
        }
        Err(WireError::Invalid("exemplar string length overflow"))
    }

    fn finish(&self) -> Result<()> {
        require(self.0.is_empty(), "trailing bytes in MDM payload")
    }
}

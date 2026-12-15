mod support;

use flate2::{Compression, write::GzEncoder};
use montblanc::{
    config::Config,
    fluent, mapping, mdm,
    otlp::{self, Event, any_value},
    queue::Queue,
    stats::Stats,
};
use opentelemetry_proto::tonic::metrics::v1::{exemplar, metric, number_data_point};
use rmpv::Value;
use std::{io::Write, sync::Arc};
use support::*;

#[test]
fn geneva_timestamp_extensions_are_lossless_and_checked() {
    assert_eq!(
        mapping::timestamp(&time(1_700_000_000, 123_456_700)).unwrap(),
        1_700_000_000_123_456_700
    );
    assert_eq!(
        mapping::timestamp(&Value::Ext(-1, 42_u32.to_be_bytes().to_vec())).unwrap(),
        42_000_000_000
    );
    let packed = (123_456_700_u64 << 34) | 1_700_000_000;
    assert_eq!(
        mapping::timestamp(&Value::Ext(-1, packed.to_be_bytes().to_vec())).unwrap(),
        1_700_000_000_123_456_700
    );
    assert!(mapping::timestamp(&time(10, 1_000_000_000)).is_err());
    assert!(mapping::timestamp(&Value::from(u64::MAX)).is_err());
}

#[test]
fn log_maps_resource_correlation_audit_table_and_nested_part_c() {
    let events = fluent::decode(&fluent("OpenTelemetry.Audit.Geneva", vec![log("hello")])).unwrap();
    let Event::Log(resource) = &events[0] else {
        panic!()
    };
    assert!(
        resource
            .resource
            .as_ref()
            .unwrap()
            .attributes
            .contains(&otlp::attribute(
                "service.name",
                otlp::string("probe-service")
            ))
    );
    let log = &resource.scope_logs[0].log_records[0];
    assert_eq!(log.body, Some(otlp::string("hello")));
    assert_eq!(log.time_unix_nano, 1_700_000_000_123_456_700);
    assert_eq!(log.severity_number, 9);
    assert_eq!(
        log.trace_id,
        mapping::id("0123456789abcdef0123456789abcdef", 16).unwrap()
    );
    assert_eq!(log.span_id.len(), 8);
    assert!(log.attributes.contains(&otlp::attribute(
        "geneva.table",
        otlp::string("OpenTelemetry.Audit.Geneva")
    )));
    let custom = log
        .attributes
        .iter()
        .find(|field| field.key == "env_properties")
        .unwrap();
    assert!(matches!(
        custom.value.as_ref().unwrap().value,
        Some(any_value::Value::KvlistValue(_))
    ));
}

#[test]
fn trace_maps_dotnet_kind_parent_links_and_error_status() {
    let events = fluent::decode(&fluent("custom-span-table", vec![span()])).unwrap();
    let Event::Trace(resource) = &events[0] else {
        panic!()
    };
    let span = &resource.scope_spans[0].spans[0];
    assert_eq!(span.kind, 2);
    assert_eq!(span.name, "probe-span");
    assert_eq!(span.parent_span_id.len(), 8);
    assert_eq!(span.links.len(), 1);
    assert_eq!(
        span.links[0].trace_id,
        mapping::id("abcdef0123456789abcdef0123456789", 16).unwrap()
    );
    assert_eq!(span.status.as_ref().unwrap().code, 2);
    assert_eq!(span.status.as_ref().unwrap().message, "synthetic error");
    assert_eq!(
        span.end_time_unix_nano - span.start_time_unix_nano,
        1_000_000_000
    );
}

#[test]
fn fragmented_and_coalesced_messagepack_frames_have_exact_boundaries() {
    let frame = pack(&fluent("Log", vec![log("one")]));
    for split in 0..frame.len() {
        assert!(fluent::read_value(&frame[..split]).unwrap().is_none());
    }
    let combined = [frame.clone(), frame.clone()].concat();
    let (_, consumed) = fluent::read_value(&combined).unwrap().unwrap();
    assert_eq!(consumed, frame.len());
    assert_eq!(
        fluent::read_value(&combined[consumed..])
            .unwrap()
            .unwrap()
            .1,
        frame.len()
    );
}

#[test]
fn packed_forward_gzip_including_multiple_members_round_trips() {
    let entry = pack(&Value::Array(vec![1.into(), log("packed")]));
    for compressed in [false, true] {
        let payload = if compressed {
            let mut first = GzEncoder::new(Vec::new(), Compression::fast());
            first.write_all(&entry).unwrap();
            let first = first.finish().unwrap();
            [first.clone(), first].concat()
        } else {
            [entry.clone(), entry.clone()].concat()
        };
        let frame = Value::Array(vec![
            "Log".into(),
            Value::Binary(payload),
            map(&[(
                "compressed",
                if compressed { "gzip" } else { "text" }.into(),
            )]),
        ]);
        assert_eq!(fluent::decode(&frame).unwrap().len(), 2);
    }
}

#[test]
fn invalid_nested_and_oversized_inputs_do_not_become_valid_records() {
    let mut deep = vec![0x91; 100];
    deep.push(0xc0);
    assert!(fluent::read_value(&deep).is_err());
    assert!(fluent::read_value(&vec![0xdb; fluent::MAX_FRAME]).is_err());
    assert!(fluent::decode(&Value::Array(vec![])).is_err());
    assert!(mapping::id("0000000000000000", 8).is_err());
    assert!(mapping::id("zzzzzzzzzzzzzzzz", 8).is_err());
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder
        .write_all(&vec![b'a'; fluent::MAX_FRAME + 1])
        .unwrap();
    let frame = Value::Array(vec![
        "Log".into(),
        Value::Binary(encoder.finish().unwrap()),
        map(&[("compressed", "gzip".into())]),
    ]);
    assert!(fluent::decode(&frame).is_err());
}

#[test]
fn malformed_ids_duplicate_keys_and_invalid_kinds_are_errors() {
    assert!(fluent::decode(&fluent("Span", vec![log("missing start")])).is_err());
    let Value::Map(mut fields) = span() else {
        panic!()
    };
    fields.push(("kind".into(), 99.into()));
    let invalid = Value::Map(fields);
    assert!(fluent::decode(&fluent("Span", vec![invalid])).is_err());
    assert!(mapping::any(&Value::F64(f64::NAN)).is_err());
}

#[test]
fn mdm_decodes_filetime_keys_then_values_and_integer_without_precision_loss() {
    let decoded = mdm::decode(&mdm(), false).unwrap();
    let Event::Metric(resource) = decoded.event else {
        panic!()
    };
    let metric = &resource.scope_metrics[0].metrics[0];
    assert_eq!(metric.name, "probe.counter");
    let Some(metric::Data::Gauge(gauge)) = &metric.data else {
        panic!()
    };
    let point = &gauge.data_points[0];
    assert_eq!(point.value, Some(number_data_point::Value::AsInt(7)));
    assert_eq!(point.time_unix_nano, 1_700_000_000_123_456_700);
    assert!(
        point
            .attributes
            .contains(&otlp::attribute("region", otlp::string("local")))
    );
    assert!(
        resource
            .resource
            .unwrap()
            .attributes
            .contains(&otlp::attribute(
                "service.name",
                otlp::string("probe-service")
            ))
    );
}

#[test]
fn mdm_double_values_preserve_sign_and_strict_validation_is_explicit() {
    let mut bytes = 133_444_736_001_234_567_u64.to_le_bytes().to_vec();
    bytes.extend_from_slice(&(-2.5_f64).to_le_bytes());
    let frame = mdm_with(&[], vec![tlv(6, &bytes)]);
    let Event::Metric(resource) = mdm::decode(&frame, true).unwrap().event else {
        panic!()
    };
    let Some(metric::Data::Gauge(gauge)) = &resource.scope_metrics[0].metrics[0].data else {
        panic!()
    };
    assert_eq!(
        gauge.data_points[0].value,
        Some(number_data_point::Value::AsDouble(-2.5))
    );
    let names = (0..11).map(|i| format!("dim{i}")).collect::<Vec<_>>();
    let dimensions = names
        .iter()
        .map(|key| (key.as_str(), "v"))
        .collect::<Vec<_>>();
    let oversized = mdm_with(&dimensions, vec![metric_value(1)]);
    assert_eq!(mdm::decode(&oversized, false).unwrap().warnings.len(), 1);
    assert!(mdm::decode(&oversized, true).is_err());
}

#[test]
fn mdm_histogram_preserves_encoded_distribution_and_rejects_bad_counts() {
    let mut data = Vec::new();
    data.extend_from_slice(&3_u32.to_le_bytes());
    data.extend_from_slice(&0_u32.to_le_bytes());
    for value in [133_444_736_001_234_567_u64, 17, 2, 9] {
        data.extend_from_slice(&value.to_le_bytes());
    }
    let mut buckets = 2_u16.to_le_bytes().to_vec();
    for (bound, count) in [(5_u64, 2_u32), (10, 1)] {
        buckets.extend_from_slice(&bound.to_le_bytes());
        buckets.extend_from_slice(&count.to_le_bytes());
    }
    let frame = mdm_with(&[], vec![tlv(8, &data), tlv(12, &buckets)]);
    let Event::Metric(resource) = mdm::decode(&frame, true).unwrap().event else {
        panic!()
    };
    let Some(metric::Data::Histogram(histogram)) = &resource.scope_metrics[0].metrics[0].data
    else {
        panic!()
    };
    let point = &histogram.data_points[0];
    assert_eq!(point.count, 3);
    assert_eq!(point.sum, Some(17.0));
    assert_eq!(point.bucket_counts, [2, 1, 0]);
    assert_eq!(point.explicit_bounds, [5.0, 10.0]);
    // Unsorted and duplicate u64 bounds (for example sub-second float durations truncated to 0)
    // are merged and sorted into strictly increasing OTLP explicit bounds.
    let mut dup_buckets = 3_u16.to_le_bytes().to_vec();
    for (bound, count) in [(10_u64, 1_u32), (0, 1), (0, 1)] {
        dup_buckets.extend_from_slice(&bound.to_le_bytes());
        dup_buckets.extend_from_slice(&count.to_le_bytes());
    }
    let Event::Metric(merged_res) = mdm::decode(
        &mdm_with(&[], vec![tlv(8, &data), tlv(12, &dup_buckets)]),
        true,
    )
    .unwrap()
    .event
    else {
        panic!()
    };
    let Some(metric::Data::Histogram(merged_hist)) = &merged_res.scope_metrics[0].metrics[0].data
    else {
        panic!()
    };
    assert_eq!(merged_hist.data_points[0].explicit_bounds, [0.0, 10.0]);
    assert_eq!(merged_hist.data_points[0].bucket_counts, [2, 1, 0]);
    // MessagePack timestamp (-1) and Fluent EventTime (0) attribute extensions decode as RFC3339.
    assert_eq!(
        mapping::any(&Value::Ext(-1, 42_u32.to_be_bytes().to_vec())).unwrap(),
        otlp::string("1970-01-01T00:00:42Z")
    );
    let mut fluent_ts = 42_u32.to_be_bytes().to_vec();
    fluent_ts.extend_from_slice(&0_u32.to_be_bytes());
    assert_eq!(
        mapping::any(&Value::Ext(0, fluent_ts)).unwrap(),
        otlp::string("1970-01-01T00:00:42Z")
    );
    assert!(mapping::any(&Value::Ext(99, vec![1, 2])).is_err());
    data[0] = 4;
    assert!(
        mdm::decode(
            &mdm_with(&[], vec![tlv(8, &data), tlv(12, &buckets)]),
            false
        )
        .is_err()
    );
}

#[test]
fn mdm_exemplar_retains_value_timestamp_and_correlation() {
    let mut exemplar = vec![0, 37, 15, 7, 0];
    exemplar.extend_from_slice(&1_700_000_000_123_456_700_u64.to_le_bytes());
    exemplar.extend_from_slice(&[0x12; 16]);
    exemplar.extend_from_slice(&[0x34; 8]);
    let mut collection = vec![0, 1];
    collection.extend(exemplar);
    let frame = mdm_with(&[], vec![metric_value(7), tlv(15, &collection)]);
    let Event::Metric(resource) = mdm::decode(&frame, true).unwrap().event else {
        panic!()
    };
    let Some(metric::Data::Gauge(gauge)) = &resource.scope_metrics[0].metrics[0].data else {
        panic!()
    };
    let exemplar = &gauge.data_points[0].exemplars[0];
    assert_eq!(exemplar.value, Some(exemplar::Value::AsInt(7)));
    assert_eq!(exemplar.trace_id, [0x12; 16]);
    assert_eq!(exemplar.span_id, [0x34; 8]);
    assert_eq!(exemplar.time_unix_nano, 1_700_000_000_123_456_700);
}

#[test]
fn mdm_truncation_duplicate_payloads_and_unknown_versions_fail_closed() {
    let frame = mdm();
    for end in 0..frame.len() {
        assert!(mdm::decode(&frame[..end], false).is_err());
    }
    assert!(
        mdm::decode(
            &mdm_with(&[], vec![metric_value(1), metric_value(2)]),
            false
        )
        .is_err()
    );
    assert!(mdm::decode(&mdm_with(&[], vec![metric_value(u64::MAX)]), false).is_err());
    assert!(mdm::decode(&mdm_with(&[], vec![metric_value(1), tlv(99, &[])]), false).is_err());
}

#[test]
fn queue_drops_oldest_and_keeps_recent_records_without_blocking() {
    let stats = Arc::new(Stats::default());
    let queue = Queue::new(stats.clone());
    for index in 0..1025 {
        let event = fluent::decode(&fluent("Log", vec![log(format!("record-{index}"))]))
            .unwrap()
            .remove(0);
        queue.push(event);
    }
    assert_eq!(stats.snapshot().dropped_frames, 1);
    let batch = queue.drain();
    let Event::Log(first) = &batch[0] else {
        panic!()
    };
    assert_eq!(
        first.scope_logs[0].log_records[0].body,
        Some(otlp::string("record-1"))
    );
    assert_eq!(batch.len(), 512);
    queue.close();
    assert_eq!(queue.drain().len(), 512);
    assert!(queue.is_drained());
    queue.push(
        fluent::decode(&fluent("Log", vec![log("closed")]))
            .unwrap()
            .remove(0),
    );
    assert_eq!(stats.snapshot().dropped_frames, 2);
}

#[test]
fn queue_byte_budget_discards_oldest_before_item_capacity_is_reached() {
    let stats = Arc::new(Stats::default());
    let queue = Queue::new(stats.clone());
    for index in 0..70 {
        let body = format!("{index:03}:{}", "x".repeat(64 * 1024));
        queue.push(
            fluent::decode(&fluent("Log", vec![log(body)]))
                .unwrap()
                .remove(0),
        );
    }
    let batch = queue.drain();
    assert!(stats.snapshot().dropped_frames > 0);
    assert_eq!(batch.len() as u64 + stats.snapshot().dropped_frames, 70);
    assert!(batch.iter().map(Event::encoded_len).sum::<usize>() <= 4 * 1024 * 1024);
    let Event::Log(last) = batch.last().unwrap() else {
        panic!()
    };
    let body = last.scope_logs[0].log_records[0].body.as_ref().unwrap();
    let Some(any_value::Value::StringValue(body)) = &body.value else {
        panic!()
    };
    assert!(body.starts_with("069:"));
}

#[test]
fn endpoint_and_boolean_configuration_rejects_secrets_and_ambiguity() {
    for endpoint in [
        "https://example.test",
        "http://user:pass@localhost:4318",
        "http://localhost:4318?token=x",
        "not a url",
    ] {
        assert!(
            Config::parse(
                |key| Ok((key == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| endpoint.into()))
            )
            .is_err()
        );
    }
    assert!(
        Config::parse(|key| Ok((key == "GENEVA_STRICT_VALIDATION").then(|| "yes".into()))).is_err()
    );
    let config = Config::parse(|key| {
        Ok((key == "OTEL_EXPORTER_OTLP_ENDPOINT").then(|| "http://localhost:4318/base/".into()))
    })
    .unwrap();
    assert_eq!(config.endpoint, "http://localhost:4318/base");
    assert!(!config.strict);
}

#[test]
fn proc_net_unix_listener_check_requires_listening_stream_matching_path() {
    use montblanc::probe::proc_net_unix_has_listener;
    let table = "\
Num       RefCount Protocol Flags    Type St Inode Path
0000000000000001: 00000002 00000000 00010000 0001 01 12345 /var/run/mdsd/default_fluent.socket
0000000000000002: 00000003 00000000 00000000 0001 03 67890 /var/etw/connected.socket
0000000000000003: 00000002 00000000 00010000 0002 01 55555 /var/etw/dgram.socket
0000000000000004: 00000002 00000000 00010000 0001 01 99999 /var/etw/mdm_ifx.socket
";
    assert!(proc_net_unix_has_listener(
        table,
        "/var/run/mdsd/default_fluent.socket"
    ));
    assert!(proc_net_unix_has_listener(
        table,
        "/run/mdsd/default_fluent.socket"
    ));
    assert!(proc_net_unix_has_listener(table, "/var/etw/mdm_ifx.socket"));
    // Connected client socket (not listening) must not pass.
    assert!(!proc_net_unix_has_listener(
        table,
        "/var/etw/connected.socket"
    ));
    // Datagram socket (type 0002) must not pass.
    assert!(!proc_net_unix_has_listener(table, "/var/etw/dgram.socket"));
    // Missing or stale socket must not pass.
    assert!(!proc_net_unix_has_listener(
        table,
        "/var/run/mdsd/missing.socket"
    ));
}

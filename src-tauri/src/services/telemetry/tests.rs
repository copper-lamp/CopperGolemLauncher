use super::*;
use posthog::{Outcome, ResultKind, MAX_BODY_BYTES};
use serde_json::{json, Value};

const NOW: i64 = 1_800_000_000_000;
const DAY_MS: i64 = 24 * HOUR_MS;

fn runtime(at: i64, duration_ms: i64) -> Record {
    record(at, Kind::Runtime { duration_ms })
}

fn error(at: i64, code: ErrorCode, count: u64) -> Record {
    record(
        at,
        Kind::Error {
            code,
            count,
            context: None,
        },
    )
}

fn wire(delivery: &posthog::Delivery) -> Value {
    serde_json::from_slice(&delivery.body).unwrap()
}

#[test]
fn runtime_segments_cross_hours_without_double_counting() {
    assert_eq!(
        split_runtime(HOUR_MS - 100, HOUR_MS + 777).collect::<Vec<_>>(),
        vec![(HOUR_MS - 100, 100), (HOUR_MS, 777)]
    );
    assert_eq!(split_runtime(20, 20).count(), 0);
}

#[test]
fn wire_contract_aggregates_closed_hours_without_sensitive_properties() {
    let mut db = Outbox::open(std::path::Path::new(":memory:")).unwrap();
    let hour = NOW - HOUR_MS;
    let first_runtime = runtime(hour + 99, 200);
    let runtime_id = first_runtime.id.clone();
    let first_error = error(hour + 500, ErrorCode::GameInstallFailed, 2);
    let error_id = first_error.id.clone();
    db.push_batch(
        "epoch",
        [
            first_runtime,
            runtime(hour + 1_000, 1_300),
            first_error,
            error(hour + 33_000, ErrorCode::GameInstallFailed, 4),
            error(hour + 500, ErrorCode::GameLaunchIo, 1),
            error(NOW + 500, ErrorCode::GameInstallFailed, 7),
        ]
        .into_iter(),
    )
    .unwrap();
    let delivery = db.take_batch("epoch", NOW).unwrap().unwrap();
    let view = wire(&delivery);
    assert_eq!(view.as_object().unwrap().len(), 2);
    assert_eq!(view["created_at"], posthog::timestamp(NOW));
    let events = view["batch"].as_array().unwrap();
    assert_eq!(events.len(), 3);
    let distinct = events[0]["distinct_id"].as_str().unwrap();
    assert!(Uuid::parse_str(distinct.strip_prefix("coppergolem-install:").unwrap()).is_ok());
    let expect = |event: &str, id: &str, mut props: Value| {
        props["platform"] = json!(std::env::consts::OS);
        props["app_version"] = json!(env!("CARGO_PKG_VERSION"));
        json!({"event":event,"uuid":id, "distinct_id":distinct, "timestamp":posthog::timestamp(hour),
            "options":{"process_person_profile":false,"disable_skew_correction":true}, "properties":props})
    };
    assert_eq!(
        events[0],
        expect(
            "coppergolem_runtime",
            &runtime_id,
            json!({"duration_ms":1500})
        )
    );
    assert_eq!(
        events[1],
        expect(
            "coppergolem_error",
            &error_id,
            json!({"code":"GAME_INSTALL_FAILED","count":6})
        )
    );
    assert_eq!(events[2]["properties"]["code"], "GAME_LAUNCH_IO");
    assert_eq!(
        posthog::timestamp(951_782_400_007),
        "2000-02-29T00:00:00.007Z"
    );
}

#[test]
fn exact_serialized_body_size_leaves_unsent_rows_pending() {
    let mut db = Outbox::open(std::path::Path::new(":memory:")).unwrap();
    let records = (1..=100).map(|i| {
        let mut item = error(NOW - i * HOUR_MS, ErrorCode::AccountLoginNetwork, 1);
        // Exercise actual JSON byte length including UTF-8 and escaping.
        item.app_version = "測\"\\".repeat(26);
        item
    });
    db.push_batch("epoch", records).unwrap();
    let first = db.take_batch("epoch", NOW).unwrap().unwrap();
    let n = first.ids.len();
    assert!((1..100).contains(&n));
    assert!(first.body.len() <= MAX_BODY_BYTES);
    let batch = wire(&first);
    let event = &batch["batch"][0];
    assert!(first.body.len() + 1 + serde_json::to_vec(event).unwrap().len() > MAX_BODY_BYTES);
    db.complete(
        &first,
        Outcome::Results(
            first
                .ids
                .iter()
                .map(|id| (id.clone(), ResultKind::Ok))
                .collect(),
        ),
    )
    .unwrap();
    let rest = db.take_batch("epoch", NOW).unwrap().unwrap();
    assert!(rest.ids.iter().all(|id| !first.ids.contains(id)));
    assert!(rest.body.len() <= MAX_BODY_BYTES);
}

#[test]
fn shared_quota_retries_partial_ack_and_survives_reopen() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("telemetry.db");
    let mut a = Outbox::open(&path).unwrap();
    let mut b = Outbox::open(&path).unwrap();
    let old = NOW - HOUR_MS;
    a.push_batch(
        "epoch",
        [
            runtime(old, 100),
            error(old, ErrorCode::GameInstallFailed, 1),
            error(old, ErrorCode::GameLaunchIo, 1),
            error(old, ErrorCode::GameLaunchFailed, 1),
        ]
        .into_iter(),
    )
    .unwrap();
    let first = a.take_batch("epoch", NOW).unwrap().unwrap();
    assert_eq!(first.attempt, 1);
    assert!(b.take_batch("epoch", NOW).unwrap().is_none());
    assert!(posthog::response_results(br#"{"status":1}"#, &first.ids).is_none());
    let id = &first.ids[0];
    let duplicate =
        format!(r#"{{"results":{{"{id}":{{"result":"retry"}},"{id}":{{"result":"ok"}}}}}}"#);
    assert!(posthog::response_results(duplicate.as_bytes(), std::slice::from_ref(id)).is_none());
    let results: serde_json::Map<String, Value> = first
        .ids
        .iter()
        .zip(["ok", "warning", "drop", "retry"])
        .map(|(id, result)| (id.clone(), json!({"result":result})))
        .collect();
    let parsed = posthog::response_results(
        &serde_json::to_vec(&json!({"results": results})).unwrap(),
        &first.ids,
    )
    .unwrap();
    a.complete(&first, Outcome::Results(parsed)).unwrap();
    drop(a);
    let mut a = Outbox::open(&path).unwrap();
    let second = b.take_batch("epoch", NOW + HOUR_MS).unwrap().unwrap();
    assert_eq!(second.request_id, first.request_id);
    assert_eq!(second.attempt, 2);
    assert_eq!(second.ids.as_slice(), &first.ids[3..]);
    assert_eq!(wire(&second)["batch"][0], wire(&first)["batch"][3]);
    assert!(a.take_batch("epoch", NOW + 2 * HOUR_MS).unwrap().is_none());
    assert!(a.take_batch("epoch", NOW - DAY_MS).unwrap().is_none());
    let third = a.take_batch("epoch", NOW + DAY_MS).unwrap().unwrap();
    assert_eq!(third.request_id, first.request_id);
    assert_eq!(third.ids, second.ids);
}

#[test]
fn opt_out_purges_pending_id_and_retry_without_resetting_daily_quota() {
    let mut db = Outbox::open(std::path::Path::new(":memory:")).unwrap();
    db.push_batch("first", [runtime(NOW - HOUR_MS, 10)].into_iter())
        .unwrap();
    let first = db.take_batch("first", NOW).unwrap().unwrap();
    db.purge(None).unwrap();
    db.push_batch("second", [runtime(NOW - HOUR_MS, 20)].into_iter())
        .unwrap();
    let second = db.take_batch("second", NOW).unwrap().unwrap();
    assert_ne!(first.request_id, second.request_id);
    assert_ne!(
        wire(&first)["batch"][0]["distinct_id"],
        wire(&second)["batch"][0]["distinct_id"]
    );
    assert!(db.take_batch("second", NOW + HOUR_MS).unwrap().is_none());
    assert_eq!(outbox::beijing_day(16 * HOUR_MS - 1), 0);
    assert_eq!(outbox::beijing_day(16 * HOUR_MS), 1);
}

#[test]
fn accepts_only_project_token_shape() {
    assert!(posthog::project_authorization("phc_unit_test_placeholder")
        .unwrap()
        .is_sensitive());
    for invalid in [
        "",
        "phx_test",
        "phs_test",
        "phc_",
        "phc_has spaces",
        "phc_x\r\ny",
    ] {
        assert!(posthog::project_authorization(invalid).is_none());
    }
}

#[test]
fn diagnostic_errors_merge_only_when_context_matches_and_never_send_messages() {
    let mut db = Outbox::open(std::path::Path::new(":memory:")).unwrap();
    let mut context = Context::new(
        Stage::InstallInstance,
        Cause::PermissionDenied,
        Some(999),
        Some("1.26.51.1"),
    );
    context.os_version = diagnostics::Version::parse("10.0.22631");
    let entry = |context| {
        record(
            NOW - HOUR_MS,
            Kind::Error {
                code: ErrorCode::GameInstallFailed,
                count: 1,
                context: Some(context),
            },
        )
    };
    let other = Context::new(
        Stage::PreparePackage,
        Cause::HttpStatus,
        Some(503),
        Some("C:/private/account"),
    );
    db.push_batch(
        "epoch",
        [entry(context), entry(other), entry(context)].into_iter(),
    )
    .unwrap();
    let payload = wire(&db.take_batch("epoch", NOW).unwrap().unwrap());
    let events = payload["batch"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    let props = &events[0]["properties"];
    assert_eq!(props["count"], 2);
    assert_eq!(props["diagnostic_schema"], 1);
    assert_eq!(props["failure_stage"], "install_instance");
    assert_eq!(props["failure_cause"], "permission_denied");
    assert_eq!(props["game_version"], "1.26.51.1");
    assert_eq!(props["os_version"], "10.0.22631");
    assert!(props.get("http_status").is_none());
    assert_eq!(events[1]["properties"]["http_status"], 503);
    assert!(events[1]["properties"].get("game_version").is_none());
    assert!(!payload.to_string().contains("private"));
    let legacy = serde_json::json!({"id":"old","platform":"windows","app_version":"0.1.3","timestamp_ms": NOW-HOUR_MS,"kind":"error","code":"GAME_INSTALL_FAILED","count":3});
    let legacy: Record = serde_json::from_value(legacy).unwrap();
    assert!(matches!(
        legacy.kind,
        Kind::Error {
            count: 3,
            context: None,
            ..
        }
    ));
}

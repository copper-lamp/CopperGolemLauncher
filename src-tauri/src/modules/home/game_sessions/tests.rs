use super::*;
use std::process::{Command, Stdio};

#[test]
fn explicit_login_never_falls_back() {
    assert_eq!(
        with_login(
            serde_json::from_str(r#"{"mode":"system"}"#).unwrap(),
            || Ok(42)
        )
        .unwrap(),
        42
    );
    for text in [
        r#"{"mode":"managed","account_id":"test"}"#,
        r#"{"mode":"managed","account_id":""}"#,
    ] {
        assert!(
            matches!(with_login::<()>(serde_json::from_str(text).unwrap(), || panic!("unexpected system fallback")),Err(KernelError::InvalidArgument(reason)) if reason=="managed_session_unsupported")
        );
    }
    for text in [
        r#"{"mode":"system","account_id":"x"}"#,
        r#"{"mode":"managed"}"#,
        r#"{}"#,
    ] {
        assert!(serde_json::from_str::<Login>(text).is_err());
    }
}

#[test]
fn windows_sessions_target_stop_and_read_only_recovery() {
    let tmp = tempfile::tempdir().unwrap();
    let make = |n: &str| {
        Lease::insert(
            n,
            n.into(),
            tmp.path().join(n),
            tmp.path().join(n).join("data"),
        )
    };
    let a = make("a").unwrap();
    let b = make("b").unwrap();
    assert!(make("a").is_err());
    assert!(Lease::insert(
        "c",
        "c".into(),
        tmp.path().join("c"),
        tmp.path().join("a/data/nested")
    )
    .is_err());
    let exe = PathBuf::from(std::env::var_os("ComSpec").unwrap());
    let spawn = || {
        Command::new(&exe)
            .args(["/d", "/c", "pause"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap()
    };
    let mut first = spawn();
    let mut second = spawn();
    let handle = Arc::new(GameProcess::open(first.id(), &exe, true).unwrap());
    assert!(GameProcess::open(first.id(), &tmp.path().join("wrong.exe"), true).is_none());
    a.attach(first.id(), handle.clone(), true);
    a.ready(true);
    b.attach(
        second.id(),
        Arc::new(GameProcess::open(second.id(), &exe, true).unwrap()),
        true,
    );
    b.ready(true);
    assert_eq!(
        snapshots()
            .iter()
            .filter(|s| s.session_id == a.0 || s.session_id == b.0)
            .count(),
        2
    );
    let old = a.0.clone();
    stop(&old).unwrap();
    first.wait().unwrap();
    assert!(handle.exited());
    assert!(second.try_wait().unwrap().is_none());
    drop(a);
    let next = make("a").unwrap();
    assert!(stop(&old).is_err());
    drop(next);
    drop(b);
    let observed = make("b").unwrap();
    observed.attach(
        second.id(),
        Arc::new(GameProcess::open(second.id(), &exe, false).unwrap()),
        false,
    );
    assert!(stop(&observed.0).is_err());
    assert!(snapshots().iter().any(|r| r.session_id == observed.0
        && !r.can_stop
        && r.account_state == "unknown"
        && r.login_mode.is_none()));
    assert!(second.try_wait().unwrap().is_none());
    drop(second.stdin.take());
    second.wait().unwrap();
    drop(observed);
}

#[test]
fn windows_sessions_account_for_both_games() {
    let tmp = tempfile::tempdir().unwrap();
    let service = crate::services::playtime::PlaytimeService::new(tmp.path());
    service.begin_windows("1", "a").unwrap();
    service.begin_windows("2", "b").unwrap();
    service.end_windows("1").unwrap();
    service.end_windows("1").unwrap();
    let sessions = service.sessions(0, i64::MAX);
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].instance, "a");
    service.end_windows("2").unwrap();
    let rows = service.sessions(0, i64::MAX);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().any(|r| r.instance == "b"));
}

#[test]
fn windows_sessions_recover_independent_heartbeats() {
    use crate::services::playtime::{PlaytimeService, FILE_NAME};
    let tmp = tempfile::tempdir().unwrap();
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let doc = serde_json::json!({
        "first_seen_ms":time-9000,
        "windows_sessions": {
            "1":{"instance":"a","started_ms":time-8000,"touched_ms":time-2000},
            "2":{"instance":"b","started_ms":time-7000,"touched_ms":time-1000},
            "3":{"instance":"c","started_ms":time,"touched_ms":time}
        }
    });
    std::fs::write(
        tmp.path().join(FILE_NAME),
        serde_json::to_vec(&doc).unwrap(),
    )
    .unwrap();
    let service = PlaytimeService::new(tmp.path());
    service.recover();
    let reopened = PlaytimeService::new(tmp.path());
    reopened.recover();
    let rows = reopened.sessions(0, i64::MAX);
    assert_eq!(rows.len(), 2);
    assert_eq!((&*rows[0].instance, rows[0].ended_ms), ("a", time - 2000));
    assert_eq!((&*rows[1].instance, rows[1].ended_ms), ("b", time - 1000));
}

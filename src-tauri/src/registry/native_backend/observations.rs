//! Bounded, redacted observations owned by a single native generation.
use std::{collections::VecDeque, sync::Arc};
use copper_native_module_protocol::core_services::{ObservedEvent, PollEventsRequest, PollEventsResponse};
use parking_lot::Mutex;
use serde_json::{json, Value};
use super::NativeError;
use crate::registry::events::{EventBus, Subscription};

const CAPACITY: usize = 64;

#[derive(Default)]
struct Queue {
    sequence: u64,
    overflow: bool,
    items: VecDeque<ObservedEvent>,
}

pub(super) struct Observations {
    events: Arc<EventBus>,
    subscriptions: Vec<Subscription>,
    queue: Arc<Mutex<Queue>>,
}

impl Observations {
    pub(super) fn new(events: Arc<EventBus>, download_owner: Option<String>) -> Self {
        let queue = Arc::new(Mutex::new(Queue::default()));
        let subscriptions = ["settings.changed", "instances.fields.changed", "game.launched", "game.exited", "sdk.game.launchAccepted", "sdk.downloads.changed", "sdk.android.gameExited"]
            .into_iter().map(|name| {
                let queue = queue.clone();
                let download_owner = download_owner.clone();
                let handler = move |name: &str, value: &Value| {
                    let (topic, payload) = match name {
                        "settings.changed" if value.get("launch.default_version").is_some() => ("instances.selection.changed", Value::Null),
                        "instances.fields.changed" => {
                            let Some(id) = short_string(value, "instanceId") else { return; };
                            let Some(revision) = short_string(value, "revision") else { return; };
                            ("instances.fields.changed", json!({"instanceId":id,"revision":revision}))
                        }
                        "game.launched" | "game.exited" => {
                            let Some(instance) = short_string(value, "name") else { return; };
                            (name, json!({"instanceName":instance}))
                        }
                        "sdk.android.gameExited" => {
                            let Some(instance) = short_string(value, "instanceName") else { return; };
                            let reason = match short_string(value, "reason") {
                                Some(reason @ ("normal" | "destroyed" | "launch_failed")) => reason,
                                _ => "unknown",
                            };
                            let exited_at = value.get("exitedAt").and_then(Value::as_i64).filter(|time| *time > 0);
                            ("game.exited", json!({"instanceName":instance,"reason":reason,"exitedAt":exited_at}))
                        }
                        "sdk.game.launchAccepted" => {
                            let Some(id) = short_string(value, "instanceId") else { return; };
                            ("game.launchAccepted", json!({"instanceId": id}))
                        }
                        "sdk.downloads.changed" => {
                            if download_owner.is_none() || short_string(value, "owner") != download_owner.as_deref() { return; }
                            let Some(id) = short_string(value, "taskId") else { return; };
                            let Some(status) = short_string(value, "status") else { return; };
                            ("downloads.changed", json!({
                                "taskId": id, "status": status,
                                "downloadedBytes": value.get("downloadedBytes").and_then(Value::as_u64).unwrap_or(0),
                                "totalBytes": value.get("totalBytes").and_then(Value::as_u64).unwrap_or(0),
                            }))
                        }
                        _ => return,
                    };
                    let mut queue = queue.lock();
                    queue.sequence += 1;
                    if queue.items.len() >= CAPACITY {
                        queue.items.pop_front();
                        queue.overflow = true;
                    }
                    let sequence = queue.sequence.to_string();
                    queue.items.push_back(ObservedEvent { sequence, topic: topic.into(), payload });
                };
                if matches!(name, "sdk.downloads.changed" | "sdk.android.gameExited") { events.subscribe_internal(name, handler) }
                else { events.subscribe_from_now(name, handler) }
            }).collect();
        Self { events, subscriptions, queue }
    }

    pub(super) fn poll(&self, params: Value) -> Result<Value, NativeError> {
        let _: PollEventsRequest = serde_json::from_value(params).map_err(|_| NativeError::new("invalid_arguments", "Expected an empty event poll request"))?;
        let response = {
            let mut queue = self.queue.lock();
            PollEventsResponse { resync_required: std::mem::take(&mut queue.overflow), events: queue.items.drain(..).collect() }
        };
        serde_json::to_value(response).map_err(|_| NativeError::new("host_failure", "Could not encode observed events"))
    }
}

impl Drop for Observations {
    fn drop(&mut self) {
        for subscription in self.subscriptions.drain(..) { self.events.unsubscribe(subscription); }
    }
}

fn short_string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str).filter(|value| value.len() <= 512)
}

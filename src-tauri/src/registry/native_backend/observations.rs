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
    pub(super) fn new(events: Arc<EventBus>) -> Self {
        let queue = Arc::new(Mutex::new(Queue::default()));
        let subscriptions = ["settings.changed", "instances.fields.changed", "game.launched", "game.exited", "sdk.game.launchAccepted"]
            .into_iter().map(|name| {
                let queue = queue.clone();
                events.subscribe_from_now(name, move |name, value| {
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
                        "sdk.game.launchAccepted" => {
                            let Some(id) = short_string(value, "instanceId") else { return; };
                            ("game.launchAccepted", json!({"instanceId": id}))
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
                })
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

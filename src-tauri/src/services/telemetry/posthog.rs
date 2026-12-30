//! PostHog Capture v1: https://posthog.com/docs/api/capture-v1
use super::{wall_now, Kind, Record, HOUR_MS};
use reqwest::{header, Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, time::Duration};

pub(super) const MAX_BODY_BYTES: usize = 32 * 1024;
const MAX_ACK_BYTES: usize = 32 * 1024;
const ENDPOINT: &str = "https://us.i.posthog.com/i/v1/analytics/events";
const CLIENT_ID: &str = concat!("copper-golem/", env!("CARGO_PKG_VERSION"));

pub(super) struct Transport {
    client: Client,
    authorization: header::HeaderValue,
}

pub(super) struct Delivery {
    pub request_id: String,
    pub attempt: u32,
    pub ids: Vec<String>,
    pub body: Vec<u8>,
}

pub(super) enum Outcome {
    Results(HashMap<String, ResultKind>),
    Retry { not_before: Option<i64> },
    Rejected,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(super) enum ResultKind {
    Ok,
    Warning,
    Drop,
    Retry,
}

#[derive(Deserialize)]
struct Ack {
    #[serde(deserialize_with = "unique_results")]
    results: HashMap<String, EventResult>,
}

fn unique_results<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> Result<HashMap<String, EventResult>, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = HashMap<String, EventResult>;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("unique event UUIDs and their PostHog results")
        }

        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut results = HashMap::new();
            while let Some((id, result)) = map.next_entry()? {
                if results.insert(id, result).is_some() {
                    return Err(serde::de::Error::custom("duplicate event result"));
                }
            }
            Ok(results)
        }
    }
    de.deserialize_map(Visitor)
}

#[derive(Deserialize)]
struct EventResult {
    result: ResultKind,
}

impl Transport {
    pub fn new() -> Option<Self> {
        let authorization = project_authorization(option_env!("COPPER_POSTHOG_PROJECT_TOKEN")?)?;
        let client = Client::builder()
            .no_proxy()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .user_agent(CLIENT_ID)
            .build()
            .ok()?;
        Some(Self {
            client,
            authorization,
        })
    }

    pub async fn send(&self, delivery: &mut Delivery) -> Outcome {
        let now = wall_now();
        let retry = Outcome::Retry { not_before: None };
        let Ok(mut response) = self
            .client
            .post(ENDPOINT)
            .header(header::AUTHORIZATION, self.authorization.clone())
            .header(header::CONTENT_TYPE, "application/json")
            .header("PostHog-Sdk-Info", CLIENT_ID)
            .header("PostHog-Request-Id", &delivery.request_id)
            .header("PostHog-Attempt", delivery.attempt)
            .header("PostHog-Request-Timestamp", timestamp(now))
            .body(std::mem::take(&mut delivery.body))
            .send()
            .await
        else {
            return retry;
        };
        let status = response.status();
        if status != StatusCode::OK {
            return match status.as_u16() {
                404 | 408 | 429 | 500 | 502 | 503 | 504 => Outcome::Retry {
                    not_before: response
                        .headers()
                        .get(header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .and_then(|value| retry_after_ms(value, now)),
                },
                // An unexpected 2xx is not proof of acceptance.
                200..=299 => retry,
                _ => Outcome::Rejected,
            };
        }
        if response
            .headers()
            .get("PostHog-Request-Id")
            .and_then(|v| v.to_str().ok())
            != Some(delivery.request_id.as_str())
        {
            return retry;
        }
        let mut bytes = Vec::new();
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) if chunk.len() <= MAX_ACK_BYTES - bytes.len() => {
                    bytes.extend_from_slice(&chunk)
                }
                Ok(None) => break,
                _ => return retry,
            }
        }
        response_results(&bytes, &delivery.ids).map_or(retry, Outcome::Results)
    }
}

pub(super) fn project_authorization(token: &str) -> Option<header::HeaderValue> {
    // Project tokens can be shipped in the client; never accept a personal or secret key.
    let suffix = token.strip_prefix("phc_")?;
    if suffix.is_empty()
        || !suffix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    let mut value = header::HeaderValue::from_str(&format!("Bearer {token}")).ok()?;
    value.set_sensitive(true);
    Some(value)
}

// Retry-After can contain delta seconds or an HTTP date. If a server sends an
// unrecognized value, the worker still applies its persisted retry delay.
fn retry_after_ms(value: &str, now: i64) -> Option<i64> {
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(
            now.saturating_add(
                i64::try_from(seconds)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(1000),
            ),
        );
    }
    let mut parts = value.split_ascii_whitespace();
    parts.next()?; // weekday
    let day = parts.next()?.parse::<i64>().ok()?;
    let month_name = parts.next()?;
    let month = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ]
    .iter()
    .position(|month| *month == month_name)?;
    let year = parts.next()?.parse::<i64>().ok()?;
    let clock = parts.next()?;
    if !(1970..=9999).contains(&year) || parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    let mut clock = clock.split(':').map(str::parse::<i64>);
    let (h, m, s) = (
        clock.next()?.ok()?,
        clock.next()?.ok()?,
        clock.next()?.ok()?,
    );
    if clock.next().is_some()
        || !(0..24).contains(&h)
        || !(0..60).contains(&m)
        || !(0..60).contains(&s)
    {
        return None;
    }
    let leap = |year: i64| year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let mut month_days = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    month_days[1] += i64::from(leap(year));
    if !(1..=month_days[month]).contains(&day) {
        return None;
    }
    let days = (1970..year).map(|y| 365 + i64::from(leap(y))).sum::<i64>()
        + month_days[..month].iter().sum::<i64>()
        + day
        - 1;
    Some(((days * 24 + h) * 3600 + m * 60 + s) * 1000)
}

pub(super) fn response_results(
    bytes: &[u8],
    ids: &[String],
) -> Option<HashMap<String, ResultKind>> {
    let ack = serde_json::from_slice::<Ack>(bytes).ok()?;
    if ack.results.len() != ids.len() || !ids.iter().all(|id| ack.results.contains_key(id)) {
        return None;
    }
    Some(
        ack.results
            .into_iter()
            .map(|(id, result)| (id, result.result))
            .collect(),
    )
}

pub(super) fn timestamp(ms: i64) -> String {
    let mut time = crate::services::registry::format_rfc3339(ms.div_euclid(1000));
    time.pop(); // the UTC suffix
    format!("{time}.{:03}Z", ms.rem_euclid(1000))
}

#[derive(Serialize)]
pub(super) struct Event<'a> {
    event: &'static str,
    uuid: &'a str,
    distinct_id: &'a str,
    timestamp: String,
    options: Options,
    properties: Properties<'a>,
}

#[derive(Serialize)]
struct Options {
    process_person_profile: bool,
    disable_skew_correction: bool,
}

#[derive(Serialize)]
struct Properties<'a> {
    platform: &'a str,
    app_version: &'a str,
    #[serde(flatten)]
    measure: Measure,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Measure {
    Runtime {
        duration_ms: i64,
    },
    Error {
        code: super::ErrorCode,
        count: u64,
        #[serde(flatten)]
        context: Option<WireContext>,
    },
}

#[derive(Serialize)]
struct WireContext {
    diagnostic_schema: u8,
    failure_stage: super::Stage,
    failure_cause: super::Cause,
    process_arch: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    game_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_version: Option<String>,
}

impl From<super::Context> for WireContext {
    fn from(value: super::Context) -> Self {
        Self {
            diagnostic_schema: 1,
            failure_stage: value.stage,
            failure_cause: value.cause,
            process_arch: std::env::consts::ARCH,
            http_status: value.http_status,
            game_version: value.game_version.map(|v| v.dotted()),
            os_version: value.os_version.map(|v| v.dotted()),
        }
    }
}

impl<'a> Event<'a> {
    pub fn new(record: &'a Record, distinct_id: &'a str) -> Self {
        let (event, measure) = match record.kind {
            Kind::Runtime { duration_ms } => {
                ("coppergolem_runtime", Measure::Runtime { duration_ms })
            }
            Kind::Error {
                code,
                count,
                context,
            } => (
                "coppergolem_error",
                Measure::Error {
                    code,
                    count,
                    context: context.map(Into::into),
                },
            ),
        };
        Self {
            event,
            uuid: &record.id,
            distinct_id,
            timestamp: timestamp(record.timestamp_ms.div_euclid(HOUR_MS) * HOUR_MS),
            options: Options {
                process_person_profile: false,
                disable_skew_correction: true,
            },
            properties: Properties {
                platform: &record.platform,
                app_version: &record.app_version,
                measure,
            },
        }
    }
}

pub(super) fn begin_batch(created_at: i64) -> Vec<u8> {
    format!(r#"{{"created_at":"{}","batch":["#, timestamp(created_at)).into_bytes()
}

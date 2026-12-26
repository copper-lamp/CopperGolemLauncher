//! Typed module-to-host calls, independent of the desktop or Android transport.
//!
//! ```rust
//! use copper_native_module_protocol::{client::DESCRIBE_SDK, core_services::PollEventsRequest};
//! let request = DESCRIBE_SDK.request("session", "00000001-0000-4000-8000-000000000001", &PollEventsRequest {}).unwrap();
//! # let _ = request;
//! ```
//!
//! Write the request with `crate::write_frame` on desktop, or pass a frame
//! from `crate::encode_frame` to the Android host callback. Route the eventual
//! `HostResponse` to `DESCRIBE_SDK.response(session, id, frame)`. Never wait
//! for the response inside the Android callback. Release pending IDs on
//! timeout, cancellation, and shutdown.
use crate::{core_services as c, downloads as d, instance_source as i, providers as p, Outcome, WireMessage};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use std::marker::PhantomData;

#[derive(Debug)]
pub enum CallError {
    Encode(serde_json::Error),
    UnexpectedResponse,
    Host { code: String, message: String },
    Decode(serde_json::Error),
}

/// Format a session-local sequence as a host request UUID. Use one sequence for
/// all host requests in the session and never reuse a sequence number.
pub fn host_request_id(sequence: u64) -> String {
    format!("{:08x}-0000-4000-8000-{:012x}", sequence >> 48, sequence & 0xffff_ffff_ffff)
}

pub struct Method<Q, R> {
    pub name: &'static str,
    types: PhantomData<fn(Q) -> R>,
}

impl<Q: Serialize, R: DeserializeOwned> Method<Q, R> {
    pub const fn new(name: &'static str) -> Self {
        Self { name, types: PhantomData }
    }

    /// The caller must allocate a unique in-flight UUID and route responses by it.
    pub fn request(&self, session: &str, id: &str, params: &Q) -> Result<WireMessage, CallError> {
        Ok(WireMessage::HostRequest {
            session: session.into(), id: id.into(), method: self.name.into(),
            params: serde_json::to_value(params).map_err(CallError::Encode)?,
        })
    }

    pub fn response(&self, session: &str, id: &str, message: WireMessage) -> Result<R, CallError> {
        match message {
            WireMessage::HostResponse { session: actual_session, id: actual_id, outcome }
                if actual_session == session && actual_id == id => match outcome {
                    Outcome::Ok { value } => serde_json::from_value(value).map_err(CallError::Decode),
                    Outcome::Error { code, message } => Err(CallError::Host { code, message }),
                },
            _ => Err(CallError::UnexpectedResponse),
        }
    }
}

use crate::android_sessions as android;

pub const VPN_PERMISSION_STATUS: Method<c::PollEventsRequest, android::ConsentResponse> = Method::new(android::VPN_PERMISSION_STATUS);
pub const VPN_PERMISSION_REQUEST: Method<c::PollEventsRequest, android::ConsentResponse> = Method::new(android::VPN_PERMISSION_REQUEST);
pub const MICROPHONE_PERMISSION_STATUS: Method<c::PollEventsRequest, android::ConsentResponse> = Method::new(android::MICROPHONE_PERMISSION_STATUS);
pub const MICROPHONE_PERMISSION_REQUEST: Method<c::PollEventsRequest, android::ConsentResponse> = Method::new(android::MICROPHONE_PERMISSION_REQUEST);

pub const VPN_START: Method<android::VpnStartRequest, android::SessionResponse> = Method::new(android::VPN_START);
pub const VPN_STATUS: Method<c::PollEventsRequest, android::SessionResponse> = Method::new(android::VPN_STATUS);
pub const VPN_STOP: Method<c::PollEventsRequest, android::SessionResponse> = Method::new(android::VPN_STOP);
pub const VOICE_START: Method<android::VoiceStartRequest, android::SessionResponse> = Method::new(android::VOICE_START);
pub const VOICE_STATUS: Method<c::PollEventsRequest, android::SessionResponse> = Method::new(android::VOICE_STATUS);
pub const VOICE_STOP: Method<c::PollEventsRequest, android::SessionResponse> = Method::new(android::VOICE_STOP);
pub const VOICE_MUTE: Method<android::VoiceMuteRequest, android::SessionResponse> = Method::new(android::VOICE_MUTE);

pub const DESCRIBE_SDK: Method<c::PollEventsRequest, c::SdkDescription> = Method::new(c::SDK_DESCRIBE);
pub const POLL_EVENTS: Method<c::PollEventsRequest, c::PollEventsResponse> = Method::new(c::POLL_EVENTS);
pub const GET_LOCALE: Method<c::PollEventsRequest, c::LocaleInfo> = Method::new(c::LOCALE_GET);
pub const SET_LOCALE: Method<c::SetLocaleRequest, ()> = Method::new(c::LOCALE_SET);
pub const WRITE_LOG: Method<c::LogRequest, ()> = Method::new(c::LOG_WRITE);
pub const SHOW_NOTICE: Method<c::NoticeRequest, ()> = Method::new(c::NOTICE_SHOW);
pub const GET_SETTING: Method<c::SettingKey, Value> = Method::new(c::SETTINGS_GET);
pub const SET_SETTING: Method<c::SettingWrite, ()> = Method::new(c::SETTINGS_SET);
pub const DELETE_SETTING: Method<c::SettingKey, c::SettingDeleteResult> = Method::new(c::SETTINGS_DELETE);
pub const FETCH: Method<c::FetchRequest, c::FetchResponse> = Method::new(c::NET_FETCH);
pub const GET_DOWNLOAD: Method<d::GetRequest, Option<d::TaskStatus>> = Method::new(d::GET);
pub const LIST_DOWNLOADS: Method<d::ListRequest, d::ListResponse> = Method::new(d::LIST);
pub const SUBMIT_DOWNLOAD: Method<d::SubmitRequest, d::SubmitResponse> = Method::new(d::SUBMIT);
pub const PAUSE_DOWNLOAD: Method<d::GetRequest, ()> = Method::new(d::PAUSE);
pub const CANCEL_DOWNLOAD: Method<d::GetRequest, ()> = Method::new(d::CANCEL);
pub const RESUME_DOWNLOAD: Method<d::GetRequest, ()> = Method::new(d::RESUME);
pub const RETRY_DOWNLOAD: Method<d::GetRequest, ()> = Method::new(d::RETRY);
pub const LIST_INSTANCES: Method<i::ListRequest, i::ListResponse> = Method::new(i::LIST);
pub const DISCOVER_PROVIDERS: Method<p::DiscoverRequest, Vec<p::ProviderMatch>> = Method::new(p::DISCOVER);
pub const GET_INSTANCE: Method<i::InstanceRef, i::Instance> = Method::new(i::GET);
pub const GET_SELECTED_INSTANCE: Method<i::ListRequest, Option<i::Instance>> = Method::new(i::GET_SELECTED);
pub const SELECT_INSTANCE: Method<i::SelectInstanceRequest, i::SelectedInstanceResponse> = Method::new(i::SELECT);
pub const LIST_WORLDS: Method<i::InstanceRef, Vec<i::WorldEntry>> = Method::new(i::WORLDS_LIST);
pub const EXPORT_INSTANCE_BACKUP: Method<i::InstanceRef, i::BackupExportResponse> = Method::new(i::BACKUP_EXPORT);
pub const EXPORT_WORLD: Method<i::WorldRef, i::WorldExportResponse> = Method::new(i::WORLDS_EXPORT);
pub const LIST_CONTENT: Method<i::InstanceRef, Vec<i::InstalledContentEntry>> = Method::new(i::CONTENT_LIST);
pub const RESTORE_INSTANCE_BACKUP: Method<d::RestoreBackupRequest, d::RestoreBackupResponse> = Method::new(d::RESTORE_BACKUP);
pub const INSTALL_DOWNLOAD: Method<d::InstallDownloadRequest, d::InstallDownloadResponse> = Method::new(d::INSTALL_CONTENT);
pub const RESOLVE_PATH: Method<i::LocationPathRequest, i::LocationPathResponse> = Method::new(i::LOCATION_PATH);
pub const GAME_STATUS: Method<i::InstanceRef, i::GameStatusResponse> = Method::new(i::GAME_STATUS);
pub const STOP_GAME: Method<i::InstanceRef, i::GameStopResponse> = Method::new(i::GAME_STOP);
pub const LAUNCH_GAME: Method<i::LaunchInstanceRequest, i::LaunchInstanceResponse> = Method::new(i::GAME_LAUNCH);
pub const READ_INSTANCE_FIELDS: Method<i::InstanceRef, i::InstanceFields> = Method::new(i::RECORDS_READ);
pub const PATCH_INSTANCE_FIELDS: Method<i::InstanceFieldsPatch, i::InstanceFields> = Method::new(i::RECORDS_PATCH);
pub const CALL_PROVIDER: Method<p::CallRequest, Value> = Method::new(p::CALL);

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn request_id_preserves_all_sequence_bits() {
        assert_eq!(host_request_id(0), "00000000-0000-4000-8000-000000000000");
        assert_eq!(host_request_id(u64::MAX), "0000ffff-0000-4000-8000-ffffffffffff");
    }

    #[test]
    fn describe_round_trip_checks_session_and_request_id() {
        let request = DESCRIBE_SDK.request("session-a", "request-1", &c::PollEventsRequest {}).unwrap();
        assert_eq!(request, WireMessage::HostRequest {
            session: "session-a".into(), id: "request-1".into(), method: "sdk.describe".into(), params: json!({}),
        });
        let response = WireMessage::HostResponse {
            session: "session-a".into(), id: "request-1".into(), outcome: Outcome::Ok {
                value: json!({"ipcVersion": 1, "platform": "android", "locationPathKinds": ["instance"], "methods": []}),
            },
        };
        assert!(matches!(DESCRIBE_SDK.response("session-b", "request-1", response.clone()), Err(CallError::UnexpectedResponse)));
        assert!(matches!(DESCRIBE_SDK.response("session-a", "request-2", response.clone()), Err(CallError::UnexpectedResponse)));
        assert_eq!(DESCRIBE_SDK.response("session-a", "request-1", response).unwrap().platform, "android");
    }
}

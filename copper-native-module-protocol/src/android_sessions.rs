//! Host-mediated Android permissions and owned session operations.
use serde::{Deserialize, Serialize};

pub const VPN_CAPABILITY: &str = "android:vpn";
pub const MICROPHONE_CAPABILITY: &str = "android:microphone";
pub const VPN_PERMISSION_STATUS: &str = "android.vpn.status";
pub const VPN_PERMISSION_REQUEST: &str = "android.vpn.request";
pub const MICROPHONE_PERMISSION_STATUS: &str = "android.microphone.status";
pub const MICROPHONE_PERMISSION_REQUEST: &str = "android.microphone.request";
pub const VPN_START: &str = "android.vpn.session.start";
pub const VPN_STATUS: &str = "android.vpn.session.status";
pub const VPN_STOP: &str = "android.vpn.session.stop";
pub const VOICE_START: &str = "android.voice.session.start";
pub const VOICE_STATUS: &str = "android.voice.session.status";
pub const VOICE_STOP: &str = "android.voice.session.stop";
pub const VOICE_MUTE: &str = "android.voice.session.mute";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsentState {
    Granted,
    Pending,
    NotGranted,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ConsentResponse {
    pub state: ConsentState,
}

#[derive(Serialize)]
pub struct VpnStartRequest {
    pub relay_ip: String,
    pub relay_port: u16,
    pub key: String,
    pub client_ip: String,
    pub route_ips: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStartRequest {
    pub endpoint: String,
    pub room: String,
    pub token: String,
    pub share_with_game: bool,
}

#[derive(Debug, Serialize)]
pub struct VoiceMuteRequest {
    pub muted: bool,
}

/// A start request can return pending; query status to confirm a live session.
#[derive(Debug, Deserialize)]
pub struct SessionResponse {
    pub ok: Option<bool>,
    pub state: Option<String>,
    pub error: Option<String>,
    pub muted: Option<bool>,
    pub protocol: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{android_sessions as a, client, core_services::PollEventsRequest, Outcome, WireMessage};
    use serde_json::json;

    #[test]
    fn android_consent_pending_is_not_authorization() {
        let method = client::MICROPHONE_PERMISSION_REQUEST;
        let request = method.request("extension-session", "request", &PollEventsRequest {}).unwrap();
        assert!(matches!(request, WireMessage::HostRequest {method, params, ..}
            if method == a::MICROPHONE_PERMISSION_REQUEST && params == json!({})));
        let status = method.response("extension-session", "request", WireMessage::HostResponse {
            session: "extension-session".into(), id: "request".into(),
            outcome: Outcome::Ok { value: json!({"state":"pending"}) },
        }).unwrap();
        assert!(matches!(status.state, ConsentState::Pending));
    }
}

//! Length-delimited TLS and packet VPN capabilities, scoped to one published generation.
use crate::client::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize)]
pub struct Endpoint { pub host: String, pub port: u16 }
#[derive(Serialize)]
pub struct Frames { pub frames: Vec<String> }
#[derive(Deserialize)]
pub struct Exchange { pub frames: Vec<String>, pub elapsed: u64 }
#[derive(Serialize)]
pub struct PacketTunnel { pub transport: String, pub client_ip: String, pub route_ips: Vec<String> }
#[derive(Serialize)]
pub struct Delay { pub milliseconds: u64 }
pub const SLEEP: Method<Delay, ()> = Method::new("tasks.sleep");
pub const OPEN: Method<Endpoint, Value> = Method::new("network.tls.open");
pub const EXCHANGE: Method<Frames, Exchange> = Method::new("network.tls.exchange");
pub const CLOSE: Method<crate::core_services::PollEventsRequest, ()> = Method::new("network.tls.close");
pub const TUN_START: Method<PacketTunnel, crate::android_sessions::SessionResponse> = Method::new("android.vpn.session.start");
pub const TUN_EXCHANGE: Method<Frames, Value> = Method::new("android.vpn.session.exchange");

#[derive(Serialize)]
pub struct PermissionQuery { pub capability: String }
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionState { Granted, Pending, NotGranted, Denied, Unsupported }
#[derive(Debug, Deserialize)]
pub struct PermissionResult { pub state: PermissionState }
pub const PERMISSION_STATUS: Method<PermissionQuery, PermissionResult> = Method::new("permissions.status");
pub const PERMISSION_REQUEST: Method<PermissionQuery, PermissionResult> = Method::new("permissions.request");

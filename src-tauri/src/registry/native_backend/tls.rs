//! One bounded, server-authenticated, length-framed TLS connection per published guest.
use super::NativeError;
use base64::{engine::general_purpose::STANDARD, Engine};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::{net::{lookup_host, TcpStream}, sync::Mutex, time::{timeout, Instant}};
use tokio_rustls::{client::TlsStream, rustls::{self, pki_types::ServerName}, TlsConnector};
use tokio_util::codec::{Framed, LengthDelimitedCodec};

type Stream = Framed<TlsStream<TcpStream>, LengthDelimitedCodec>;
#[derive(Default)]
pub(super) struct Link(Mutex<Option<(Stream, Instant)>>);
fn fault() -> NativeError { NativeError::new("transport_failed", "TLS transport unavailable or malformed request") }
fn public(ip: Ipv4Addr) -> bool {
    let [a,b,c,_] = ip.octets();
    !ip.is_private() && !ip.is_loopback() && !ip.is_link_local() && !ip.is_documentation()
        && a != 0 && a < 224 && !(a == 100 && (64..=127).contains(&b))
        && !(a == 198 && matches!(b,18|19)) && !(a == 192 && b == 0 && c == 0)
}

impl Link {
    pub(super) async fn dispatch(&self, caps: &[String], method: &str, args: Value) -> Result<Value, NativeError> {
        crate::registry::native_grants::require_capability(caps, "network:tls")?;
        let mut slot = self.0.try_lock().map_err(|_| NativeError::busy())?;
        match method {
            "network.tls.close" => { slot.take(); Ok(Value::Null) }
            "network.tls.open" => {
                if slot.is_some() { return Err(NativeError::busy()); }
                let host = args["host"].as_str().filter(|h| h.len() <= 253 && h.is_ascii()).ok_or_else(fault)?;
                let port = args["port"].as_u64().filter(|p| (1024..=65535).contains(p) || *p == 443).ok_or_else(fault)? as u16;
                let name = ServerName::try_from(host.to_owned()).map_err(|_| fault())?;
                let stream = timeout(Duration::from_secs(10), async {
                    let addr = lookup_host((host, port)).await.map_err(|_| fault())?.find(|a| matches!(a.ip(), std::net::IpAddr::V4(ip) if public(ip))).ok_or_else(fault)?;
                    let tcp = TcpStream::connect(addr).await.map_err(|_| fault())?;
                    tcp.set_nodelay(true).map_err(|_| fault())?;
                    let roots = rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
                    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                        .with_safe_default_protocol_versions().map_err(|_| fault())?.with_root_certificates(roots).with_no_client_auth();
                    TlsConnector::from(Arc::new(cfg)).connect(name, tcp).await.map_err(|_| fault())
                }).await.map_err(|_| fault())??;
                *slot = Some((LengthDelimitedCodec::builder().max_frame_length(32768).new_framed(stream), Instant::now()));
                Ok(json!({"connected":true}))
            }
            "network.tls.exchange" => {
                let packets = args["frames"].as_array().filter(|v| v.len() <= 16).ok_or_else(fault)?;
                let mut pending = Vec::new();
                for packet in packets {
                    let bytes = STANDARD.decode(packet.as_str().ok_or_else(fault)?).map_err(|_| fault())?;
                    if bytes.is_empty() || bytes.len() > 4096 { return Err(fault()); }
                    pending.push(bytes);
                }
                let (mut stream, start) = slot.take().ok_or_else(fault)?;
                let result = timeout(Duration::from_secs(3), async {
                    for bytes in pending { stream.send(bytes.into()).await.map_err(|_| fault())?; }
                    let mut frames = Vec::new();
                    let mut size = 0;
                    while frames.len() < 12 && size < 24576 {
                        let wait = if frames.is_empty() { Duration::from_millis(12) } else { Duration::ZERO };
                        match timeout(wait, stream.next()).await {
                            Ok(Some(Ok(frame))) => { size += frame.len(); frames.push(STANDARD.encode(frame)); }
                            Err(_) => break,
                            _ => return Err(fault()),
                        }
                    }
                    Ok(json!({"frames":frames, "elapsed":start.elapsed().as_millis() as u64}))
                }).await.map_err(|_| fault())??;
                *slot = Some((stream, start)); Ok(result)
            }
            _ => Err(fault()),
        }
    }
}

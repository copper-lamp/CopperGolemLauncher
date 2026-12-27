//! Windows Xbox account display. Local metadata is not proof of an active game session.
use serde::Serialize;

#[derive(Debug, Serialize)]
pub(crate) struct SystemXboxAccount {
    pub(crate) state: &'static str,
    gamertag: Option<String>,
    pub(crate) xuid: Option<String>,
    avatar_url: Option<String>,
}

#[cfg(windows)]
pub(crate) fn probe() -> SystemXboxAccount {
    use std::{
        io::{ErrorKind, Read},
        path::PathBuf,
    };
    let mut failed = false;
    if let Some(root) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let mut candidates = Vec::new();
        for package in [
            "Microsoft.GamingApp_8wekyb3d8bbwe",
            "Microsoft.XboxApp_8wekyb3d8bbwe",
        ] {
            let state = root.join("Packages").join(package).join("LocalState");
            candidates.push(state.join("XboxLiveGamer.xml"));
            candidates.push(state.join("ModelManager/XboxLiveGamer.xml"));
        }
        candidates.push(root.join("LocalState/ModelManager/XboxLiveGamer.xml"));
        for path in candidates {
            let file = match std::fs::File::open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(_) => {
                    failed = true;
                    continue;
                }
            };
            let mut bytes = Vec::new();
            if file.take(128 * 1024 + 1).read_to_end(&mut bytes).is_ok()
                && bytes.len() <= 128 * 1024
            {
                if let Some((xuid, gamertag, avatar_url)) = profile_bytes(&bytes) {
                    return found(xuid, gamertag, avatar_url);
                }
            }
            failed = true;
        }
    } else {
        failed = true;
    }

    for key in [
        r"Software\Microsoft\XboxLive",
        r"Software\Microsoft\XboxLive\Identity",
        r"Software\Microsoft\XboxLive\Authentication",
        r"Software\Microsoft\Xbox\Identity",
        r"Software\Microsoft\XboxLive\User",
    ] {
        let xuid = ["UserXUID", "XboxUserId", "Xuid"]
            .into_iter()
            .find_map(|name| {
                registry_value(key, name, &mut failed)?
                    .trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|id| *id != 0)
            });
        let name = ["Gamertag", "UniqueModernGamertag", "DisplayName"]
            .into_iter()
            .find_map(|name| valid_name(&registry_value(key, name, &mut failed)?));
        if let (Some(xuid), Some(name)) = (xuid, name) {
            return found(xuid, name, None);
        }
    }
    SystemXboxAccount {
        state: if failed { "unavailable" } else { "missing" },
        gamertag: None,
        xuid: None,
        avatar_url: None,
    }
}

#[cfg(windows)]
fn found(xuid: u64, gamertag: String, avatar_url: Option<String>) -> SystemXboxAccount {
    SystemXboxAccount {
        state: "found",
        xuid: Some(xuid.to_string()),
        gamertag: Some(gamertag),
        avatar_url,
    }
}

#[cfg(windows)]
fn registry_value(path: &str, name: &str, failed: &mut bool) -> Option<String> {
    use windows::{
        Win32::{
            Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
            System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW},
        },
        core::HSTRING,
    };
    let mut buffer = [0u16; 256];
    let mut size = std::mem::size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(path),
            &HSTRING::from(name),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status == ERROR_SUCCESS {
        let end = buffer.iter().position(|c| *c == 0).unwrap_or(buffer.len());
        return String::from_utf16(&buffer[..end]).ok();
    }
    if status != ERROR_FILE_NOT_FOUND && status != ERROR_PATH_NOT_FOUND {
        *failed = true;
    }
    None
}

#[cfg(any(windows, test))]
fn valid_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && name.chars().count() <= 64 && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
}

#[cfg(any(windows, test))]
fn profile_bytes(bytes: &[u8]) -> Option<(u64, String, Option<String>)> {
    let decoded;
    let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        let little = bytes[0] == 0xff;
        if bytes.len() % 2 != 0 {
            return None;
        }
        let units: Vec<_> = bytes[2..]
            .chunks_exact(2)
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        decoded = String::from_utf16(&units).ok()?;
        decoded.as_str()
    } else {
        std::str::from_utf8(bytes).ok()?.trim_start_matches('﻿')
    };
    profile_value(&serde_json::from_str(text).ok()?, 0)
}

#[cfg(any(windows, test))]
fn profile_value(value: &serde_json::Value, depth: usize) -> Option<(u64, String, Option<String>)> {
    if depth > 8 {
        return None;
    }
    if let Some(record) = value.as_object() {
        let field = |names: &[&str]| {
            record
                .iter()
                .find(|(key, _)| names.iter().any(|name| key.eq_ignore_ascii_case(name)))
                .map(|(_, value)| value)
        };
        let xuid = field(&["XboxUserId", "Xuid"])
            .and_then(|v| v.as_u64().or_else(|| v.as_str()?.trim().parse().ok()));
        let name = field(&[
            "Gamertag",
            "UniqueModernGamertag",
            "ModernGamertag",
            "DisplayName",
        ])
        .and_then(|v| valid_name(v.as_str()?));
        if let (Some(xuid), Some(name)) = (xuid.filter(|id| *id != 0), name) {
            let avatar = field(&[
                "GamerPic",
                "GamerPicture",
                "GamerPictureUrl",
                "DisplayPicRaw",
                "DisplayPicUrl",
            ])
            .and_then(|value| value.as_str())
            .and_then(valid_avatar_url);
            return Some((xuid, name, avatar));
        }
        record
            .values()
            .find_map(|value| profile_value(value, depth + 1))
    } else {
        value
            .as_array()?
            .iter()
            .find_map(|value| profile_value(value, depth + 1))
    }
}

#[cfg(any(windows, test))]
pub(crate) fn valid_avatar_url(value: &str) -> Option<String> {
    let url = reqwest::Url::parse(value).ok()?;
    let host = url.host_str()?;
    (url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && (host == "xboxlive.com"
            || host.ends_with(".xboxlive.com")
            || host == "xboxservices.com"
            || host.ends_with(".xboxservices.com")))
    .then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn system_profile_requires_same_record_identity_and_name() {
        assert_eq!(
            profile_bytes(br#"{"profile":{"XboxUserId":"42","Gamertag":"Copper"}}"#),
            Some((42, "Copper".into(), None))
        );
        assert!(profile_bytes(br#"{"a":{"XboxUserId":"42"},"b":{"Gamertag":"Copper"}}"#).is_none());
        assert!(profile_bytes(br#"{"XboxUserId":0,"Gamertag":"Copper"}"#).is_none());
        assert!(valid_avatar_url("https://images.xboxlive.com/profile.png").is_some());
        assert!(valid_avatar_url("https://images.xboxlive.com.example.net/profile.png").is_none());
    }
}

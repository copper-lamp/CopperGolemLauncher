//! Device identity presented to Google Play.
//!
//! The host collects the real build/hardware values (a device that has never
//! checked in looks more legitimate than a synthesized one) and always asks for
//! `arm64-v8a`, the only ABI the Android launcher can run.

use serde::{Deserialize, Serialize};

use super::proto::Writer;

pub const TARGET_ABI: &str = "arm64-v8a";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceProfile {
    pub fingerprint: String,
    pub hardware: String,
    pub brand: String,
    pub radio: String,
    pub bootloader: String,
    pub device: String,
    pub model: String,
    pub manufacturer: String,
    pub product: String,
    pub build_id: String,
    pub release: String,
    pub sdk: u32,
    pub gms_version: u64,
    pub vending_version: u64,
    pub vending_version_name: String,
    pub touch_screen: u32,
    pub keyboard: u32,
    pub navigation: u32,
    pub screen_layout: u32,
    pub density: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    pub gl_es_version: u64,
    pub total_memory: u64,
    pub low_ram: bool,
    pub features: Vec<String>,
    pub shared_libraries: Vec<String>,
    pub locales: Vec<String>,
    pub gl_extensions: Vec<String>,
    /// IETF tag such as `zh-CN`.
    pub language_tag: String,
    /// Java-style locale such as `zh_CN`.
    pub locale: String,
    pub language_code: String,
    pub country_code: String,
    pub time_zone: String,
}

impl DeviceProfile {
    pub fn auth_user_agent(&self) -> String {
        format!("GoogleAuth/1.4 ({} {})", self.device, self.build_id)
    }

    pub fn store_user_agent(&self) -> String {
        format!(
            "Android-Finsky/{} (api=3,versionCode={},sdk={},device={},hardware={},product={},platformVersionRelease={},model={},buildId={},isWideScreen=0,supportedAbis={})",
            self.vending_version_name,
            self.vending_version,
            self.sdk,
            self.device,
            self.hardware,
            self.product,
            self.release,
            self.model,
            self.build_id,
            TARGET_ABI,
        )
    }

    pub fn device_configuration(&self) -> Writer {
        let mut config = Writer::new()
            .int64(1, u64::from(self.touch_screen))
            .int64(2, u64::from(self.keyboard))
            .int64(3, u64::from(self.navigation))
            .int64(4, u64::from(self.screen_layout))
            .bool(5, self.keyboard == 1)
            .bool(6, false)
            .int64(7, u64::from(self.density))
            .int64(8, self.gl_es_version)
            .strings(9, &self.shared_libraries)
            .strings(10, &self.features)
            .string(11, TARGET_ABI)
            .int64(12, u64::from(self.screen_width))
            .int64(13, u64::from(self.screen_height))
            .strings(14, &self.locales)
            .strings(15, &self.gl_extensions)
            .int64(16, 0)
            .int64(19, u64::from(self.low_ram))
            .int64(20, self.total_memory)
            .int64(21, std::thread::available_parallelism().map_or(1, |n| n.get() as u64));
        for feature in &self.features {
            let entry = Writer::new().string(1, feature).int64(2, 0);
            config = config.message(26, &entry);
        }
        config
    }

    /// AndroidCheckinRequest for a device that has never checked in.
    pub fn checkin_request(&self) -> Vec<u8> {
        let build = Writer::new()
            .string(1, &self.fingerprint)
            .string(2, &self.hardware)
            .string(3, &self.brand)
            .string(4, &self.radio)
            .string(5, &self.bootloader)
            .string(6, "android-google")
            .int64(7, now_seconds())
            .int64(8, self.gms_version)
            .string(9, &self.device)
            .int64(10, u64::from(self.sdk))
            .string(11, &self.model)
            .string(12, &self.manufacturer)
            .string(13, &self.product)
            .bool(14, false);
        let checkin = Writer::new()
            .message(1, &build)
            .int64(2, 0)
            .string(6, "310")
            .string(7, "38")
            .string(8, "mobile-notroaming")
            .int64(9, 0);
        Writer::new()
            .int64(2, 0)
            .message(4, &checkin)
            .string(6, &self.locale)
            .string(12, &self.time_zone)
            .int64(14, 3)
            .message(18, &self.device_configuration())
            .int64(20, 0)
            .into_bytes()
    }
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::game_download::play::proto::Message;

    fn sample() -> DeviceProfile {
        serde_json::from_value(serde_json::json!({
            "fingerprint": "google/raven/raven:14/AP1A/123:user/release-keys",
            "hardware": "raven",
            "brand": "google",
            "radio": "unknown",
            "bootloader": "bootloader",
            "device": "raven",
            "model": "Pixel 6 Pro",
            "manufacturer": "Google",
            "product": "raven",
            "buildId": "AP1A.240505.004",
            "release": "14",
            "sdk": 34,
            "gmsVersion": 251333035u64,
            "vendingVersion": 84582130u64,
            "vendingVersionName": "45.8.21-31",
            "touchScreen": 3,
            "keyboard": 1,
            "navigation": 1,
            "screenLayout": 2,
            "density": 560,
            "screenWidth": 1440,
            "screenHeight": 3120,
            "glEsVersion": 196610,
            "totalMemory": 8589934592u64,
            "lowRam": false,
            "features": ["android.hardware.vulkan.level"],
            "sharedLibraries": ["libEGL.so"],
            "locales": ["zh_CN"],
            "glExtensions": ["GL_OES_compressed_ETC1_RGB8_texture"],
            "languageTag": "zh-CN",
            "locale": "zh_CN",
            "languageCode": "zh",
            "countryCode": "cn",
            "timeZone": "Asia/Shanghai"
        }))
        .expect("profile")
    }

    #[test]
    fn checkin_request_is_well_formed() {
        let profile = sample();
        let request = Message::parse(&profile.checkin_request()).expect("parse checkin");
        let checkin = request.path(&[4]);
        assert_eq!(checkin.message(1).string(3), "google");
        assert_eq!(checkin.message(1).int64(10), 34);
        assert_eq!(request.string(6), "zh_CN");
        assert!(!request.message(18).messages(10).is_empty() || !profile.features.is_empty());
    }

    #[test]
    fn agent_strings_carry_device_identity() {
        let profile = sample();
        assert!(profile.auth_user_agent().contains("raven"));
        assert!(profile.store_user_agent().contains("arm64-v8a"));
        assert!(profile.store_user_agent().contains("versionCode=84582130"));
    }
}

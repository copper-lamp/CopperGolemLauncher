//! 主题服务：深浅色模式（dark / light / auto）与强调色。
//!
//! 令牌本身由前端消费 `var(--copper-*)` 渲染；本服务负责校验与持久化设置，
//! 前端通过 `settings.changed` 事件实时响应。

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::KernelError;
use crate::services::settings::SettingsService;

/// 外观模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    Dark,
    Light,
    Auto,
    Time,
}

/// 主题服务。
pub struct ThemeService {
    settings: Arc<SettingsService>,
}

impl ThemeService {
    pub fn new(settings: Arc<SettingsService>) -> Self {
        Self { settings }
    }

    pub fn mode(&self) -> ThemeMode {
        self.settings
            .get::<ThemeMode>("theme.mode")
            .unwrap_or(ThemeMode::Auto)
    }

    pub fn set_mode(&self, mode: ThemeMode) -> Result<(), KernelError> {
        self.settings.set("theme.mode", &mode)
    }

    /// 当前强调色（#RRGGBB）。
    pub fn accent(&self) -> String {
        self.settings
            .get::<String>("theme.accent")
            .filter(|s| is_valid_hex_color(s))
            .unwrap_or_else(|| "#3b82f6".to_string())
    }

    pub fn set_accent(&self, hex: &str) -> Result<(), KernelError> {
        if !is_valid_hex_color(hex) {
            return Err(KernelError::InvalidArgument(format!(
                "invalid accent color: {hex}（需 #RRGGBB）"
            )));
        }
        self.settings.set("theme.accent", &hex.to_lowercase())
    }

    /// 主题快照（供前端启动时一次性应用）。
    pub fn snapshot(&self) -> Value {
        serde_json::json!({
            "mode": self.mode(),
            "accent": self.accent(),
        })
    }

    /// 把 `auto` / `time` 解析成具体的深浅色。`auto` 读系统「默认应用模式」，
    /// `time` 按本地时间 07:00–20:00 判浅色，与前端 `theme/index.ts` 同一规则。
    pub fn resolved_mode(&self) -> ThemeMode {
        match self.mode() {
            ThemeMode::Dark => ThemeMode::Dark,
            ThemeMode::Light => ThemeMode::Light,
            ThemeMode::Auto => {
                if system_prefers_dark() {
                    ThemeMode::Dark
                } else {
                    ThemeMode::Light
                }
            }
            ThemeMode::Time => {
                if local_minutes_of_day().is_some_and(|minutes| (7 * 60..20 * 60).contains(&minutes)) {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                }
            }
        }
    }

    /// 完整语义令牌：前端与原生模组共用的唯一事实源。
    ///
    /// 字段名与 `tokens.css` 的 `--copper-*` 一一对应（去掉前缀、`-` 换驼峰）；
    /// `mode` 是解析后的 `dark` / `light`，`accent` 与 `accentForeground` 来自设置。
    pub fn tokens(&self) -> Value {
        let accent = self.accent();
        let foreground = readable_foreground(&accent);
        let mut tokens = if matches!(self.resolved_mode(), ThemeMode::Dark) {
            dark_tokens()
        } else {
            light_tokens()
        };
        tokens["accent"] = Value::String(accent);
        tokens["accentForeground"] = Value::String(foreground);
        tokens
    }
}

/// 强调色上的可读前景（黑 / 白），与前端 `readableForeground` 同一算法。
pub fn readable_foreground(hex: &str) -> String {
    let value = hex.trim().trim_start_matches('#');
    let channel = |index: usize| u32::from_str_radix(&value[index..index + 2], 16).unwrap_or(0);
    let (r, g, b) = (channel(0), channel(2), channel(4));
    let luminance = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
    if luminance > 140.0 {
        "#0f1419".to_string()
    } else {
        "#ffffff".to_string()
    }
}

/// 深色令牌表，与 `tokens.css` 的 `:root` 同值（`accent` 由 [`ThemeService::tokens`] 覆盖）。
fn dark_tokens() -> Value {
    serde_json::json!({
        "mode": "dark",
        "accent": "#c97b3d",
        "accentForeground": "#ffffff",
        "success": "#3fb950",
        "warning": "#d29922",
        "danger": "#f85149",
        "info": "#58a6ff",
        "bg": "#0d1117",
        "surface": "#161b22",
        "surface2": "#1c2129",
        "surface3": "#222830",
        "border": "#30363d",
        "text": "#e6edf3",
        "textSecondary": "#8b949e",
        "textDisabled": "#484f58",
        "hover": "rgba(255, 255, 255, 0.06)",
        "active": "rgba(255, 255, 255, 0.1)",
        "press": "rgba(255, 255, 255, 0.09)",
        "overlay": "rgba(0, 0, 0, 0.6)",
        "shadow": { "offsetY": 4.0, "blur": 18.0, "alpha": 0.45 },
        "shadowSubtle": { "offsetY": 1.0, "blur": 3.0, "alpha": 0.28 },
        "shadowRaised": [
            { "offsetY": 1.0, "blur": 2.0, "alpha": 0.35 },
            { "offsetY": 2.0, "blur": 8.0, "alpha": 0.22 }
        ],
        "segmentTrack": "rgba(255, 255, 255, 0.06)",
        "segmentThumb": "#2a313b",
        "segmentThumbRing": "rgba(255, 255, 255, 0.08)",
        "radius": { "sm": 6.0, "md": 10.0, "lg": 14.0, "full": 999.0 },
        "space": { "s1": 4.0, "s2": 8.0, "s3": 12.0, "s4": 16.0, "s5": 24.0, "s6": 32.0 },
        "control": { "h": 34.0, "hSm": 28.0, "hLg": 44.0 },
        "font": { "xs": 11.0, "sm": 12.0, "md": 13.0, "lg": 15.0, "xl": 18.0 },
        "duration": { "fast": 120.0, "base": 200.0 }
    })
}

/// 浅色令牌表，与 `tokens.css` 的 `html[data-theme="light"]` 同值。
fn light_tokens() -> Value {
    serde_json::json!({
        "mode": "light",
        "accent": "#c97b3d",
        "accentForeground": "#ffffff",
        "success": "#1a7f37",
        "warning": "#9a6700",
        "danger": "#d1242f",
        "info": "#0969da",
        "bg": "#f6f7f9",
        "surface": "#ffffff",
        "surface2": "#eceff2",
        "surface3": "#e1e5ea",
        "border": "#d4dae1",
        "text": "#1f2328",
        "textSecondary": "#59636e",
        "textDisabled": "#8c959f",
        "hover": "rgba(0, 0, 0, 0.05)",
        "active": "rgba(0, 0, 0, 0.09)",
        "press": "rgba(0, 0, 0, 0.06)",
        "overlay": "rgba(31, 35, 40, 0.45)",
        "shadow": { "offsetY": 4.0, "blur": 16.0, "alpha": 0.12 },
        "shadowSubtle": { "offsetY": 1.0, "blur": 2.0, "alpha": 0.06 },
        "shadowRaised": [
            { "offsetY": 1.0, "blur": 2.0, "alpha": 0.08 },
            { "offsetY": 2.0, "blur": 8.0, "alpha": 0.06 }
        ],
        "segmentTrack": "rgba(31, 35, 40, 0.06)",
        "segmentThumb": "#ffffff",
        "segmentThumbRing": "rgba(31, 35, 40, 0.04)",
        "radius": { "sm": 6.0, "md": 10.0, "lg": 14.0, "full": 999.0 },
        "space": { "s1": 4.0, "s2": 8.0, "s3": 12.0, "s4": 16.0, "s5": 24.0, "s6": 32.0 },
        "control": { "h": 34.0, "hSm": 28.0, "hLg": 44.0 },
        "font": { "xs": 11.0, "sm": 12.0, "md": 13.0, "lg": 15.0, "xl": 18.0 },
        "duration": { "fast": 120.0, "base": 200.0 }
    })
}

/// 系统「默认应用模式」是否为深色。读不到时按深色处理（与前端默认一致）。
#[cfg(windows)]
fn system_prefers_dark() -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(KEY),
            &HSTRING::from("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            Some(std::ptr::null_mut()),
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    status == ERROR_SUCCESS && value == 0
}

#[cfg(not(windows))]
fn system_prefers_dark() -> bool {
    true
}

/// 本地时间自零点起的分钟数。
#[cfg(windows)]
fn local_minutes_of_day() -> Option<u32> {
    use windows::Win32::Foundation::SYSTEMTIME;
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let now: SYSTEMTIME = unsafe { GetLocalTime() };
    Some(now.wHour as u32 * 60 + now.wMinute as u32)
}

#[cfg(not(windows))]
fn local_minutes_of_day() -> Option<u32> {
    // 非 Windows 平台没有可靠的本地时区换算：按 UTC 判定，宁可偏暗。
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(((seconds / 60) % (24 * 60)) as u32)
}

/// 校验 `#RRGGBB` 颜色。
pub fn is_valid_hex_color(s: &str) -> bool {
    let s = s.trim();
    let hex = s.strip_prefix('#').unwrap_or(s);
    hex.len() == 6 && hex.chars().all(|c| c.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::events::EventBus;
    use crate::services::database::{DatabaseService, CORE_MIGRATIONS};
    use std::collections::HashMap;

    fn service(mode: &str, accent: &str) -> ThemeService {
        let temp = tempfile::tempdir().expect("temp dir");
        let db = Arc::new(DatabaseService::open(&temp.path().join("core.db")).expect("db"));
        db.migrate_scope("core", CORE_MIGRATIONS).expect("migrations");
        let settings = Arc::new(
            SettingsService::new(db, Arc::new(EventBus::new()), HashMap::new())
                .expect("settings"),
        );
        settings.set("theme.mode", &mode).expect("set mode");
        settings.set("theme.accent", &accent.to_owned()).expect("set accent");
        ThemeService::new(settings)
    }

    #[test]
    fn tokens_follow_mode_and_accent() {
        let dark = service("dark", "#3366ff").tokens();
        assert_eq!(dark["mode"], "dark");
        assert_eq!(dark["surface"], "#161b22");
        assert_eq!(dark["accent"], "#3366ff");
        assert_eq!(dark["accentForeground"], "#ffffff");

        let light = service("light", "#ffffff").tokens();
        assert_eq!(light["mode"], "light");
        assert_eq!(light["surface"], "#ffffff");
        assert_eq!(light["text"], "#1f2328");
        assert_eq!(light["accentForeground"], "#0f1419");
    }

    #[test]
    fn tokens_carry_every_group_the_mod_parses() {
        let tokens = service("dark", "#c97b3d").tokens();
        for key in [
            "success", "warning", "danger", "info", "bg", "surface", "surface2", "surface3",
            "border", "text", "textSecondary", "textDisabled", "hover", "active", "press",
            "overlay", "shadow", "shadowSubtle", "shadowRaised", "segmentTrack", "segmentThumb",
            "segmentThumbRing", "radius", "space", "control", "font", "duration",
        ] {
            assert!(tokens.get(key).is_some(), "缺少令牌 {key}");
        }
        assert_eq!(tokens["radius"]["lg"], 14.0);
        assert_eq!(tokens["space"]["s4"], 16.0);
        assert_eq!(tokens["control"]["hSm"], 28.0);
        assert_eq!(tokens["font"]["md"], 13.0);
        assert_eq!(tokens["duration"]["base"], 200.0);
        assert_eq!(tokens["shadowRaised"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn explicit_modes_resolve_to_themselves() {
        assert_eq!(service("dark", "#c97b3d").resolved_mode(), ThemeMode::Dark);
        assert_eq!(service("light", "#c97b3d").resolved_mode(), ThemeMode::Light);
    }

    #[test]
    fn readable_foreground_matches_frontend_rule() {
        assert_eq!(readable_foreground("#ffffff"), "#0f1419");
        assert_eq!(readable_foreground("#000000"), "#ffffff");
        assert_eq!(readable_foreground("#c97b3d"), "#ffffff");
    }

    #[test]
    fn accent_falls_back_to_the_default_when_invalid() {
        let theme = service("dark", "not-a-color");
        assert!(is_valid_hex_color(&theme.accent()));
        assert_eq!(theme.tokens()["accent"], theme.accent());
    }
}

//! 主题令牌只读宿主能力。
//!
//! 原生模块（例如游戏内覆盖层）通过 HostRequest `theme.get` 拉取内核当前的完整
//! 语义令牌表，从而与启动器前端共用同一套视觉变量，而不是各自抄一份。

use serde_json::Value;
use tauri::{AppHandle, Manager};

use super::native_backend::NativeError;
use super::native_grants::require_capability;
use crate::state::KernelContext;

const GET: &str = "theme.get";
pub(super) const THEME_READ_CAPABILITY: &str = "theme:read";

pub(super) fn is_method(method: &str) -> bool {
    method == GET
}

/// 只读、无参数：返回 [`crate::services::theme::ThemeService::tokens`]。
pub(super) async fn dispatch(
    app: &AppHandle,
    capabilities: &[String],
    method: &str,
    params: Value,
) -> Result<Value, NativeError> {
    if !is_method(method) {
        return Err(NativeError::new("unknown_method", "Unknown theme host method"));
    }
    require_capability(capabilities, THEME_READ_CAPABILITY)?;
    // 只读能力不接受任何参数：多余字段一律拒绝，避免模块把这里当成通用通道。
    if !params.is_object() || params.as_object().is_some_and(|object| !object.is_empty()) {
        return Err(invalid_arguments());
    }
    Ok(app.state::<KernelContext>().theme().tokens())
}

fn invalid_arguments() -> NativeError {
    NativeError::new("invalid_arguments", "theme.get takes no arguments")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_theme_get_is_routed_here() {
        assert!(is_method(GET));
        assert!(!is_method("theme.set"));
        assert!(!is_method("filesystem.resolve"));
    }

    #[test]
    fn capability_is_required_and_arguments_are_rejected() {
        let caps = [THEME_READ_CAPABILITY.to_owned()];
        assert!(require_capability(&caps, THEME_READ_CAPABILITY).is_ok());
        assert!(require_capability(&[], THEME_READ_CAPABILITY).is_err());
        for params in [
            Value::Null,
            Value::Array(vec![]),
            Value::String("dark".into()),
            serde_json::json!({ "mode": "light" }),
        ] {
            assert!(
                !params.is_object() || params.as_object().is_some_and(|object| !object.is_empty()),
                "{params}"
            );
        }
        assert!(serde_json::json!({}).as_object().is_some_and(|object| object.is_empty()));
    }
}

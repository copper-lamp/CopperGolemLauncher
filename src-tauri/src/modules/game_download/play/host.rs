//! Android host bridge for the Play flow.
//!
//! Two jobs only, both mechanical:
//! - hand Rust a device descriptor JSON (Build/屏幕/GLES/系统特性);
//! - start the Google sign-in Activity and return immediately; the oauth token
//!   comes back through the file mailbox, the same pattern the game host uses.
//!
//! The class reference is registered from Kotlin because `FindClass` on an
//! attached native thread resolves against the system class loader and cannot
//! see application classes.

use super::client::{PlayError, PlayErrorKind};
use super::device::DeviceProfile;

#[cfg(target_os = "android")]
mod jni_bridge {
    use std::sync::OnceLock;

    use jni::objects::{GlobalRef, JClass, JString, JValue};
    use jni::{JNIEnv, JavaVM};

    use crate::modules::game_download::play::device::DeviceProfile;
    use crate::modules::game_download::play::client::{PlayError, PlayErrorKind};

    static BRIDGE: OnceLock<GlobalRef> = OnceLock::new();

    #[no_mangle]
    pub extern "system" fn Java_com_copperlamp_coppergolem_play_CopperPlayBridge_nativeRegisterBridge(
        env: JNIEnv,
        _class: JClass,
        bridge: JClass,
    ) {
        match env.new_global_ref(&bridge) {
            Ok(reference) => {
                if BRIDGE.set(reference).is_err() {
                    log::warn!("[play] bridge already registered");
                }
            }
            Err(error) => log::error!("[play] unable to retain bridge class: {error}"),
        }
    }

    fn vm() -> Result<&'static JavaVM, PlayError> {
        crate::platform::android::android_vm().ok_or_else(|| {
            PlayError::new(
                PlayErrorKind::Unsupported,
                "Android Java 虚拟机尚未就绪",
            )
        })
    }

    fn bridge() -> Result<&'static GlobalRef, PlayError> {
        BRIDGE.get().ok_or_else(|| {
            PlayError::new(
                PlayErrorKind::Unsupported,
                "Google Play 桥尚未注册，请重启启动器",
            )
        })
    }

    pub fn device_profile() -> Result<DeviceProfile, PlayError> {
        let vm = vm()?;
        let bridge = bridge()?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?;
        let value = env
            .call_static_method(bridge, "deviceProfile", "()Ljava/lang/String;", &[])
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?;
        let object = value
            .l()
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?;
        if object.is_null() {
            return Err(PlayError::new(
                PlayErrorKind::Unsupported,
                "设备信息不可用",
            ));
        }
        let text: String = env
            .get_string(&JString::from(object))
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?
            .into();
        serde_json::from_str(&text)
            .map_err(|error| PlayError::new(PlayErrorKind::Malformed, error.to_string()))
    }

    pub fn start_sign_in(request_id: &str) -> Result<(), PlayError> {
        let vm = vm()?;
        let bridge = bridge()?;
        let mut env = vm
            .attach_current_thread()
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?;
        let argument = env
            .new_string(request_id)
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?;
        let started = env
            .call_static_method(
                bridge,
                "startSignIn",
                "(Ljava/lang/String;)Z",
                &[JValue::Object(&argument)],
            )
            .map_err(|error| PlayError::new(PlayErrorKind::Unsupported, error.to_string()))?;
        if started.z().unwrap_or(false) {
            Ok(())
        } else {
            Err(PlayError::new(
                PlayErrorKind::Unsupported,
                "无法打开 Google 登录页，请重启启动器后重试",
            ))
        }
    }
}

#[cfg(target_os = "android")]
pub use jni_bridge::{device_profile, start_sign_in};

#[cfg(not(target_os = "android"))]
pub fn device_profile() -> Result<DeviceProfile, PlayError> {
    Err(PlayError::new(
        PlayErrorKind::Unsupported,
        "Google Play 下载仅支持 Android",
    ))
}

#[cfg(not(target_os = "android"))]
pub fn start_sign_in(_request_id: &str) -> Result<(), PlayError> {
    Err(PlayError::new(
        PlayErrorKind::Unsupported,
        "Google Play 登录仅支持 Android",
    ))
}

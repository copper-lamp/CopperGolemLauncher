//! Bedrock quick-play target formatting, without launching a game process.

use crate::error::KernelError;

use super::QuickPlayTarget;

/// 把快速进入目标转成 Bedrock 的激活参数（Activation Arguments）。
///
/// Bedrock 与 Java 用的是两套完全不同的机制：Java 启动器解析
/// `--quickPlaySingleplayer`/`--quickPlayMultiplayer`，Bedrock 客户端只认
/// 激活参数——命令行里一个 `minecraft://` URI，或 `-参数名 值`。
/// 这里走 URI，因为协议监听器由游戏自己在启动时注册，且能复用同一套
/// `load`/`connect` 动词（见 Minecraft Wiki「激活参数」）。
///
/// 含空格或非 ASCII 的世界名必须百分号编码：游戏按 RFC 3986 解码查询串，
/// 直接把原始 UTF-8 塞进命令行会被 `CommandLineToArgvW` 与 URI 解析器
/// 以两种不同方式误解。
#[cfg(any(windows, test))]
pub(crate) fn quick_play_arg(target: &QuickPlayTarget) -> Result<String, KernelError> {
    match target {
        QuickPlayTarget::Singleplayer(world) => {
            let world = world.trim();
            if world.is_empty() || world.chars().any(|c| c.is_control()) {
                return Err(KernelError::InvalidArgument("世界标识符无效".into()));
            }
            Ok(format!(
                "minecraft://connect/?localLevelId={}",
                percent_encode_uri_component(world)
            ))
        }
        QuickPlayTarget::Multiplayer(server) => {
            let server = server.trim();
            let (host, port) = server
                .rsplit_once(':')
                .ok_or_else(|| KernelError::InvalidArgument("服务器目标无效".into()))?;
            let host = host.trim().trim_matches(['[', ']']);
            let port: u16 = port
                .parse()
                .map_err(|_| KernelError::InvalidArgument("服务器端口无效".into()))?;
            if host.is_empty() || host.chars().any(|c| c.is_control()) {
                return Err(KernelError::InvalidArgument("服务器目标无效".into()));
            }
            Ok(format!(
                "minecraft://connect?serverUrl={}&serverPort={port}",
                percent_encode_uri_component(host)
            ))
        }
    }
}

/// Android 的快速进入激活 URI。
///
/// Android 游戏 Activity 只消费自己的 `connect` 深链，`minecraft://?load=`
/// 是桌面 GDK 激活参数的写法，透传到 Android 后会被静默忽略。因此世界改用
/// `minecraft://connect/?localLevelId=<level id>`（level id 即
/// `minecraftWorlds` 下的目录名，必须按查询组件编码），与 LeviLaunchroid
/// 快速启动使用的 `connect` 参数族一致；服务器沿用
/// `minecraft://connect?serverUrl=..&serverPort=..`（服务器走官方无斜杠写法）。
#[cfg(any(target_os = "android", test))]
pub(crate) fn android_activation_uri(target: &QuickPlayTarget) -> Result<String, KernelError> {
    match target {
        // 存档：Android 只认自己的 connect 深链，`minecraft://?load=` 是桌面写法，
        // 透传到 Android 会被静默忽略（4c2ef18 修过，别改回去）。
        QuickPlayTarget::Singleplayer(level_id) => {
            let level_id = level_id.trim();
            if level_id.is_empty() || level_id.chars().any(|c| c.is_control()) {
                return Err(KernelError::InvalidArgument("世界标识符无效".into()));
            }
            Ok(format!(
                "minecraft://connect/?localLevelId={}",
                percent_encode_uri_component(level_id)
            ))
        }
        // 服务器：走官方 `connect?serverUrl=`（无斜杠），与存档的写法刻意分开。
        QuickPlayTarget::Multiplayer(server) => {
            let (address, port) = server.rsplit_once(':').ok_or_else(|| KernelError::InvalidArgument("服务器地址无效".into()))?;
            let port = port.parse::<u16>().map_err(|_| KernelError::InvalidArgument("服务器端口无效".into()))?;
            crate::platform::android::minecraft_connect_uri(address.trim_matches(['[', ']']), port)
        }
    }
}

/// RFC 3986 查询串编码：只保留 unreserved 字符，其余按 UTF-8 字节转义。
///
/// 不引第三方 crate：这里只需要「不把 `&`、`=`、`?`、空格和非 ASCII
/// 漏进查询串」，实现固定，测试也固定。
#[cfg(any(windows, target_os = "android", test))]
fn percent_encode_uri_component(value: &str) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(value.len());
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                let _ = write!(out, "%{byte:02X}");
            }
        }
    }
    out
}

/// 组装 Bedrock GDK 的服务器快速进入目标，供隔离启动参数使用。
pub(crate) fn quick_play_server_target(address: &str, port: u16) -> Result<String, KernelError> {
    let address = address.trim();
    if address.is_empty() || address.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(KernelError::InvalidArgument("服务器地址无效".into()));
    }
    let target = if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    };
    Ok(target)
}

#[cfg(test)]
mod quick_play_tests {
    use super::{
        android_activation_uri, percent_encode_uri_component, quick_play_arg, quick_play_server_target,
        QuickPlayTarget,
    };

    #[test]
    fn builds_server_target_and_brackets_ipv6() {
        assert_eq!(quick_play_server_target("play.example.com", 19132).unwrap(), "play.example.com:19132");
        assert_eq!(quick_play_server_target("2001:db8::1", 19132).unwrap(), "[2001:db8::1]:19132");
    }

    #[test]
    fn rejects_invalid_server_address() {
        assert!(quick_play_server_target("", 19132).is_err());
        assert!(quick_play_server_target("play example.com", 19132).is_err());
    }

    /// 世界目录标识符走 `connect` 的 `localLevelId`，空格与中文都要编码；不能出现 Java 的
    /// `--quickPlaySingleplayer`，那个参数 Bedrock 根本不解析。
    #[test]
    fn builds_world_activation_uri() {
        let arg = quick_play_arg(&QuickPlayTarget::Singleplayer(
            "Tryzz's Skyblock Adventure - v1.79".into(),
        ))
        .unwrap();
        assert_eq!(
            arg,
            "minecraft://connect/?localLevelId=Tryzz%27s%20Skyblock%20Adventure%20-%20v1.79"
        );
        assert!(!arg.contains("quickPlay"));
        assert_eq!(
            quick_play_arg(&QuickPlayTarget::Singleplayer("空岛世界".into())).unwrap(),
            "minecraft://connect/?localLevelId=%E7%A9%BA%E5%B2%9B%E4%B8%96%E7%95%8C"
        );
    }

    #[test]
    fn android_activation_uri_covers_world_and_server() {
        // Android 走游戏自己的 connect 深链，世界用 level id（世界目录名）。
        assert_eq!(
            android_activation_uri(&QuickPlayTarget::Singleplayer("-90wbxtcYxg=".into())).unwrap(),
            "minecraft://connect/?localLevelId=-90wbxtcYxg%3D"
        );
        assert_eq!(
            android_activation_uri(&QuickPlayTarget::Singleplayer("空岛世界".into())).unwrap(),
            "minecraft://connect/?localLevelId=%E7%A9%BA%E5%B2%9B%E4%B8%96%E7%95%8C"
        );
        assert_eq!(
            android_activation_uri(&QuickPlayTarget::Multiplayer("play.example.com:19132".into())).unwrap(),
            "minecraft://connect?serverUrl=play.example.com&serverPort=19132"
        );
        assert!(android_activation_uri(&QuickPlayTarget::Singleplayer("  ".into())).is_err());
        assert!(android_activation_uri(&QuickPlayTarget::Multiplayer("host-without-port".into())).is_err());
    }

    #[test]
    fn builds_server_activation_uri_and_brackets_ipv6() {
        let target = quick_play_server_target("play.example.com", 19132).unwrap();
        assert_eq!(
            quick_play_arg(&QuickPlayTarget::Multiplayer(target)).unwrap(),
            "minecraft://connect?serverUrl=play.example.com&serverPort=19132"
        );
        let target = quick_play_server_target("2001:db8::1", 19132).unwrap();
        assert_eq!(
            quick_play_arg(&QuickPlayTarget::Multiplayer(target)).unwrap(),
            "minecraft://connect?serverUrl=2001%3Adb8%3A%3A1&serverPort=19132"
        );
    }

    /// 查询串里不得漏出分隔符：否则 `load` 值会被截断成另一个参数。
    #[test]
    fn encodes_query_separators() {
        assert_eq!(percent_encode_uri_component("a&b=c?d#e"), "a%26b%3Dc%3Fd%23e");
        assert_eq!(percent_encode_uri_component("AZaz09-._~"), "AZaz09-._~");
    }

    #[test]
    fn rejects_empty_world_and_malformed_server() {
        assert!(quick_play_arg(&QuickPlayTarget::Singleplayer("   ".into())).is_err());
        assert!(quick_play_arg(&QuickPlayTarget::Multiplayer("no-port".into())).is_err());
        assert!(quick_play_arg(&QuickPlayTarget::Multiplayer("[::1]:not-a-port".into())).is_err());
    }
}

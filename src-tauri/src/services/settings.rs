//! 设置服务：基于 `core_settings` KV 表的类型化读写。
//!
//! - 值以 JSON 存储；读写走内存缓存，写后同步落库。
//! - 任何写操作广播 `settings.changed` 事件（负载为发生变更的键值集合），模块据此联动。
//! - 默认值在 [`defaults`] 集中定义（对应设置页 通用 / 启动 / 个性 / 模块 四类）。

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use crate::error::KernelError;
use crate::services::telemetry::{self, Policy, ENABLED, EPOCH};
use std::time::Instant;
use crate::registry::events::EventBus;
use crate::services::database::DatabaseService;

/// 设置服务。
pub struct SettingsService {
    db: Arc<DatabaseService>,
    events: Arc<EventBus>,
    cache: RwLock<HashMap<String, Value>>,
    defaults: HashMap<String, Value>,
}

impl SettingsService {
    /// 创建设置服务并载入数据库缓存。`defaults` 为扁平化默认键值（点分键）。
    pub fn new(
        db: Arc<DatabaseService>,
        events: Arc<EventBus>,
        defaults: HashMap<String, Value>,
    ) -> Result<Self, KernelError> {
        let service = Self {
            db,
            events,
            cache: RwLock::new(HashMap::new()),
            defaults,
        };
        service.reload()?;
        Ok(service)
    }

    /// 从数据库全量重载缓存。
    pub fn reload(&self) -> Result<(), KernelError> {
        let mut cache = self.cache.write();
        cache.clear();
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT key, value FROM core_settings")?;
            let rows = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (key, raw) = row?;
                let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
                cache.insert(key, value);
            }
            Ok(())
        })?;
        drop(cache);
        Ok(())
    }

    /// 读取（先缓存后默认，不存在返回 None）。
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        if let Some(v) = self.cache.read().get(key) {
            if !v.is_null() {
                return serde_json::from_value(v.clone()).ok();
            }
        }
        self.defaults
            .get(key)
            .and_then(|d| serde_json::from_value(d.clone()).ok())
    }

    /// 键是否已存在（含默认值）。
    ///
    /// 用于区分「从未写过」与「写过但值为 false」：`get` 无法表达这两者的差别，
    /// 例如首次启动按地区写默认值只能执行一次。
    pub fn contains(&self, key: &str) -> bool {
        self.cache.read().contains_key(key) || self.defaults.contains_key(key)
    }

    /// 读取，带默认值兜底。
    pub fn get_or<T: DeserializeOwned + Clone>(&self, key: &str, default: T) -> T {
        self.get::<T>(key).unwrap_or(default)
    }

    /// 写入单个键并广播变更事件。
    pub fn set<T: Serialize>(&self, key: &str, value: &T) -> Result<(), KernelError> {
        self.set_many(&HashMap::from([(key.to_string(), serde_json::to_value(value)?)]))
    }

    pub(crate) fn telemetry_policy(&self, at: Instant) -> Policy {
        self.policy_for(&self.cache.read(), at)
    }

    fn policy_for(&self, cache: &HashMap<String, Value>, changed_at: Instant) -> Policy {
        let yes = |key| cache.get(key).filter(|v| !v.is_null()).or_else(|| self.defaults.get(key)) == Some(&Value::Bool(true));
        let epoch = yes(ENABLED).then(|| cache.get(EPOCH)
            .and_then(Value::as_str).unwrap_or("initial").to_owned());
        Policy { epoch, changed_at }
    }

    /// 批量写入并广播一次变更事件。
    pub fn set_many(
        &self,
        entries: &HashMap<String, Value>,
    ) -> Result<(), KernelError> {
        if entries.contains_key(super::wallpaper::DIRECTORY_KEY) {
            return Err(KernelError::InvalidArgument("Wallpaper directory is native-owned".into()));
        }
        self.persist_many(entries)
    }

    pub(super) fn set_wallpaper_directory<T: Serialize>(&self, value: &T) -> Result<(), KernelError> {
        self.persist_many(&HashMap::from([(super::wallpaper::DIRECTORY_KEY.to_owned(), serde_json::to_value(value)?)]))
    }

    fn persist_many(&self, entries: &HashMap<String, Value>) -> Result<(), KernelError> {
        if entries.contains_key(EPOCH) || entries.get(ENABLED).is_some_and(|value| !value.is_boolean()) {
            return Err(KernelError::InvalidArgument("Invalid telemetry setting".into()));
        }
        let mut changed = HashMap::new();
        let mut cache = self.cache.write();
        let privacy_changed = entries.contains_key(ENABLED);
        let epoch_value = (entries.get(ENABLED) == Some(&Value::Bool(false)))
            .then(|| Value::String(uuid::Uuid::new_v4().to_string()));
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            for (key, value) in entries {
                tx.execute(
                    "INSERT INTO core_settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![key, value.to_string()],
                )?;
                changed.insert(key.clone(), value.clone());
            }
            if let Some(epoch) = &epoch_value {
                tx.execute("INSERT INTO core_settings (key, value) VALUES (?1, ?2)
                    ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![EPOCH, epoch.to_string()])?;
            }
            tx.commit()?;
            Ok(())
        })?;
        cache.extend(changed.clone());
        if let Some(epoch) = epoch_value { cache.insert(EPOCH.to_owned(), epoch); }
        if privacy_changed { telemetry::update_policy(self.policy_for(&cache, Instant::now())); }
        drop(cache);
        if changed.remove(super::wallpaper::DIRECTORY_KEY).is_none() || !changed.is_empty() {
            self.events.publish("settings.changed", Value::Object(changed.into_iter().collect()));
        }
        Ok(())
    }

    /// Delete a private extension setting without allowing resets of core settings.
    pub(crate) fn delete_extension_setting(&self, owner: &str, key: &str) -> Result<bool, KernelError> {
        let key = format!("extension.settings/{owner}/{key}");
        let mut cache = self.cache.write();
        let deleted = self.db.with_conn(|conn| {
            Ok(conn.execute("DELETE FROM core_settings WHERE key = ?1", [&key])? != 0)
        })?;
        cache.remove(&key);
        drop(cache);
        if deleted {
            self.events.publish("settings.changed", Value::Object([(key, Value::Null)].into_iter().collect()));
        }
        Ok(deleted)
    }

    /// 全量设置快照（含默认值）。
    pub fn all(&self) -> HashMap<String, Value> {
        let mut map = self.defaults.clone();
        for (k, v) in self.cache.read().iter() {
            map.insert(k.clone(), v.clone());
        }
        map.remove(EPOCH);
        map.remove(super::wallpaper::DIRECTORY_KEY);
        map
    }
}

#[cfg(test)]
#[path = "settings_tests.rs"]
mod tests;

/// 默认设置（扁平点分键）。
pub fn defaults() -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(ENABLED.into(), Value::Bool(true));
    // 通用
    m.insert("locale".into(), Value::String("zh-CN".into()));
    m.insert("theme.mode".into(), Value::String("dark".into()));
    m.insert("theme.accent".into(), Value::String("#c97b3d".into()));
    // 游戏目录（版本根；空 = 使用默认 %APPDATA%/.../versions）
    m.insert("game.directory".into(), Value::String(String::new()));
    #[cfg(windows)]
    for key in ["game.compat_levi_directory", "game.compat_bb_directory"] {
        m.insert(key.into(), Value::String(String::new()));
    }
    // LLM 模型表（非敏感项）由 `services::llm` 以单键 `llm.models`（JSON 数组）自持，
    // 缺失即空表，故不在此设默认。API Key 不走设置——密钥环存储见 `services::llm`
    // （settings_all 会整表下发前端）。内核不预设任何 base URL。
    // 启动
    m.insert("launch.default_version".into(), Value::String(String::new()));
    m.insert("launch.memory_mb".into(), Value::Number(4096.into()));
    m.insert("launch.args".into(), Value::String(String::new()));
    // 全局环境变量（每行 KEY=VALUE）；实例自己的同名值优先。
    m.insert("launch.env_vars".into(), Value::String(String::new()));
    m.insert("launch.after_launch".into(), Value::String("keep".into()));
    m.insert("launch.after_game_exit".into(), Value::String("keep".into()));
    // 安卓：启动游戏时写入当前账户的 XAL 凭证，让游戏静默登录。
    // 默认开启；关闭后启动器不写/不启用受管凭证，游戏走自身登录。
    m.insert("launch.use_launcher_account".into(), Value::Bool(true));
    // 安卓：启动时加载实例 mods/ 下的原生模组（需要内置 Preloader）。
    // 关闭后宿主不加载 Preloader，也不读取模组目录。
    m.insert("launch.android_native_mods".into(), Value::Bool(true));
    // 个性：动画预设 fast / smooth / silky（以 smooth 为基准倍率）。
    m.insert("appearance.motion_preset".into(), Value::String("smooth".into()));
    m.insert("appearance.list_density".into(), Value::String("comfortable".into()));
    m.insert("appearance.animations".into(), Value::Bool(true));
    m.insert("performance.render".into(), Value::String("balanced".into()));
    // 下载：资产层镜像偏好（auto / github / jsdelivr / ghproxy / gitcode）。
    // 只影响资产层（安装包、图标）的地址排序；GitHub 流量的统一加速由
    // github.proxy.* 控制，索引层同样经该代理服务（签名校验不放松）。
    m.insert("download.mirror".into(), Value::String("auto".into()));
    // GitHub 统一代理。默认关闭；中国大陆首次启动由 GithubProxyService
    // 按系统地区写入一次 true，之后完全尊重用户的选择。
    m.insert("github.proxy.enabled".into(), Value::Bool(false));
    m.insert("github.proxy.mode".into(), Value::String("auto".into()));
    m.insert(
        "github.proxy.selected".into(),
        Value::String("gh-proxy.com".into()),
    );
    m.insert("github.proxy.custom".into(), Value::Array(Vec::new()));
    m.insert("github.proxy.region".into(), Value::String(String::new()));
    m.insert(
        "github.proxy.region_source".into(),
        Value::String(String::new()),
    );
    // 下载：同时下载数（1~5）。运行期可即时调整，见 `commands::download`。
    m.insert("download.concurrency".into(), Value::Number(3.into()));
    // 下载：下载页「最近下载」展示条目上限（0 = 不显示）。
    // 仅约束**展示窗口**：历史行落库于 `core_download_task`，真实的表规模
    // 由内核侧 `services::download::HISTORY_KEEP` 兜底淘汰，两者不是一回事。
    m.insert("download.history_limit".into(), Value::Number(50.into()));
    // 模块：元数据发布通道过滤（stable / beta / dev，可用 `+` 组合，如 `stable+beta`）。
    m.insert("registry.channel".into(), Value::String("stable".into()));
    // 更新（启动器自更新，与上面的模块通道是两回事）：
    // - 仓库：GitHub Releases 来源，`owner/name` 形式。改它即改更新源，
    //   用于自建镜像或 fork 内测；发布产物命名约定见 docs/铜核心/更新系统.md 3.2。
    m.insert(
        "update.repo".into(),
        Value::String("copper-lamp/CopperGolemLauncher".into()),
    );
    // 更新通道：stable 只看正式版；beta / dev 额外接纳预发布。
    // 内测阶段的发布全部标记为预发布，默认值取 `beta`，否则默认静默检查永远「已是最新」。
    // 转为正式版时与前端 `AboutTab.vue` 的默认值一起改回 `stable`。
    m.insert("update.channel".into(), Value::String("beta".into()));
    // 启动后自动检查一次更新。检查全程在后台且失败静默（services::updater），
    // 关掉后仅保留设置页的手动入口。
    m.insert("update.auto_check".into(), Value::Bool(true));
    // 内容下载：列表筛选持久化（来源 / 类型 / 游戏版本 / 排序方式；空串 = 不限）。
    m.insert("content.filter.source".into(), Value::String(String::new()));
    m.insert("content.filter.type".into(), Value::String(String::new()));
    m.insert("content.filter.version".into(), Value::String(String::new()));
    m.insert(
        "content.filter.sort".into(),
        Value::String("downloads_desc".into()),
    );
    m
}

//! 内核能力服务：路径、数据库、设置、i18n、LLM 配置、主题、下载队列、账户、更新、商店授权、提示。
//!
//! 服务之间允许有限依赖（如设置被主题 / i18n 依赖，提示依赖 i18n），
//! 但不允许反向依赖命令层。

pub mod account;
pub(crate) mod system_xbox_account;
pub mod android_package;
pub mod instance_metadata;
pub mod instance_layout;
pub(crate) mod instance_access;
pub(crate) mod instance_query;
pub(crate) mod instance_compatibility;
pub mod instance_receipts;
pub(crate) mod content_archive;
pub(crate) mod native_save;
pub(crate) mod content_records;
pub mod bedrock_auth;
pub mod xal_export;
pub mod game_prerequisites;
pub mod github_proxy;
pub mod loader_catalog;
pub(crate) mod loader_recovery;
pub mod lip_engine;
pub mod lip_install;
pub(crate) mod lip_jobs;
pub mod system_runtime;
pub mod database;
pub mod download;
pub mod http_client;
pub mod i18n;
pub mod llm;
pub mod translation;
pub mod paths;
pub mod playtime;
pub mod metadata_cache;
mod levi_leveldb;
pub mod levi_preferences;
pub mod storage;
pub mod storage_scan;
pub mod storage_usage;
pub mod registry;
pub mod settings;
pub mod native_install;
pub mod store_entitlement;
pub mod store_wam;
pub mod store_device;
pub mod store_key_cache;
pub mod store_rst;
pub mod store_rst_transport;
pub mod theme;
pub mod tips;
pub mod updater;
pub mod window;
pub(crate) mod wallpaper;
pub(crate) mod game_install_state;

pub(crate) mod telemetry;

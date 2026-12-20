//! Restart-safe storage relocation. The locator lives outside the movable launcher DB.
use std::path::{Path,PathBuf};
use serde::{Deserialize,Serialize};
use rusqlite::OptionalExtension;
use sha2::{Digest,Sha256};
use crate::error::KernelError;
use super::paths::{Paths,ensure_writable_dir};
#[derive(Debug,Clone,Serialize,Deserialize,Default)]
#[serde(rename_all="camelCase")]
pub struct StorageRequest { pub launcher_root: Option<String>, pub game_root: Option<String> }
#[derive(Debug,Clone,Serialize,Deserialize)]
#[serde(rename_all="camelCase")]
struct Plan { source: PathBuf, target: PathBuf, old_versions: PathBuf, old_packages: PathBuf, game_root: Option<PathBuf> }
fn db(dir:&Path)->Result<rusqlite::Connection,KernelError>{
    ensure_writable_dir(dir,"存储定位器")?;
    let c=rusqlite::Connection::open(dir.join("storage-locator.sqlite"))?;
    c.execute_batch("CREATE TABLE IF NOT EXISTS locator (key TEXT PRIMARY KEY,value TEXT NOT NULL)")?; Ok(c)
}
fn get(c:&rusqlite::Connection,key:&str)->Result<Option<String>,KernelError>{Ok(c.query_row("SELECT value FROM locator WHERE key=?1",[key],|r|r.get(0)).optional()?)}
fn set(c:&rusqlite::Connection,key:&str,value:&str)->Result<(),KernelError>{c.execute("INSERT INTO locator(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[key,value])?;Ok(())}
fn error(message:impl Into<String>)->KernelError{KernelError::Config(message.into())}
fn path(raw:&str)->Result<PathBuf,KernelError>{
    if raw.starts_with("content:") {return Err(error("SAF document URI 尚无可用的持久目录桥接；请选择应用私有目录或已授权的文件系统路径"));}
    let p=PathBuf::from(raw.trim());
    if !p.is_absolute(){return Err(error("存储位置必须是绝对路径"));}
    if p.components().any(|c|matches!(c,std::path::Component::ParentDir)){return Err(error("存储路径不能包含上级目录跳转"));}
    Ok(p)
}
fn linked(meta:&std::fs::Metadata)->bool{
    if meta.file_type().is_symlink(){return true;}
    #[cfg(windows)] { use std::os::windows::fs::MetadataExt; if meta.file_attributes() & 0x400 != 0 {return true;} }
    false
}
fn reject_links(p:&Path)->Result<(),KernelError>{
    for ancestor in p.ancestors(){match std::fs::symlink_metadata(ancestor){Ok(m) if linked(&m)=>return Err(error(format!("存储路径含符号链接或重解析点: {}",ancestor.display()))),Ok(_)=>{},Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},Err(e)=>return Err(e.into())}}
    Ok(())
}
fn separate(source:&Path,target:&Path)->Result<(),KernelError>{
    reject_links(source)?;reject_links(target)?;
    if source==target{return Ok(());}
    // Canonicalize existing ancestors, so case aliases on Windows cannot bypass overlap checks.
    fn normalized(p:&Path)->Result<PathBuf,KernelError>{if p.exists(){return Ok(p.canonicalize()?);}let parent=p.parent().ok_or_else(||error("无效存储根"))?;Ok(normalized(parent)?.join(p.file_name().ok_or_else(||error("无效存储根"))?))}
    let s=normalized(source)?;let t=normalized(target)?;
    if s==t||s.starts_with(&t)||t.starts_with(&s){return Err(error("源和目标目录不能重叠或互为父目录"));}Ok(())
}
fn empty_destination(p:&Path)->Result<(),KernelError>{
    reject_links(p)?;
    if p.exists() && (!p.is_dir()||std::fs::read_dir(p)?.next().is_some()){return Err(error(format!("目标必须为空目录，保留现有内容: {}",p.display())));}
    ensure_writable_dir(p,"迁移目标")
}
fn write_marker(dir:&Path,token:&str)->Result<(),KernelError>{use std::io::Write;let mut file=std::fs::File::create(dir.join(".cgl-migration-owner"))?;file.write_all(token.as_bytes())?;file.sync_all()?;Ok(())}
fn digest(p:&Path)->Result<Vec<u8>,KernelError>{use std::io::Read;let mut f=std::fs::File::open(p)?;let mut h=Sha256::new();let mut b=[0u8;65536];loop{let n=f.read(&mut b)?;if n==0{break;}h.update(&b[..n]);}Ok(h.finalize().to_vec())}
fn copy_tree(source:&Path,target:&Path)->Result<(),KernelError>{
    let meta=std::fs::symlink_metadata(source)?;if linked(&meta){return Err(error(format!("拒绝复制符号链接或重解析点: {}",source.display())));}
    if meta.is_dir(){std::fs::create_dir_all(target)?;for e in std::fs::read_dir(source)?{let e=e?;copy_tree(&e.path(),&target.join(e.file_name()))?;}}
    else if meta.is_file(){std::fs::copy(source,target)?;std::fs::OpenOptions::new().write(true).open(target)?.sync_all()?;if digest(source)?!=digest(target)?{return Err(error(format!("复制校验失败: {}",source.display())));}}
    else{return Err(error("迁移不支持设备或特殊文件"));}Ok(())
}
/// 安卓数据根提示文件名。
const ANDROID_ROOT_HINT: &str = "copper-storage-root.txt";

/// 迁移完成标记：外部根写成功后才落，用来区分「已搬完」与「搬到一半」。
const ANDROID_ROOT_DONE: &str = ".cgl-storage-move.done";

/// 读取安卓外部根提示。
///
/// 提示文件由 Kotlin 写在内部存储的 `<dataDir>/copper-storage-root.txt`（见
/// `AndroidStorageRoot.kt`）。这里只做**防御性校验**：必须是绝对路径、不含上级
/// 跳转、不是符号链接、且确实可写——校验不过就当作没有提示，回退内部根。
#[cfg(target_os = "android")]
pub fn android_external_root(locator: &Path) -> Option<std::path::PathBuf> {
    // locator = <root>/bootstrap，提示文件在它的祖父目录（<dataDir>）下。
    let data_dir = locator.parent()?.parent()?;
    let raw = std::fs::read_to_string(data_dir.join(ANDROID_ROOT_HINT)).ok()?;
    let raw = raw.trim();
    if raw.is_empty() { return None; }
    let path = path(raw).ok()?;
    reject_links(&path).ok()?;
    if ensure_writable_dir(&path, "安卓外部数据目录").is_err() {
        log::warn!("[storage] 外部数据目录不可写，回退内部存储: {}", path.display());
        return None;
    }
    Some(path)
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn android_external_root(_locator: &Path) -> Option<std::path::PathBuf> { None }

/// 把内部存储的旧数据一次性搬到安卓外部根（用户选择「直接移动，不保留内部副本」）。
///
/// 流程：内部 `data/` → `<target>/.cgl-migrating/data`（[`copy_tree`] 逐文件校验
/// SHA-256）→ 同卷 `rename` 逐个启用 → 写完成标记 → 删除内部旧数据。
/// 任何一步失败都保留内部数据并清理半成品，启动照常在内部根继续。
///
/// 只搬 `data`（用户数据与实例）；`cache` 是可再生成的派生物，直接丢弃。
#[cfg(target_os = "android")]
pub fn adopt_android_root(legacy: &Path, target: &Path) {
    let done = target.join(ANDROID_ROOT_DONE);
    if done.is_file() {
        // 上次已搬完，只是删除内部副本时中断了：补删即可。
        if let Ok(entries) = std::fs::read_dir(legacy) {
            for entry in entries.flatten() {
                // Pending launcher updates live here independently of game data migration.
                if entry.file_name() == "copper-update-packages" { continue; }
                let _ = remove_entry(&entry.path());
            }
        }
        return;
    }
    if !legacy.join("data").is_dir() {
        // 全新安装：没有历史数据可搬，标记直接算完成。
        let _ = std::fs::write(&done, b"");
        return;
    }
    let staging = target.join(".cgl-migrating");
    let _ = std::fs::remove_dir_all(&staging);
    let result = (|| -> Result<(), KernelError> {
        ensure_writable_dir(&staging, "安卓存储迁移暂存")?;
        copy_tree(&legacy.join("data"), &staging.join("data"))?;
        write_marker(&staging, "android-root-move")?;
        // 同卷 rename：这里不会跨文件系统，逐个顶层条目原子启用。
        for entry in std::fs::read_dir(&staging)? {
            let entry = entry?;
            let name = entry.file_name();
            let from = entry.path();
            let to = target.join(&name);
            if to.exists() {
                return Err(error(format!("迁移目标已存在同名条目: {}", to.display())));
            }
            std::fs::rename(&from, &to)?;
        }
        std::fs::write(&done, b"")?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&staging);
    match result {
        Ok(()) => {
            log::info!("[storage] 安卓数据根已迁移到 {}", target.display());
            // 用户选择「不保留内部副本」：搬完即删，失败只记日志。
            if let Ok(entries) = std::fs::read_dir(legacy) {
                for entry in entries.flatten() {
                    // Pending launcher updates live here independently of game data migration.
                    if entry.file_name() == "copper-update-packages" { continue; }
                    if let Err(e) = remove_entry(&entry.path()) {
                        log::warn!("[storage] 清理内部旧数据失败 {}: {e}", entry.path().display());
                    }
                }
            }
        }
        Err(e) => {
            log::error!("[storage] 安卓数据根迁移失败，继续使用内部存储: {e}");
        }
    }
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn adopt_android_root(_legacy: &Path, _target: &Path) {}

#[cfg(target_os = "android")]
fn remove_entry(path: &Path) -> std::io::Result<()> {
    if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }
}
/// Called before Paths::prepare and before opening the application database.
pub fn bootstrap(locator:&Path,default:&Path,_legacy:&Path,env:Option<PathBuf>)->Result<PathBuf,KernelError>{
    // Development overrides must work even if the platform app-data locator is read-only.
    if let Some(root)=env {return Ok(root);}
    let mut c=db(locator)?;
    let active=get(&c,"active")?.map(PathBuf::from);
    let active = match active {
        Some(path) if path.file_name().is_some_and(|name| name == ".cgl") => {
            log::warn!("[storage] 忽略旧 exe 旁 .cgl 数据根 locator: {}", path.display());
            c.execute("DELETE FROM locator WHERE key='active'", [])?;
            None
        }
        other => other,
    };
    let initial = active.unwrap_or_else(||default.to_owned());
    if let Some(raw)=get(&c,"pending")?{
        let plan:Plan=serde_json::from_str(&raw)?;
        if plan.source != plan.target {
            let message="当前版本已禁用启动器数据目录迁移；待执行迁移已取消";
            c.execute("DELETE FROM locator WHERE key='pending'", [])?;
            set(&c,"lastError",message)?;
            log::warn!("[storage] {message}");
            reset_versions_selection(&c,&initial)?;
            return Ok(initial);
        }
        match execute(&plan){
            Ok(created)=>{
                let result=(||{let tx=c.transaction()?;set(&tx,"active",&plan.target.to_string_lossy())?;if let Some(game)=&plan.game_root{set(&tx,"gameRoot",&game.to_string_lossy())?;set(&tx,"resetVersionsSelection","1")?;}tx.execute("DELETE FROM locator WHERE key IN ('pending','lastError')",[])?;tx.commit()?;Ok::<(),KernelError>(())})();
                if let Err(e)=result{for p in created.iter().rev(){let _=std::fs::remove_dir_all(p);}return Err(e);}
                for p in &created {let _=std::fs::remove_file(p.join(".cgl-migration-owner"));}
                reset_versions_selection(&c,&plan.target)?;
                return Ok(plan.target);
            }
            Err(e)=>{set(&c,"lastError",&e.to_string())?;log::error!("[storage] migration failed; original data preserved: {e}");return Ok(initial);}
        }
    }reset_versions_selection(&c,&initial)?;Ok(initial)
}
fn reset_versions_selection(locator:&rusqlite::Connection,root:&Path)->Result<(),KernelError>{
    if get(locator,"resetVersionsSelection")?.is_none(){return Ok(());}
    let file=root.join("data/copper.db");if file.is_file(){let conn=rusqlite::Connection::open(file)?;conn.execute("DELETE FROM core_settings WHERE key='game.versions_selection'",[])?;}
    locator.execute("DELETE FROM locator WHERE key='resetVersionsSelection'",[])?;Ok(())
}
pub fn game_override(locator:&Path)->Result<Option<PathBuf>,KernelError>{Ok(get(&db(locator)?,"gameRoot")?.map(PathBuf::from))}
fn execute(plan:&Plan)->Result<Vec<PathBuf>,KernelError>{
    let token=serde_json::to_string(plan)?;
    // A marker is written in staging before activation. After a crash, only this exact
    // transaction's owned destinations may be rolled back; unrelated data is never removed.
    for target in std::iter::once(&plan.target).filter(|_|plan.source!=plan.target).chain(plan.game_root.iter()){
        reject_links(target)?;
        if std::fs::read_to_string(target.join(".cgl-migration-owner")).ok().as_deref()==Some(token.as_str()) {std::fs::remove_dir_all(target)?;}
    }
    let source_db=plan.source.join("data/copper.db");
    let _source_guard=if source_db.is_file(){let conn=rusqlite::Connection::open(source_db)?;conn.busy_timeout(std::time::Duration::from_secs(2))?;let busy:i64=conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)",[],|r|r.get(0))?;if busy!=0{return Err(error("数据库仍被其它启动器进程占用，迁移已停止"));}conn.execute_batch("BEGIN EXCLUSIVE")?;Some(conn)}else{None};
    let mut created=Vec::new();
    let stage_name=format!(".cgl-migration-{:x}",Sha256::digest(token.as_bytes()));
    let stage_for=|target:&Path|->Result<PathBuf,KernelError>{
        let stage=target.with_file_name(format!("{}-{:x}",stage_name,Sha256::digest(target.to_string_lossy().as_bytes())));
        reject_links(&stage)?;
        if stage.exists(){if std::fs::read_to_string(stage.join(".cgl-migration-owner")).ok().as_deref()!=Some(token.as_str()){return Err(error("迁移暂存目录包含未知数据，拒绝覆盖"));}std::fs::remove_dir_all(&stage)?;}
        std::fs::create_dir_all(&stage)?;write_marker(&stage,&token)?;Ok(stage)
    };
    let result=(||{
        separate(&plan.source,&plan.target)?;
        let move_launcher=plan.source!=plan.target;
        if move_launcher{empty_destination(&plan.target)?;}
        if let Some(game)=&plan.game_root{separate(&plan.old_versions,game)?;empty_destination(game)?;}
        // Stage each destination on its own volume, then rename only after complete verification.
        let mut stages:Vec<(PathBuf,PathBuf)>=Vec::new();
        if move_launcher{let stage=stage_for(&plan.target)?;created.push(stage.clone());copy_tree(&plan.source,&stage)?;stages.push((stage,plan.target.clone()));}
        if let Some(game)=&plan.game_root{
            let stage=stage_for(game)?;created.push(stage.clone());std::fs::create_dir_all(stage.join("versions"))?;
            if plan.old_versions.exists(){copy_tree(&plan.old_versions,&stage.join("versions"))?;}
            // Historical packages lived inside versions/.download. Preserve and relocate them.
            let copied_old=stage.join("versions/.download");
            if copied_old.exists(){std::fs::rename(copied_old,stage.join(".download"))?;}
            else if plan.old_packages.exists(){copy_tree(&plan.old_packages,&stage.join(".download"))?;}
            else{std::fs::create_dir_all(stage.join(".download"))?;}
            stages.push((stage,game.clone()));
        }
        // Game-only moves commit their override in the locator transaction after activation.
        if let Some(game)=plan.game_root.as_ref().filter(|_|move_launcher){
            let launcher_stage=&stages[0].0;
            let db_path=launcher_stage.join("data/copper.db");
            let mut conn=rusqlite::Connection::open(db_path)?;let tx=conn.transaction()?;
            for (key,val) in [("game.root",game.clone()),("game.directory",game.join("versions")),("game.versions_selection",PathBuf::new())]{tx.execute("INSERT INTO core_settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",rusqlite::params![key,serde_json::to_string(&val.to_string_lossy())?])?;}tx.commit()?;
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")?;
        }
        for (stage,target) in stages{write_marker(&stage,&token)?;std::fs::remove_dir(&target)?;std::fs::rename(&stage,&target)?;created.retain(|p|p!=&stage);created.push(target);}
        Ok(())
    })();
    if let Err(e)=result{for p in created.iter().rev(){let _=std::fs::remove_dir_all(p);}return Err(e);}Ok(created)
}
pub fn status(paths:&Paths,settings:&super::settings::SettingsService)->Result<serde_json::Value,KernelError>{
    let c=db(paths.locator_dir())?;
    Ok(serde_json::json!({"launcherRoot":paths.launcher_root(),"gameRoot":paths.game_root(settings),"versions":paths.versions_root(settings),"packages":paths.package_root(settings),"environmentOverride":std::env::var_os("COPPER_DATA_DIR").is_some(),"pending":get(&c,"pending")?.map(|v|serde_json::from_str::<serde_json::Value>(&v)).transpose()?,"lastError":get(&c,"lastError")?,"safSupported":false,"restartRequired":get(&c,"pending")?.is_some()}))
}
pub fn preview(paths:&Paths,settings:&super::settings::SettingsService,request:&StorageRequest)->Result<serde_json::Value,KernelError>{
    let p=plan(paths,settings,request)?;
    Ok(serde_json::json!({"source":p.source,"launcherRoot":p.target,"gameRoot":p.game_root,"restartRequired":true,"preservesSource":true,"requiresLauncherRelocationForGame":false}))
}
fn plan(paths:&Paths,settings:&super::settings::SettingsService,r:&StorageRequest)->Result<Plan,KernelError>{
    let target=r.launcher_root.as_deref().map(path).transpose()?.unwrap_or_else(||paths.launcher_root().clone());
    if target!=*paths.launcher_root(){return Err(error("当前版本不支持更改启动器数据目录，请使用默认位置"));}
    let game=r.game_root.as_deref().map(path).transpose()?;
    if std::env::var_os("COPPER_DATA_DIR").is_some(){return Err(error("COPPER_DATA_DIR 覆盖生效，请先退出并清除此覆盖后修改持久存储位置"));}
    if target==*paths.launcher_root() && game.is_none(){return Err(error("请选择新的存储位置"));}
    if target!=*paths.launcher_root(){separate(paths.launcher_root(),&target)?;empty_destination(&target)?;}
    if let Some(game)=&game{separate(paths.launcher_root(),game)?;separate(&target,game)?;separate(&paths.versions_root(settings),game)?;empty_destination(game)?;}
    Ok(Plan{source:paths.launcher_root().clone(),target,old_versions:paths.versions_root(settings),old_packages:paths.package_root(settings),game_root:game})
}
pub fn apply(paths:&Paths,settings:&super::settings::SettingsService,r:&StorageRequest)->Result<serde_json::Value,KernelError>{
    let p=plan(paths,settings,r)?;let mut c=db(paths.locator_dir())?;
    let tx=c.transaction()?;if get(&tx,"pending")?.is_some(){return Err(error("已有待执行迁移，请重启完成或取消后重试"));}set(&tx,"pending",&serde_json::to_string(&p)?)?;tx.commit()?;
    Ok(serde_json::json!({"restartRequired":true,"scheduled":true,"completed":false}))
}
pub fn cancel(paths:&Paths)->Result<(),KernelError>{let c=db(paths.locator_dir())?;c.execute("DELETE FROM locator WHERE key IN ('pending','lastError')",[])?;Ok(())}
#[cfg(test)]
mod tests{
 use super::*;
 fn root()->PathBuf{std::env::temp_dir().join(format!("storage-test-{}",uuid::Uuid::new_v4()))}
 #[test] fn bootstrap_uses_default_and_env_wins(){let r=root();let legacy=r.join("legacy");std::fs::create_dir_all(legacy.join("data")).unwrap();std::fs::write(legacy.join("data/copper.db"),b"legacy").unwrap();
 let default=r.join("default");let locator=r.join("locator");assert_eq!(bootstrap(&locator,&default,&legacy,None).unwrap(),default);assert!(!default.exists());assert_eq!(std::fs::read(legacy.join("data/copper.db")).unwrap(),b"legacy");assert_eq!(bootstrap(&locator,&default,&legacy,None).unwrap(),default);let env=r.join("env");assert_eq!(bootstrap(&r.join("locator2"),&default,&legacy,Some(env.clone())).unwrap(),env);std::fs::remove_dir_all(r).unwrap();}
 #[test] fn obsolete_cgl_active_is_deleted_but_other_active_is_kept(){let r=root();let default=r.join("default");let legacy=r.join("legacy");let locator=r.join("locator");let c=db(&locator).unwrap();set(&c,"active",r.join("old/.cgl").to_string_lossy().as_ref()).unwrap();drop(c);assert_eq!(bootstrap(&locator,&default,&legacy,None).unwrap(),default);assert_eq!(get(&db(&locator).unwrap(),"active").unwrap(),None);let other=r.join("custom-data");let c=db(&locator).unwrap();set(&c,"active",other.to_string_lossy().as_ref()).unwrap();drop(c);assert_eq!(bootstrap(&locator,&default,&legacy,None).unwrap(),other);assert_eq!(get(&db(&locator).unwrap(),"active").unwrap(),Some(other.to_string_lossy().into_owned()));std::fs::remove_dir_all(r).unwrap();}
 #[test] fn launcher_pending_is_cancelled_without_moving_data(){let r=root();let source=r.join("source");std::fs::create_dir_all(&source).unwrap();std::fs::write(source.join("keep"),b"original").unwrap();let target=r.join("target");let locator=r.join("locator");let p=Plan{source:source.clone(),target:target.clone(),old_versions:source.join("versions"),old_packages:source.join("packages"),game_root:None};let c=db(&locator).unwrap();set(&c,"pending",&serde_json::to_string(&p).unwrap()).unwrap();drop(c);assert_eq!(bootstrap(&locator,&source,&r.join("legacy"),None).unwrap(),source);assert_eq!(std::fs::read(source.join("keep")).unwrap(),b"original");assert!(!target.exists());let c=db(&locator).unwrap();assert!(get(&c,"pending").unwrap().is_none());assert!(get(&c,"lastError").unwrap().unwrap().contains("已禁用"));drop(c);std::fs::remove_dir_all(r).unwrap();}
 #[test] fn failed_launcher_migration_is_cancelled_without_touching_source_or_target(){let r=root();let source=r.join("source");std::fs::create_dir_all(&source).unwrap();std::fs::write(source.join("keep"),b"original").unwrap();let target=r.join("target");std::fs::create_dir_all(&target).unwrap();std::fs::write(target.join("occupied"),b"existing").unwrap();let locator=r.join("locator");let c=db(&locator).unwrap();let plan=Plan{source:source.clone(),target:target.clone(),old_versions:source.join("versions"),old_packages:source.join("packages"),game_root:None};set(&c,"pending",&serde_json::to_string(&plan).unwrap()).unwrap();drop(c);assert_eq!(bootstrap(&locator,&source,&r.join("legacy"),None).unwrap(),source);assert_eq!(std::fs::read(source.join("keep")).unwrap(),b"original");assert_eq!(std::fs::read(target.join("occupied")).unwrap(),b"existing");assert!(get(&db(&locator).unwrap(),"pending").unwrap().is_none());std::fs::remove_dir_all(r).unwrap();}
 #[test] fn game_only_restart_moves_versions_and_packages(){let r=root();let source=r.join("source");let old=source.join("data/versions");std::fs::create_dir_all(old.join(".download")).unwrap();std::fs::write(old.join(".download/package.msix"),b"package").unwrap();std::fs::create_dir_all(old.join("1.0")).unwrap();std::fs::write(old.join("1.0/version.json"),b"{}").unwrap();let game=r.join("game");let locator=r.join("locator");let c=db(&locator).unwrap();let p=Plan{source:source.clone(),target:source.clone(),old_versions:old.clone(),old_packages:old.join(".download"),game_root:Some(game.clone())};set(&c,"pending",&serde_json::to_string(&p).unwrap()).unwrap();drop(c);assert_eq!(bootstrap(&locator,&source,&r.join("legacy"),None).unwrap(),source);assert_eq!(game_override(&locator).unwrap(),Some(game.clone()));assert!(game.join("versions/1.0/version.json").exists());assert!(game.join(".download/package.msix").exists());assert!(old.join(".download/package.msix").exists());std::fs::remove_dir_all(r).unwrap();}

 #[test] fn launcher_root_changes_are_rejected_but_game_root_is_allowed(){let r=root();let paths=Paths::with_root(r.join("launcher"));let db=std::sync::Arc::new(super::super::database::DatabaseService::open(paths.db_file()).unwrap());db.migrate_scope("core",super::super::database::CORE_MIGRATIONS).unwrap();let settings=super::super::settings::SettingsService::new(db,std::sync::Arc::new(crate::registry::events::EventBus::new()),std::collections::HashMap::new()).unwrap();let requested=r.join("other-launcher");let err=plan(&paths,&settings,&StorageRequest{launcher_root:Some(requested.to_string_lossy().into_owned()),game_root:None}).unwrap_err();assert!(matches!(err,KernelError::Config(ref message) if message=="当前版本不支持更改启动器数据目录，请使用默认位置"));let game=r.join("game");let p=plan(&paths,&settings,&StorageRequest{launcher_root:None,game_root:Some(game.to_string_lossy().into_owned())}).unwrap();assert_eq!(p.target,paths.launcher_root().clone());assert_eq!(p.game_root,Some(game));drop(settings);std::fs::remove_dir_all(r).unwrap();}
 #[test] fn saf_and_relative_paths_are_rejected(){assert!(path("content://documents/tree/1").is_err());assert!(path("relative/folder").is_err());}
}

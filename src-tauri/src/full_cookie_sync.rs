//! 全量 Cookie 云备份（账号级，手动上传/手动拉取）。
//!
//! 把某个浏览器 profile 的 **整个 Cookies SQLite 库**（全部站点的全部 Cookie，
//! 含解密后的值）备份到云端，换电脑时手动拉取注入本地，实现登录态跨机迁移。
//!
//! 2026-12-01 用户重新拍板：**不再自动上下行**，改为编辑账号弹窗
//! 「数据迁移与备份」模块里的两个手动按钮：
//!   - 全量 Cookie 上传服务器（导出本账号本地全量 Cookie → 云端保存）
//!   - 从服务器拉取导入本地（云端取回 → Merge 注入本账号本地 Cookies 库）
//!
//! 与现有 Cookie 体系**完全隔离**，绝不触碰：
//! - `tiktok_accounts.cookie` 平台登录 Cookie 槽（`sync_cookies_to_cloud` /
//!   `get_account_cookies`，带三闸门）
//! - 共享 Cookie 池（`browser_shared_cookies`）
//! - `inject_cloud_cookies_after_launch`（平台登录态启动注入）
//!
//! 云端形态：`Vec<UnifiedCookie>` JSON（与 `format_json_cookies` 同构），
//! 按 (user_id, account_id) 分账号存储，走 `bwbrowser_full_cookies` 表。

use crate::cookie_manager::{CookieManager, UnifiedCookie};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::Path;

/// profile 的 Cookies SQLite 路径（读侧：不存在返回 None）。
fn cookies_db_path(
  profile: &crate::profile::BrowserProfile,
  profiles_dir: &std::path::Path,
) -> Option<std::path::PathBuf> {
  if profile.browser != "wayfern" && profile.browser != "chromium" {
    return None;
  }
  let profile_data = CookieManager::kernel_data_path(profile, profiles_dir);
  let path = CookieManager::wayfern_cookie_path(&profile_data);
  if path.is_file() {
    Some(path)
  } else {
    None
  }
}

/// profile 的 Cookies SQLite 路径（写侧：不存在则创建空浏览器兼容库）。
fn ensure_cookies_db_path(
  profile: &crate::profile::BrowserProfile,
  profiles_dir: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
  if profile.browser != "wayfern" && profile.browser != "chromium" {
    return Err(format!(
      "Unsupported browser type for cookie sync: {}",
      profile.browser
    ));
  }
  let profile_data = CookieManager::kernel_data_path(profile, profiles_dir);
  let path = CookieManager::wayfern_cookie_path(&profile_data);
  if !path.exists() {
    // ensure_cookie_db_path 内部会建目录 + 空库（schema 同 Chromium v23）
    CookieManager::ensure_cookie_db_path(profile, profiles_dir)?;
  }
  Ok(path)
}

/// 打开 Cookies 库做统计/读取（immutable=1 免锁快照读）。
fn open_readonly(db_path: &Path) -> Result<Connection, String> {
  let uri = format!("file:{}?mode=ro&immutable=1", db_path.to_string_lossy());
  Connection::open_with_flags(
    &uri,
    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
  )
  .map_err(|e| format!("打开 Cookies 库失败: {e}"))
}

/// 本地 Cookies 库总行数（库不存在或无 cookies 表算 0）。
fn count_rows(db_path: &Path) -> usize {
  let Ok(conn) = open_readonly(db_path) else {
    return 0;
  };
  let Ok(mut stmt) = conn.prepare("SELECT COUNT(*) FROM cookies") else {
    return 0;
  };
  stmt
    .query_row([], |r| r.get::<_, i64>(0))
    .unwrap_or(0)
    .max(0) as usize
}

/// 本地 Cookie 总条数。0 条 = 新环境/未登录，拉取后用于结果提示。
pub fn count_local_cookies(
  profile: &crate::profile::BrowserProfile,
  profiles_dir: &std::path::Path,
) -> usize {
  let Some(db_path) = cookies_db_path(profile, profiles_dir) else {
    return 0;
  };
  count_rows(&db_path)
}

/// 导出本地全量 Cookie 为云端 JSON（值已解密为明文）。
/// 返回 `None` = 本地无可上传内容（库不存在 / 0 条），上行时应跳过防止
/// 把云端完好的备份误清空。
pub fn export_full_cookies(
  profile: &crate::profile::BrowserProfile,
  profiles_dir: &std::path::Path,
) -> Result<Option<String>, String> {
  let Some(db_path) = cookies_db_path(profile, profiles_dir) else {
    log::info!("full_cookie_sync: Cookies 库不存在，导出跳过");
    return Ok(None);
  };
  // 复用 cookie_manager 的读取（immutable=1 快照 + 解密 + 失败行跳过）
  let key = CookieManager::get_chrome_encryption_key(profile, profiles_dir);
  let cookies = CookieManager::read_chrome_cookies(&db_path, key.as_ref())?;
  if cookies.is_empty() {
    return Ok(None);
  }
  let json = serde_json::to_string(&cookies).map_err(|e| format!("序列化 Cookie 数据失败: {e}"))?;
  Ok(Some(json))
}

/// 把云端 JSON 注入本地 Cookies 库（Merge 模式：同 host+name+path 更新，
/// 其余插入，绝不删除本地已有行）。
/// Cookies 库尚未生成（浏览器没跑过第一次）时现场创建空库再注入，所以
/// 新机器第一次启动就能恢复登录态，不必等第二次启动。
pub fn import_full_cookies(
  profile: &crate::profile::BrowserProfile,
  profiles_dir: &std::path::Path,
  json: &str,
) -> Result<(usize, usize), String> {
  let cookies: Vec<UnifiedCookie> =
    serde_json::from_str(json).map_err(|e| format!("解析云端 Cookie 数据失败: {e}"))?;
  if cookies.is_empty() {
    return Ok((0, 0));
  }
  let db_path = ensure_cookies_db_path(profile, profiles_dir)?;
  let counts = CookieManager::write_chrome_cookies(
    &db_path,
    &cookies,
    crate::cookie_manager::CookieWriteMode::Merge,
  )?;
  Ok((counts.added + counts.overwritten, counts.added))
}

/// 按账号约定名在本机 profile 列表里找到对应环境（与 browser_data_import
/// 同一命名约定 account_profile_name）。
fn find_account_profile(
  account_id: i64,
  account_name: &str,
) -> Result<crate::profile::BrowserProfile, String> {
  let pm = crate::profile::manager::ProfileManager::instance();
  let profile_name = crate::bwbrowser_cloud::account_profile_name(account_name, account_id);
  let profiles = pm
    .list_profiles()
    .map_err(|e| format!("读取浏览器配置列表失败: {e}"))?;
  profiles
    .iter()
    .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
    .cloned()
    .ok_or_else(|| {
      format!(
        "未找到该账号对应的本机浏览器环境（约定名 {profile_name}）。请先用该账号启动一次浏览器生成环境后再操作"
      )
    })
}

/// 手动将本账号本地全量 Cookie 上传到云端（导出 → 覆盖保存）。0 条不上传。
#[tauri::command]
pub async fn bwbrowser_upload_full_cookies(
  account_id: i64,
  account_name: String,
) -> Result<Value, String> {
  crate::bwbrowser_cloud::log_bwbrowser(
    "full_cookie_upload",
    &format!("▶ 手动上传全量 Cookie：账号 {account_name}（{account_id}）"),
  );
  let profile = find_account_profile(account_id, &account_name)?;
  let pm = crate::profile::manager::ProfileManager::instance();
  // 浏览器运行中拒绝导出：运行中 Cookie 库被浏览器实时写入（WAL），
  // 快照可能不完整，最新登录态也可能尚未刷盘；与「注入」同款轻量检测
  if profile
    .process_id
    .is_some_and(crate::proxy_storage::is_process_running)
  {
    return Ok(json!({
      "uploaded": false,
      "message": "该账号的浏览器正在运行，请先关闭浏览器窗口后再上传（运行中导出的 Cookie 可能不完整，最新登录态可能未刷盘而丢失）。"
    }));
  }
  let json = export_full_cookies(&profile, &pm.get_profiles_dir())?;
  let Some(json) = json else {
    return Ok(json!({
      "uploaded": false,
      "message": "本地没有可上传的 Cookie（库不存在或 0 条）。请先用该账号登录一次浏览器后再上传。"
    }));
  };
  crate::bwbrowser_cloud::BWBROWSER_AUTH
    .update_bwbrowser_full_cookies(account_id, &json)
    .await?;
  crate::bwbrowser_cloud::log_bwbrowser(
    "full_cookie_upload",
    &format!(
      "✓ 账号 {account_name}（{account_id}）全量 Cookie 已上传（{} 字节）",
      json.len()
    ),
  );
  // 条数统计复用本地库行数（count_local_cookies 内部 immutable 快照读，
  // 与导出同一来源，避免对 JSON 二次反序列化）
  let n = count_local_cookies(&profile, &pm.get_profiles_dir());
  Ok(json!({
    "uploaded": true,
    "count": n,
    "bytes": json.len()
  }))
}

/// 手动从云端拉取该账号全量 Cookie 并 Merge 注入本地 Cookies 库。
#[tauri::command]
pub async fn bwbrowser_download_full_cookies(
  account_id: i64,
  account_name: String,
) -> Result<Value, String> {
  crate::bwbrowser_cloud::log_bwbrowser(
    "full_cookie_download",
    &format!("▶ 手动拉取全量 Cookie：账号 {account_name}（{account_id}）"),
  );
  let cloud = crate::bwbrowser_cloud::BWBROWSER_AUTH
    .get_bwbrowser_full_cookies(account_id)
    .await?;
  let Some(cloud) = cloud else {
    return Ok(json!({
      "downloaded": false,
      "message": "云端没有该账号的全量 Cookie 备份，请先在其他电脑/该账号登录后点「全量 Cookie 上传服务器」。"
    }));
  };
  let profile = find_account_profile(account_id, &account_name)?;
  // 浏览器运行中拒绝注入（写入的数据会在浏览器退出时被覆盖，且有锁库风险）
  if profile
    .process_id
    .is_some_and(crate::proxy_storage::is_process_running)
  {
    return Ok(json!({
      "downloaded": false,
      "message": "该账号的浏览器正在运行，请先关闭浏览器窗口后再拉取导入（运行中注入的数据会在浏览器退出时被覆盖）。"
    }));
  }
  let pm = crate::profile::manager::ProfileManager::instance();
  let (imported, added) = import_full_cookies(&profile, &pm.get_profiles_dir(), &cloud)?;
  crate::bwbrowser_cloud::log_bwbrowser(
    "full_cookie_download",
    &format!(
      "✓ 账号 {account_name}（{account_id}）全量 Cookie 已注入：导入 {} 条（更新 {} 条）",
      imported, added
    ),
  );
  Ok(json!({
    "downloaded": true,
    "imported": imported,
    "added": added
  }))
}

//! 全量 Cookie 云同步（账号级，换机恢复登录态）。
//!
//! 把某个浏览器 profile 的 **整个 Cookies SQLite 库**（全部站点的全部 Cookie，
//! 含解密后的值）备份到云端，换电脑启动时自动注入，实现登录态跨机迁移。
//!
//! 与现有 Cookie 体系**完全隔离**，绝不触碰：
//! - `tiktok_accounts.cookie` 平台登录 Cookie 槽（`sync_cookies_to_cloud` /
//!   `get_account_cookies`，带三闸门）
//! - 共享 Cookie 池（`browser_shared_cookies`）
//! - `inject_cloud_cookies_after_launch`（平台登录态启动注入）
//!
//! 开关复用编辑账号弹窗的「Cookie 来源」勾选（`cookie_source_accounts` 公司
//! KV）。该开关原有语义（视频下载 Cookie 提取来源，带优先级）不变，只是
//! 勾选了之后**额外**获得全量 Cookie 云备份能力。
//!
//! 数据通路（语义同密码同步）：
//! - 上行挂 `watch_account_browser_close`：浏览器退出后本地即最新登录态，
//!   导出全量 Cookie 上传云端（0 条不上传防误清空）。
//! - 下行挂 `launch_account`：本地 Cookies 库不存在或 0 条（新电脑/新
//!   profile）才拉云端注入（Merge 模式，绝不删除本地已有行）。
//!
//! 云端形态：`Vec<UnifiedCookie>` JSON（与 `format_json_cookies` 同构），
//! 按 (user_id, account_id) 分账号存储，走 `bwbrowser_full_cookies` 表。

use crate::cookie_manager::{CookieManager, UnifiedCookie};
use rusqlite::{Connection, OpenFlags};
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
  if path.is_file() { Some(path) } else { None }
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
  stmt.query_row([], |r| r.get::<_, i64>(0)).unwrap_or(0).max(0) as usize
}

/// 本地 Cookie 总条数。换机判断依据：0 条 = 新环境，允许云端下行。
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
  let json =
    serde_json::to_string(&cookies).map_err(|e| format!("序列化 Cookie 数据失败: {e}"))?;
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
  let counts = CookieManager::write_chrome_cookies(&db_path, &cookies, crate::cookie_manager::CookieWriteMode::Merge)?;
  Ok((counts.added + counts.overwritten, counts.added))
}

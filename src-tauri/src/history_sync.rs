//! 浏览历史云同步（账号级，自动上下行，2026-12-01 新增）。
//!
//! 与密码/书签同模式：编辑账号勾「用户数据」的账号，浏览器关闭时把本地
//! 浏览历史（`Default/History` 的 urls 表）上行云端，启动时把云端历史
//! 合并注入本地。云端按 (user_id, account_id) 分槽存 `bwbrowser_history` 表。
//!
//! 与密码/书签的本质差异：历史是**只增不删**的追加型数据（除非用户主动
//! 清空历史），所以合并策略极简：
//!   - 上行：导出本地 urls → 上传云端（比对 base 条目数做骤减保护）
//!   - 下行：云端 urls → 逐条 SELECT 判存在后注入本地（url 精确相等即同一
//!     条目，天然去重；绝不更新/删除本地已有行），每条新注入补一条 visit
//!   - 无删除传播、无逐条三路合并
//!
//! 注意：Chromium `urls` 表的 `url` 列**只有普通索引、没有 UNIQUE 约束**，
//! 所以注入去重必须用显式 SELECT 预查，`INSERT OR IGNORE` 不可靠。
//!
//! 与 `full_cookie_sync.rs` 一样，本模块**不触碰**平台登录 Cookie 槽、
//! 共享 Cookie 池、书签/密码任何数据。

use rusqlite::{Connection, OpenFlags};
use std::path::Path;

const MAX_EXPORT_ROWS: u32 = 30000;

/// 打开 History 库做只读快照（immutable=1 免锁；不存在返回 None）。
fn open_history_readonly(profile_data: &Path) -> Option<Connection> {
  let path = profile_data.join("Default").join("History");
  if !path.is_file() {
    return None;
  }
  let uri = format!("file:{}?mode=ro&immutable=1", path.to_string_lossy());
  Connection::open_with_flags(
    &uri,
    OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX,
  )
  .ok()
}

/// 导出本地浏览历史为云端 JSON（`[{url,title,last_visit_time,visit_count}]`，
/// 按最近访问倒序，最多 MAX_EXPORT_ROWS 条）。
/// 返回 `None` = History 库不存在或无 urls 表（客户端 0 条时不上行）。
pub fn export_history(profile_data: &Path) -> Result<Option<String>, String> {
  let Some(conn) = open_history_readonly(profile_data) else {
    log::info!("history_sync: History 库不存在，导出跳过");
    return Ok(None);
  };
  let mut stmt = conn
    .prepare(
      "SELECT url, title, last_visit_time, visit_count FROM urls
       WHERE hidden = 0 ORDER BY last_visit_time DESC LIMIT ?1",
    )
    .map_err(|e| format!("打开 urls 表失败: {e}"))?;
  let rows = stmt
    .query_map([MAX_EXPORT_ROWS], |row| {
      Ok(serde_json::json!({
        "url": row.get::<_, String>(0).unwrap_or_default(),
        "title": row.get::<_, Option<String>>(1).ok().flatten().unwrap_or_default(),
        "last_visit_time": row.get::<_, i64>(2).unwrap_or(0),
        "visit_count": row.get::<_, i64>(3).unwrap_or(1).max(1),
      }))
    })
    .map_err(|e| format!("读取 urls 行失败: {e}"))?
    .flatten()
    .filter(|v| !v["url"].as_str().map(|s| s.is_empty()).unwrap_or(true))
    .collect::<Vec<_>>();

  if rows.is_empty() {
    return Ok(None);
  }
  let json = serde_json::to_string(&rows).map_err(|e| format!("序列化历史数据失败: {e}"))?;
  Ok(Some(json))
}

/// 历史数组 JSON 的条目数（解析失败返回 None，供骤减保护比对）。
pub fn count_entries(json: &str) -> Option<usize> {
  serde_json::from_str::<serde_json::Value>(json)
    .ok()
    .and_then(|v| v.as_array().map(|a| a.len()))
}

/// 把云端历史注入本地 History 库（只增不删）。
/// urls.url 无 UNIQUE 约束，故逐条 SELECT 预查去重；本地已有 url 一律不动，
/// 仅当实际插入成功时才为此 url 补一条 visit 记录（否则历史页面看不到该
/// 条目）。浏览器必须已关闭（调用方保证），普通读写无锁冲突。
/// History 库尚未由浏览器生成时静默跳过（返回 (0,0)），绝不创建空库文件
/// 干扰 Chromium 首启建库。
/// 返回 (尝试注入数, 实际新增数)。
pub fn inject_history(profile_data: &Path, json: &str) -> Result<(usize, usize), String> {
  let values: Vec<serde_json::Value> =
    serde_json::from_str(json).map_err(|e| format!("解析云端历史数据失败: {e}"))?;
  if values.is_empty() {
    return Ok((0, 0));
  }
  let db_path = profile_data.join("Default").join("History");
  if !db_path.is_file() {
    // 浏览器从未启动过，History 库还没生成：等首启由内核自建，跳过注入
    return Ok((0, 0));
  }
  let mut conn = Connection::open(&db_path)
    .map_err(|e| format!("打开本地 History 库失败（浏览器可能仍在运行）: {e}"))?;
  // 库文件存在但 urls 表尚未初始化（内核建库进行中）也跳过
  let has_urls = conn
    .query_row(
      "SELECT 1 FROM sqlite_master WHERE type='table' AND name='urls'",
      [],
      |_| Ok(1),
    )
    .is_ok();
  if !has_urls {
    return Ok((0, 0));
  }
  let tx = conn
    .transaction()
    .map_err(|e| format!("开启 History 事务失败: {e}"))?;

  let mut inserted = 0usize;
  for v in &values {
    let url: String = v["url"].as_str().unwrap_or("").to_string();
    let title: String = v["title"].as_str().unwrap_or("").to_string();
    let last_visit_time: i64 = v["last_visit_time"].as_i64().unwrap_or(0);
    if url.is_empty() || last_visit_time <= 0 {
      continue;
    }
    // urls.url 无 UNIQUE 约束：显式预查判存在（浏览器已关闭，无并发写）
    let exists: bool = tx
      .query_row("SELECT 1 FROM urls WHERE url = ?1 LIMIT 1", [&url], |_| {
        Ok(1)
      })
      .is_ok();
    if exists {
      continue;
    }
    // visit_count 取云端计数（最少 1），typed_count 无信息按 0
    let visit_count = v["visit_count"].as_i64().unwrap_or(1).max(1);
    tx.execute(
      "INSERT INTO urls (url, title, visit_count, typed_count, last_visit_time, hidden)
       VALUES (?1, ?2, ?3, 0, ?4, 0)",
      rusqlite::params![url, title, visit_count, last_visit_time],
    )
    .map_err(|e| format!("写入 urls 失败（Schema 可能不兼容）: {e}"))?;
    inserted += 1;
    let url_id = tx.last_insert_rowid();
    // 补一条 visit，否则 chrome://history 不显示该条目。transition=0 语义
    // 是 LINK，足够让条目出现在最近访问列表。
    let _ = tx.execute(
      "INSERT INTO visits (url, visit_time, from_visit, transition, visit_duration)
       VALUES (?1, ?2, 0, 0, 0)",
      rusqlite::params![url_id, last_visit_time],
    );
  }
  tx.commit()
    .map_err(|e| format!("提交 History 事务失败: {e}"))?;
  Ok((values.len(), inserted))
}

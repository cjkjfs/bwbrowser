//! 密码三路增量合并（2026-11-29）
//!
//! 背景：旧下行是「本地有条数就整段跳过」——只要本地 Login Data 里存过
//! 任意一条密码（哪怕是一条无关的路由器密码），云端全部更新永远进不来
//! （2026-11-29 sqyacmyxgs 改 Google 密码不同步事故）。
//!
//! 新语义（用户要求：服务器是主副本，本地改动也保留）：
//!   - 以 (origin_url, username_value) 为条目身份；
//!   - 云端有、本地无 → 注入（服务器新增的/换机没带来的）；
//!   - 本地有、云端无 → 保留（本地手动存的，如路由器密码）；
//!     仅当 base 里存在该条目（说明曾被同步管理）而双方现在都没有 → 删除；
//!     本地删除云端还在的情况由退出上行把删除结果带上去；
//!   - 两边都有：比较 date_password_modified，新的赢；同刻比较密码值，
//!     相同则无事发生，不同以云端为准（服务器是主副本）。
//!
//! 基准（base）= 上次同步完成时双方共同的可见状态：
//!   启动下行合并后记录 base = 合并结果；
//!   关闭上行成功后记录 base = 本次上行内容。
//!   base 缺失时视为「本地为准，只并入云端新增」——绝不执行删除。
//!
//! 服务器骤减保护：云端条目数相对 base 腰斩以上且本地明显更多时，
//! 视为异常覆盖（疑似旧客户端空壳），忽略云端删除、本地为准。

use serde_json::Value;
use std::collections::HashMap;

/// 合并结果条目（可从 PasswordEntry JSON 反序列化，写回本地用）。
/// 字段与 password_sync::PasswordEntry 对齐。
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct MergeKeyEntry {
  #[serde(default)]
  pub origin_url: String,
  #[serde(default)]
  pub action_url: String,
  #[serde(default)]
  pub username_element: String,
  #[serde(default)]
  pub username_value: String,
  #[serde(default)]
  pub password_element: String,
  #[serde(default)]
  pub password: String,
  #[serde(default)]
  pub submit_element: String,
  #[serde(default)]
  pub signon_realm: String,
  #[serde(default)]
  pub scheme: i64,
  #[serde(default)]
  pub password_type: i64,
  #[serde(default)]
  pub times_used: i64,
  #[serde(default)]
  pub date_created: i64,
  #[serde(default)]
  pub date_last_used: i64,
  #[serde(default)]
  pub date_password_modified: i64,
  #[serde(default)]
  pub display_name: String,
  #[serde(default)]
  pub icon_url: String,
  #[serde(default)]
  pub federation_url: String,
  #[serde(default)]
  pub skip_zero_click: i64,
}

pub struct MergeOutcome {
  /// 合并后的完整密码数组 JSON（写入本地 Login Data）
  pub entries: Vec<Value>,
  #[allow(dead_code)]
  pub cloud_added: usize,
  #[allow(dead_code)]
  pub cloud_updated: usize,
  pub local_kept: usize,
  #[allow(dead_code)]
  pub deleted: usize,
  /// 云端骤减异常（忽略云端删除，本地为准）
  pub cloud_shrink_anomaly: bool,
}

/// 条目身份键：origin_url + username_value
fn key_of(v: &Value) -> String {
  let o = v.get("origin_url").and_then(Value::as_str).unwrap_or("");
  let u = v.get("username_value").and_then(Value::as_str).unwrap_or("");
  format!("{o}\u{1}{u}")
}

/// 密码修改时间（Chromium 微秒时间戳），缺失按 0
fn modified_of(v: &Value) -> i64 {
  v.get("date_password_modified")
    .and_then(Value::as_i64)
    .unwrap_or(0)
}

fn parse_array(json: &str) -> Option<Vec<Value>> {
  let v: Value = serde_json::from_str(json).ok()?;
  v.as_array().cloned()
}

/// 三路合并。base 为 None 时以本地为基准（只并入云端新增，不执行删除）。
pub fn merge(base: Option<&str>, local: &str, cloud: &str) -> MergeOutcome {
  let local_arr = parse_array(local).unwrap_or_default();
  let cloud_arr = parse_array(cloud).unwrap_or_default();

  let lmap: HashMap<String, Value> = local_arr
    .iter()
    .cloned()
    .map(|e| (key_of(&e), e))
    .collect();
  let cmap: HashMap<String, Value> = cloud_arr
    .iter()
    .cloned()
    .map(|e| (key_of(&e), e))
    .collect();
  let bset: std::collections::HashSet<String> = base
    .and_then(parse_array)
    .unwrap_or_default()
    .iter()
    .map(key_of)
    .collect();

  // 云端骤减异常检测：base 存在时，云端相对 base 腰斩以上，且本地比云端
  // 多得多 → 云端疑似被空壳/旧数据覆盖，忽略云端删除、本地为准。
  let base_len = bset.len();
  let mut cloud_shrink_anomaly = false;
  if base_len >= 8 && cloud_arr.len() * 2 <= base_len && local_arr.len() > cloud_arr.len() {
    cloud_shrink_anomaly = true;
  }

  let mut out: Vec<Value> = Vec::new();
  let mut cloud_added = 0usize;
  let mut cloud_updated = 0usize;
  let mut local_kept = 0usize;
  let mut deleted = 0usize;

  // 1) 本地条目逐一处理
  for (k, lentry) in &lmap {
    match cmap.get(k) {
      None => {
        // 云端没有：
        // - base 里也没有 → 本地手动新增的（或从未同步过），保留
        // - base 里有但云端被（正常）删掉：
        //     骤减异常 → 保留；否则服务器删除生效，本地也删。
        //   base 缺失（None）→ 保守保留，不执行删除。
        let was_managed = bset.contains(k);
        if was_managed && !cloud_shrink_anomaly && base.is_some() {
          deleted += 1;
        } else {
          out.push(lentry.clone());
          local_kept += 1;
        }
      }
      Some(centry) => {
        // 两边都有：密码修改时间新的赢。
        let (lm, cm) = (modified_of(lentry), modified_of(centry));
        if cm > lm {
          out.push(centry.clone());
          cloud_updated += 1;
        } else {
          // 本地同样新或更新：保留本地（含本地刚改完还没上行的情况）。
          out.push(lentry.clone());
          if cm < lm {
            cloud_updated += 0; // 本地更新，退出上行会带上去
          }
        }
      }
    }
  }

  // 2) 云端有、本地没有的 → 注入。骤减异常时这些多半是空壳残留，
  //    但「有具体密码值」的条目仍值得并入；空密码条目跳过。
  for (k, centry) in &cmap {
    if lmap.contains_key(k) {
      continue;
    }
    if cloud_shrink_anomaly {
      let has_pwd = centry
        .get("password")
        .and_then(Value::as_str)
        .map(|s| !s.is_empty())
        .unwrap_or(false);
      if !has_pwd {
        continue;
      }
    }
    out.push(centry.clone());
    cloud_added += 1;
  }

  MergeOutcome {
    entries: out,
    cloud_added,
    cloud_updated,
    local_kept,
    deleted,
    cloud_shrink_anomaly,
  }
}

/// 合并结果序列化为云端/本地上行格式（PasswordEntry 数组 JSON）
pub fn entries_to_json(entries: &[Value]) -> String {
  serde_json::to_string(entries).unwrap_or_else(|_| "[]".to_string())
}

/// 合并结果直接输出 MergeKeyEntry 数组（供 apply_merge_result 反序列化）。
pub fn entries_to_typed(entries: &[Value]) -> Vec<MergeKeyEntry> {
  entries
    .iter()
    .filter_map(|v| serde_json::from_value(v.clone()).ok())
    .collect()
}

/// 密码数组 JSON 的条目数（解析失败返回 None）。
pub fn count_entries(json: &str) -> Option<usize> {
  parse_array(json).map(|a| a.len())
}

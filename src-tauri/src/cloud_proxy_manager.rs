#![allow(dead_code, clippy::too_many_arguments)]

use crate::browser::ProxySettings;
use crate::bwbrowser_cloud::{bwbrowser_to_proxy_settings, BwbrowserProxy, BWBROWSER_AUTH};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const CACHE_TTL: Duration = Duration::from_secs(30);

/// Prefix for proxy_id that directly encodes a proxy_node string.
/// Used when profile.proxy_id stores the raw proxy_node from cloud
/// instead of a local UUID or cloud numeric ID.
pub const NODE_PREFIX: &str = "node:";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CloudProxyResult {
  pub proxy_id: String,
  pub source: String,
  pub settings: Option<ProxySettings>,
}

#[derive(Debug)]
struct CacheEntry {
  proxies: Vec<BwbrowserProxy>,
  fetched_at: Instant,
}

static PROXY_CACHE: Mutex<Option<CacheEntry>> = Mutex::new(None);

fn get_cached_proxies() -> Option<Vec<BwbrowserProxy>> {
  if let Ok(Some(entry)) = PROXY_CACHE.lock().as_deref() {
    if entry.fetched_at.elapsed() < CACHE_TTL {
      return Some(entry.proxies.clone());
    }
  }
  None
}

fn set_cache(proxies: Vec<BwbrowserProxy>) {
  if let Ok(mut slot) = PROXY_CACHE.lock() {
    *slot = Some(CacheEntry {
      proxies,
      fetched_at: Instant::now(),
    });
  }
}

pub fn invalidate_cache() {
  if let Ok(mut slot) = PROXY_CACHE.lock() {
    *slot = None;
  }
}

/// Fetch all proxies from cloud MySQL.
/// Uses 30s in-memory cache to avoid hammering the API.
/// Falls back to stale cache if cloud is unreachable.
pub async fn fetch_cloud_proxies() -> Result<Vec<BwbrowserProxy>, String> {
  if let Some(cached) = get_cached_proxies() {
    log::debug!(
      "cloud_proxy_manager: using cached proxies ({} entries)",
      cached.len()
    );
    return Ok(cached);
  }

  match BWBROWSER_AUTH.list_cloud_proxies(None).await {
    Ok(proxies) => {
      log::info!(
        "cloud_proxy_manager: fetched {} proxies from cloud",
        proxies.len()
      );
      set_cache(proxies.clone());
      Ok(proxies)
    }
    Err(e) => {
      log::warn!(
        "cloud_proxy_manager: cloud fetch failed ({}), trying stale cache",
        e
      );
      if let Ok(Some(entry)) = PROXY_CACHE.lock().as_deref() {
        log::info!(
          "cloud_proxy_manager: returning stale cache ({} entries)",
          entry.proxies.len()
        );
        return Ok(entry.proxies.clone());
      }
      Err(e)
    }
  }
}

/// Find a cloud proxy by its ID.
pub async fn find_cloud_proxy_by_id(proxy_id: i64) -> Option<BwbrowserProxy> {
  let proxies = fetch_cloud_proxies().await.ok()?;
  proxies.into_iter().find(|p| p.proxy_id == proxy_id)
}

/// Find a cloud proxy by host:port.
pub async fn find_cloud_proxy_by_hostport(host: &str, port: u16) -> Option<BwbrowserProxy> {
  let proxies = fetch_cloud_proxies().await.ok()?;
  proxies
    .into_iter()
    .find(|p| p.host == host && p.port as u16 == port)
}

/// Find a cloud proxy by its vless_uri (for VLESS/Trojan/SS matching).
pub async fn find_cloud_proxy_by_uri(uri: &str) -> Option<BwbrowserProxy> {
  let proxies = fetch_cloud_proxies().await.ok()?;
  let trimmed = uri.trim();
  for p in &proxies {
    let settings = bwbrowser_to_proxy_settings(p);
    if let Some(ref u) = settings.vless_uri {
      if u.trim() == trimmed {
        return Some(p.clone());
      }
    }
  }
  None
}

/// Parse a proxy_node string (the format stored in cloud MySQL `tiktok_accounts.proxy_node`)
/// into ProxySettings directly, without any local file lookup.
///
/// Formats:
/// - VLESS/Trojan: full URI (`vless://...` / `trojan://...`)
/// - HTTP/SOCKS5: `type:host:port:user:pass` or legacy `host:port:user:pass`
pub fn parse_proxy_node(node: &str) -> Option<ProxySettings> {
  let node = node.trim();
  if node.is_empty() {
    return None;
  }

  if node.starts_with("vless://") || node.starts_with("trojan://") {
    let proxy_type = if node.starts_with("vless://") {
      "vless"
    } else {
      "trojan"
    };
    return Some(ProxySettings {
      proxy_type: proxy_type.to_string(),
      host: String::new(),
      port: 0,
      username: None,
      password: None,
      vless_uri: Some(node.to_string()),
    });
  }

  let parts: Vec<&str> = node.split(':').collect();
  if parts.len() < 2 {
    return None;
  }

  const KNOWN_TYPES: &[&str] = &["http", "socks5"];
  let (proxy_type, host_idx) = {
    let first = parts[0].to_lowercase();
    if KNOWN_TYPES.contains(&first.as_str()) {
      (first, 1usize)
    } else {
      ("http".to_string(), 0usize)
    }
  };

  let remaining = &parts[host_idx..];
  if remaining.len() < 2 {
    return None;
  }

  let host = remaining[0].to_string();
  let port: u16 = remaining[1].parse().ok()?;
  let username = if remaining.len() >= 3 {
    Some(remaining[2].to_string())
  } else {
    None
  };
  let password = if remaining.len() >= 4 {
    Some(remaining[3..].join(":"))
  } else {
    None
  };

  Some(ProxySettings {
    proxy_type,
    host,
    port,
    username,
    password,
    vless_uri: None,
  })
}

/// Cloud-only proxy resolution.
/// Accepts multiple proxy_id formats:
/// - `node:<proxy_node>` — parse the embedded proxy_node string directly
/// - `cloud_<id>` or bare integer — look up in cloud MySQL by proxy ID
/// - local UUID (legacy) — match via local stored proxy's host:port/URI to cloud
pub async fn get_proxy_cloud_only(proxy_id: &str) -> Option<ProxySettings> {
  // Format 1: node:<proxy_node> — direct parse, no cloud or local lookup needed
  if let Some(node) = proxy_id.strip_prefix(NODE_PREFIX) {
    log::info!(
      "cloud_proxy_manager: resolving node: prefix, node_len={}",
      node.len()
    );
    if let Some(settings) = parse_proxy_node(node) {
      log::info!(
        "cloud_proxy_manager: parsed proxy from node: prefix, type={}, host={}, port={}",
        settings.proxy_type,
        settings.host,
        settings.port
      );
      return Some(settings);
    }
    log::warn!("cloud_proxy_manager: failed to parse proxy_node from node: prefix");
  }

  // Format 2: cloud numeric ID.
  // Accepts "cloud_<id>", "bwbrowser_<id>" (the id the cloud proxy list
  // frontend uses) or a bare integer.
  let cloud_id = if let Some(rest) = proxy_id
    .strip_prefix("cloud_")
    .or_else(|| proxy_id.strip_prefix("bwbrowser_"))
  {
    rest.parse::<i64>().ok()
  } else {
    proxy_id.parse::<i64>().ok()
  };

  if let Some(cid) = cloud_id {
    if let Some(cloud_proxy) = find_cloud_proxy_by_id(cid).await {
      return Some(bwbrowser_to_proxy_settings(&cloud_proxy));
    }
  }

  // Format 3: legacy local UUID — match via local stored proxy to cloud
  let local = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  if let Some(local_proxy) = local.iter().find(|p| p.id == proxy_id) {
    let proxy_type = &local_proxy.proxy_settings.proxy_type;
    let cloud_proxy = if ["vless", "trojan", "ss"].contains(&proxy_type.as_str()) {
      let mut found = None;
      if let Some(ref uri) = local_proxy.proxy_settings.vless_uri {
        found = find_cloud_proxy_by_uri(uri).await;
      }
      if found.is_none() {
        found = find_cloud_proxy_by_hostport(
          &local_proxy.proxy_settings.host,
          local_proxy.proxy_settings.port,
        )
        .await;
      }
      found
    } else {
      find_cloud_proxy_by_hostport(
        &local_proxy.proxy_settings.host,
        local_proxy.proxy_settings.port,
      )
      .await
    };

    if let Some(cp) = cloud_proxy {
      return Some(bwbrowser_to_proxy_settings(&cp));
    }

    // Cloud unreachable but we have local data — use it as last resort
    log::warn!("cloud_proxy_manager: cloud unreachable for {proxy_id}, using local data");
    return Some(local_proxy.proxy_settings.clone());
  }

  None
}

/// Tauri command: list all proxies from cloud (MySQL source of truth).
#[tauri::command]
pub async fn cloud_list_proxies() -> Result<Vec<crate::bwbrowser_cloud::BwbrowserProxyItem>, String>
{
  crate::bwbrowser_cloud::bwbrowser_list_proxies(None).await
}

/// Tauri command: create or update a proxy in cloud MySQL. No local sync.
#[tauri::command]
pub async fn cloud_save_proxy(
  _app_handle: tauri::AppHandle,
  proxy_id: Option<i64>,
  name: String,
  proxy_type: String,
  host: String,
  port: u16,
  username: Option<String>,
  password: Option<String>,
  country: Option<String>,
  city: Option<String>,
  timezone: Option<String>,
  protocol_config: Option<String>,
  company_id: Option<i64>,
) -> Result<i64, String> {
  let new_id = crate::bwbrowser_cloud::bwbrowser_sync_proxy(
    proxy_id,
    name,
    proxy_type,
    host,
    port,
    username,
    password,
    country,
    city,
    timezone,
    protocol_config,
    company_id,
  )
  .await?;

  invalidate_cache();
  Ok(new_id)
}

/// Tauri command: delete proxy from cloud MySQL. No local sync.
#[tauri::command]
pub async fn cloud_delete_proxy(
  _app_handle: tauri::AppHandle,
  proxy_id: i64,
) -> Result<(), String> {
  crate::bwbrowser_cloud::bwbrowser_delete_proxy(proxy_id).await?;
  invalidate_cache();
  Ok(())
}

/// Tauri command: force refresh proxy cache from cloud.
#[tauri::command]
pub async fn cloud_refresh_proxies(
  _app_handle: tauri::AppHandle,
) -> Result<crate::bwbrowser_cloud::SyncResult, String> {
  invalidate_cache();
  fetch_cloud_proxies().await?;
  Ok(crate::bwbrowser_cloud::SyncResult {
    cloud_total: 0,
    created: 0,
    skipped: 0,
    removed: 0,
  })
}

/// Tauri command: resolve proxy settings for a profile, cloud-only.
#[tauri::command]
pub async fn cloud_resolve_proxy(proxy_id: String) -> Result<Option<ProxySettings>, String> {
  Ok(get_proxy_cloud_only(&proxy_id).await)
}

// ==================== 云端账号「节点IP」列实测落地 IP ====================
// 账号表 proxy_node 存的是节点入口（vless URI / 域名:端口），用户想知道
// 实际出口（落地）IP。逐节点复用 check_proxy_validity 实测：VLESS/Trojan
// 自动起临时 xray worker，HTTP/SOCKS5 走代理进程，出口 IP 由
// fetch_public_ip 经代理返回，不可伪造。

/// 与前端 proxyNodeKey 相同规则的归一化 key：同节点多账号共享一份探测结果
/// 就靠它。凭据参与匹配（同 host:port 不同凭据=不同节点）；无凭据归一
/// host:port；vless/trojan/ss 按 URI 全串。
fn cloud_proxy_node_key(node: &str) -> String {
  let s = node.trim();
  if s.is_empty() {
    return String::new();
  }
  let lower = s.to_lowercase();
  for scheme in ["vless://", "trojan://", "ss://"] {
    if lower.starts_with(scheme) {
      return s.to_string();
    }
  }
  let parts: Vec<&str> = s.split(':').collect();
  let known = ["http", "socks5", "https", "socks4", "httpstls"];
  let host_idx = if known.contains(&parts[0].to_lowercase().as_str()) {
    1
  } else {
    0
  };
  let host = parts.get(host_idx).copied().unwrap_or("");
  let port = parts.get(host_idx + 1).copied().unwrap_or("");
  let user = parts.get(host_idx + 2).copied().unwrap_or("");
  let pass = parts.get(host_idx + 3).copied().unwrap_or("");
  if !user.is_empty() && !pass.is_empty() {
    format!("{host}:{port}:{user}:{pass}")
  } else {
    format!("{host}:{port}")
  }
}

/// 单节点落地 IP 探测结果。ok=false 时 error 带可读原因，前端回落原展示。
#[derive(Debug, Clone, Serialize)]
pub struct CloudProxyExitProbe {
  /// 原始 proxy_node 串
  pub node: String,
  /// 归一化 key（与前端 proxyNodeKey 同规则）
  pub key: String,
  pub ok: bool,
  pub exit_ip: Option<String>,
  pub country: Option<String>,
  pub country_code: Option<String>,
  pub isp: Option<String>,
  pub error: Option<String>,
}

fn probe_failure(node: &str, key: &str, error: String) -> CloudProxyExitProbe {
  CloudProxyExitProbe {
    node: node.to_string(),
    key: key.to_string(),
    ok: false,
    exit_ip: None,
    country: None,
    country_code: None,
    isp: None,
    error: Some(error),
  }
}

async fn probe_one_cloud_proxy_exit(node: &str) -> CloudProxyExitProbe {
  let key = cloud_proxy_node_key(node);
  let Some(settings) = parse_proxy_node(node) else {
    return probe_failure(node, &key, "无法解析代理串".to_string());
  };
  // 合成检查 id：复用代理中心的检查缓存/历史文件布局（proxies_dir 下一个
  // 文件）。hash 防文件名出现 URI 特殊字符。
  use std::hash::{Hash, Hasher};
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  node.hash(&mut hasher);
  let proxy_id = format!("nodeprobe_{:016x}", hasher.finish());
  match crate::proxy_manager::PROXY_MANAGER
    .check_proxy_validity(&proxy_id, &settings)
    .await
  {
    Ok(result) if result.is_valid && !result.ip.is_empty() => CloudProxyExitProbe {
      node: node.to_string(),
      key,
      ok: true,
      exit_ip: Some(result.ip),
      country: result.country,
      country_code: result.country_code,
      isp: result.isp,
      error: None,
    },
    Ok(_) => probe_failure(node, &key, "检查通过但未返回出口 IP".to_string()),
    Err(e) => probe_failure(node, &key, e),
  }
}

/// Tauri command: 批量实测云端账号代理的落地 IP。
/// 输入去重保序；并发限 2（VLESS 探测要起 xray worker，不宜同时开多个）；
/// 单节点失败不影响其余节点。每次调用都真实探测（不走检查缓存），TTL 缓存
/// 由前端 localStorage 承担。
#[tauri::command]
pub async fn probe_cloud_proxy_exits(
  proxy_nodes: Vec<String>,
) -> Result<Vec<CloudProxyExitProbe>, String> {
  let mut nodes: Vec<String> = Vec::new();
  for n in proxy_nodes {
    let t = n.trim().to_string();
    if !t.is_empty() && !nodes.contains(&t) {
      nodes.push(t);
    }
  }
  if nodes.is_empty() {
    return Ok(Vec::new());
  }
  let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
  let mut handles = Vec::with_capacity(nodes.len());
  for node in nodes {
    let sem = sem.clone();
    handles.push(tauri::async_runtime::spawn(async move {
      let _permit = sem.acquire().await;
      probe_one_cloud_proxy_exit(&node).await
    }));
  }
  let mut out = Vec::with_capacity(handles.len());
  for h in handles {
    match h.await {
      Ok(probe) => out.push(probe),
      Err(e) => log::warn!("probe_cloud_proxy_exits: 任务 panic: {e}"),
    }
  }
  Ok(out)
}

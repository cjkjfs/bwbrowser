#![allow(dead_code, clippy::too_many_arguments)]

//! Bwbrowser Cloud Authentication
//! 对接 bwbrowser_sync.php 的账号密码登录系统
//!
//! API 文档见：https://baowenku.com/tk/bwbrowser_sync.php
//! 认证方式：username + password (POST action=login)

use chrono::Utc;
use lazy_static::lazy_static;
use reqwest::Client;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{Emitter, Runtime};

use crate::cloud_auth::{CloudAuthState, CloudUser, Entitlements};
use crate::cloud_domain::{
  BWBROWSER_API_URL, BWBROWSER_USERS_API_URL, LOGIN_URL, PLATFORM_CONFIG_API_URL,
  SIMPRINT_ACCOUNTS_URL, SMS_CODE_API_URL, WAYFERN_TOKEN_API_URL,
};
use crate::settings_manager::SettingsManager;

/// Deserialize either an integer or a string into Option<String>.
/// PHP APIs often return numeric fields as integers even when they are
/// conceptually strings (status codes, IDs, timestamps, etc.).
fn deserialize_int_or_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
  D: Deserializer<'de>,
{
  use serde::de::Error;

  let value = serde_json::Value::deserialize(deserializer)?;
  match value {
    serde_json::Value::String(s) => Ok(Some(s)),
    serde_json::Value::Number(n) => Ok(Some(n.to_string())),
    serde_json::Value::Null => Ok(None),
    serde_json::Value::Bool(b) => Ok(Some(b.to_string())),
    _ => Err(D::Error::custom("expected string, number, bool, or null")),
  }
}

/// Same as above but for Vec<String> elements that might be integers.
fn deserialize_int_or_string_vec<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
  D: Deserializer<'de>,
{
  use serde::de::Error;

  let value = serde_json::Value::deserialize(deserializer)?;
  match value {
    serde_json::Value::Array(arr) => {
      let mut result = Vec::new();
      for v in arr {
        match v {
          serde_json::Value::String(s) => result.push(s),
          serde_json::Value::Number(n) => result.push(n.to_string()),
          _ => return Err(D::Error::custom("array element must be string or number")),
        }
      }
      Ok(Some(result))
    }
    serde_json::Value::Null => Ok(None),
    _ => Err(D::Error::custom("expected array or null")),
  }
}

/// 反序列化 start_urls，兼容字符串数组 ["url1"] 和对象数组 [{"url":"url1","sort_order":0}]
fn deserialize_start_urls<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  let value: Option<serde_json::Value> = Option::deserialize(deserializer)?;
  match value {
    None | Some(serde_json::Value::Null) => Ok(None),
    Some(serde_json::Value::Array(arr)) => {
      let mut result = Vec::new();
      for item in arr {
        match item {
          serde_json::Value::String(s) => result.push(s),
          serde_json::Value::Object(obj) => {
            if let Some(url) = obj.get("url").and_then(|v| v.as_str()) {
              result.push(url.to_string());
            }
          }
          _ => {}
        }
      }
      Ok(Some(result))
    }
    _ => Ok(None),
  }
}

// ========== 配置 ==========

/// Simprint 云端账号 API（域名已统一为裸域，切片形态供既有重试循环使用）
const SIMPRINT_ACCOUNTS_URLS: &[&str] = &[SIMPRINT_ACCOUNTS_URL];

// ========== 响应类型 ==========

#[derive(Debug, Deserialize)]
struct BwbrowserLoginResponse {
  success: bool,
  message: Option<String>,
  user: Option<BwbrowserUser>,
  /// 服务端签发的认证 token（2026-11-14 性能优化）：后续请求用它替代密码，
  /// 服务端 token 快速通道免 bcrypt（省 ~60ms/请求）
  #[serde(default)]
  token: Option<String>,
  #[serde(default)]
  #[allow(dead_code)]
  snapshot_stats: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BwbrowserUser {
  user_id: i64,
  username: String,
  #[serde(default)]
  real_name: Option<String>,
  #[serde(default)]
  role: Option<String>,
  #[serde(
    default,
    rename = "avatar_url",
    alias = "dingtalk_avatar",
    alias = "avatar"
  )]
  avatar: Option<String>,
  #[serde(default)]
  company_id: Option<i64>,
  #[serde(default)]
  company_name: Option<String>,
  #[serde(default)]
  company_code: Option<String>,
  #[serde(default)]
  is_super_admin: Option<bool>,
  #[serde(default)]
  email: Option<String>,
  #[serde(default)]
  phone: Option<String>,
  #[serde(default, rename = "is_pro")]
  is_pro: Option<bool>,
  #[serde(default, rename = "plan_name")]
  plan_name: Option<String>,
  #[serde(default)]
  allow_remote_desktop: Option<i64>,
  #[serde(default)]
  allow_remote_management: Option<i64>,
  #[serde(default)]
  stats: Option<serde_json::Value>,
}

// ========== 本地存储的认证状态 ==========

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BwbrowserAuthState {
  /// Bwbrowser 用户名
  pub username: String,
  /// Bwbrowser 密码（bwbrowser_sync.php 每次请求都需要）
  pub password: String,
  /// Bwbrowser 用户信息
  pub bwbrowser_user: BwbrowserUser,
  /// 映射到 Bwbrowser 格式的用户信息
  pub cloud_user: CloudUser,
  /// 登录时间（ISO 8601）
  pub logged_in_at: String,
}

// ========== 管理器 ==========

pub struct BwbrowserAuthManager {
  client: Client,
  state: Mutex<Option<BwbrowserAuthState>>,
  /// 环境列表内存缓存（登录会话内有效）
  env_cache: Mutex<Option<(Vec<BwbrowserEnvironment>, std::time::Instant)>>,
  /// 代理列表内存缓存（登录会话内有效）
  proxy_cache: Mutex<Option<(Vec<BwbrowserProxy>, std::time::Instant)>>,
}

lazy_static! {
  pub static ref BWBROWSER_AUTH: BwbrowserAuthManager = BwbrowserAuthManager::new();
}

impl Default for BwbrowserAuthManager {
  fn default() -> Self {
    Self::new()
  }
}

impl BwbrowserAuthManager {
  pub(crate) fn http(&self) -> &Client {
    &self.client
  }

  pub fn new() -> Self {
    let state = Self::load_auth_state_from_disk();
    let client = Client::builder()
      .timeout(std::time::Duration::from_secs(15))
      // 连接超时 10s（2026-12-02 从 5s 放宽）：本机 Kwrt 软路由全局透明代理 +
      // fake-ip 模式下，到自家云端的「直连」实际也被隧道接管，实测 fake-ip
      // 路径就要 ~4.5s——贴着 5s 旧超时线，隧道出口抖动即爆 error sending
      // request（当天 3 次：revenue_scrape 两连败 + 登录失败）。治本在软路由
      // 侧把 baowenku.com/yacm.xin 设 DIRECT + fake-ip-filter，此为兜底。
      .connect_timeout(std::time::Duration::from_secs(10))
      .danger_accept_invalid_certs(true) // 跳过 SSL 证书验证（调试用）
      // 云端 API 强制直连（2026-11-28）：本机代理（sandbox-cli 等注入的
      // http_proxy/https_proxy）抖动时曾导致编辑账号/列表全挂 15 分钟
      // （error sending request）。自家云端是同公司 VPS，直连稳定且不经
      // 第三方代理，与代理无关的链路不该被本机代理工具的抖动连累。
      .no_proxy()
      .build()
      .unwrap_or_else(|_| Client::new());
    Self {
      client,
      state: Mutex::new(state),
      env_cache: Mutex::new(None),
      proxy_cache: Mutex::new(None),
    }
  }

  // --- 磁盘存储 ---

  fn get_settings_dir() -> PathBuf {
    SettingsManager::instance().get_settings_dir()
  }

  fn auth_state_file() -> PathBuf {
    Self::get_settings_dir().join("bwbrowser_auth.json")
  }

  fn load_auth_state_from_disk() -> Option<BwbrowserAuthState> {
    let path = Self::auth_state_file();
    if path.exists() {
      if let Ok(content) = fs::read_to_string(&path) {
        if let Ok(state) = serde_json::from_str::<BwbrowserAuthState>(&content) {
          return Some(state);
        }
      }
    }
    None
  }

  fn save_auth_state_to_disk(state: &BwbrowserAuthState) -> Result<(), String> {
    let path = Self::auth_state_file();
    if let Some(parent) = path.parent() {
      fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let content = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    fs::write(&path, content).map_err(|e| e.to_string())?;
    Ok(())
  }

  fn clear_auth_state_from_disk() {
    let path = Self::auth_state_file();
    if path.exists() {
      let _ = fs::remove_file(&path);
    }
  }

  // --- 公共 API ---

  /// 是否已登录
  pub fn is_logged_in(&self) -> bool {
    self.state.lock().unwrap().is_some()
  }

  /// 获取当前用户（Bwbrowser 格式）
  pub fn get_user(&self) -> Option<CloudAuthState> {
    self.state.lock().unwrap().as_ref().map(|s| CloudAuthState {
      user: s.cloud_user.clone(),
      logged_in_at: s.logged_in_at.clone(),
    })
  }

  /// 获取 Bwbrowser 凭证（用于后续 API 调用）
  pub fn get_credentials(&self) -> Option<(String, String)> {
    self
      .state
      .lock()
      .unwrap()
      .as_ref()
      .map(|s| (s.username.clone(), s.password.clone()))
  }

  /// 获取当前登录用户的 ID
  pub fn get_user_id(&self) -> Option<i64> {
    self
      .state
      .lock()
      .unwrap()
      .as_ref()
      .map(|s| s.bwbrowser_user.user_id)
  }

  /// 当前用户是否为管理角色（manager/supervisor/leader/super_admin）
  pub fn is_manager_role(&self) -> bool {
    self.state.lock().unwrap().as_ref().is_some_and(|s| {
      let u = &s.bwbrowser_user;
      u.is_super_admin.unwrap_or(false)
        || matches!(
          u.role.as_deref(),
          Some("manager")
            | Some("supervisor")
            | Some("leader")
            | Some("admin")
            | Some("super_admin")
        )
    })
  }

  /// 登录
  pub async fn login<R: Runtime>(
    &self,
    app: &tauri::AppHandle<R>,
    username: &str,
    password: &str,
  ) -> Result<CloudAuthState, String> {
    log_bwbrowser(
      "login",
      &format!(
        "→ 请求登录: user={}, pwd={}",
        username,
        mask_password(password)
      ),
    );
    log_bwbrowser("login", &format!("  API URL: {}", BWBROWSER_API_URL));

    // 调用登录接口（form 编码）
    let form_data = format!(
      "action=login&username={}&password={}&client_version=BwBrowser {}",
      urlencode(username),
      urlencode(password),
      env!("BUILD_VERSION")
        .trim_start_matches('v')
        .trim_start_matches("dev-"),
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("login", &format!("网络请求失败: {}", e));
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
      log_bwbrowser_error("login", &format!("读取响应失败: {}", e));
      format!("读取响应失败: {}", e)
    })?;

    log_bwbrowser(
      "login",
      &format!("← 响应状态: {}, 内容长度: {} bytes", status, body.len()),
    );
    log_bwbrowser("login", &format!("  响应内容: {}", body));

    if !status.is_success() {
      if body.trim().is_empty() {
        let msg = format!("登录失败 (HTTP {})：服务器返回空响应", status);
        log_bwbrowser_error("login", &msg);
        return Err(msg);
      }
      // 尝试从可能包含 PHP 警告的响应中提取 JSON
      if let Ok(err_resp) = parse_body::<BwbrowserLoginResponse>("login_error", &body) {
        let msg = err_resp
          .message
          .unwrap_or_else(|| format!("登录失败 (HTTP {})", status));
        log_bwbrowser_error("login", &msg);
        return Err(msg);
      }
      let preview = if body.len() > 200 {
        trunc(&body, 200).to_string()
      } else {
        body.to_string()
      };
      let msg = format!("登录失败 (HTTP {}): {}", status, preview);
      log_bwbrowser_error("login", &msg);
      return Err(msg);
    }

    let login_resp: BwbrowserLoginResponse = parse_body("login", &body)?;

    if !login_resp.success {
      let msg = login_resp.message.unwrap_or_else(|| "登录失败".to_string());
      log_bwbrowser_error("login", &msg);
      return Err(msg);
    }

    let bwbrowser_user = login_resp
      .user
      .ok_or_else(|| "服务器未返回用户信息".to_string())?;

    log_bwbrowser(
      "login",
      &format!(
        "✓ 登录成功: user={}, company={}",
        bwbrowser_user.username,
        bwbrowser_user.company_name.as_deref().unwrap_or("未知")
      ),
    );

    // 映射到 Bwbrowser CloudUser 格式
    let cloud_user = map_bwbrowser_to_cloud_user(&bwbrowser_user);

    // Token 替换（2026-11-14 性能优化）：服务端签发的 token 存为 credentials 的 password，
    // 后续所有请求免 bcrypt（省 ~60ms/请求）；token 未签发时回落原密码。
    let stored_password = login_resp
      .token
      .clone()
      .filter(|t| !t.is_empty())
      .unwrap_or_else(|| password.to_string());
    log_bwbrowser(
      "login",
      if login_resp.token.as_deref().is_some_and(|t| !t.is_empty()) {
        "✓ 已启用 token 认证（后续请求免密码校验）"
      } else {
        "· 服务端未签发 token，回落密码认证"
      },
    );

    let state = BwbrowserAuthState {
      username: username.to_string(),
      password: stored_password,
      bwbrowser_user,
      cloud_user: cloud_user.clone(),
      logged_in_at: Utc::now().to_rfc3339(),
    };

    // 保存状态
    if let Err(e) = Self::save_auth_state_to_disk(&state) {
      log::warn!("Failed to save bwbrowser auth state: {}", e);
    }
    *self.state.lock().unwrap() = Some(state);

    // 发送事件通知前端
    let _ = app.emit("cloud-auth-changed", ());

    // 被控端无 UI 开关：登录后按云端权限组（users.php allow_remote_desktop）自动启停
    let _ = crate::remote_agent::reconcile().await;
    // 被控端开着就注册开机自启（静默拉起），关了就取消
    crate::remote_agent::sync_autostart(app, crate::remote_agent::is_running());

    Ok(CloudAuthState {
      user: cloud_user,
      logged_in_at: Utc::now().to_rfc3339(),
    })
  }

  /// 获取 Wayfern token（从爆文库服务器）
  pub async fn get_wayfern_token(&self) -> Option<String> {
    #[cfg(feature = "e2e")]
    if crate::e2e_automation_enabled() {
      if let Some(token) = std::env::var_os("WAYFERN_TEST_TOKEN")
        .filter(|token| !token.is_empty())
        .and_then(|token| token.into_string().ok())
      {
        return Some(token);
      }
    }

    let state = self.state.lock().unwrap().clone();
    let (username, password) = match state {
      Some(s) => (s.username, s.password),
      None => return None,
    };

    let form_data = format!(
      "action=wayfern_start&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );

    let resp = match self
      .client
      .post(WAYFERN_TOKEN_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .timeout(std::time::Duration::from_secs(8))
      .send()
      .await
    {
      Ok(r) => r,
      Err(e) => {
        log_bwbrowser_error("wayfern_token", &format!("请求失败: {}", e));
        return None;
      }
    };

    if !resp.status().is_success() {
      log_bwbrowser_error("wayfern_token", &format!("HTTP 错误: {}", resp.status()));
      return None;
    }

    let body = match resp.text().await {
      Ok(b) => b,
      Err(e) => {
        log_bwbrowser_error("wayfern_token", &format!("读取响应失败: {}", e));
        return None;
      }
    };

    // 尝试解析 JSON: {"success": true, "token": "xxx"}
    #[derive(Deserialize)]
    struct WayfernResp {
      success: bool,
      token: Option<String>,
    }

    match serde_json::from_str::<WayfernResp>(&body) {
      Ok(r) if r.success => r.token,
      Ok(_) => {
        log_bwbrowser_error("wayfern_token", "服务器返回失败");
        None
      }
      Err(e) => {
        log_bwbrowser_error("wayfern_token", &format!("解析响应失败: {}", e));
        None
      }
    }
  }

  /// 登出
  pub async fn logout<R: Runtime>(&self, app: &tauri::AppHandle<R>) {
    *self.state.lock().unwrap() = None;
    self.invalidate_all_cache();
    Self::clear_auth_state_from_disk();
    let _ = app.emit("cloud-auth-changed", ());
    // 登出即停被控端，并取消开机自启
    let _ = crate::remote_agent::reconcile().await;
    crate::remote_agent::sync_autostart(app, crate::remote_agent::is_running());
  }

  /// 刷新用户信息
  pub fn refresh_profile_sync(&self) -> Result<CloudUser, String> {
    self
      .state
      .lock()
      .unwrap()
      .as_ref()
      .map(|s| s.cloud_user.clone())
      .ok_or_else(|| "未登录".to_string())
  }
}

// ========== 类型映射 ==========

/// 将 Bwbrowser 用户映射为 Bwbrowser CloudUser 格式
fn map_bwbrowser_to_cloud_user(bwbrowser: &BwbrowserUser) -> CloudUser {
  let is_paid = bwbrowser.role.as_deref() == Some("manager")
    || bwbrowser.role.as_deref() == Some("supervisor")
    || bwbrowser.is_super_admin.unwrap_or(false);

  let plan = if bwbrowser.is_super_admin.unwrap_or(false) {
    "enterprise".to_string()
  } else if bwbrowser.role.as_deref() == Some("manager") {
    "team".to_string()
  } else {
    "pro".to_string() // 默认给 pro 权限
  };

  let subscription_status = "active".to_string();

  // 构建 entitlements — 全部解锁
  let entitlements = Entitlements {
    active: true,
    browser_automation: true,
    cross_os_fingerprints: true,
    cloud_backup: true,
    team_collaboration: is_paid,
    cookie_bot: true,
    remote_interactive: true,
    remote_control: bwbrowser.is_super_admin.unwrap_or(false),
    agent_automation: true,
    profile_limit: 9999,
    requests_per_hour: 9999,
    remote_browser_hours: 9999,
  };

  CloudUser {
    id: bwbrowser.user_id.to_string(),
    email: bwbrowser.username.clone(),
    plan: plan.clone(),
    plan_period: Some("lifetime".to_string()),
    subscription_status,
    profile_limit: 9999,
    cloud_profiles_used: 0,
    proxy_bandwidth_limit_mb: 999999,
    proxy_bandwidth_used_mb: 0,
    proxy_bandwidth_extra_mb: 0,
    effective_plan: Some(plan),
    team_id: bwbrowser.company_id.map(|id| id.to_string()),
    team_name: bwbrowser.company_name.clone(),
    team_role: bwbrowser.role.clone(),
    device_ordinal: Some(1),
    device_count: Some(1),
    is_primary_device: Some(true),
    real_name: bwbrowser.real_name.clone(),
    avatar: bwbrowser.avatar.clone(),
    plan_name: bwbrowser.plan_name.clone(),
    stats: bwbrowser.stats.clone(),
    entitlements: Some(entitlements),
  }
}

// ========== 工具函数 ==========

pub(crate) fn urlencode(s: &str) -> String {
  s.bytes()
    .map(|b| match b {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
        (b as char).to_string()
      }
      b' ' => "+".to_string(),
      _ => format!("%{:02X}", b),
    })
    .collect()
}

/// 客户端本地调试日志开关：由云端「同步调试日志」开关经 get_permissions 同步。
/// 默认关（未登录/未拉到权限时不写本地日志，防敏感信息落盘）。
static LOCAL_DEBUG_LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_local_debug_log_enabled(enabled: bool) {
  LOCAL_DEBUG_LOG.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// 云端「外部链接浏览器」配置（get_permissions 时刷新）：(exe, user_data_dir)
/// 爆文库外链 open_external_link 用；两者为空 = 默认探测 / 浏览器默认 profile。
static EXT_BROWSER_CFG: std::sync::Mutex<(String, String)> =
  std::sync::Mutex::new((String::new(), String::new()));

pub fn set_ext_browser_cfg(exe: &str, dir: &str) {
  if let Ok(mut g) = EXT_BROWSER_CFG.lock() {
    *g = (exe.trim().to_string(), dir.trim().to_string());
  }
}

pub fn get_ext_browser_cfg() -> (String, String) {
  EXT_BROWSER_CFG
    .lock()
    .map(|g| g.clone())
    .unwrap_or_default()
}

/// 打印 Bwbrowser API 日志
/// 云端开关开启时额外写入本地 bwbrowser_debug.log（排障用）；关闭时仅终端输出。
pub fn log_bwbrowser(action: &str, msg: &str) {
  let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
  let line = format!("[{}][Bwbrowser][{}] {}", timestamp, action, msg);
  println!("{}", line);
  log::info!("{}", line);
  if LOCAL_DEBUG_LOG.load(std::sync::atomic::Ordering::Relaxed) {
    write_debug_file(&line);
  }
}

/// 解析 JSON 响应体，对空响应和非 JSON 内容给出友好错误。
/// 当服务器输出 PHP 警告/HTML 时，尝试从中提取 JSON。
/// 安全截断预览文本，避免按字节切 slice 命中多字节 UTF-8 边界导致 panic
fn trunc(s: &str, max: usize) -> String {
  if s.len() <= max {
    return s.to_string();
  }
  let mut end = max;
  while end > 0 && !s.is_char_boundary(end) {
    end -= 1;
  }
  format!("{}...", &s[..end])
}

/// 从账号 proxy_node 提取代理主机，用于列表补充时区。
/// 兼容 node: 前缀、vless:// trojan:// URI、以及 socks5:host:port 等 type:host 形式。
fn extract_proxy_host_from_node(node: &str) -> Option<String> {
  if node.is_empty() {
    return None;
  }
  let n = node
    .strip_prefix(crate::cloud_proxy_manager::NODE_PREFIX)
    .unwrap_or(node);
  if n.starts_with("trojan://") {
    return crate::xray::parse_trojan_uri(n)
      .ok()
      .map(|p| p.config.address.clone())
      .filter(|a| !a.is_empty());
  }
  if n.starts_with("vless://") {
    return crate::xray::parse_vless_uri(n)
      .ok()
      .map(|p| p.config.address.clone())
      .filter(|a| !a.is_empty());
  }
  crate::cloud_proxy_manager::parse_proxy_node(n)
    .map(|settings| settings.host)
    .filter(|h| !h.is_empty())
}

/// 服务端账号行可能同时携带 avatar / Avatar / avatar_url（历史遗留列并存），
/// 三个键会撞到同一个 Rust 字段触发 serde "duplicate field"。
/// 统一归一化：非空优先取 Avatar(大写列) > avatar > avatar_url，
/// 结果写回 avatar_url，其余头像键删除。
fn normalize_avatar_keys(v: &mut serde_json::Value) {
  match v {
    serde_json::Value::Object(map) => {
      const AVATAR_KEYS: [&str; 3] = ["Avatar", "avatar", "avatar_url"];
      if AVATAR_KEYS.iter().any(|k| map.contains_key(*k)) {
        let chosen = AVATAR_KEYS.iter().find_map(|k| {
          map.get(*k).and_then(|val| {
            let s = val.as_str().unwrap_or("");
            if s.is_empty() {
              None
            } else {
              Some(val.clone())
            }
          })
        });
        if let Some(val) = chosen {
          map.insert("avatar_url".to_string(), val);
        }
        map.remove("Avatar");
        map.remove("avatar");
      }
      for (_k, child) in map.iter_mut() {
        normalize_avatar_keys(child);
      }
    }
    serde_json::Value::Array(arr) => {
      for item in arr.iter_mut() {
        normalize_avatar_keys(item);
      }
    }
    _ => {}
  }
}

fn parse_body<T: serde::de::DeserializeOwned>(action: &str, body: &str) -> Result<T, String> {
  if body.trim().is_empty() {
    let msg = "服务器返回了空响应".to_string();
    log_bwbrowser_error(action, &msg);
    return Err(msg);
  }

  // 先解析为 serde_json::Value（重复键自动取最后一个），再转目标结构体，
  // 避免服务端偶尔返回重复字段（如 owner_id）触发 serde "duplicate field" 解析失败，
  // 导致 get_account_detail 等接口在启动关键路径上出错、被迫回落用旧参数。
  let from_value = |mut v: serde_json::Value| -> Result<T, String> {
    normalize_avatar_keys(&mut v);
    serde_json::from_value::<T>(v).map_err(|e| {
      let preview = if body.len() > 200 {
        trunc(body, 200).to_string()
      } else {
        body.to_string()
      };
      let err_msg = format!("解析响应失败: {} | body={}", e, preview);
      log_bwbrowser_error(action, &err_msg);
      format!("解析响应失败: {}", e)
    })
  };

  match serde_json::from_str::<serde_json::Value>(body) {
    Ok(v) => from_value(v),
    Err(_) => {
      // 服务器可能输出了 PHP 警告/HTML，尝试从中提取 JSON
      // 找到第一个 '{' 或 '[' 的位置
      let json_start = body.find('{').or_else(|| body.find('['));
      if let Some(start) = json_start {
        let json_candidate = &body[start..];
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(json_candidate) {
          if let Ok(val) = from_value(v) {
            log_bwbrowser(action, "直接解析失败，但从 HTML/PHP 警告中提取 JSON 成功");
            return Ok(val);
          }
        }
      }

      let preview = if body.len() > 200 {
        trunc(body, 200).to_string()
      } else {
        body.to_string()
      };
      let err_msg = format!(
        "解析响应失败: 响应不是有效 JSON（可能是 PHP 警告或空响应）| body={}",
        preview
      );
      log_bwbrowser_error(action, &err_msg);
      Err("解析响应失败: 服务器响应不是有效 JSON".to_string())
    }
  }
}

/// 打印日志（含错误）
pub fn log_bwbrowser_error(action: &str, err: &str) {
  let timestamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
  let line = format!("[{}][Bwbrowser][{}][ERROR] {}", timestamp, action, err);
  eprintln!("{}", line);
  log::error!("{}", line);
  if LOCAL_DEBUG_LOG.load(std::sync::atomic::Ordering::Relaxed) {
    write_debug_file(&line);
  }
}

/// 写本地调试日志文件（数据目录 bwbrowser_debug.log）。仅在云端开关开启时被调用。
fn write_debug_file(line: &str) {
  use std::io::Write;
  let path = crate::app_dirs::data_dir().join("bwbrowser_debug.log");
  if let Some(parent) = path.parent() {
    let _ = std::fs::create_dir_all(parent);
  }
  if let Ok(mut file) = std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&path)
  {
    let _ = writeln!(file, "{}", line);
  }
}

/// 统一解析云端 API 响应，附带 HTTP 状态码校验和友好错误提示
fn parse_api_response<T: serde::de::DeserializeOwned>(
  action: &str,
  status: reqwest::StatusCode,
  body: &str,
) -> Result<T, String> {
  if !status.is_success() {
    let preview = if body.is_empty() {
      "(空响应)".to_string()
    } else if body.len() > 200 {
      trunc(body, 200).to_string()
    } else {
      body.to_string()
    };
    let err = format!("HTTP {}: {}", status.as_u16(), preview);
    log_bwbrowser_error(action, &err);
    return Err(format!(
      "服务器返回错误 (HTTP {}): {}",
      status.as_u16(),
      preview
    ));
  }

  if body.trim().is_empty() {
    let err = format!("HTTP {}: 响应体为空", status.as_u16());
    log_bwbrowser_error(action, &err);
    return Err("服务器返回了空响应，请检查网络或稍后重试".to_string());
  }

  // 先经 Value 去重再转结构体，规避服务端返回重复字段导致的 "duplicate field" 解析失败
  match serde_json::from_str::<serde_json::Value>(body) {
    Ok(v) => serde_json::from_value::<T>(v).map_err(|e| {
      let preview = if body.len() > 200 {
        trunc(body, 200).to_string()
      } else {
        body.to_string()
      };
      let err_msg = format!("解析响应失败: {} | body={}", e, preview);
      log_bwbrowser_error(action, &err_msg);
      format!("解析响应失败: {}", e)
    }),
    Err(_) => {
      let preview = if body.len() > 200 {
        trunc(body, 200).to_string()
      } else {
        body.to_string()
      };
      let err_msg = format!("解析响应失败: 响应不是有效 JSON | body={}", preview);
      log_bwbrowser_error(action, &err_msg);
      Err("解析响应失败: 服务器响应不是有效 JSON".to_string())
    }
  }
}

/// 隐藏密码，用于日志显示
fn mask_password(pwd: &str) -> String {
  if pwd.is_empty() {
    return "(empty)".to_string();
  }
  if pwd.len() <= 2 {
    return "***".to_string();
  }
  format!(
    "{}***{}",
    pwd.chars().next().unwrap_or('#'),
    pwd.chars().last().unwrap_or('#')
  )
}

/// Masks an email for logging: keep the local part's first char and the full
/// domain, e.g. `x***@gmail.com`.
fn mask_email(email: &str) -> String {
  let at = email.find('@');
  let (local, domain) = match at {
    Some(i) => (&email[..i], &email[i..]),
    None => (email, ""),
  };
  let masked_local = if local.is_empty() {
    String::new()
  } else {
    let first = local.chars().next().unwrap();
    format!("{first}***")
  };
  format!("{masked_local}{domain}")
}

// ========== Tauri Commands ==========

#[tauri::command]
pub async fn bwbrowser_login<R: Runtime>(
  app: tauri::AppHandle<R>,
  username: String,
  password: String,
) -> Result<CloudAuthState, String> {
  let state = BWBROWSER_AUTH.login(&app, &username, &password).await?;
  // 登录成功后后台拉一次公司级绑定（管理员分配的插件与绑定跨机器预热）
  tokio::spawn(crate::extension_user_assign::pull_company_assignments());
  // 登录成功即同步一次云端「同步调试日志」开关到本地日志写入
  tokio::spawn(async move {
    if let Ok(perms) = BWBROWSER_AUTH.get_permissions().await {
      set_local_debug_log_enabled(perms.debug_log_enabled);
    }
  });
  Ok(state)
}

#[tauri::command]
pub fn bwbrowser_get_user() -> Option<CloudAuthState> {
  BWBROWSER_AUTH.get_user()
}

#[tauri::command]
pub async fn bwbrowser_logout<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
  BWBROWSER_AUTH.logout(&app).await;
  Ok(())
}

#[tauri::command]
pub fn bwbrowser_refresh_profile() -> Result<CloudUser, String> {
  BWBROWSER_AUTH.refresh_profile_sync()
}

// ========== 门禁远程开门（2026-11-20） ==========

/// door.php AJAX 返回的统一 JSON 形状（所有 action 都带 ok/msg）。
#[derive(Debug, Serialize, Deserialize)]
pub struct DoorApiResponse {
  pub ok: bool,
  #[serde(default)]
  pub msg: Option<String>,
  /// widget_info 独有：当前登录用户是否有开门资格（1/0）
  #[serde(default)]
  pub can_open: Option<i32>,
  /// widget_info 独有：无资格时的原因（凭证未配置/未加入权限组）
  #[serde(default)]
  pub deny_reason: Option<String>,
}

impl BwbrowserAuthManager {
  /// 向 door.php 发一个带 token 认证的 POST 请求并解析 JSON。
  /// 认证复用 bwbrowser_sync.php 的凭据（password 字段在登录后已是 40 位 hex token，
  /// door.php 端按 bwbrowser_auth_tokens 表校验，命中即等同该用户已登录）。
  async fn door_request(&self, action: &str) -> Result<DoorApiResponse, String> {
    let (username, token) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form = format!(
      "action={}&auth_username={}&auth_token={}",
      urlencode(action),
      urlencode(&username),
      urlencode(&token)
    );

    let resp = self
      .client
      .post(crate::cloud_domain::DOOR_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {e}"))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {e}"))?;

    if !status.is_success() {
      // 302 → 登录页说明 token 失效被踢回；非 2xx 一律报网络/鉴权错误
      let preview = if body.len() > 120 {
        trunc(&body, 120).to_string()
      } else {
        body.clone()
      };
      return Err(format!("门禁接口异常 (HTTP {status}) {preview}"));
    }

    parse_api_response::<DoorApiResponse>(action, status, &body)
  }

  /// 查询当前用户是否有开门资格（供侧边栏按钮显隐）。
  pub async fn door_info(&self) -> Result<DoorApiResponse, String> {
    self.door_request("widget_info").await
  }

  /// 远程开门：资格/时段/星期校验在服务端实时做，这里只透传结果。
  pub async fn door_open(&self) -> Result<DoorApiResponse, String> {
    self.door_request("open").await
  }
}

/// 查询开门资格（侧边栏按钮显隐依据）。未登录返回 can_open=0 而非错误，前端静默处理。
#[tauri::command]
pub async fn bwbrowser_door_info() -> Result<DoorApiResponse, String> {
  match BWBROWSER_AUTH.get_user() {
    None => Ok(DoorApiResponse {
      ok: true,
      msg: None,
      can_open: Some(0),
      deny_reason: Some("未登录".to_string()),
    }),
    Some(_) => BWBROWSER_AUTH.door_info().await,
  }
}

/// 远程开门（侧边栏按钮点击触发），返回服务端 ok/msg 供 toast 展示。
#[tauri::command]
pub async fn bwbrowser_door_open() -> Result<DoorApiResponse, String> {
  BWBROWSER_AUTH.door_open().await
}

/// 内置「视频嗅探下载」扩展的资源目录名（打包映射 extensions/video-sniffer）。
/// 账号级开关按这个名字识别内置嗅探扩展（见 video_sniffer_settings）。
pub(crate) const VIDEO_SNIFFER_EXT_NAME: &str = "视频嗅探下载";

/// 确保内置「视频嗅探下载」扩展可用：嗅探已脱离扩展库——这里只做两件事：
/// 1) 解析打包资源目录 `extensions/video-sniffer` 并注册为注入来源
///    （`ExtensionManager::linked_sniffer_path` 启动浏览器时直接用它）；
/// 2) 清理旧版本残留：扩展库里若还有嗅探扩展记录（旧版 add_unpacked_extension
///    装进去的），删掉记录 + 清掉它的绑定/分组引用——扩展管理里因此永远
///    看不到、也删不掉嗅探。
///
/// 任何失败都只记日志静默降级：嗅探不可用不影响浏览器启动。
fn ensure_video_sniffer_extension(app_handle: &tauri::AppHandle) {
  use tauri::Manager;

  let dir = match app_handle.path().resolve(
    "extensions/video-sniffer",
    tauri::path::BaseDirectory::Resource,
  ) {
    Ok(p) => p,
    Err(e) => {
      log_bwbrowser_error(
        "video_sniffer",
        &format!("内置嗅探扩展资源路径解析失败: {e}"),
      );
      return;
    }
  };
  if !dir.join("manifest.json").exists() {
    log_bwbrowser_error(
      "video_sniffer",
      &format!("内置嗅探扩展资源目录缺少 manifest: {}", dir.display()),
    );
    return;
  }
  crate::extension_manager::register_sniffer_resource_dir(dir);

  // 清理旧版本残留：扩展库里不应再有嗅探扩展记录
  let stale_id = {
    let mgr = crate::extension_manager::EXTENSION_MANAGER.lock().unwrap();
    mgr.list_extensions().ok().and_then(|list| {
      list
        .into_iter()
        .find(|e| e.name == VIDEO_SNIFFER_EXT_NAME)
        .map(|e| e.id)
    })
  };
  if let Some(id) = stale_id {
    // 删库目录（只含 metadata/icon，linked 本体在资源目录，不受影响）+ 清分组引用
    let removed = {
      let mgr = crate::extension_manager::EXTENSION_MANAGER.lock().unwrap();
      mgr.delete_extension_internal(&id)
    };
    // 清掉嗅探的所有绑定（vps_login / 账号限定等）——嗅探注入只认开关
    let cleared = crate::extension_user_assign::remove_assignments_for_extension(&id);
    log_bwbrowser(
      "video_sniffer",
      &format!(
        "已从扩展库移除内置嗅探扩展（{}；绑定清理 {}）——嗅探由开关直接注入，不再进扩展库",
        if removed.is_ok() {
          "记录已删"
        } else {
          "记录删除失败"
        },
        if cleared { "完成" } else { "无绑定" },
      ),
    );
  }
}

// ========== 爆文库入口（2026-11-20 重构） ==========

/// get_vps_bind 服务端响应：当前用户（按归属人）绑定的爆文库账号。
#[derive(Debug, Serialize, Deserialize)]
pub struct VpsBindInfoResponse {
  pub success: bool,
  #[serde(default)]
  pub bound: Option<bool>,
  #[serde(default)]
  pub account: Option<BwbrowserAccount>,
  #[serde(default)]
  pub message: Option<String>,
}

/// set_vps_bind 服务端响应。
#[derive(Debug, Serialize, Deserialize)]
pub struct VpsBindSetResponse {
  pub success: bool,
  #[serde(default)]
  pub vps_bind: Option<i32>,
  #[serde(default)]
  pub message: Option<String>,
}

/// views_increment 服务端响应（云账号列表「播放量」列，2026-12-03）。
/// views=null + reset=1 表示窗口内发生频道切换/数据重置，增量无意义。
#[derive(Debug, Serialize, Deserialize)]
pub struct ViewsIncrementItem {
  pub views: Option<i64>,
  #[serde(default)]
  pub reset: Option<i32>,
  #[serde(default)]
  pub from: Option<String>,
  #[serde(default)]
  pub to: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ViewsIncrementResponse {
  pub success: bool,
  #[serde(default)]
  pub hours: Option<u32>,
  #[serde(default)]
  pub increments: Option<std::collections::HashMap<String, ViewsIncrementItem>>,
  #[serde(default)]
  pub message: Option<String>,
}

impl BwbrowserAuthManager {
  /// 查询可见账号的过去 N 小时播放量增量（云账号列表「播放量」列，2026-12-03）。
  /// 服务端按与 list 相同的权限规则返回 {账号id: {views, from, to}}；
  /// 快照不足两个点的账号不在返回里，前端显示 "-"。
  pub async fn views_increment(&self, hours: u32) -> Result<ViewsIncrementResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let hours = if [24u32, 48, 72].contains(&hours) {
      hours
    } else {
      24
    };
    let form = format!(
      "action=views_increment&username={}&password={}&hours={}",
      urlencode(&username),
      urlencode(&password),
      hours
    );

    let resp = self
      .client
      .post(SIMPRINT_ACCOUNTS_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {e}"))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {e}"))?;
    parse_api_response("views_increment", status, &body)
  }

  /// 查询当前登录用户名下绑定的爆文库账号（服务端按 owner_id 过滤）。
  pub async fn get_vps_bind(&self) -> Result<VpsBindInfoResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form = format!(
      "action=get_vps_bind&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );

    let resp = self
      .client
      .post(SIMPRINT_ACCOUNTS_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {e}"))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {e}"))?;
    parse_api_response("get_vps_bind", status, &body)
  }

  /// 设置/取消账号的「绑定爆文库」开关（同归属人互斥由服务端保证）。
  pub async fn set_vps_bind(
    &self,
    account_id: i64,
    bind: bool,
  ) -> Result<VpsBindSetResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form = format!(
      "action=set_vps_bind&username={}&password={}&account_id={}&bind={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      if bind { 1 } else { 0 }
    );

    let resp = self
      .client
      .post(SIMPRINT_ACCOUNTS_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {e}"))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {e}"))?;
    parse_api_response("set_vps_bind", status, &body)
  }
}

/// 查询当前用户绑定的爆文库账号（左上角「爆文库」按钮显隐依据）。
#[tauri::command]
pub async fn bwbrowser_vps_bind_info() -> Result<VpsBindInfoResponse, String> {
  BWBROWSER_AUTH.get_vps_bind().await
}

/// 设置账号的「绑定爆文库」开关（编辑账号弹窗）。
#[tauri::command]
pub async fn bwbrowser_set_vps_bind(
  account_id: i64,
  bind: bool,
) -> Result<VpsBindSetResponse, String> {
  BWBROWSER_AUTH.set_vps_bind(account_id, bind).await
}

/// 云账号列表「播放量」列：可见账号过去 N 小时新增播放量（N=24/48/72）。
/// 返回 {账号id: {views, from, to}}；快照不足两个点的账号不在返回里。
#[tauri::command]
pub async fn bwbrowser_views_increment(hours: u32) -> Result<ViewsIncrementResponse, String> {
  BWBROWSER_AUTH.views_increment(hours).await
}

/// 打开爆文库（左上角按钮）：启动当前用户绑定的账号（完整账号启动链路：
/// 环境设置 + 用户数据 + 云端启动上报 + 关闭监视 + cookie 回传），浏览器内
/// 打开 baowenku.com 自动登录页。未绑定时报错（按钮本身也不会显示）。
///
/// 旧版逻辑（VPS登录专用 profile、指纹处理、书签/cookie 独立同步等）已整体移除。
/// 2026-11-21：本接口保持原样不动；内嵌网页版走新命令 bwbrowser_get_baowenku_url。
#[tauri::command]
pub async fn bwbrowser_open_vps_login(
  app_handle: tauri::AppHandle,
  redirect: Option<String>,
) -> Result<(), String> {
  // 1. 查询当前用户绑定的账号
  let bind = BWBROWSER_AUTH.get_vps_bind().await?;
  let account = bind.account.ok_or_else(|| {
    "未绑定爆文库账号：请先在云端账号管理的编辑账号中开启「绑定爆文库」".to_string()
  })?;

  // 2. 构造 baowenku.com 自动登录 URL（与旧爆文库入口同一鉴权方式）
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录云端账号".to_string())?;
  let redirect = redirect.unwrap_or_else(|| "baowenku.php".to_string());
  let url = format!(
    "{LOGIN_URL}?auto_login=1&username={}&password={}&redirect={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(&redirect),
  );

  log_bwbrowser(
    "open_vps_login",
    &format!(
      "启动绑定账号 id={} name={} 进入爆文库",
      account.id, account.account_name
    ),
  );

  // 3. 走完整账号启动链路（含云端上报/进度事件/关闭监视），override_url 指定爆文库启动页
  let result = tokio::time::timeout(
    std::time::Duration::from_secs(70),
    launch_account_impl(
      app_handle.clone(),
      account.id,
      account.account_name.clone(),
      None,
      None,
      None,
      Some(url),
      None, // 🧬 target_platform：爆文库入口不按筛选条开派生页
    ),
  )
  .await
  .map_err(|_| "账号启动超时：启动流程超过 70 秒未完成，请重试".to_string())
  .and_then(|r| r);

  // 4. 失败上报 + 启动成功挂关闭监视（与 bwbrowser_launch_account 命令保持一致）
  if let Err(ref e) = result {
    log_launch_to_server(
      account.id,
      &account.account_name,
      account.platform.as_deref(),
      "account",
      None,
      account.env_uuid.as_deref(),
      account.proxy_node.as_deref(),
      "failed",
      e,
    );
    return Err(e.clone());
  }

  if result.is_ok() {
    spawn_account_browser_close_watcher(
      app_handle.clone(),
      account.id,
      account.account_name.clone(),
    );
  }
  Ok(())
}

/// 获取爆文库自动登录 URL（供前端在右侧面板以 iframe 内嵌，不启动任何东西）。
/// URL 用客户端登录凭据走 baowenku.com 自动登录（服务端 PHP 会话）。
/// 2026-12-02：去掉「必须绑定爆文库账号」门禁——工作台/爆文库 TAB 常显、
/// 进网站后台是所有登录用户的入口，不再要求 vps_bind；URL 只依赖云端凭据。
#[tauri::command]
pub async fn bwbrowser_get_baowenku_url(redirect: Option<String>) -> Result<String, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录云端账号".to_string())?;
  let redirect = redirect.unwrap_or_else(|| "baowenku.php".to_string());
  Ok(format!(
    "{LOGIN_URL}?auto_login=1&username={}&password={}&redirect={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(&redirect),
  ))
}

/// 获取「购买会员」自动登录 URL（2026-12-02）：客户端标题栏「购买会员」按钮
/// 用。与爆文库 URL 不同——不要求绑定爆文库账号，任何已登录云端用户都能打开
/// 充值页（服务端 ALLOWED_REDIRECT_PAGES 已放行 plan_recharge.php）。
/// 复用 LOGIN_URL auto_login 通道，登录后 302 到套餐充值页。
#[tauri::command]
pub async fn bwbrowser_get_purchase_url() -> Result<String, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录云端账号".to_string())?;
  Ok(format!(
    "{LOGIN_URL}?auto_login=1&username={}&password={}&redirect=plan_recharge.php",
    urlencode(&username),
    urlencode(&password),
  ))
}

/// 获取 VPS 登录 profile 信息（用于右键菜单显示当前代理等）
#[tauri::command]
pub fn bwbrowser_get_vps_profile_info() -> Result<Option<serde_json::Value>, String> {
  let profile_name = "VPS登录";
  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().map_err(|e| e.to_string())?;
  let profile = profiles
    .into_iter()
    .find(|p| p.name.to_lowercase() == profile_name.to_lowercase());

  match profile {
    Some(p) => Ok(Some(serde_json::json!({
      "id": p.id,
      "name": p.name,
      "proxy_id": p.proxy_id,
      "browser": p.browser,
    }))),
    None => Ok(None),
  }
}

/// 设置 VPS 登录 profile 的代理
/// 如果 profile 不存在，自动创建一个（基于本机真机指纹）
#[tauri::command]
pub async fn bwbrowser_set_vps_proxy(
  app_handle: tauri::AppHandle,
  proxy_id: Option<String>,
) -> Result<(), String> {
  let profile_name = "VPS登录";
  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().map_err(|e| e.to_string())?;
  let existing = profiles
    .into_iter()
    .find(|p| p.name.to_lowercase() == profile_name.to_lowercase());

  let profile_id = match existing {
    Some(p) => p.id.to_string(),
    None => {
      // profile 不存在，自动创建（基于本机真机指纹）
      log_bwbrowser("set_vps_proxy", "VPS登录 profile 不存在，自动创建中...");
      // 设置 fingerprint = "{}" → 跳过指纹生成，用本机真实设备指纹，不消耗配额
      let mut wayfern_config = default_wayfern_config_for_host();
      wayfern_config.fingerprint = Some("{}".to_string());
      // browser_runner reads "no identity + non-empty fingerprint" as a legacy device
      // to migrate, and would then mint a fresh identity at launch: the quota is spent
      // and the host fingerprint is replaced. Some(false) marks the payload as final.
      wayfern_config.randomize_fingerprint_on_launch = Some(false);

      let registry = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance();
      let mut versions = registry.get_downloaded_versions("wayfern");
      versions.sort_by(|a, b| crate::api_client::compare_versions(b, a));
      let version = versions
        .into_iter()
        .next()
        .ok_or_else(|| "Wayfern 内核未安装，请先下载浏览器内核".to_string())?;

      let new_profile = pm
        .create_profile_with_group(
          &app_handle,
          profile_name,
          "wayfern",
          &version,
          "stable",
          None,
          None,
          Some(wayfern_config),
          None,
          false,
          None,
          None,
        )
        .await
        .map_err(|e| format!("创建 profile 失败: {}", e))?;

      log_bwbrowser(
        "set_vps_proxy",
        &format!("  ✓ 已自动创建 VPS登录 profile: id={}", new_profile.id),
      );
      new_profile.id.to_string()
    }
  };

  pm.update_profile_proxy(app_handle, &profile_id, proxy_id.clone())
    .await
    .map_err(|e| e.to_string())?;

  log_bwbrowser(
    "set_vps_proxy",
    &format!("  ✓ VPS登录 profile 代理已更新: {:?}", proxy_id),
  );

  // 本地解析代理时区（不回传云端）：设置代理时立即解析并写日志，
  // 结果缓存在本地代理库，启动爆文库时会命中缓存并注入浏览器
  if let Some(pid) = proxy_id.as_deref() {
    match resolve_geo_from_proxy(Some(pid)).await {
      Some(geo) => {
        log_bwbrowser(
          "set_vps_proxy",
          &format!(
            "  ✓ 代理时区已本地解析: timezone={}, language={}（启动时注入浏览器）",
            geo.timezone, geo.language
          ),
        );
      }
      None => {
        log_bwbrowser(
          "set_vps_proxy",
          "  ⚠ 无法解析代理时区，启动时将保持本机真实时区",
        );
      }
    }
  } else {
    log_bwbrowser("set_vps_proxy", "  已清除代理，启动时使用本机真实时区");
  }
  Ok(())
}

/// 删除 VPS 登录 profile 的本地数据（删除 profile，下次打开重新创建）
#[tauri::command]
pub fn bwbrowser_delete_vps_data(
  app_handle: tauri::AppHandle,
  ignore_missing: Option<bool>,
) -> Result<(), String> {
  let profile_name = "VPS登录";
  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().map_err(|e| e.to_string())?;
  let profile = match profiles
    .into_iter()
    .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
  {
    Some(p) => p,
    None => {
      if ignore_missing.unwrap_or(false) {
        // 一键修复场景：本地无 profile 说明本来就没有本地数据，视为已清空，
        // 让修复流程继续删除云端 Cookie。
        log_bwbrowser("delete_vps_data", "  本地无 VPS登录 profile，跳过本地删除");
        return Ok(());
      }
      return Err("VPS登录 profile 不存在，无需删除".to_string());
    }
  };

  pm.delete_profile_permanently(&app_handle, &profile.id.to_string())
    .map_err(|e| e.to_string())?;

  log_bwbrowser(
    "delete_vps_data",
    &format!("  ✓ VPS登录 profile 已删除: id={}", profile.id),
  );
  Ok(())
}

// ========== 代理同步 ==========

/// Bwbrowser 云端代理数据结构
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BwbrowserProxy {
  #[serde(rename = "id", alias = "proxy_id")]
  pub proxy_id: i64,
  #[serde(default, rename = "name", alias = "proxy_name")]
  pub proxy_name: Option<String>,
  pub proxy_type: String,
  pub host: String,
  pub port: i64,
  #[serde(default)]
  pub username: Option<String>,
  #[serde(default)]
  pub password: Option<String>,
  #[serde(default)]
  pub country: Option<String>,
  #[serde(default)]
  pub city: Option<String>,
  #[serde(default)]
  pub timezone: Option<String>,
  #[serde(default)]
  pub provider: Option<String>,
  #[serde(default)]
  pub protocol_config: Option<String>,
  #[serde(default)]
  pub proxy_uuid: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub status: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub created_at: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub updated_at: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub user_name: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub deleted_at: Option<String>,
}

/// list_proxies 响应
#[derive(Debug, Deserialize)]
struct BwbrowserProxyListResponse {
  success: bool,
  message: Option<String>,
  #[serde(default)]
  proxies: Option<Vec<BwbrowserProxy>>,
}

/// 单个账号的节点使用明细（list_proxy_usage，每账号一条，客户端按平台聚合计数）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BwbrowserProxyUsageItem {
  pub proxy_node: String,
  #[serde(default)]
  pub platform: String,
  #[serde(default)]
  pub account_name: String,
  #[serde(default)]
  pub phone_id: String,
  #[serde(default)]
  pub owner_name: String,
  #[serde(default)]
  pub owner_real_name: String,
}

/// sync_proxy 响应
#[derive(Debug, Deserialize)]
struct BwbrowserProxySyncResponse {
  success: bool,
  message: Option<String>,
  #[serde(default)]
  proxy_id: Option<i64>,
}

impl BwbrowserAuthManager {
  /// 获取云端代理列表（带内存缓存，同一会话内复用）
  pub async fn list_cloud_proxies(
    &self,
    company_id: Option<i64>,
  ) -> Result<Vec<BwbrowserProxy>, String> {
    // 先查缓存：5 分钟内复用（切换公司时跳过缓存）
    if company_id.is_none() {
      if let Ok(cache) = self.proxy_cache.lock() {
        if let Some((ref proxies, ref time)) = *cache {
          if time.elapsed() < std::time::Duration::from_secs(300) {
            log_bwbrowser(
              "list_proxies",
              &format!(
                "✓ 使用缓存，共 {} 条代理（缓存年龄: {}s）",
                proxies.len(),
                time.elapsed().as_secs()
              ),
            );
            return Ok(proxies.clone());
          }
        }
      }
    }

    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "list_proxies",
      &format!("→ 请求代理列表: user={}", username),
    );

    let mut form_data = format!(
      "action=list_proxies&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("list_proxies", &format!("网络请求失败: {}", e));
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
      log_bwbrowser_error("list_proxies", &format!("读取响应失败: {}", e));
      format!("读取响应失败: {}", e)
    })?;

    log_bwbrowser(
      "list_proxies",
      &format!("← 响应状态: {}, 长度: {} bytes", status, body.len()),
    );
    log_bwbrowser("list_proxies", &format!("  响应内容: {}", body));

    let result: BwbrowserProxyListResponse = parse_api_response("list_proxies", status, &body)?;

    if !result.success {
      let msg = result
        .message
        .unwrap_or_else(|| "获取代理列表失败".to_string());
      log_bwbrowser_error("list_proxies", &msg);
      return Err(msg);
    }

    let proxies = result.proxies.unwrap_or_default();
    let count = proxies.len();
    log_bwbrowser("list_proxies", &format!("✓ 获取成功，共 {} 条代理", count));

    // 写入缓存（切换公司时不缓存）
    if company_id.is_none() {
      if let Ok(mut cache) = self.proxy_cache.lock() {
        *cache = Some((proxies.clone(), std::time::Instant::now()));
      }
    }

    Ok(proxies)
  }

  /// 获取云端代理列表（强制刷新，跳过缓存）
  pub async fn list_cloud_proxies_force(&self) -> Result<Vec<BwbrowserProxy>, String> {
    self.invalidate_proxy_cache();
    self.list_cloud_proxies(None).await
  }

  /// 同步代理到云端（新增或更新）
  #[allow(clippy::too_many_arguments)]
  pub async fn sync_cloud_proxy(
    &self,
    proxy_id: Option<i64>,
    proxy_name: &str,
    proxy_type: &str,
    host: &str,
    port: i64,
    username: Option<&str>,
    password: Option<&str>,
    country: Option<&str>,
    city: Option<&str>,
    timezone: Option<&str>,
    protocol_config: Option<&str>,
    company_id: Option<i64>,
  ) -> Result<i64, String> {
    let (user, pass) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let mut form_data = format!(
      "action=sync_proxy&username={}&password={}&proxy_type={}&host={}&port={}",
      urlencode(&user),
      urlencode(&pass),
      urlencode(proxy_type),
      urlencode(host),
      port
    );

    if let Some(pid) = proxy_id {
      form_data.push_str(&format!("&proxy_id={}", pid));
    }
    form_data.push_str(&format!("&proxy_name={}", urlencode(proxy_name)));
    if let Some(u) = username {
      form_data.push_str(&format!("&username_proxy={}", urlencode(u)));
    }
    if let Some(p) = password {
      form_data.push_str(&format!("&password_proxy={}", urlencode(p)));
    }
    if let Some(c) = country {
      form_data.push_str(&format!("&country={}", urlencode(c)));
    }
    if let Some(ci) = city {
      form_data.push_str(&format!("&city={}", urlencode(ci)));
    }
    if let Some(tz) = timezone {
      form_data.push_str(&format!("&timezone={}", urlencode(tz)));
    }
    if let Some(pc) = protocol_config {
      form_data.push_str(&format!("&protocol_config={}", urlencode(pc)));
    }
    // 超管指定节点归属公司（服务端仅对 manager 放行）
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: BwbrowserProxySyncResponse = parse_body("api", &body)?;

    if !result.success {
      return Err(result.message.unwrap_or_else(|| "同步代理失败".to_string()));
    }

    self.invalidate_proxy_cache();
    result
      .proxy_id
      .ok_or_else(|| "服务器未返回 proxy_id".to_string())
  }

  /// 删除云端代理
  pub async fn delete_cloud_proxy(&self, proxy_id: i64) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=delete_proxy&username={}&password={}&proxy_id={}",
      urlencode(&username),
      urlencode(&password),
      proxy_id
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: serde_json::Value = parse_body("api", &body)?;

    let success = result
      .get("success")
      .and_then(|v| v.as_bool())
      .unwrap_or(false);
    if !success {
      let msg = result
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("删除代理失败");
      return Err(msg.to_string());
    }

    self.invalidate_proxy_cache();
    Ok(())
  }

  /// 回收站：获取云端已删除（软删除）代理列表
  pub async fn list_deleted_cloud_proxies(
    &self,
    company_id: Option<i64>,
  ) -> Result<Vec<BwbrowserProxy>, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let mut form_data = format!(
      "action=list_deleted_proxies&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: BwbrowserProxyListResponse = parse_api_response("list_deleted_proxies", status, &body)?;

    if !result.success {
      let msg = result
        .message
        .unwrap_or_else(|| "获取回收站列表失败".to_string());
      return Err(msg);
    }

    Ok(result.proxies.unwrap_or_default())
  }

  /// 回收站：恢复代理（deleted_at 置空，重新出现在代理列表）
  pub async fn restore_cloud_proxy(&self, proxy_id: i64) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=restore_proxy&username={}&password={}&proxy_id={}",
      urlencode(&username),
      urlencode(&password),
      proxy_id
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: serde_json::Value = parse_body("api", &body)?;

    let success = result
      .get("success")
      .and_then(|v| v.as_bool())
      .unwrap_or(false);
    if !success {
      let msg = result
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("恢复代理失败");
      return Err(msg.to_string());
    }

    self.invalidate_proxy_cache();
    Ok(())
  }

  /// 回收站：彻底删除单个代理（物理删除，不可恢复）
  pub async fn purge_cloud_proxy(&self, proxy_id: i64) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=purge_proxy&username={}&password={}&proxy_id={}",
      urlencode(&username),
      urlencode(&password),
      proxy_id
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: serde_json::Value = parse_body("api", &body)?;

    let success = result
      .get("success")
      .and_then(|v| v.as_bool())
      .unwrap_or(false);
    if !success {
      let msg = result
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("彻底删除失败");
      return Err(msg.to_string());
    }

    Ok(())
  }

  /// 回收站：清空（按当前权限范围内全部物理删除），返回删除数量
  pub async fn purge_all_cloud_proxies(&self, company_id: Option<i64>) -> Result<usize, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let mut form_data = format!(
      "action=purge_all_proxies&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: serde_json::Value = parse_body("api", &body)?;

    let success = result
      .get("success")
      .and_then(|v| v.as_bool())
      .unwrap_or(false);
    if !success {
      let msg = result
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("清空回收站失败");
      return Err(msg.to_string());
    }

    self.invalidate_proxy_cache();
    let purged = result
      .get("purged")
      .and_then(|v| v.as_u64())
      .unwrap_or(0) as usize;
    Ok(purged)
  }

  /// 仅同步代理的地理信息（国家/城市/时区）到云端，不动其它代理配置。
  /// 用于「测试代理」成功后自动回传探测到的国家。
  pub async fn sync_proxy_geo(
    &self,
    proxy_id: i64,
    country: Option<&str>,
    city: Option<&str>,
    timezone: Option<&str>,
  ) -> Result<(), String> {
    let (user, pass) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "sync_proxy_geo",
      &format!(
        "  → 回传国家到云端: proxy_id={}, country={:?}, city={:?}, timezone={:?}",
        proxy_id, country, city, timezone
      ),
    );

    let mut form_data = format!(
      "action=update_proxy_geo&username={}&password={}&proxy_id={}",
      urlencode(&user),
      urlencode(&pass),
      proxy_id
    );
    if let Some(c) = country {
      form_data.push_str(&format!("&country={}", urlencode(c)));
    }
    if let Some(ci) = city {
      form_data.push_str(&format!("&city={}", urlencode(ci)));
    }
    if let Some(tz) = timezone {
      form_data.push_str(&format!("&timezone={}", urlencode(tz)));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: BwbrowserProxySyncResponse = parse_body("api", &body)?;
    if !result.success {
      let msg = result
        .message
        .unwrap_or_else(|| "同步代理地理信息失败".to_string());
      log_bwbrowser("sync_proxy_geo", &format!("  ✗ 回传失败: {}", msg));
      return Err(msg);
    }
    self.invalidate_proxy_cache();
    log_bwbrowser("sync_proxy_geo", "  ✓ 回传成功");
    Ok(())
  }

  /// 删除云端账号（软删除 → 进入服务器 PHP 账号管理页回收站，可恢复/彻底删除）
  pub async fn delete_cloud_account(
    &self,
    account_id: i64,
    company_id: Option<i64>,
  ) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "delete_account",
      &format!("→ 删除云端账号: id={}, user={}", account_id, username),
    );

    let mut form_data = format!(
      "action=delete&username={}&password={}&account_id={}",
      urlencode(&username),
      urlencode(&password),
      account_id
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let resp = self
      .client
      .post(SIMPRINT_ACCOUNTS_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: serde_json::Value = parse_body("api", &body)?;

    let success = result
      .get("success")
      .and_then(|v| v.as_bool())
      .unwrap_or(false);
    if !success {
      let msg = result
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("删除账号失败");
      log_bwbrowser_error("delete_account", msg);
      return Err(msg.to_string());
    }

    log_bwbrowser("delete_account", "✓ 已移入服务器回收站");
    Ok(())
  }

  /// 获取云端账号列表（使用 Simprint 账号 API，与 Simprint 客户端保持一致）
  pub async fn list_cloud_accounts(
    &self,
    page: i32,
    page_size: i32,
    platform: Option<String>,
    keyword: Option<String>,
    owner_id: Option<i64>,
    company_id: Option<i64>,
    sort_by: Option<String>,
    sort_order: Option<String>,
    // 子账号设置弹窗专用：child_parent_filter（候选过滤）/ child_parent_only（仅已挂子账号）
    child_parent_filter: Option<i64>,
    child_parent_only: Option<i64>,
  ) -> Result<BwbrowserAccountListResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "list_accounts",
      &format!(
        "→ 请求账号列表: user={}, page={}, page_size={}, keyword={:?}",
        username, page, page_size, keyword
      ),
    );

    let mut form_data = format!(
      "action=list&username={}&password={}&page={}&page_size={}&account_type=tiktok",
      urlencode(&username),
      urlencode(&password),
      page,
      page_size
    );
    if let Some(p) = platform {
      form_data.push_str(&format!("&platform={}", urlencode(&p)));
    }
    if let Some(k) = keyword {
      form_data.push_str(&format!("&keyword={}", urlencode(&k)));
    }
    // 归属人和可管理小组的范围由服务端判定，避免人事等自定义角色被当成普通员工。
    if let Some(oid) = owner_id {
      form_data.push_str(&format!("&owner_id={}", oid));
    }
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }
    // 服务端排序（全量排序而非当前页）：云端按 sort_by/sort_order 做 ORDER BY
    if let Some(ref s) = sort_by {
      let order = if sort_order.as_deref() == Some("asc") {
        "asc"
      } else {
        "desc"
      };
      form_data.push_str(&format!("&sort_by={}&sort_order={}", urlencode(s), order));
    }
    // 子账号设置弹窗专用过滤（服务端 WHERE）
    if let Some(pid) = child_parent_filter {
      form_data.push_str(&format!("&child_parent_filter={}", pid));
    }
    if let Some(pid) = child_parent_only {
      form_data.push_str(&format!("&child_parent_only={}", pid));
    }

    let bwbrowser_form_data = form_data
      .replacen("action=list&", "action=list_accounts&", 1)
      .replace("&account_type=tiktok", "");

    // 优先用 simprint_accounts.php（有正确的 JOIN 和筛选逻辑），
    // 全部失败时才回退到 bwbrowser_sync.php
    let endpoints: [(&str, &str); 2] = [
      (SIMPRINT_ACCOUNTS_URLS[0], form_data.as_str()),
      (BWBROWSER_API_URL, bwbrowser_form_data.as_str()),
    ];

    let mut last_err: Option<String> = None;
    for (url, data) in endpoints {
      log_bwbrowser("list_accounts", &format!("  尝试 URL: {}", url));

      let resp = match self
        .client
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(data.to_string())
        .send()
        .await
      {
        Ok(r) => r,
        Err(e) => {
          last_err = Some(format!("网络请求失败 ({}): {}", url, e));
          log_bwbrowser_error("list_accounts", &last_err.clone().unwrap());
          continue;
        }
      };

      let status = resp.status();
      let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
          last_err = Some(format!("读取响应失败 ({}): {}", url, e));
          log_bwbrowser_error("list_accounts", &last_err.clone().unwrap());
          continue;
        }
      };

      log_bwbrowser(
        "list_accounts",
        &format!("← 响应状态: {}, 长度: {} bytes", status, body.len()),
      );
      log_bwbrowser("list_accounts", &format!("  响应内容: {}", body));

      let body = body.trim_start_matches('\u{feff}');
      let mut parsed = match serde_json::from_str::<serde_json::Value>(body) {
        Ok(v) => v,
        Err(e) => {
          let err_msg = format!("解析响应失败: {} | body={}", e, trunc(body, 200));
          log_bwbrowser_error("list_accounts", &err_msg);
          last_err = Some(err_msg.clone());
          continue;
        }
      };
      normalize_avatar_keys(&mut parsed);
      match serde_json::from_value::<BwbrowserAccountListResponse>(parsed) {
        Ok(mut result) => {
          if !result.success {
            let msg = result
              .message
              .clone()
              .unwrap_or_else(|| "获取账号列表失败".to_string());
            log_bwbrowser_error("list_accounts", &msg);
            return Err(msg);
          }

          log_bwbrowser(
            "list_accounts",
            &format!(
              "  ✓ 获取成功: total={}, 当前页={} 条",
              result.total.unwrap_or(0),
              result.accounts.as_ref().map(|a| a.len()).unwrap_or(0)
            ),
          );
          log_bwbrowser(
            "list_accounts",
            &format!(
              "  权限: can_view_password={:?}, can_view_2fa={:?}, can_view_sms={:?}, is_manager={:?}, is_super_admin={:?}",
              result.can_view_password, result.can_view_2fa, result.can_view_sms, result.is_manager, result.is_super_admin
            ),
          );
          if let Some(ref accts) = result.accounts {
            if let Some(first) = accts.first() {
              log_bwbrowser(
                "list_accounts",
                &format!(
                  "  第一条账号: id={}, phone_id={:?}, owner_id={:?}, safe_link={:?}, bind_phone={:?}",
                  first.id, first.phone_id, first.owner_id, first.safe_link, first.bind_phone
                ),
              );
            }
          }

          // 补充账号时区：账号列表本身若无 timezone，从关联代理(proxy_id)读取刚解析的时区
          if let Some(accts) = result.accounts.as_mut() {
            if let Ok(cloud_proxies) = self.list_cloud_proxies(None).await {
              let mut tz_by_id: std::collections::HashMap<i64, String> =
                std::collections::HashMap::new();
              let mut tz_by_host: std::collections::HashMap<String, String> =
                std::collections::HashMap::new();
              for p in cloud_proxies {
                if let Some(tz) = p.timezone.as_deref() {
                  if !tz.trim().is_empty() {
                    tz_by_id.insert(p.proxy_id, tz.trim().to_string());
                    tz_by_host
                      .entry(p.host.clone())
                      .or_insert_with(|| tz.trim().to_string());
                  }
                }
              }
              for acc in accts.iter_mut() {
                if acc
                  .timezone
                  .as_deref()
                  .map(|tt| !tt.trim().is_empty())
                  .unwrap_or(false)
                {
                  continue;
                }
                let tz = acc
                  .proxy_id
                  .and_then(|pid| tz_by_id.get(&pid).cloned())
                  .or_else(|| {
                    acc
                      .proxy_node
                      .as_deref()
                      .and_then(extract_proxy_host_from_node)
                      .and_then(|h| tz_by_host.get(&h).cloned())
                  })
                  .or_else(|| acc.proxy_timezone.clone());
                if let Some(tz) = tz {
                  acc.timezone = Some(tz);
                }
              }
            }
          }

          return Ok(result);
        }
        Err(e) => {
          last_err = Some(format!("解析响应失败 ({}): {}", url, e));
          log_bwbrowser_error("list_accounts", &last_err.clone().unwrap());
          continue;
        }
      }
    }

    Err(last_err.unwrap_or_else(|| "所有服务器均请求失败".to_string()))
  }

  /// 获取账号汇总统计（平台分布、人员分布）
  pub async fn get_account_summary(
    &self,
    owner_id: Option<i64>,
    company_id: Option<i64>,
  ) -> Result<BwbrowserAccountSummaryResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "account_summary",
      &format!("→ 请求账号汇总: user={}", username),
    );

    let mut form_data = format!(
      "action=summary&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    // 汇总范围与账号列表一致，由服务端按归属人和可管理小组过滤。
    if let Some(oid) = owner_id {
      form_data.push_str(&format!("&owner_id={}", oid));
    }
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let mut last_err: Option<String> = None;
    for url in SIMPRINT_ACCOUNTS_URLS {
      let resp = match self
        .client
        .post(*url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_data.clone())
        .send()
        .await
      {
        Ok(r) => r,
        Err(e) => {
          last_err = Some(format!("网络请求失败 ({}): {}", url, e));
          continue;
        }
      };

      let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
          last_err = Some(format!("读取响应失败 ({}): {}", url, e));
          continue;
        }
      };

      log_bwbrowser("account_summary", &format!("  响应: {}", body));

      match serde_json::from_str::<BwbrowserAccountSummaryResponse>(&body) {
        Ok(result) => {
          if !result.success {
            let msg = result
              .message
              .clone()
              .unwrap_or_else(|| "获取汇总失败".to_string());
            return Err(msg);
          }
          return Ok(result);
        }
        Err(e) => {
          last_err = Some(format!("解析响应失败 ({}): {}", url, e));
          continue;
        }
      }
    }

    Err(last_err.unwrap_or_else(|| "所有服务器均请求失败".to_string()))
  }

  /// 通过 account_id 获取账号详情（最新的 env_uuid 等）
  pub async fn get_account_detail(&self, account_id: i64) -> Result<BwbrowserAccount, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "account_detail",
      &format!("→ 请求账号详情: account_id={}", account_id),
    );

    let form_data = format!(
      "action=get_account_detail&username={}&password={}&account_id={}",
      urlencode(&username),
      urlencode(&password),
      account_id
    );

    // 使用 bwbrowser_sync.php（get_account_detail 接口在那里）
    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .timeout(std::time::Duration::from_secs(10))
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;
    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    log_bwbrowser(
      "account_detail",
      &format!(
        "  响应: HTTP {} body={}",
        status.as_u16(),
        if body.len() > 200 {
          trunc(&body, 200).to_string()
        } else {
          body.clone()
        }
      ),
    );

    match parse_body::<BwbrowserAccountDetailResponse>("account_detail", &body) {
      Ok(result) => {
        if !result.success {
          let msg = result
            .message
            .clone()
            .unwrap_or_else(|| "获取账号详情失败".to_string());
          return Err(msg);
        }
        let account = result.account.ok_or_else(|| "账号数据为空".to_string())?;
        log_bwbrowser(
          "account_detail",
          &format!("  ✓ 获取成功: env_uuid={:?}, phone_id={:?}, owner_id={:?}, safe_link={:?}, bind_phone={:?}", account.env_uuid, account.phone_id, account.owner_id, account.safe_link, account.bind_phone),
        );
        Ok(account)
      }
      Err(e) => Err(e),
    }
  }
}

// ==================== 云端账号数据结构（与 Simprint API 对齐）====================

/// 反序列化 tags 字段：兼容字符串（逗号分隔）和数组两种格式
fn deserialize_tags_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  let val: serde_json::Value = serde::Deserialize::deserialize(deserializer)?;
  match val {
    serde_json::Value::Null => Ok(None),
    serde_json::Value::String(s) => Ok(Some(s)),
    serde_json::Value::Array(arr) => {
      let tags: Vec<String> = arr
        .into_iter()
        .filter_map(|v| v.as_str().map(|s| s.to_string()))
        .collect();
      if tags.is_empty() {
        Ok(None)
      } else {
        Ok(Some(tags.join(",")))
      }
    }
    _ => Ok(None),
  }
}

/// 反序列化布尔字段：兼容整数（0/1）和布尔（true/false）
/// PHP 接口经常返回 int 而不是 bool
fn deserialize_int_or_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  let val: serde_json::Value = serde::Deserialize::deserialize(deserializer)?;
  match val {
    serde_json::Value::Null => Ok(None),
    serde_json::Value::Bool(b) => Ok(Some(b)),
    serde_json::Value::Number(n) => {
      if let Some(i) = n.as_i64() {
        Ok(Some(i != 0))
      } else if let Some(f) = n.as_f64() {
        Ok(Some(f != 0.0))
      } else {
        Ok(None)
      }
    }
    serde_json::Value::String(s) => {
      let lower = s.to_lowercase();
      match lower.as_str() {
        "true" | "1" | "yes" | "on" => Ok(Some(true)),
        "false" | "0" | "no" | "off" | "" => Ok(Some(false)),
        _ => Ok(None),
      }
    }
    _ => Ok(None),
  }
}

/// 反序列化权限等布尔映射：兼容 value 为整数（0/1）或布尔/字符串，逐个归一化。
/// PHP 的 permission_profiles.permissions 以 0/1 整数下发。
fn deserialize_bool_map<'de, D>(
  deserializer: D,
) -> Result<std::collections::BTreeMap<String, bool>, D::Error>
where
  D: serde::Deserializer<'de>,
{
  let raw = std::collections::BTreeMap::<String, serde_json::Value>::deserialize(deserializer)
    .map_err(serde::de::Error::custom)?;
  Ok(
    raw
      .into_iter()
      .map(|(k, v)| {
        let b = match v {
          serde_json::Value::Bool(b) => b,
          serde_json::Value::Number(n) => n.as_i64().is_some_and(|i| i != 0),
          serde_json::Value::String(s) => {
            matches!(s.to_lowercase().as_str(), "1" | "true" | "yes" | "on")
          }
          _ => false,
        };
        (k, b)
      })
      .collect(),
  )
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct BwbrowserAccount {
  pub id: i64,
  pub account_name: String,
  #[serde(default)]
  pub login_account: Option<String>,
  #[serde(default)]
  pub login_password: Option<String>,
  #[serde(default)]
  pub device_id: Option<String>,
  #[serde(default)]
  pub safe_link: Option<String>,
  #[serde(default)]
  pub bind_phone: Option<String>,
  /// AdSense 结算信息（2026-12-08：列表返回，供编辑弹窗历史值下拉）
  #[serde(default)]
  pub adsense_email: Option<String>,
  #[serde(default)]
  pub adsense_pub_id: Option<String>,
  /// 绑定爆文库（2026-11-20）：每归属人唯一，编辑账号开关维护；1=该账号是归属人的爆文库入口
  #[serde(default)]
  pub vps_bind: Option<i32>,
  #[serde(default)]
  pub sms_url: Option<String>,
  #[serde(default)]
  pub pure_username: Option<String>,
  #[serde(default)]
  pub nickname: Option<String>,
  #[serde(default)]
  pub platform: Option<String>,
  #[serde(default, deserialize_with = "deserialize_tags_string")]
  pub tags: Option<String>,
  #[serde(default)]
  pub category: Option<String>,
  #[serde(default)]
  pub remark: Option<String>,
  // 不用 alias = "user_id"：接口响应同时包含 owner_id 与 user_id 两列，
  // alias 会让 serde 把两个键都映射到 owner_id 字段，触发 "duplicate field owner_id" 解析失败。
  #[serde(default)]
  pub owner_id: Option<i64>,
  #[serde(default)]
  pub owner_name: Option<String>,
  #[serde(default)]
  pub status: Option<i32>,
  #[serde(default)]
  pub followers: Option<i64>,
  #[serde(default)]
  pub likes: Option<i64>,
  #[serde(default)]
  pub video_count: Option<i64>,
  #[serde(default)]
  pub total_views: Option<i64>,
  #[serde(default)]
  pub visibility: Option<String>,
  // 头像键（Avatar/avatar/avatar_url）已在 parse_body 归一化合并进 avatar_url，
  // 这里不设 alias，避免服务端同帧返回多键时触发 serde duplicate field
  #[serde(default)]
  pub avatar_url: Option<String>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub verified: Option<bool>,
  #[serde(default)]
  pub cookie_updated_at: Option<String>,
  #[serde(default)]
  pub last_logged_in_at: Option<String>,
  #[serde(default)]
  pub proxy_node: Option<String>,
  #[serde(default)]
  pub proxy_country: Option<String>,
  #[serde(default)]
  pub proxy_city: Option<String>,
  #[serde(default)]
  pub timezone: Option<String>,
  #[serde(default)]
  pub proxy_timezone: Option<String>,
  #[serde(default)]
  pub proxy_id: Option<i64>,
  #[serde(default)]
  pub fingerprint_updated_at: Option<String>,
  #[serde(default)]
  pub bind_person_id: Option<i64>,
  #[serde(default)]
  pub account_type: Option<String>,
  #[serde(default)]
  pub created_at: Option<String>,
  #[serde(default)]
  pub updated_at: Option<String>,
  #[serde(default)]
  pub env_uuid: Option<String>,
  #[serde(default)]
  pub phone_id: Option<String>,
  #[serde(default)]
  pub account_nickname: Option<String>,
  #[serde(default)]
  pub last_login_ip: Option<String>,
  #[serde(default)]
  pub tags_list: Option<Vec<String>>,
  #[serde(default)]
  pub backup_email: Option<String>,
  /// 绑定邮箱（2026-12-06，网页后台「账号详情管理」同款字段）：
  /// detail/list 接口下发（SELECT a.* 直出），编辑账号随 update_account_info 写回。
  /// 注意不可加 ad_bind_email alias——detail 查询 SELECT a.*, a.bind_email as ad_bind_email
  /// 两键同帧返回，serde alias 会触发 duplicate field
  #[serde(default)]
  pub bind_email: Option<String>,
  /// 邮箱密码（绑定邮箱的登录密码），同上
  #[serde(default)]
  pub email_password: Option<String>,
  /// Google 备用验证码（2026-12-08）：逗号分隔 8 位码（10 个一组，每个用一次），
  /// detail 接口下发（SELECT a.* 直出），编辑账号随 update_account_info 写回
  #[serde(default)]
  pub google_backup_codes: Option<String>,
  /// 备用验证码已用序号（1 基，逗号分隔如 "1,3"），空串 = 全部未用
  #[serde(default)]
  pub google_backup_codes_used: Option<String>,
  /// Google 账号资料扩展字段（2026-12-08）：辅助邮箱/联系邮箱/辅助电话/
  /// 两步验证电话/通行密钥和安全密钥/实名人/身份证号，detail 下发、编辑写回
  #[serde(default)]
  pub aux_email: Option<String>,
  #[serde(default)]
  pub contact_email: Option<String>,
  #[serde(default)]
  pub aux_phone: Option<String>,
  #[serde(default)]
  pub twostep_phone: Option<String>,
  #[serde(default)]
  pub passkey_keys: Option<String>,
  #[serde(default)]
  pub realname_name: Option<String>,
  #[serde(default)]
  pub idcard_no: Option<String>,
  /// 账户余额（PayPal 等）：客户端自动抓取（paypal_scrape）或编辑账号手动维护，
  /// 服务端 decimal(12,2) JSON 里为字符串（如 "1118.50"）
  #[serde(default)]
  pub balance: Option<String>,
  /// 最近一次余额自动抓取时间（手动改过则可能早于手动修改时间）
  #[serde(default)]
  pub balance_scraped_at: Option<String>,
  /// YouTube Channel ID（UC 开头），编辑账号维护并随 update_account_info 写回云端
  #[serde(default)]
  pub channel_id: Option<String>,
  /// 套餐启动配额：false = 超出套餐配额，客户端置灰禁止启动浏览器
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub launch_allowed: Option<bool>,
  /// 账号所属公司；环境列表等请求以此为准，而不是页面当前选中的公司
  #[serde(default)]
  pub company_id: Option<i64>,
  /// 启动网址配置（JSON: {"include_platform":bool,"urls":[...]}），编辑账号维护
  #[serde(default)]
  pub start_urls: Option<String>,
  /// 主/子账号：子账号存其主账号 id；None = 主账号/普通账号。
  /// 列表渲染时子账号折叠进主账号展开区，顶层只显示主账号
  #[serde(default)]
  pub parent_id: Option<i64>,
  /// （已废弃 2026-12-23）多母列表虚拟扩展行标记：服务端已不再下发重复行，
  /// 每个账号只出现一行；字段保留仅为兼容旧服务端响应
  #[serde(default)]
  pub virtual_parent: Option<i64>,
  /// 🔗 双向关联计数（挂靠到谁 + 名下关联，去重后）（2026-12-23 关联账号改造）
  #[serde(default)]
  pub assoc_count: Option<i64>,
  /// 🔗 名下关联的账号 id 列表（本账号作为 parent）
  #[serde(default)]
  pub assoc_child_ids: Option<Vec<i64>>,
  /// 🔗 挂靠到的账号 id 列表（本账号作为 child，含首母 parent_id 兜底）
  #[serde(default)]
  pub assoc_parent_ids: Option<Vec<i64>>,
  /// 该账号的所有母账号名（多母用「、」连接，服务端从关系表聚合；非子账号为 null）。
  /// 列表行/编辑弹窗据此显示「👑 母账号」
  #[serde(default)]
  pub parent_names: Option<String>,
  /// 母账号详细信息数组（id/账号名/手机编号/登录账号/平台/归属人），快速定位用
  #[serde(default)]
  pub parent_accounts: Option<Vec<BwbrowserParentAccount>>,
  /// 账号级硬件加速开关：true = 本次启动追加合成/光栅化 GPU 参数（WebGL 仍走虚拟指纹软件渲染）
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub gpu_acceleration: Option<bool>,
  /// Google 平台家族动态派生（2026-12-13）：勾选的派生平台 code（逗号分隔，
  /// 如 "gemini,adsense"）。平台清单来自 platform_config（带 derive_from 的条目）。
  #[serde(default)]
  pub derived_platforms: Option<String>,
}

/// 母账号摘要信息（parent_accounts 数组元素）
#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct BwbrowserParentAccount {
  #[serde(default)]
  pub id: Option<i64>,
  #[serde(default)]
  pub account_name: Option<String>,
  #[serde(default)]
  pub device_id: Option<String>,
  #[serde(default)]
  pub login_account: Option<String>,
  #[serde(default)]
  pub platform: Option<String>,
  #[serde(default)]
  pub owner_name: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BwbrowserAccountListResponse {
  pub success: bool,
  #[serde(default)]
  pub accounts: Option<Vec<BwbrowserAccount>>,
  #[serde(default)]
  pub total: Option<i64>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub can_view_password: Option<bool>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub can_view_2fa: Option<bool>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub can_view_sms: Option<bool>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub is_manager: Option<bool>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub is_super_admin: Option<bool>,
  #[serde(default)]
  pub message: Option<String>,
}

// ==================== 账号汇总数据结构 ====================

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PlatformStat {
  pub platform: String,
  pub count: i64,
  #[serde(default)]
  pub followers: Option<i64>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct OwnerStat {
  pub owner_id: i64,
  pub owner_name: String,
  pub count: i64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BwbrowserAccountSummaryResponse {
  pub success: bool,
  #[serde(default)]
  pub total: Option<i64>,
  #[serde(default)]
  pub platforms: Option<Vec<PlatformStat>>,
  #[serde(default)]
  pub owners: Option<Vec<OwnerStat>>,
  #[serde(default)]
  pub company_name: Option<String>,
  #[serde(default)]
  pub message: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct BwbrowserAccountDetailResponse {
  pub success: bool,
  #[serde(default)]
  pub account: Option<BwbrowserAccount>,
  #[serde(default)]
  pub message: Option<String>,
}

// ==================== 用户列表（含考勤状态）数据结构 ====================

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CloudUserItem {
  pub id: i64,
  #[serde(default)]
  pub username: Option<String>,
  #[serde(default)]
  pub real_name: Option<String>,
  #[serde(default)]
  pub company_name: Option<String>,
  #[serde(default)]
  pub sector: Option<String>,
  #[serde(default)]
  pub leave_status: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CloudUserListResponse {
  pub success: bool,
  #[serde(default)]
  pub users: Option<Vec<CloudUserItem>>,
  #[serde(default)]
  pub message: Option<String>,
}

// ==================== 公司列表（超级管理员） ====================

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CompanyItem {
  pub id: i64,
  pub name: String,
  #[serde(default)]
  pub code: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CompanyListResponse {
  pub success: bool,
  #[serde(default)]
  pub companies: Option<Vec<CompanyItem>>,
  #[serde(default)]
  pub message: Option<String>,
}

// ==================== Tauri Commands ====================

#[tauri::command]
pub async fn bwbrowser_list_accounts(
  page: Option<i32>,
  page_size: Option<i32>,
  platform: Option<String>,
  keyword: Option<String>,
  owner_id: Option<i64>,
  company_id: Option<i64>,
  sort_by: Option<String>,
  sort_order: Option<String>,
  // 子账号设置弹窗专用：只返回「未挂主账号 OR 已挂到该主账号」且排除主账号自身的候选
  child_parent_filter: Option<i64>,
  // 子账号设置弹窗专用：只返回已挂到该主账号下的子账号
  child_parent_only: Option<i64>,
) -> Result<BwbrowserAccountListResponse, String> {
  let result = BWBROWSER_AUTH
    .list_cloud_accounts(
      page.unwrap_or(1),
      page_size.unwrap_or(20),
      platform,
      keyword,
      owner_id,
      company_id,
      sort_by,
      sort_order,
      child_parent_filter,
      child_parent_only,
    )
    .await?;

  // 服务端已按普通员工、可管理小组、管理员三种范围完成 SQL 过滤和分页。
  Ok(result)
}

/// 💳 AdSense 历史值（2026-12-08）：编辑弹窗「选择已设置过的值」下拉数据源。
/// 服务端全公司去重返回，避免客户端分页列表凑不齐深页里的历史值。
#[tauri::command]
pub async fn bwbrowser_adsense_options(
  company_id: Option<i64>,
) -> Result<serde_json::Value, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;
  let mut form_data = format!(
    "action=adsense_options&username={}&password={}",
    urlencode(&username),
    urlencode(&password),
  );
  if let Some(cid) = company_id {
    form_data.push_str(&format!("&company_id={}", cid));
  }
  let resp = BWBROWSER_AUTH
    .http()
    .post(SIMPRINT_ACCOUNTS_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_body("adsense_options", &body)?;
  if !parsed["success"].as_bool().unwrap_or(false) {
    return Err(
      parsed["message"]
        .as_str()
        .unwrap_or("获取 AdSense 历史值失败")
        .to_string(),
    );
  }
  Ok(parsed)
}

/// 🔗 关联账号双向明细（2026-12-23）：关联视图展开面板数据源。
/// 服务端返回 parents（挂靠到谁）/ children（名下关联），权限口径与 list 一致。
#[tauri::command]
pub async fn bwbrowser_account_assocs(account_id: i64) -> Result<serde_json::Value, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;
  let form_data = format!(
    "action=assoc_view&username={}&password={}&account_id={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
  );
  let resp = BWBROWSER_AUTH
    .http()
    .post(SIMPRINT_ACCOUNTS_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_body("assoc_view", &body)?;
  if !parsed["success"].as_bool().unwrap_or(false) {
    return Err(
      parsed["message"]
        .as_str()
        .unwrap_or("获取关联账号失败")
        .to_string(),
    );
  }
  Ok(parsed)
}

/// Crosswalk account → its reused local profile → last saved health verdict,
/// for every account the caller can see. Backs the green/yellow dots.
#[tauri::command]
pub async fn bwbrowser_get_account_health_states() -> Result<serde_json::Value, String> {
  let health = crate::cookie_health::profile_health_map();
  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().unwrap_or_default();

  // 轻量账号名映射（2026-11-14 性能优化）：改调 action=account_names（只拉 id/name/platform，
  // 几 KB），替代原先内部重复拉取全量 list(1,500)（193KB + 全字段），点开页面显著提速。
  // 注意：account_names 定义在 bwbrowser_sync.php（BWBROWSER_API_URL），不是 accounts.php
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;
  let form_data = format!(
    "action=account_names&username={}&password={}",
    urlencode(&username),
    urlencode(&password),
  );
  let resp = BWBROWSER_AUTH
    .http()
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_body("account_names", &body)?;
  if !parsed["success"].as_bool().unwrap_or(false) {
    return Err(
      parsed["message"]
        .as_str()
        .unwrap_or("获取账号名映射失败")
        .to_string(),
    );
  }

  let mut views = Vec::new();
  if let Some(accounts) = parsed["accounts"].as_array() {
    for a in accounts {
      let account_id = a["id"].as_i64().unwrap_or(0);
      let account_name = a["account_name"].as_str().unwrap_or("");
      if account_id <= 0 {
        continue;
      }
      let profile_name = account_profile_name(account_name, account_id);
      let record = profiles
        .iter()
        .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
        .and_then(|p| health.get(&p.id.to_string()));
      let (status, message, checked_at) = match record {
        Some(r) => (
          crate::cookie_health::health_status_str(&r.status).to_string(),
          r.message.clone(),
          r.checked_at,
        ),
        None => ("unknown".to_string(), "未检测".to_string(), 0),
      };
      views.push(serde_json::json!({
        "account_id": account_id,
        "platform": a["platform"].as_str().unwrap_or(""),
        "status": status,
        "message": message,
        "checked_at": checked_at,
      }));
    }
  }
  Ok(serde_json::Value::Array(views))
}

/// Manually run a fresh cookie-health probe for one account's local profile
/// and persist it. Manager/super-admin only.
#[tauri::command]
pub async fn bwbrowser_check_account_cookie_health(
  account_id: i64,
  account_name: String,
) -> Result<serde_json::Value, String> {
  if !BWBROWSER_AUTH.is_manager_role() {
    return Err(serde_json::json!({ "code": "PERMISSION_DENIED" }).to_string());
  }
  let now = crate::proxy_manager::now_secs();
  let profile_name = account_profile_name(&account_name, account_id);
  let pm = crate::profile::manager::ProfileManager::instance();
  let profile = pm.list_profiles().ok().and_then(|ps| {
    ps.into_iter()
      .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
  });
  let Some(profile) = profile else {
    return Ok(serde_json::json!({
      "account_id": account_id,
      "status": "unknown",
      "message": "本地未找到该账号环境（尚未打开过），无法检测",
      "checked_at": now,
    }));
  };

  let profile_id = profile.id.to_string();
  log_bwbrowser(
    "cookie_health",
    &format!("手动检测账号 {account_id} → profile {profile_id}"),
  );
  let results = crate::cookie_health::check_profile_health(&profile_id, true).await;
  let (status, message, checked_at) = match crate::cookie_health::best_health(&results, now) {
    Some(record) => (
      crate::cookie_health::health_status_str(&record.status).to_string(),
      record.message,
      record.checked_at,
    ),
    None => (
      "unknown".to_string(),
      "本地无 Cookie，未检测到有效会话".to_string(),
      now,
    ),
  };
  Ok(serde_json::json!({
    "account_id": account_id,
    "status": status,
    "message": message,
    "checked_at": checked_at,
  }))
}

#[tauri::command]
pub async fn bwbrowser_get_account_summary(
  owner_id: Option<i64>,
  company_id: Option<i64>,
) -> Result<BwbrowserAccountSummaryResponse, String> {
  let mut result = BWBROWSER_AUTH
    .get_account_summary(owner_id, company_id)
    .await?;

  // 权限过滤：普通成员只能看到自己的 owner 统计
  if !BWBROWSER_AUTH.is_manager_role() {
    if let Some(uid) = BWBROWSER_AUTH.get_user_id() {
      if let Some(ref mut owners) = result.owners {
        owners.retain(|o| o.owner_id == uid);
      }
    }
  }

  Ok(result)
}

/// 归属人 → 名下云端账号 → 本地 profile 的映射。归属关系以云端账号的
/// owner_id 为准（账号在云端设置归属人）；本地 profile 按
/// account_profile_name 命名约定对应，账号首次启动时才会创建。
/// 供扩展「分配给用户」按云端用户解析可分配的浏览器。
#[tauri::command]
pub async fn bwbrowser_get_owner_profile_map() -> Result<serde_json::Value, String> {
  let list = BWBROWSER_AUTH
    .list_cloud_accounts(1, 500, None, None, None, None, None, None, None, None)
    .await?;
  let accounts = list.accounts.unwrap_or_default();

  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().unwrap_or_default();

  let mut owners: std::collections::BTreeMap<i64, serde_json::Value> =
    std::collections::BTreeMap::new();
  for a in &accounts {
    let owner_id = a.owner_id.unwrap_or(0);
    let entry = owners.entry(owner_id).or_insert_with(
      || serde_json::json!({ "owner_id": owner_id, "accounts": 0, "profile_ids": [] }),
    );
    entry["accounts"] = serde_json::json!(entry["accounts"].as_i64().unwrap_or(0) + 1);
    let profile_name = account_profile_name(&a.account_name, a.id);
    if let Some(profile) = profiles
      .iter()
      .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
    {
      if let Some(ids) = entry["profile_ids"].as_array_mut() {
        ids.push(serde_json::json!(profile.id.to_string()));
      }
    }
  }

  Ok(serde_json::json!({ "owners": owners.values().collect::<Vec<_>>() }))
}

/// 归属人名下账号对应的本地 profile id（按 account_profile_name 命名约定
/// 匹配，账号首次启动后才有）。供「分配给用户」的自动装/卸解析目标。
pub(crate) async fn owner_profile_ids(owner_id: i64) -> Result<Vec<String>, String> {
  let list = BWBROWSER_AUTH
    .list_cloud_accounts(
      1,
      500,
      None,
      None,
      Some(owner_id),
      None,
      None,
      None,
      None,
      None,
    )
    .await?;
  let accounts = list.accounts.unwrap_or_default();
  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().unwrap_or_default();
  Ok(
    accounts
      .iter()
      .filter_map(|a| {
        let name = account_profile_name(&a.account_name, a.id);
        profiles
          .iter()
          .find(|p| p.name.to_lowercase() == name.to_lowercase())
          .map(|p| p.id.to_string())
      })
      .collect(),
  )
}

#[tauri::command]
pub async fn bwbrowser_list_cloud_users(
  company_id: Option<i64>,
) -> Result<CloudUserListResponse, String> {
  // 用户范围由服务端按可管理小组过滤，供归属人筛选使用。
  BWBROWSER_AUTH.list_cloud_users(company_id).await
}

#[tauri::command]
pub async fn bwbrowser_list_companies() -> Result<CompanyListResponse, String> {
  BWBROWSER_AUTH.list_cloud_companies().await
}

/// 保存用户级云端设置 KV（如 SRC-IP 映射表）。按登录用户隔离，换电脑登录后可读回。
pub(crate) async fn save_user_setting_impl(setting_key: &str, data: &str) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=save_user_setting&username={}&password={}&setting_key={}&data={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(setting_key),
    urlencode(data)
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {}", e))?;

  let status = resp.status();
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_api_response("save_user_setting", status, &body)?;
  if !parsed
    .get("success")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
  {
    let msg = parsed
      .get("message")
      .and_then(|v| v.as_str())
      .unwrap_or("保存设置失败")
      .to_string();
    return Err(msg);
  }
  Ok(())
}

/// 读取用户级云端设置 KV。未保存过时返回 None。
pub(crate) async fn get_user_setting_impl(setting_key: &str) -> Result<Option<String>, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=get_user_setting&username={}&password={}&setting_key={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(setting_key)
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {}", e))?;

  let status = resp.status();
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_api_response("get_user_setting", status, &body)?;
  if !parsed
    .get("success")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
  {
    let msg = parsed
      .get("message")
      .and_then(|v| v.as_str())
      .unwrap_or("读取设置失败")
      .to_string();
    return Err(msg);
  }
  Ok(
    parsed
      .get("data")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string()),
  )
}

#[tauri::command]
pub async fn bwbrowser_save_user_setting(setting_key: String, data: String) -> Result<(), String> {
  save_user_setting_impl(&setting_key, &data).await
}

#[tauri::command]
pub async fn bwbrowser_get_user_setting(setting_key: String) -> Result<Option<String>, String> {
  get_user_setting_impl(&setting_key).await
}

/// 读取公司级云端设置 KV（全公司共享一份，登录用户均可读）。
#[tauri::command]
pub async fn bwbrowser_get_company_setting(setting_key: String) -> Result<Option<String>, String> {
  Ok(
    company_setting_get(&setting_key)
      .await?
      .map(|(data, _)| data),
  )
}

/// 保存公司级云端设置 KV（仅管理员/经理可写，服务端校验）。
#[tauri::command]
pub async fn bwbrowser_save_company_setting(
  setting_key: String,
  data: String,
) -> Result<(), String> {
  company_setting_save(&setting_key, &data).await
}

/// 公司级云端设置 KV(管理员写、同公司成员读)。需要服务端
/// bwbrowser_sync.php 打上 save_company_setting/get_company_setting 补丁
/// (见 .scratch/company_setting_patch.php);旧服务端返回「未知 action」,
/// 调用方按错误降级即可。
pub(crate) async fn company_setting_save(key: &str, data: &str) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=save_company_setting&username={}&password={}&setting_key={}&data={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(key),
    urlencode(data)
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {}", e))?;

  let status = resp.status();
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_api_response("save_company_setting", status, &body)?;
  if !parsed
    .get("success")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
  {
    let msg = parsed
      .get("message")
      .and_then(|v| v.as_str())
      .unwrap_or("保存公司设置失败")
      .to_string();
    return Err(msg);
  }
  Ok(())
}

/// 读公司级设置。返回 (内容, 服务端 updated_at);远端未写过时返回 None。
pub(crate) async fn company_setting_get(
  key: &str,
) -> Result<Option<(String, Option<String>)>, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=get_company_setting&username={}&password={}&setting_key={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(key)
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {}", e))?;

  let status = resp.status();
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_api_response("get_company_setting", status, &body)?;
  if !parsed
    .get("success")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
  {
    let msg = parsed
      .get("message")
      .and_then(|v| v.as_str())
      .unwrap_or("读取公司设置失败")
      .to_string();
    return Err(msg);
  }
  let data = parsed
    .get("data")
    .and_then(|v| v.as_str())
    .map(|s| s.to_string());
  Ok(data.map(|d| {
    (
      d,
      parsed
        .get("updated_at")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string()),
    )
  }))
}

/// 列出本公司云端扩展库（真源）：全部已上传的插件包 meta（extmeta_*）。
/// 扩展管理页以此为准（「只显示云端」）；本机包只是缓存/分发副本。
/// 需要服务端 list_company_extensions action（bwbrowser_sync.php）。
pub(crate) async fn company_list_extensions() -> Result<Vec<serde_json::Value>, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=list_company_extensions&username={}&password={}",
    urlencode(&username),
    urlencode(&password)
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {}", e))?;

  let status = resp.status();
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_api_response("list_company_extensions", status, &body)?;
  if !parsed
    .get("success")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
  {
    let msg = parsed
      .get("message")
      .and_then(|v| v.as_str())
      .unwrap_or("读取云端扩展库失败")
      .to_string();
    return Err(msg);
  }
  Ok(
    parsed
      .get("extensions")
      .and_then(|v| v.as_array())
      .cloned()
      .unwrap_or_default(),
  )
}

/// 删除公司级设置(KV)。`by_prefix` 为 true 时按前缀删除其下所有 key
/// (插件分块 `extfile_<id>_0..N` 用一次请求清完)。需要服务端
/// delete_company_setting 补丁(见 .scratch/company_setting_delete_patch.php)。
pub(crate) async fn company_setting_delete(key: &str, by_prefix: bool) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=delete_company_setting&username={}&password={}&setting_key={}&prefix={}",
    urlencode(&username),
    urlencode(&password),
    urlencode(key),
    if by_prefix { "1" } else { "0" }
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {}", e))?;

  let status = resp.status();
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let parsed: serde_json::Value = parse_api_response("delete_company_setting", status, &body)?;
  if !parsed
    .get("success")
    .and_then(|v| v.as_bool())
    .unwrap_or(false)
  {
    let msg = parsed
      .get("message")
      .and_then(|v| v.as_str())
      .unwrap_or("删除公司设置失败")
      .to_string();
    return Err(msg);
  }
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_get_account_detail(account_id: i64) -> Result<BwbrowserAccount, String> {
  BWBROWSER_AUTH.get_account_detail(account_id).await
}

/// 后台代理有效性检测 + 时区解析 + 回写本地/云端代理。
/// 由 bwbrowser_update_account_proxy 异步 spawn 调用，不阻塞保存与 UI。
async fn resolve_and_sync_proxy_geo(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
  proxy_node: String,
  host: String,
  port: i64,
  proxy_type: String,
  settings: crate::browser::ProxySettings,
) {
  if host.is_empty() {
    return;
  }
  // Cloud-only: directly use the proxy_node settings for validity check.
  let geo_info: ProxyGeoInfo = async {
    let check_id = format!("{}{}", crate::cloud_proxy_manager::NODE_PREFIX, proxy_node);
    log_bwbrowser(
      "update_account_proxy:bg",
      "  → 直接检测代理出口 IP 时区（cloud-only）",
    );
    match crate::proxy_manager::PROXY_MANAGER
      .check_proxy_validity(&check_id, &settings)
      .await
    {
      Ok(result) if result.is_valid && !result.ip.is_empty() => {
        log_bwbrowser(
          "update_account_proxy:bg",
          &format!(
            "  ✓ 代理可用: IP={}, country={}",
            result.ip,
            result.country.as_deref().unwrap_or("")
          ),
        );
        if let Some(exit_geo) = resolve_timezone_online(&result.ip).await {
          log_bwbrowser(
            "update_account_proxy:bg",
            &format!(
              "  ✓ 代理出口 IP 时区（在线）: exit_ip={}, timezone={}",
              result.ip, exit_geo.timezone
            ),
          );
          return exit_geo;
        }
        if let Some(tz) = result.timezone {
          log_bwbrowser(
            "update_account_proxy:bg",
            &format!(
              "  ✓ 代理出口 IP 时区（MaxMind）: exit_ip={}, timezone={}",
              result.ip, tz
            ),
          );
          return ProxyGeoInfo {
            timezone: tz,
            language: "en-US".to_string(),
            latitude: None,
            longitude: None,
          };
        }
      }
      Ok(result) => {
        log_bwbrowser_error(
          "update_account_proxy:bg",
          &format!(
            "  ⚠ 代理检测无效: valid={}, ip={}",
            result.is_valid, result.ip
          ),
        );
      }
      Err(e) => {
        log_bwbrowser_error(
          "update_account_proxy:bg",
          &format!("  ⚠ 代理连接检测失败: {}", e),
        );
      }
    }
    // 方案2：在线 API 查代理服务器 IP
    if let Some(g) = resolve_timezone_online(&host).await {
      log_bwbrowser(
        "update_account_proxy:bg",
        &format!(
          "  ✓ 回退: 在线 API 查代理服务器 IP 时区: host={}, timezone={}",
          host, g.timezone
        ),
      );
      return g;
    }
    // 方案3：本地 MaxMind 数据库兜底
    match crate::geolocation::get_geolocation(&host) {
      Ok(geo) => ProxyGeoInfo {
        timezone: geo.timezone.clone(),
        language: geo.locale.language.clone(),
        latitude: Some(geo.latitude),
        longitude: Some(geo.longitude),
      },
      Err(e) => {
        log_bwbrowser_error(
          "update_account_proxy:bg",
          &format!("  ✗ 代理时区解析失败: host={}, err={}", host, e),
        );
        ProxyGeoInfo {
          timezone: "America/Los_Angeles".to_string(),
          language: "en-US".to_string(),
          latitude: None,
          longitude: None,
        }
      }
    }
  }
  .await;
  log_bwbrowser(
    "update_account_proxy:bg",
    &format!(
      "  ✓ 代理时区解析: host={}, timezone={}, language={}",
      host, geo_info.timezone, geo_info.language
    ),
  );

  // 更新本地代理的 geo_timezone（启动时 resolve_geo_from_proxy 优先读本地）
  let all_local = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  for local_p in &all_local {
    if local_p.proxy_settings.host == host {
      crate::proxy_manager::PROXY_MANAGER
        .update_proxy_geo(&local_p.id, Some(geo_info.timezone.clone()));
      log_bwbrowser(
        "update_account_proxy:bg",
        &format!(
          "  ✓ 本地代理时区已更新: id={}, timezone={}",
          local_p.id, geo_info.timezone
        ),
      );
      break;
    }
  }

  // 尝试同步到服务器代理表
  if let Ok(cloud_proxies) = BWBROWSER_AUTH.list_cloud_proxies(None).await {
    let matching = cloud_proxies.iter().find(|p| p.host == host);
    if let Some(cp) = matching {
      log_bwbrowser(
        "update_account_proxy:bg",
        &format!(
          "  → 回传时区到云端代理: cloud_id={}, timezone={}",
          cp.proxy_id, geo_info.timezone
        ),
      );
      match BWBROWSER_AUTH
        .sync_cloud_proxy(
          Some(cp.proxy_id),
          &cp.proxy_name.clone().unwrap_or_default(),
          &cp.proxy_type,
          &cp.host,
          cp.port,
          cp.username.as_deref(),
          cp.password.as_deref(),
          cp.country.as_deref(),
          cp.city.as_deref(),
          Some(&geo_info.timezone),
          cp.protocol_config.as_deref(),
          None,
        )
        .await
      {
        Ok(_) => {
          log_bwbrowser(
            "update_account_proxy:bg",
            &format!("  ✓ 时区已回传到服务器: timezone={}", geo_info.timezone),
          );
        }
        Err(e) => {
          log_bwbrowser(
            "update_account_proxy:bg",
            &format!("  ⚠ 时区回传失败（不影响本地使用）: {}", e),
          );
        }
      }
    } else {
      let proxy_name = format!("云_{}", proxy_node);
      log_bwbrowser(
        "update_account_proxy:bg",
        &format!(
          "  → 云端无此代理，新建并回传时区: host={}, timezone={}",
          host, geo_info.timezone
        ),
      );
      match BWBROWSER_AUTH
        .sync_cloud_proxy(
          None,
          &proxy_name,
          &proxy_type,
          &host,
          port,
          None,
          None,
          None,
          None,
          Some(&geo_info.timezone),
          None,
          None,
        )
        .await
      {
        Ok(cloud_id) => {
          log_bwbrowser(
            "update_account_proxy:bg",
            &format!(
              "  ✓ 代理已创建并回传时区: cloud_id={}, timezone={}",
              cloud_id, geo_info.timezone
            ),
          );
        }
        Err(e) => {
          log_bwbrowser(
            "update_account_proxy:bg",
            &format!("  ⚠ 代理创建/时区回传失败（不影响本地使用）: {}", e),
          );
        }
      }
    }
  }
  _ = account_name; // 保留字段，便于日志/后续扩展

  // 后台完成后通知前端刷新
  let _ = app_handle.emit(
    "proxy-geo-updated",
    serde_json::json!({
      "account_id": account_id,
      "proxy_node": proxy_node,
      "timezone": geo_info.timezone,
      "language": geo_info.language,
    }),
  );
  log_bwbrowser(
    "update_account_proxy:bg",
    "  ✓ 后台时区解析完成，已通知前端",
  );
}

/// 节点使用统计（设置代理弹窗）：每条云端代理被哪些云端账号使用
#[tauri::command]
pub async fn bwbrowser_list_proxy_usage(
  company_id: Option<i64>,
) -> Result<Vec<BwbrowserProxyUsageItem>, String> {
  BWBROWSER_AUTH.list_proxy_usage(company_id).await
}

#[tauri::command]
pub async fn bwbrowser_update_account_proxy(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
  proxy_node: String,
  company_id: Option<i64>,
) -> Result<serde_json::Value, String> {
  log_bwbrowser(
    "update_account_proxy",
    &format!(
      "====== 开始设置代理 ======\n  account_id={}\n  proxy_node={} (len={})\n  proxy_node 前缀={}",
      account_id,
      proxy_node,
      proxy_node.len(),
      trunc(&proxy_node, 20)
    ),
  );

  // Step 1: 更新云端账号代理
  log_bwbrowser("update_account_proxy", "Step 1: 更新云端账号代理...");
  BWBROWSER_AUTH
    .update_account_proxy(account_id, &proxy_node, company_id)
    .await?;
  log_bwbrowser("update_account_proxy", "  ✓ 云端代理更新成功");

  // Step 2: 同步更新本地 profile 的 proxy_id（直接用前端传入的 account_name）
  let new_proxy_id = format!("{}{}", crate::cloud_proxy_manager::NODE_PREFIX, proxy_node);
  log_bwbrowser(
    "update_account_proxy",
    &format!("Step 2: 同步本地 profile proxy_id={}", new_proxy_id),
  );

  {
    let profile_name = account_profile_name(&account_name, account_id);
    log_bwbrowser(
      "update_account_proxy",
      &format!("  account_name+id={}", profile_name),
    );

    let pm = crate::profile::manager::ProfileManager::instance();
    let profiles = pm.list_profiles().unwrap_or_default();
    log_bwbrowser(
      "update_account_proxy",
      &format!(
        "  本地 profile 总数={}, 查找 name={} (大小写不敏感)",
        profiles.len(),
        profile_name
      ),
    );

    let all_names: Vec<&str> = profiles.iter().map(|p| p.name.as_str()).collect();
    log_bwbrowser(
      "update_account_proxy",
      &format!("  所有 profile 名称: {:?}", all_names),
    );

    let matching_profiles: Vec<_> = profiles
      .into_iter()
      .filter(|p| p.name.to_lowercase() == profile_name.to_lowercase())
      .collect();
    let matching_profiles_was_empty = matching_profiles.is_empty();

    log_bwbrowser(
      "update_account_proxy",
      &format!("  匹配到 {} 个同名 profile", matching_profiles.len()),
    );

    for profile in &matching_profiles {
      let profile_id = profile.id.to_string();
      let old_proxy_id = profile.proxy_id.clone();
      log_bwbrowser(
        "update_account_proxy",
        &format!(
          "  更新 profile: id={}, name={}, 当前 proxy_id={:?}",
          profile_id, profile.name, old_proxy_id
        ),
      );

      match pm
        .update_profile_proxy(app_handle.clone(), &profile_id, Some(new_proxy_id.clone()))
        .await
      {
        Ok(updated) => {
          log_bwbrowser(
            "update_account_proxy",
            &format!(
              "  update_profile_proxy Ok: id={}, proxy_id={:?} (之前={:?})",
              profile_id, updated.proxy_id, old_proxy_id
            ),
          );
        }
        Err(e) => {
          log_bwbrowser_error(
            "update_account_proxy",
            &format!("  更新 profile {} 失败: {}", profile_id, e),
          );
        }
      }
    }

    // 对每个匹配的 profile 直接写入 metadata.json 确保持久化
    for profile in &matching_profiles {
      let profile_id = profile.id.to_string();
      let profiles_dir = pm.get_profiles_dir();
      let metadata_path = profiles_dir.join(&profile_id).join("metadata.json");
      match std::fs::read_to_string(&metadata_path) {
        Ok(content) => {
          if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&content) {
            let current_pid = json
              .get("proxy_id")
              .and_then(|v| v.as_str())
              .map(|s| s.to_string());
            if current_pid.as_deref() != Some(new_proxy_id.as_str()) {
              log_bwbrowser(
                "update_account_proxy",
                &format!(
                  "  直接写入 metadata.json: id={}, old={:?}, new={:?}",
                  profile_id, current_pid, new_proxy_id
                ),
              );
              json["proxy_id"] = serde_json::Value::String(new_proxy_id.clone());
              json["vpn_id"] = serde_json::Value::Null;
              json["updated_at"] = serde_json::Value::Number(serde_json::Number::from(
                crate::proxy_manager::now_secs(),
              ));
              if let Ok(new_json) = serde_json::to_string_pretty(&json) {
                if let Err(e) = std::fs::write(&metadata_path, new_json.as_bytes()) {
                  log_bwbrowser_error("update_account_proxy", &format!("  写入失败: {}", e));
                } else {
                  log_bwbrowser("update_account_proxy", "  ✓ 直接写入成功");
                }
              }
            }
          }
        }
        Err(e) => {
          log_bwbrowser_error(
            "update_account_proxy",
            &format!("  读取 metadata.json 失败: {}", e),
          );
        }
      }
    }

    if matching_profiles_was_empty {
      log_bwbrowser(
        "update_account_proxy",
        &format!(
          "  ℹ 未找到匹配的本地 profile: name={}（正常，启动时会从云端拉取代理配置）",
          profile_name
        ),
      );
    }
  }

  // 设置代理成功后，解析代理主机 IP 的时区并同步到服务器
  // proxy_node 格式:
  // - VLESS/Trojan: 完整 URI（vless://... 或 trojan://...）
  // - HTTP/SOCKS5: type:host:port:user:pass 或旧格式 host:port:user:pass
  let (proxy_type, host, port): (String, String, i64) =
    if proxy_node.starts_with("vless://") || proxy_node.starts_with("trojan://") {
      let pt = if proxy_node.starts_with("vless://") {
        "vless"
      } else {
        "trojan"
      };
      let (h, p) = if proxy_node.starts_with("trojan://") {
        let parsed = crate::xray::parse_trojan_uri(&proxy_node).ok();
        (
          parsed
            .as_ref()
            .map(|p| p.config.address.clone())
            .unwrap_or_default(),
          parsed.as_ref().map(|p| p.config.port as i64).unwrap_or(0),
        )
      } else {
        let parsed = crate::xray::parse_vless_uri(&proxy_node).ok();
        (
          parsed
            .as_ref()
            .map(|p| p.config.address.clone())
            .unwrap_or_default(),
          parsed.as_ref().map(|p| p.config.port as i64).unwrap_or(0),
        )
      };
      (pt.to_string(), h, p)
    } else {
      let parts: Vec<&str> = proxy_node.split(':').collect();
      const KNOWN_TYPES: &[&str] = &["http", "socks5"];
      if parts.len() >= 2 {
        let first = parts[0].to_lowercase();
        if KNOWN_TYPES.contains(&first.as_str()) {
          (
            first,
            parts[1].to_string(),
            parts.get(2).and_then(|p| p.parse().ok()).unwrap_or(0),
          )
        } else {
          (
            "http".to_string(),
            parts[0].to_string(),
            parts.get(1).and_then(|p| p.parse().ok()).unwrap_or(0),
          )
        }
      } else {
        (String::new(), String::new(), 0)
      }
    };

  let settings = crate::cloud_proxy_manager::parse_proxy_node(&proxy_node).unwrap_or(
    crate::browser::ProxySettings {
      proxy_type: if proxy_type.is_empty() {
        "http".to_string()
      } else {
        proxy_type.clone()
      },
      host: host.clone(),
      port: port as u16,
      username: None,
      password: None,
      vless_uri: if proxy_node.starts_with("vless://") || proxy_node.starts_with("trojan://") {
        Some(proxy_node.clone())
      } else {
        None
      },
    },
  );

  if !host.is_empty() {
    // 快速保存：云端代理 + 本地 profile 已在上方持久化完成。
    // 耗时较长的代理有效性检测 + 时区解析放后台执行，避免阻塞 UI，
    // 用户可立即继续操作下一个账号；完成后通过 proxy-geo-updated 事件通知前端。
    let app_handle = app_handle.clone();
    let account_name = account_name.clone();
    let proxy_node = proxy_node.clone();
    let host = host.clone();
    let settings = settings.clone();
    tauri::async_runtime::spawn(async move {
      resolve_and_sync_proxy_geo(
        app_handle,
        account_id,
        account_name,
        proxy_node,
        host,
        port,
        proxy_type,
        settings,
      )
      .await;
    });
    return Ok(serde_json::json!({
      "success": true,
      "geo_pending": true,
      "timezone": null,
      "language": null,
    }));
  }

  Ok(serde_json::json!({ "success": true }))
}

// ========== list_cloud_users 方法实现 ==========

impl BwbrowserAuthManager {
  /// 获取云端用户列表（含钉钉考勤状态）
  pub async fn list_cloud_users(
    &self,
    company_id: Option<i64>,
  ) -> Result<CloudUserListResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser("list_users", &format!("→ 请求用户列表: user={}", username));

    let mut form_data = format!(
      "action=list_users&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let mut last_err: Option<String> = None;
    for url in SIMPRINT_ACCOUNTS_URLS {
      let resp = match self
        .client
        .post(*url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_data.clone())
        .send()
        .await
      {
        Ok(r) => r,
        Err(e) => {
          last_err = Some(format!("网络请求失败 ({}): {}", url, e));
          continue;
        }
      };

      let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
          last_err = Some(format!("读取响应失败 ({}): {}", url, e));
          continue;
        }
      };

      log_bwbrowser("list_users", &format!("  响应: {}", body));

      match serde_json::from_str::<CloudUserListResponse>(&body) {
        Ok(result) => {
          if !result.success {
            let msg = result
              .message
              .clone()
              .unwrap_or_else(|| "获取用户列表失败".to_string());
            return Err(msg);
          }
          return Ok(result);
        }
        Err(e) => {
          last_err = Some(format!("解析响应失败 ({}): {}", url, e));
          continue;
        }
      }
    }

    Err(last_err.unwrap_or_else(|| "所有服务器均请求失败".to_string()))
  }

  /// 获取公司列表（仅超级管理员可用）
  pub async fn list_cloud_companies(&self) -> Result<CompanyListResponse, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "list_companies",
      &format!("→ 请求公司列表: user={}", username),
    );

    let form_data = format!(
      "action=list_companies&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    log_bwbrowser(
      "list_companies",
      &format!("← 响应状态: {}, 长度: {} bytes", status, body.len()),
    );

    let result: CompanyListResponse = parse_body("list_companies", &body)?;

    if !result.success {
      let msg = result
        .message
        .clone()
        .unwrap_or_else(|| "获取公司列表失败".to_string());
      return Err(msg);
    }

    log_bwbrowser(
      "list_companies",
      &format!(
        "✓ 获取成功，共 {} 家公司",
        result.companies.as_ref().map(|c| c.len()).unwrap_or(0)
      ),
    );

    Ok(result)
  }

  /// 设置云端账号的代理节点
  pub async fn update_account_proxy(
    &self,
    account_id: i64,
    proxy_node: &str,
    company_id: Option<i64>,
  ) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "update_account_proxy",
      &format!(
        "→ 设置账号代理: account_id={}, proxy={}, company_id={:?}",
        account_id, proxy_node, company_id
      ),
    );

    // 先确保 proxy_node 列为 TEXT 类型（兼容旧库 VARCHAR 限制）
    let alter_form = format!(
      "action=ensure_proxy_text&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    for url in SIMPRINT_ACCOUNTS_URLS {
      let _ = self
        .client
        .post(*url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(alter_form.clone())
        .send()
        .await;
    }

    let mut form_data = format!(
      "action=update_proxy&username={}&password={}&account_id={}&proxy_node={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      urlencode(proxy_node)
    );
    // 超管指定账号所在公司（服务端仅超管放行；不传则用登录账号自身公司）
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let mut last_err: Option<String> = None;
    for url in SIMPRINT_ACCOUNTS_URLS {
      let resp = match self
        .client
        .post(*url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_data.clone())
        .send()
        .await
      {
        Ok(r) => r,
        Err(e) => {
          last_err = Some(format!("网络请求失败 ({}): {}", url, e));
          continue;
        }
      };

      let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
          last_err = Some(format!("读取响应失败 ({}): {}", url, e));
          continue;
        }
      };

      log_bwbrowser("update_account_proxy", &format!("  响应: {}", body));

      // 解析响应，success 或 code === 1 都算成功
      #[derive(Deserialize)]
      struct UpdateProxyResponse {
        success: Option<bool>,
        code: Option<i32>,
        message: Option<String>,
      }

      match serde_json::from_str::<UpdateProxyResponse>(&body) {
        Ok(result) => {
          let is_success = result.success.unwrap_or(false) || result.code == Some(1);
          if !is_success {
            let msg = result
              .message
              .clone()
              .unwrap_or_else(|| "设置代理失败".to_string());
            return Err(msg);
          }
          log_bwbrowser("update_account_proxy", "  ✓ 设置成功");
          return Ok(());
        }
        Err(e) => {
          last_err = Some(format!("解析响应失败 ({}): {}", url, e));
          continue;
        }
      }
    }

    Err(last_err.unwrap_or_else(|| "所有服务器均请求失败".to_string()))
  }

  /// 节点使用统计：每条代理节点被哪些云端账号使用（设置代理弹窗展示）
  pub async fn list_proxy_usage(
    &self,
    company_id: Option<i64>,
  ) -> Result<Vec<BwbrowserProxyUsageItem>, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let mut form_data = format!(
      "action=list_proxy_usage&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let mut last_err: Option<String> = None;
    for url in SIMPRINT_ACCOUNTS_URLS {
      let resp = match self
        .client
        .post(*url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_data.clone())
        .send()
        .await
      {
        Ok(r) => r,
        Err(e) => {
          last_err = Some(format!("网络请求失败 ({}): {}", url, e));
          continue;
        }
      };

      let body = match resp.text().await {
        Ok(b) => b,
        Err(e) => {
          last_err = Some(format!("读取响应失败 ({}): {}", url, e));
          continue;
        }
      };

      #[derive(Deserialize)]
      struct UsageResponse {
        success: Option<bool>,
        usage: Option<Vec<BwbrowserProxyUsageItem>>,
        message: Option<String>,
      }

      match serde_json::from_str::<UsageResponse>(&body) {
        Ok(result) => {
          if result.success == Some(true) {
            return Ok(result.usage.unwrap_or_default());
          }
          last_err = Some(
            result
              .message
              .clone()
              .unwrap_or_else(|| "获取节点使用统计失败".to_string()),
          );
        }
        Err(e) => {
          last_err = Some(format!("解析响应失败 ({}): {}", url, e));
        }
      }
    }

    Err(last_err.unwrap_or_else(|| "所有服务器均请求失败".to_string()))
  }
}

// ========== 代理格式转换 ==========

use crate::browser::ProxySettings;

/// 将 Bwbrowser 代理转换为 Bwbrowser ProxySettings
pub fn bwbrowser_to_proxy_settings(sp: &BwbrowserProxy) -> ProxySettings {
  // 处理 VLESS/Trojan 等高级协议的 protocol_config
  let vless_uri = if sp.proxy_type == "vless" || sp.proxy_type == "trojan" || sp.proxy_type == "ss"
  {
    if let Some(pc) = &sp.protocol_config {
      let pc_trimmed = pc.trim();
      // 先尝试当作 JSON 解析
      if let Ok(config) = serde_json::from_str::<serde_json::Value>(pc_trimmed) {
        let key = if sp.proxy_type == "vless" {
          "vless_url"
        } else if sp.proxy_type == "trojan" {
          "trojan_url"
        } else {
          "ss_url"
        };
        let extracted = config
          .get(key)
          .and_then(|v| v.as_str())
          .map(|s| s.to_string());
        if extracted.is_none() {
          log_bwbrowser_error(
            "bwbrowser_to_proxy_settings",
            &format!(
              "  ⚠ JSON protocol_config 缺少 key={}: {}",
              key,
              trunc(pc_trimmed, 200)
            ),
          );
        }
        extracted
      } else {
        // 不是 JSON，直接当作原始 URI 使用
        let prefix = format!("{}://", sp.proxy_type);
        if pc_trimmed.starts_with(&prefix) {
          Some(pc_trimmed.to_string())
        } else {
          // 尝试不区分大小写
          if pc_trimmed
            .to_lowercase()
            .starts_with(&prefix.to_lowercase())
          {
            Some(pc_trimmed.to_string())
          } else {
            log_bwbrowser_error(
              "bwbrowser_to_proxy_settings",
              &format!(
                "  ⚠ protocol_config 不以 {} 开头: {}",
                prefix,
                trunc(pc_trimmed, 200)
              ),
            );
            None
          }
        }
      }
    } else {
      log_bwbrowser_error(
        "bwbrowser_to_proxy_settings",
        &format!(
          "  ⚠ {} 代理缺少 protocol_config 字段, proxy_id={}",
          sp.proxy_type, sp.proxy_id
        ),
      );
      None
    }
  } else {
    None
  };

  ProxySettings {
    proxy_type: sp.proxy_type.clone(),
    host: sp.host.clone(),
    port: sp.port as u16,
    username: sp.username.clone(),
    password: sp.password.clone(),
    vless_uri,
  }
}

/// 同步结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncResult {
  pub cloud_total: usize,
  pub created: usize,
  pub skipped: usize,
  pub removed: usize,
}

/// 前端使用的代理数据结构
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BwbrowserProxyItem {
  pub id: String,         // "bwbrowser_{proxy_id}"
  pub name: String,       // 代理名称
  pub proxy_type: String, // 协议类型
  pub host: String,
  pub port: u16,
  pub username: Option<String>,
  pub password: Option<String>,
  pub vless_uri: Option<String>,
  pub country: Option<String>,
  pub city: Option<String>,
  pub provider: Option<String>,
  pub is_cloud_managed: bool,
  #[serde(default)]
  pub user_name: Option<String>,
  #[serde(default)]
  pub deleted_at: Option<String>,
}

impl BwbrowserProxyItem {
  fn from_bwbrowser(sp: &BwbrowserProxy) -> Self {
    let settings = bwbrowser_to_proxy_settings(sp);
    Self {
      id: format!("bwbrowser_{}", sp.proxy_id),
      name: sp
        .proxy_name
        .clone()
        .unwrap_or_else(|| format!("{}:{}", sp.host, sp.port)),
      proxy_type: settings.proxy_type,
      host: settings.host,
      port: settings.port,
      username: settings.username,
      password: settings.password,
      vless_uri: settings.vless_uri,
      country: sp.country.clone(),
      city: sp.city.clone(),
      provider: sp.provider.clone(),
      is_cloud_managed: true,
      user_name: sp.user_name.clone(),
      deleted_at: sp.deleted_at.clone(),
    }
  }
}

// ========== Tauri Commands - 代理同步 ==========

#[tauri::command]
pub async fn bwbrowser_list_proxies(
  company_id: Option<i64>,
) -> Result<Vec<BwbrowserProxyItem>, String> {
  let proxies = BWBROWSER_AUTH.list_cloud_proxies(company_id).await?;
  Ok(
    proxies
      .iter()
      .map(BwbrowserProxyItem::from_bwbrowser)
      .collect(),
  )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn bwbrowser_sync_proxy(
  proxy_id: Option<i64>,
  proxy_name: String,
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
  BWBROWSER_AUTH
    .sync_cloud_proxy(
      proxy_id,
      &proxy_name,
      &proxy_type,
      &host,
      port as i64,
      username.as_deref(),
      password.as_deref(),
      country.as_deref(),
      city.as_deref(),
      timezone.as_deref(),
      protocol_config.as_deref(),
      company_id,
    )
    .await
}

#[tauri::command]
pub async fn bwbrowser_delete_proxy(proxy_id: i64) -> Result<(), String> {
  BWBROWSER_AUTH.delete_cloud_proxy(proxy_id).await
}

/// 删除云端账号（软删除 → 服务器 PHP 账号管理页回收站）
#[tauri::command]
pub async fn bwbrowser_delete_account(
  account_id: i64,
  company_id: Option<i64>,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .delete_cloud_account(account_id, company_id)
    .await
}

/// 回收站：已删除代理列表
#[tauri::command]
pub async fn bwbrowser_list_deleted_proxies(
  company_id: Option<i64>,
) -> Result<Vec<BwbrowserProxyItem>, String> {
  let proxies = BWBROWSER_AUTH
    .list_deleted_cloud_proxies(company_id)
    .await?;
  Ok(
    proxies
      .iter()
      .map(BwbrowserProxyItem::from_bwbrowser)
      .collect(),
  )
}

/// 回收站：恢复代理
#[tauri::command]
pub async fn bwbrowser_restore_proxy(proxy_id: i64) -> Result<(), String> {
  BWBROWSER_AUTH.restore_cloud_proxy(proxy_id).await
}

/// 回收站：彻底删除单个代理
#[tauri::command]
pub async fn bwbrowser_purge_proxy(proxy_id: i64) -> Result<(), String> {
  BWBROWSER_AUTH.purge_cloud_proxy(proxy_id).await
}

/// 回收站：清空，返回彻底删除数量
#[tauri::command]
pub async fn bwbrowser_purge_all_proxies(company_id: Option<i64>) -> Result<usize, String> {
  BWBROWSER_AUTH.purge_all_cloud_proxies(company_id).await
}

/// 测试代理成功后自动回传探测到的国家/城市到云端
#[tauri::command]
pub async fn bwbrowser_sync_proxy_geo(
  proxy_id: i64,
  country: Option<String>,
  city: Option<String>,
  timezone: Option<String>,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .sync_proxy_geo(
      proxy_id,
      country.as_deref(),
      city.as_deref(),
      timezone.as_deref(),
    )
    .await
}

/// 批量同步云端代理到本地缓存（云端 → 本地）
/// 同步后本地代理与云端保持一致：新增的创建、已有的跳过、云端已删的清理本地
#[tauri::command]
pub async fn bwbrowser_sync_proxies_to_local(
  app_handle: tauri::AppHandle,
) -> Result<SyncResult, String> {
  let cloud_proxies = BWBROWSER_AUTH.list_cloud_proxies_force().await?;
  let local_proxies = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();

  let mut created = 0;
  let mut skipped = 0;
  let mut removed = 0;

  // 云端有、本地没有 → 创建
  for cp in &cloud_proxies {
    if cp.proxy_type == "vless" || cp.proxy_type == "trojan" || cp.proxy_type == "ss" {
      log_bwbrowser(
        "sync_proxies_to_local",
        &format!(
          "  高级协议代理: id={}, type={}, host={}, port={}, protocol_config={:?}",
          cp.proxy_id,
          cp.proxy_type,
          cp.host,
          cp.port,
          cp.protocol_config.as_deref().map(|s| trunc(s, 100))
        ),
      );
    }
    // 提取 URI（和 bwbrowser_to_proxy_settings 同逻辑），用于匹配和创建
    let settings = bwbrowser_to_proxy_settings(cp);
    let cp_uri_extracted = settings.vless_uri.as_deref().map(|s| s.trim().to_string());

    let name = cp
      .proxy_name
      .clone()
      .unwrap_or_else(|| format!("云_{}:{}", cp.host, cp.port));

    let exists = if cp.proxy_type == "vless" || cp.proxy_type == "trojan" || cp.proxy_type == "ss" {
      // 高级协议：先按 URI 匹配，匹配不到按 host:port 兜底
      // （本地旧格式代理可能缺 vless_uri，但有相同的 host:port）
      let by_uri = if cp_uri_extracted.is_some() {
        local_proxies.iter().any(|lp| {
          lp.proxy_settings.proxy_type == cp.proxy_type
            && lp.proxy_settings.vless_uri.as_deref() == cp_uri_extracted.as_deref()
        })
      } else {
        false
      };
      by_uri
        || local_proxies.iter().any(|lp| {
          lp.proxy_settings.proxy_type == cp.proxy_type
            && lp.proxy_settings.host == cp.host
            && lp.proxy_settings.port as i64 == cp.port
        })
        || local_proxies.iter().any(|lp| lp.name == name)
    } else {
      local_proxies.iter().any(|lp| {
        (lp.proxy_settings.host == cp.host && lp.proxy_settings.port as i64 == cp.port)
          || lp.name == name
      })
    };
    if !exists {
      // 本机 xray 无法解析的高级协议节点（如 VLESS security=tls 等非 reality）:
      // 仍按原始配置存入本地“仅显示”代理，保证它出现在设置代理下拉框，也不刷错误日志。
      if cp.proxy_type == "vless" || cp.proxy_type == "trojan" {
        let unparsable = match &cp_uri_extracted {
          Some(uri) => match cp.proxy_type.as_str() {
            "trojan" => crate::xray::parse_trojan_uri(uri).is_err(),
            _ => crate::xray::parse_vless_uri(uri).is_err(),
          },
          None => true,
        };
        if unparsable {
          match crate::proxy_manager::PROXY_MANAGER.insert_lenient_cloud_proxy(name, settings) {
            Ok(stored) => {
              log_bwbrowser(
                "sync_proxies",
                &format!(
                  "  ✓ 以原始配置存入本机不支持的{}节点(仅显示): {}:{} -> {}",
                  cp.proxy_type, cp.host, cp.port, stored.id
                ),
              );
              created += 1;
            }
            Err(e) => {
              log_bwbrowser_error(
                "sync_proxies",
                &format!("  ✗ 存入失败: {}:{} - {}", cp.host, cp.port, e),
              );
            }
          }
          continue;
        }
      }
      match crate::proxy_manager::PROXY_MANAGER.create_stored_proxy(&app_handle, name, settings) {
        Ok(mut stored) => {
          // 如果云端代理有时区信息，直接写入本地，省去重复解析
          if let Some(ref tz) = cp.timezone {
            if !tz.is_empty() {
              crate::proxy_manager::PROXY_MANAGER.update_proxy_geo(&stored.id, Some(tz.clone()));
              stored.geo_timezone = Some(tz.clone());
              log_bwbrowser(
                "sync_proxies",
                &format!(
                  "  ✓ 创建本地缓存: {} -> {} (timezone={} from cloud)",
                  cp.host, stored.id, tz
                ),
              );
            } else {
              log_bwbrowser(
                "sync_proxies",
                &format!("  ✓ 创建本地缓存: {} -> {}", cp.host, stored.id),
              );
            }
          } else {
            log_bwbrowser(
              "sync_proxies",
              &format!("  ✓ 创建本地缓存: {} -> {}", cp.host, stored.id),
            );
          }
          created += 1;
        }
        Err(e) => {
          log_bwbrowser_error(
            "sync_proxies",
            &format!("  ✗ 创建失败: {}:{} - {}", cp.host, cp.port, e),
          );
        }
      }
    } else {
      // 已存在的代理：补全缺失字段
      let local_match =
        if cp.proxy_type == "vless" || cp.proxy_type == "trojan" || cp.proxy_type == "ss" {
          // 先按 URI 匹配
          let by_uri = if cp_uri_extracted.is_some() {
            local_proxies.iter().find(|lp| {
              lp.proxy_settings.proxy_type == cp.proxy_type
                && lp.proxy_settings.vless_uri.as_deref() == cp_uri_extracted.as_deref()
            })
          } else {
            None
          };
          // 如果 URI 匹配不到，按 host:port 兜底（本地可能缺 vless_uri）
          by_uri.or_else(|| {
            local_proxies.iter().find(|lp| {
              lp.proxy_settings.proxy_type == cp.proxy_type
                && lp.proxy_settings.host == cp.host
                && lp.proxy_settings.port as i64 == cp.port
            })
          })
        } else {
          local_proxies.iter().find(|lp| {
            lp.proxy_settings.host == cp.host && lp.proxy_settings.port as i64 == cp.port
          })
        };
      if let Some(local) = local_match {
        let cloud_settings = bwbrowser_to_proxy_settings(cp);
        let local_settings = &local.proxy_settings;
        let needs_update = cloud_settings.proxy_type != local_settings.proxy_type
          || cloud_settings.host != local_settings.host
          || cloud_settings.port != local_settings.port
          || cloud_settings.username != local_settings.username
          || cloud_settings.password != local_settings.password
          || cloud_settings.vless_uri != local_settings.vless_uri;

        if needs_update {
          let _ = crate::proxy_manager::PROXY_MANAGER.update_stored_proxy(
            &app_handle,
            &local.id,
            cp.proxy_name.clone(),
            Some(cloud_settings),
          );
          log_bwbrowser(
            "sync_proxies",
            &format!(
              "  ✓ 覆盖更新本地代理: {} (host={}, port={})",
              local.id, cp.host, cp.port
            ),
          );
          created += 1;
        } else {
          let local_tz_empty = local.geo_timezone.as_ref().is_none_or(|tz| tz.is_empty());
          if local_tz_empty {
            if let Some(ref tz) = cp.timezone {
              if !tz.is_empty() {
                crate::proxy_manager::PROXY_MANAGER.update_proxy_geo(&local.id, Some(tz.clone()));
                log_bwbrowser(
                  "sync_proxies",
                  &format!("  ✓ 补全本地代理时区: {} -> {}", local.id, tz),
                );
              }
            }
          }
          skipped += 1;
        }
      } else {
        skipped += 1;
      }
    }
  }

  // 本地有、云端没有 → 删除本地缓存
  // 高级协议按 URI 匹配，普通协议按 host:port 匹配
  // 注意：如果云端 protocol_config 为空（服务器未更新字段），
  // 不要删除本地有 URI 的代理，避免丢失配置
  let cloud_keys: std::collections::HashSet<(String, i64)> = cloud_proxies
    .iter()
    .filter(|cp| !["vless", "trojan", "ss"].contains(&cp.proxy_type.as_str()))
    .map(|cp| (cp.host.clone(), cp.port))
    .collect();
  // 提取高级协议的 URI（和 bwbrowser_to_proxy_settings 同逻辑）
  let cloud_uris: std::collections::HashSet<String> = cloud_proxies
    .iter()
    .filter(|cp| ["vless", "trojan", "ss"].contains(&cp.proxy_type.as_str()))
    .filter_map(|cp| {
      let s = bwbrowser_to_proxy_settings(cp);
      s.vless_uri.map(|u| u.trim().to_string())
    })
    .filter(|s| !s.is_empty())
    .collect();
  let cloud_advanced_hostport: std::collections::HashSet<(String, i64)> = cloud_proxies
    .iter()
    .filter(|cp| ["vless", "trojan", "ss"].contains(&cp.proxy_type.as_str()))
    .map(|cp| (cp.host.clone(), cp.port))
    .collect();
  for lp in &local_proxies {
    let is_advanced = ["vless", "trojan", "ss"]
      .iter()
      .any(|t| lp.proxy_settings.proxy_type.eq_ignore_ascii_case(t));
    let should_delete = if is_advanced {
      let lp_uri = lp
        .proxy_settings
        .vless_uri
        .as_deref()
        .map(|s| s.trim().to_string());
      match lp_uri.as_deref() {
        None | Some("") => {
          let key = (
            lp.proxy_settings.host.clone(),
            lp.proxy_settings.port as i64,
          );
          !cloud_advanced_hostport.contains(&key)
        }
        Some(_uri) if cloud_uris.is_empty() => {
          let key = (
            lp.proxy_settings.host.clone(),
            lp.proxy_settings.port as i64,
          );
          !cloud_advanced_hostport.contains(&key)
        }
        Some(uri) => !cloud_uris.contains(uri),
      }
    } else {
      let key = (
        lp.proxy_settings.host.clone(),
        lp.proxy_settings.port as i64,
      );
      !cloud_keys.contains(&key)
    };
    if should_delete && lp.name.starts_with("云_") {
      if let Err(e) = crate::proxy_manager::PROXY_MANAGER.delete_stored_proxy(&app_handle, &lp.id) {
        log_bwbrowser_error(
          "sync_proxies",
          &format!("  ✗ 删除本地缓存失败: {} - {}", lp.id, e),
        );
      } else {
        log_bwbrowser("sync_proxies", &format!("  ✓ 删除本地缓存: {}", lp.id));
        removed += 1;
      }
    }
  }

  log_bwbrowser(
    "sync_proxies",
    &format!(
      "✓ 同步完成: 云端={}, 新建={}, 跳过={}, 清理={}",
      cloud_proxies.len(),
      created,
      skipped,
      removed
    ),
  );

  Ok(SyncResult {
    cloud_total: cloud_proxies.len(),
    created,
    skipped,
    removed,
  })
}

// ========== 代理双向同步 ==========

/// 将云端代理导入到本地存储（云端 → 本地）
#[tauri::command]
pub async fn bwbrowser_pull_proxy_to_local(
  app_handle: tauri::AppHandle,
  proxy_id: i64,
) -> Result<String, String> {
  let proxies = BWBROWSER_AUTH.list_cloud_proxies(None).await?;
  let proxy = proxies
    .iter()
    .find(|p| p.proxy_id == proxy_id)
    .ok_or_else(|| "云端代理不存在".to_string())?;

  let settings = bwbrowser_to_proxy_settings(proxy);
  let name = proxy
    .proxy_name
    .clone()
    .unwrap_or_else(|| format!("云_{}:{}", proxy.host, proxy.port));

  let stored = crate::proxy_manager::PROXY_MANAGER
    .create_stored_proxy(&app_handle, name, settings)
    .map_err(|e| format!("创建本地代理失败: {}", e))?;

  log_bwbrowser(
    "pull_proxy",
    &format!(
      "✓ 云端代理已导入本地: proxy_id={}, local_id={}",
      proxy_id, stored.id
    ),
  );

  Ok(stored.id)
}

/// 将本地代理上传到云端（本地 → 云端）
#[tauri::command]
pub async fn bwbrowser_push_local_proxy_to_cloud(local_proxy_id: String) -> Result<i64, String> {
  let all_local = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  let stored = all_local
    .iter()
    .find(|p| p.id == local_proxy_id)
    .ok_or_else(|| "本地代理不存在".to_string())?;

  let ps = &stored.proxy_settings;

  let cloud_id = BWBROWSER_AUTH
    .sync_cloud_proxy(
      None,
      &stored.name,
      &ps.proxy_type,
      &ps.host,
      ps.port as i64,
      ps.username.as_deref(),
      ps.password.as_deref(),
      stored.geo_country.as_deref(),
      stored.geo_city.as_deref(),
      stored.geo_timezone.as_deref(),
      None,
      None,
    )
    .await?;

  log_bwbrowser(
    "push_proxy",
    &format!(
      "✓ 本地代理已上传云端: local_id={}, cloud_id={}",
      local_proxy_id, cloud_id
    ),
  );

  Ok(cloud_id)
}

// ========== 环境同步 ==========

/// Bwbrowser 云端环境数据
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BwbrowserEnvironment {
  pub env_uuid: String,
  pub name: String,
  pub description: Option<String>,
  pub group_uuid: Option<String>,
  pub group_name: Option<String>,
  pub proxy_uuid: Option<String>,
  pub browser_type: String,
  /// 指纹配置，兼容字符串和对象两种格式
  pub fingerprint_config: Option<serde_json::Value>,
  /// start_urls 兼容字符串数组和对象数组两种格式
  #[serde(default, deserialize_with = "deserialize_start_urls")]
  pub start_urls: Option<Vec<String>>,
  pub tag_uuids: Option<Vec<String>>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub status: Option<String>,
  pub remark: Option<String>,
  pub owner_name: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub updated_at: Option<String>,
  #[serde(deserialize_with = "deserialize_int_or_string", default)]
  pub created_at: Option<String>,
}

/// 前端使用的环境数据结构
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BwbrowserEnvItem {
  pub id: String,
  pub name: String,
  pub env_uuid: String,
  pub browser_type: String,
  pub status: String,
  pub description: Option<String>,
  pub remark: Option<String>,
  pub owner_name: Option<String>,
  pub fingerprint_config: Option<String>,
  pub start_urls: Option<Vec<String>>,
  pub updated_at: Option<String>,
  pub created_at: Option<String>,
}

impl BwbrowserEnvItem {
  pub fn from_bwbrowser(env: &BwbrowserEnvironment) -> Self {
    // 将 fingerprint_config 统一转换为 JSON 字符串
    let fingerprint_str = env
      .fingerprint_config
      .as_ref()
      .and_then(|v| serde_json::to_string(v).ok());

    Self {
      id: format!("bwbrowser_env_{}", env.env_uuid),
      name: env.name.clone(),
      env_uuid: env.env_uuid.clone(),
      browser_type: env.browser_type.clone(),
      status: env.status.clone().unwrap_or_default(),
      description: env.description.clone(),
      remark: env.remark.clone(),
      owner_name: env.owner_name.clone(),
      fingerprint_config: fingerprint_str,
      start_urls: env.start_urls.clone(),
      updated_at: env.updated_at.clone(),
      created_at: env.created_at.clone(),
    }
  }
}

/// list_envs 响应
#[derive(Debug, Deserialize)]
struct ListEnvsResponse {
  success: bool,
  environments: Option<Vec<BwbrowserEnvironment>>,
  message: Option<String>,
}

/// sync_env 响应
#[derive(Debug, Deserialize)]
struct SyncEnvResponse {
  success: bool,
  message: Option<String>,
}

impl BwbrowserAuthManager {
  /// 清除环境列表缓存（增删改环境后调用）
  pub fn invalidate_env_cache(&self) {
    if let Ok(mut cache) = self.env_cache.lock() {
      *cache = None;
      log_bwbrowser("env_cache", "已清除环境列表缓存");
    }
  }

  /// 清除代理列表缓存（增删改代理后调用）
  pub fn invalidate_proxy_cache(&self) {
    if let Ok(mut cache) = self.proxy_cache.lock() {
      *cache = None;
      log_bwbrowser("proxy_cache", "已清除代理列表缓存");
    }
  }

  /// 清除所有缓存（退出登录时调用）
  pub fn invalidate_all_cache(&self) {
    self.invalidate_env_cache();
    self.invalidate_proxy_cache();
    // 远程管理控制端的 token 按账号签发，换账号后必须重签，否则会拿上一个
    // 账号的身份去拉公司机器列表。
    crate::remote_agent::control::clear_token();
  }

  /// 列出云端环境（带内存缓存，同一会话内复用）
  pub async fn list_cloud_envs(
    &self,
    company_id: Option<i64>,
  ) -> Result<Vec<BwbrowserEnvironment>, String> {
    // 先查缓存：5 分钟内复用（切换公司时跳过缓存）
    if company_id.is_none() {
      if let Ok(cache) = self.env_cache.lock() {
        if let Some((ref envs, ref time)) = *cache {
          if time.elapsed() < std::time::Duration::from_secs(300) {
            log_bwbrowser(
              "list_envs",
              &format!(
                "✓ 使用缓存，共 {} 条环境（缓存年龄: {}s）",
                envs.len(),
                time.elapsed().as_secs()
              ),
            );
            return Ok(envs.clone());
          }
        }
      }
    }

    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser("list_envs", &format!("→ 请求环境列表: user={}", username));

    let mut form_data = format!(
      "action=list_envs&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );
    if let Some(cid) = company_id {
      form_data.push_str(&format!("&company_id={}", cid));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("list_envs", &format!("网络请求失败: {}", e));
        format!("请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
      log_bwbrowser_error("list_envs", &format!("读取响应失败: {}", e));
      format!("读取响应失败: {}", e)
    })?;

    log_bwbrowser(
      "list_envs",
      &format!("← 响应状态: {}, 长度: {} bytes", status, body.len()),
    );
    log_bwbrowser("list_envs", &format!("  响应内容: {}", body));

    let result: ListEnvsResponse = parse_body("list_envs", &body)?;

    if !result.success {
      let msg = result
        .message
        .unwrap_or_else(|| "获取环境列表失败".to_string());
      log_bwbrowser_error("list_envs", &msg);
      return Err(msg);
    }

    let envs = result.environments.unwrap_or_default();
    let count = envs.len();
    log_bwbrowser("list_envs", &format!("✓ 获取成功，共 {} 条环境", count));

    // 写入缓存（切换公司时不缓存）
    if company_id.is_none() {
      if let Ok(mut cache) = self.env_cache.lock() {
        *cache = Some((envs.clone(), std::time::Instant::now()));
      }
    }

    Ok(envs)
  }

  /// 按UUID直接获取环境（不受用户过滤，用于跨用户共享指纹）
  pub async fn get_cloud_env_by_uuid(
    &self,
    env_uuid: &str,
  ) -> Result<BwbrowserEnvironment, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "get_env_by_uuid",
      &format!("→ 请求环境: uuid={}, user={}", env_uuid, username),
    );

    let form_data = format!(
      "action=get_env_by_uuid&username={}&password={}&env_uuid={}",
      urlencode(&username),
      urlencode(&password),
      urlencode(env_uuid),
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("请求失败: {}", e))?;

    let status = resp.status();
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    log_bwbrowser(
      "get_env_by_uuid",
      &format!("← 响应状态: {}, 长度: {} bytes", status, body.len()),
    );

    if !status.is_success() {
      return Err(format!("服务器返回错误: {} - {}", status, body));
    }

    let parsed: serde_json::Value = serde_json::from_str(&body)
      .map_err(|e| format!("解析JSON失败: {} - body: {}", e, trunc(&body, 200)))?;

    if !parsed
      .get("success")
      .and_then(|v| v.as_bool())
      .unwrap_or(false)
    {
      let msg = parsed
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("未知错误");
      return Err(msg.to_string());
    }

    let env_json = parsed
      .get("environment")
      .ok_or("响应中缺少 environment 字段")?;

    let env: BwbrowserEnvironment =
      serde_json::from_value(env_json.clone()).map_err(|e| format!("解析环境失败: {}", e))?;

    log_bwbrowser(
      "get_env_by_uuid",
      &format!("✓ 获取环境成功: uuid={}, name={}", env.env_uuid, env.name),
    );

    Ok(env)
  }

  /// 同步环境到云端（新增或更新）
  #[allow(clippy::too_many_arguments)]
  pub async fn sync_cloud_env(
    &self,
    env_uuid: &str,
    name: &str,
    description: Option<&str>,
    browser_type: &str,
    fingerprint_config: Option<&str>,
    start_urls: Option<&str>,
    remark: Option<&str>,
    status: &str,
  ) -> Result<String, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let mut form_data = format!(
      "action=sync_env&username={}&password={}&env_uuid={}&name={}&browser_type={}&status={}",
      urlencode(&username),
      urlencode(&password),
      urlencode(env_uuid),
      urlencode(name),
      urlencode(browser_type),
      urlencode(status)
    );

    if let Some(desc) = description {
      form_data.push_str(&format!("&description={}", urlencode(desc)));
    }
    if let Some(fp) = fingerprint_config {
      form_data.push_str(&format!("&fingerprint_config={}", urlencode(fp)));
    }
    if let Some(urls) = start_urls {
      form_data.push_str(&format!("&start_urls={}", urlencode(urls)));
    }
    if let Some(r) = remark {
      form_data.push_str(&format!("&remark={}", urlencode(r)));
    }

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("请求失败: {}", e))?;

    let result: SyncEnvResponse = resp
      .json()
      .await
      .map_err(|e| format!("解析响应失败: {}", e))?;

    if !result.success {
      return Err(result.message.unwrap_or_else(|| "同步环境失败".to_string()));
    }

    self.invalidate_env_cache();
    Ok(env_uuid.to_string())
  }

  /// 删除云端环境
  pub async fn delete_cloud_env(&self, env_uuid: &str) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=delete_env&username={}&password={}&env_uuid={}",
      urlencode(&username),
      urlencode(&password),
      urlencode(env_uuid)
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("请求失败: {}", e))?;

    let result: SyncEnvResponse = resp
      .json()
      .await
      .map_err(|e| format!("解析响应失败: {}", e))?;

    if !result.success {
      return Err(result.message.unwrap_or_else(|| "删除环境失败".to_string()));
    }

    self.invalidate_env_cache();
    Ok(())
  }
}

#[tauri::command]
pub async fn bwbrowser_list_envs(company_id: Option<i64>) -> Result<Vec<BwbrowserEnvItem>, String> {
  let envs = BWBROWSER_AUTH.list_cloud_envs(company_id).await?;
  Ok(envs.iter().map(BwbrowserEnvItem::from_bwbrowser).collect())
}

/// 按 env_uuid 直查环境（服务端不按公司过滤）。账号绑定的环境编辑走这里，
/// 避免「列表按公司过滤 → 遍历查找」在公司维度偏差时误报"环境已被删除"。
#[tauri::command]
pub async fn bwbrowser_get_env(env_uuid: String) -> Result<BwbrowserEnvItem, String> {
  let env = BWBROWSER_AUTH.get_cloud_env_by_uuid(&env_uuid).await?;
  Ok(BwbrowserEnvItem::from_bwbrowser(&env))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn bwbrowser_sync_env(
  env_uuid: String,
  name: String,
  description: Option<String>,
  browser_type: String,
  fingerprint_config: Option<String>,
  start_urls: Option<String>,
  remark: Option<String>,
  status: Option<String>,
) -> Result<String, String> {
  BWBROWSER_AUTH
    .sync_cloud_env(
      &env_uuid,
      &name,
      description.as_deref(),
      &browser_type,
      fingerprint_config.as_deref(),
      start_urls.as_deref(),
      remark.as_deref(),
      &status.unwrap_or_else(|| "ready".to_string()),
    )
    .await
}

#[tauri::command]
pub async fn bwbrowser_delete_env(env_uuid: String) -> Result<(), String> {
  BWBROWSER_AUTH.delete_cloud_env(&env_uuid).await
}

/// 更新账号的 2FA 链接和短信验证链接
#[tauri::command]
pub async fn bwbrowser_update_account_codes(
  account_id: i64,
  safe_link: Option<String>,
  bind_phone: Option<String>,
) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=update_account_codes&username={}&password={}&account_id={}&safe_link={}&bind_phone={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
    urlencode(safe_link.as_deref().unwrap_or("")),
    urlencode(bind_phone.as_deref().unwrap_or("")),
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(result["message"].as_str().unwrap_or("更新失败").to_string());
  }

  log_bwbrowser(
    "update_account_codes",
    &format!("✓ 账号 {} 的 2FA/短信链接已更新", account_id),
  );
  Ok(())
}

/// 更新账号的环境绑定
#[tauri::command]
pub async fn bwbrowser_update_account_env(
  account_id: i64,
  env_uuid: Option<String>,
) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=update_account_env&username={}&password={}&account_id={}&env_uuid={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
    urlencode(env_uuid.as_deref().unwrap_or("")),
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(result["message"].as_str().unwrap_or("更新失败").to_string());
  }

  log_bwbrowser(
    "update_account_env",
    &format!("✓ 账号 {} 的环境已绑定: {:?}", account_id, env_uuid),
  );
  Ok(())
}

/// 更新账号基本信息
#[tauri::command]
pub async fn bwbrowser_update_account_info(
  account_id: i64,
  account_name: Option<String>,
  login_account: Option<String>,
  login_password: Option<String>,
  remark: Option<String>,
  tags: Option<String>,
  category: Option<String>,
  pure_username: Option<String>,
  owner_id: Option<i64>,
  status: Option<i32>,
  phone_id: Option<String>,
  bind_phone: Option<String>,
  safe_link: Option<String>,
  backup_email: Option<String>,
  // 绑定邮箱/邮箱密码（2026-12-06）：Some = 覆盖（含空串清空）；None = 不动。服务端 isset 语义。
  bind_email: Option<String>,
  email_password: Option<String>,
  // Google 备用验证码（2026-12-08）：Some = 覆盖（空串清空）；None = 不动。服务端 isset 语义。
  google_backup_codes: Option<String>,
  google_backup_codes_used: Option<String>,
  // Google 账号资料扩展字段（2026-12-08）：Some = 覆盖（空串清空）；None = 不动。服务端 isset 语义。
  aux_email: Option<String>,
  contact_email: Option<String>,
  aux_phone: Option<String>,
  twostep_phone: Option<String>,
  passkey_keys: Option<String>,
  realname_name: Option<String>,
  idcard_no: Option<String>,
  // YouTube 频道 ID（UC 开头）：launch_account 会话解析后回写；编辑账号可改
  channel_id: Option<String>,
  start_urls: Option<String>,
  gpu_acceleration: Option<bool>,
  // 主/子账号：Some(0) = 清除子账号关系；Some(n>0) = 挂到主账号 n 下；None = 不动（本次不修改）。仅管理员有权限，服务端校验。
  parent_id: Option<i64>,
  // 账户余额（PayPal 等）：Some = 覆盖（数字串或空串清零）；None = 不动。服务端数值校验。
  balance: Option<String>,
  // 💳 支付信息（2026-12-08 修复：前端一直在发，Rust 却没有参数被静默丢弃）：Some = 覆盖（空串清空）；None = 不动。服务端 isset 语义。
  adsense_email: Option<String>,
  adsense_pub_id: Option<String>,
  paypal_email: Option<String>,
  // Google 平台家族派生（2026-12-13）：Some = 覆盖（空串清空）；None = 不动。服务端 isset 语义。
  derived_platforms: Option<String>,
) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let mut params: Vec<String> = vec![
    "action=update_account_info".to_string(),
    format!("username={}", urlencode(&username)),
    format!("password={}", urlencode(&password)),
    format!("account_id={}", account_id),
  ];

  if let Some(v) = account_name {
    params.push(format!("account_name={}", urlencode(&v)));
  }
  if let Some(v) = login_account {
    params.push(format!("login_account={}", urlencode(&v)));
  }
  if let Some(v) = login_password {
    params.push(format!("login_password={}", urlencode(&v)));
  }
  if let Some(v) = remark {
    params.push(format!("remark={}", urlencode(&v)));
  }
  if let Some(v) = tags {
    params.push(format!("tags={}", urlencode(&v)));
  }
  if let Some(v) = category {
    params.push(format!("category={}", urlencode(&v)));
  }
  if let Some(v) = pure_username {
    params.push(format!("pure_username={}", urlencode(&v)));
  }
  if let Some(v) = owner_id {
    params.push(format!("owner_id={}", v));
  }
  if let Some(v) = status {
    params.push(format!("status={}", v));
  }
  if let Some(v) = phone_id {
    params.push(format!("phone_id={}", urlencode(&v)));
  }
  if let Some(v) = bind_phone {
    params.push(format!("bind_phone={}", urlencode(&v)));
  }
  if let Some(v) = safe_link {
    params.push(format!("safe_link={}", urlencode(&v)));
  }
  if let Some(v) = backup_email {
    params.push(format!("backup_email={}", urlencode(&v)));
  }
  if let Some(v) = bind_email {
    params.push(format!("bind_email={}", urlencode(&v)));
  }
  if let Some(v) = email_password {
    params.push(format!("email_password={}", urlencode(&v)));
  }
  if let Some(v) = google_backup_codes {
    params.push(format!("google_backup_codes={}", urlencode(&v)));
  }
  if let Some(v) = google_backup_codes_used {
    params.push(format!("google_backup_codes_used={}", urlencode(&v)));
  }
  if let Some(v) = aux_email {
    params.push(format!("aux_email={}", urlencode(&v)));
  }
  if let Some(v) = contact_email {
    params.push(format!("contact_email={}", urlencode(&v)));
  }
  if let Some(v) = aux_phone {
    params.push(format!("aux_phone={}", urlencode(&v)));
  }
  if let Some(v) = twostep_phone {
    params.push(format!("twostep_phone={}", urlencode(&v)));
  }
  if let Some(v) = passkey_keys {
    params.push(format!("passkey_keys={}", urlencode(&v)));
  }
  if let Some(v) = realname_name {
    params.push(format!("realname_name={}", urlencode(&v)));
  }
  if let Some(v) = idcard_no {
    params.push(format!("idcard_no={}", urlencode(&v)));
  }
  if let Some(v) = channel_id {
    params.push(format!("channel_id={}", urlencode(&v)));
  }
  if let Some(v) = start_urls {
    params.push(format!("start_urls={}", urlencode(&v)));
  }
  if let Some(v) = parent_id {
    params.push(format!("parent_id={}", v));
  }
  if let Some(v) = balance {
    params.push(format!("balance={}", urlencode(&v)));
  }
  if let Some(v) = adsense_email {
    params.push(format!("adsense_email={}", urlencode(&v)));
  }
  if let Some(v) = adsense_pub_id {
    params.push(format!("adsense_pub_id={}", urlencode(&v)));
  }
  if let Some(v) = paypal_email {
    params.push(format!("paypal_email={}", urlencode(&v)));
  }
  if let Some(v) = derived_platforms {
    params.push(format!("derived_platforms={}", urlencode(&v)));
  }
  if let Some(v) = gpu_acceleration {
    params.push(format!("gpu_acceleration={}", if v { 1 } else { 0 }));
  }

  let form_data = params.join("&");

  log_bwbrowser(
    "update_account_info",
    &format!(
      "→ 发送请求: {}",
      form_data.replace(
        &format!("password={}", urlencode(&password)),
        "password=***"
      )
    ),
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;

  log_bwbrowser(
    "update_account_info",
    &format!(
      "← 响应: {}",
      if body.len() > 500 {
        trunc(&body, 500).to_string()
      } else {
        body.clone()
      }
    ),
  );

  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(result["message"].as_str().unwrap_or("更新失败").to_string());
  }

  if let Some(account) = result.get("account") {
    log_bwbrowser(
      "update_account_info",
      &format!(
        "✓ 账号 {} 已更新: login_account={:?}, phone_id={:?}, bind_phone={:?}, safe_link={:?}, owner_id={:?}, backup_email={:?}",
        account_id,
        account["login_account"].as_str(),
        account["phone_id"].as_str(),
        account["bind_phone"].as_str(),
        account["safe_link"].as_str(),
        account["owner_id"].as_i64(),
        account["backup_email"].as_str(),
      ),
    );
  } else {
    log_bwbrowser(
      "update_account_info",
      &format!("✓ 账号 {} 基本信息已更新 (无返回数据)", account_id),
    );
  }
  Ok(())
}

/// 主/子账号多母关系：on=true 把 child_id 挂到 parent_id 下；on=false 解除该母-子关系。
/// 仅管理员有权限，服务端校验。服务端返回 success=true 即成功。
#[tauri::command]
pub async fn bwbrowser_set_child_relation(
  parent_id: i64,
  child_id: i64,
  on: bool,
  role: Option<String>,
) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let mut form_data = format!(
    "action=set_child_relation&username={}&password={}&parent_id={}&child_id={}&on={}",
    urlencode(&username),
    urlencode(&password),
    parent_id,
    child_id,
    if on { 1 } else { 0 }
  );
  if let Some(r) = role {
    form_data.push_str(&format!("&role={}", urlencode(&r)));
  }

  log_bwbrowser(
    "set_child_relation",
    &format!(
      "→ 发送请求: parent_id={}, child_id={}, on={}",
      parent_id, child_id, on
    ),
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;

  log_bwbrowser(
    "set_child_relation",
    &format!(
      "← 响应: {}",
      if body.len() > 500 {
        trunc(&body, 500).to_string()
      } else {
        body.clone()
      }
    ),
  );

  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(
      result["message"]
        .as_str()
        .unwrap_or("设置子账号关系失败")
        .to_string(),
    );
  }

  Ok(())
}

/// 获取账号详情（含account_details表数据，返回完整JSON）
#[tauri::command]
pub async fn bwbrowser_get_account_detail_full(
  account_id: i64,
) -> Result<serde_json::Value, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=get_account_detail&username={}&password={}&account_id={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(
      result["message"]
        .as_str()
        .unwrap_or("获取详情失败")
        .to_string(),
    );
  }

  Ok(result["account"].clone())
}

/// 创建云端账号
#[tauri::command]
pub async fn bwbrowser_create_account(
  phone_id: Option<String>,
  account_name: String,
  platform: Option<String>,
  login_account: Option<String>,
  login_password: Option<String>,
  bind_phone: Option<String>,
  safe_link: Option<String>,
  backup_email: Option<String>,
  owner_id: Option<i64>,
  remark: Option<String>,
  tags: Option<String>,
) -> Result<i64, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let mut params: Vec<String> = vec![
    "action=create_account".to_string(),
    format!("username={}", urlencode(&username)),
    format!("password={}", urlencode(&password)),
    format!("account_name={}", urlencode(&account_name)),
  ];

  if let Some(v) = phone_id {
    params.push(format!("phone_id={}", urlencode(&v)));
  }
  if let Some(v) = platform {
    params.push(format!("platform={}", urlencode(&v)));
  }
  if let Some(v) = login_account {
    params.push(format!("login_account={}", urlencode(&v)));
  }
  if let Some(v) = login_password {
    params.push(format!("login_password={}", urlencode(&v)));
  }
  if let Some(v) = bind_phone {
    params.push(format!("bind_phone={}", urlencode(&v)));
  }
  if let Some(v) = safe_link {
    params.push(format!("safe_link={}", urlencode(&v)));
  }
  if let Some(v) = backup_email {
    params.push(format!("backup_email={}", urlencode(&v)));
  }
  if let Some(v) = owner_id {
    params.push(format!("owner_id={}", v));
  }
  if let Some(v) = remark {
    params.push(format!("remark={}", urlencode(&v)));
  }
  if let Some(v) = tags {
    params.push(format!("tags={}", urlencode(&v)));
  }

  let form_data = params.join("&");

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(result["message"].as_str().unwrap_or("创建失败").to_string());
  }

  let id = result["account_id"].as_i64().unwrap_or(0);
  log_bwbrowser(
    "create_account",
    &format!("✓ 新账号已创建: id={}, name={}", id, account_name),
  );
  Ok(id)
}

// ========== Cookie 管理 ==========

/// 查看服务器端 Cookie
#[tauri::command]
pub async fn bwbrowser_get_account_cookies(account_id: i64) -> Result<serde_json::Value, String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=get_account_cookies&username={}&password={}&account_id={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(result["message"].as_str().unwrap_or("获取失败").to_string());
  }

  log_bwbrowser(
    "get_account_cookies",
    &format!("✓ 获取账号 {} 服务器 Cookie 成功", account_id),
  );
  Ok(result)
}

/// 删除服务器端 Cookie
#[tauri::command]
pub async fn bwbrowser_delete_cloud_cookies(account_id: i64) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

  let form_data = format!(
    "action=delete_account_cookies&username={}&password={}&account_id={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("请求失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    return Err(result["message"].as_str().unwrap_or("删除失败").to_string());
  }

  log_bwbrowser(
    "delete_cloud_cookies",
    &format!("✓ 账号 {} 服务器 Cookie 已删除", account_id),
  );
  Ok(())
}

/// 视频下载云端解析的 Cookie 源：选中账号确定时本机优先。本机有该账号的
/// 浏览器环境（account_profile_name 命名约定）就导出本地 Cookie 回传服务端
/// （tiktok_accounts.cookie），云端解析拿到的是最新登录态；本机没有环境或
/// 没有 Cookie 时返回未推送，解析请求落到服务端已存 Cookie。
#[tauri::command]
pub async fn bwbrowser_push_local_account_cookie(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
  platform: Option<String>,
) -> Result<serde_json::Value, String> {
  let profile_name = account_profile_name(&account_name, account_id);
  let pm = crate::profile::manager::ProfileManager::instance();
  let profile = pm.list_profiles().ok().and_then(|ps| {
    ps.into_iter()
      .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
  });
  let Some(profile) = profile else {
    log_bwbrowser(
      "push_local_cookie",
      &format!("账号 {account_id} 未命中本机 profile（约定名 {profile_name}），不推送"),
    );
    return Ok(serde_json::json!({
      "pushed": false,
      "reason": "no_local_profile",
    }));
  };

  let profile_id = profile.id.to_string();
  let cookie_json = crate::cookie_manager::CookieManager::export_cookies(&profile_id, "json")?;
  if cookie_json.trim().is_empty() || cookie_json == "[]" {
    log_bwbrowser(
      "push_local_cookie",
      &format!("账号 {account_id} 本机 profile {profile_id} 无 Cookie"),
    );
    return Ok(serde_json::json!({
      "pushed": false,
      "reason": "no_local_cookie",
    }));
  }

  log_bwbrowser(
    "push_local_cookie",
    &format!("账号 {account_id} 本机 profile {profile_id} 有 Cookie，回传服务端"),
  );
  // 用户显式选择本机为 Cookie 源，本机登录态即权威，跳过健康检查闸门。
  let (uploaded, local_score, cloud_score) = sync_cookies_to_cloud(
    &app_handle,
    account_id,
    &cookie_json,
    platform.as_deref().unwrap_or(""),
    true,
    true,
  )
  .await?;
  Ok(serde_json::json!({
    "pushed": uploaded,
    "local_score": local_score,
    "cloud_score": cloud_score,
  }))
}

/// 删除本地 Cookie（清除指定账号的所有 Cookie 和浏览数据）
#[tauri::command]
pub async fn bwbrowser_delete_local_cookies(
  app_handle: tauri::AppHandle,
  account_name: String,
  account_id: Option<i64>,
) -> Result<(), String> {
  use crate::profile::manager::ProfileManager;

  let pm = ProfileManager::instance();
  let profiles_dir = pm.get_profiles_dir();
  let profiles = pm
    .list_profiles()
    .map_err(|e| format!("Failed to list profiles: {e}"))?;

  // 有 account_id 时按「账号名+id」的唯一派生名匹配，同名不同账号互不干扰；
  // 兼容旧调用：没有 id 时退回纯账号名匹配。
  let lookup_name = match account_id {
    Some(id) => account_profile_name(&account_name, id),
    None => account_name.clone(),
  };
  let matching: Vec<_> = profiles
    .into_iter()
    .filter(|p| p.name.to_lowercase() == lookup_name.to_lowercase())
    .collect();

  if matching.is_empty() {
    // 账号从未在本机启动过、没有本地 profile：没有本地数据可删，视为已清空，
    // 让一键修复继续走删除服务器 Cookie 的流程。
    log_bwbrowser(
      "delete_local_cookies",
      &format!("  本地无 profile（账号未在本机启动过），跳过本地删除: {account_name}"),
    );
    return Ok(());
  }

  let mut total_deleted = 0;
  let mut failures: Vec<String> = Vec::new();

  // 浏览器由用户手动关闭，这里不再尝试停止进程；若确有文件被占用，
  // 删除会失败并如实上报。
  let _ = &app_handle;

  for profile in &matching {
    match profile.browser.as_str() {
      "wayfern" => {
        // user-data-dir 就是整个 profile 数据目录：Cookie、Local Storage、
        // 缓存、Service Worker、Local State 等全在里面。只删 Default 会留下
        // 顶层残留（Local State / First Run / Crashpad 等），删掉整个目录
        // 才能清干净，下次启动浏览器会自动重建。
        let profile_data_path = profile.get_profile_data_path(&profiles_dir);

        log_bwbrowser(
          "delete_local_cookies",
          &format!(
            "  profile id={}, data_path={}",
            profile.id,
            profile_data_path.display()
          ),
        );

        if profile_data_path.exists() {
          match std::fs::remove_dir_all(&profile_data_path) {
            Ok(_) => {
              total_deleted += 1;
              log_bwbrowser(
                "delete_local_cookies",
                &format!("  ✓ 已删除整个 profile 数据目录 ({})", profile.id),
              );
            }
            Err(e) => {
              log_bwbrowser_error(
                "delete_local_cookies",
                &format!(
                  "  ⚠ 删除 profile 目录失败 ({}): {}，尝试逐项删除",
                  profile.id, e
                ),
              );
              // 逐项删除：统计失败项并如实报告，不能静默跳过。
              let mut removed = 0usize;
              let mut failed = 0usize;
              match std::fs::read_dir(&profile_data_path) {
                Ok(entries) => {
                  for entry in entries.flatten() {
                    let p = entry.path();
                    let res = if p.is_dir() {
                      std::fs::remove_dir_all(&p)
                    } else {
                      std::fs::remove_file(&p)
                    };
                    match res {
                      Ok(_) => removed += 1,
                      Err(err) => {
                        failed += 1;
                        log_bwbrowser_error(
                          "delete_local_cookies",
                          &format!("  ✗ 无法删除 {}: {}", p.display(), err),
                        );
                      }
                    }
                  }
                }
                Err(err) => {
                  failures.push(format!("profile {} 目录无法枚举: {}", profile.id, err));
                  continue;
                }
              }
              if failed == 0 {
                total_deleted += 1;
                log_bwbrowser(
                  "delete_local_cookies",
                  &format!(
                    "  ✓ 逐项删除完成（{} 项），profile {} 已清空",
                    removed, profile.id
                  ),
                );
              } else {
                failures.push(format!(
                  "profile {} 仍有 {} 项删除失败（多为文件被占用）",
                  profile.id, failed
                ));
              }
            }
          }
        } else {
          log_bwbrowser(
            "delete_local_cookies",
            &format!("  profile 数据目录不存在 ({})", profile.id),
          );
        }
      }
      _ => {
        log_bwbrowser_error(
          "delete_local_cookies",
          &format!("不支持的浏览器类型 ({}): {}", profile.id, profile.browser),
        );
      }
    }
  }

  // 指纹生成会在 %TEMP% 下建 wayfern_fingerprint_* 沙盒目录（不是 profile
  // 目录），里面同样有 Cookie / Local Storage。以前只杀主进程、删除又静默
  // 失败，机器上堆了一堆残留；这里一并清扫，删除失败如实报告。
  let temp_dir = std::env::temp_dir();
  if let Ok(entries) = std::fs::read_dir(&temp_dir) {
    let fingerprint_dirs: Vec<_> = entries
      .flatten()
      .filter(|e| {
        e.file_name()
          .to_str()
          .map(|n| n.starts_with("wayfern_fingerprint_") && e.path().is_dir())
          .unwrap_or(false)
      })
      .collect();
    if !fingerprint_dirs.is_empty() {
      let mut swept = 0usize;
      for entry in &fingerprint_dirs {
        let path = entry.path();
        let mut in_use = false;
        let mut last_err = String::new();
        let mut removed = false;
        // 短暂重试：指纹生成进程刚结束、文件句柄即将释放时会撞上共享冲突，
        // 稍等一拍往往就能删掉。
        for attempt in 0..3 {
          match std::fs::remove_dir_all(&path) {
            Ok(_) => {
              removed = true;
              break;
            }
            Err(e) => {
              last_err = e.to_string();
              in_use = e.raw_os_error() == Some(32);
              if in_use {
                tokio::time::sleep(std::time::Duration::from_millis(200 * (attempt + 1))).await;
              } else {
                break;
              }
            }
          }
        }
        if removed {
          swept += 1;
        } else if in_use {
          // 被别处正在运行的 headless 指纹进程占用（随机目录名无法归属到本账号）。
          // 它不属于本次删除的对象，只是并发残留，不阻塞本账号删除；其所属进程
          // 结束后会自行清理。
          log_bwbrowser(
            "delete_local_cookies",
            &format!(
              "  ⚠ 指纹临时目录使用中，跳过等待所属进程清理: {}",
              path.display()
            ),
          );
        } else {
          failures.push(format!(
            "指纹临时目录 {} 删除失败: {}",
            path.display(),
            last_err
          ));
        }
      }
      log_bwbrowser(
        "delete_local_cookies",
        &format!(
          "  清扫指纹临时目录: {} 个已删除, {} 个失败/占用中",
          swept,
          fingerprint_dirs.len() - swept
        ),
      );
      total_deleted += swept;
    }
  }

  if !failures.is_empty() {
    return Err(format!("本地数据未完全清除: {}", failures.join("；")));
  }

  log_bwbrowser(
    "delete_local_cookies",
    &format!(
      "✓ 已删除本地 Cookie（账号: {}，{} 个 profile），清理了 {} 项数据",
      account_name,
      matching.len(),
      total_deleted
    ),
  );
  Ok(())
}

// ========== 用户权限 ==========

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BwbrowserPermissions {
  pub user_id: i64,
  pub username: String,
  pub real_name: String,
  pub role: String,
  pub company_id: i64,
  pub is_super_admin: bool,
  pub is_manager: bool,
  pub allow_view_password: bool,
  pub allow_proxy_management: bool,
  pub allow_env_management: bool,
  pub allow_view_revenue: bool,
  pub allow_manage_users: bool,
  pub allow_cloud_accounts: bool,
  #[serde(default)]
  pub allow_2fa: bool,
  #[serde(default)]
  pub allow_sms_management: bool,
  /// 云端「同步调试日志」开关：客户端据此决定是否写本地日志文件
  #[serde(default)]
  pub debug_log_enabled: bool,
  /// 云端「外部链接浏览器」exe 路径（users 表 ext_browser_exe，权限组套用时写入；
  /// 空 = 客户端默认探测 Chrome → Edge）
  #[serde(default)]
  pub ext_browser_exe: String,
  /// 云端「外部链接用户数据目录」（--user-data-dir；空 = 用浏览器默认 profile）
  #[serde(default)]
  pub ext_browser_dir: String,
  pub module_permissions: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
struct GetPermissionsResponse {
  success: bool,
  permissions: Option<BwbrowserPermissions>,
  message: Option<String>,
}

impl BwbrowserAuthManager {
  /// 获取当前用户权限
  pub async fn get_permissions(&self) -> Result<BwbrowserPermissions, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    log_bwbrowser(
      "get_permissions",
      &format!("→ 请求用户权限: user={}", username),
    );

    let form_data = format!(
      "action=get_permissions&username={}&password={}",
      urlencode(&username),
      urlencode(&password)
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("get_permissions", &format!("网络请求失败: {}", e));
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
      log_bwbrowser_error("get_permissions", &format!("读取响应失败: {}", e));
      format!("读取响应失败: {}", e)
    })?;

    log_bwbrowser(
      "get_permissions",
      &format!("← 响应状态: {}, 长度: {} bytes", status, body.len()),
    );
    log_bwbrowser("get_permissions", &format!("  响应内容: {}", body));

    let result: GetPermissionsResponse = parse_body("get_permissions", &body)?;

    if !result.success {
      let msg = result.message.unwrap_or_else(|| "获取权限失败".to_string());
      log_bwbrowser_error("get_permissions", &msg);
      return Err(msg);
    }

    let perms = result
      .permissions
      .ok_or_else(|| "服务器未返回权限信息".to_string())?;

    log_bwbrowser(
      "get_permissions",
      &format!(
        "✓ 获取成功: role={}, super_admin={}, manager={}",
        perms.role, perms.is_super_admin, perms.is_manager
      ),
    );

    // 云端「同步调试日志」开关 → 客户端本地日志文件写入
    set_local_debug_log_enabled(perms.debug_log_enabled);
    // 云端「外部链接浏览器」配置 → open_external_link 使用
    set_ext_browser_cfg(&perms.ext_browser_exe, &perms.ext_browser_dir);

    Ok(perms)
  }
}

#[tauri::command]
pub async fn bwbrowser_get_permissions() -> Result<BwbrowserPermissions, String> {
  BWBROWSER_AUTH.get_permissions().await
}

// ========== 启动云端账号浏览器 ==========

/// 计算时区的 UTC 偏移量（分钟）
/// 浏览器 `Date.getTimezoneOffset()` 返回 UTC - local（分钟）
/// 例如 America/Los_Angeles PDT (UTC-7) → 返回 420
/// Europe/London BST (UTC+1) → 返回 -60
fn calc_timezone_offset_minutes(timezone: &str) -> i32 {
  use chrono::Utc;
  use chrono_tz::Tz;
  let tz: Option<Tz> = timezone.parse().ok();
  if let Some(tz) = tz {
    let now = Utc::now();
    let local_time = now.with_timezone(&tz);
    let utc_time = now.naive_utc();
    let local_naive = local_time.naive_local();
    let diff = utc_time - local_naive;
    diff.num_minutes() as i32
  } else {
    log::warn!("无法解析时区: {}，timezoneOffset 设为 0", timezone);
    0
  }
}

/// 由 BCP 47 标签派生 Wayfern languages 阶梯：zh-CN → ["zh-CN","zh"]。
/// 无连字符的标签返回单元素数组。
fn location_languages(lang: &str) -> Vec<String> {
  if lang.contains('-') {
    vec![
      lang.to_string(),
      lang.split('-').next().unwrap_or("en").to_string(),
    ]
  } else {
    vec![lang.to_string()]
  }
}

/// 用代理 geoip 补齐 location 中「未声明」的字段。
/// 环境指纹声明（顶层 timezone/language）已在 env_fingerprint_to_wayfern_config
/// 写入 location 并打上 __declared_* 标记；有标记的字段保留声明值，
/// 未声明的字段用当前出口 geoip 填充，避免默认 Europe/London 或过时值残留。
fn fill_location_from_geoip(
  config: &mut crate::wayfern_manager::WayfernConfig,
  geo: &ProxyGeoInfo,
) {
  let mut loc: serde_json::Map<String, serde_json::Value> = config
    .location
    .as_ref()
    .and_then(|s| serde_json::from_str(s).ok())
    .unwrap_or_default();

  let declared_tz = loc
    .get("__declared_timezone")
    .and_then(|v| v.as_bool())
    .unwrap_or(false);
  let declared_lang = loc
    .get("__declared_language")
    .and_then(|v| v.as_bool())
    .unwrap_or(false);

  // 生效值：声明的字段取 location 里的持久值，未声明的字段用代理出口 geoip。
  let eff_tz = if declared_tz {
    loc.get("timezone")
      .and_then(|v| v.as_str())
      .filter(|s| !s.is_empty() && *s != "ip")
      .map(|s| s.to_string())
      .unwrap_or_default()
  } else {
    geo.timezone.clone()
  };
  let eff_lang = if declared_lang {
    loc.get("language")
      .and_then(|v| v.as_str())
      .filter(|s| !s.is_empty() && *s != "ip")
      .map(|s| s.to_string())
      .unwrap_or_default()
  } else {
    geo.language.clone()
  };

  if !declared_tz {
    loc.insert("timezone".to_string(), serde_json::json!(eff_tz));
    loc.insert(
      "timezoneOffset".to_string(),
      serde_json::json!(calc_timezone_offset_minutes(&eff_tz)),
    );
  }
  if !declared_lang {
    loc.insert("language".to_string(), serde_json::json!(eff_lang));
    loc.insert(
      "languages".to_string(),
      serde_json::json!(location_languages(&eff_lang)),
    );
  }
  if let Some(lat) = geo.latitude {
    loc.insert("latitude".to_string(), serde_json::json!(lat));
  }
  if let Some(lon) = geo.longitude {
    loc.insert("longitude".to_string(), serde_json::json!(lon));
  }
  loc.insert("accuracy".to_string(), serde_json::json!(100));
  config.location = Some(serde_json::to_string(&loc).unwrap_or_default());
  log_bwbrowser(
    "launch_account",
    &format!(
      "  地理信息填充: timezone={}, language={}, languages={:?}, lat={:?}, lon={:?}, offset={}",
      eff_tz,
      eff_lang,
      location_languages(&eff_lang),
      geo.latitude,
      geo.longitude,
      calc_timezone_offset_minutes(&eff_tz)
    ),
  );
}

/// 将云端环境的 fingerprint_config 转换为 WayfernConfig
fn env_fingerprint_to_wayfern_config(
  fingerprint_config: &Option<serde_json::Value>,
) -> crate::wayfern_manager::WayfernConfig {
  use crate::wayfern_manager::WayfernConfig;

  let mut config = WayfernConfig::default();

  let fc = match fingerprint_config {
    Some(serde_json::Value::String(s)) => match serde_json::from_str::<serde_json::Value>(s) {
      Ok(v) => Some(v),
      Err(_) => {
        config.fingerprint = Some(s.clone());
        return config;
      }
    },
    Some(v) => Some(v.clone()),
    None => return config,
  };

  if let Some(fc) = fc.as_ref() {
    if let Some(identity_id) = fc.get("identity_id").and_then(|v| v.as_str()) {
      config.identity_id = Some(identity_id.to_string());
    }

    if let Some(location) = fc.get("location") {
      config.location = Some(serde_json::to_string(location).unwrap_or_default());
    }

    // 顶层指纹声明（前端「指纹声明」面板写入；"ip" / 空 = 跟随出口 IP）。
    // 声明优先于 location 持久值：声明的时区/语言写入 location 并打声明标记，
    // 供代理 geoip 填充识别「用户声明」与「代理填充」，避免启动时被覆盖回代理时区。
    let declared_tz = fc
      .get("timezone")
      .and_then(|v| v.as_str())
      .map(str::trim)
      .filter(|s| !s.is_empty() && *s != "ip");
    let declared_lang = fc
      .get("language")
      .and_then(|v| v.as_str())
      .map(str::trim)
      .filter(|s| !s.is_empty() && *s != "ip");
    let declared_ilang = fc
      .get("interfaceLanguage")
      .and_then(|v| v.as_str())
      .map(str::trim)
      .filter(|s| !s.is_empty() && *s != "ip");
    if declared_tz.is_none() && declared_lang.is_none() && declared_ilang.is_none() {
      // 无任何声明：仅清除历史声明标记，location 里的持久值原样保留
      // （geoip 填充阶段会自动覆盖为当前出口时区）。
      if let Some(loc_str) = config.location.as_deref() {
        if let Ok(mut loc) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
          loc_str,
        ) {
          if loc.contains_key("__declared_timezone")
            || loc.contains_key("__declared_language")
            || loc.contains_key("__declared_interfaceLanguage")
          {
            loc.remove("__declared_timezone");
            loc.remove("__declared_language");
            loc.remove("__declared_interfaceLanguage");
            config.location = Some(serde_json::to_string(&loc).unwrap_or_default());
          }
        }
      }
    } else {
      let mut loc: serde_json::Map<String, serde_json::Value> = config
        .location
        .as_ref()
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
      if let Some(tz) = declared_tz {
        loc.insert("timezone".to_string(), serde_json::json!(tz.to_string()));
        loc.insert(
          "timezoneOffset".to_string(),
          serde_json::json!(calc_timezone_offset_minutes(tz)),
        );
        loc.insert("__declared_timezone".to_string(), serde_json::json!(true));
      }
      if let Some(lang) = declared_lang {
        loc.insert("language".to_string(), serde_json::json!(lang.to_string()));
        loc.insert(
          "languages".to_string(),
          serde_json::json!(location_languages(lang)),
        );
        loc.insert("__declared_language".to_string(), serde_json::json!(true));
      }
      if let Some(ilang) = declared_ilang {
        loc.insert(
          "interfaceLanguage".to_string(),
          serde_json::json!(ilang.to_string()),
        );
        loc.insert(
          "__declared_interfaceLanguage".to_string(),
          serde_json::json!(true),
        );
      }
      config.location = Some(serde_json::to_string(&loc).unwrap_or_default());
    }

    if let Some(os) = fc.get("os").and_then(|v| v.as_str()) {
      config.os = Some(os.to_string());
    }

    // fingerprint 子对象处理。云端 fingerprint 字段有两种来源：
    // 1. 本应用 wayfern_config_to_fingerprint_json 上传的 Wayfern 原生 payload
    //    （含 userAgent/platform 等键）—— 原样恢复，跨机器指纹保持一致，
    //    这是云端指纹同步的核心路径。
    // 2. 旧爆文库/Simprint 格式的 fingerprint_settings（如 audioContext: "random"）
    //    —— 字段名和值格式与 Wayfern.setFingerprint 原生格式不兼容，直接发送
    //    会导致 CDP 拒绝，因此跳过应用（让 Wayfern 自行生成），只应用 location。
    if let Some(fp) = fc.get("fingerprint") {
      let fp_val = match fp {
        serde_json::Value::String(s) => {
          serde_json::from_str::<serde_json::Value>(s).unwrap_or(serde_json::Value::Null)
        }
        v => v.clone(),
      };
      let is_native = matches!(&fp_val, serde_json::Value::Object(m)
        if m.contains_key("userAgent") || m.contains_key("platform"));
      if is_native {
        config.fingerprint = Some(serde_json::to_string(&fp_val).unwrap_or_default());
      } else if fp_val.as_object().map(|m| m.is_empty()).unwrap_or(false) {
        // 空对象表示"使用本机真实指纹"的 legacy 模式，原样保留
        config.fingerprint = Some("{}".to_string());
      } else if config.identity_id.is_none() {
        log::debug!(
          "Cloud env has legacy fingerprint_settings; skipping fingerprint apply (Wayfern will auto-generate)"
        );
      }
    }

    // identity 模式优先：有 identity_id 时清除 fingerprint
    if config.identity_id.is_some() {
      config.fingerprint = None;
    }
  }

  config
}

/// 根据主机系统创建默认 WayfernConfig
fn default_wayfern_config_for_host() -> crate::wayfern_manager::WayfernConfig {
  use crate::wayfern_manager::WayfernConfig;

  let mut config = WayfernConfig::default();
  #[cfg(target_os = "windows")]
  {
    config.os = Some("windows".to_string());
  }
  #[cfg(target_os = "macos")]
  {
    config.os = Some("macos".to_string());
  }
  #[cfg(target_os = "linux")]
  {
    config.os = Some("linux".to_string());
  }
  config
}

/// 将 WayfernConfig 转换为 fingerprint_config JSON 字符串（用于 sync_cloud_env）
fn wayfern_config_to_fingerprint_json(config: &crate::wayfern_manager::WayfernConfig) -> String {
  // 顶层 timezone/language/interfaceLanguage 回填「用户声明」的值（location 中带
  // __declared_* 标记的字段）；未声明的字段保持 "ip"（跟随出口 IP），避免把
  // 代理 geoip 填充值误写成声明。
  let mut tz = "ip".to_string();
  let mut lang = "ip".to_string();
  let mut ilang = "ip".to_string();
  if let Some(loc_str) = config.location.as_deref() {
    if let Ok(loc_val) = serde_json::from_str::<serde_json::Value>(loc_str) {
      let pick = |key: &str| {
        loc_val
          .get(key)
          .and_then(|v| v.as_str())
          .map(str::trim)
          .filter(|s| !s.is_empty() && *s != "ip")
          .map(|s| s.to_string())
      };
      let declared_tz = loc_val
        .get("__declared_timezone")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      let declared_lang = loc_val
        .get("__declared_language")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      let declared_ilang = loc_val
        .get("__declared_interfaceLanguage")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      if declared_tz {
        if let Some(v) = pick("timezone") {
          tz = v;
        }
      }
      if declared_lang {
        if let Some(v) = pick("language") {
          lang = v;
        }
      }
      // interfaceLanguage 只有在用户显式声明时才回填（location 里带声明标记）；
      // 未声明保持 "ip"（跟随出口 IP），避免清除声明后 location 残留旧值复活。
      if declared_ilang {
        if let Some(v) = pick("interfaceLanguage") {
          ilang = v;
        }
      }
    }
  }

  let mut obj = serde_json::json!({
    "os": config.os.as_deref().unwrap_or("windows"),
    "timezone": tz,
    "language": lang,
    "interfaceLanguage": ilang,
    "geolocation": "ip",
    "geolocationPrompt": "allow",
  });

  if let Some(ref id) = config.identity_id {
    obj["identity_id"] = serde_json::Value::String(id.clone());
  }

  if let Some(ref fp) = config.fingerprint {
    if let Ok(mut fp_val) = serde_json::from_str::<serde_json::Value>(fp) {
      // 归一化后再上传：老模板生成的 Safari UA 不能从这里回写进云端库
      crate::wayfern_manager::WayfernManager::normalize_fingerprint_ua_payload(&mut fp_val);
      obj["fingerprint"] = fp_val;
    }
  }

  if let Some(ref loc) = config.location {
    if let Ok(loc_val) = serde_json::from_str::<serde_json::Value>(loc) {
      obj["location"] = loc_val.clone();
    }
  }

  serde_json::to_string(&obj).unwrap_or_else(|_| "{}".to_string())
}

/// Cloud-only: store proxy_node string directly as proxy_id with "node:" prefix.
/// No local proxy creation or lookup. The proxy_node is parsed at launch time
/// by cloud_proxy_manager::get_proxy_cloud_only.
async fn process_proxy_node(
  _app_handle: &tauri::AppHandle,
  proxy_node: Option<String>,
) -> Result<Option<String>, String> {
  let node = match proxy_node {
    Some(n) => n.trim().to_string(),
    None => return Ok(None),
  };
  if node.is_empty() {
    return Ok(None);
  }

  log_bwbrowser(
    "launch_account",
    &format!(
      "  process_proxy_node: using node: prefix, length={}",
      node.len()
    ),
  );
  Ok(Some(format!(
    "{}{}",
    crate::cloud_proxy_manager::NODE_PREFIX,
    node
  )))
}

#[allow(dead_code)]
async fn process_proxy_node_legacy(
  app_handle: &tauri::AppHandle,
  proxy_node: Option<String>,
) -> Result<Option<String>, String> {
  let node = match proxy_node {
    Some(n) => n.trim().to_string(),
    None => return Ok(None),
  };
  if node.is_empty() {
    return Ok(None);
  }

  // VLESS/Trojan: proxy_node 就是完整 URI（vless://... 或 trojan://...）
  if node.starts_with("vless://") || node.starts_with("trojan://") {
    let proxy_type = if node.starts_with("vless://") {
      "vless"
    } else {
      "trojan"
    };
    let vless_uri = node.clone();
    log_bwbrowser(
      "launch_account",
      &format!(
        "  process_proxy_node: {} URI 长度={}",
        proxy_type,
        vless_uri.len()
      ),
    );

    // 尝试从已有代理中匹配（按 URI 匹配）
    let all_proxies = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
    if let Some(existing) = all_proxies.iter().find(|p| {
      p.proxy_settings.proxy_type.eq_ignore_ascii_case(proxy_type)
        && p
          .proxy_settings
          .vless_uri
          .as_deref()
          .is_some_and(|uri| uri == vless_uri)
    }) {
      log_bwbrowser(
        "launch_account",
        &format!("  复用已有 {} 代理: id={}", proxy_type, existing.id),
      );
      return Ok(Some(existing.id.clone()));
    }

    // 新建 VLESS/Trojan 代理
    let proxy_name = format!("云_{}_{}", proxy_type, trunc(&vless_uri, 40));
    let settings = crate::browser::ProxySettings {
      proxy_type: proxy_type.to_string(),
      host: String::new(),
      port: 0,
      username: None,
      password: None,
      vless_uri: Some(vless_uri.clone()),
    };

    let stored = crate::proxy_manager::PROXY_MANAGER
      .create_stored_proxy(app_handle, proxy_name.clone(), settings)
      .map_err(|e| format!("创建 {} 代理失败: {}", proxy_type, e))?;

    log_bwbrowser(
      "launch_account",
      &format!(
        "  新建本地 {} 代理: id={}, name={}",
        proxy_type, stored.id, stored.name
      ),
    );

    // VLESS/Trojan 代理的时区在设置代理时检测，启动时不检测。
    let host = if vless_uri.starts_with("trojan://") {
      crate::xray::parse_trojan_uri(&vless_uri)
        .ok()
        .map(|p| p.config.address.clone())
    } else {
      crate::xray::parse_vless_uri(&vless_uri)
        .ok()
        .map(|p| p.config.address.clone())
    };
    if let Some(host) = host {
      log_bwbrowser(
        "launch_account",
        "  新建 VLESS/Trojan 代理跳过时区检测（仅在设置代理时检测）",
      );
      // 同步到云端（不带时区）
      let _ = BWBROWSER_AUTH
        .sync_cloud_proxy(
          None,
          &proxy_name,
          proxy_type,
          &host,
          0,
          None,
          None,
          Some(&vless_uri),
          None,
          None,
          None,
          None,
        )
        .await;
    }

    return Ok(Some(stored.id));
  }

  // HTTP/SOCKS5: 格式为 type:host:port:user:pass 或旧格式 host:port:user:pass
  let parts: Vec<&str> = node.split(':').collect();
  if parts.len() < 2 {
    return Ok(None);
  }

  const KNOWN_PROXY_TYPES: &[&str] = &["http", "socks5"];
  let (proxy_type, host_idx) = {
    let first = parts[0].to_lowercase();
    if KNOWN_PROXY_TYPES.contains(&first.as_str()) {
      (first, 1usize)
    } else {
      ("http".to_string(), 0usize)
    }
  };

  let remaining = &parts[host_idx..];
  if remaining.len() < 2 {
    return Ok(None);
  }

  let host = remaining[0].to_string();
  let port: u16 = remaining[1]
    .parse()
    .map_err(|_| format!("代理端口无效: {}", remaining[1]))?;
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

  let all_proxies = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  if let Some(existing) = all_proxies
    .iter()
    .find(|p| p.proxy_settings.host == host && p.proxy_settings.port == port)
  {
    log_bwbrowser(
      "launch_account",
      &format!("  复用已有代理: id={}, {}:{}", existing.id, host, port),
    );
    // 启动时不检测时区，只读本地DB缓存。
    // 时区检测只在设置代理时（bwbrowser_update_account_proxy）做一次。
    if let Some(ref tz) = existing.geo_timezone {
      if !tz.is_empty() {
        log_bwbrowser(
          "launch_account",
          &format!("  ✓ 代理使用本地缓存时区: {}", tz),
        );
      } else {
        log_bwbrowser(
          "launch_account",
          "  ⚠ 代理本地无时区，请在账号设置中重新设置代理以检测时区",
        );
      }
    } else {
      log_bwbrowser(
        "launch_account",
        "  ⚠ 代理本地无时区，请在账号设置中重新设置代理以检测时区",
      );
    }
    return Ok(Some(existing.id.clone()));
  }

  let proxy_name = format!("云_{}:{}", host, port);
  let settings = crate::browser::ProxySettings {
    proxy_type: proxy_type.clone(),
    host: host.clone(),
    port,
    username: username.clone(),
    password: password.clone(),
    vless_uri: None,
  };

  let stored = crate::proxy_manager::PROXY_MANAGER
    .create_stored_proxy(app_handle, proxy_name.clone(), settings)
    .map_err(|e| format!("创建代理失败: {}", e))?;

  log_bwbrowser(
    "launch_account",
    &format!("  新建本地代理: id={}, name={}", stored.id, stored.name),
  );

  // 启动时不检测时区。时区在设置代理时（bwbrowser_update_account_proxy）检测。
  // 新建代理时留空，后续设置代理时会自动检测并写入。
  log_bwbrowser(
    "launch_account",
    "  新建代理跳过时区检测（仅在设置代理时检测）",
  );

  match BWBROWSER_AUTH
    .sync_cloud_proxy(
      None,
      &proxy_name,
      &proxy_type,
      &host,
      port as i64,
      username.as_deref(),
      password.as_deref(),
      None,
      None,
      None,
      None,
      None,
    )
    .await
  {
    Ok(cloud_id) => {
      log_bwbrowser(
        "launch_account",
        &format!("  ✓ 代理已同步到云端: cloud_id={}", cloud_id),
      );
    }
    Err(e) => {
      log_bwbrowser_error("launch_account", &format!("  同步到云端失败: {}", e));
    }
  }

  Ok(Some(stored.id))
}

/// 通过代理获取出口 IP 对应的完整地理位置信息
/// 包括 timezone、language、latitude、longitude
/// 用于写入 Wayfern identity document，使浏览器启动时就应用正确的指纹
#[derive(Clone)]
pub struct ProxyGeoInfo {
  pub timezone: String,
  pub language: String,
  pub latitude: Option<f64>,
  pub longitude: Option<f64>,
}

/// 通过多个在线 API 交叉验证 IP 的时区信息。
/// 查询 ipwho.is、ip-api.com、ip2location.io 三个源，
/// 多数投票确定时区。ipwho.is 和 ip-api.com 返回时区名，
/// ip2location.io 返回 offset，用坐标推时区名。
pub async fn resolve_timezone_online(ip: &str) -> Option<ProxyGeoInfo> {
  let client = reqwest::Client::builder()
    .timeout(std::time::Duration::from_secs(10))
    .build()
    .ok()?;

  // 并行查 3 个源
  let (r1, r2, r3) = tokio::join!(
    query_ipwho_is(&client, ip),
    query_ip_api_com(&client, ip),
    query_ip2location_io(&client, ip),
  );

  let mut sources: Vec<(String, String, Option<f64>, Option<f64>)> = Vec::new();
  // (source_name, timezone, lat, lon)

  if let Some(ref g) = r1 {
    sources.push((
      "ipwho.is".into(),
      g.timezone.clone(),
      g.latitude,
      g.longitude,
    ));
  }
  if let Some(ref g) = r2 {
    sources.push((
      "ip-api.com".into(),
      g.timezone.clone(),
      g.latitude,
      g.longitude,
    ));
  }
  if let Some(ref g) = r3 {
    sources.push((
      "ip2location.io".into(),
      g.timezone.clone(),
      g.latitude,
      g.longitude,
    ));
  }

  if sources.is_empty() {
    log::warn!(
      "resolve_timezone_online: all 3 API sources failed for ip={}",
      ip
    );
    return None;
  }

  // 打印各源结果
  for (name, tz, lat, lon) in &sources {
    log::info!("  [{}] tz={}, lat={:?}, lon={:?}", name, tz, lat, lon);
  }

  // 如果有 ip2location.io 的结果，检查它的坐标和另外两个源是否一致
  // ip2location.io 和 BrowserScan 用同一数据库，坐标更可靠
  // 当 ip2location.io 的坐标和 ipwho.is/ip-api.com 坐标差距 > 5度时，
  // 说明在线 API 坐标不准，以 ip2location.io 为准
  if let Some(ref ip2) = r3 {
    let ip2_lat = ip2.latitude.unwrap_or(0.0);
    let ip2_lon = ip2.longitude.unwrap_or(0.0);

    let mut coords_disagree = false;
    for (name, _, lat, lon) in &sources {
      if name == "ip2location.io" {
        continue;
      }
      if let (Some(la), Some(lo)) = (lat, lon) {
        let dist = ((la - ip2_lat).powi(2) + (lo - ip2_lon).powi(2)).sqrt();
        if dist > 5.0 {
          log::info!(
            "  ⚠ {} coords ({},{}) vs ip2location ({},{}) → distance={}, using ip2location",
            name,
            la,
            lo,
            ip2_lat,
            ip2_lon,
            dist
          );
          coords_disagree = true;
        }
      }
    }

    if coords_disagree {
      log::info!(
        "resolve_timezone_online: ip={} → timezone={} (ip2location.io override, coords disagree)",
        ip,
        ip2.timezone
      );
      return Some(ip2.clone());
    }
  }

  // 多数投票
  let mut vote: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
  for (_, tz, _, _) in &sources {
    *vote.entry(tz.clone()).or_default() += 1;
  }
  let winner = vote
    .iter()
    .max_by_key(|(_, n)| *n)
    .map(|(tz, _)| tz.clone());

  // 多数票
  if let Some(tz) = winner {
    let (win_lat, win_lon) = sources
      .iter()
      .find(|(_, t, _, _)| t == &tz)
      .map(|(_, _, lat, lon)| (*lat, *lon))
      .unwrap_or((None, None));
    log::info!(
      "resolve_timezone_online: ip={} → timezone={} (majority vote)",
      ip,
      tz
    );
    return Some(ProxyGeoInfo {
      timezone: tz,
      language: "en-US".to_string(),
      latitude: win_lat,
      longitude: win_lon,
    });
  }

  // 无多数票（三方各不同），用 ipwho.is 的结果
  log::warn!("resolve_timezone_online: no majority, using first source");
  r1.or(r2).or(r3)
}

/// 查 ipwho.is — 返回时区名
async fn query_ipwho_is(client: &reqwest::Client, ip: &str) -> Option<ProxyGeoInfo> {
  let resp = client
    .get(format!("https://ipwho.is/{}", ip))
    .send()
    .await
    .ok()?;
  if !resp.status().is_success() {
    return None;
  }
  let json: serde_json::Value = resp.json().await.ok()?;
  let timezone = json
    .get("timezone")
    .and_then(|t| t.get("id"))
    .and_then(|t| t.as_str())?;
  let country = json
    .get("country_code")
    .and_then(|c| c.as_str())
    .unwrap_or("US");
  let latitude = json.get("latitude").and_then(|v| v.as_f64());
  let longitude = json.get("longitude").and_then(|v| v.as_f64());
  let language = if country == "US" {
    "en-US".to_string()
  } else if country == "GB" {
    "en-GB".to_string()
  } else {
    "en".to_string()
  };
  Some(ProxyGeoInfo {
    timezone: timezone.to_string(),
    language,
    latitude,
    longitude,
  })
}

/// 查 ip-api.com — 返回时区名
async fn query_ip_api_com(client: &reqwest::Client, ip: &str) -> Option<ProxyGeoInfo> {
  let resp = client
    .get(format!("http://ip-api.com/json/{}", ip))
    .send()
    .await
    .ok()?;
  if !resp.status().is_success() {
    return None;
  }
  let json: serde_json::Value = resp.json().await.ok()?;
  let timezone = json.get("timezone").and_then(|t| t.as_str())?;
  let country = json
    .get("countryCode")
    .and_then(|c| c.as_str())
    .unwrap_or("US");
  let latitude = json.get("lat").and_then(|v| v.as_f64());
  let longitude = json.get("lon").and_then(|v| v.as_f64());
  let language = if country == "US" {
    "en-US".to_string()
  } else if country == "GB" {
    "en-GB".to_string()
  } else {
    "en".to_string()
  };
  Some(ProxyGeoInfo {
    timezone: timezone.to_string(),
    language,
    latitude,
    longitude,
  })
}

/// 查 ip2location.io — 返回 offset + 坐标，用坐标推时区名
async fn query_ip2location_io(client: &reqwest::Client, ip: &str) -> Option<ProxyGeoInfo> {
  let resp = client
    .get(format!("https://api.ip2location.io/?ip={}", ip))
    .send()
    .await
    .ok()?;
  if !resp.status().is_success() {
    return None;
  }
  let json: serde_json::Value = resp.json().await.ok()?;
  let latitude = json.get("latitude").and_then(|v| v.as_f64());
  let longitude = json.get("longitude").and_then(|v| v.as_f64());
  let country = json
    .get("country_code")
    .and_then(|c| c.as_str())
    .unwrap_or("US");

  // ip2location.io 返回 offset 如 "-04:00"，不是时区名
  // 用坐标推时区（比 offset 更准，offset 受 DST 影响）
  let timezone = offset_and_coords_to_timezone(
    json.get("time_zone").and_then(|t| t.as_str()),
    latitude,
    longitude,
    country,
  )?;
  let language = if country == "US" {
    "en-US".to_string()
  } else if country == "GB" {
    "en-GB".to_string()
  } else {
    "en".to_string()
  };
  Some(ProxyGeoInfo {
    timezone,
    language,
    latitude,
    longitude,
  })
}

/// 用 offset 和坐标推时区名。
/// offset 只能区分 UTC 偏移，坐标能区分东西海岸。
/// US 时区分界（粗略，基于经度）：
///   lon > -83.5  → America/New_York (Eastern)
///   -97 > lon >= -83.5 → America/Chicago (Central)
///   -115 > lon >= -97 → America/Denver (Mountain)
///   lon >= -115 → America/Los_Angeles (Pacific)
fn offset_and_coords_to_timezone(
  offset: Option<&str>,
  lat: Option<f64>,
  lon: Option<f64>,
  country: &str,
) -> Option<String> {
  // 非 US 用 offset 直接映射常见时区
  if country != "US" {
    if let Some(off) = offset {
      return Some(offset_to_timezone(off, country));
    }
    // 无 offset，用坐标兜底
    if let (Some(_), Some(lon_val)) = (lat, lon) {
      return Some(non_us_coords_to_timezone(lon_val, country));
    }
    return None;
  }

  // US：用经度推时区（更准，不受 DST 影响）
  if let Some(lon_val) = lon {
    let tz = if lon_val > -83.5 {
      "America/New_York"
    } else if lon_val > -97.0 {
      "America/Chicago"
    } else if lon_val > -115.0 {
      "America/Denver"
    } else {
      "America/Los_Angeles"
    };
    log::info!("  ip2location.io: lon={} → {}", lon_val, tz);
    return Some(tz.to_string());
  }

  // 无坐标，用 offset 推
  if let Some(off) = offset {
    return Some(offset_to_timezone(off, country));
  }

  None
}

/// 用 UTC offset 推时区（仅 US，粗略，仅坐标缺失时用）
fn offset_to_timezone(offset: &str, country: &str) -> String {
  if country == "US" {
    match offset {
      "-04:00" | "-05:00" => "America/New_York".to_string(),
      "-06:00" => "America/Chicago".to_string(),
      "-07:00" => "America/Denver".to_string(),
      "-08:00" => "America/Los_Angeles".to_string(),
      _ => "America/New_York".to_string(),
    }
  } else if country == "GB" {
    "Europe/London".to_string()
  } else if country == "JP" {
    "Asia/Tokyo".to_string()
  } else if country == "DE" || country == "FR" || country == "IT" || country == "ES" {
    "Europe/Berlin".to_string()
  } else {
    "America/New_York".to_string()
  }
}

/// 非 US 坐标推时区（非常粗略）
fn non_us_coords_to_timezone(lon: f64, country: &str) -> String {
  if country == "GB" {
    "Europe/London".to_string()
  } else if country == "JP" {
    "Asia/Tokyo".to_string()
  } else if lon > -10.0 && lon < 40.0 {
    "Europe/Berlin".to_string()
  } else if lon >= 40.0 {
    "Asia/Tokyo".to_string()
  } else {
    "America/New_York".to_string()
  }
}

/// 启动浏览器时读取代理时区。
/// 对于 node: 前缀的 proxy_id，直接解析 proxy_node 提取 host，从云端查找时区。
/// 对于本地 UUID，优先读本地DB；本地DB无时区时从云端同步。
/// 云端也无时区时，自动通过代理 IP 在线查询 geoip。
/// 启动时把解析到的代理时区回传云端（仅更新已有云端代理记录，不新建；失败不影响启动）。
/// 结束后 emit proxy-geo-updated 通知前端刷新账号列表（前端仅将 account_id 用于清除 pending，refresh 无条件执行）。
async fn sync_proxy_timezone_to_cloud(app_handle: &tauri::AppHandle, host: &str, timezone: &str) {
  if host.is_empty() || timezone.is_empty() {
    return;
  }
  match BWBROWSER_AUTH.list_cloud_proxies(None).await {
    Ok(cloud_proxies) => {
      let matching = cloud_proxies.iter().find(|p| p.host == host);
      if let Some(cp) = matching {
        log_bwbrowser(
          "launch_account",
          &format!(
            "  → 回传时区到云端代理: cloud_id={}, timezone={}",
            cp.proxy_id, timezone
          ),
        );
        match BWBROWSER_AUTH
          .sync_cloud_proxy(
            Some(cp.proxy_id),
            &cp.proxy_name.clone().unwrap_or_default(),
            &cp.proxy_type,
            &cp.host,
            cp.port,
            cp.username.as_deref(),
            cp.password.as_deref(),
            cp.country.as_deref(),
            cp.city.as_deref(),
            Some(timezone),
            cp.protocol_config.as_deref(),
            None,
          )
          .await
        {
          Ok(_) => log_bwbrowser(
            "launch_account",
            &format!("  ✓ 时区已回传到服务器: timezone={}", timezone),
          ),
          Err(e) => log_bwbrowser(
            "launch_account",
            &format!("  ⚠ 时区回传失败（不影响启动）: {}", e),
          ),
        }
      } else {
        log_bwbrowser(
          "launch_account",
          &format!(
            "  → 云端无此代理(host={})，跳过时区回传（不自动新建）",
            host
          ),
        );
      }
    }
    Err(e) => log_bwbrowser(
      "launch_account",
      &format!("  ⚠ 拉取云端代理列表失败，跳过时区回传: {}", e),
    ),
  }
  let _ = app_handle.emit(
    "proxy-geo-updated",
    serde_json::json!({ "host": host, "timezone": timezone }),
  );
}

async fn resolve_geo_from_proxy(proxy_id: Option<&str>) -> Option<ProxyGeoInfo> {
  let proxy_id = proxy_id?;
  log_bwbrowser(
    "proxy_geo",
    &format!("  → 开始解析代理时区: proxy_id={}", proxy_id),
  );

  // node: 前缀 — 直接从 proxy_node 解析 host，查云端时区
  if let Some(node) = proxy_id.strip_prefix(crate::cloud_proxy_manager::NODE_PREFIX) {
    let settings = crate::cloud_proxy_manager::parse_proxy_node(node)?;
    let host = if !settings.host.is_empty() {
      settings.host.clone()
    } else if let Some(ref uri) = settings.vless_uri {
      // VLESS/Trojan: parse host from URI
      if uri.starts_with("trojan://") {
        crate::xray::parse_trojan_uri(uri)
          .ok()
          .map(|p| p.config.address.clone())
          .unwrap_or_default()
      } else {
        crate::xray::parse_vless_uri(uri)
          .ok()
          .map(|p| p.config.address.clone())
          .unwrap_or_default()
      }
    } else {
      String::new()
    };
    if host.is_empty() {
      return None;
    }
    log_bwbrowser("proxy_geo", &format!("  → node: 代理, host={}", host));
    if let Ok(cloud_proxies) = BWBROWSER_AUTH.list_cloud_proxies(None).await {
      for cp in &cloud_proxies {
        if cp.host == host {
          if let Some(ref tz) = cp.timezone {
            if !tz.is_empty() {
              log_bwbrowser(
                "proxy_geo",
                &format!("  ✓ 命中云端代理时区: host={}, timezone={}", host, tz),
              );
              return Some(ProxyGeoInfo {
                timezone: tz.clone(),
                language: "en-US".to_string(),
                latitude: None,
                longitude: None,
              });
            }
          }
        }
      }
    }
    // 云端无时区 → 在线 geoip 查询
    log_bwbrowser(
      "proxy_geo",
      &format!("  ⚠ 云端无时区，在线 geoip 查询: host={}", host),
    );
    if let Some(geo) = resolve_timezone_online(&host).await {
      log_bwbrowser(
        "proxy_geo",
        &format!(
          "  ✓ 在线 geoip 解析成功: host={}, timezone={}, language={}",
          host, geo.timezone, geo.language
        ),
      );
      return Some(geo);
    }
    log_bwbrowser_error(
      "proxy_geo",
      &format!("  ✗ 未找到代理时区（云端+在线均无）: host={}", host),
    );
    return None;
  }

  // Legacy local UUID
  let local_proxy = crate::proxy_manager::PROXY_MANAGER
    .get_stored_proxies()
    .into_iter()
    .find(|p| p.id == proxy_id);

  if let Some(stored) = local_proxy.as_ref() {
    if let Some(ref tz) = stored.geo_timezone {
      if !tz.is_empty() {
        log_bwbrowser(
          "proxy_geo",
          &format!(
            "  ✓ 命中本地代理时区: host={}, timezone={}",
            stored.proxy_settings.host, tz
          ),
        );
        return Some(ProxyGeoInfo {
          timezone: tz.clone(),
          language: "en-US".to_string(),
          latitude: None,
          longitude: None,
        });
      }
    }

    log_bwbrowser(
      "proxy_geo",
      &format!(
        "  ⚠ 本地无时区，查云端: host={}",
        stored.proxy_settings.host
      ),
    );
    if let Ok(cloud_proxies) = BWBROWSER_AUTH.list_cloud_proxies(None).await {
      for cp in &cloud_proxies {
        if cp.host == stored.proxy_settings.host {
          if let Some(ref tz) = cp.timezone {
            if !tz.is_empty() {
              log_bwbrowser(
                "proxy_geo",
                &format!(
                  "  ✓ 从云端取得时区: host={}, timezone={}",
                  stored.proxy_settings.host, tz
                ),
              );
              crate::proxy_manager::PROXY_MANAGER.update_proxy_geo(proxy_id, Some(tz.clone()));
              return Some(ProxyGeoInfo {
                timezone: tz.clone(),
                language: "en-US".to_string(),
                latitude: None,
                longitude: None,
              });
            }
          }
        }
      }
    }

    // 本地和云端都无时区 → 在线 geoip 查询
    let proxy_host = &stored.proxy_settings.host;
    log_bwbrowser(
      "proxy_geo",
      &format!(
        "  ⚠ 本地/云端均无时区，在线 geoip 查询: host={}",
        proxy_host
      ),
    );
    if let Some(geo) = resolve_timezone_online(proxy_host).await {
      log_bwbrowser(
        "proxy_geo",
        &format!(
          "  ✓ 在线 geoip 解析成功: host={}, timezone={}, language={}",
          proxy_host, geo.timezone, geo.language
        ),
      );
      crate::proxy_manager::PROXY_MANAGER.update_proxy_geo(proxy_id, Some(geo.timezone.clone()));
      return Some(geo);
    }
    log_bwbrowser_error(
      "proxy_geo",
      &format!(
        "  ✗ 未找到代理时区（本地/云端/在线均无）: host={}",
        proxy_host
      ),
    );
  } else {
    log_bwbrowser_error(
      "proxy_geo",
      &format!("  ✗ 本地代理库中找不到: proxy_id={}", proxy_id),
    );
  }

  None
}

/// 根据 env_uuid 从云端环境构建 WayfernConfig
/// 返回 (config, new_env_uuid)
/// 如果环境在服务器上找到，new_env_uuid 为 None
/// 如果创建了新环境，new_env_uuid 为新的 UUID
/// geo_info 用于创建新环境时写入时区/语言（从代理 IP 解析）
async fn build_wayfern_config(
  env_uuid: Option<&str>,
  account_name: Option<&str>,
  platform: Option<&str>,
  account_id: i64,
  geo_info: Option<&ProxyGeoInfo>,
) -> (
  Option<crate::wayfern_manager::WayfernConfig>,
  Option<String>,
) {
  let env_name = match (platform, account_name) {
    (Some(p), Some(n)) => format!("[{}] {} (cloud)", p, n),
    (Some(p), None) => format!("[{}] cloud_env", p),
    (None, Some(n)) => format!("{} (cloud)", n),
    (None, None) => "Cloud Environment".to_string(),
  };

  // 账号没有 env_uuid，自动创建新环境
  let uuid = match env_uuid {
    Some(u) if !u.is_empty() => u.to_string(),
    _ => {
      log_bwbrowser("launch_account", "  账号无环境，自动创建...");
      let mut config = default_wayfern_config_for_host();
      if let Some(geo) = geo_info {
        let lang = &geo.language;
        let langs_arr = if lang.contains('-') {
          vec![
            lang.clone(),
            lang.split('-').next().unwrap_or("en").to_string(),
          ]
        } else {
          vec![lang.clone()]
        };
        let tz_offset = calc_timezone_offset_minutes(&geo.timezone);
        let loc = serde_json::json!({
          "timezone": geo.timezone,
          "language": geo.language,
          "languages": langs_arr,
          "latitude": geo.latitude,
          "longitude": geo.longitude,
          "timezoneOffset": tz_offset,
          "accuracy": 100,
        });
        config.location = Some(serde_json::to_string(&loc).unwrap_or_default());
        log_bwbrowser(
          "launch_account",
          &format!(
            "  创建环境时写入时区: {}, language={}, languages={:?}, offset={}",
            geo.timezone, geo.language, langs_arr, tz_offset
          ),
        );
      } else {
        log_bwbrowser("launch_account", "  ⚠️ 无代理 geoip，环境将不带时区创建");
      }
      let fp_json = wayfern_config_to_fingerprint_json(&config);
      let new_uuid = uuid::Uuid::new_v4().to_string();
      match BWBROWSER_AUTH
        .sync_cloud_env(
          &new_uuid,
          &env_name,
          Some(&format!("Cloud account: {}", account_name.unwrap_or(""))),
          "chromium",
          Some(&fp_json),
          None,
          None,
          "ready",
        )
        .await
      {
        Ok(_) => {
          log_bwbrowser(
            "launch_account",
            &format!("  ✓ 新环境已创建: uuid={}", new_uuid),
          );
          match bwbrowser_update_account_env(account_id, Some(new_uuid.clone())).await {
            Ok(_) => log_bwbrowser("launch_account", "  ✓ 账号 env_uuid 已更新"),
            Err(e) => log_bwbrowser_error(
              "launch_account",
              &format!("  更新账号 env_uuid 失败: {}", e),
            ),
          }
          return (Some(config), Some(new_uuid));
        }
        Err(e) => {
          log_bwbrowser_error("launch_account", &format!("  创建新环境失败: {}", e));
          return (Some(config), None);
        }
      }
    }
  };

  match BWBROWSER_AUTH.list_cloud_envs(None).await {
    Ok(envs) => {
      if let Some(env) = envs.iter().find(|e| e.env_uuid == uuid) {
        log_bwbrowser(
          "launch_account",
          &format!("  找到云端环境: uuid={}, name={}", env.env_uuid, env.name),
        );
        let mut config = env_fingerprint_to_wayfern_config(&env.fingerprint_config);
        if config.os.is_none() {
          config.os = default_wayfern_config_for_host().os;
        }
        // 用代理 geoip 补齐 location：声明的时区/语言保留声明值，未声明的用出口 geoip 填充
        if let Some(geo) = geo_info {
          fill_location_from_geoip(&mut config, geo);
          // 同步更新到服务器
          let fp_json = wayfern_config_to_fingerprint_json(&config);
          let _ = BWBROWSER_AUTH
            .sync_cloud_env(
              &uuid,
              &env_name,
              Some(&format!("Cloud account: {}", account_name.unwrap_or(""))),
              "chromium",
              Some(&fp_json),
              None,
              None,
              "ready",
            )
            .await;
          log_bwbrowser("launch_account", "  ✓ 时区已同步到云端环境");
        }
        (Some(config), None)
      } else {
        log_bwbrowser(
          "launch_account",
          &format!("  环境 uuid={} 不在当前用户列表中，尝试直接获取...", uuid),
        );
        match BWBROWSER_AUTH.get_cloud_env_by_uuid(&uuid).await {
          Ok(env) => {
            log_bwbrowser(
              "launch_account",
              &format!("  ✓ 通过UUID找到环境: name={}", env.name),
            );
            let mut config = env_fingerprint_to_wayfern_config(&env.fingerprint_config);
            if config.os.is_none() {
              config.os = default_wayfern_config_for_host().os;
            }
            if let Some(geo) = geo_info {
              fill_location_from_geoip(&mut config, geo);
            }
            return (Some(config), None);
          }
          Err(e) => {
            log_bwbrowser(
              "launch_account",
              &format!("  直接获取环境失败: {}，创建新环境", e),
            );
          }
        }
        let mut config = default_wayfern_config_for_host();
        if let Some(geo) = geo_info {
          let lang = &geo.language;
          let langs_arr = if lang.contains('-') {
            vec![
              lang.clone(),
              lang.split('-').next().unwrap_or("en").to_string(),
            ]
          } else {
            vec![lang.clone()]
          };
          let tz_offset = calc_timezone_offset_minutes(&geo.timezone);
          let loc = serde_json::json!({
            "timezone": geo.timezone,
            "language": geo.language,
            "languages": langs_arr,
            "latitude": geo.latitude,
            "longitude": geo.longitude,
            "timezoneOffset": tz_offset,
            "accuracy": 100,
          });
          config.location = Some(serde_json::to_string(&loc).unwrap_or_default());
          log_bwbrowser(
            "launch_account",
            &format!(
              "  创建环境时写入: timezone={}, language={}, languages={:?}, offset={}",
              geo.timezone, geo.language, langs_arr, tz_offset
            ),
          );
        }
        let fp_json = wayfern_config_to_fingerprint_json(&config);

        // 先用原 UUID 尝试创建（环境真的不存在的情况）
        log_bwbrowser("launch_account", "  尝试用原 UUID 创建环境...");
        let sync_result = BWBROWSER_AUTH
          .sync_cloud_env(
            &uuid,
            &env_name,
            Some(&format!("Cloud account: {}", account_name.unwrap_or(""))),
            "chromium",
            Some(&fp_json),
            None,
            None,
            "ready",
          )
          .await;

        match sync_result {
          Ok(_) => {
            log_bwbrowser(
              "launch_account",
              &format!("  ✓ 环境已创建（使用原 UUID）: {}", uuid),
            );
            (Some(config), None)
          }
          Err(e) => {
            // 原 UUID 创建失败（可能环境已存在但属于别人），生成新 UUID 创建
            log_bwbrowser(
              "launch_account",
              &format!("  原 UUID 创建失败: {}，生成新环境并更新账号绑定", e),
            );
            let new_uuid = uuid::Uuid::new_v4().to_string();
            match BWBROWSER_AUTH
              .sync_cloud_env(
                &new_uuid,
                &env_name,
                Some(&format!("Cloud account: {}", account_name.unwrap_or(""))),
                "chromium",
                Some(&fp_json),
                None,
                None,
                "ready",
              )
              .await
            {
              Ok(_) => {
                log_bwbrowser(
                  "launch_account",
                  &format!("  ✓ 新环境已创建: uuid={}", new_uuid),
                );
                match bwbrowser_update_account_env(account_id, Some(new_uuid.clone())).await {
                  Ok(_) => log_bwbrowser("launch_account", "  ✓ 账号 env_uuid 已更新"),
                  Err(e) => log_bwbrowser_error(
                    "launch_account",
                    &format!("  更新账号 env_uuid 失败: {}", e),
                  ),
                }
                (Some(config), Some(new_uuid))
              }
              Err(e) => {
                log_bwbrowser_error("launch_account", &format!("  创建新环境失败: {}", e));
                (Some(config), None)
              }
            }
          }
        }
      }
    }
    Err(e) => {
      log_bwbrowser_error(
        "launch_account",
        &format!("  获取云端环境失败: {}，使用默认配置", e),
      );
      (Some(default_wayfern_config_for_host()), None)
    }
  }
}

/// 由「账号名 + 数据库唯一 id」派生本地 profile 名。
/// 不同账号即使账号名相同（例如不同平台登记同一手机号）也各自独立，
/// 不会命中同一个浏览器环境。账号名为空时退回纯 id 派生名。
pub(crate) fn account_profile_name(account_name: &str, account_id: i64) -> String {
  let name = account_name.trim();
  if name.is_empty() {
    format!("account_{}", account_id)
  } else {
    format!("{}_{}", name, account_id)
  }
}

/// 查找账号对应的本地 profile（按「账号名_id」大小写不敏感匹配）。
fn find_account_profile(
  account_name: &str,
  account_id: i64,
) -> Option<crate::profile::types::BrowserProfile> {
  let pm = crate::profile::manager::ProfileManager::instance();
  let lookup_name = account_profile_name(account_name, account_id);
  match pm.list_profiles() {
    Ok(profiles) => profiles
      .into_iter()
      .find(|p| p.name.to_lowercase() == lookup_name.to_lowercase()),
    Err(_) => None,
  }
}

/// 账号浏览器已在运行时，把已有窗口弹出到前台并返回 true（调用方直接返回，不再启动）。
async fn focus_existing_account_browser(
  app_handle: &tauri::AppHandle,
  account_name: &str,
  account_id: i64,
) -> bool {
  let Some(profile) = find_account_profile(account_name, account_id) else {
    return false;
  };
  if !matches!(
    crate::profile::manager::ProfileManager::instance()
      .check_browser_status(app_handle.clone(), &profile)
      .await,
    Ok(true)
  ) {
    return false;
  }
  let focused = crate::window_focus::focus_running_browser_window(&profile).await;
  log_bwbrowser(
    "launch_account",
    &format!(
      "  账号 {account_name} 浏览器已在运行，跳过重复启动；弹出已有窗口: {}",
      if focused { "成功" } else { "未找到窗口" }
    ),
  );
  true
}

fn account_window_label(account_name: &str, phone_id: Option<&str>) -> String {
  let phone_id = phone_id.unwrap_or("").trim();
  if phone_id.is_empty() {
    account_name.trim().to_string()
  } else {
    format!("{}_{}", account_name.trim(), phone_id)
  }
}

/// 解析账号 start_urls JSON（{"include_platform":bool,"urls":[...]}，编辑账号维护）。
/// 兼容裸数组（视作 urls，平台网址保持打开）；未配置或解析失败返回 None（走旧行为）。
fn parse_account_start_urls(raw: Option<&str>) -> Option<(bool, Vec<String>)> {
  let raw = raw?.trim();
  if raw.is_empty() {
    return None;
  }
  let v: serde_json::Value = serde_json::from_str(raw).ok()?;
  let clean = |arr: Vec<serde_json::Value>| -> Vec<String> {
    arr
      .into_iter()
      .filter_map(|x| x.as_str().map(|s| s.trim().to_string()))
      .filter(|s| !s.is_empty())
      .collect()
  };
  match v {
    serde_json::Value::Array(arr) => Some((true, clean(arr))),
    obj => {
      let include_platform = obj
        .get("include_platform")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
      let urls = obj
        .get("urls")
        .and_then(|u| u.as_array())
        .map(|a| clean(a.to_vec()))
        .unwrap_or_default();
      Some((include_platform, urls))
    }
  }
}

/// 启动云端账号浏览器：自动查找/创建 profile、设置代理、绑定环境
#[tauri::command]
pub async fn bwbrowser_launch_account(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
  env_uuid: Option<String>,
  proxy_node: Option<String>,
  platform: Option<String>,
  // 爆文库入口专用（2026-11-20）：前端普通启动不传 → None；绑定账号启动传 baowenku.com auto_login URL
  override_url: Option<String>,
  // 按筛选条开派生页（2026-12-13）：前端筛选在哪个派生平台就传那个 code；全部/母平台传 None
  target_platform: Option<String>,
) -> Result<String, String> {
  // 启动成功与否都在 log_launch_to_server 上报（成功在 launch_account_impl 尾部上报，
  // 失败在这里统一上报），这样 logs.php 的"指纹浏览器"页能记录每次启动结果。
  let result = tokio::time::timeout(
    std::time::Duration::from_secs(70),
    launch_account_impl(
      app_handle.clone(),
      account_id,
      account_name.clone(),
      env_uuid.clone(),
      proxy_node.clone(),
      platform.clone(),
      override_url,
      target_platform,
    ),
  )
  .await
  .map_err(|_| "账号启动超时：启动流程超过 70 秒未完成，请重试".to_string())
  .and_then(|r| r);

  if let Err(ref e) = result {
    // environment 可能为空（首次启动），服务器端也会接收
    log_launch_to_server(
      account_id,
      &account_name,
      platform.as_deref(),
      "account",
      None,
      env_uuid.as_deref(),
      proxy_node.as_deref(),
      "failed",
      e,
    );
  }

  if result.is_ok() {
    spawn_account_browser_close_watcher(app_handle.clone(), account_id, account_name.clone());
  }

  result
}

/// 正在监视浏览器退出的账号 id 集合（避免同一账号重复挂监视任务）
static CLOSE_WATCHERS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<i64>>> =
  std::sync::OnceLock::new();

fn close_watchers() -> &'static std::sync::Mutex<std::collections::HashSet<i64>> {
  CLOSE_WATCHERS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()))
}

/// 后端错误码 JSON（{"code":...}）原样透传，让前端 translateBackendError 翻译；
/// 普通错误才加「启动浏览器失败」前缀（包了前缀的 JSON 前端解析不了，会显示原文）
fn passthrough_backend_error(e: String) -> String {
  let s = e.trim_start();
  if s.starts_with('{') && s.contains("\"code\"") {
    e
  } else {
    format!("启动浏览器失败: {e}")
  }
}

/// 向 profile 的 `Default/Preferences` 注入「保存密码 + 自动登录」两项，
/// 启用 Chromium 原生密码管理工具（账号「密码管理工具」开关开启时由启动链路调用）。
///
/// 仿 `browser::sync_color_scheme_pref` 的范式：读取已有 JSON -> 改/建字段 -> 写回。
/// 只改这两个开关，其它 prefs 保持不动；Preferences 文件不存在则先 seed。
/// 通行密钥（passkey）两项不做处理——它们绑定本机，跨机迁移会丢号，不纳入云端同步。
fn apply_password_manager_prefs(profile_data: &std::path::Path) -> Result<(), String> {
  let path = profile_data.join("Default").join("Preferences");
  if !path.is_file() {
    if let Some(parent) = path.parent() {
      std::fs::create_dir_all(parent).map_err(|e| format!("创建 profile 目录失败: {e}"))?;
    }
    std::fs::write(&path, b"{}").map_err(|e| format!("seed Preferences 失败: {e}"))?;
  }
  let mut prefs: serde_json::Value =
    serde_json::from_slice(&std::fs::read(&path).map_err(|e| format!("读 Preferences 失败: {e}"))?)
      .map_err(|e| format!("解析 Preferences 失败: {e}"))?;
  let obj = prefs
    .as_object_mut()
    .ok_or_else(|| "Preferences 不是 JSON 对象".to_string())?;
  obj.insert(
    "credentials_enable_service".to_string(),
    serde_json::Value::Bool(true),
  );
  obj.insert(
    "credentials_enable_autosignin".to_string(),
    serde_json::Value::Bool(true),
  );
  let bytes =
    serde_json::to_vec_pretty(&prefs).map_err(|e| format!("序列化 Preferences 失败: {e}"))?;
  std::fs::write(&path, bytes).map_err(|e| format!("写 Preferences 失败: {e}"))
}

/// 监视账号浏览器进程：退出后向前端发 `account-browser-closed`，用于清除「已启动」状态。
fn spawn_account_browser_close_watcher(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
) {
  {
    let mut set = close_watchers()
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !set.insert(account_id) {
      return; // 该账号已有监视任务在跑
    }
  }
  tauri::async_runtime::spawn(async move {
    watch_account_browser_close(app_handle, account_id, account_name).await;
    close_watchers()
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner())
      .remove(&account_id);
  });
}

async fn watch_account_browser_close(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
) {
  let pm = crate::profile::manager::ProfileManager::instance();
  let lookup_name = account_profile_name(&account_name, account_id);
  // 至少观察到一次「在运行」后，才把消失当作退出，避免启动瞬间进程列表
  // 尚未稳定造成误报；最长盯 24 小时，3 秒一查。
  let mut seen_running = false;
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(24 * 3600);
  loop {
    if std::time::Instant::now() >= deadline {
      return;
    }
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    let profile = match pm.list_profiles() {
      Ok(profiles) => profiles
        .into_iter()
        .find(|p| p.name.to_lowercase() == lookup_name.to_lowercase()),
      Err(_) => None,
    };
    let Some(profile) = profile else {
      return; // profile 被删除，无需再盯
    };
    match pm.check_browser_status(app_handle.clone(), &profile).await {
      Ok(running) => {
        if running {
          seen_running = true;
        } else if seen_running {
          // 账号「书签同步」开启：浏览器已退出。2026-11-26 改造：
          // 三路增量合并（base=启动下行记录的云端快照）——本地改动永远保留，
          // 只应用云端相对基准的增删改，然后把合并结果上行。绝不整文件覆盖。
          // 云端骤减异常（旧客户端空壳覆盖）时忽略云端删除、以本地为准恢复云端。
          if crate::account_flags::account_flag_enabled(
            crate::account_flags::AccountFlagKey::BookmarkSync,
            account_id,
          )
          .await
          {
            match BwbrowserAuthManager::read_local_bookmarks(&profile.id.to_string()) {
              Ok(Some(local)) if !local.trim().is_empty() => {
                let base = BwbrowserAuthManager::read_base_bookmarks(&profile.id.to_string())
                  .ok()
                  .flatten();
                match BWBROWSER_AUTH.get_bwbrowser_bookmarks(account_id).await {
                  Ok(Some((cloud, true))) if !cloud.trim().is_empty() => {
                    let merged = crate::bookmark_merge::merge(base.as_deref(), &local, &cloud);
                    if merged.used_fallback {
                      log_bwbrowser(
                        "bookmark_sync",
                        &format!(
                          "账号 {account_name} 书签合并解析失败，保守跳过上行（避免覆盖云端）"
                        ),
                      );
                    } else if crate::bookmark_merge::canon_eq(&merged.json, &cloud) {
                      let _ = BwbrowserAuthManager::write_base_bookmarks(
                        &profile.id.to_string(),
                        &merged.json,
                      );
                      log_bwbrowser(
                        "bookmark_sync",
                        &format!("账号 {account_name} 浏览器退出：书签与云端一致，跳过上行"),
                      );
                    } else {
                      match BWBROWSER_AUTH
                        .update_bwbrowser_bookmarks(account_id, &merged.json, true)
                        .await
                      {
                        Ok(()) => {
                          let _ = BwbrowserAuthManager::write_base_bookmarks(
                            &profile.id.to_string(),
                            &merged.json,
                          );
                          log_bwbrowser(
                            "bookmark_sync",
                            &format!(
                              "账号 {account_name} 浏览器退出：书签增量上行完成（云端+{} -{} ~{}，{} 字节）",
                              merged.cloud_added,
                              merged.cloud_deleted,
                              merged.cloud_updated,
                              merged.json.len()
                            ),
                          );
                        }
                        Err(e) => log_bwbrowser(
                          "bookmark_sync",
                          &format!("账号 {account_name} 书签上行失败（忽略）: {e}"),
                        ),
                      }
                    }
                  }
                  Ok(_) => {
                    // 云端无账号槽位内容（空/回落旧槽）：直接以本地建立槽位。
                    // 合并基线就是本地，避免用户级旧槽内容串进本账号。
                    match BWBROWSER_AUTH
                      .update_bwbrowser_bookmarks(account_id, &local, true)
                      .await
                    {
                      Ok(()) => {
                        let _ = BwbrowserAuthManager::write_base_bookmarks(
                          &profile.id.to_string(),
                          &local,
                        );
                        log_bwbrowser(
                          "bookmark_sync",
                          &format!(
                            "账号 {account_name} 浏览器退出：云端槽位为空，已建立书签（{} 字节）",
                            local.len()
                          ),
                        );
                      }
                      Err(e) => log_bwbrowser(
                        "bookmark_sync",
                        &format!("账号 {account_name} 书签上行失败（忽略）: {e}"),
                      ),
                    }
                  }
                  Err(e) => {
                    // 拉不到云端无法三路合并：原样上行本地但不开骤减豁免，服务端骤减保护兜底
                    match BWBROWSER_AUTH
                      .update_bwbrowser_bookmarks(account_id, &local, false)
                      .await
                    {
                      Ok(()) => log_bwbrowser(
                        "bookmark_sync",
                        &format!(
                          "账号 {account_name} 浏览器退出：云端不可达，按本地原样上行（{} 字节）",
                          local.len()
                        ),
                      ),
                      Err(e2) => log_bwbrowser(
                        "bookmark_sync",
                        &format!(
                          "账号 {account_name} 书签上行失败（忽略）: {e2}（云端拉取失败: {e}）"
                        ),
                      ),
                    }
                  }
                }
              }
              Ok(_) => log_bwbrowser(
                "bookmark_sync",
                &format!("账号 {account_name} 浏览器退出：本地无书签，跳过上行"),
              ),
              Err(e) => log_bwbrowser(
                "bookmark_sync",
                &format!("账号 {account_name} 读取本地书签失败（忽略）: {e}"),
              ),
            }
          }
          // 账号「密码管理工具」开启：浏览器已退出，把本地密码管理器数据
          // 上行云端（下行在 launch_account 里做三路合并；云端按账号分存，
          // 空数据不上传防止误覆盖）。上行前做骤减保护：本地条目数比上次
          // 上行腰斩以上时拒绝覆盖（疑似本地库损坏/解密失败），并保留 base
          // 不动，下次启动合并时本地为准。
          if crate::account_flags::account_flag_enabled(
            crate::account_flags::AccountFlagKey::PasswordManager,
            account_id,
          )
          .await
          {
            let profile_data = profile.get_profile_data_path(&pm.get_profiles_dir());
            match crate::password_sync::export_passwords(&profile_data) {
              Ok(Some(json)) => {
                // 骤减保护：与 base（上次上行内容）比较条目数。
                let prev = BwbrowserAuthManager::read_base_passwords(&profile_data);
                let prev_count = prev
                  .as_deref()
                  .and_then(crate::password_merge::count_entries)
                  .unwrap_or(0);
                let now_count = crate::password_merge::count_entries(&json).unwrap_or(0);
                if prev_count >= 8 && now_count * 2 <= prev_count {
                  log_bwbrowser(
                    "password_sync",
                    &format!(
                      "账号 {account_name} 浏览器退出：⚠️ 本地密码条目骤减（{} → {}），疑似损坏，拒绝上行覆盖云端（本地为准保护）",
                      prev_count, now_count
                    ),
                  );
                } else {
                  match BWBROWSER_AUTH
                    .update_bwbrowser_passwords(account_id, &json)
                    .await
                  {
                    Ok(()) => {
                      log_bwbrowser(
                        "password_sync",
                        &format!(
                          "账号 {account_name} 浏览器退出：密码管理器数据已上行云端（{} 字节）",
                          json.len()
                        ),
                      );
                      // base = 本次上行内容（下次启动合并的差分基准）
                      let _ = BwbrowserAuthManager::write_base_passwords(&profile_data, &json);
                    }
                    Err(e) => log_bwbrowser(
                      "password_sync",
                      &format!("账号 {account_name} 密码上行失败（忽略）: {e}"),
                    ),
                  }
                }
              }
              Ok(None) => log_bwbrowser(
                "password_sync",
                &format!("账号 {account_name} 浏览器退出：本地无保存密码，跳过上行"),
              ),
              Err(e) => log_bwbrowser(
                "password_sync",
                &format!("账号 {account_name} 读取本地密码失败（忽略）: {e}"),
              ),
            }
          }
          // 浏览历史云同步（并入用户数据总开关，与密码/书签同模式，2026-12-01）：
          // 浏览器退出时把本地 History 的 urls 上行云端（按账号分槽）。本地 0 条
          // 不上行；上行前比对 base 条目数做骤减保护（本地历史意外清空时不误覆盖云端）。
          // history_sync 对 History 是只读导出，运行中/退出后都安全。
          if crate::account_flags::account_flag_enabled(
            crate::account_flags::AccountFlagKey::PasswordManager,
            account_id,
          )
          .await
            || crate::account_flags::account_flag_enabled(
              crate::account_flags::AccountFlagKey::BookmarkSync,
              account_id,
            )
            .await
          {
            let history_profile_data = profile.get_profile_data_path(&pm.get_profiles_dir());
            match crate::history_sync::export_history(&history_profile_data) {
              Ok(Some(json)) => {
                // 骤减保护：与 base（上次上行内容）比较条目数。
                let prev = BwbrowserAuthManager::read_base_history(&history_profile_data);
                let prev_count = prev
                  .as_deref()
                  .and_then(crate::history_sync::count_entries)
                  .unwrap_or(0);
                let now_count = crate::history_sync::count_entries(&json).unwrap_or(0);
                if prev_count >= 8 && now_count * 2 <= prev_count {
                  log_bwbrowser(
                    "history_sync",
                    &format!(
                      "账号 {account_name} 浏览器退出：⚠️ 本地历史条目骤减（{} → {}），疑似被清空，拒绝上行覆盖云端（本地为准保护）",
                      prev_count, now_count
                    ),
                  );
                } else {
                  match BWBROWSER_AUTH
                    .update_bwbrowser_history(account_id, &json)
                    .await
                  {
                    Ok(()) => {
                      log_bwbrowser(
                        "history_sync",
                        &format!(
                          "账号 {account_name} 浏览器退出：浏览历史已上行云端（{} 条，{} 字节）",
                          now_count,
                          json.len()
                        ),
                      );
                      // base = 本次上行内容（下次差分基准）
                      let _ =
                        BwbrowserAuthManager::write_base_history(&history_profile_data, &json);
                    }
                    Err(e) => log_bwbrowser(
                      "history_sync",
                      &format!("账号 {account_name} 浏览历史上行失败（忽略）: {e}"),
                    ),
                  }
                }
              }
              Ok(None) => log_bwbrowser(
                "history_sync",
                &format!("账号 {account_name} 浏览器退出：本地无浏览历史，跳过上行"),
              ),
              Err(e) => log_bwbrowser(
                "history_sync",
                &format!("账号 {account_name} 读取本地浏览历史失败（忽略）: {e}"),
              ),
            }
          }
          // 全量 Cookie 云备份已改为手动模式（2026-12-01）：编辑账号弹窗
          // 「数据迁移与备份」模块的「全量 Cookie 上传服务器」按钮负责上行，
          // 不再浏览器退出自动上传。
          // 账号 Cookie 自动回传：浏览器退出时本地即最新登录态快照。
          // 与书签/密码同模式；sync_cookies_to_cloud 内部带可用性闸门
          // （本地 usable 才传）。page_verified=false：退出快照未经页面复核，
          // 保留云端防覆盖保护（云端已登录且更好不覆盖，防把主动登出后的
          // 失效会话冲掉云端完好登录态），
          // platform 传空串由云端响应自动纠正（未知平台用 JSON domains 兜底）。
          // 失败只记日志，不影响关闭事件通知。
          //（2026-12-14：共享池强制回传闭环已随共享 Cookie 池整体移除）
          {
            match crate::cookie_manager::CookieManager::export_cookies(
              &profile.id.to_string(),
              "json",
            ) {
              Ok(cookie_json)
                if !cookie_json.trim().is_empty()
                  && cookie_json.trim() != "[]"
                  && cookie_json.trim() != "{}"
                  && cookie_json.trim() != "null" =>
              {
                match sync_cookies_to_cloud(&app_handle, account_id, &cookie_json, "", true, false)
                  .await
                {
                  Ok((uploaded, local_total, cloud_total)) => {
                    if uploaded {
                      log_bwbrowser(
                        "cookie_sync",
                        &format!(
                          "账号 {account_name} 浏览器退出：Cookie 已回传云端（本地 {} 分，云端 {}）",
                          local_total,
                          cloud_total
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "无".to_string()),
                        ),
                      );
                    } else {
                      log_bwbrowser(
                        "cookie_sync",
                        &format!(
                          "账号 {account_name} 浏览器退出：Cookie 未达回传标准，跳过（本地 {} 分）",
                          local_total,
                        ),
                      );
                    }
                  }
                  Err(e) => {
                    log_bwbrowser(
                      "cookie_sync",
                      &format!("账号 {account_name} Cookie 上行失败（忽略）: {e}"),
                    );
                  }
                }
              }
              Ok(_) => {
                log_bwbrowser(
                  "cookie_sync",
                  &format!("账号 {account_name} 浏览器退出：本地无 Cookie，跳过回传"),
                );
              }
              Err(e) => log_bwbrowser(
                "cookie_sync",
                &format!("账号 {account_name} 读取本地 Cookie 失败（忽略）: {e}"),
              ),
            }
          }
          let _ = app_handle.emit(
            "account-browser-closed",
            serde_json::json!({
              "account_id": account_id,
              "account_name": account_name,
            }),
          );
          return;
        }
      }
      Err(e) => {
        log_bwbrowser_error(
          "account_browser_watch",
          &format!("账号 {} 浏览器状态检测失败: {}", account_id, e),
        );
        let _ = app_handle.emit(
          "account-browser-status-failed",
          serde_json::json!({
            "account_id": account_id,
            "account_name": account_name,
          }),
        );
        return;
      }
    }
  }
}

/// 上报云端账号启动记录到服务器（异步，不阻塞启动流程）
fn log_launch_to_server(
  account_id: i64,
  account_name: &str,
  platform: Option<&str>,
  account_type: &str,
  homepage_url: Option<&str>,
  env_uuid: Option<&str>,
  proxy_node: Option<&str>,
  launch_status: &str,
  fail_reason: &str,
) {
  // 异步上报，不阻塞启动
  let account_name = account_name.to_string();
  let platform = platform.unwrap_or("").to_string();
  let account_type = account_type.to_string();
  let homepage_url = homepage_url.unwrap_or("").to_string();
  let env_uuid = env_uuid.unwrap_or("").to_string();
  let proxy_node = proxy_node.unwrap_or("").to_string();
  let launch_status = launch_status.to_string();
  let fail_reason = fail_reason.to_string();

  tauri::async_runtime::spawn(async move {
    if let Some((username, password)) = BWBROWSER_AUTH.get_credentials() {
      let form_data = format!(
        "action=log_launch&username={}&password={}&account_id={}&account_name={}&platform={}&account_type={}&homepage_url={}&env_uuid={}&proxy_node={}&launch_status={}&fail_reason={}",
        urlencode(&username),
        urlencode(&password),
        account_id,
        urlencode(&account_name),
        urlencode(&platform),
        urlencode(&account_type),
        urlencode(&homepage_url),
        urlencode(&env_uuid),
        urlencode(&proxy_node),
        urlencode(&launch_status),
        urlencode(&fail_reason),
      );

      let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
      let _ = client
        .post(BWBROWSER_API_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_data)
        .send()
        .await;

      log::info!(
        "[launch_account] 上报启动记录: account_id={}, status={}",
        account_id,
        launch_status
      );
    }
  });
}

async fn launch_account_impl(
  app_handle: tauri::AppHandle,
  account_id: i64,
  account_name: String,
  env_uuid: Option<String>,
  proxy_node: Option<String>,
  platform: Option<String>,
  // 爆文库入口（2026-11-20）：绑定账号启动时直接指定启动页（baowenku.com auto_login），
  // 覆盖平台网址/账号自选网址逻辑；普通账号启动传 None。
  override_url: Option<String>,
  // 按筛选条开派生页（2026-12-13）：前端当前筛选在哪个派生平台就传那个 code，
  // 启动后只开 YouTube + 这一个派生页面；None = 不开任何派生页（筛选在全部/母平台时）。
  target_platform: Option<String>,
) -> Result<String, String> {
  log_bwbrowser(
    "launch_account",
    &format!(
      "→ 启动账号: id={}, name={}, env_uuid={:?}, proxy={:?}",
      account_id, account_name, env_uuid, proxy_node
    ),
  );

  // 0.0 快速路径：账号浏览器已启动 → 不拉取账号详情、不重复启动，
  //     直接把已有浏览器窗口弹出到前台（再次点击启动的预期行为）。
  if focus_existing_account_browser(&app_handle, &account_name, account_id).await {
    return Ok("ALREADY_RUNNING".to_string());
  }

  // 真实启动进度：按步骤向后端前端广播百分比，替代前端的模拟动画
  let emit_app = app_handle.clone();
  let emit_progress = |pct: u32, label: &str| {
    let _ = emit_app.emit(
      "account-launch-progress",
      serde_json::json!({
        "account_id": account_id,
        "pct": pct,
        "label": label,
      }),
    );
  };
  emit_progress(2, "正在拉取账号信息...");

  // 0. 通过 account_id 从服务器获取最新的账号详情（确保 env_uuid 是最新的）
  let (
    server_env_uuid,
    server_account_name,
    server_platform,
    server_proxy_node,
    server_owner_id,
    server_start_urls,
    server_phone_id,
    server_channel_id,
    server_pure_username,
    server_gpu_acceleration,
    server_derived_platforms,
  ) = match BWBROWSER_AUTH.get_account_detail(account_id).await {
    Ok(detail) => {
      let env = detail.env_uuid.clone();
      let name = if detail.account_name.is_empty() {
        account_name.clone()
      } else {
        detail.account_name.clone()
      };
      let plat = detail.platform.clone().or(platform.clone());
      let proxy = detail
        .proxy_node
        .clone()
        .filter(|s| !s.is_empty())
        .or(proxy_node.clone());
      log_bwbrowser(
        "launch_account",
        &format!("  ✓ 从服务器获取最新账号详情: env_uuid={:?}", env),
      );
      (
        env,
        name,
        plat,
        proxy,
        detail.owner_id,
        detail.start_urls.clone(),
        detail.phone_id.clone(),
        detail.channel_id.clone(),
        detail.pure_username.clone(),
        detail.gpu_acceleration,
        detail.derived_platforms.clone(),
      )
    }
    Err(e) => {
      log_bwbrowser_error(
        "launch_account",
        &format!("  获取账号详情失败，使用传入参数: {}", e),
      );
      (
        env_uuid,
        account_name.clone(),
        platform.clone(),
        proxy_node,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
      )
    }
  };

  // 0.5 代理一律以服务器刚拉到的值为准（每次启动重新生效）：
  //     本地 profile 里的 node: 旧值会被这里覆盖并回写，跨电脑改节点才能立即生效。
  emit_progress(8, "已获取账号信息");

  // 0.6 防重复启动：该账号的本地 profile 浏览器已在运行时直接把已有窗口弹出到前台
  //     并返回，不再 spawn 第二个内核实例——重复 spawn 撞 user-data-dir 锁，
  //     任务栏表现为新窗口一闪而过。所有启动入口（云端账号页/视频下载页/
  //     爆文库绑定入口）统一由此兜底。快速路径已按前端传入的账号名查过一次，
  //     这里只在服务端账号名与传入名不同（账号改名）时再查一次。
  if server_account_name != account_name
    && focus_existing_account_browser(&app_handle, &server_account_name, account_id).await
  {
    return Ok("ALREADY_RUNNING".to_string());
  }

  // 1. 处理代理
  emit_progress(15, "正在配置代理...");
  log_bwbrowser(
    "launch_account",
    &format!("  effective_proxy_node={:?}", server_proxy_node),
  );
  let has_proxy_configured = server_proxy_node
    .as_ref()
    .is_some_and(|s| !s.trim().is_empty());
  let local_proxy_id = match process_proxy_node(&app_handle, server_proxy_node.clone()).await {
    Ok(Some(id)) => {
      log_bwbrowser("launch_account", &format!("  代理: proxy_id={}", id));
      Some(id)
    }
    Ok(None) => {
      if has_proxy_configured {
        log_bwbrowser_error(
          "launch_account",
          "  ✗ 代理配置无效（解析为空），拒绝启动浏览器",
        );
        return Err(serde_json::json!({ "code": "PROXY_NOT_WORKING" }).to_string());
      }
      log_bwbrowser("launch_account", "  无代理");
      None
    }
    Err(e) => {
      log_bwbrowser_error(
        "launch_account",
        &format!("  ✗ 代理处理失败: {}，拒绝启动浏览器", e),
      );
      return Err(serde_json::json!({ "code": "PROXY_NOT_WORKING" }).to_string());
    }
  };

  // 1.5 提前解析代理 geoip（创建环境时需要时区）
  emit_progress(28, "解析代理地理位置...");
  let geo_info = resolve_geo_from_proxy(local_proxy_id.as_deref()).await;
  if let Some(ref geo) = geo_info {
    log_bwbrowser(
      "launch_account",
      &format!(
        "  ✓ 代理 geoip: timezone={}, language={}",
        geo.timezone, geo.language
      ),
    );
    // 回传时区到云端（异步，不阻塞启动；仅更新已有云端代理，不自动新建）
    let sync_host = local_proxy_id.as_deref().and_then(|id| {
      if let Some(node) = id.strip_prefix(crate::cloud_proxy_manager::NODE_PREFIX) {
        crate::cloud_proxy_manager::parse_proxy_node(node).map(|s| s.host)
      } else {
        crate::proxy_manager::PROXY_MANAGER
          .get_proxy_settings_by_id(id)
          .map(|s| s.host)
      }
    });
    if let Some(host) = sync_host {
      let tz = geo.timezone.clone();
      let sync_app = app_handle.clone();
      tauri::async_runtime::spawn(async move {
        sync_proxy_timezone_to_cloud(&sync_app, &host, &tz).await;
      });
    }
  } else {
    log_bwbrowser("launch_account", "  ⚠️ 无法获取代理 geoip");
  }

  // 2. 构建 WayfernConfig（有环境用环境，无环境自动创建并写入时区）
  emit_progress(42, "构建指纹配置...");
  let (wayfern_config, new_env_uuid) = build_wayfern_config(
    server_env_uuid.as_deref(),
    Some(&server_account_name),
    server_platform.as_deref(),
    account_id,
    geo_info.as_ref(),
  )
  .await;
  if let Some(ref c) = wayfern_config {
    log_bwbrowser(
      "launch_account",
      &format!(
        "  WayfernConfig: identity_id={:?}, os={:?}, has_fingerprint={}",
        c.identity_id.as_deref(),
        c.os.as_deref(),
        c.fingerprint.is_some()
      ),
    );
  }

  // 2.1 用代理 geoip 补齐 location：用户声明的时区/语言保留声明值，
  //     未声明的字段用出口 geoip 填充（幂等，build_wayfern_config 已填充过一次）
  let wayfern_config = match wayfern_config {
    Some(mut wc) => {
      if let Some(geo) = geo_info.as_ref() {
        fill_location_from_geoip(&mut wc, geo);
      } else {
        let current_tz = wc.location.as_ref().and_then(|loc_str| {
          serde_json::from_str::<serde_json::Value>(loc_str)
            .ok()
            .and_then(|v| {
              v.get("timezone")
                .and_then(|t| t.as_str())
                .map(|s| s.to_string())
            })
        });
        log_bwbrowser(
          "launch_account",
          &format!("  配置时区（无 geoip）: {}", current_tz.unwrap_or_default()),
        );
      }
      Some(wc)
    }
    None => None,
  };
  let has_fingerprint_config = wayfern_config
    .as_ref()
    .is_some_and(|c| c.fingerprint.is_some() || c.identity_id.is_some());

  // Wayfern 浏览器且 location 里有时区 → Wayfern 内核会处理时区（identity/setFingerprint/默认指纹+location）
  // 不需要 CDP 表层注入（CDP 注入会被 browserscan 等检测）
  let _has_wayfern_location_tz = wayfern_config.as_ref().is_some_and(|c| {
    c.location
      .as_deref()
      .and_then(|loc_str| {
        serde_json::from_str::<serde_json::Value>(loc_str)
          .ok()
          .and_then(|v| {
            v.get("timezone")
              .and_then(|t| t.as_str())
              .map(|s| s.to_string())
          })
      })
      .is_some_and(|s| !s.is_empty())
  });

  // 记录启动前的 identity_id，用于判断是否新生成了指纹
  let identity_id_before = wayfern_config.as_ref().and_then(|c| c.identity_id.clone());

  // 提前提取 timezone（后面 wayfern_config 会被 move，所以这里先取出来）
  let timezone_for_cdp: Option<String> = {
    let from_config = wayfern_config.as_ref().and_then(|wc| {
      wc.location.as_ref().and_then(|loc_str| {
        serde_json::from_str::<serde_json::Value>(loc_str)
          .ok()
          .and_then(|v| {
            v.get("timezone")
              .and_then(|t| t.as_str())
              .map(|s| s.to_string())
          })
      })
    });

    if from_config.as_ref().is_none_or(|tz| tz.is_empty()) {
      geo_info.as_ref().map(|geo| geo.timezone.clone())
    } else {
      from_config
    }
  };

  // 提前提取 language（CDP 兜底路径用；wayfern_config 后面会被 move）
  // 声明的语言已在 location 中有值，未声明则退回代理出口 geoip
  let lang_for_cdp: Option<String> = {
    let lang_from_config = wayfern_config.as_ref().and_then(|wc| {
      wc.location.as_ref().and_then(|loc_str| {
        serde_json::from_str::<serde_json::Value>(loc_str)
          .ok()
          .and_then(|v| {
            v.get("language")
              .and_then(|t| t.as_str())
              .map(|s| s.to_string())
          })
      })
    });

    if lang_from_config.as_ref().is_none_or(|l| l.is_empty()) {
      geo_info.as_ref().map(|geo| geo.language.clone())
    } else {
      lang_from_config
    }
  };

  // 3. 查找已有 profile（用账号名作为 profile 名称）
  emit_progress(58, "准备本地配置...");
  // 用「账号名 + account_id」派生唯一 profile 名：同名但不同账号（如不同平台同一
  // 手机号）各自拥有独立浏览器，不再共用同一个本地环境。
  let profile_name = account_profile_name(&server_account_name, account_id);
  log_bwbrowser(
    "launch_account",
    &format!("  profile 名称（含账号 id）: {}", profile_name),
  );
  let existing = crate::profile::manager::ProfileManager::instance()
    .list_profiles()
    .map_err(|e| format!("获取本地 profile 列表失败: {}", e))?;

  // 优先按派生名精确匹配。
  let existing_profile = existing
    .iter()
    .find(|p| p.name.to_lowercase() == profile_name.to_lowercase())
    .cloned();

  // 兜底：旧版本以纯账号名命名。若该账号全局唯一，则原地重命名为派生名以保留
  // 已有浏览器指纹与登录态；若同名冲突（正是要修复的场景）则不迁移，走新建独立环境。
  let existing_profile = match existing_profile {
    Some(p) => Some(p),
    None => {
      let legacy: Vec<_> = existing
        .iter()
        .filter(|p| p.name.to_lowercase() == server_account_name.to_lowercase())
        .collect();
      if legacy.len() == 1 {
        match crate::profile::manager::ProfileManager::instance().rename_profile(
          &app_handle,
          &legacy[0].id.to_string(),
          &profile_name,
        ) {
          Ok(renamed) => {
            log_bwbrowser(
              "launch_account",
              &format!(
                "  迁移旧 profile: 重命名为 {}（保留浏览器环境）",
                profile_name
              ),
            );
            Some(renamed)
          }
          Err(e) => {
            log_bwbrowser(
              "launch_account",
              &format!("  旧 profile 重命名失败，走新建独立环境: {}", e),
            );
            None
          }
        }
      } else {
        None
      }
    }
  };

  let mut profile = match existing_profile {
    Some(mut p) => {
      log_bwbrowser(
        "launch_account",
        &format!("  复用已有 profile: id={}", p.id),
      );
      // 如果代理变了，更新 profile 的代理
      let current_proxy = p.proxy_id.as_deref();
      log_bwbrowser(
        "launch_account",
        &format!(
          "  代理对比: local_proxy_id={:?} vs profile.proxy_id={:?}",
          local_proxy_id, current_proxy
        ),
      );
      let need_update = match (&local_proxy_id, current_proxy) {
        (Some(new_id), Some(old_id)) => {
          let same = new_id == old_id;
          log_bwbrowser("launch_account", &format!("  代理相同={}", same));
          !same
        }
        (Some(_), None) => {
          log_bwbrowser("launch_account", "  需更新: 本地有代理, profile 无");
          true
        }
        (None, Some(_)) => {
          log_bwbrowser("launch_account", "  需更新: 本地无代理, profile 有");
          true
        }
        (None, None) => false,
      };
      if need_update {
        log_bwbrowser(
          "launch_account",
          &format!("  更新代理: {:?} -> {:?}", current_proxy, local_proxy_id),
        );
        match crate::profile::manager::ProfileManager::instance()
          .update_profile_proxy(
            app_handle.clone(),
            &p.id.to_string(),
            local_proxy_id.clone(),
          )
          .await
        {
          Ok(updated) => {
            p.proxy_id = updated.proxy_id.clone();
            log_bwbrowser("launch_account", "  代理已更新");
          }
          Err(e) => {
            log_bwbrowser_error("launch_account", &format!("  更新代理失败: {}", e));
          }
        }
      }

      // 始终用最新的 wayfern_config（包含 geoip 时区覆盖）更新 profile
      if let Some(ref wc) = wayfern_config {
        let mut config_to_apply = wc.clone();

        // 保护已有指纹：爆文库云端环境的 fingerprint_config 格式与 Wayfern 原生不兼容，
        // env_fingerprint_to_wayfern_config 不会生成 fingerprint 或生成空 "{}"。
        // 如果直接覆盖，会把本地已有的指纹清空，导致每次启动都随机生成新指纹。
        // 规则：新配置没有有效 fingerprint/identity，但本地有 → 保留旧 fingerprint
        let new_fp_is_empty = config_to_apply
          .fingerprint
          .as_deref()
          .map(|f| f.is_empty() || f == "{}")
          .unwrap_or(true);
        if new_fp_is_empty && config_to_apply.identity_id.is_none() {
          if let Some(ref stored) = p.wayfern_config {
            if let Some(ref stored_fp) = stored.fingerprint {
              if !stored_fp.is_empty() && stored_fp != "{}" {
                config_to_apply.fingerprint = Some(stored_fp.clone());
                // Preserve randomize_fingerprint_on_launch from stored config
                // so browser_runner.rs doesn't trigger migrating_payload
                config_to_apply.randomize_fingerprint_on_launch =
                  stored.randomize_fingerprint_on_launch.or(Some(false));
                log_bwbrowser(
                  "launch_account",
                  &format!(
                    "  保留本地已有指纹（{} chars），避免覆盖丢失",
                    stored_fp.len()
                  ),
                );
              }
            }
          }
        }

        log_bwbrowser(
          "launch_account",
          &format!(
            "  [FP-DEBUG] before update_wayfern_config: fingerprint={} chars, identity_id={:?}",
            config_to_apply
              .fingerprint
              .as_deref()
              .map(|f| f.len().to_string())
              .unwrap_or("None".to_string()),
            config_to_apply.identity_id
          ),
        );

        match crate::profile::manager::ProfileManager::instance()
          .update_wayfern_config(
            app_handle.clone(),
            &p.id.to_string(),
            config_to_apply.clone(),
          )
          .await
        {
          Ok(_) => {
            p.wayfern_config = Some(config_to_apply);
            log_bwbrowser(
              "launch_account",
              "  ✓ 地理位置已写入 profile（timezone 生效）",
            );
          }
          Err(e) => log_bwbrowser_error("launch_account", &format!("  写入地理位置失败: {}", e)),
        }
      }

      // update_wayfern_config 内部调用 list_profiles() + save_profile()，
      // 可能用旧 proxy_id 覆盖 update_profile_proxy 刚写入的新值。
      // 直接修改 metadata.json 确保 proxy_id 正确。
      if let Some(ref new_pid) = local_proxy_id {
        let pm = crate::profile::manager::ProfileManager::instance();
        let profiles_dir = pm.get_profiles_dir();
        let metadata_path = profiles_dir.join(p.id.to_string()).join("metadata.json");
        if let Ok(content) = std::fs::read_to_string(&metadata_path) {
          if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&content) {
            let current_pid = json
              .get("proxy_id")
              .and_then(|v| v.as_str())
              .map(|s| s.to_string());
            if current_pid.as_deref() != Some(new_pid.as_str()) {
              log_bwbrowser(
                "launch_account",
                &format!(
                  "  ⚠ update_wayfern_config 覆盖了 proxy_id: {:?} → 直接修复为 {:?}",
                  current_pid, new_pid
                ),
              );
              json["proxy_id"] = serde_json::Value::String(new_pid.clone());
              json["vpn_id"] = serde_json::Value::Null;
              json["updated_at"] = serde_json::Value::Number(serde_json::Number::from(
                crate::proxy_manager::now_secs(),
              ));
              if let Ok(new_json) = serde_json::to_string_pretty(&json) {
                if let Err(e) = std::fs::write(&metadata_path, new_json.as_bytes()) {
                  log_bwbrowser_error(
                    "launch_account",
                    &format!("  ⚠ 直接修复 proxy_id 写入失败: {}", e),
                  );
                } else {
                  log_bwbrowser("launch_account", "  ✓ proxy_id 已直接修复");
                }
              }
            }
          }
        }
        p.proxy_id = Some(new_pid.clone());
      }

      p
    }
    None => {
      // 解析已安装的 Wayfern 版本（REST API 会自动解析，Tauri 命令不会）
      let registry = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance();
      let mut versions = registry.get_downloaded_versions("wayfern");
      versions.sort_by(|a, b| crate::api_client::compare_versions(b, a));
      let version = if let Some(v) = versions.into_iter().next() {
        v
      } else {
        // Wayfern 未安装，自动获取最新版本并下载
        log_bwbrowser("launch_account", "  Wayfern 内核未安装，自动下载中...");
        let api_client = crate::api_client::ApiClient::new();
        let version_info = api_client
          .fetch_wayfern_version_with_caching(true)
          .await
          .map_err(|e| format!("获取 Wayfern 版本信息失败: {}", e))?;
        let latest_version = version_info.version.clone();
        log_bwbrowser(
          "launch_account",
          &format!("  最新 Wayfern 版本: {}，开始下载...", latest_version),
        );
        crate::downloader::Downloader::instance()
          .download_browser_full(&app_handle, "wayfern".to_string(), latest_version.clone())
          .await
          .map_err(|e| format!("Wayfern 内核下载失败: {}", e))?;
        log_bwbrowser("launch_account", "  ✓ Wayfern 内核下载完成");
        latest_version
      };
      log_bwbrowser(
        "launch_account",
        &format!("  使用 Wayfern 版本: {}", version),
      );

      let pm = crate::profile::manager::ProfileManager::instance();
      pm.create_profile_with_group(
        &app_handle,
        &profile_name,
        "wayfern",
        &version,
        "stable",
        local_proxy_id.clone(),
        None,
        wayfern_config,
        None,
        false,
        None,
        None,
      )
      .await
      .map_err(|e| format!("创建 profile 失败: {}", e))?
    }
  };

  // 3.35 应用归属人的扩展分配：用户在扩展管理里绑定过的插件，浏览器
  //     创建/启动前自动写进 profile（只覆盖空分组或其他自动分组，手动
  //     分组不动）。取消绑定则不会在这里出现——unassign 已清掉。
  //     先拉一次公司级绑定，让管理员机器新分配的插件在这台机器生效。
  crate::extension_user_assign::pull_company_assignments().await;
  // 视频嗅探开关（云端为准，默认关闭）：拉取后再算分组，未开启的账号这一轮就不装
  crate::video_sniffer_settings::pull_remote().await;
  // 账号上下文：账号限定的扩展绑定只对该账号的浏览器生效
  crate::extension_user_assign::apply_owner_assignments(
    server_owner_id,
    Some(account_id),
    &profile.id.to_string(),
    profile.extension_group_id.as_deref(),
  );

  // 3.4 把云端账号的登录凭据同步到 profile，驱动登录页自动填充。
  //     账号管理面板维护的是 BwbrowserAccount.login_account / login_password，
  //     而 wayfern 自动填充读取的是 profile.login_credentials —— 二者必须联动，
  //     否则 watcher 因找不到凭据而从不启动，登录页永远不会被填充。
  //     仅在云端确有凭据时覆盖，保留用户在 profile 信息面板手动填写的值。
  {
    let pm = crate::profile::manager::ProfileManager::instance();
    let server_credentials = match BWBROWSER_AUTH.get_account_detail(account_id).await {
      Ok(detail) => {
        // 2FA 密钥：账号 safe_link 两种格式——
        //   URL 形如 https://baowenku.com/tk/2fa.php?secret=BASE32（取 secret 参数）
        //   裸 base32 密钥串（如 rvisaqk4...，直接使用）
        let totp_secret = detail.safe_link.as_deref().and_then(|link| {
          let link = link.trim();
          if let Some(rest) = link.split("secret=").nth(1) {
            let v = rest.split('&').next().unwrap_or("").trim().to_string();
            return (!v.is_empty()).then_some(v);
          }
          let looks_base32 = link.len() >= 16 && link.chars().all(|c| c.is_ascii_alphanumeric());
          looks_base32.then(|| link.to_uppercase())
        });
        // 手机号登录平台（逗哥配音等）账号通常没有密码：旧条件
        // 「账号+密码都非空才同步」会把 bind_phone 一起挡掉。
        // 放宽为「账号+密码齐全 或 bind_phone 非空」即同步；
        // 缺的部分留空，对应填表步骤按 no-value 跳过
        let login_account = detail
          .login_account
          .map(|s| s.trim().to_string())
          .filter(|s| !s.is_empty());
        let login_password = detail
          .login_password
          .map(|s| s.trim().to_string())
          .filter(|s| !s.is_empty());
        let bind_phone = detail
          .bind_phone
          .map(|s| s.trim().to_string())
          .filter(|s| !s.is_empty());
        // 2026-11-29 放宽：逗哥配音等平台只需登录账号（无密码无手机号）。
        // 旧条件「账号+密码齐全 或 手机号」会把纯账号账号挡在同步之外。
        if login_account.is_some() || bind_phone.is_some() {
          Some((
            login_account.unwrap_or_default(),
            login_password.unwrap_or_default(),
            totp_secret,
            bind_phone,
          ))
        } else {
          None
        }
      }
      Err(e) => {
        log_bwbrowser_error(
          "launch_account",
          &format!("  获取账号登录凭据失败（跳过自动填充同步）: {}", e),
        );
        None
      }
    };
    if let Some((login_email, login_pwd, totp_secret, bind_phone)) = server_credentials {
      log_bwbrowser(
        "launch_account",
        &format!(
          "  同步云端登录凭据 → profile（账号={}，手机号={}）",
          if login_email.is_empty() {
            "无".to_string()
          } else {
            mask_email(&login_email)
          },
          if bind_phone.is_some() {
            "已设置"
          } else {
            "无"
          },
        ),
      );
      // 2026-11-29 改为按字段独立写入：逗哥等平台可能只有登录账号（无密码
      // 无手机号），账号+密码齐全才写 email 的旧分支会把 email 永远挡在外面。
      // 现在各字段有值就覆盖，无值保留 profile 已有值不动。
      let mut new_creds = profile.login_credentials.clone().unwrap_or_default();
      if !login_email.is_empty() {
        new_creds.email = login_email.clone();
      }
      if !login_pwd.is_empty() {
        new_creds.password = login_pwd.clone();
      }
      if totp_secret.is_some() {
        new_creds.totp_secret = totp_secret.clone();
      }
      // 2026-11-29：bind_phone 兼容两种写法（纯手机号 / 完整短信链接）。
      // 2026-12-08 多手机号：bind_phone 可绑多个号码（_ 或 , 分隔）。
      // profile.phone 只存第一个纯号码——自动填表 phone 步骤填登录框用；
      // profile.phones 存全部号码——取验证码整组传给 api_phone_sms.php
      // （服务端 IN 匹配任一 SIM），完整 URL 传过去会被服务端
      // preg_replace('/\D/') 提取出错误数字导致永远匹配不到 SIM 号。
      let bind_phones = extract_phone_numbers_from_bind_phone(bind_phone.as_deref().unwrap_or(""));
      new_creds.phone = bind_phones.first().cloned().filter(|s| !s.is_empty());
      new_creds.phones = (!bind_phones.is_empty()).then_some(bind_phones);
      match pm.update_profile_login_credentials(
        &app_handle,
        &profile.id.to_string(),
        Some(new_creds.clone()),
      ) {
        Ok(updated) => {
          profile.login_credentials = updated.login_credentials.clone();
        }
        Err(e) => {
          log_bwbrowser_error("launch_account", &format!("  同步登录凭据失败: {}", e));
          // 即便落盘失败，也写入内存，确保本次启动仍能自动填充。
          profile.login_credentials = Some(new_creds);
        }
      }
    } else {
      log_bwbrowser(
        "launch_account",
        "  云端账号无登录账号/密码，保留 profile 已有凭据（若有）",
      );
    }
  }

  let profile_id_str = profile.id.to_string();
  let app_handle_clone = app_handle.clone();

  // 3.5 检查本地是否有 Cookie 文件（判断是否全新 profile）
  emit_progress(66, "检查登录状态..."); //     - 全新 profile（无 Cookie 文件）：可以安全注入云端 Cookie
                                        //     - 有 Cookie 文件：用 CDP 导出做对比（避免 SQLite 解密失败的问题）
  let is_fresh_profile = {
    use crate::cookie_manager::CookieManager;
    match CookieManager::export_cookies(&profile_id_str, "json") {
      Ok(json) => {
        log_bwbrowser(
          "launch_account",
          &format!(
            "  本地有 Cookie 文件: {} 字节（启动后用 CDP 导出做对比）",
            json.len()
          ),
        );
        false
      }
      Err(e) => {
        let is_not_found = e.contains("not found")
          || e.contains("No such file")
          || e.contains("找不到")
          || e.contains("cannot find the file");
        if is_not_found {
          log_bwbrowser("launch_account", "  全新 profile，无本地 Cookie 文件");
          true
        } else {
          log_bwbrowser(
            "launch_account",
            &format!(
              "  本地 Cookie 文件存在但读取失败（用 CDP 导出做对比）: {}",
              e
            ),
          );
          false
        }
      }
    }
  };

  // Fresh profile：启动浏览器的同时并行预取云端 Cookie（拉取+健康探测是纯
  // HTTP，与内核启动的数秒完全重叠；浏览器 CDP 就绪时数据已在手，注入只剩
  // 写 cookie + 导航。本机无数据、服务器有数据的场景，登录态恢复从 5-10 秒
  // 缩短到 1-2 秒）。
  let cloud_prefetch: Option<tokio::task::JoinHandle<Result<CloudCookiePrefetch, String>>> =
    if is_fresh_profile {
      if let Some((pf_user, pf_pass)) = BWBROWSER_AUTH.get_credentials() {
        let pf_platform = server_platform
          .clone()
          .unwrap_or_else(|| "toutiao".to_string());
        let pf_profile = profile.clone();
        Some(tokio::spawn(async move {
          prefetch_cloud_cookies(&pf_user, &pf_pass, account_id, &pf_platform, &pf_profile).await
        }))
      } else {
        None
      }
    } else {
      None
    };

  // 4. 启动浏览器（使用 Advisory gate，不阻止指纹不匹配的启动）
  emit_progress(75, "启动浏览器内核..."); //    云端账号的指纹在启动时通过代理出口 IP 自动解析时区/语言
                                          //    提前获取平台 URL，作为启动 URL 直接传入（比 CDP 导航更可靠）
                                          // 启动网址：账号配置（编辑账号维护，tiktok_accounts.start_urls）优先；
                                          // 未配置 = 旧行为（平台网址作启动页 + 环境全部 start_urls 开标签）。
                                          // 爆文库入口（2026-11-20）：override_url 存在时直接作启动页（baowenku.com auto_login），
                                          // 不再叠加平台网址/账号自选网址——左上角「爆文库」按钮只进爆文库。
  let (include_platform, selected_urls, account_start_configured) = if override_url.is_some() {
    (false, Vec::new(), true)
  } else {
    match parse_account_start_urls(server_start_urls.as_deref()) {
      Some((p, urls)) => (p, urls, true),
      None => (true, Vec::new(), false),
    }
  };
  let mut launch_url = if let Some(u) = override_url {
    Some(u)
  } else if include_platform {
    if let Some(ref p) = server_platform {
      fetch_platform_url(p).await
    } else {
      None
    }
  } else {
    None
  };
  // 平台网址被取消（或平台无配置 URL）时，第一个自选网址顶当启动页，其余启动后开标签
  let launch_from_selection = launch_url.is_none() && !selected_urls.is_empty();
  if launch_from_selection {
    launch_url = Some(selected_urls[0].clone());
  }
  if let Some(ref url) = launch_url {
    log_bwbrowser(
      "launch_account",
      &format!(
        "  启动 URL: {} -> {}",
        server_platform.as_deref().unwrap_or(""),
        url
      ),
    );
  }

  let launch_url_for_cookie = launch_url.clone();
  // 跟随系统设置「默认内核」：选了 chromium 就用启动期覆盖跑标准内核。
  // 只在本次启动生效，不改账号 profile 的任何元数据——切回 wayfern，
  // 下次启动立即恢复 Wayfern。
  let kernel_override = {
    let default_kernel = SettingsManager::instance()
      .load_settings()
      .ok()
      .and_then(|s| s.default_browser_kernel)
      .unwrap_or_else(|| "wayfern".to_string());
    if default_kernel == "chromium" {
      let registry = crate::downloaded_browsers_registry::DownloadedBrowsersRegistry::instance();
      let downloaded = registry
        .get_downloaded_versions("chromium")
        .contains(&crate::chromium_manager::PINNED_VERSION.to_string());
      if !downloaded {
        log_bwbrowser("launch_account", "  Chromium 内核未安装，自动下载中...");
        crate::downloader::Downloader::instance()
          .download_browser_full(
            &app_handle,
            "chromium".to_string(),
            crate::chromium_manager::PINNED_VERSION.to_string(),
          )
          .await
          .map_err(|e| format!("Chromium 内核下载失败: {}", e))?;
        log_bwbrowser("launch_account", "  ✓ Chromium 内核下载完成");
      }
      log_bwbrowser(
        "launch_account",
        "  默认内核 = chromium，本次启动使用标准 Chromium（账号元数据不变）",
      );
      Some((
        "chromium".to_string(),
        crate::chromium_manager::PINNED_VERSION.to_string(),
      ))
    } else {
      None
    }
  };
  let launched_profile = {
    // 启动前按账号级开关做注入（失败静默，绝不影响启动）：
    //   1. 密码管理工具开启 -> 写入 profile Preferences 启用浏览器原生「保存密码 + 自动登录」
    //   2. 书签同步开启      -> 启动前从云端拉书签覆盖本地 Bookmarks（下行）
    // （KV 按云端账号 id 判定，故在此层用 account_id，而不是 browser_runner 的 profile uuid）
    {
      use crate::account_flags::{account_flag_enabled, AccountFlagKey};
      let profile_data = profile.get_profile_data_path(
        &crate::profile::manager::ProfileManager::instance().get_profiles_dir(),
      );
      // 1. 密码管理工具：注入 credentials 两项 prefs
      let pwd_mgr_on = account_flag_enabled(AccountFlagKey::PasswordManager, account_id).await;
      if pwd_mgr_on {
        if let Err(e) = apply_password_manager_prefs(&profile_data) {
          log_bwbrowser(
            "launch_account",
            &format!("  写入密码管理工具 prefs 失败（忽略）: {e}"),
          );
        } else {
          log_bwbrowser(
            "launch_account",
            "  密码管理工具开启：已注入保存密码/自动登录 prefs",
          );
        }
      }
      // 2. 书签同步（2026-11-26 改造：按账号分槽 + 三路增量合并，绝不整体覆盖）：
      //    本地无书签 → 整体采用云端；本地有书签 → 只把「云端相对基准的增删改」合并进来。
      //    基准快照记本次云端内容，供浏览器关闭上行时做三路差分。
      //    云端回落到用户级旧槽（storage=legacy）时不做合并，避免不同账号串号。
      let bm_sync_on = account_flag_enabled(AccountFlagKey::BookmarkSync, account_id).await;
      if bm_sync_on {
        match BWBROWSER_AUTH.get_bwbrowser_bookmarks(account_id).await {
          Ok(Some((cloud, from_account))) if !cloud.trim().is_empty() => {
            let local = BwbrowserAuthManager::read_local_bookmarks(&profile.id.to_string())
              .ok()
              .flatten()
              .filter(|s| !s.trim().is_empty());
            match local {
              None => {
                // 🧷 2026-12-14 防串号：本地无书签时也只允许采用「账号槽位」内容。
                // 云端回落到用户级旧槽（storage=legacy）绝不采用——否则账号 A、B
                // 两个新环境会把同一份用户级书签各自照搬，出现「书签一模一样」。
                // 账号槽位未建立时以本地（空）为准，关闭浏览器上行时再建立槽位。
                if !from_account {
                  log_bwbrowser(
                    "launch_account",
                    "  书签下行：本地无书签且云端为用户级旧槽，不采用（防跨账号串号）",
                  );
                } else {
                  match BwbrowserAuthManager::write_local_bookmarks(&profile.id.to_string(), &cloud)
                  {
                    Ok(()) => log_bwbrowser(
                      "launch_account",
                      &format!("  书签下行：本地无书签，采用云端 {} 字节", cloud.len()),
                    ),
                    Err(e) => log_bwbrowser(
                      "launch_account",
                      &format!("  书签下行写盘失败（忽略）: {e}"),
                    ),
                  }
                  let _ =
                    BwbrowserAuthManager::write_base_bookmarks(&profile.id.to_string(), &cloud);
                }
              }
              Some(local) if !from_account => {
                // 账号槽位未建立（回落用户级旧槽）：本地为准，不合并；
                // 关闭上行时会把本地内容写入账号槽位，此后走正常增量同步。
                log_bwbrowser(
                  "launch_account",
                  "  书签下行：账号槽位未建立（云端为用户级旧槽），本地为准不合并",
                );
                let _ = BwbrowserAuthManager::write_base_bookmarks(&profile.id.to_string(), &local);
              }
              Some(local) => {
                let base = BwbrowserAuthManager::read_base_bookmarks(&profile.id.to_string())
                  .ok()
                  .flatten();
                let merged = crate::bookmark_merge::merge(
                  base.as_deref().or(Some(local.as_str())),
                  &local,
                  &cloud,
                );
                if merged.used_fallback {
                  log_bwbrowser(
                    "launch_account",
                    "  书签合并解析失败，保持本地不动（不覆盖）",
                  );
                } else {
                  if !crate::bookmark_merge::canon_eq(&merged.json, &local) {
                    match BwbrowserAuthManager::write_local_bookmarks(
                      &profile.id.to_string(),
                      &merged.json,
                    ) {
                      Ok(()) => log_bwbrowser(
                        "launch_account",
                        &format!(
                          "  书签下行合并完成：云端+{} -{} ~{}（{} → {} 字节）",
                          merged.cloud_added,
                          merged.cloud_deleted,
                          merged.cloud_updated,
                          local.len(),
                          merged.json.len()
                        ),
                      ),
                      Err(e) => log_bwbrowser(
                        "launch_account",
                        &format!("  书签下行写盘失败（忽略）: {e}"),
                      ),
                    }
                  } else {
                    log_bwbrowser(
                      "launch_account",
                      "  书签下行：本地已与合并结果一致，无需写盘",
                    );
                  }
                  if merged.cloud_shrink_anomaly {
                    log_bwbrowser(
                      "launch_account",
                      "  ⚠️ 云端书签相对基准骤减（疑似被旧客户端空壳覆盖），已忽略云端删除，本地为准",
                    );
                  }
                  // 基准：正常=本次云端内容；云端骤减异常=合并结果（含本地完整书签），
                  // 这样关闭上行时差分出的「云端删除」不会被异常空壳误导。
                  let base_to_store = if merged.cloud_shrink_anomaly {
                    merged.json.as_str()
                  } else {
                    cloud.as_str()
                  };
                  let _ = BwbrowserAuthManager::write_base_bookmarks(
                    &profile.id.to_string(),
                    base_to_store,
                  );
                }
              }
            }
          }
          Ok(_) => log_bwbrowser("launch_account", "  书签同步开启：云端暂无书签，跳过下行"),
          Err(e) => log_bwbrowser(
            "launch_account",
            &format!("  云端拉取书签失败（忽略）: {e}"),
          ),
        }
      }
      // 3. 密码管理器云端同步（下行，2026-11-29 三路合并重做）：服务器是
      //    主副本，本地手动存的密码也保留。按 (origin_url, username_value)
      //    逐条比对：云端有本地无 → 注入；两边都有 → date_password_modified
      //    新的赢；本地有云端无 → base 里有（曾被同步管理）才跟随删除，
      //    base 缺失/本地手动新增一律保留。上行在 watch_account_browser_close。
      if pwd_mgr_on {
        // 首启预引导（2026-12-01）：删除本地数据后第一次启动，Login Data 与
        // os_crypt_key 都不存在，密码下行三路合并被双门槛静默跳过（「下次启动
        // 重试」），第一次看不到密码。这里先按 Wayfern 内核真实 schema 预建空库
        // + 落盘密钥。仅默认 Wayfern 便携内核（标准 Chromium 内核的 DPAPI 密钥
        // 不能替内核造，故 kernel_override 为 Some(chromium) 时跳过）。
        if kernel_override.is_none() {
          match crate::password_sync::bootstrap_fresh_profile(&profile_data) {
            Ok(true) => log_bwbrowser(
              "launch_account",
              "  密码首启预引导：已预建 Login Data 与 os_crypt_key",
            ),
            Ok(false) => {}
            Err(e) => log_bwbrowser(
              "launch_account",
              &format!("  密码首启预引导失败（忽略）: {e}"),
            ),
          }
        }
        match BWBROWSER_AUTH.get_bwbrowser_passwords(account_id).await {
          Ok(Some(cloud_json)) if !cloud_json.trim().is_empty() && cloud_json != "null" => {
            // 三路合并：base（上次同步点）+ 本地当前 + 云端当前。
            let local_json = crate::password_sync::export_for_merge(&profile_data)
              .ok()
              .flatten()
              .unwrap_or_else(|| "[]".to_string());
            let base = BwbrowserAuthManager::read_base_passwords(&profile_data);

            let merged = crate::password_merge::merge(base.as_deref(), &local_json, &cloud_json);
            let merged_json = crate::password_merge::entries_to_json(&merged.entries);

            if merged.cloud_shrink_anomaly {
              log_bwbrowser(
                "launch_account",
                "  ⚠️ 云端密码相对基准骤减（疑似被旧客户端空壳覆盖），已忽略云端删除，本地为准",
              );
            }

            // 与本地一致则不写盘（免去无谓的 Login Data 写锁竞争）。
            if crate::password_merge::entries_to_json(&merged.entries) != local_json {
              match crate::password_sync::apply_merge_result(&profile_data, &merged_json) {
                Ok((ins, upd, del)) => {
                  log_bwbrowser(
                    "launch_account",
                    &format!(
                      "  密码管理工具开启：✓ 三路合并完成 云端+{} ~{} -{} 本地保留{}（{} 条）",
                      ins,
                      upd,
                      del,
                      merged.local_kept,
                      merged.entries.len()
                    ),
                  );
                }
                Err(e) => log_bwbrowser(
                  "launch_account",
                  &format!("  密码合并写回失败（忽略，下次启动重试）: {e}"),
                ),
              }
            } else {
              log_bwbrowser(
                "launch_account",
                "  密码管理工具开启：本地已与合并结果一致，无需写盘",
              );
            }
            // 基准 = 合并结果（下次启动时差分用）。
            let _ = BwbrowserAuthManager::write_base_passwords(&profile_data, &merged_json);
          }
          Ok(_) => log_bwbrowser(
            "launch_account",
            "  密码管理工具开启：云端暂无密码数据，跳过下行",
          ),
          Err(e) => log_bwbrowser(
            "launch_account",
            &format!("  云端拉取密码失败（忽略）: {e}"),
          ),
        }
      }
      // 浏览历史云同步（并入用户数据总开关，与密码/书签同模式，2026-12-01）：
      // 从云端拉取本账号历史 → 只增不删注入本地 History 库（url 并集）。
      //   - 本地无历史 → 全部采用云端；
      //   - 本地有历史 → 保留本地全部，并入云端新增（逐条预查去重）；
      //   - 浏览器首次启动（History 库未生成）→ 静默跳过，等内核建库。
      // 与密码/书签不同，历史无删除传播：url 精确相等即同一条目，天然去重。
      if pwd_mgr_on || bm_sync_on {
        let history_profile = profile.get_profile_data_path(
          &crate::profile::manager::ProfileManager::instance().get_profiles_dir(),
        );
        match BWBROWSER_AUTH.get_bwbrowser_history(account_id).await {
          Ok(Some(cloud)) if !cloud.trim().is_empty() && cloud != "null" => {
            let (injected, added) =
              match crate::history_sync::inject_history(&history_profile, &cloud) {
                Ok(r) => r,
                Err(e) => {
                  log_bwbrowser(
                    "history_sync",
                    &format!("  浏览历史下行注入失败（忽略，下次启动重试）: {e}"),
                  );
                  (0, 0)
                }
              };
            if added > 0 {
              log_bwbrowser(
                "history_sync",
                &format!(
                  "  浏览历史下行完成：尝试 {} 条，新增 {} 条（本地已有未动）",
                  injected, added
                ),
              );
            } else {
              log_bwbrowser(
                "history_sync",
                "  浏览历史下行：云端条目本地均已有（或本地库未生成），无需注入",
              );
            }
            // base 记录本次云端内容（作为下次退出上行的骤减基准）
            let _ = BwbrowserAuthManager::write_base_history(&history_profile, &cloud);
          }
          Ok(_) => log_bwbrowser("history_sync", "  云端暂无浏览历史数据，跳过下行"),
          Err(e) => log_bwbrowser(
            "history_sync",
            &format!("  云端拉取浏览历史失败（忽略）: {e}"),
          ),
        }
      }
      // 全量 Cookie 云备份已改为手动模式（2026-12-01）：编辑账号弹窗
      // 「数据迁移与备份」模块的「从服务器拉取导入本地」按钮负责下行，
      // 不再启动账号时自动注入。
      // 4. 运营账号导航书签（2026-12-06）：拉取本公司 YouTube/TikTok 账号主页
      //    列表，写入书签栏固定文件夹「运营账号导航」（子文件夹 = 归属人-账号名）。
      //    不受账号级开关限制，每次启动对齐；失败静默，绝不阻塞启动。
      //    复用组书签的可写性护栏（临时/加密 profile 跳过，防明文写坏密文文件）。
      match BWBROWSER_AUTH.get_account_nav_bookmarks().await {
        Ok(list) => {
          let nav_bookmarks: Vec<crate::group_bookmarks::GroupBookmark> = list
            .into_iter()
            .filter(|b| {
              crate::mcp_server::is_navigable_url(&b.url)
                && !b.url.eq_ignore_ascii_case("about:blank")
            })
            .collect();
          let nav_count = nav_bookmarks.len();
          match crate::group_bookmarks::apply_nav_folder_for_profile(&profile, &nav_bookmarks) {
            Ok(true) => log_bwbrowser(
              "launch_account",
              &format!("  运营账号导航已写入：{} 个账号主页", nav_count),
            ),
            Ok(false) => {}
            Err(e) => log_bwbrowser(
              "launch_account",
              &format!("  运营账号导航写入失败（忽略）: {e}"),
            ),
          }
        }
        Err(e) => log_bwbrowser(
          "launch_account",
          &format!("  运营账号导航拉取失败（忽略）: {e}"),
        ),
      }
    }
    // 首次启动（本地无指纹）时，浏览器内核启动内部要现场生成指纹 + 探测
    // 代理地理位置，会卡在 75% 十几秒。把这两个子阶段的进度回传给前端，
    // 让用户看到"正在生成设备指纹/正在探测代理出口地理位置"而不是干等。
    let fp_emit_app = app_handle.clone();
    let options = crate::browser_runner::LaunchOptions {
      gate: crate::launch_gate::FingerprintGate::Advisory,
      on_fingerprint_progress: Some(std::sync::Arc::new(move |stage: &str| {
        let _ = fp_emit_app.emit(
          "account-launch-progress",
          serde_json::json!({
            "account_id": account_id,
            "pct": 80,
            "label": stage,
          }),
        );
      })),
      shield_platform: server_platform.clone(),
      kernel_override,
      profile_label: Some(account_window_label(
        &server_account_name,
        server_phone_id.as_deref(),
      )),
      gpu_acceleration: server_gpu_acceleration,
      ..Default::default()
    };
    crate::browser_runner::launch_browser_profile_impl(
      app_handle.clone(),
      profile,
      launch_url,
      options,
    )
    .await
    .map_err(passthrough_backend_error)?
  };

  // browser_runner 的 save_process_info 会覆盖 proxy_id，
  // 启动后直接修复 metadata.json
  if let Some(ref new_pid) = local_proxy_id {
    let pm = crate::profile::manager::ProfileManager::instance();
    let profiles_dir = pm.get_profiles_dir();
    let metadata_path = profiles_dir
      .join(launched_profile.id.to_string())
      .join("metadata.json");
    if let Ok(content) = std::fs::read_to_string(&metadata_path) {
      if let Ok(mut json) = serde_json::from_str::<serde_json::Value>(&content) {
        let current_pid = json
          .get("proxy_id")
          .and_then(|v| v.as_str())
          .map(|s| s.to_string());
        if current_pid.as_deref() != Some(new_pid.as_str()) {
          log_bwbrowser(
            "launch_account",
            &format!(
              "  ⚠ 启动后 proxy_id 被覆盖: {:?} → 直接修复为 {:?}",
              current_pid, new_pid
            ),
          );
          json["proxy_id"] = serde_json::Value::String(new_pid.clone());
          json["vpn_id"] = serde_json::Value::Null;
          if let Ok(new_json) = serde_json::to_string_pretty(&json) {
            let _ = std::fs::write(&metadata_path, new_json.as_bytes());
            log_bwbrowser("launch_account", "  ✓ 启动后 proxy_id 已修复");
          }
        }
      }
    }
  }

  // 5. Wayfern 内核级时区设置：getFingerprint → 改时区 → setFingerprint
  //    这比 CDP Emulation 更可靠，因为是 Wayfern 内核自己设置的，所有 tab 都生效。
  //    Emulation.setTimezoneOverride 只对当前 tab 生效，新 tab 不继承。
  let skip_cdp_tz = has_fingerprint_config;
  if !skip_cdp_tz {
    let process_alive = launched_profile.process_id.is_none_or(|pid| {
      use sysinfo::{ProcessRefreshKind, RefreshKind, System};
      let system = System::new_with_specifics(
        RefreshKind::nothing().with_processes(ProcessRefreshKind::everything()),
      );
      let alive = system.process(sysinfo::Pid::from_u32(pid)).is_some();
      if !alive {
        log_bwbrowser_error(
          "launch_account",
          &format!("  [Wayfern-TZ] 浏览器进程 {} 已退出，跳过时区设置", pid),
        );
      }
      alive
    });

    if process_alive {
      let tz_for_inject = if timezone_for_cdp.as_ref().is_none_or(|tz| tz.is_empty()) {
        geo_info.as_ref().map(|geo| geo.timezone.clone())
      } else {
        timezone_for_cdp.clone()
      };

      if let Some(ref tz) = tz_for_inject {
        if !tz.is_empty() {
          // 第一步：用 Wayfern 自己的 CDP 命令设置时区 + 语言
          //   getFingerprint → 修改 timezone + language → setFingerprint
          //   这样时区和语言都是 Wayfern 内核级设置，所有 tab 都生效
          let lang = lang_for_cdp.as_deref();
          let lat = geo_info.as_ref().and_then(|geo| geo.latitude);
          let lng = geo_info.as_ref().and_then(|geo| geo.longitude);
          log_bwbrowser(
            "launch_account",
            &format!(
              "  [Wayfern-TZ] 开始设置内核时区: {} 语言: {:?}...",
              tz, lang
            ),
          );

          let wayfern_tz_set = match crate::wayfern_manager::WayfernManager::instance()
            .set_wayfern_timezone(&launched_profile, tz, lang, lat, lng)
            .await
          {
            Ok(true) => {
              log_bwbrowser(
                "launch_account",
                &format!("  [Wayfern-TZ] ✓ Wayfern 内核时区已设置: {}", tz),
              );
              true
            }
            Ok(false) => {
              log_bwbrowser(
                "launch_account",
                "  [Wayfern-TZ] Wayfern 不支持时区设置，回退到 CDP 注入",
              );
              false
            }
            Err(e) => {
              log_bwbrowser_error(
                "launch_account",
                &format!("  [Wayfern-TZ] ✗ Wayfern 时区设置失败: {}", e),
              );
              false
            }
          };

          // 第二步：如果 Wayfern 内核级设置失败，回退到 CDP 注入
          if !wayfern_tz_set {
            log_bwbrowser(
              "launch_account",
              "  [CDP-TZ] 开始 CDP 时区注入（fallback）...",
            );
            match crate::cookie_sync::inject_timezone_via_cdp(&launched_profile, tz).await {
              Ok(_) => {
                log_bwbrowser(
                  "launch_account",
                  &format!("  [CDP-TZ] ✓ CDP 时区注入成功: {}", tz),
                );
              }
              Err(e) => {
                log_bwbrowser_error(
                  "launch_account",
                  &format!("  [CDP-TZ] ✗ CDP 时区注入失败: {}", e),
                );
              }
            }
          }
        }
      }
    } else {
      log_bwbrowser(
        "launch_account",
        "  [CDP-TZ] 跳过：Wayfern 内核级指纹已生效（identity/setFingerprint），无需 <script> 注入",
      );
    }
  }

  // 5.1 启动后注入云端 Cookie（后台异步执行，不阻塞启动）
  //     以前是同步等待，CDP 重试最多 20 秒会导致启动感觉很慢。
  //     现在放到 tokio 后台任务，浏览器先返回启动成功，cookie 在后台注入。
  let app_handle_spawn = app_handle_clone.clone();
  let profile_spawn = launched_profile.clone();
  let server_platform_spawn = server_platform.clone();
  let launch_url_spawn = launch_url_for_cookie.clone();
  let channel_profile_id = profile_id_str.clone();
  tokio::spawn(async move {
    if let Err(e) = inject_cloud_cookies_after_launch(
      &app_handle_spawn,
      account_id,
      &profile_id_str,
      &profile_spawn,
      is_fresh_profile,
      server_platform_spawn.as_deref(),
      launch_url_spawn.as_deref(),
      cloud_prefetch,
    )
    .await
    {
      log_bwbrowser_error("launch_account", &format!("  Cookie 注入失败: {}", e));
    }
  });

  // 5.5 验证指纹是否成功注入（通过 CDP 读取实际指纹信息）
  if has_fingerprint_config {
    match verify_fingerprint_via_cdp(&launched_profile).await {
      Ok(info) => {
        log_bwbrowser(
          "launch_account",
          &format!(
            "  ✓ 指纹验证成功: ua={}, timezone={}, language={}, platform={}",
            info.user_agent.chars().take(50).collect::<String>(),
            info.timezone,
            info.language,
            info.platform
          ),
        );
      }
      Err(e) => {
        // 浏览器自动化闸门的付费套餐拒绝属预期情况（免费套餐下 CDP evaluate 一律被拒，
        // 与 cookie_sync 的处理策略一致），打普通日志即可；其余失败才记 ERROR。
        let msg = e.to_string();
        if msg.contains("paid") || msg.contains("requires") || msg.contains("-32000") {
          log_bwbrowser(
            "launch_account",
            &format!(
              "  指纹复核被自动化闸门限制（免费套餐属预期），已跳过: {}",
              msg
            ),
          );
        } else {
          log_bwbrowser_error("launch_account", &format!("  指纹验证失败: {}", msg));
        }
      }
    }
  }

  // 5.8 指纹/身份同步回云端环境（确保换机后使用相同指纹）
  //     之前只有"新生成 identity_id"分支会上传。离线指纹路径（永不生成
  //     identity_id）生成的本地指纹永远不会回传云端，云端环境始终没有
  //     fingerprint，换机后拉不到指纹又本地重新生成 → 每台机器指纹都不同。
  //     现在补上离线分支：云端环境没有指纹且启动后 profile 已有指纹时回传。
  let identity_id_after = launched_profile
    .wayfern_config
    .as_ref()
    .and_then(|c| c.identity_id.clone());
  if identity_id_before.is_none() {
    // 有本地指纹才回传（identity 路径：新生成了 identity_id；
    // 离线路径：云端环境没有指纹且本次启动生成/保留了本地指纹）。
    // 云端本来就有指纹时（has_fingerprint_config=true）不需要回传，
    // 那正是要拉取的目标，回传只会用本地值覆盖它。
    let has_local_fp = launched_profile
      .wayfern_config
      .as_ref()
      .is_some_and(|c| c.fingerprint.is_some());
    if identity_id_after.is_some() || (!has_fingerprint_config && has_local_fp) {
      if let Some(new_identity_id) = identity_id_after.as_ref() {
        log_bwbrowser(
          "launch_account",
          &format!("  新生成 identity_id={}，同步到云端环境", new_identity_id),
        );
      } else {
        log_bwbrowser(
          "launch_account",
          "  新生成本地指纹（无 identity_id），同步到云端环境",
        );
      }
      let env_uuid_for_sync = new_env_uuid
        .as_deref()
        .or_else(|| server_env_uuid.as_deref().filter(|s| !s.is_empty()));
      if let Some(env_uuid) = env_uuid_for_sync {
        // 从 launched_profile 构建新的 fingerprint_config
        let fp_json = launched_profile
          .wayfern_config
          .as_ref()
          .map(wayfern_config_to_fingerprint_json)
          .unwrap_or_default();
        let env_name = format!(
          "[{}] {}",
          server_platform.as_deref().unwrap_or(""),
          server_account_name
        );
        match BWBROWSER_AUTH
          .sync_cloud_env(
            env_uuid,
            &env_name,
            Some(&format!("Cloud account: {}", server_account_name)),
            "chromium",
            Some(&fp_json),
            None,
            None,
            "ready",
          )
          .await
        {
          Ok(_) => log_bwbrowser("launch_account", "  ✓ 指纹已同步到云端环境"),
          Err(e) => log_bwbrowser_error(
            "launch_account",
            &format!("  指纹同步到云端环境失败: {}", e),
          ),
        }
      }
    }
  }

  // 6. Cookie 回传在 inject_cloud_cookies_after_launch 中完成（启动后立即通过 CDP 导出回传）
  //    浏览器关闭时不再回传，避免 SQLite 锁定问题和重复上传

  // 启动完成前校验浏览器进程仍存活：若已退出，视为启动失败并提示
  {
    let alive = launched_profile.process_id.is_none_or(|pid| {
      use sysinfo::{ProcessRefreshKind, RefreshKind, System};
      let system = System::new_with_specifics(
        RefreshKind::nothing().with_processes(ProcessRefreshKind::everything()),
      );
      system.process(sysinfo::Pid::from_u32(pid)).is_some()
    });
    if !alive {
      log_bwbrowser_error("launch_account", "  浏览器进程已退出，启动失败");
      let _ = emit_app.emit(
        "account-launch-failed",
        serde_json::json!({
          "account_id": account_id,
          "account_name": server_account_name,
          "reason": "浏览器启动后进程未保持运行",
        }),
      );
      return Err("浏览器启动后进程未保持运行，未能正常打开".to_string());
    }
  }

  emit_progress(100, "浏览器已启动");
  log_bwbrowser("launch_account", "✓ 启动成功");

  // 上报启动成功记录到服务器（logs.php 指纹浏览器页）
  let final_env_uuid = new_env_uuid
    .as_deref()
    .or_else(|| server_env_uuid.as_deref().filter(|s| !s.is_empty()));
  log_launch_to_server(
    account_id,
    &server_account_name,
    server_platform.as_deref(),
    "account",
    launch_url_for_cookie.as_deref(),
    final_env_uuid,
    server_proxy_node.as_deref(),
    "success",
    "",
  );

  // 6.5 YouTube 账号启动后从本机会话 cookie 解析频道信息并回传服务器：
  //     频道 ID 存 channel_id，标识名(@handle)→pure_username。
  //     【2026-11-20 用户要求】不再回写账号名称（account_name）——解析结果经常是错的
  //     （未登录态/代理页抓到默认名覆盖云端正确名称），名称只允许编辑账号手动维护。
  //     只在取到且与服务器当前值不同才保存；后台重试几轮（等 cookie 注入/落盘），
  //     失败只记日志，不影响本次启动。
  let is_youtube_account = server_platform
    .as_deref()
    .is_some_and(|p| p.eq_ignore_ascii_case("youtube"));
  let channel_id_missing = server_channel_id
    .as_deref()
    .map(|s| s.trim().is_empty())
    .unwrap_or(true);
  if is_youtube_account {
    let mut channel_known_id = if channel_id_missing {
      None
    } else {
      server_channel_id.clone()
    };
    let channel_account_id = account_id;
    let mut channel_server_pure_username = server_pure_username.clone();
    tokio::spawn(async move {
      for attempt in 1..=4u32 {
        tokio::time::sleep(std::time::Duration::from_secs(15 * attempt as u64)).await;
        let info = match crate::cookie_health::extract_youtube_channel(
          &channel_profile_id,
          channel_known_id.as_deref(),
        )
        .await
        {
          Some(info) => Some(info),
          None => {
            // HTTP cookie 探测未命中（cookie 文件被占用/未登录/代理失败）→
            // CDP 兜底：直接从运行中浏览器的 YouTube 页面取。
            match crate::cookie_health::extract_youtube_channel_via_cdp(&channel_profile_id).await {
              Some(info) => {
                log_bwbrowser("launch_account", "  ✓ HTTP 探测未命中，CDP 页面兜底命中");
                Some(info)
              }
              None => None,
            }
          }
        };
        let Some(info) = info else {
          log_bwbrowser(
            "launch_account",
            &format!("  YouTube 频道信息第 {attempt} 次解析未命中（可能尚未登录或 cookie 未落盘）"),
          );
          continue;
        };
        let send_id = if channel_known_id.is_none() {
          Some(info.id.clone())
        } else {
          None
        };
        let send_handle = info.handle.clone().and_then(|h| {
          let h = h.trim().to_string();
          let current = channel_server_pure_username.as_deref().unwrap_or("").trim();
          (!h.is_empty() && h != current).then_some(h)
        });
        if send_id.is_none() && send_handle.is_none() {
          log_bwbrowser("launch_account", "  YouTube 频道信息与服务器一致，跳过保存");
          return;
        }
        log_bwbrowser(
          "launch_account",
          "  ✓ 从会话解析到 YouTube 频道信息，正在保存到服务器",
        );
        match bwbrowser_update_account_info(
          channel_account_id,
          None,
          None,
          None,
          None,
          None,
          None,
          send_handle.clone(),
          None,
          None,
          None,
          None,
          None,
          None,
          None,
          None,
          // google_backup_codes / google_backup_codes_used + 账号资料扩展 7 字段（2026-12-08）：
          // 本次只回写频道信息，均不动
          None,
          None,
          None,
          None,
          None,
          None,
          None,
          None,
          None,
          send_id.clone(),
          None,
          None,
          None,
          None,
          // 💳 adsense_email / adsense_pub_id / paypal_email（2026-12-08）：本次只回写频道信息，均不动
          None,
          None,
          None,
          // 🧬 derived_platforms（2026-12-13）：本次只回写频道信息，不动
          None,
        )
        .await
        {
          Ok(_) => {
            log_bwbrowser(
              "launch_account",
              &format!(
                "  ✓ YouTube 频道信息已保存: id={:?}, 标识名→pure_username={:?}（账号名称不回写）",
                send_id, send_handle
              ),
            );
            // 本地基准值同步为已保存的值，下一轮只补还没拿到的字段；
            // 只保存了频道 ID 时继续轮次（用已知 ID 免 cookie 抓公开频道页补标识名）。
            if let Some(h) = &send_handle {
              channel_server_pure_username = Some(h.clone());
            }
            if let Some(id) = &send_id {
              channel_known_id = Some(id.clone());
            }
            if send_handle.is_some() {
              return;
            }
          }
          Err(e) => {
            log_bwbrowser_error(
              "launch_account",
              &format!("  ⚠ 保存 YouTube 频道信息失败: {}", e),
            );
            return;
          }
        }
      }
      log_bwbrowser(
        "launch_account",
        "  ⚠ 未能从会话解析 YouTube 频道信息（账号可能未登录 YouTube）",
      );
    });
  }

  // 7. 打开启动网址。账号配置了 start_urls → 开配置里的自选网址（平台网址已在启动页或被取消）；
  //    未配置 → 旧行为：打开环境配置的 start_urls（额外标签，如 browserscan.net）
  let mut extra_start_urls: Vec<String> = if launch_from_selection {
    selected_urls[1..].to_vec()
  } else if account_start_configured {
    selected_urls
  } else {
    BWBROWSER_AUTH
      .list_cloud_envs(None)
      .await
      .ok()
      .and_then(|envs| {
        envs
          .iter()
          .find(|e| final_env_uuid.is_some_and(|u| e.env_uuid == u))
          .and_then(|e| e.start_urls.clone())
      })
      .unwrap_or_default()
      .into_iter()
      .map(|u| u.trim().to_string())
      .filter(|u| !u.is_empty())
      .collect()
  };
  // 派生平台开页（2026-12-13）：按筛选条开——前端筛选在哪个派生平台（target_platform），
  // 启动后就只开 YouTube + 那一个派生页面，不再把勾选的全部弹一遍。
  // target_platform 为 None（筛选在全部/母平台）或不在账号勾选集合里时，一个派生页都不开。
  {
    let derived_codes: Vec<String> = server_derived_platforms
      .as_deref()
      .unwrap_or("")
      .split(',')
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty())
      .collect();
    let target = target_platform
      .as_deref()
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty() && derived_codes.contains(s));
    if let Some(code) = target {
      match fetch_platform_url(&code).await {
        Some(url) => {
          let url = url.trim().to_string();
          // 与启动页/已排标签重复则跳过
          if !url.is_empty()
            && launch_url_for_cookie.as_deref() != Some(url.as_str())
            && !extra_start_urls.iter().any(|u| u == &url)
          {
            log_bwbrowser(
              "launch_account",
              &format!("  ✓ 追加派生平台开页: {} -> {}", code, url),
            );
            extra_start_urls.push(url);
          }
        }
        None => {
          log_bwbrowser(
            "launch_account",
            &format!("  ⚠ 派生平台 {} 无配置网址，跳过开页", code),
          );
        }
      }
    }
  }
  if !extra_start_urls.is_empty() {
    let runner = crate::browser_runner::BrowserRunner::instance();
    for url in extra_start_urls.iter() {
      if launch_url_for_cookie.as_deref() == Some(url.as_str()) {
        continue; // 已作为启动页打开，不重复开标签
      }
      match runner
        .open_url_in_existing_browser(app_handle.clone(), &launched_profile, url, None)
        .await
      {
        Ok(_) => log_bwbrowser("launch_account", &format!("  ✓ 已打开启动网址: {}", url)),
        Err(e) => log_bwbrowser(
          "launch_account",
          &format!("  ⚠ 打开启动网址失败 {}: {}", url, e),
        ),
      }
    }

    // 上面这些标签页是在启动时指纹应用之后才打开的，从未收到
    // Wayfern.setFingerprint；内核会对这种未应用指纹的 target 模拟宿主暗色
    // 系统表面（SystemUsesLightTheme=0 → prefers-color-scheme: dark），
    // 导致"跟随设备也一直是暗色"。补发同一份指纹即可清除该模拟
    // （对已应用过的 target 幂等无害）。
    if launched_profile.browser == "wayfern" {
      if let Some(cfg) = launched_profile.wayfern_config.as_ref() {
        let pm = crate::profile::manager::ProfileManager::instance();
        let profiles_dir = pm.get_profiles_dir();
        let profile_data_path =
          crate::ephemeral_dirs::get_effective_profile_path(&launched_profile, &profiles_dir);
        match crate::wayfern_manager::WayfernManager::instance()
          .reapply_fingerprint_to_page_targets(
            &profile_data_path.to_string_lossy(),
            cfg,
            &launched_profile.version,
          )
          .await
        {
          Ok(n) if n > 0 => log_bwbrowser(
            "launch_account",
            &format!("  ✓ 指纹已补应用到 {n} 个标签页（清除内核暗色模拟）"),
          ),
          Ok(_) => {}
          Err(e) => log_bwbrowser(
            "launch_account",
            &format!("  ⚠ 指纹补应用失败（页面可能维持暗色）: {e}"),
          ),
        }
      }
    }
  }

  Ok("ok".to_string())
}

/// 从平台配置 API 获取指定平台的创作者主页 URL
async fn fetch_platform_url(platform: &str) -> Option<String> {
  log_bwbrowser(
    "platform_url",
    &format!(
      "请求平台配置: platform={}, url={}",
      platform, PLATFORM_CONFIG_API_URL
    ),
  );

  // GET 请求获取全量平台列表，然后本地匹配
  let resp = match BWBROWSER_AUTH
    .client
    .get(PLATFORM_CONFIG_API_URL)
    .send()
    .await
  {
    Ok(r) => r,
    Err(e) => {
      log_bwbrowser_error("platform_url", &format!("请求失败: {}", e));
      return None;
    }
  };

  let body = match resp.text().await {
    Ok(b) => b,
    Err(e) => {
      log_bwbrowser_error("platform_url", &format!("读取响应失败: {}", e));
      return None;
    }
  };

  // 调试：打印原始响应（截断前 500 字符）
  let debug_body = if body.len() > 500 {
    format!("{}(共 {} 字节)", trunc(&body, 500), body.len())
  } else {
    body.clone()
  };
  log_bwbrowser("platform_url", &format!("原始响应: {}", debug_body));

  let result: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::json!({}));

  // 尝试从 data.platforms 获取（API 包装格式）
  let platforms_value = result
    .get("data")
    .and_then(|d| d.get("platforms"))
    .or_else(|| result.get("platforms"));

  if let Some(platforms) = platforms_value {
    // 支持两种格式：对象（key 是平台 id）或数组（每项有 id/platform 字段）
    if let Some(map) = platforms.as_object() {
      // 格式 1: platforms 是对象 { "youtube": { creator_url: "..." }, ... }
      let platform_keys: Vec<&str> = map.keys().map(|k| k.as_str()).collect();
      log_bwbrowser(
        "platform_url",
        &format!(
          "API 返回平台列表 (对象格式, {}个): [{}]",
          platform_keys.len(),
          platform_keys.join(", ")
        ),
      );

      let platform_lower = platform.to_lowercase();
      for (key, value) in map {
        if key.to_lowercase() == platform_lower {
          if let Some(url) = value.get("creator_url").and_then(|u| u.as_str()) {
            if !url.is_empty() {
              log_bwbrowser(
                "platform_url",
                &format!("✓ API 返回: {} -> {}", platform, url),
              );
              return Some(url.to_string());
            }
          }
        }
      }
    } else if let Some(arr) = platforms.as_array() {
      // 格式 2: platforms 是数组 [{ id/platform: "youtube", creator_url: "..." }, ...]
      // 先看看第一个元素有哪些字段（调试用）
      if let Some(first) = arr.first() {
        let keys: Vec<&str> = first
          .as_object()
          .map(|o| o.keys().map(|k| k.as_str()).collect())
          .unwrap_or_default();
        log_bwbrowser(
          "platform_url",
          &format!(
            "API 返回平台列表 (数组格式, {}个), 首项字段: [{}]",
            arr.len(),
            keys.join(", ")
          ),
        );
      }

      let platform_lower = platform.to_lowercase();
      for item in arr {
        // 尝试 id、platform、name 字段匹配
        let matched = ["id", "platform", "name"]
          .iter()
          .filter_map(|field| item.get(field).and_then(|v| v.as_str()))
          .any(|val| val.to_lowercase() == platform_lower);

        if matched {
          if let Some(url) = item.get("creator_url").and_then(|u| u.as_str()) {
            if !url.is_empty() {
              log_bwbrowser(
                "platform_url",
                &format!("✓ API 返回: {} -> {}", platform, url),
              );
              return Some(url.to_string());
            }
          }
        }
      }
    }
  }

  log_bwbrowser(
    "platform_url",
    &format!("未找到平台 {} 的 creator_url", platform),
  );
  None
}

/// Platform code -> display-name (中文名) map, fetched once from the platform
/// config API and cached for the life of the process. Lets the UI render
/// `hongguo` as 红果短剧 instead of the raw pinyin key.
#[tauri::command]
pub async fn bwbrowser_platform_names() -> Result<std::collections::HashMap<String, String>, String>
{
  use std::collections::HashMap;
  use std::sync::{Mutex, OnceLock};

  fn cache() -> &'static Mutex<Option<HashMap<String, String>>> {
    static CACHE: OnceLock<Mutex<Option<HashMap<String, String>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
  }

  if let Some(names) = cache().lock().ok().and_then(|g| g.clone()) {
    return Ok(names);
  }

  log_bwbrowser("platform_names", "请求 platform_config 拉取平台中文名映射");
  let resp = BWBROWSER_AUTH
    .client
    .get(PLATFORM_CONFIG_API_URL)
    .send()
    .await
    .map_err(|e| {
      log_bwbrowser_error("platform_names", &format!("请求失败: {e}"));
      format!("请求平台配置失败: {e}")
    })?;
  let body = resp.text().await.map_err(|e| {
    log_bwbrowser_error("platform_names", &format!("读取响应失败: {e}"));
    e.to_string()
  })?;
  let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| {
    log_bwbrowser_error("platform_names", &format!("解析 JSON 失败: {e}"));
    e.to_string()
  })?;
  let platforms = value
    .get("data")
    .and_then(|d| d.get("platforms"))
    .or_else(|| value.get("platforms"));

  let mut names = HashMap::default();
  if let Some(arr) = platforms.and_then(|v| v.as_array()) {
    // data.platforms 是对象数组：[{ "id": "douyin", "name": "抖音", ... }]
    for item in arr {
      let id = item.get("id").and_then(|n| n.as_str());
      let name = item.get("name").and_then(|n| n.as_str());
      if let (Some(id), Some(name)) = (id, name) {
        names.insert(id.to_string(), name.to_string());
      }
    }
  } else if let Some(map) = platforms.and_then(|v| v.as_object()) {
    // 兼容旧结构：{ code: { "name": ... } }
    for (code, item) in map {
      if let Some(name) = item.get("name").and_then(|n| n.as_str()) {
        names.insert(code.clone(), name.to_string());
      }
    }
  }

  if let Ok(mut guard) = cache().lock() {
    *guard = Some(names.clone());
  }
  log_bwbrowser(
    "platform_names",
    &format!("平台中文名映射加载完成，共 {} 个", names.len()),
  );
  Ok(names)
}

/// 可派生平台清单（2026-12-13）：platform_config 中带 `derive_from` 的条目，
/// 供账号编辑弹窗「Google 平台家族」勾选区动态渲染（后台加平台即自动出现）。
/// 返回 { code: { name, derive_from, icon } }，前端按母平台过滤显示。
#[derive(Debug, Clone, serde::Serialize)]
pub struct DerivedPlatformEntry {
  pub name: String,
  pub derive_from: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub icon: Option<String>,
}

#[tauri::command]
pub async fn bwbrowser_derived_platforms(
) -> Result<std::collections::HashMap<String, DerivedPlatformEntry>, String> {
  use std::sync::{Mutex, OnceLock};

  type EntryMap = std::collections::HashMap<String, DerivedPlatformEntry>;

  fn cache() -> &'static Mutex<Option<EntryMap>> {
    static CACHE: OnceLock<Mutex<Option<EntryMap>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
  }

  if let Some(entries) = cache().lock().ok().and_then(|g| g.clone()) {
    return Ok(entries);
  }

  log_bwbrowser("derived_platforms", "请求 platform_config 拉取可派生平台");
  let resp = BWBROWSER_AUTH
    .client
    .get(PLATFORM_CONFIG_API_URL)
    .send()
    .await
    .map_err(|e| {
      log_bwbrowser_error("derived_platforms", &format!("请求失败: {e}"));
      format!("请求平台配置失败: {e}")
    })?;
  let body = resp.text().await.map_err(|e| {
    log_bwbrowser_error("derived_platforms", &format!("读取响应失败: {e}"));
    e.to_string()
  })?;
  let value: serde_json::Value = serde_json::from_str(&body).map_err(|e| {
    log_bwbrowser_error("derived_platforms", &format!("解析 JSON 失败: {e}"));
    e.to_string()
  })?;
  let platforms = value
    .get("data")
    .and_then(|d| d.get("platforms"))
    .or_else(|| value.get("platforms"));

  let mut entries: EntryMap = std::collections::HashMap::default();
  // data.platforms 实际是对象数组 [{ "id": "gemini", ..., "derive_from": "youtube" }]
  // （api_get_platform_config.php 中转输出），平台 code 在 `id` 字段；兼容旧对象结构
  if let Some(arr) = platforms.and_then(|v| v.as_array()) {
    for item in arr {
      let code = item
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
      if code.is_empty() {
        continue;
      }
      let derive_from = item
        .get("derive_from")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
      if derive_from.is_empty() {
        continue;
      }
      entries.insert(
        code,
        DerivedPlatformEntry {
          name: item
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string(),
          derive_from,
          icon: item
            .get("icon")
            .and_then(|n| n.as_str())
            .map(|s| s.to_string()),
        },
      );
    }
  } else if let Some(map) = platforms.and_then(|v| v.as_object()) {
    // 兼容旧结构：{ code: { ..., "derive_from": ... } }
    for (code, item) in map {
      let derive_from = item
        .get("derive_from")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
      if derive_from.is_empty() {
        continue;
      }
      entries.insert(
        code.clone(),
        DerivedPlatformEntry {
          name: item
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or(code)
            .to_string(),
          derive_from,
          icon: item
            .get("icon")
            .and_then(|n| n.as_str())
            .map(|s| s.to_string()),
        },
      );
    }
  }

  if let Ok(mut guard) = cache().lock() {
    *guard = Some(entries.clone());
  }
  log_bwbrowser(
    "derived_platforms",
    &format!("可派生平台加载完成，共 {} 个", entries.len()),
  );
  Ok(entries)
}

/// 自动填表的一个字段步骤：role 决定填什么值（email / password），selectors 是按序
/// 尝试的候选 DOM 选择器（命中第一个即填写）。
///
/// `split`: 分体式验证码框（如 PayPal 的 6 格 OTP，每格一个数字）。配置为
/// `{"selector": "...", "length": 6}` 时，把整串验证码按格拆开逐格输入——
/// 每格用同一 selector 配 :nth-match/[[data-idx]] 类定位（selectors 里放
/// 逐格选择器，第 N 个元素填第 N 位）。split 有值时 selectors 语义变为
/// 「逐格定位」，普通整框填法不执行。
#[derive(Debug, Clone, serde::Serialize)]
pub struct AutofillStep {
  pub role: String,
  pub selectors: Vec<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub split: Option<AutofillSplit>,
}

/// 分体式输入框的拆分参数：selector 定位每格（querySelectorAll 顺序），
/// length 为格数（也是验证码位数）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct AutofillSplit {
  pub length: usize,
}

/// 自动填表的一条命中规则。同一规则内 host 与 path 是 AND，不同规则之间是 OR，
/// 空数组表示该维度不过滤。
#[derive(Debug, Clone, serde::Serialize)]
pub struct AutofillMatchRule {
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub hosts: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub host_suffixes: Vec<String>,
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub paths: Vec<String>,
}

/// 一个平台的自动填表方案，可来自服务端 platform_config 的 `platforms[].autofill`。
#[derive(Debug, Clone, serde::Serialize)]
pub struct AutofillPlan {
  pub matching: Vec<AutofillMatchRule>,
  pub steps: Vec<AutofillStep>,
  #[serde(default)]
  pub submit: bool,
}

/// 平台完整配置（`data.platforms`）的进程级缓存，带 TTL。自动填表每 1.5s 轮询一次，
/// 不能每次都重新拉取，但也不能像平台中文名那样永久缓存——服务端改选择器要能生效。
const PLATFORM_CONFIG_TTL: std::time::Duration = std::time::Duration::from_secs(300);

fn platform_config_cache(
) -> &'static std::sync::Mutex<Option<(std::time::Instant, serde_json::Value)>> {
  static CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<(std::time::Instant, serde_json::Value)>>,
  > = std::sync::OnceLock::new();
  CACHE.get_or_init(|| std::sync::Mutex::new(None))
}

/// 平台 cookie 域名兜底：platform_config 缓存里该平台条目的 `domains` 数组。
/// 仅同步读现有缓存（TTL 由 autofill/login_check 等轮询路径驱动填充，本函数
/// 不触发网络）。自定义平台在服务端添加时会写入裸域名兜底（tk/platform_lib.php），
/// 硬编码白名单未命中的平台由此获得 cookie 过滤域名。
pub fn platform_domains_from_config(platform: &str) -> Vec<String> {
  let cached = platform_config_cache().lock().ok().and_then(|g| g.clone());
  let Some((_, doc)) = cached else {
    return Vec::new();
  };
  let platform_lower = platform.to_lowercase();
  // 兼容两种下发格式：
  // - dict  { "douge": {...} }
  // - array [ { "id": "douge", ... }, ... ]（api_get_platform_config 实际下发的是数组，
  //   此前只按 dict 查找，自定义平台永远查不到 domains，域名匹配恒为 0）
  let entry = doc
    .get(platform)
    .or_else(|| {
      doc.as_object().and_then(|m| {
        m.iter()
          .find(|(k, _)| k.to_lowercase() == platform_lower)
          .map(|(_, v)| v)
      })
    })
    .or_else(|| {
      doc.as_array().and_then(|arr| {
        arr.iter().find(|item| {
          ["id", "platform", "name"]
            .iter()
            .filter_map(|field| item.get(field).and_then(|v| v.as_str()))
            .any(|val| val.to_lowercase() == platform_lower)
        })
      })
    });
  let Some(entry) = entry else {
    return Vec::new();
  };
  entry
    .get("domains")
    .and_then(serde_json::Value::as_array)
    .map(|arr| {
      arr
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect()
    })
    .unwrap_or_default()
}

/// 拉取完整的 `data.platforms`（TTL 内走缓存，失败时回退到过期缓存以兜底）。
/// 每次真实拉取（成功/失败各一条）打一条日志：服务端改了选择器却没生效时，
/// 先看这条确认客户端到底拉到了什么。
async fn fetch_platforms_doc() -> Option<serde_json::Value> {
  let cached = platform_config_cache().lock().ok().and_then(|g| g.clone());
  if let Some((at, doc)) = cached.clone().as_ref() {
    if at.elapsed() < PLATFORM_CONFIG_TTL {
      return Some(doc.clone());
    }
  }
  let fallback_note = if cached.is_some() {
    "使用旧缓存兜底"
  } else {
    "无缓存可用，本轮无服务端方案"
  };
  let resp = match BWBROWSER_AUTH
    .client
    .get(PLATFORM_CONFIG_API_URL)
    .send()
    .await
  {
    Ok(resp) => resp,
    Err(e) => {
      log_bwbrowser_error(
        "platform_config",
        &format!("拉取失败: {e}（{fallback_note}）"),
      );
      return cached.map(|(_, doc)| doc);
    }
  };
  if !resp.status().is_success() {
    log_bwbrowser_error(
      "platform_config",
      &format!("HTTP {}: 拉取失败（{fallback_note}）", resp.status()),
    );
    return cached.map(|(_, doc)| doc);
  }
  let body = match resp.text().await {
    Ok(b) => b,
    Err(e) => {
      log_bwbrowser_error("platform_config", &format!("读取响应失败: {e}"));
      return cached.map(|(_, doc)| doc);
    }
  };
  let result: serde_json::Value = match serde_json::from_str(&body) {
    Ok(v) => v,
    Err(e) => {
      log_bwbrowser_error(
        "platform_config",
        &format!("响应不是有效 JSON: {e}，body={}", trunc(&body, 200)),
      );
      return cached.map(|(_, doc)| doc);
    }
  };
  let platforms = result
    .get("data")
    .and_then(|d| d.get("platforms"))
    .or_else(|| result.get("platforms"))
    .cloned()
    .unwrap_or_default();
  if platforms.is_null() {
    log_bwbrowser_error(
      "platform_config",
      &format!("响应缺少 platforms 字段（{fallback_note}）"),
    );
    return cached.map(|(_, doc)| doc);
  }
  let total = platforms
    .as_array()
    .map(|a| a.len())
    .or_else(|| platforms.as_object().map(|m| m.len()))
    .unwrap_or(0);
  let with_autofill = match &platforms {
    serde_json::Value::Array(a) => a
      .iter()
      .filter(|i| parse_autofill(i.get("autofill").unwrap_or(i)).is_some())
      .count(),
    serde_json::Value::Object(m) => m
      .values()
      .filter(|i| parse_autofill(i.get("autofill").unwrap_or(i)).is_some())
      .count(),
    _ => 0,
  };
  if let Ok(mut guard) = platform_config_cache().lock() {
    *guard = Some((std::time::Instant::now(), platforms.clone()));
  }
  log_bwbrowser(
    "platform_config",
    &format!(
      "配置已刷新: {total} 个平台条目，其中 autofill 方案 {with_autofill} 个（5 分钟后下次刷新）"
    ),
  );
  Some(platforms)
}

fn autofill_str_array(v: Option<&serde_json::Value>) -> Vec<String> {
  v.and_then(serde_json::Value::as_array)
    .map(|arr| {
      arr
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_string)
        .collect()
    })
    .unwrap_or_default()
}

/// 把某个平台的 `autofill` 配置项解析为方案；缺少 steps 时视为未配置。
pub fn parse_autofill(v: &serde_json::Value) -> Option<AutofillPlan> {
  let matching = v.get("matching").and_then(serde_json::Value::as_array)?;
  let mut rules = Vec::new();
  for rule in matching {
    rules.push(AutofillMatchRule {
      hosts: autofill_str_array(rule.get("hosts")),
      host_suffixes: autofill_str_array(rule.get("host_suffixes")),
      paths: autofill_str_array(rule.get("paths")),
    });
  }
  let mut steps = Vec::new();
  if let Some(arr) = v.get("steps").and_then(serde_json::Value::as_array) {
    for step in arr {
      let selectors = autofill_str_array(step.get("selectors"));
      if selectors.is_empty() {
        continue;
      }
      // 分体式验证码框（PayPal 6 格 OTP 等）：{"length": 6}，格数即位数
      let split = step.get("split").and_then(|s| {
        s.get("length")
          .and_then(serde_json::Value::as_u64)
          .filter(|&n| n > 0)
          .map(|n| AutofillSplit { length: n as usize })
      });
      steps.push(AutofillStep {
        role: step
          .get("role")
          .and_then(serde_json::Value::as_str)
          .unwrap_or("email")
          .to_string(),
        selectors,
        split,
      });
    }
  }
  if steps.is_empty() {
    return None;
  }
  Some(AutofillPlan {
    matching: rules,
    steps,
    submit: v
      .get("submit")
      .and_then(serde_json::Value::as_bool)
      .unwrap_or(false),
  })
}

/// 从云端账号 bind_phone 提取纯手机号（2026-11-29）。
///
/// bind_phone 兼容写法：
/// - 纯手机号（13938923130 / 8613938923130）→ 去掉 86 前缀直接返回
/// - 完整链接（https://yacm.xin/tk/phone_code.php?...&phone=13938923130）→
///   取 phone 参数；取不到时回退整个串里的第一个 11 位手机号
/// - 提取不到 → 空串（调用方 filter 掉，不污染 profile.phone）
///
/// 与前端 src/lib/sms-link.ts 的 extract_phone_number 行为对齐。
pub fn extract_phone_number_from_bind_phone(raw: &str) -> String {
  let s = raw.trim();
  if s.is_empty() {
    return String::new();
  }
  // 纯数字串：去 86 前缀
  let digits_only = |v: &str| -> String {
    let d: String = v.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() > 11 && d.starts_with("86") {
      d[2..].to_string()
    } else {
      d
    }
  };
  if s.chars().all(|c| c.is_ascii_digit()) {
    return digits_only(s);
  }
  if s.starts_with("http://") || s.starts_with("https://") {
    // 取 phone= 参数
    for part in s.split(['&', '?']).skip(1) {
      let Some(v) = part.strip_prefix("phone=") else {
        continue;
      };
      let d = digits_only(v);
      if !d.is_empty() {
        return d;
      }
    }
    // 兜底：URL 里第一个 11 位手机号（前后都不是数字，避免从时间戳里截）
    let bytes = s.as_bytes();
    for i in 0..bytes.len().saturating_sub(10) {
      if !bytes[i].is_ascii_digit()
        && bytes[i] == b'1'
        && (i == 0 || !bytes[i - 1].is_ascii_digit())
      {
        let candidate = &s[i..i + 11];
        if candidate.chars().all(|c| c.is_ascii_digit())
          && matches!(candidate.as_bytes()[1], b'3'..=b'9')
          && (i + 11 >= bytes.len() || !bytes[i + 11].is_ascii_digit())
        {
          return candidate.to_string();
        }
      }
    }
  }
  String::new()
}

/// bind_phone → 全部纯手机号（2026-12-08 多手机号支持）。
/// 分隔符：下划线 / 半角逗号 / 全角逗号 / 分号 / 竖线 / 空白；
/// 每个分段按 extract_phone_number_from_bind_phone 的规则归一化
/// （纯数字去 86 前缀 / URL 取 phone= 参数），去重保序。
/// 「编辑账号」绑多个手机号后，取码把整组号码传服务端任一匹配。
pub fn extract_phone_numbers_from_bind_phone(raw: &str) -> Vec<String> {
  let s = raw.trim();
  if s.is_empty() {
    return Vec::new();
  }
  let mut out: Vec<String> = Vec::new();
  for part in s.split(['_', ',', '，', ';', '；', '|', ' ', '\t']) {
    let v = extract_phone_number_from_bind_phone(part.trim());
    if !v.is_empty() && !out.contains(&v) {
      out.push(v);
    }
  }
  out
}

/// 按手机号拉取最新短信验证码（逗哥配音等「手机号+短信验证码」登录用）。
///
/// 服务端 `tk/api_phone_sms.php` 从短信转发日志（sms_data/{company_id}/）
/// 解析出验证码，鉴权与 bwbrowser_accounts.php 同款（40 位 token 快速通道）。
/// 自动填表 watcher 每轮轮询调一次：短信到了 code 非空 → 填进验证码框；
/// 未到 → 空，1.5 秒后下一轮再拉，天然支持「点发送后等短信」。
/// 短时间拉不到不报错——没收到短信是正常态，只有 HTTP/解析异常记日志。
pub async fn fetch_sms_code(phone: &str) -> Option<String> {
  let (username, token) = BWBROWSER_AUTH.get_credentials()?;
  let form = format!(
    "action=latest&username={}&password={}&phone={}",
    urlencode(&username),
    urlencode(&token),
    urlencode(phone)
  );
  let resp = BWBROWSER_AUTH
    .client
    .post(SMS_CODE_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form)
    .timeout(std::time::Duration::from_secs(5))
    .send()
    .await
    .ok()?;
  if !resp.status().is_success() {
    return None;
  }
  let body = resp.text().await.ok()?;
  let v: serde_json::Value = serde_json::from_str(&body).ok()?;
  if v.get("success").and_then(serde_json::Value::as_bool) != Some(true) {
    return None;
  }
  v.get("code")
    .and_then(serde_json::Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .map(str::to_string)
}

/// 返回服务端配置的全部自动填表方案。**只认服务端**（2026-11-24 用户拍板：
/// 取消内置本地兜底，方案变更一律改服务器 platform_config.json，5 分钟下发）。
/// 服务端某平台没配 autofill 或拉取失败时，该平台就没有自动填表——
/// 宁缺毋滥，避免「服务端方案缺 2FA 步、内置方案补位」这类职责打架。
pub async fn autofill_plans() -> Vec<AutofillPlan> {
  let mut plans = Vec::new();
  if let Some(doc) = fetch_platforms_doc().await {
    // 服务端把 autofill 嵌在平台条目下（entry.autofill.matching/steps），
    // 解析时必须取子对象；unwrap_or(item) 兼容历史上把 matching/steps
    // 直接写在条目顶层的写法。2026-11-24 之前一直传的是整个条目，
    // parse_autofill 永远 None → 服务端方案从未生效，全靠内置兜底。
    let parse_item =
      |item: &serde_json::Value| parse_autofill(item.get("autofill").unwrap_or(item));
    if let Some(arr) = doc.as_array() {
      for item in arr {
        if let Some(plan) = parse_item(item) {
          plans.push(plan);
        }
      }
    } else if let Some(map) = doc.as_object() {
      for item in map.values() {
        if let Some(plan) = parse_item(item) {
          plans.push(plan);
        }
      }
    }
  }
  plans
}

/// 判断 autofill 配置中的一条命中规则是否匹配当前 host / path。
fn autofill_rule_matches(rule: &AutofillMatchRule, host: &str, path: &str) -> bool {
  let host_ok = (rule.hosts.is_empty() && rule.host_suffixes.is_empty())
    || rule.hosts.iter().any(|h| host == h.as_str())
    || rule
      .host_suffixes
      .iter()
      .any(|s| host == s.trim_start_matches('.') || host.ends_with(s));
  let path_ok = rule.paths.is_empty()
    || rule
      .paths
      .iter()
      .any(|p| path == p.as_str() || path.contains(p));
  host_ok && path_ok
}

/// 为一页 URL 选出命中的自动填表方案（服务端配置优先，内置兜底兜底）。
pub fn autofill_plan_for_url<'a>(plans: &'a [AutofillPlan], url: &str) -> Option<&'a AutofillPlan> {
  let lower = url.to_lowercase();
  let host_port = lower.split('/').nth(2).unwrap_or("");
  let host = host_port
    .split(':')
    .next()
    .unwrap_or("")
    .trim_end_matches('.');
  let path = lower
    .split('?')
    .next()
    .unwrap_or("")
    .split('#')
    .next()
    .unwrap_or("");
  plans.iter().find(|p| {
    p.matching
      .iter()
      .any(|r| autofill_rule_matches(r, host, path))
  })
}

/// The per-platform `earnings_hide.selectors` the platform config publishes, if
/// the platform has any.
///
/// This is the authoritative "which elements are the revenue surfaces here?"
/// answer, and it is far sharper than anything a local list could guess:
/// Douyin publishes `#douyin-creator-master-menu-nav-cash`, which is exactly
/// the `收入变现` navigation entry that a class-substring selector misses.
/// `earnings_hide.js_script` is deliberately NOT executed — running remote JS
/// on every launch would hand the browser to the config host whenever the
/// signed-in employee could not see revenue; its only effect (per the style)
/// is `display: none`, so CSS achieves the same with no code of ours in the page.
pub(crate) async fn fetch_platform_earnings_hide_selectors(platform: &str) -> Vec<String> {
  let resp = match BWBROWSER_AUTH
    .client
    .get(PLATFORM_CONFIG_API_URL)
    .send()
    .await
  {
    Ok(r) => r,
    Err(e) => {
      log_bwbrowser_error("platform_url", &format!("拉取平台配置失败: {}", e));
      return Vec::new();
    }
  };
  let body = match resp.text().await {
    Ok(b) => b,
    Err(e) => {
      log_bwbrowser_error("platform_url", &format!("读取平台配置失败: {}", e));
      return Vec::new();
    }
  };
  let result: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::json!({}));
  let platforms = result
    .get("data")
    .and_then(|d| d.get("platforms"))
    .or_else(|| result.get("platforms"));
  let Some(platforms) = platforms else {
    return Vec::new();
  };
  let platform_lower = platform.to_lowercase();
  let pick = |selectors: Option<&serde_json::Value>| -> Vec<String> {
    selectors
      .and_then(|s| s.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(str::to_string))
          .collect()
      })
      .unwrap_or_default()
  };
  // 支持对象 {"douyin": {...}} 和数组 [...{ id/platform }]。
  if let Some(map) = platforms.as_object() {
    let selectors = map
      .get(&platform_lower)
      .and_then(|item| item.get("earnings_hide"))
      .and_then(|eh| eh.get("selectors"));
    return pick(selectors);
  }
  if let Some(arr) = platforms.as_array() {
    for item in arr {
      let matched = ["id", "platform"]
        .iter()
        .filter_map(|field| item.get(field).and_then(|v| v.as_str()))
        .any(|val| val.to_lowercase() == platform_lower);
      if matched {
        let selectors = item.get("earnings_hide").and_then(|eh| eh.get("selectors"));
        return pick(selectors);
      }
    }
  }
  Vec::new()
}

/// The platform's cloud-delivered `cookie_probe` login rule, if the config
/// publishes one.
///
/// New platforms ship their cookie health rule server-side (a `cookie_probe`
/// object on the platform entry in platform_config.json), so adding a platform
/// no longer requires a client release. The local table in cookie_health.rs
/// stays as the fallback for platforms without a cloud entry.
pub(crate) async fn fetch_platform_cookie_probe(
  platform: &str,
) -> Option<crate::cookie_health::CloudCookieProbe> {
  if crate::cookie_health::has_cloud_rule(platform) {
    return None;
  }
  let resp = match BWBROWSER_AUTH
    .client
    .get(PLATFORM_CONFIG_API_URL)
    .send()
    .await
  {
    Ok(r) => r,
    Err(e) => {
      log_bwbrowser_error("cookie_probe", &format!("拉取平台配置失败: {}", e));
      return None;
    }
  };
  let body = match resp.text().await {
    Ok(b) => b,
    Err(e) => {
      log_bwbrowser_error("cookie_probe", &format!("读取平台配置失败: {}", e));
      return None;
    }
  };
  let result: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::json!({}));
  let platforms = result
    .get("data")
    .and_then(|d| d.get("platforms"))
    .or_else(|| result.get("platforms"))?;
  let platform_lower = platform.to_lowercase();
  let entry = if let Some(map) = platforms.as_object() {
    map.get(&platform_lower).cloned()
  } else {
    platforms.as_array().and_then(|arr| {
      arr
        .iter()
        .find(|item| {
          ["id", "platform"]
            .iter()
            .filter_map(|field| item.get(field).and_then(|v| v.as_str()))
            .any(|val| val.to_lowercase() == platform_lower)
        })
        .cloned()
    })
  }?;
  let probe_val = entry.get("cookie_probe")?;
  match serde_json::from_value::<crate::cookie_health::CloudCookieProbe>(probe_val.clone()) {
    Ok(probe) => Some(probe),
    Err(e) => {
      log_bwbrowser_error(
        "cookie_probe",
        &format!("平台 {platform} 的 cookie_probe 字段格式错误: {e}"),
      );
      None
    }
  }
}

/// 指纹验证结果
#[derive(Debug, Clone)]
struct FingerprintInfo {
  user_agent: String,
  timezone: String,
  language: String,
  platform: String,
}

/// 通过 CDP 读取浏览器实际指纹信息，验证指纹注入是否成功
async fn verify_fingerprint_via_cdp(
  profile: &crate::profile::BrowserProfile,
) -> Result<FingerprintInfo, String> {
  let target = crate::cdp_target::resolve(profile)
    .await
    .map_err(|e| format!("CDP 连接失败: {}", e))?;

  let eval_js = r#"
    JSON.stringify({
      userAgent: navigator.userAgent,
      timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      language: navigator.language,
      platform: navigator.platform
    })
  "#;

  let result = crate::cdp_target::run_command(
    &target,
    "Runtime.evaluate",
    serde_json::json!({
      "expression": eval_js,
      "returnByValue": true,
    }),
  )
  .await
  .map_err(|e| format!("CDP 执行失败: {}", e))?;

  // 检查异常
  if result.get("exceptionDetails").is_some() {
    return Err("CDP 脚本执行异常".to_string());
  }

  let value_str = result
    .get("result")
    .and_then(|r| r.get("value"))
    .and_then(|v| v.as_str())
    .ok_or_else(|| "无法获取指纹信息".to_string())?;

  let info: serde_json::Value =
    serde_json::from_str(value_str).map_err(|e| format!("解析指纹 JSON 失败: {}", e))?;

  Ok(FingerprintInfo {
    user_agent: info
      .get("userAgent")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
    timezone: info
      .get("timezone")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
    language: info
      .get("language")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
    platform: info
      .get("platform")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
  })
}

/// 启动后注入云端 Cookie（后台异步执行）
///
/// 流程：
/// 1. 从云端拉取 Cookie
/// 2. 等待 CDP 端口就绪
/// 3. 通过 CDP 导出本地 Cookie 并评分
/// 4. 对比云端与本地评分，决定是否注入
/// 5. 注入后立即通过 CDP 导出回传云端
///
/// 该结构即 Fresh profile 场景的云端 Cookie 预取结果。
struct CloudCookiePrefetch {
  cloud_cookie_text: Option<String>,
  cloud_platform: String,
  /// true = 云端会话已失效（HTTP 探测 Expired），不应注入
  cloud_probe_expired: bool,
}

/// 启动浏览器的同时并行预取云端 Cookie（含健康探测）。
///
/// Fresh profile 的注入路径原本完全串行：拉云端（HTTP）→ 等 CDP 就绪 → 导出
/// 本地 → 本地探测 → 云端探测（HTTP）→ 注入 → 导航，页面早已用未登录状态
/// 加载完，用户要干等几秒才看到登录态恢复。其中拉取与云端探测是纯 HTTP、
/// 不依赖浏览器，与浏览器启动（数秒）完全重叠；预取后注入只剩"等 CDP +
/// 写 cookie + 导航"。
async fn prefetch_cloud_cookies(
  username: &str,
  password: &str,
  account_id: i64,
  default_platform: &str,
  profile: &crate::profile::BrowserProfile,
) -> Result<CloudCookiePrefetch, String> {
  // 健康检查经由账号自己的节点出口，与注入路径一致
  let account_proxy = crate::cookie_health::proxy_for_profile(profile);

  let form_data = format!(
    "action=get_account_cookies&username={}&password={}&account_id={}&platform={}",
    urlencode(username),
    urlencode(password),
    account_id,
    urlencode(default_platform),
  );
  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("获取云端 Cookie 失败: {}", e))?;
  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let result: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::json!({}));
  let success = result["success"].as_bool().unwrap_or(false);
  let cloud_platform = result
    .get("platform")
    .and_then(|v| v.as_str())
    .unwrap_or(default_platform)
    .to_string();
  let cloud_cookie_text = if success {
    result["cookie"].as_str().map(|s| s.to_string())
  } else {
    None
  };
  let has_cloud = cloud_cookie_text
    .as_ref()
    .map(|s| !s.is_empty() && s != "[]")
    .unwrap_or(false);

  // 云端会话健康探测：Expired 则不注入（与原注入路径同一判定）。
  // 与下方注入路径同理：这里验证的对象是云端 cookie，浏览器页面
  // （本地会话，尚无云端 cookie）的亲证结果不代表云端 cookie 的
  // 有效性，不做 gate_youtube_probe_with_cdp 页面亲证，只走纯 HTTP。
  let mut cloud_probe_expired = false;
  if has_cloud {
    if let Ok(val) =
      serde_json::from_str::<serde_json::Value>(cloud_cookie_text.as_deref().unwrap_or(""))
    {
      if let Some(arr) = val.as_array() {
        match tokio::time::timeout(
          std::time::Duration::from_secs(10),
          crate::cookie_health::probe_cdp_cookies(&cloud_platform, arr, account_proxy.as_ref()),
        )
        .await
        {
          Ok(Some((crate::cookie_health::HealthStatus::Expired, msg))) => {
            // CookieMismatch 不否决注入（2026-12-10 Mobile Dtac_1292）：
            // 手动登录刚回传的 365 分活 cookie 也被过渡态 mismatch 误杀，
            // 导致「云端明明有活 cookie 却不注入」。mismatch 是模糊信号
            // （真死会话与登录后会话建立过渡态都报它），这里只否决明确
            // 未登录信号（session cookies missing 等）；注入后由等待循环
            // 的 URL 铁证复核裁决 —— 活 cookie 命中频道即确认登录并回传，
            // 死 cookie 落登录页等手动登录，无死循环风险。
            if msg.contains("Cookie mismatch") {
              log_bwbrowser(
                "inject_cookies",
                &format!(
                  "预取：云端 Cookie 探测报 Cookie mismatch（模糊信号，不否决注入，注入后由 URL 铁证裁决）: {msg}"
                ),
              );
            } else {
              log_bwbrowser(
                "inject_cookies",
                &format!("⚠ 预取：云端 Cookie 探测已失效（{msg}），不注入"),
              );
              cloud_probe_expired = true;
            }
          }
          Ok(Some((verdict, msg))) => {
            log_bwbrowser(
              "inject_cookies",
              &format!("预取：云端 Cookie 探测: {:?} — {}", verdict, msg),
            );
          }
          Ok(None) => log_bwbrowser("inject_cookies", "预取：该平台无探测规则，按判定继续"),
          Err(_) => log_bwbrowser("inject_cookies", "预取：云端 Cookie 探测超时，按判定继续"),
        }
      }
    }
  }

  Ok(CloudCookiePrefetch {
    cloud_cookie_text,
    cloud_platform,
    cloud_probe_expired,
  })
}

async fn inject_cloud_cookies_after_launch(
  app_handle: &tauri::AppHandle,
  account_id: i64,
  _profile_id_str: &str,
  profile: &crate::profile::BrowserProfile,
  is_fresh_profile: bool,
  platform: Option<&str>,
  launch_url: Option<&str>,
  prefetched: Option<tokio::task::JoinHandle<Result<CloudCookiePrefetch, String>>>,
) -> Result<(), String> {
  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录".to_string())?;

  // Fresh profile：消费启动期间并行预取的云端 Cookie（拉取+探测已在浏览器
  // 启动的同时完成，这里零等待）。预取失败则降级走完整串行路径。
  let mut prefetched = prefetched;
  let mut early: Option<CloudCookiePrefetch> = None;
  if is_fresh_profile {
    if let Some(handle) = prefetched.take() {
      match handle.await {
        Ok(Ok(p)) => early = Some(p),
        Ok(Err(e)) => log_bwbrowser("inject_cookies", &format!("预取失败（{}），走完整路径", e)),
        Err(_) => log_bwbrowser("inject_cookies", "预取任务已取消，走完整路径"),
      }
    }
  }
  // 预取阶段已完成的云端健康探测结论（true=会话失效不注入）
  let mut cloud_probe_expired_prefetch = false;

  // 健康检查经由账号自己的节点出口，避免所有账号共享本机 IP 被平台关联。
  let account_proxy = crate::cookie_health::proxy_for_profile(profile);
  match account_proxy.as_ref() {
    Some(p) => {
      let endpoint = if p.host.is_empty() {
        p.vless_uri.as_deref().unwrap_or("").to_string()
      } else {
        format!("{}:{}", p.host, p.port)
      };
      log_bwbrowser(
        "inject_cookies",
        &format!("健康检查走账号节点: {} (type={})", endpoint, p.proxy_type),
      );
    }
    None => log_bwbrowser("inject_cookies", "账号未绑定代理，健康检查走本机网络"),
  }

  let default_platform = platform.unwrap_or("toutiao").to_string();

  // 1. 获取云端 Cookie（fresh+预取时已在启动期间并行完成，这里零等待）
  let (cloud_cookie_text, cloud_platform) = if let Some(p) = early {
    log_bwbrowser(
      "inject_cookies",
      &format!(
        "✓ 使用启动期间预取的云端 Cookie（平台={}，{}）",
        p.cloud_platform,
        if p.cloud_cookie_text.is_some() {
          "已拉取"
        } else {
          "云端为空"
        }
      ),
    );
    cloud_probe_expired_prefetch = p.cloud_probe_expired;
    (p.cloud_cookie_text, p.cloud_platform)
  } else {
    let form_data = format!(
      "action=get_account_cookies&username={}&password={}&account_id={}&platform={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      urlencode(&default_platform),
    );

    log_bwbrowser(
      "inject_cookies",
      &format!(
        "请求云端 Cookie: account_id={}, platform={}, url={}",
        account_id, default_platform, BWBROWSER_API_URL
      ),
    );

    let resp = BWBROWSER_AUTH
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| format!("获取云端 Cookie 失败: {}", e))?;

    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    log_bwbrowser(
      "inject_cookies",
      &format!("API 响应长度: {} 字节", body.len()),
    );
    if !body.is_empty() {
      let preview = if body.len() > 200 {
        trunc(&body, 200).to_string()
      } else {
        body.clone()
      };
      log_bwbrowser("inject_cookies", &format!("响应前 200 字符: {}", preview));
    }

    let result: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::json!({}));

    let success = result["success"].as_bool().unwrap_or(false);
    let cloud_platform = result
      .get("platform")
      .and_then(|v| v.as_str())
      .unwrap_or(&default_platform)
      .to_string();

    log_bwbrowser("inject_cookies", &format!("平台字段: {}", cloud_platform));

    // 2. 解析云端 Cookie
    let cloud_cookie_text = if success {
      result["cookie"].as_str().map(|s| s.to_string())
    } else {
      None
    };
    (cloud_cookie_text, cloud_platform)
  };

  let has_cloud_cookies = cloud_cookie_text
    .as_ref()
    .map(|s| !s.is_empty() && s != "[]")
    .unwrap_or(false);

  // 调试：列出云端 Cookie 的所有 domain
  if has_cloud_cookies {
    if let Ok(cookies_val) =
      serde_json::from_str::<serde_json::Value>(cloud_cookie_text.as_deref().unwrap_or(""))
    {
      if let Some(arr) = cookies_val.as_array() {
        let mut domains: Vec<String> = arr
          .iter()
          .filter_map(|c| {
            c.get("domain")
              .and_then(|v| v.as_str())
              .map(|s| s.to_string())
          })
          .collect();
        domains.sort();
        domains.dedup();
        log_bwbrowser(
          "inject_cookies",
          &format!(
            "云端 Cookie 共 {} 条，涉及 domain: [{}]",
            arr.len(),
            domains.join(", ")
          ),
        );
      }
    }
  }

  if !has_cloud_cookies {
    log_bwbrowser("inject_cookies", "无云端 Cookie，将尝试导出本地并上传");
  }

  // 计算云端 Cookie 评分
  let cloud_score = if has_cloud_cookies {
    let cloud_val =
      serde_json::from_str::<serde_json::Value>(cloud_cookie_text.as_deref().unwrap_or(""))
        .unwrap_or(serde_json::Value::Array(vec![]));
    let cloud_cookies =
      crate::cookie_sync::prepare_cookies_for_injection(&cloud_val, &cloud_platform);
    let score = crate::cookie_sync::score_cookies(&cloud_cookies, &cloud_platform);
    log_bwbrowser(
      "inject_cookies",
      &format!(
        "云端 Cookie 评分: {} 分 (可用={}, 确定登录={})",
        score.total, score.usable, score.definite_logged_in
      ),
    );
    Some(score)
  } else {
    None
  };

  // 3. 等待 CDP 端口就绪（最多 20 秒，250ms 粒度轮询，缩短就绪后的空等）
  log_bwbrowser("inject_cookies", "等待 CDP 端口就绪（最多 20 秒）...");
  let mut cdp_ready = false;
  for i in 0..80 {
    match crate::cdp_target::resolve(profile).await {
      Ok(_) => {
        cdp_ready = true;
        log_bwbrowser(
          "inject_cookies",
          &format!("CDP 端口就绪（等待 {:.1} 秒）", i as f64 * 0.25),
        );
        break;
      }
      Err(_) => {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
      }
    }
  }
  if !cdp_ready {
    return Err("CDP 端口 20 秒内未就绪".to_string());
  }

  // 4. 通过 CDP 导出本地 Cookie 并评分（fresh profile 本地必然为空，跳过省
  //    一轮 CDP 往返与评分；后续本地探测同样无意义）
  let (local_val, local_score) = if is_fresh_profile {
    log_bwbrowser("inject_cookies", "全新 profile，跳过本地 Cookie 导出与评分");
    (serde_json::Value::Array(vec![]), None)
  } else {
    let local_cookie_json = match crate::cookie_sync::export_cookies_via_cdp(profile, &[]).await {
      Ok(s) => s,
      Err(e) => {
        log_bwbrowser_error(
          "inject_cookies",
          &format!("CDP 导出本地 Cookie 失败: {}", e),
        );
        return Err(format!("CDP 导出本地 Cookie 失败: {}", e));
      }
    };

    log_bwbrowser(
      "inject_cookies",
      &format!("CDP 导出本地 Cookie 成功: {} 字节", local_cookie_json.len()),
    );

    let local_val = serde_json::from_str::<serde_json::Value>(&local_cookie_json)
      .unwrap_or(serde_json::Value::Array(vec![]));
    let local_cookies =
      crate::cookie_sync::prepare_cookies_for_injection(&local_val, &cloud_platform);
    let local_score = crate::cookie_sync::score_cookies(&local_cookies, &cloud_platform);

    // 调试：列出本地 Cookie 的所有 domain
    if let Some(arr) = local_val.as_array() {
      let mut domains: Vec<String> = arr
        .iter()
        .filter_map(|c| {
          c.get("domain")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        })
        .collect();
      domains.sort();
      domains.dedup();
      log_bwbrowser(
        "inject_cookies",
        &format!(
          "本地 CDP Cookie 共 {} 条，涉及 domain: [{}]",
          arr.len(),
          domains.join(", ")
        ),
      );
    }

    log_bwbrowser(
      "inject_cookies",
      &format!(
        "本地 Cookie 评分 (CDP): {} 分 (可用={}, 确定登录={})",
        local_score.total, local_score.usable, local_score.definite_logged_in
      ),
    );
    (local_val, Some(local_score))
  };

  // 5. 决定是否注入云端 Cookie（以本地为主）
  //    - 首次创建 profile（is_fresh_profile）：服务器有就注入（探测失效的由预取/下方云端探测拦截）
  //    - 本地 cookie 分数低于服务器 20 分以上：注入服务器的
  //    - 否则：不注入，保留本地
  let has_cloud = cloud_cookie_text
    .as_deref()
    .map(|s| !s.is_empty() && s != "[]")
    .unwrap_or(false);

  // 本地会话活性判定（先于比分，仅本地/云端都有 cookie 时有意义）：
  // 验证对象是「本地会话」，页面亲证与被验证对象一致，此处保留 gate 有意义。
  // - 本地活着 → 绝不注入云端（防止云端旧 cookie 合并进本地造成 sessionid
  //   等会话族错配掉登录；评分只看 cookie 存在性，不能作为登录依据）
  // - 本地已死（cookie 还在但登录态失效，页面停登录页）→ 改用云端恢复，
  //   不再按分数「保留本地」把死会话留在浏览器里等用户手动登录
  //   （2026-11-19 3873 实测：本地死会话 421 分挡住云端活会话 423 分，
  //   差 2≤20 保留本地，用户被迫手动一键修复删数据）
  // fresh profile 本地没有可探测的会话，直接跳过（走下方 fresh 分支）。
  let mut local_health: Option<crate::cookie_health::HealthStatus> = None;
  if has_cloud && !is_fresh_profile {
    if let Some(arr) = local_val.as_array() {
      if !arr.is_empty() {
        match tokio::time::timeout(
          std::time::Duration::from_secs(10),
          crate::cookie_health::gate_youtube_probe_with_cdp(
            profile,
            &cloud_platform,
            crate::cookie_health::probe_cdp_cookies(&cloud_platform, arr, account_proxy.as_ref())
              .await,
          ),
        )
        .await
        {
          Ok(Some((verdict, msg))) => {
            log_bwbrowser(
              "inject_cookies",
              &format!("本地 Cookie 健康检查: {:?} — {}", verdict, msg),
            );
            local_health = Some(verdict);
          }
          Ok(None) | Err(_) => {
            log_bwbrowser(
              "inject_cookies",
              "本地 Cookie 健康检查无规则/超时，按评分逻辑继续",
            );
          }
        }
      }
    }
  }

  let mut should_inject = if is_fresh_profile && has_cloud {
    log_bwbrowser("inject_cookies", "首次创建 profile，注入云端 Cookie");
    true
  } else if !has_cloud {
    log_bwbrowser("inject_cookies", "无云端 Cookie，保留本地");
    false
  } else {
    match local_health {
      // 本地会话确认有效：保留本地自洽会话，不注入
      Some(crate::cookie_health::HealthStatus::Valid) => {
        log_bwbrowser(
          "inject_cookies",
          "本地会话健康检查有效，保留本地（不注入云端）",
        );
        false
      }
      // 本地会话确认失效：改用云端 Cookie 恢复登录
      Some(_) => {
        log_bwbrowser("inject_cookies", "本地会话已失效，改用云端 Cookie 恢复登录");
        true
      }
      // 无法判定（无规则/超时/CDP 不可读）：按评分逻辑
      None => {
        let cloud_total = cloud_score.as_ref().map(|s| s.total).unwrap_or(0);
        let diff = cloud_total - local_score.as_ref().map(|s| s.total).unwrap_or(0);
        if diff > 20 {
          log_bwbrowser(
            "inject_cookies",
            &format!(
              "云端 Cookie 分数比本地高 {} 分 ({} vs {})，注入云端",
              diff,
              cloud_total,
              local_score.as_ref().map(|s| s.total).unwrap_or(0)
            ),
          );
          true
        } else {
          log_bwbrowser(
            "inject_cookies",
            &format!(
              "本地 Cookie 分数足够 (本地={} 云端={} 差={}≤20)，保留本地",
              local_score.as_ref().map(|s| s.total).unwrap_or(0),
              cloud_total,
              diff
            ),
          );
          false
        }
      }
    }
  };

  // HTTP 交叉验证（注入前）：对云端 cookie 做一次真实请求探测。
  // 评分只看 cookie 存在性，会话可能早已过期 —— 若探测到已失效，拒绝把
  // 失效会话注入浏览器（避免写坏本地状态），改为保留本地。
  // 预取阶段已探测过的（fresh+预取路径）直接用其结论，不重复发起 HTTP。
  //
  // 注意：这里刻意不做 gate_youtube_probe_with_cdp 的 CDP 页面亲证。
  // 页面此刻跑在本地（尚未注入云端 cookie 的）会话上：fresh profile 必然
  // 停在 Google 登录页、本地会话已死时同样如此 —— 页面亲证读到的
  // LOGGED_IN=false 代表的是「本地没有登录」，而不是「云端 cookie 失效」。
  // 若在此处亲证，fresh / 掉登录场景下云端活 cookie 永远被拦（注入死锁，
  // 2026-11-19 实测：3873 一键修复删本地后启动，云端 cookie 评分 429 且
  // HTTP 探测 Valid，仍被亲证推翻跳过注入，无法恢复登录，全天 52 次）。
  // 页面亲证只保留在「保留本地」与「回传云端」两个方向（页面状态与被
  // 验证对象一致）。
  if should_inject && cloud_probe_expired_prefetch {
    // 预取阶段已探测到云端会话失效：直接采用其结论，不注入也不重复 HTTP
    log_bwbrowser(
      "inject_cookies",
      "⚠ 预取阶段云端 Cookie 探测已失效，跳过注入，会话需重新登录",
    );
    should_inject = false;
  } else if should_inject
    && local_health.is_some()
    && cloud_score.as_ref().is_some_and(|s| s.definite_logged_in)
  {
    // 本地会话已被 URL 铁证判死、云端评分又确定登录：此时注入前的云端 HTTP
    // 探测既挡不住 CookieMismatch（模糊信号不否决注入），又多耗 ~2 秒代理请求。
    // 直接注入并由注入后的 URL 铁证裁决；若云端会话实际已死，注入后探针会
    // 改标 Expired 让 autofill 继续值守，恢复路径不受影响。
    log_bwbrowser(
      "inject_cookies",
      "本地会话已判失效且云端 Cookie 确定登录，跳过注入前 HTTP 探测（注入后由 URL 铁证裁决）",
    );
  } else if should_inject {
    if let Some(ref cloud_text) = cloud_cookie_text {
      let cloud_val = serde_json::from_str::<serde_json::Value>(cloud_text)
        .unwrap_or(serde_json::Value::Array(vec![]));
      if let Some(arr) = cloud_val.as_array() {
        match tokio::time::timeout(
          std::time::Duration::from_secs(10),
          crate::cookie_health::probe_cdp_cookies(&cloud_platform, arr, account_proxy.as_ref()),
        )
        .await
        {
          Ok(Some((crate::cookie_health::HealthStatus::Expired, msg))) => {
            // CookieMismatch 不否决注入（2026-12-10 Mobile Dtac_1292，与预取
            // 路径同规则）：手动登录刚回传的活 cookie 也会被过渡态 mismatch
            // 误杀（365 分确定登录=true 却「跳过注入，会话需重新登录」）。
            // mismatch 是模糊信号，只否决明确未登录信号；注入后由等待循环
            // 的 URL 铁证复核裁决，无死循环风险。
            if msg.contains("Cookie mismatch") {
              log_bwbrowser(
                "inject_cookies",
                &format!(
                  "云端 Cookie HTTP 探测报 Cookie mismatch（模糊信号，不否决注入，注入后由 URL 铁证裁决）: {msg}"
                ),
              );
            } else {
              log_bwbrowser(
                "inject_cookies",
                &format!("⚠ 云端 Cookie HTTP 探测已失效（{msg}），跳过注入，会话需重新登录"),
              );
              should_inject = false;
            }
          }
          Ok(Some((verdict, msg))) => {
            log_bwbrowser(
              "inject_cookies",
              &format!("云端 Cookie HTTP 探测: {:?} — {}", verdict, msg),
            );
          }
          Ok(None) => {
            log_bwbrowser("inject_cookies", "该平台无探测规则，按评分逻辑继续");
          }
          Err(_) => {
            log_bwbrowser(
              "inject_cookies",
              "云端 Cookie HTTP 探测超时，按评分逻辑继续",
            );
          }
        }
      }
    }
  }

  if should_inject {
    if let Some(ref cloud_text) = cloud_cookie_text {
      let cloud_val = serde_json::from_str::<serde_json::Value>(cloud_text)
        .unwrap_or(serde_json::Value::Array(vec![]));
      let cdp_cookies =
        crate::cookie_sync::prepare_cookies_for_injection(&cloud_val, &cloud_platform);

      if !cdp_cookies.is_empty() {
        match crate::cookie_sync::inject_cookies_via_cdp(profile, &cdp_cookies, launch_url).await {
          Ok(count) => {
            log_bwbrowser(
              "inject_cookies",
              &format!("✓ 云端 Cookie 注入成功: {} 个", count),
            );
            // 标记该 profile 登录已恢复：让 autofill watcher 下一轮轮询即
            // break（不再把它当"需要手填的登录页"反复探测抢页面），避免
            // autofill 与云端 cookie 恢复并发冲突、把 tab 摁在 Google 登录页。
            crate::cookie_health::set_profile_health(
              &profile.id.to_string(),
              crate::cookie_health::HealthStatus::Valid,
              "cloud cookie restore success",
            );
            // 注入已导航到目标页，但 autofill 可能在注入前把页面带到登录页；
            // 写入 Valid 后再补一次导航，确保浏览器停靠的 tab 落在目标页。
            if let Some(url) = launch_url {
              if let Err(ne) = crate::cookie_sync::navigate_to_url(profile, url).await {
                log_bwbrowser_error("inject_cookies", &format!("注入后收尾导航失败: {}", ne));
              }
            }
            // 注入成功 ≠ 页面登录：云端会话可能早已失效（短期 SIDTS cookie
            // 过期 / IP 漂移），注入后页面仍会被重定向回 Google 登录页。此时
            // 若保持上面的 Valid 标记，autofill watcher 会误判 "login
            // confirmed" 提前退出，用户手动登录时没人帮填表（2026-11-19 3873
            // 实测：注入 32 个 cookie 成功、本地评分 366 确定登录=true，页面
            // 仍停在登录页，watcher 却退了）。
            // YouTube 平台在注入+导航完成后亲证页面：确认 LOGGED_IN=true 才
            // 保留 Valid；明确读到登录页则改标 Expired，让 autofill 继续值守。
            // 亲证不可读（CDP 受限/页面未就绪）时不折腾，维持 Valid。
            {
              let key_lc = cloud_platform.trim().to_lowercase();
              if key_lc == "youtube" || key_lc == "yt" {
                // 注入后确认改用 URL 重定向探针：后台 tab 访问 studio，
                // 302 落 /channel/UCxxx = 登录铁证（~4 秒），落 Google 登录页
                // = 未登录铁证。替代原来的「4 次 × 3 秒读 HTML 亲证」（实测
                // 7.7 秒才确认，且启动早期 HTML 亲证有骨架误判风险）。
                match crate::cookie_health::probe_youtube_login_via_page_urls(profile).await {
                  crate::cookie_health::YoutubeRedirectProbe::LoggedIn(cid) => {
                    log_bwbrowser(
                      "inject_cookies",
                      &format!("注入后 URL 重定向探针命中频道 {cid}，登录恢复确认"),
                    );
                  }
                  crate::cookie_health::YoutubeRedirectProbe::NotLoggedIn => {
                    log_bwbrowser(
                      "inject_cookies",
                      "⚠ 注入后探针落到登录页（云端会话可能已失效），改标 Expired 让自动填表继续值守",
                    );
                    crate::cookie_health::set_profile_health(
                      &profile.id.to_string(),
                      crate::cookie_health::HealthStatus::Expired,
                      "cloud cookie restored but probe redirected to signin",
                    );
                  }
                  crate::cookie_health::YoutubeRedirectProbe::Unknown => {
                    log_bwbrowser(
                      "inject_cookies",
                      "注入后探针不可判定（导航慢/CDP受限），维持 Valid 标记",
                    );
                  }
                }
              }
            }
          }
          Err(e) => {
            log_bwbrowser_error("inject_cookies", &format!("✗ 云端 Cookie 注入失败: {}", e));
            // 兜底导航：注入失败也要把浏览器带到目标页，避免停在空白/未加载页
            if let Some(url) = launch_url {
              if let Err(ne) = crate::cookie_sync::navigate_to_url(profile, url).await {
                log_bwbrowser_error("inject_cookies", &format!("兜底导航失败: {}", ne));
              }
            }
          }
        }
      }
    }
  } else if let Some(url) = launch_url {
    log_bwbrowser("inject_cookies", &format!("保留本地，导航到 {}", url));
    if let Err(e) = crate::cookie_sync::navigate_to_url(profile, url).await {
      log_bwbrowser_error("inject_cookies", &format!("导航失败: {}", e));
    }
  }

  // 8. 确认登录后才回传 Cookie（最多等待 300 秒）
  // 页面 DOM 检测（login_check 选择器）在未登录的落地页也会误报"已登录"
  // （例如抖音创作者页未登录时同样渲染作品管理/发布/头像），所以这里不再用它
  // 判登录，而是以健康检查探测为准（评分仅作诊断，不参与判定）。未确认登录就
  // 每 3 秒探测一次，最多 300 秒；浏览器关闭或超时则停止，保留云端完好的会话。

  // 无探测规则的平台（如 PayPal）永远无法自动确认登录，下面的等待循环只会
  // 空转 300 秒且注定不回传；直接跳过，避免启动后持续的探测动作引发风控风险。
  // 本地表查不到时先看云端 platform_config 是否下发了该平台的 cookie_probe
  // 规则（新平台不发版即可回传），注册成功后再查一次。
  if crate::cookie_health::rule_for_platform(&cloud_platform).is_none() {
    if let Some(probe) = fetch_platform_cookie_probe(&cloud_platform).await {
      log_bwbrowser(
        "inject_cookies",
        &format!("注册平台 {cloud_platform} 的云端登录探测规则"),
      );
      crate::cookie_health::register_cloud_rule(&cloud_platform, probe);
    }
  }
  if crate::cookie_health::rule_for_platform(&cloud_platform).is_none() {
    log_bwbrowser(
      "inject_cookies",
      "该平台无登录探测规则，跳过登录等待与 Cookie 回传",
    );
    return Ok(());
  }

  // 15 minutes: on a fresh profile this window is "how long the user may
  // take to sign in manually" (password + 2FA can easily exceed 5 minutes),
  // and the deadline is the only thing that ends the wait before login is
  // confirmed. A dead legacy session exits much sooner via MAX_DEAD_PROBES.
  const LOGIN_WAIT_SECONDS: u64 = 900;
  let deadline = std::time::Instant::now() + std::time::Duration::from_secs(LOGIN_WAIT_SECONDS);
  // 探测连续确认失效达到该次数后停止等待（会话不会自己复活，继续空转只会
  // 白白占用任务；留给用户手动登录，下次启动再回传）。仅当本地已有登录态
  // （definite_logged_in）时判死才计数 —— 全新 profile 的"未登录"是用户
  // 正在登录的正常状态，不触发放弃。
  const MAX_DEAD_PROBES: u32 = 3;
  let mut dead_probe_count: u32 = 0;
  // CookieMismatch 豁免计数（2026-12-10）：手动登录刚完成时 Google 新会话仍在
  // 服务间建立，探针会短暂撞上 /CookieMismatch 重定向（BallerArchive_313：
  // 评分 378 确定登录=true、页面亲证 LOGGED_IN=true，却因 3 次探针 mismatch
  // 在 12 秒内被放弃回传）。本地评分铁证在手时豁免不计死亡；豁免有上限
  // （×3s ≈ 3 分钟），真正的死会话（注入死 cookie 后持续 mismatch）不会
  // 永久空转，超限后按死亡处理。
  const MAX_MISMATCH_FREE: u32 = 60;
  let mut mismatch_free_count: u32 = 0;

  // 注入/恢复流程本身已经完成了一次 URL 铁证探测，无需再先空等 3 秒才做
  // 首次健康检查；首次立即探测，之后维持 3 秒节奏（continue 分支同样受控）。
  let mut first_login_probe = true;
  loop {
    if !first_login_probe {
      tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    first_login_probe = false;

    // 浏览器已关闭：停止，不回传 cookie
    let pm = crate::profile::manager::ProfileManager::instance();
    let is_running = pm
      .check_browser_status(app_handle.clone(), profile)
      .await
      .unwrap_or(false);
    if !is_running {
      log_bwbrowser("inject_cookies", "浏览器已关闭，按规则不回传 cookie");
      break;
    }

    // 超时：未确认登录，停止
    if std::time::Instant::now() >= deadline {
      log_bwbrowser(
        "inject_cookies",
        &format!(
          "等待登录超时 ({} 秒)，未确认登录，跳过回传",
          LOGIN_WAIT_SECONDS
        ),
      );
      break;
    }

    // 导出本地 cookie，评分仅作诊断。部分平台的登录 cookie 名单在
    // has_login_cookies 中缺失（如拼多多），评分会恒判"确定登录=false"，
    // 已登录也永远等不到回传 —— 所以登录判定以健康检查探测为准。
    let cookie_json = match crate::cookie_sync::export_cookies_via_cdp(profile, &[]).await {
      Ok(s) => s,
      Err(e) => {
        log_bwbrowser_error("inject_cookies", &format!("CDP 导出失败: {}", e));
        String::new()
      }
    };
    if cookie_json.is_empty() || cookie_json == "[]" {
      log_bwbrowser("inject_cookies", "本地 cookie 为空或未就绪，继续等待...");
      continue;
    }
    let local_val = serde_json::from_str::<serde_json::Value>(&cookie_json)
      .unwrap_or(serde_json::Value::Array(vec![]));
    let local_cookies =
      crate::cookie_sync::prepare_cookies_for_injection(&local_val, &cloud_platform);
    let score = crate::cookie_sync::score_cookies(&local_cookies, &cloud_platform);
    log_bwbrowser(
      "inject_cookies",
      &format!(
        "本地 cookie 评分: {} 分 (确定登录={})",
        score.total, score.definite_logged_in
      ),
    );

    // 登录判定：完全以健康检查探测为准（评分仅作诊断）。有探测规则 → 以探测
    // 结果为准（Valid 才通过）；无规则或探测超时 → 无法判定，继续等待，等待
    // 超时后自然停止，绝不把未确认登录的 cookie 回传云端。
    match if let Some(arr) = local_val.as_array() {
      Some(
        tokio::time::timeout(
          std::time::Duration::from_secs(10),
          crate::cookie_health::gate_youtube_probe_with_cdp(
            profile,
            &cloud_platform,
            crate::cookie_health::probe_cdp_cookies(&cloud_platform, arr, account_proxy.as_ref())
              .await,
          ),
        )
        .await,
      )
    } else {
      None
    } {
      Some(Ok(Some((crate::cookie_health::HealthStatus::Valid, msg)))) => {
        log_bwbrowser(
          "inject_cookies",
          &format!("健康检查确认登录: Valid — {}", msg),
        );
      }
      Some(Ok(Some((verdict, msg)))) => {
        // A dying probe only counts toward giving up when the profile
        // actually carries a logged-in cookie set: a session existed and
        // died, it will not revive, and further probing is waste. On a
        // fresh profile nothing is logged in yet — the user may be typing
        // their password right now, and "not logged in" probes are the
        // expected state; bailing out after ~10 seconds here was exactly
        // the "first manual login never uploads" bug.
        if score.definite_logged_in {
          // CookieMismatch 豁免：评分铁证在手时，mismatch 是登录后过渡态的
          // 常见探针结论（见上方 MAX_MISMATCH_FREE 注释），不计死亡次数；
          // 豁免超限（≈3 分钟仍持续 mismatch）则视为真死会话，按死亡处理。
          // 铁证回传本体在 cookie_health::gate_youtube_probe_with_cdp 的
          // CookieMismatch URL 复核（2026-12-10 用户定案：铁证=网址+频道ID），
          // URL 命中频道时探针直接翻 Valid 落穿到下方回传段，无需等豁免。
          if msg.contains("Cookie mismatch") && mismatch_free_count < MAX_MISMATCH_FREE {
            mismatch_free_count += 1;
            log_bwbrowser(
              "inject_cookies",
              &format!(
                "健康检查报 Cookie mismatch 但本地评分 {} 分确定登录=true（过渡态，URL 复核未命中频道），豁免不计死亡（{}/{}），继续等待",
                score.total, mismatch_free_count, MAX_MISMATCH_FREE
              ),
            );
            continue;
          }
          if msg.contains("Cookie mismatch") {
            log_bwbrowser(
              "inject_cookies",
              &format!(
                "Cookie mismatch 持续超 {MAX_MISMATCH_FREE} 轮（≈{} 分钟）且评分铁证未让探针通过，按死会话处理",
                MAX_MISMATCH_FREE * 3 / 60
              ),
            );
          }
          dead_probe_count += 1;
          log_bwbrowser(
            "inject_cookies",
            &format!(
              "⚠ 健康检查判定未登录（{:?}，{}），第 {} 次，{}",
              verdict,
              msg,
              dead_probe_count,
              if dead_probe_count >= MAX_DEAD_PROBES {
                "停止等待，不回传未通过健康检查的会话"
              } else {
                "继续等待"
              }
            ),
          );
          if dead_probe_count >= MAX_DEAD_PROBES {
            break;
          }
          continue;
        } else {
          log_bwbrowser(
            "inject_cookies",
            &format!(
              "本地尚无登录态（{:?}，{}），用户可能正在手动登录，继续等待...",
              verdict, msg
            ),
          );
          continue;
        }
      }
      Some(Ok(None)) => {
        log_bwbrowser(
          "inject_cookies",
          "该平台无探测规则，无法判定登录，继续等待...",
        );
        continue;
      }
      Some(Err(_)) => {
        log_bwbrowser(
          "inject_cookies",
          "健康检查探测超时，无法判定登录，继续等待...",
        );
        continue;
      }
      None => {
        log_bwbrowser("inject_cookies", "本地 cookie 数据异常，继续等待...");
        continue;
      }
    }

    // 已确认登录：回传云端并停止。能走到这里说明健康检查已判 Valid，
    // 登录已被确认（CDP 页面复核），不再依赖评分；本地登录态即权威，
    // 直接覆盖云端（page_verified=true 跳过云端分数比较）。
    log_bwbrowser("inject_cookies", "已确认登录，回传 Cookie 到云端");
    match sync_cookies_to_cloud(
      app_handle,
      account_id,
      &cookie_json,
      &cloud_platform,
      true,
      true,
    )
    .await
    {
      Ok((uploaded, local_total, cloud_total)) => {
        if uploaded {
          log_bwbrowser("inject_cookies", "✓ Cookie 已回传云端");
        } else {
          log_bwbrowser(
            "inject_cookies",
            &format!(
              "Cookie 未回传 (本地={}分, 云端={}分)",
              local_total,
              cloud_total.unwrap_or(0)
            ),
          );
        }
      }
      Err(e) => {
        log_bwbrowser_error("inject_cookies", &format!("Cookie 回传失败: {}", e));
      }
    }
    break;
  }

  Ok(())
}

/// 等待进程退出（轮询方式）
async fn wait_for_process_exit(pid: u32) {
  loop {
    // 检查进程是否还在运行
    #[cfg(target_os = "windows")]
    {
      use std::process::Command;
      let output = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {}", pid), "/NH"])
        .output();
      if let Ok(out) = output {
        let s = String::from_utf8_lossy(&out.stdout);
        if !s.contains(&pid.to_string()) {
          break;
        }
      }
    }
    #[cfg(not(target_os = "windows"))]
    {
      // Unix 系统：检查 /proc/{pid} 是否存在
      if !std::path::Path::new(&format!("/proc/{}", pid)).exists() {
        break;
      }
    }
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;
  }
}

/// 对比本地 Cookie 与云端 Cookie 评分，本地更高则上传到云端
/// 返回 (是否上传, 本地评分, 云端评分)
/// `health_confirmed`：调用方已通过健康检查（HTTP 探测）确认登录时为 true，
/// 此时跳过评分闸门 —— 健康检查验证的是真实会话，比评分（只看 cookie 存在性，
/// 且部分平台登录名单缺失会误判未登录）更准。
/// `page_verified`：本次会话是刚经过页面级（CDP DOM）复核确认登录的「新鲜确认」，
/// 此时本地登录态即权威，直接覆盖云端（不再做云端分数比较）；
/// 退出自动回传等「未经页面复核的快照回传」传 false，仍受云端防覆盖保护。
pub(crate) async fn sync_cookies_to_cloud(
  _app_handle: &tauri::AppHandle,
  account_id: i64,
  cookie_json: &str,
  platform: &str,
  health_confirmed: bool,
  page_verified: bool,
) -> Result<(bool, i32, Option<i32>), String> {
  if cookie_json.trim().is_empty() || cookie_json == "[]" {
    log_bwbrowser("cookie_sync", "  无本地 Cookie 数据，跳过上传");
    return Ok((false, 0, None));
  }

  let (username, password) = BWBROWSER_AUTH
    .get_credentials()
    .ok_or_else(|| "未登录".to_string())?;

  // 先获取云端 Cookie 用于评分对比
  let check_form = format!(
    "action=get_account_cookies&username={}&password={}&account_id={}",
    urlencode(&username),
    urlencode(&password),
    account_id
  );

  let check_resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(check_form)
    .send()
    .await
    .map_err(|e| format!("获取云端 Cookie 失败: {}", e))?;

  let check_body = check_resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;
  let check_result: serde_json::Value =
    serde_json::from_str(&check_body).unwrap_or(serde_json::json!({}));

  let cloud_platform = check_result
    .get("platform")
    .and_then(|v| v.as_str())
    .unwrap_or(platform);

  // 计算本地 Cookie 评分
  let local_val = serde_json::from_str::<serde_json::Value>(cookie_json)
    .unwrap_or(serde_json::Value::Array(vec![]));
  let local_cookies = crate::cookie_sync::prepare_cookies_for_injection(&local_val, cloud_platform);
  let local_score = crate::cookie_sync::score_cookies(&local_cookies, cloud_platform);

  // 计算云端 Cookie 评分
  let cloud_score = if check_result["success"].as_bool().unwrap_or(false) {
    if let Some(cloud_cookie_text) = check_result["cookie"].as_str() {
      if !cloud_cookie_text.is_empty() {
        let cloud_val = serde_json::from_str::<serde_json::Value>(cloud_cookie_text)
          .unwrap_or(serde_json::Value::String(cloud_cookie_text.to_string()));
        let cloud_cookies =
          crate::cookie_sync::prepare_cookies_for_injection(&cloud_val, cloud_platform);
        let score = crate::cookie_sync::score_cookies(&cloud_cookies, cloud_platform);
        Some(score)
      } else {
        None
      }
    } else {
      None
    }
  } else {
    None
  };

  log_bwbrowser(
    "cookie_sync",
    &format!(
      "  本地评分: {} 分 (可用={}, 确定登录={}), 云端评分: {} 分 (平台: {})",
      local_score.total,
      local_score.usable,
      local_score.definite_logged_in,
      cloud_score
        .as_ref()
        .map(|s| s.total.to_string())
        .unwrap_or_else(|| "无".to_string()),
      cloud_platform
    ),
  );

  // 权威闸门：只有健康检查确认登录的本地会话才回传云端，否则保留云端完好会话。
  // 评分只看 cookie 存在性（部分平台的登录 cookie 名单缺失会误判未登录），
  // 页面 DOM 检测（login_check 选择器）在未登录的落地页也会误报"已登录"
  // （例如抖音创作者页未登录时同样渲染作品管理/发布/头像），所以登录判定
  // 完全以健康检查为准，评分仅作诊断、不参与判定。
  if !health_confirmed {
    log_bwbrowser(
      "cookie_sync",
      "  未经健康检查确认登录，跳过回传，保留云端完好会话",
    );
    return Ok((
      false,
      local_score.total,
      cloud_score.as_ref().map(|s| s.total),
    ));
  }
  log_bwbrowser(
    "cookie_sync",
    "  ✓ 健康检查已确认登录，按健康检查结果回传云端",
  );

  // 闸1：本地至少是可用会话（validCount>=2 且有域名匹配），防止把未登录的
  // 空会话/落地页访客 cookie 覆盖到云端（浏览器退出自动回传场景的关键防线）。
  // 已知平台登录后的会话远超此阈值；注入确认回传场景刚确认过登录必然达标。
  if !local_score.usable {
    log_bwbrowser(
      "cookie_sync",
      &format!(
        "  本地 Cookie 未达可用标准（valid={} domainMatched={}），跳过回传",
        local_score.valid_count, local_score.domain_matched,
      ),
    );
    return Ok((
      false,
      local_score.total,
      cloud_score.as_ref().map(|s| s.total),
    ));
  }

  // 闸2：云端已有「确定登录」且评分更高的会话时不覆盖，防止关闭回传把
  // 云端完好的登录态冲掉。
  // 2026-11-23：仅对「未经页面复核的快照回传」（退出自动回传等）生效——
  // 注入场景本地刚通过 CDP 页面复核确认登录（page_verified=true），本地登录态
  // 是刚验证过的新鲜事实，优先级高于云端静态评分，直接覆盖（用户确认的行为）。
  if !page_verified {
    if let Some(cs) = &cloud_score {
      if cs.definite_logged_in && cs.total > local_score.total {
        log_bwbrowser(
          "cookie_sync",
          &format!(
            "  云端已有更优的已登录会话（云端 {} > 本地 {}），跳过覆盖",
            cs.total, local_score.total,
          ),
        );
        return Ok((false, local_score.total, Some(cs.total)));
      }
    }
  }

  // 上传到服务器
  let form_data = format!(
    "action=update_account_cookies&username={}&password={}&account_id={}&cookie={}",
    urlencode(&username),
    urlencode(&password),
    account_id,
    urlencode(cookie_json)
  );

  let resp = BWBROWSER_AUTH
    .client
    .post(BWBROWSER_API_URL)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form_data)
    .send()
    .await
    .map_err(|e| format!("上传 Cookie 失败: {}", e))?;

  let body = resp
    .text()
    .await
    .map_err(|e| format!("读取响应失败: {}", e))?;

  let result: serde_json::Value = parse_body("api", &body)?;

  if !result["success"].as_bool().unwrap_or(false) {
    let msg = result["message"].as_str().unwrap_or("未知错误").to_string();
    return Err(msg);
  }

  log_bwbrowser("cookie_sync", "  ✓ Cookie 已上传到云端");
  Ok((
    true,
    local_score.total,
    cloud_score.as_ref().map(|s| s.total),
  ))
}

// ==================== 用户管理（users.php API）====================

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct UserManagementUser {
  pub id: i64,
  #[serde(default)]
  pub username: String,
  #[serde(default)]
  pub real_name: String,
  #[serde(default)]
  pub role: String,
  #[serde(default)]
  pub role_label: String,
  #[serde(default)]
  pub status: String,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub is_super_admin: Option<bool>,
  #[serde(default)]
  pub phone: Option<String>,
  #[serde(default)]
  pub email: Option<String>,
  #[serde(default)]
  pub created_at: Option<String>,
  #[serde(default)]
  pub last_login_at: Option<String>,
  #[serde(default)]
  pub permission_profile_id: Option<i64>,
  #[serde(default)]
  pub permissions: Option<std::collections::BTreeMap<String, bool>>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct UserManagementListResponse {
  pub success: bool,
  #[serde(default)]
  pub users: Option<Vec<UserManagementUser>>,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub is_super_admin: Option<bool>,
  #[serde(default)]
  pub permission_labels: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct UserManagementRoleOption {
  pub value: String,
  pub label: String,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct UserManagementRolesResponse {
  pub success: bool,
  #[serde(default)]
  pub roles: Option<Vec<UserManagementRoleOption>>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PermissionProfile {
  #[serde(default)]
  pub id: i64,
  #[serde(default)]
  pub company_id: i64,
  #[serde(default)]
  pub name: String,
  #[serde(default)]
  pub description: Option<String>,
  #[serde(default, deserialize_with = "deserialize_bool_map")]
  pub permissions: std::collections::BTreeMap<String, bool>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct PermissionProfilesResponse {
  pub success: bool,
  #[serde(default)]
  pub profiles: Option<Vec<PermissionProfile>>,
  #[serde(default)]
  pub fields: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize, Serialize, Clone)]
pub struct CurrentManagementUser {
  #[serde(default)]
  pub success: bool,
  #[serde(default)]
  pub id: i64,
  #[serde(default)]
  pub username: String,
  #[serde(default)]
  pub real_name: String,
  #[serde(default)]
  pub role: String,
  #[serde(default)]
  pub role_label: String,
  #[serde(default, deserialize_with = "deserialize_int_or_bool")]
  pub is_super_admin: Option<bool>,
  #[serde(default)]
  pub permissions: Option<std::collections::BTreeMap<String, bool>>,
  /// 登录公告（2026-11-27）：权限组「登录提示」开关+文字。enabled=1 且 text 非空才弹。
  #[serde(default)]
  pub login_prompt_enabled: bool,
  #[serde(default)]
  pub login_prompt_text: String,
  /// 内容 md5，客户端「内容变了才弹」的版本依据
  #[serde(default)]
  pub login_prompt_version: String,
  /// 远程本地 API 开关（2026-12-07）：users.remote_api_enabled，服务端下发的期望状态，
  /// lib.rs 轮询任务每 60 秒对账一次（true=自动拉起本地自动化 API）
  #[serde(default)]
  pub remote_api_enabled: bool,
  /// 公司统一本地 API token（2026-12-07）：仅 remote_api_enabled=1 时随 me 下发，
  /// 客户端据此对齐本机 api_token.dat——全公司一个 token，WorkBuddy 任务配置通用
  #[serde(default)]
  pub api_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MeApiResponse {
  success: bool,
  #[serde(default)]
  user: serde_json::Value,
}

impl BwbrowserAuthManager {
  /// 调用 users.php 的 JSON API
  async fn call_users_api(
    &self,
    action: &str,
    extra_params: &[(&str, &str)],
  ) -> Result<String, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let mut form_parts: Vec<String> = vec![
      format!("action={}", urlencode(action)),
      format!("username={}", urlencode(&username)),
      format!("password={}", urlencode(&password)),
    ];
    for (k, v) in extra_params {
      form_parts.push(format!("{}={}", k, urlencode(v)));
    }
    let form_data = form_parts.join("&");

    log_bwbrowser("users", &format!("→ action={}", action));

    let resp = self
      .client
      .post(BWBROWSER_USERS_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("users", &format!("网络请求失败: {}", e));
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| {
      log_bwbrowser_error("users", &format!("读取响应失败: {}", e));
      format!("读取响应失败: {}", e)
    })?;

    log_bwbrowser(
      "users",
      &format!(
        "← HTTP {}, {} bytes: {}",
        status,
        body.len(),
        body.chars().take(200).collect::<String>()
      ),
    );

    Ok(body)
  }

  /// 获取当前登录的管理用户信息（含权限）
  pub async fn get_current_management_user(&self) -> Result<CurrentManagementUser, String> {
    let body = self.call_users_api("me", &[]).await?;
    let api_resp: MeApiResponse = parse_body("users_me", &body)?;
    let user_val = if api_resp.user.is_object() {
      api_resp.user
    } else {
      return Ok(CurrentManagementUser {
        success: false,
        id: 0,
        username: String::new(),
        real_name: String::new(),
        role: String::new(),
        role_label: String::new(),
        is_super_admin: None,
        permissions: None,
        login_prompt_enabled: false,
        login_prompt_text: String::new(),
        login_prompt_version: String::new(),
        remote_api_enabled: false,
        api_token: None,
      });
    };
    let mut result: CurrentManagementUser =
      serde_json::from_value(user_val).map_err(|e| format!("解析用户信息失败: {}", e))?;
    result.success = true;
    Ok(result)
  }

  /// 获取用户列表
  pub async fn list_management_users(
    &self,
    company_id: Option<i64>,
  ) -> Result<UserManagementListResponse, String> {
    let company_param = company_id.map(|c| c.to_string());
    let mut params: Vec<(&str, &str)> = vec![];
    if let Some(cp) = company_param.as_ref() {
      params.push(("company_id", cp.as_str()));
    }
    let body = self.call_users_api("list", &params).await?;
    let result: UserManagementListResponse = parse_body("users_list", &body)?;
    Ok(result)
  }

  /// 获取角色列表
  pub async fn list_management_roles(
    &self,
    company_id: Option<i64>,
  ) -> Result<Vec<UserManagementRoleOption>, String> {
    let company_id = company_id.map(|id| id.to_string());
    let params: Vec<(&str, &str)> = company_id
      .as_deref()
      .map(|id| vec![("company_id", id)])
      .unwrap_or_default();
    let body = self.call_users_api("roles", &params).await?;
    let result: UserManagementRolesResponse = parse_body("users_roles", &body)?;
    Ok(result.roles.unwrap_or_default())
  }

  /// 获取当前用户的爆文库浏览器 cookies
  pub async fn get_bwbrowser_cookies(&self) -> Result<Option<String>, String> {
    let body = self.call_users_api("get_bwbrowser_cookies", &[]).await?;
    let result: serde_json::Value = parse_body("get_bwbrowser_cookies", &body)?;
    let cookies = result["cookies"].as_str().map(|s| s.to_string());
    Ok(cookies)
  }

  /// 更新当前用户的爆文库浏览器 cookies
  pub async fn update_bwbrowser_cookies(&self, cookies: &str) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=update_bwbrowser_cookies&username={}&password={}&cookies={}",
      urlencode(&username),
      urlencode(&password),
      urlencode(cookies),
    );

    let resp = self
      .client
      .post(BWBROWSER_USERS_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("update_bwbrowser_cookies", &format!("网络请求失败: {}", e));
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    log_bwbrowser(
      "update_bwbrowser_cookies",
      &format!("← HTTP {}, {} bytes", status, body.len()),
    );

    let result: serde_json::Value =
      serde_json::from_str(&body).map_err(|e| format!("解析响应失败: {}", e))?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("保存失败");
      return Err(msg.to_string());
    }
    Ok(())
  }

  /// 获取书签（2026-11-26 起按账号分槽）。
  /// 返回 (内容, 是否来自账号槽位)；false = 服务端回落到用户级旧槽（迁移期），
  /// 调用方不得把旧槽内容合并进本地/据其做差分，避免不同账号串号。
  pub async fn get_bwbrowser_bookmarks(
    &self,
    account_id: i64,
  ) -> Result<Option<(String, bool)>, String> {
    let body = self
      .call_users_api(
        "get_bwbrowser_bookmarks",
        &[("account_id", &account_id.to_string())],
      )
      .await?;
    let result: serde_json::Value = parse_body("get_bwbrowser_bookmarks", &body)?;
    let from_account = result["storage"].as_str() == Some("account");
    let bookmarks = result["bookmarks"].as_str().map(|s| s.to_string());
    Ok(bookmarks.map(|b| (b, from_account)))
  }

  /// 运营账号导航书签（2026-12-06）：拉取本公司 YouTube/TikTok 账号主页列表。
  /// 服务端 bwbrowser_sync.php action=account_nav_bookmarks，返回
  /// [{folder:"归属人-账号名", title:"YouTube"/"TikTok", url:主页链接}]。
  pub async fn get_account_nav_bookmarks(
    &self,
  ) -> Result<Vec<crate::group_bookmarks::GroupBookmark>, String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=account_nav_bookmarks&username={}&password={}",
      urlencode(&username),
      urlencode(&password),
    );

    let resp = self
      .client
      .post(BWBROWSER_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .timeout(std::time::Duration::from_secs(10))
      .send()
      .await
      .map_err(|e| format!("网络请求失败: {}", e))?;
    let body = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败: {}", e))?;

    let result: serde_json::Value = parse_body("account_nav_bookmarks", &body)?;
    if result["success"].as_bool() != Some(true) {
      return Err(
        result["message"]
          .as_str()
          .unwrap_or("服务端返回失败")
          .to_string(),
      );
    }
    let mut out = Vec::new();
    if let Some(arr) = result["bookmarks"].as_array() {
      for item in arr {
        let title = item["title"]
          .as_str()
          .unwrap_or_default()
          .trim()
          .to_string();
        let url = item["url"].as_str().unwrap_or_default().trim().to_string();
        if title.is_empty() || url.is_empty() {
          continue;
        }
        let folder = item["folder"]
          .as_str()
          .map(|s| s.trim().to_string())
          .filter(|s| !s.is_empty());
        out.push(crate::group_bookmarks::GroupBookmark { title, url, folder });
      }
    }
    Ok(out)
  }

  /// 更新书签（2026-11-26 起按账号分槽）。
  /// confirm_shrink=true 表示客户端已做增量合并、允许合法骤减（有意删除）；
  /// 服务端骤减保护（旧值>20KB 且新值<5KB）未豁免时会拒绝写入。
  pub async fn update_bwbrowser_bookmarks(
    &self,
    account_id: i64,
    bookmarks: &str,
    confirm_shrink: bool,
  ) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=update_bwbrowser_bookmarks&username={}&password={}&account_id={}&confirm_shrink={}&bookmarks={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      if confirm_shrink { 1 } else { 0 },
      urlencode(bookmarks),
    );

    let resp = self
      .client
      .post(BWBROWSER_USERS_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error(
          "update_bwbrowser_bookmarks",
          &format!("网络请求失败: {}", e),
        );
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    log_bwbrowser(
      "update_bwbrowser_bookmarks",
      &format!("← HTTP {}, {} bytes", status, body.len()),
    );

    let result: serde_json::Value =
      serde_json::from_str(&body).map_err(|e| format!("解析响应失败: {}", e))?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("保存失败");
      return Err(msg.to_string());
    }
    Ok(())
  }

  /// 获取当前用户某个浏览器账号的密码管理器云端同步数据（明文 JSON）
  pub async fn get_bwbrowser_passwords(&self, account_id: i64) -> Result<Option<String>, String> {
    let body = self
      .call_users_api(
        "get_bwbrowser_passwords",
        &[("account_id", &account_id.to_string())],
      )
      .await?;
    let result: serde_json::Value = parse_body("get_bwbrowser_passwords", &body)?;
    let passwords = result["passwords"].as_str().map(|s| s.to_string());
    Ok(passwords)
  }

  /// 保存当前用户某个浏览器账号的密码管理器云端同步数据
  pub async fn update_bwbrowser_passwords(
    &self,
    account_id: i64,
    passwords: &str,
  ) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=update_bwbrowser_passwords&username={}&password={}&account_id={}&passwords={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      urlencode(passwords),
    );

    let resp = self
      .client
      .post(BWBROWSER_USERS_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error(
          "update_bwbrowser_passwords",
          &format!("网络请求失败: {}", e),
        );
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    log_bwbrowser(
      "update_bwbrowser_passwords",
      &format!("← HTTP {}, {} bytes", status, body.len()),
    );

    let result: serde_json::Value =
      serde_json::from_str(&body).map_err(|e| format!("解析响应失败: {}", e))?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("保存失败");
      return Err(msg.to_string());
    }
    Ok(())
  }

  /// 获取当前用户某个浏览器账号的全量 Cookie 云端备份（UnifiedCookie JSON）
  pub async fn get_bwbrowser_full_cookies(
    &self,
    account_id: i64,
  ) -> Result<Option<String>, String> {
    let body = self
      .call_users_api(
        "get_bwbrowser_full_cookies",
        &[("account_id", &account_id.to_string())],
      )
      .await?;
    let result: serde_json::Value = parse_body("get_bwbrowser_full_cookies", &body)?;
    let cookies = result["cookies"].as_str().map(|s| s.to_string());
    Ok(cookies)
  }

  /// 保存当前用户某个浏览器账号的全量 Cookie 云端备份
  pub async fn update_bwbrowser_full_cookies(
    &self,
    account_id: i64,
    cookies: &str,
  ) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=update_bwbrowser_full_cookies&username={}&password={}&account_id={}&cookies={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      urlencode(cookies),
    );

    let resp = self
      .client
      .post(BWBROWSER_USERS_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error(
          "update_bwbrowser_full_cookies",
          &format!("网络请求失败: {}", e),
        );
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    log_bwbrowser(
      "update_bwbrowser_full_cookies",
      &format!("← HTTP {}, {} bytes", status, body.len()),
    );

    let result: serde_json::Value =
      serde_json::from_str(&body).map_err(|e| format!("解析响应失败: {}", e))?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("保存失败");
      return Err(msg.to_string());
    }
    Ok(())
  }

  /// 获取当前用户某个浏览器账号的浏览历史云端同步数据（明文 JSON）
  pub async fn get_bwbrowser_history(&self, account_id: i64) -> Result<Option<String>, String> {
    let body = self
      .call_users_api(
        "get_bwbrowser_history",
        &[("account_id", &account_id.to_string())],
      )
      .await?;
    let result: serde_json::Value = parse_body("get_bwbrowser_history", &body)?;
    let history = result["history"].as_str().map(|s| s.to_string());
    Ok(history)
  }

  /// 保存当前用户某个浏览器账号的浏览历史云端同步数据
  pub async fn update_bwbrowser_history(
    &self,
    account_id: i64,
    history: &str,
  ) -> Result<(), String> {
    let (username, password) = self
      .get_credentials()
      .ok_or_else(|| "未登录，请先登录云端账号".to_string())?;

    let form_data = format!(
      "action=update_bwbrowser_history&username={}&password={}&account_id={}&history={}",
      urlencode(&username),
      urlencode(&password),
      account_id,
      urlencode(history),
    );

    let resp = self
      .client
      .post(BWBROWSER_USERS_API_URL)
      .header("Content-Type", "application/x-www-form-urlencoded")
      .body(form_data)
      .send()
      .await
      .map_err(|e| {
        log_bwbrowser_error("update_bwbrowser_history", &format!("网络请求失败: {}", e));
        format!("网络请求失败: {}", e)
      })?;

    let status = resp.status();
    let body = resp.text().await.map_err(|e| e.to_string())?;
    log_bwbrowser(
      "update_bwbrowser_history",
      &format!("← HTTP {}, {} bytes", status, body.len()),
    );

    let result: serde_json::Value =
      serde_json::from_str(&body).map_err(|e| format!("解析响应失败: {}", e))?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("保存失败");
      return Err(msg.to_string());
    }
    Ok(())
  }

  /// 从本地 profile 读取 Bookmarks 文件内容
  pub fn read_local_bookmarks(profile_id: &str) -> Result<Option<String>, String> {
    let pm = crate::profile::manager::ProfileManager::instance();
    let profiles_dir = pm.get_profiles_dir();
    let profile_uuid = uuid::Uuid::parse_str(profile_id).map_err(|e| e.to_string())?;
    let profile_path = profiles_dir.join(profile_uuid.to_string()).join("profile");
    let bookmarks_path = profile_path.join("Default").join("Bookmarks");

    if !bookmarks_path.exists() {
      return Ok(None);
    }

    let content = std::fs::read_to_string(&bookmarks_path).map_err(|e| {
      log_bwbrowser_error("bookmarks", &format!("读取 Bookmarks 文件失败: {}", e));
      format!("读取书签失败: {}", e)
    })?;

    if content.is_empty() {
      Ok(None)
    } else {
      Ok(Some(content))
    }
  }

  /// 将书签写入本地 profile 的 Bookmarks 文件
  pub fn write_local_bookmarks(profile_id: &str, bookmarks: &str) -> Result<(), String> {
    let pm = crate::profile::manager::ProfileManager::instance();
    let profiles_dir = pm.get_profiles_dir();
    let profile_uuid = uuid::Uuid::parse_str(profile_id).map_err(|e| e.to_string())?;
    let profile_path = profiles_dir.join(profile_uuid.to_string()).join("profile");

    if !profile_path.exists() {
      return Err("profile 目录不存在".to_string());
    }

    let bookmarks_path = profile_path.join("Default").join("Bookmarks");
    std::fs::write(&bookmarks_path, bookmarks).map_err(|e| {
      log_bwbrowser_error("bookmarks", &format!("写入 Bookmarks 文件失败: {}", e));
      format!("写入书签失败: {}", e)
    })?;

    log_bwbrowser(
      "bookmarks",
      &format!("已写入 Bookmarks 文件: {} 字节", bookmarks.len()),
    );
    Ok(())
  }

  /// 读取书签三路合并的基准快照（上次同步完成时双方共同状态）
  pub fn read_base_bookmarks(profile_id: &str) -> Result<Option<String>, String> {
    let pm = crate::profile::manager::ProfileManager::instance();
    let profiles_dir = pm.get_profiles_dir();
    let profile_uuid = uuid::Uuid::parse_str(profile_id).map_err(|e| e.to_string())?;
    let path = profiles_dir
      .join(profile_uuid.to_string())
      .join("profile")
      .join("Default")
      .join("Bookmarks.bwb_base");
    if !path.exists() {
      return Ok(None);
    }
    let content = std::fs::read_to_string(&path).map_err(|e| {
      log_bwbrowser_error("bookmarks", &format!("读取书签基准失败: {}", e));
      format!("读取书签基准失败: {}", e)
    })?;
    if content.is_empty() {
      Ok(None)
    } else {
      Ok(Some(content))
    }
  }

  /// 写入书签三路合并的基准快照
  pub fn write_base_bookmarks(profile_id: &str, content: &str) -> Result<(), String> {
    let pm = crate::profile::manager::ProfileManager::instance();
    let profiles_dir = pm.get_profiles_dir();
    let profile_uuid = uuid::Uuid::parse_str(profile_id).map_err(|e| e.to_string())?;
    let path = profiles_dir
      .join(profile_uuid.to_string())
      .join("profile")
      .join("Default")
      .join("Bookmarks.bwb_base");
    std::fs::write(&path, content).map_err(|e| {
      log_bwbrowser_error("bookmarks", &format!("写入书签基准失败: {}", e));
      format!("写入书签基准失败: {}", e)
    })?;
    Ok(())
  }

  /// 读取密码三路合并的基准快照（base = 上次同步完成时的共同状态）
  fn read_base_passwords(profile_data: &Path) -> Option<String> {
    let path = profile_data.join("Default").join("Login Data.bwb_base");
    let content = std::fs::read_to_string(&path).ok()?;
    if content.trim().is_empty() {
      None
    } else {
      Some(content)
    }
  }

  /// 写入密码三路合并的基准快照
  fn write_base_passwords(profile_data: &Path, content: &str) -> Result<(), String> {
    let dir = profile_data.join("Default");
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("Login Data.bwb_base"), content)
      .map_err(|e| format!("写入密码基准失败: {e}"))
  }

  /// 读取浏览历史上行骤减基准（base = 上次上行内容，History 库很大不宜整存，
  /// 只存其 JSON 用于条目数比对）
  fn read_base_history(profile_data: &Path) -> Option<String> {
    let path = profile_data.join("Default").join("History.bwb_base");
    let content = std::fs::read_to_string(&path).ok()?;
    if content.trim().is_empty() {
      None
    } else {
      Some(content)
    }
  }

  /// 写入浏览历史上行骤减基准（放 History 库同目录，.bwb_base 后缀不干扰内核）
  fn write_base_history(profile_data: &Path, content: &str) -> Result<(), String> {
    let dir = profile_data.join("Default");
    let _ = std::fs::create_dir_all(&dir);
    std::fs::write(dir.join("History.bwb_base"), content)
      .map_err(|e| format!("写入历史基准失败: {e}"))
  }

  /// 添加用户
  pub async fn add_management_user(
    &self,
    username: &str,
    password: &str,
    real_name: &str,
    group_id: i64,
    sector: &str,
    phone: &str,
    permission_profile: i64,
    mentor_id: i64,
    skip_newbie: bool,
    company_id: Option<i64>,
  ) -> Result<i64, String> {
    let group_id = group_id.to_string();
    let permission_profile = permission_profile.to_string();
    let mentor_id = mentor_id.to_string();
    let skip_newbie = if skip_newbie { "1" } else { "0" };
    let company_id = company_id.map(|id| id.to_string());
    let mut params = vec![
      ("new_username", username),
      ("new_password", password),
      ("real_name", real_name),
      ("role", "member"),
      ("group_id", group_id.as_str()),
      ("sector", sector),
      ("phone", phone),
      ("permission_profile", permission_profile.as_str()),
      ("mentor_id", mentor_id.as_str()),
    ];
    if skip_newbie == "1" {
      params.push(("skip_newbie", skip_newbie));
    }
    if let Some(company_id) = company_id.as_deref() {
      params.push(("company_id", company_id));
    }
    let body = self.call_users_api("add", &params).await?;
    let result: serde_json::Value = parse_body("users_add", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("添加失败").to_string();
      return Err(msg);
    }
    let user_id = result["user_id"].as_i64().unwrap_or(0);
    Ok(user_id)
  }

  /// 更新用户信息
  pub async fn update_management_user(
    &self,
    user_id: i64,
    real_name: &str,
    role: &str,
    status: &str,
    password: Option<&str>,
  ) -> Result<(), String> {
    let mut params: Vec<(&str, String)> = vec![
      ("user_id", user_id.to_string()),
      ("real_name", real_name.to_string()),
      ("role", role.to_string()),
      ("status", status.to_string()),
    ];
    if let Some(pw) = password {
      if !pw.is_empty() {
        params.push(("password", pw.to_string()));
      }
    }
    let param_refs: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let body = self.call_users_api("update", &param_refs).await?;
    let result: serde_json::Value = parse_body("users_update", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("更新失败").to_string();
      return Err(msg);
    }
    Ok(())
  }

  /// 切换用户权限
  pub async fn toggle_management_user_permission(
    &self,
    user_id: i64,
    permission: &str,
    value: bool,
  ) -> Result<(), String> {
    let body = self
      .call_users_api(
        "toggle_permission",
        &[
          ("user_id", &user_id.to_string()),
          ("permission", permission),
          ("value", if value { "1" } else { "0" }),
        ],
      )
      .await?;
    let result: serde_json::Value = parse_body("users_toggle_perm", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("操作失败").to_string();
      return Err(msg);
    }
    Ok(())
  }

  /// 切换用户状态（启用/禁用）
  pub async fn toggle_management_user_status(
    &self,
    user_id: i64,
    status: &str,
  ) -> Result<(), String> {
    let body = self
      .call_users_api(
        "toggle_status",
        &[("user_id", &user_id.to_string()), ("status", status)],
      )
      .await?;
    let result: serde_json::Value = parse_body("users_toggle_status", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("操作失败").to_string();
      return Err(msg);
    }
    Ok(())
  }

  /// 删除用户
  pub async fn delete_management_user(&self, user_id: i64) -> Result<(), String> {
    let body = self
      .call_users_api("delete", &[("user_id", &user_id.to_string())])
      .await?;
    let result: serde_json::Value = parse_body("users_delete", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("删除失败").to_string();
      return Err(msg);
    }
    Ok(())
  }

  /// 获取权限组列表（超管可传 company_id 指定公司，否则限定登录账号所在公司）
  pub async fn list_permission_profiles(
    &self,
    company_id: Option<i64>,
  ) -> Result<PermissionProfilesResponse, String> {
    let company_param = company_id.map(|c| c.to_string());
    let mut params: Vec<(&str, &str)> = vec![];
    if let Some(cp) = company_param.as_ref() {
      params.push(("company_id", cp.as_str()));
    }
    let body = self.call_users_api("permission_profiles", &params).await?;
    let result: PermissionProfilesResponse = parse_body("permission_profiles", &body)?;
    Ok(result)
  }

  /// 保存权限组（id 为 None 时创建，否则更新）
  pub async fn save_permission_profile(
    &self,
    id: Option<i64>,
    name: &str,
    description: &str,
    permissions: &std::collections::BTreeMap<String, bool>,
    company_id: Option<i64>,
  ) -> Result<(), String> {
    let mut params: Vec<(String, String)> = vec![
      ("name".to_string(), name.to_string()),
      ("description".to_string(), description.to_string()),
    ];
    if let Some(pid) = id {
      params.push(("id".to_string(), pid.to_string()));
    }
    if let Some(cid) = company_id {
      params.push(("company_id".to_string(), cid.to_string()));
    }
    for (col, enabled) in permissions {
      if *enabled {
        params.push((format!("permissions[{}]", col), "1".to_string()));
      }
    }
    let param_refs: Vec<(&str, &str)> = params
      .iter()
      .map(|(k, v)| (k.as_str(), v.as_str()))
      .collect();
    let body = self
      .call_users_api("permission_profile_save", &param_refs)
      .await?;
    let result: serde_json::Value = parse_body("permission_profile_save", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("保存失败").to_string();
      return Err(msg);
    }
    Ok(())
  }

  /// 删除权限组
  pub async fn delete_permission_profile(
    &self,
    id: i64,
    company_id: Option<i64>,
  ) -> Result<(), String> {
    let mut params: Vec<(String, String)> = vec![("id".to_string(), id.to_string())];
    if let Some(cid) = company_id {
      params.push(("company_id".to_string(), cid.to_string()));
    }
    let param_refs: Vec<(&str, &str)> = params
      .iter()
      .map(|(k, v)| (k.as_str(), v.as_str()))
      .collect();
    let body = self
      .call_users_api("permission_profile_delete", &param_refs)
      .await?;
    let result: serde_json::Value = parse_body("permission_profile_delete", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("删除失败").to_string();
      return Err(msg);
    }
    Ok(())
  }

  /// 给用户套用权限组（profile_id 为 0 时解除权限组）
  pub async fn apply_permission_profile(
    &self,
    user_id: i64,
    profile_id: i64,
    company_id: Option<i64>,
  ) -> Result<(), String> {
    let mut params: Vec<(String, String)> = vec![
      ("user_id".to_string(), user_id.to_string()),
      ("profile_id".to_string(), profile_id.to_string()),
    ];
    if let Some(cid) = company_id {
      params.push(("company_id".to_string(), cid.to_string()));
    }
    let param_refs: Vec<(&str, &str)> = params
      .iter()
      .map(|(k, v)| (k.as_str(), v.as_str()))
      .collect();
    let body = self
      .call_users_api("permission_profile_apply", &param_refs)
      .await?;
    let result: serde_json::Value = parse_body("permission_profile_apply", &body)?;
    if !result["success"].as_bool().unwrap_or(false) {
      let msg = result["message"].as_str().unwrap_or("套用失败").to_string();
      return Err(msg);
    }
    Ok(())
  }
}

// ========== Tauri Commands - 用户管理 ==========

#[tauri::command]
pub async fn bwbrowser_get_current_management_user() -> Result<CurrentManagementUser, String> {
  let result = BWBROWSER_AUTH.get_current_management_user().await?;
  Ok(result)
}

#[tauri::command]
pub async fn bwbrowser_get_bwbrowser_cookies() -> Result<Option<String>, String> {
  let cookies = BWBROWSER_AUTH.get_bwbrowser_cookies().await?;
  Ok(cookies)
}

#[tauri::command]
pub async fn bwbrowser_update_bwbrowser_cookies(cookies: String) -> Result<(), String> {
  BWBROWSER_AUTH.update_bwbrowser_cookies(&cookies).await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_get_bwbrowser_bookmarks(
  account_id: i64,
) -> Result<Option<(String, bool)>, String> {
  let bookmarks = BWBROWSER_AUTH.get_bwbrowser_bookmarks(account_id).await?;
  Ok(bookmarks)
}

#[tauri::command]
pub async fn bwbrowser_update_bwbrowser_bookmarks(
  account_id: i64,
  bookmarks: String,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .update_bwbrowser_bookmarks(account_id, &bookmarks, true)
    .await?;
  Ok(())
}

#[tauri::command]
pub fn bwbrowser_read_local_bookmarks(profile_id: String) -> Result<Option<String>, String> {
  BwbrowserAuthManager::read_local_bookmarks(&profile_id)
}

#[tauri::command]
pub fn bwbrowser_write_local_bookmarks(
  profile_id: String,
  bookmarks: String,
) -> Result<(), String> {
  BwbrowserAuthManager::write_local_bookmarks(&profile_id, &bookmarks)
}

#[tauri::command]
pub async fn bwbrowser_list_management_users(
  company_id: Option<i64>,
) -> Result<UserManagementListResponse, String> {
  let result = BWBROWSER_AUTH.list_management_users(company_id).await?;
  Ok(result)
}

#[tauri::command]
pub async fn bwbrowser_list_management_roles(
  company_id: Option<i64>,
) -> Result<Vec<UserManagementRoleOption>, String> {
  let roles = BWBROWSER_AUTH.list_management_roles(company_id).await?;
  Ok(roles)
}

#[tauri::command]
pub async fn bwbrowser_add_management_user(
  username: String,
  password: String,
  real_name: String,
  group_id: i64,
  sector: String,
  phone: String,
  permission_profile: i64,
  mentor_id: i64,
  skip_newbie: bool,
  company_id: Option<i64>,
) -> Result<i64, String> {
  let user_id = BWBROWSER_AUTH
    .add_management_user(
      &username,
      &password,
      &real_name,
      group_id,
      &sector,
      &phone,
      permission_profile,
      mentor_id,
      skip_newbie,
      company_id,
    )
    .await?;
  Ok(user_id)
}

#[tauri::command]
pub async fn bwbrowser_update_management_user(
  user_id: i64,
  real_name: String,
  role: String,
  status: String,
  password: Option<String>,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .update_management_user(user_id, &real_name, &role, &status, password.as_deref())
    .await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_toggle_management_user_permission(
  user_id: i64,
  permission: String,
  value: bool,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .toggle_management_user_permission(user_id, &permission, value)
    .await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_toggle_management_user_status(
  user_id: i64,
  status: String,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .toggle_management_user_status(user_id, &status)
    .await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_delete_management_user(user_id: i64) -> Result<(), String> {
  BWBROWSER_AUTH.delete_management_user(user_id).await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_list_permission_profiles(
  company_id: Option<i64>,
) -> Result<PermissionProfilesResponse, String> {
  let result = BWBROWSER_AUTH.list_permission_profiles(company_id).await?;
  Ok(result)
}

#[tauri::command]
pub async fn bwbrowser_save_permission_profile(
  id: Option<i64>,
  name: String,
  description: String,
  permissions: std::collections::BTreeMap<String, bool>,
  company_id: Option<i64>,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .save_permission_profile(id, &name, &description, &permissions, company_id)
    .await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_delete_permission_profile(
  id: i64,
  company_id: Option<i64>,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .delete_permission_profile(id, company_id)
    .await?;
  Ok(())
}

#[tauri::command]
pub async fn bwbrowser_apply_permission_profile(
  user_id: i64,
  profile_id: i64,
  company_id: Option<i64>,
) -> Result<(), String> {
  BWBROWSER_AUTH
    .apply_permission_profile(user_id, profile_id, company_id)
    .await?;
  Ok(())
}

/// 在外部浏览器里打开链接。语义（2026-11-24 用户实测修正）：
/// 未配置 exe（入参和云端 ext_browser_exe 都为空）→ 返回 Err，前端回退
/// openUrl 系统默认浏览器（与无参数方案行为完全一致，默认浏览器无论是
/// 什么都不出错——不做 Chrome→Edge 探测，探测在无系统 Chrome 的机器上
/// 会错误落到 Edge）。配置了 exe → 直接启动该浏览器；dir 配置了才带
/// --user-data-dir（独立 profile）。同一目录下浏览器已开窗口时，URL
/// 自动汇聚为新标签页。spawn 失败返回 Err，前端同样回退 openUrl。
#[tauri::command]
pub async fn open_external_link(
  url: String,
  exe: Option<String>,
  dir: Option<String>,
) -> Result<(), String> {
  if !url.starts_with("http://") && !url.starts_with("https://") {
    return Err(format!("open_external_link: 非 http(s) 链接: {url}"));
  }
  let (cloud_exe, cloud_dir) = get_ext_browser_cfg();
  let arg_exe = exe.as_deref().map(str::trim).filter(|s| !s.is_empty());
  let arg_dir = dir.as_deref().map(str::trim).filter(|s| !s.is_empty());
  let browser: String = match arg_exe {
    Some(p) => p.to_string(),
    None if !cloud_exe.is_empty() => cloud_exe.clone(),
    None => {
      // 未配置浏览器 exe：走系统默认浏览器（前端 openUrl），不做探测
      return Err("open_external_link: 未配置浏览器，使用系统默认浏览器".into());
    }
  };
  let dir_eff = arg_dir
    .map(|s| s.to_string())
    .unwrap_or_else(|| cloud_dir.clone());
  let mut cmd = std::process::Command::new(&browser);
  if !dir_eff.is_empty() {
    cmd
      .arg(format!("--user-data-dir={dir_eff}"))
      .arg("--no-first-run")
      .arg("--no-default-browser-check");
  }
  cmd.arg(&url);
  cmd
    .spawn()
    .map(|_| ())
    .map_err(|e| format!("open_external_link: 启动外部浏览器失败 ({browser}): {e}"))
}

#[cfg(test)]
mod fingerprint_sync_tests {
  use super::*;

  #[test]
  fn account_window_label_uses_phone_id_without_changing_profile_identity() {
    assert_eq!(
      account_window_label("Account", Some("Phone 01")),
      "Account_Phone 01"
    );
    assert_eq!(account_window_label("Account", Some(" ")), "Account");
    assert_eq!(account_window_label("Account", None), "Account");
    assert_eq!(account_profile_name("Account", 123), "Account_123");
  }

  fn sample_wayfern_config() -> crate::wayfern_manager::WayfernConfig {
    crate::wayfern_manager::WayfernConfig {
      os: Some("windows".to_string()),
      fingerprint: Some(
        r#"{"userAgent":"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36","platform":"Win32","screenWidth":1920,"webglVendor":"Google Inc.","audioContext":"noise","timezone":"Asia/Shanghai"}"#
          .to_string(),
      ),
      location: Some(
        r#"{"timezone":"Asia/Shanghai","language":"zh-CN","latitude":31.23,"longitude":121.47}"#
          .to_string(),
      ),
      ..Default::default()
    }
  }

  /// 上传 → 下载往返必须原样恢复 fingerprint，跨机器指纹才一致。
  #[test]
  fn round_trip_restores_native_fingerprint() {
    let config = sample_wayfern_config();
    let uploaded = wayfern_config_to_fingerprint_json(&config);
    let fc: Option<serde_json::Value> = Some(serde_json::from_str(&uploaded).unwrap());
    let restored = env_fingerprint_to_wayfern_config(&fc);

    let orig: serde_json::Value =
      serde_json::from_str(config.fingerprint.as_deref().unwrap()).unwrap();
    let got: serde_json::Value =
      serde_json::from_str(restored.fingerprint.as_deref().unwrap()).unwrap();
    assert_eq!(
      orig, got,
      "native fingerprint must survive the cloud round trip"
    );
    assert_eq!(restored.os.as_deref(), Some("windows"));
    let loc: serde_json::Value =
      serde_json::from_str(restored.location.as_deref().unwrap()).unwrap();
    assert_eq!(loc["timezone"], "Asia/Shanghai");
  }

  /// 旧爆文库格式（无 userAgent/platform 的 fingerprint_settings）仍跳过应用。
  #[test]
  fn legacy_fingerprint_settings_are_skipped() {
    let fc: Option<serde_json::Value> = Some(serde_json::json!({
      "os": "windows",
      "fingerprint": { "audioContext": "random", "webRTC": "disabled" }
    }));
    let config = env_fingerprint_to_wayfern_config(&fc);
    assert!(config.fingerprint.is_none());
    assert!(config.identity_id.is_none());
  }

  /// 空对象指纹表示"使用本机真实指纹"，必须原样保留，避免重新生成。
  #[test]
  fn empty_fingerprint_is_preserved() {
    let fc: Option<serde_json::Value> = Some(serde_json::json!({
      "os": "windows",
      "fingerprint": {}
    }));
    let config = env_fingerprint_to_wayfern_config(&fc);
    assert_eq!(config.fingerprint.as_deref(), Some("{}"));
  }

  /// identity 模式优先：有 identity_id 时 fingerprint 被清除。
  #[test]
  fn identity_mode_wins_over_fingerprint() {
    let fc: Option<serde_json::Value> = Some(serde_json::json!({
      "os": "windows",
      "identity_id": "ident-abc",
      "fingerprint": { "userAgent": "Mozilla/5.0", "platform": "Win32" }
    }));
    let config = env_fingerprint_to_wayfern_config(&fc);
    assert_eq!(config.identity_id.as_deref(), Some("ident-abc"));
    assert!(config.fingerprint.is_none());
  }
}

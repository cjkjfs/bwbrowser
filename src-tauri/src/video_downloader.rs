#![allow(dead_code, clippy::too_many_arguments)]

//! 视频下载模块 - 基于 yt-dlp 的视频下载管理
//!
//! 功能：
//! - 多任务队列管理
//! - 实时进度/速度上报（通过 Tauri 事件）
//! - 支持从爆文浏览器导出 cookie
//! - 粘贴链接自动下载

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager, Runtime};
use tokio::sync::Mutex;

/// 下载任务状态
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
  Waiting,
  Downloading,
  Paused,
  Completed,
  Error,
  Cancelled,
}

/// 单个下载任务
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadTask {
  pub id: String,
  pub url: String,
  pub title: Option<String>,
  /// 视频作者/上传者（yt-dlp uploader，报告与展示用）
  #[serde(default)]
  pub uploader: Option<String>,
  pub status: DownloadStatus,
  pub progress: f64,           // 0-100
  pub speed_text: String,      // 可读速度文本
  pub peak_speed_text: String, // 峰值速度文本
  pub downloaded: u64,         // 已下载字节
  pub total: u64,              // 总字节
  pub filename: Option<String>,
  pub resolution: Option<String>, // 视频分辨率
  pub error_msg: Option<String>,
  pub status_text: Option<String>, // 当前状态描述（解析阶段反馈）
  pub started_at: Option<i64>,
  pub finished_at: Option<i64>,
  pub thumbnail: Option<String>, // 视频缩略图 URL
  /// 本次下载 Cookie 的实际来源（任务列表展示，如「账号 3926（本机 profile「xx」）」）
  #[serde(default)]
  pub cookie_source: Option<String>,
  /// 本次下载实际走的线路（任务列表展示，随任务持久化）；如
  /// 「跟随账号 3984 节点（socks5 经本机侧车转发）」「指定代理：http://1.2.3.4:8080」
  /// 「直连（未使用代理）」。等待中/未解析到任务为 None。
  #[serde(default)]
  pub proxy_route: Option<String>,
  /// Cookie 提取失败时的操作建议（任务失败红字下方独立展示，2026-12-16
  /// 三层兜底方案）：如「请在窗口「xx」里登录 YouTube 后重新点下载」
  /// 「请在 A窗口、B窗口 登录 YouTube…」。任务最终下载成功时清空
  /// （裸跑成功的公开视频不需要建议）。
  #[serde(default)]
  pub advice: Option<String>,
  /// 下载时的播放量（yt-dlp view_count；平台不提供或解析失败为 None）
  #[serde(default)]
  pub view_count: Option<u64>,
  /// 下载时的点赞数（yt-dlp like_count）
  #[serde(default)]
  pub like_count: Option<u64>,
  /// 下载时的评论数（yt-dlp comment_count）
  #[serde(default)]
  pub comment_count: Option<u64>,
  /// 视频上传日期（yt-dlp upload_date，YYYYMMDD；平台不提供为 None）。
  /// 2026-12-02 新增：任务列表展示 + 可选拼进文件名。
  #[serde(default)]
  pub upload_date: Option<String>,
  /// 嗅探来源窗口的 profile id（2026-12-12）：嗅探扩展分身随下载请求上报，
  /// Cookie 提取锁定该窗口 CDP 实时导出（点哪个窗口的下载按钮就用哪个
  /// 窗口的登录态，2026-12-14 起是唯一 Cookie 来源）。
  /// 手填 URL/主页批量等入口为 None → Cookie 提取直接报错跳过。
  #[serde(default)]
  pub sniffer_profile_id: Option<String>,
  /// 任务来源（2026-12-12 局域网下载站）：Some("lan") = 局域网网页提交；
  /// None = 本机入口（嗅探/手动/批量）。任务列表展示来源标识。
  #[serde(default)]
  pub source: Option<String>,
}

impl DownloadTask {
  fn new(url: String) -> Self {
    Self::with_sniffer_profile(url, None)
  }

  /// 嗅探入口专用：携带来源窗口身份建任务
  fn with_sniffer_profile(url: String, sniffer_profile_id: Option<String>) -> Self {
    Self {
      id: uuid::Uuid::new_v4().to_string(),
      url,
      title: None,
      uploader: None,
      status: DownloadStatus::Waiting,
      progress: 0.0,
      speed_text: String::new(),
      peak_speed_text: String::new(),
      downloaded: 0,
      total: 0,
      filename: None,
      resolution: None,
      error_msg: None,
      status_text: None,
      started_at: None,
      finished_at: None,
      thumbnail: None,
      cookie_source: None,
      proxy_route: None,
      advice: None,
      view_count: None,
      like_count: None,
      comment_count: None,
      upload_date: None,
      sniffer_profile_id,
      source: None,
    }
  }
}

/// 下载设置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadSettings {
  pub download_dir: String,
  pub max_concurrent: u32, // 0 = 无限制
  pub max_height: u32,     // 0 = 最高
  /// 失败重试次数（2026-12-16 用户要求可配，默认 2）：任务失败后再重试几次，
  /// 总尝试次数 = 1 + 该值。YouTube 的播放器策略阶梯（mweb/web_embedded/tv…）
  /// 按 attempt 序号取用，次数少了只是少试几个策略。
  #[serde(default = "default_max_retries")]
  pub max_retries: u32,
  pub auto_paste_download: bool,
  pub cookie_from_browser: bool,
  // VPS 登录 profile 的 Cookie 取不到时，回退到系统浏览器（Chrome/Edge/Firefox）提取
  #[serde(default = "default_true")]
  pub cookie_from_system_browser: bool,
  pub proxy_id: Option<String>, // None = 直连
  /// 文件名组件开关（2026-12-02）：上传者 / 上传日期 / 标题 / 视频ID / 播放量 / 平台
  /// 六段可任意组合；拼接顺序按 filename_order（用户勾选顺序）。
  #[serde(default = "default_true")]
  pub filename_include_uploader: bool,
  #[serde(default)]
  pub filename_include_upload_date: bool,
  #[serde(default = "default_true")]
  pub filename_include_title: bool,
  #[serde(default = "default_true")]
  pub filename_include_video_id: bool,
  /// 文件名包含下载时播放量（平台不提供落 NA）。默认关。
  #[serde(default)]
  pub filename_include_view_count: bool,
  /// 文件名包含平台名（yt-dlp extractor，如 Youtube/TikTok）。默认关。
  #[serde(default)]
  pub filename_include_platform: bool,
  /// 组件启用顺序（用户勾选顺序记录）：值为
  /// uploader/upload_date/title/video_id/view_count/platform。
  /// 空或未记录的已启用组件按固定顺序补在后面（兼容旧配置）。
  #[serde(default)]
  pub filename_order: Vec<String>,
  /// 同时下载视频封面（2026-12-02 可选开关）：yt-dlp --write-thumbnail，
  /// 有 ffmpeg 时转 jpg，封面与视频同名放同一目录。默认关。
  #[serde(default)]
  pub download_thumbnail: bool,
  /// 局域网下载站（2026-12-12）：局域网用户经网页提交下载、完成后传输文件。
  /// 默认关；开 = 随客户端启动自动起服务。
  #[serde(default)]
  pub lan_server_enabled: bool,
  /// 局域网下载站端口（0.0.0.0 监听）
  #[serde(default = "default_lan_server_port")]
  pub lan_server_port: u16,
}

fn default_lan_server_port() -> u16 {
  10130
}

fn default_max_retries() -> u32 {
  2
}

fn default_true() -> bool {
  true
}

/// 默认下载目录：桌面/downloadvideo（不存在时自动创建）。
pub(crate) fn default_download_dir() -> PathBuf {
  let base = dirs::desktop_dir()
    .or_else(dirs::download_dir)
    .unwrap_or_else(|| PathBuf::from("."));
  let dir = base.join("downloadvideo");
  let _ = std::fs::create_dir_all(&dir);
  dir
}

impl Default for DownloadSettings {
  fn default() -> Self {
    Self {
      download_dir: default_download_dir().to_string_lossy().to_string(),
      max_concurrent: 10,
      max_height: 0,
      max_retries: 2,
      auto_paste_download: false,
      cookie_from_browser: true,
      cookie_from_system_browser: true,
      proxy_id: None,
      filename_include_uploader: true,
      filename_include_upload_date: false,
      filename_include_title: true,
      filename_include_video_id: true,
      filename_include_view_count: false,
      filename_include_platform: false,
      filename_order: Vec::new(),
      download_thumbnail: false,
      lan_server_enabled: false,
      lan_server_port: default_lan_server_port(),
    }
  }
}

/// 下载管理器内部状态
#[derive(Default)]
struct DownloaderInner {
  tasks: HashMap<String, DownloadTask>,
  settings: DownloadSettings,
  yt_dlp_path: Option<PathBuf>,
  last_cookie_time: i64,
  running_pids: HashMap<String, u32>, // task_id -> child pid
  tools_checked: bool,                // 是否已检查过工具
  tools_available: bool,              // 核心工具（yt-dlp + ffmpeg）是否可用
}

/// 根据 proxy_id 构建 yt-dlp 可用的代理 URL
/// 返回 None 表示直连（不设置代理）
fn build_proxy_url(proxy_id: &Option<String>) -> Option<String> {
  let pid = proxy_id.as_ref()?;
  if pid.is_empty() || pid == "direct" || pid == "none" {
    return None;
  }
  let stored = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  let proxy = stored.iter().find(|p| p.id == *pid)?;
  let ps = &proxy.proxy_settings;

  // 构建 URL: scheme://[user:pass@]host:port
  let scheme = match ps.proxy_type.to_lowercase().as_str() {
    "socks5" | "socks" => "socks5",
    "http" | "https" => "http",
    _ => "http",
  };

  let auth = match (&ps.username, &ps.password) {
    (Some(u), Some(p)) if !u.is_empty() => {
      format!("{}:{}@", urlencode(u), urlencode(p))
    }
    (Some(u), None) if !u.is_empty() => format!("{}@", urlencode(u)),
    _ => String::new(),
  };

  Some(format!("{}://{}{}:{}", scheme, auth, ps.host, ps.port))
}

fn urlencode(s: &str) -> String {
  let mut encoded = String::new();
  for c in s.chars() {
    if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == '~' {
      encoded.push(c);
    } else {
      for byte in c.to_string().as_bytes() {
        encoded.push_str(&format!("%{:02X}", byte));
      }
    }
  }
  encoded
}

/// 代理 URL → 任务列表展示的「线路」文案（脱敏：去掉 user:pass@ 凭据段）。
/// socks5://127.0.0.1:xxxxx（vless/trojan 侧车）→ 「socks5 经本机侧车转发」
/// http://1.2.3.4:8080 → 「http://1.2.3.4:8080」；None → 「直连（未使用代理）」
fn proxy_url_to_route_display(url: Option<&str>) -> String {
  let Some(u) = url else {
    return "直连（未使用代理）".to_string();
  };
  // 去掉 scheme:// 之后的 user:pass@ 凭据段：只在最后一个 @ 前截掉
  let sanitized = match u.find("://") {
    Some(idx) => {
      let (scheme, rest) = u.split_at(idx + 3);
      match rest.rfind('@') {
        Some(at) => format!("{}{}", scheme, &rest[at + 1..]),
        None => u.to_string(),
      }
    }
    None => u.to_string(),
  };
  // 本机侧车（127.0.0.1 带随机端口）→ 语义化描述，不看具体端口
  if sanitized.contains("127.0.0.1:") || sanitized.contains("localhost:") {
    let scheme = sanitized.split("://").next().unwrap_or(sanitized.as_str());
    return format!("{scheme} 经本机侧车转发");
  }
  sanitized
}

/// 嗅探来源窗口 profile 的归属账号 id（profile 名 `_账号id` 后缀，>0 才算）。
/// 窗口身份在手即可解析，**不依赖 Cookie 提取成败**——下载代理跟随用
/// （2026-12-14 用户要求：下载代理跟随嗅探窗口，提取失败也跟窗口账号节点）。
fn sniffer_window_account_id(sniffer_profile_id: Option<&str>) -> Option<i64> {
  let spid = sniffer_profile_id?.trim();
  if spid.is_empty() {
    return None;
  }
  let profiles = crate::profile::manager::ProfileManager::instance()
    .list_profiles()
    .ok()?;
  profiles
    .iter()
    .find(|p| p.id.to_string() == spid)
    .and_then(|p| {
      p.name
        .rsplit_once('_')
        .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
        .filter(|id| *id > 0)
    })
}

/// 实际生效的下载代理。proxy_id 为 None 或 "follow" = 跟随模式：优先跟随
/// `cookie_provider`（嗅探窗口实际导出成功 Cookie 的账号，保证下载 IP 与
/// Cookie 会话同源，避免 YouTube 人机验证）；提取失败/未识别时由调用方
/// 传入嗅探窗口归属账号兜底（窗口身份在手即可解析）；都没有则直连；
/// 显式选了 "direct" 或某个本地代理则照旧。
async fn effective_proxy_url(
  settings: &DownloadSettings,
  cookie_provider: Option<i64>,
) -> Option<String> {
  match settings.proxy_id.as_deref() {
    None | Some("follow") => {
      // 跟随实际提供 Cookie 的账号（>0 为有效账号 id；None/0 = 无法识别窗口归属）
      if let Some(aid) = cookie_provider.filter(|id| *id > 0) {
        log::info!(
          "[video_download] 跟随嗅探窗口归属账号 id={aid}，提取其后台登录节点作为下载代理"
        );
        let url = cookie_account_proxy_url(aid).await;
        match &url {
          Some(u) => log::info!("[video_download] 跟随账号 {aid} → 走代理 {u}"),
          None => log::info!(
            "[video_download] 跟随账号 {aid} → 该账号节点不可用/侧车启动失败, 下载回落直连"
          ),
        }
        url
      } else {
        log::info!(
          "[video_download] 跟随模式但嗅探窗口无归属账号（手填任务或窗口 profile 名无 _账号id 后缀）→ 无可跟随节点, 下载为直连"
        );
        None
      }
    }
    _ => {
      let pid = settings.proxy_id.as_deref().unwrap_or("");
      // 本地代理库中显式选中的代理；若 vless/trojan 经 Xray 侧车转 socks5
      let url = if pid.is_empty() || pid == "direct" || pid == "none" {
        None
      } else {
        let stored = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
        match stored.iter().find(|p| p.id == pid) {
          Some(p) => proxy_settings_to_ytdlp_url(&p.proxy_settings).await,
          None => {
            log::warn!("[video_download] 本地代理 {pid} 未找到，回落直连");
            None
          }
        }
      };
      match &url {
        Some(u) => log::info!("[video_download] 显式选择本地代理 {pid} → 走 {u}"),
        None => log::info!("[video_download] 代理选项={pid} → 直连"),
      }
      url
    }
  }
}

type ServerProxyCache =
  tokio::sync::Mutex<std::collections::HashMap<i64, (std::time::Instant, Option<String>)>>;

/// 视频下载端已启动的 Xray 侧车线路（URI → worker），按 URI 复用。
/// 与 AI 洗稿（ai_rewrite::XRAY_WORKERS）各自独立池，避免互相干扰清理。
type DownloadXrayPool =
  std::sync::Mutex<std::collections::HashMap<String, crate::xray_worker_storage::XrayWorkerConfig>>;
fn download_xray_pool() -> &'static DownloadXrayPool {
  static POOL: std::sync::OnceLock<DownloadXrayPool> = std::sync::OnceLock::new();
  POOL.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// 取 URI 对应的 Xray 侧车线路，没有则启动；命中缓存先做 SOCKS 握手存活检查，
/// 失联则停掉重建。返回的 worker 提供了本机认证 socks5（yt-dlp 可用）。
async fn download_xray_worker_for(
  uri: &str,
) -> Result<crate::xray_worker_storage::XrayWorkerConfig, String> {
  // 先从池里取（不跨 await 持有锁）：clone 出候选条目
  let cached = download_xray_pool().lock().unwrap().get(uri).cloned();
  if let Some(existing) = cached {
    if crate::xray_worker_runner::authenticated_socks_ready(&existing).await {
      log::info!(
        "[video_download] 复用 Xray 侧车 {uri}（端口 {}）",
        existing.local_port
      );
      return Ok(existing);
    }
    log::warn!(
      "[video_download] 侧车 {uri} 失联，停旧重启（端口 {}）",
      existing.local_port
    );
    let _ = crate::xray_worker_runner::stop_xray_worker(&existing.id).await;
    download_xray_pool().lock().unwrap().remove(uri);
  }
  // 不在池或已失联 → 全新启动
  let worker = crate::xray_worker_runner::start_xray_worker(None, uri)
    .await
    .map_err(|e| format!("Xray 侧车启动失败：{e}"))?;
  let pid = uri.to_string();
  if crate::xray_worker_runner::authenticated_socks_ready(&worker).await {
    log::info!(
      "[video_download] vless 节点 → Xray 侧车就绪（端口 {}）",
      worker.local_port
    );
  } else {
    log::info!(
      "[video_download] vless 节点 → Xray 侧车返回（端口 {}）",
      worker.local_port
    );
  }
  download_xray_pool()
    .lock()
    .unwrap()
    .insert(pid, worker.clone());
  Ok(worker)
}

/// vless/trojan 节点的完整 URI 如果该 URI 已通过 Xray 侧车转出，返回本机认证 socks5 URL。
async fn proxy_settings_to_ytdlp_url(ps: &crate::browser::ProxySettings) -> Option<String> {
  let kind = ps.proxy_type.to_lowercase();
  match kind.as_str() {
    "vless" | "trojan" => {
      let uri = ps.vless_uri.as_deref()?;
      match download_xray_worker_for(uri).await {
        Ok(w) => Some(format!(
          "socks5://{}:{}@127.0.0.1:{}",
          w.username, w.password, w.local_port
        )),
        Err(e) => {
          log::warn!("[video_download] vless 节点转侧车失败，回落直连：{e}");
          None
        }
      }
    }
    "socks5" | "socks" | "http" | "https" => {
      let auth = match (&ps.username, &ps.password) {
        (Some(u), Some(p)) if !u.is_empty() => format!("{}:{}@", urlencode(u), urlencode(p)),
        (Some(u), None) if !u.is_empty() => format!("{}@", urlencode(u)),
        _ => String::new(),
      };
      let scheme = if kind == "socks5" || kind == "socks" {
        "socks5"
      } else {
        "http"
      };
      Some(format!("{scheme}://{auth}{}:{}", ps.host, ps.port))
    }
    _ => {
      log::warn!("[video_download] 未知代理协议 {kind}，回落直连");
      None
    }
  }
}

/// Cookie 源账号的后台节点转 yt-dlp 代理 URL（10 分钟缓存）。
/// http/https/socks5 直接用；vless/trojan 经 Xray 侧车转本机认证 socks5，
/// 侧车启动失败回落直连。
async fn cookie_account_proxy_url(account_id: i64) -> Option<String> {
  static CACHE: std::sync::OnceLock<ServerProxyCache> = std::sync::OnceLock::new();
  const TTL: std::time::Duration = std::time::Duration::from_secs(600);

  let cache = CACHE.get_or_init(|| tokio::sync::Mutex::new(std::collections::HashMap::new()));
  let mut guard = cache.lock().await;
  if let Some((at, val)) = guard.get(&account_id) {
    if at.elapsed() < TTL {
      log::info!(
        "[video_download] 账号 {account_id} 节点命中 10 分钟缓存 → {:?}",
        val
      );
      return val.clone();
    }
  }
  let detail = crate::bwbrowser_cloud::BWBROWSER_AUTH
    .get_account_detail(account_id)
    .await
    .ok();
  let detail = match detail {
    Some(d) => d,
    None => {
      log::warn!("[video_download] 拉取账号 {account_id} 详情失败 → 无法获取登录节点, 回落直连");
      guard.insert(account_id, (std::time::Instant::now(), None));
      return None;
    }
  };
  let Some(node) = detail.proxy_node.as_deref() else {
    log::warn!(
      "[video_download] 账号 {account_id} 后台未配置登录节点 (proxy_node 为空) → 回落直连"
    );
    guard.insert(account_id, (std::time::Instant::now(), None));
    return None;
  };
  log::info!("[video_download] 账号 {account_id} 后台登录节点原始: {node}");
  let val = match crate::cloud_proxy_manager::parse_proxy_node(node) {
    Some(ps) => {
      let kind = ps.proxy_type.to_lowercase();
      if kind == "vless" || kind == "trojan" {
        log::info!("[video_download] 账号 {account_id} 节点协议={kind}, 经 Xray 侧车转本机 socks5");
      } else {
        log::info!("[video_download] 账号 {account_id} 节点协议={kind} 且 yt-dlp 原生支持");
      }
      proxy_settings_to_ytdlp_url(&ps).await
    }
    None => {
      log::warn!("[video_download] 账号 {account_id} 节点解析失败 → 回落直连");
      None
    }
  };
  guard.insert(account_id, (std::time::Instant::now(), val.clone()));
  val
}

/// 下载管理器
pub struct VideoDownloader {
  inner: Mutex<DownloaderInner>,
  clipboard_monitor_running: Arc<AtomicBool>,
  clipboard_monitor_handle: Mutex<Option<std::thread::JoinHandle<()>>>,
  tools_downloading: Mutex<std::collections::HashSet<String>>,
}

impl VideoDownloader {
  pub fn new() -> Self {
    Self {
      inner: Mutex::new(DownloaderInner {
        tasks: HashMap::new(),
        settings: DownloadSettings::default(),
        yt_dlp_path: None,
        last_cookie_time: 0,
        running_pids: HashMap::new(),
        tools_checked: false,
        tools_available: false,
      }),
      clipboard_monitor_running: Arc::new(AtomicBool::new(false)),
      clipboard_monitor_handle: Mutex::new(None),
      tools_downloading: Mutex::new(std::collections::HashSet::new()),
    }
  }

  pub async fn is_downloading_tools(&self) -> bool {
    let set = self.tools_downloading.lock().await;
    !set.is_empty()
  }

  async fn begin_tool_download(&self, tool: &str) -> bool {
    let mut set = self.tools_downloading.lock().await;
    if set.contains(tool) {
      return false;
    }
    set.insert(tool.to_string());
    true
  }

  async fn end_tool_download(&self, tool: &str) {
    let mut set = self.tools_downloading.lock().await;
    set.remove(tool);
  }

  /// 从持久化文件加载任务和设置
  pub async fn load_from_disk(&self) {
    let data_dir = crate::app_dirs::data_dir();
    let tasks_file = data_dir.join("video_download_tasks.json");
    let settings_file = data_dir.join("video_download_settings.json");

    // 加载设置
    if let Ok(content) = std::fs::read_to_string(&settings_file) {
      if let Ok(saved) = serde_json::from_str::<DownloadSettings>(&content) {
        let mut inner = self.inner.lock().await;
        // 老配置里目录为空 → 升级为默认目录（桌面/downloadvideo，自动创建）
        if saved.download_dir.trim().is_empty() {
          inner.settings = DownloadSettings {
            download_dir: default_download_dir().to_string_lossy().to_string(),
            ..saved
          };
        } else {
          inner.settings = saved;
        }
        // 迁移（2026-12-02）：旧单开关 filename_upload_date → 新四开关。
        // 新配置已写 filename_include_upload_date 键时以新键为准。
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&content) {
          if v.get("filename_include_upload_date").is_none()
            && v.get("filename_upload_date") == Some(&serde_json::Value::Bool(true))
          {
            inner.settings.filename_include_upload_date = true;
          }
        }
      }
    }

    // 加载任务
    if let Ok(content) = std::fs::read_to_string(&tasks_file) {
      if let Ok(saved_tasks) = serde_json::from_str::<Vec<DownloadTask>>(&content) {
        let mut inner = self.inner.lock().await;
        for task in saved_tasks {
          // 之前正在下载的，重置为等待状态，下次自动重试
          let mut t = task;
          if t.status == DownloadStatus::Downloading {
            t.status = DownloadStatus::Paused;
          }
          inner.tasks.insert(t.id.clone(), t);
        }
      }
    }
  }

  /// 持久化任务和设置到磁盘
  async fn save_to_disk(&self) {
    let data_dir = crate::app_dirs::data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let tasks_file = data_dir.join("video_download_tasks.json");
    let settings_file = data_dir.join("video_download_settings.json");

    let inner = self.inner.lock().await;

    // 保存设置
    if let Ok(json) = serde_json::to_string_pretty(&inner.settings) {
      let _ = std::fs::write(&settings_file, json);
    }

    // 保存任务列表
    let tasks: Vec<&DownloadTask> = inner.tasks.values().collect();
    if let Ok(json) = serde_json::to_string_pretty(&tasks) {
      let _ = std::fs::write(&tasks_file, json);
    }
  }

  pub async fn get_last_cookie_time(&self) -> i64 {
    self.inner.lock().await.last_cookie_time
  }

  async fn set_last_cookie_time(&self, time: i64) {
    let mut inner = self.inner.lock().await;
    inner.last_cookie_time = time;
  }

  pub async fn set_yt_dlp_path(&self, path: PathBuf) {
    let mut inner = self.inner.lock().await;
    inner.yt_dlp_path = Some(path);
  }

  pub async fn get_settings(&self) -> DownloadSettings {
    self.inner.lock().await.settings.clone()
  }

  pub async fn update_settings(&self, new: DownloadSettings) {
    let mut inner = self.inner.lock().await;
    inner.settings = new;
    drop(inner);
    self.save_to_disk().await;
  }

  pub async fn list_tasks(&self) -> Vec<DownloadTask> {
    let inner = self.inner.lock().await;
    let mut list: Vec<DownloadTask> = inner.tasks.values().cloned().collect();
    list.sort_by_key(|t| std::cmp::Reverse(t.started_at));
    list
  }

  /// 添加下载任务，返回任务 ID
  pub async fn add_task<R: Runtime>(&self, url: String, app: &tauri::AppHandle<R>) -> String {
    self.add_task_inner(url, None, app).await
  }

  /// 嗅探扩展入口：携带来源窗口身份建任务。
  /// `sniffer_profile_id` = 用户点下载按钮的浏览器窗口 profile id，
  /// Cookie 提取最高优先级直接锁定该窗口 CDP 实时导出。
  pub async fn add_task_from_sniffer<R: Runtime>(
    &self,
    url: String,
    sniffer_profile_id: String,
    app: &tauri::AppHandle<R>,
  ) -> String {
    self
      .add_task_inner(url, Some(sniffer_profile_id), app)
      .await
  }

  async fn add_task_inner<R: Runtime>(
    &self,
    url: String,
    sniffer_profile_id: Option<String>,
    app: &tauri::AppHandle<R>,
  ) -> String {
    // 去重：URL 已存在则返回现有任务 ID
    {
      let inner = self.inner.lock().await;
      if let Some(existing) = inner.tasks.values().find(|t| t.url == url) {
        return existing.id.clone();
      }
    }
    let task = DownloadTask::with_sniffer_profile(url.clone(), sniffer_profile_id);
    let id = task.id.clone();
    {
      let mut inner = self.inner.lock().await;
      inner.tasks.insert(id.clone(), task);
    }
    let _ = app.emit("video-download:task-added", &id);

    // 任务创建即持久化（2026-11-15 修复）：此前 add_task 不写盘，任务只存内存，
    // 只有完成/失败/取消等终态才落盘——下载期间程序重启或崩溃，未终态的任务全部丢失，
    // 表现为「下载了好几个，任务列表却没有那么多」。
    self.save_to_disk().await;

    // 磁盘空间预检：下载目录所在磁盘可用空间不足时，任务不启动下载，
    // 直接标记为错误并在列表里给出「空间不足」提示（用户清理后点重试即可）。
    let download_dir = self.inner.lock().await.settings.download_dir.clone();
    if !Self::disk_space_enough(&download_dir) {
      {
        let mut inner = self.inner.lock().await;
        if let Some(t) = inner.tasks.get_mut(&id) {
          t.status = DownloadStatus::Error;
          t.error_msg = Some(
            "磁盘空间不足，无法开始下载：请先清理下载目录（或 C 盘）释放空间，然后重试该任务"
              .to_string(),
          );
          t.finished_at = Some(now_secs());
        }
      }
      self.save_to_disk().await;
      let _ = app.emit("video-download:task-updated", &id);
      return id;
    }

    // TikTok 图文帖提前拦截：/photo/ URL 是图片集，yt-dlp 不支持视频下载，
    // 让它跑只会白白消耗重试（历史日志 158 条 "Unsupported URL" 全是这类）
    let lower_url = url.to_lowercase();
    if lower_url.contains("tiktok.com") && lower_url.contains("/photo/") {
      let mut inner = self.inner.lock().await;
      if let Some(t) = inner.tasks.get_mut(&id) {
        t.status = DownloadStatus::Error;
        t.error_msg = Some(
          "TikTok 图文帖（照片集）不支持视频下载，请复制视频帖（/video/）链接再试".to_string(),
        );
        t.finished_at = Some(now_secs());
      }
      drop(inner);
      self.save_to_disk().await;
      let _ = app.emit("video-download:task-updated", &id);
      return id;
    }

    self.try_start_next(app).await;
    id
  }

  /// 磁盘剩余空间是否足够下载。返回 false 表示空间不足（<500MB 视为不足）。
  /// `download_dir` 为空时回落到默认下载目录。
  fn disk_space_enough(download_dir: &str) -> bool {
    let dir = if download_dir.trim().is_empty() {
      default_download_dir()
    } else {
      PathBuf::from(download_dir)
    };
    let free = crate::data_root::available_space(&dir).unwrap_or(u64::MAX);
    // 不足 500MB 视为空间不足
    free >= 500 * 1024 * 1024
  }

  pub async fn cancel_task<R: Runtime>(&self, task_id: &str, app: &tauri::AppHandle<R>) {
    let pid = {
      let mut inner = self.inner.lock().await;
      if let Some(task) = inner.tasks.get_mut(task_id) {
        if matches!(
          task.status,
          DownloadStatus::Waiting | DownloadStatus::Paused | DownloadStatus::Error
        ) {
          task.status = DownloadStatus::Cancelled;
          task.finished_at = Some(now_secs());
        }
      }
      inner.running_pids.get(task_id).copied()
    };
    // 如果正在下载，kill 进程
    if let Some(pid) = pid {
      kill_process(pid);
    }
    self.save_to_disk().await;
    let _ = app.emit("video-download:task-updated", task_id);
  }

  /// 暂停任务
  pub async fn pause_task<R: Runtime>(&self, task_id: &str, app: &tauri::AppHandle<R>) {
    let pid = {
      let mut inner = self.inner.lock().await;
      if let Some(task) = inner.tasks.get_mut(task_id) {
        if task.status == DownloadStatus::Downloading || task.status == DownloadStatus::Waiting {
          task.status = DownloadStatus::Paused;
        }
      }
      inner.running_pids.remove(task_id)
    };
    if let Some(pid) = pid {
      kill_process(pid);
    }
    self.save_to_disk().await;
    let _ = app.emit("video-download:task-updated", task_id);
  }

  /// 重试任务
  pub async fn retry_task<R: Runtime>(&self, task_id: &str, app: &tauri::AppHandle<R>) -> bool {
    let has_task = {
      let mut inner = self.inner.lock().await;
      if let Some(task) = inner.tasks.get_mut(task_id) {
        if matches!(
          task.status,
          DownloadStatus::Error | DownloadStatus::Cancelled | DownloadStatus::Paused
        ) {
          task.status = DownloadStatus::Waiting;
          task.error_msg = None;
          task.progress = 0.0;
          task.finished_at = None;
          true
        } else {
          false
        }
      } else {
        false
      }
    };
    if has_task {
      self.save_to_disk().await;
      let _ = app.emit("video-download:task-updated", task_id);
      self.try_start_next(app).await;
    }
    has_task
  }

  /// 删除单个任务
  pub async fn delete_task<R: Runtime>(&self, task_id: &str, app: &tauri::AppHandle<R>) {
    let pid = {
      let mut inner = self.inner.lock().await;
      inner.tasks.remove(task_id);
      inner.running_pids.remove(task_id)
    };
    if let Some(pid) = pid {
      kill_process(pid);
    }
    self.save_to_disk().await;
    let _ = app.emit("video-download:task-deleted", task_id);
  }

  pub async fn clear_finished(&self) {
    let mut inner = self.inner.lock().await;
    inner.tasks.retain(|_, t| {
      matches!(
        t.status,
        DownloadStatus::Waiting | DownloadStatus::Downloading | DownloadStatus::Paused
      )
    });
    drop(inner);
    self.save_to_disk().await;
  }

  /// 暂停所有任务（正在下载和等待中的）
  pub async fn pause_all<R: Runtime>(&self, app: &tauri::AppHandle<R>) {
    let pids: Vec<u32> = {
      let mut inner = self.inner.lock().await;
      // 第一步：收集需要暂停的任务 ID，并修改状态
      let mut ids_to_pause: Vec<String> = Vec::new();
      for (id, task) in inner.tasks.iter_mut() {
        if matches!(
          task.status,
          DownloadStatus::Downloading | DownloadStatus::Waiting
        ) {
          task.status = DownloadStatus::Paused;
          ids_to_pause.push(id.clone());
        }
      }
      // 第二步：从 running_pids 中取出对应的 pid
      let mut pids = Vec::new();
      for id in &ids_to_pause {
        if let Some(pid) = inner.running_pids.remove(id) {
          pids.push(pid);
        }
      }
      pids
    };
    for pid in &pids {
      kill_process(*pid);
    }
    self.save_to_disk().await;
    let _ = app.emit("video-download:tasks-changed", ());
  }

  /// 重试所有失败/取消/暂停的任务
  pub async fn retry_all<R: Runtime>(&self, app: &tauri::AppHandle<R>) {
    let has_retry = {
      let mut inner = self.inner.lock().await;
      let mut count = 0;
      for task in inner.tasks.values_mut() {
        if matches!(
          task.status,
          DownloadStatus::Error | DownloadStatus::Cancelled | DownloadStatus::Paused
        ) {
          task.status = DownloadStatus::Waiting;
          task.error_msg = None;
          task.progress = 0.0;
          task.finished_at = None;
          count += 1;
        }
      }
      count > 0
    };
    if has_retry {
      self.save_to_disk().await;
      let _ = app.emit("video-download:tasks-changed", ());
      self.try_start_next(app).await;
    }
  }

  /// 删除所有任务
  pub async fn delete_all<R: Runtime>(&self, app: &tauri::AppHandle<R>) {
    let pids: Vec<u32> = {
      let mut inner = self.inner.lock().await;
      let pids: Vec<u32> = inner.running_pids.drain().map(|(_, pid)| pid).collect();
      inner.tasks.clear();
      pids
    };
    for pid in &pids {
      kill_process(*pid);
    }
    self.save_to_disk().await;
    let _ = app.emit("video-download:tasks-changed", ());
  }

  /// 启动剪贴板监控（200ms 轮询，检测到视频 URL 自动添加任务）
  pub async fn start_clipboard_monitor<R: Runtime>(&self, app: tauri::AppHandle<R>) {
    if self.clipboard_monitor_running.load(Ordering::SeqCst) {
      log::info!("[clipboard_monitor] 已在运行，跳过启动");
      return;
    }

    // 先清理旧的 handle（如果之前没正确清理），用 spawn_blocking 避免阻塞 async runtime
    {
      let old_handle = self.clipboard_monitor_handle.lock().await.take();
      if let Some(old) = old_handle {
        // 旧线程应该在 stop 时已收到停止信号，join 应立即返回
        let _ = tokio::task::spawn_blocking(move || old.join()).await;
      }
    }

    self.clipboard_monitor_running.store(true, Ordering::SeqCst);
    log::info!("[clipboard_monitor] 启动剪贴板监控");

    let running = self.clipboard_monitor_running.clone();
    let app_clone = app.clone();

    let handle = std::thread::spawn(move || {
      let mut last_content: Option<String> = None;

      // 每次循环创建新的 Clipboard 实例，避免 Windows 剪贴板句柄失效
      let mut clipboard = match arboard::Clipboard::new() {
        Ok(c) => c,
        Err(e) => {
          log::error!("[clipboard_monitor] 初始化失败: {}", e);
          running.store(false, Ordering::SeqCst);
          return;
        }
      };

      // 初始读取一次作为基准，避免历史内容触发下载
      if let Ok(text) = clipboard.get_text() {
        let len = text.len();
        last_content = Some(text);
        log::info!("[clipboard_monitor] 初始基准已设置，内容长度: {}", len);
      } else {
        log::warn!("[clipboard_monitor] 初始读取剪贴板失败，将跳过第一次变化");
      }

      let mut fail_count = 0u32;

      loop {
        if !running.load(Ordering::SeqCst) {
          break;
        }

        std::thread::sleep(Duration::from_millis(200));

        if !running.load(Ordering::SeqCst) {
          break;
        }

        let text = match clipboard.get_text() {
          Ok(t) => t,
          Err(e) => {
            fail_count += 1;
            if fail_count % 50 == 1 {
              log::warn!(
                "[clipboard_monitor] 读取剪贴板失败({}次): {}",
                fail_count,
                e
              );
            }
            // 每 100 次失败重建 Clipboard 实例
            if fail_count.is_multiple_of(100) {
              log::info!("[clipboard_monitor] 重建 Clipboard 实例");
              clipboard = match arboard::Clipboard::new() {
                Ok(c) => c,
                Err(e) => {
                  log::error!("[clipboard_monitor] 重建失败: {}", e);
                  continue;
                }
              };
            }
            continue;
          }
        };
        fail_count = 0;

        // 内容没变化
        if Some(&text) == last_content.as_ref() {
          continue;
        }

        let prev = last_content.clone();
        last_content = Some(text.clone());

        log::info!(
          "[clipboard_monitor] 剪贴板内容变化: {} -> {}",
          prev.as_deref().map(|s| s.len()).unwrap_or(0),
          text.len()
        );

        if prev.is_none() {
          continue;
        }

        // 提取视频 URL
        let urls = extract_video_urls(&text);
        if urls.is_empty() {
          continue;
        }

        log::info!("[clipboard_monitor] 检测到 {} 个视频 URL", urls.len());

        // 检测到了新 URL，用 tauri 主 runtime 处理
        let running_check = running.clone();
        let app_for_inner = app_clone.clone();
        let urls_clone = urls.clone();

        tauri::async_runtime::spawn(async move {
          if !running_check.load(Ordering::SeqCst) {
            return;
          }

          let dl = get_downloader();
          for url in urls_clone {
            dl.add_task(url, &app_for_inner).await;
          }
        });
      }
      log::info!("[clipboard_monitor] 监控线程退出");
    });

    *self.clipboard_monitor_handle.lock().await = Some(handle);
  }

  /// 停止剪贴板监控（不阻塞 async runtime）
  pub async fn stop_clipboard_monitor(&self) {
    self
      .clipboard_monitor_running
      .store(false, Ordering::SeqCst);
    log::info!("[clipboard_monitor] 已设置停止标志");

    // 不在这里 join 线程，避免阻塞 tokio runtime
    // 旧线程会在下次 start_clipboard_monitor 时被清理
    // 线程会在 200ms 内检测到标志并退出
    log::info!("[clipboard_monitor] 停止信号已发送");
  }

  /// 检查剪贴板监控是否在运行
  pub fn is_clipboard_monitor_running(&self) -> bool {
    self.clipboard_monitor_running.load(Ordering::SeqCst)
  }

  /// 注册运行中的子进程 PID
  async fn register_pid(&self, task_id: &str, pid: u32) {
    let mut inner = self.inner.lock().await;
    inner.running_pids.insert(task_id.to_string(), pid);
  }

  /// 注销子进程 PID
  async fn unregister_pid(&self, task_id: &str) {
    let mut inner = self.inner.lock().await;
    inner.running_pids.remove(task_id);
  }

  /// 设置视频标题
  async fn set_task_title(&self, task_id: &str, title: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.title = Some(title);
    }
  }

  /// 设置视频分辨率
  async fn set_task_resolution(&self, task_id: &str, resolution: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.resolution = Some(resolution);
    }
  }

  /// 设置任务状态文本（解析阶段反馈）
  async fn set_task_status_text(&self, task_id: &str, text: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.status_text = Some(text);
    }
  }

  /// 设置 Cookie 来源描述（任务列表展示，随任务持久化，完成后仍可查看）
  async fn set_task_cookie_source(&self, task_id: &str, text: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.cookie_source = Some(text);
    }
  }

  /// 设置实际走的线路描述（任务列表展示，随任务持久化，完成后仍可查看）
  async fn set_task_proxy_route(&self, task_id: &str, text: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.proxy_route = Some(text);
    }
  }

  /// 设置 Cookie 提取失败的操作建议（任务失败红字下方独立展示）。同一任务
  /// 重试时会被新一轮提取覆盖更新。
  async fn set_task_advice(&self, task_id: &str, text: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.advice = Some(text);
    }
  }

  /// 标记任务来源（局域网下载站用）：add_task 后由 LAN 服务调用，"lan" =
  /// 局域网网页提交。标记随任务持久化，重启不丢。
  pub async fn set_task_source(&self, task_id: &str, source: &str) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.source = Some(source.to_string());
    }
    drop(inner);
    self.save_to_disk().await;
  }

  /// 设置下载时的播放/点赞/评论数（yt-dlp info，平台不提供时为 None 不覆盖）
  async fn set_task_video_stats(
    &self,
    task_id: &str,
    view_count: Option<u64>,
    like_count: Option<u64>,
    comment_count: Option<u64>,
  ) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      if view_count.is_some() {
        task.view_count = view_count;
      }
      if like_count.is_some() {
        task.like_count = like_count;
      }
      if comment_count.is_some() {
        task.comment_count = comment_count;
      }
    }
  }

  /// 更新任务进度
  async fn update_task_progress(
    &self,
    task_id: &str,
    progress: f64,
    speed_text: String,
    speed_bytes: u64,
    downloaded: u64,
    total: u64,
  ) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.progress = progress;
      task.speed_text = speed_text.clone();
      task.downloaded = downloaded;
      task.total = total;
      // 记录峰值速度
      if speed_bytes > 0 {
        let current_peak = parse_peak_speed_bytes(&task.peak_speed_text);
        if speed_bytes > current_peak {
          task.peak_speed_text = speed_text;
        }
      }
    }
  }

  /// 标记任务完成
  async fn set_task_completed(&self, task_id: &str) {
    {
      let mut inner = self.inner.lock().await;
      if let Some(task) = inner.tasks.get_mut(task_id) {
        task.status = DownloadStatus::Completed;
        task.progress = 100.0;
        task.finished_at = Some(now_secs());
        // 提取失败后裸跑成功的任务：操作建议已无意义，清掉避免误导
        task.advice = None;
      }
    }
    self.save_to_disk().await;
  }

  /// 标记任务错误
  async fn set_task_error(&self, task_id: &str, error: String) {
    {
      let mut inner = self.inner.lock().await;
      if let Some(task) = inner.tasks.get_mut(task_id) {
        task.status = DownloadStatus::Error;
        // 截断超长错误（yt-dlp 的 URL 级报错可达数千字符），避免撑爆任务卡片
        let truncated = if error.chars().count() > 300 {
          format!(
            "{}…（完整错误见下载日志）",
            error.chars().take(300).collect::<String>()
          )
        } else {
          error
        };
        task.error_msg = Some(truncated);
        task.finished_at = Some(now_secs());
      }
    }
    self.save_to_disk().await;
  }

  async fn set_task_filename(&self, task_id: &str, filename: String) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.filename = Some(filename);
    }
  }

  /// 设置任务总大小
  async fn set_task_total(&self, task_id: &str, total: u64) {
    let mut inner = self.inner.lock().await;
    if let Some(task) = inner.tasks.get_mut(task_id) {
      task.total = total;
      task.downloaded = total;
    }
  }

  /// 检查并启动下一个等待中的任务
  /// 每日 yt-dlp 升级检测：在真正启动下载任务（try_start_next）时触发。
  /// 触发条件 = 今天还没检测过（本地日期去重）。此刻 exe 尚未被下载进程
  /// 占用，Windows 上才能成功替换二进制。检测失败只记日志，不阻塞本次下载。
  /// `account_hint` = 即将启动任务的嗅探窗口归属账号：更新流量（GitHub）跟随
  /// 该账号的后台节点（2026-12-15 用户拍板），无节点/无账号上下文则直连。
  async fn daily_update_check_if_needed<R: Runtime>(
    &self,
    app: &tauri::AppHandle<R>,
    account_hint: Option<i64>,
  ) {
    let today = local_today();

    // 快速路径：今天已检测过（无锁读，几乎零开销）
    if let Some((day, _)) = read_update_check() {
      if day == today {
        return;
      }
    }

    let _guard = DAILY_UPDATE_LOCK.lock().await;
    // 双检：等锁期间可能已被其它启动路径检测完
    if let Some((day, _)) = read_update_check() {
      if day == today {
        return;
      }
    }

    // yt-dlp 未安装：首次安装走 download_yt_dlp 流程，这里跳过并记当天
    let yt_dlp_path = tools_dir().join(yt_dlp_filename());
    if !yt_dlp_path.exists() {
      log::info!("[video_download] 每日检测: yt-dlp 未安装，跳过");
      write_update_check(&today, now_secs());
      return;
    }

    log::info!("[video_download] 每日检测: 今天首次启动下载，自动检测 yt-dlp 更新");
    let _ = app.emit(
      "video-download:tool-update-status",
      serde_json::json!({ "status": "updating", "message": "每日自动检测 yt-dlp 更新..." }),
    );

    // 先落盘记录，即使本次失败今天也不再重复检测
    write_update_check(&today, now_secs());

    let mut tcmd = tokio::process::Command::new(&yt_dlp_path);
    tcmd
      .arg("-U")
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped());
    // GitHub 从国内直连极慢：触发任务归属账号有后台节点 → -U 走该节点；
    // 无节点 / 手填任务无账号上下文 → 直连（保持旧行为）
    match account_hint {
      Some(aid) => match cookie_account_proxy_url(aid).await {
        Some(purl) => {
          log::info!(
            "[video_download] 每日检测: yt-dlp -U 走账号 {} 节点 {}",
            aid,
            purl
          );
          tcmd.arg("--proxy").arg(&purl);
        }
        None => {
          log::info!(
            "[video_download] 每日检测: 账号 {} 无后台节点，yt-dlp -U 直连",
            aid
          );
        }
      },
      None => {
        log::info!("[video_download] 每日检测: 无账号上下文（手填任务），yt-dlp -U 直连");
      }
    }
    #[cfg(target_os = "windows")]
    {
      tcmd.creation_flags(0x08000000);
    }

    let outcome = tokio::time::timeout(std::time::Duration::from_secs(120), tcmd.output()).await;
    let message = match outcome {
      Ok(Ok(result)) => {
        let stdout = String::from_utf8_lossy(&result.stdout).to_string();
        let stderr = String::from_utf8_lossy(&result.stderr).to_string();
        let combined = format!("{}\n{}", stdout, stderr);
        if combined.contains("Updated yt-dlp") || combined.contains("Updated to version") {
          log::info!("[video_download] 每日检测: yt-dlp 已自动更新");
          "每日自动检测：yt-dlp 已自动更新到最新版".to_string()
        } else if combined.contains("is up to date") || combined.contains("Already up to date") {
          log::info!("[video_download] 每日检测: yt-dlp 已是最新版本");
          "每日自动检测：yt-dlp 已是最新版本".to_string()
        } else {
          // exe 被占用或网络异常等：只记日志不打扰
          log::warn!(
            "[video_download] 每日检测: yt-dlp -U 未成功: {}",
            combined.trim()
          );
          "每日自动检测：yt-dlp 检测未完成（详见日志）".to_string()
        }
      }
      Ok(Err(e)) => {
        log::warn!("[video_download] 每日检测: yt-dlp -U 执行失败: {}", e);
        "每日自动检测：yt-dlp 检测未完成（详见日志）".to_string()
      }
      Err(_) => {
        log::warn!("[video_download] 每日检测: yt-dlp -U 超时（120s）");
        "每日自动检测：yt-dlp 检测超时".to_string()
      }
    };

    let _ = app.emit(
      "video-download:tool-update-status",
      serde_json::json!({ "status": "done", "message": message }),
    );
  }

  pub async fn try_start_next<R: Runtime>(&self, app: &tauri::AppHandle<R>) {
    // 每天第一次真正启动下载时，自动检测 yt-dlp 升级（内部自带当日去重，
    // 已检测过时几乎零开销直接返回）。账号上下文 = 即将启动任务的嗅探窗口
    // 归属账号：更新流量（GitHub）跟随该账号的后台节点，无节点直连。
    let account_hint = {
      let inner = self.inner.lock().await;
      inner
        .tasks
        .values()
        .find(|t| t.status == DownloadStatus::Waiting)
        .and_then(|t| sniffer_window_account_id(t.sniffer_profile_id.as_deref()))
    };
    self.daily_update_check_if_needed(app, account_hint).await;

    let (yt_dlp, settings, task_id, task_url) = {
      let mut inner = self.inner.lock().await;

      let downloading_count = inner
        .tasks
        .values()
        .filter(|t| t.status == DownloadStatus::Downloading)
        .count();

      let max = inner.settings.max_concurrent;
      if max > 0 && downloading_count >= max as usize {
        return;
      }

      // 只找 waiting 状态的任务，paused 的任务不会自动重启（只能手动继续）
      let waiting = inner
        .tasks
        .values()
        .find(|t| t.status == DownloadStatus::Waiting)
        .map(|t| (t.id.clone(), t.url.clone()));

      let (task_id, task_url) = match waiting {
        Some(t) => t,
        None => return,
      };

      // 磁盘空间预检：空间不足时不启动下载，把该任务置为 Error，提示用户清理空间
      if !Self::disk_space_enough(&inner.settings.download_dir) {
        if let Some(task) = inner.tasks.get_mut(&task_id) {
          task.status = DownloadStatus::Error;
          task.error_msg = Some(
            "磁盘空间不足，无法开始下载：请先清理下载目录（或 C 盘）释放空间，然后重试该任务"
              .to_string(),
          );
          task.finished_at = Some(now_secs());
        }
        drop(inner);
        self.save_to_disk().await;
        app.emit("video-download:task-updated", &task_id).ok();
        return;
      }

      // 标记为 downloading
      if let Some(task) = inner.tasks.get_mut(&task_id) {
        task.status = DownloadStatus::Downloading;
        task.started_at = Some(now_secs());
      }

      // 通知前端状态变了
      let _ = app.emit("video-download:task-started", &task_id);

      (
        inner.yt_dlp_path.clone(),
        inner.settings.clone(),
        task_id,
        task_url,
      )
    };

    let yt_dlp = yt_dlp.unwrap_or_else(|| {
      let dir = tools_dir();
      let local = dir.join(yt_dlp_filename());
      if local.exists() {
        local
      } else {
        PathBuf::from("yt-dlp")
      }
    });
    let app_clone = app.clone();
    let self_arc = get_downloader().clone();
    let task_id_clone = task_id.clone();

    tauri::async_runtime::spawn(async move {
      let is_youtube = task_url.contains("youtube.com") || task_url.contains("youtu.be");
      // 失败重试次数走设置（2026-12-16 用户要求，默认 2）：总尝试 = 1 + 重试次数。
      // YouTube 策略阶梯（mweb/web_embedded/tv/web+mweb/web）按 attempt 序号取用，
      // 次数少了只是少试几个策略；旧逻辑 YouTube 6 次/其他 3 次写死，已废弃。
      let max_attempts = settings.max_retries.saturating_add(1).max(1);
      let mut last_error: Option<String> = None;
      let mut cookie_refreshed = false;
      // 任务日志路径：Cookie 提取各环节记录直接落盘到 download_<task>.log，
      // 与 run_single_download_inner 的提取/yt-dlp 日志合流成一份完整证据链
      let task_log_path = tools_dir()
        .join("logs")
        .join(format!("download_{}.log", task_id_clone));

      for attempt in 0..max_attempts {
        let force_cookie = if attempt > 0
          && settings.cookie_from_browser
          && !cookie_refreshed
          // YouTube：cookie 类错误（人机验证/登录态）→ 刷新 cookie 重试；
          // 非 YouTube：401 鉴权错误（网页源需登录态）→ 同样刷新当前
          // Cookie 源重试一次（不换源，重新实时导出最新登录态）。
          && (is_youtube && is_cookie_error(last_error.as_deref().unwrap_or(""))
            || (!is_youtube && is_auth_401_error(last_error.as_deref().unwrap_or(""))))
        {
          cookie_refreshed = true;
          true
        } else {
          false
        };

        if attempt > 0 {
          log::warn!(
            "[video_download] 第 {} 次重试: {} (策略: {})",
            attempt,
            task_url,
            if is_youtube {
              match attempt {
                1 => "mweb",
                2 => "web_embedded",
                3 => "tv",
                4 => "web+mweb",
                5 => "web",
                _ => "默认",
              }
            } else {
              "默认"
            }
          );
        }

        let result = run_single_download(
          &yt_dlp,
          &task_id_clone,
          &task_url,
          &settings,
          &self_arc,
          &app_clone,
          force_cookie,
          attempt,
        )
        .await;

        match result {
          Ok(()) => {
            last_error = None;
            break;
          }
          Err(e) => {
            // 检查是否被用户主动停止（暂停/取消）：进程被 kill 的非零退出码
            // 不是真实下载失败，保持用户操作的状态并跳出，不计错误不重试
            let user_stopped = {
              let inner = self_arc.inner.lock().await;
              inner
                .tasks
                .get(&task_id_clone)
                .map(|t| matches!(t.status, DownloadStatus::Paused | DownloadStatus::Cancelled))
                .unwrap_or(false)
            };
            if user_stopped {
              last_error = None;
              break;
            }

            // 网络瞬时故障（SSL 断连/连接重置/超时）：等几秒再重试，让故障
            // 窗口过去——代理出口被 CDN 短暂掐断（TikTok curl 35 大头）连续
            // 撞上时，立即重试只会连续失败；错开几秒成功率显著提升
            let is_transient_network_error = {
              let l = e.to_lowercase();
              (l.contains("curl:")
                && (l.contains("ssl")
                  || l.contains("connection")
                  || l.contains("(35)")
                  || l.contains("(28)")))
                || l.contains("connection reset")
                || l.contains("connection aborted")
                || l.contains("remote host closed")
                || l.contains("timed out")
                || l.contains("temporary failure")
            };
            if is_transient_network_error && attempt + 1 < max_attempts {
              let wait_secs = 5u64 + attempt as u64 * 5; // 5s/10s/15s 递增退避
              log::info!(
                "[video_download] 网络瞬时故障，等待 {wait_secs}s 后重试: {}",
                e.chars().take(120).collect::<String>()
              );
              self_arc
                .set_task_status_text(
                  &task_id_clone,
                  format!("网络波动，{} 秒后自动重试...", wait_secs),
                )
                .await;
              tokio::time::sleep(std::time::Duration::from_secs(wait_secs)).await;
            }

            last_error = Some(e);

            // 还有重试机会，提示用户
            if attempt + 1 < max_attempts {
              let retry_msg = format!("下载失败，正在第 {} 次重试...", attempt + 1);
              self_arc
                .set_task_status_text(&task_id_clone, retry_msg.clone())
                .await;
              let _ = app_clone.emit(
                "video-download:status",
                &serde_json::json!({
                  "taskId": task_id_clone,
                  "statusText": retry_msg,
                  "status": "downloading"
                }),
              );
            }
          }
        }
      }

      // ===== 任务失败汇总（2026-12-12）：整条链路收口 =====
      // 各环节的 ✗ 记录散在日志各处，这里把「重试了几轮、每轮错在哪、
      // Cookie 提取结果」汇总成一段，失败排查时看结尾即可，不用全文翻找。
      if let Some(err) = &last_error {
        let summary_err = err.chars().take(200).collect::<String>();
        let _ = std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(&task_log_path)
          .and_then(|mut f| {
            use std::io::Write;
            writeln!(f, "\n===== 任务失败汇总 =====")?;
            writeln!(f, "共尝试 {} 轮下载（YouTube 6 轮 / 其他 3 轮上限）", max_attempts)?;
            if cookie_refreshed {
              writeln!(f, "已触发过 Cookie 自动刷新重试（刷新后仍失败）")?;
            }
            writeln!(f, "最终错误: {summary_err}")?;
            writeln!(
              f,
              "Cookie 链排查顺序: ①本文件 [Cookie来源] 段（嗅探窗口直取结果） ②上文 yt-dlp 输出（真实报错）"
            )
          });
        log::warn!(
          "[video_download] 任务 {} 失败汇总已写入日志（{summary_err}）",
          task_id_clone
        );
      }

      // 注销 PID
      self_arc.unregister_pid(&task_id_clone).await;

      match last_error {
        None => {
          // 成功了（或者暂停/取消了都不算错误，不覆盖用户操作后的状态）
          let user_stopped = {
            let inner = self_arc.inner.lock().await;
            inner
              .tasks
              .get(&task_id_clone)
              .map(|t| matches!(t.status, DownloadStatus::Paused | DownloadStatus::Cancelled))
              .unwrap_or(false)
          };
          if !user_stopped {
            self_arc.set_task_completed(&task_id_clone).await;
            // 发送完整任务数据，前端直接更新
            let task_data = {
              let inner = self_arc.inner.lock().await;
              inner.tasks.get(&task_id_clone).cloned()
            };
            if let Some(task) = task_data {
              let _ = app_clone.emit("video-download:task-completed", &task);
            }
          }
        }
        Some(mut e) => {
          // 如果自动刷新 cookie 重试过还是失败，加上提示
          if cookie_refreshed {
            let lower_err = e.to_lowercase();
            let hint = if lower_err.contains("requested format is not available") {
              // 2026-12-11：该错误多为 Cookie 会话被 YouTube 降级（空格式集），
              // 提示换源而不是误导用户「没登录」
              "该 Cookie 会话已被 YouTube 限制（格式被撤下）：换一个已登录的账号窗口再试，或让当前账号重新登录刷新会话".to_string()
            } else if is_youtube {
              "请确认浏览器已登录 YouTube".to_string()
            } else {
              "网页源需要登录：请在该 Cookie 源账号的浏览器里重新登录视频来源网站后再试".to_string()
            };
            e = format!("{} (已自动刷新 Cookie 重试仍失败：{})", e, hint);
          }
          self_arc.set_task_error(&task_id_clone, e).await;
          let task_data = {
            let inner = self_arc.inner.lock().await;
            inner.tasks.get(&task_id_clone).cloned()
          };
          if let Some(task) = task_data {
            let _ = app_clone.emit("video-download:task-error", &task);
          }
        }
      }

      // 持久化
      self_arc.save_to_disk().await;

      // 通知启动下一个下载任务（通过事件打破递归 async fn 的 Send 推断循环）
      let _ = app_clone.emit("video-download:try-start-next", ());
    });
  }
}

/// 云端解析分享链接（bwbrowser_resolve.php）：解析逻辑集中在服务端，
/// 平台改版时改 PHP 即可，客户端不用发版。登录用户凭据做鉴权。
async fn resolve_share_url_via_cloud(
  share_url: &str,
  cookie_account_id: Option<i64>,
) -> Result<(String, Option<String>), String> {
  use crate::bwbrowser_cloud::BWBROWSER_AUTH;
  use crate::cloud_domain::BWBROWSER_API_URL;

  let Some((username, password)) = BWBROWSER_AUTH.get_credentials() else {
    return Err("未登录 BW Browser 账号，无法使用云端解析".to_string());
  };

  let mut form = format!(
    "action=resolve&username={}&password={}&url={}",
    crate::bwbrowser_cloud::urlencode(&username),
    crate::bwbrowser_cloud::urlencode(&password),
    crate::bwbrowser_cloud::urlencode(share_url),
  );
  // 指定账号 cookie 源（模式A）：服务端按归属校验后注入 playwright 会话
  if let Some(aid) = cookie_account_id {
    form.push_str(&format!("&account_id={aid}"));
  }

  let resolve_url = BWBROWSER_API_URL.replace("bwbrowser_sync.php", "bwbrowser_resolve.php");
  let resp = reqwest::Client::builder()
    .timeout(std::time::Duration::from_secs(40))
    .build()
    .map_err(|e| e.to_string())?
    .post(&resolve_url)
    .header("Content-Type", "application/x-www-form-urlencoded")
    .body(form)
    .send()
    .await
    .map_err(|e| format!("云端解析请求失败: {e}"))?;

  let status = resp.status();
  let body = resp.text().await.map_err(|e| e.to_string())?;
  let v: serde_json::Value =
    serde_json::from_str(&body).map_err(|_| format!("云端解析返回非 JSON（HTTP {status}）"))?;

  if v["success"].as_bool() != Some(true) {
    let msg = v["message"].as_str().unwrap_or("云端解析失败").to_string();
    return Err(msg);
  }
  let play_url = v["data"]["play_url"]
    .as_str()
    .ok_or("云端解析返回缺少 play_url")?
    .to_string();
  let title = v["data"]["title"].as_str().map(|s| s.to_string());
  log::info!(
    "[video_download] 云端解析成功: source={} url_len={}",
    v["data"]["source"].as_str().unwrap_or("?"),
    play_url.len()
  );
  Ok((play_url, title))
}

/// 运行单个 yt-dlp 下载
/// 解析红果短剧/漫剧分享页，返回 MP4 直链。
/// 已知入口（均重定向到同系分享页，移动端 UA 才返回含 play_url 的数据）：
///   - novelquickapp.com/s/xxx （短剧）
///   - kylin.hainanyuyue.com/s/xxx 等 hainanyuyue.com 域（漫剧，302 → hainanyuyue.com/share/...）
///
/// 数据载体两种格式：
///   - novelquickapp：React 流式块里 `&quot;play_url&quot;:&quot;...&quot;`（HTML 实体转义）
///   - hainanyuyue：`window._ROUTER_DATA = {...}` 里未转义 JSON `"play_url":"...\u002F..."`
///
/// 直链带签名有时效，拿到后立即下载。
/// wco.tv/wcostream 解析脚本（编译期嵌入）：curl_cffi 模拟 Chrome TLS 过
/// Cloudflare，四步链路拿真实 CDN mp4 直链。stdout 单行 JSON。
const WCO_RESOLVER_PY: &str = include_str!("wco_resolver.py");

/// wco 视频解析：本地托管 Python（faster-whisper 同环境）跑解析脚本，
/// 返回 (直链, 标题)。失败返回可读错误。
async fn resolve_wco_url(page_url: &str) -> Result<(String, String), String> {
  use tokio::io::AsyncWriteExt;

  let python = crate::ai_rewrite::local_python_path();
  let mut cmd = tokio::process::Command::new(&python);
  cmd
    .arg("-")
    .arg(page_url)
    .env("PYTHONIOENCODING", "utf-8")
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());

  let mut child = cmd.spawn().map_err(|e| {
    format!(
      "启动 Python（{python}）失败：{e}；解析 wco 需要 Python 环境（AI 洗稿本地转写已配置过）"
    )
  })?;
  if let Some(mut stdin) = child.stdin.take() {
    let _ = stdin.write_all(WCO_RESOLVER_PY.as_bytes()).await;
    drop(stdin);
  }
  let output = child
    .wait_with_output()
    .await
    .map_err(|e| format!("等待解析进程失败：{e}"))?;

  let stdout = String::from_utf8_lossy(&output.stdout);
  // 取最后一行 JSON（脚本只输出一行，防 stderr 混入）
  let line = stdout
    .lines()
    .rev()
    .find(|l| l.trim_start().starts_with('{'))
    .ok_or_else(|| format!("解析器无有效输出：{}", &stdout[..stdout.len().min(120)]))?;

  let v: serde_json::Value =
    serde_json::from_str(line).map_err(|e| format!("解析器输出异常：{e}"))?;
  if v["ok"].as_bool() != Some(true) {
    return Err(v["error"].as_str().unwrap_or("未知错误").to_string());
  }
  let url = v["url"]
    .as_str()
    .ok_or_else(|| "解析结果缺少 url".to_string())?
    .to_string();
  let title = v["title"].as_str().unwrap_or("wco_video").to_string();
  Ok((url, title))
}

async fn resolve_hongguo_share_url(share_url: &str) -> Result<String, String> {
  let resp = reqwest::Client::builder()
    .user_agent("Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Mobile Safari/537.36")
    .timeout(std::time::Duration::from_secs(30))
    .build()
    .map_err(|e| e.to_string())?
    .get(share_url)
    .send()
    .await
    .map_err(|e| format!("请求分享页失败: {e}"))?;

  if !resp.status().is_success() {
    return Err(format!("分享页返回 HTTP {}", resp.status()));
  }
  let html = resp.text().await.map_err(|e| e.to_string())?;
  log::info!("[video_download] 红果分享页抓取完成: {} bytes", html.len());

  // 两种转义格式都尝试；取第一个 http 开头的直链
  for m in PLAY_URL_RES.iter().flat_map(|re| re.captures_iter(&html)) {
    let raw = m.get(1).map(|g| g.as_str()).unwrap_or("");
    let url = raw
      .replace("&amp;", "&")
      .replace("\\u002F", "/")
      .replace("\\/", "/");
    if url.starts_with("http") {
      return Ok(url);
    }
  }
  Err("页面中没有找到视频直链（可能分享已过期）".to_string())
}

static PLAY_URL_RES: [once_cell::sync::Lazy<regex_lite::Regex>; 2] = [
  // 格式 1：HTML 实体转义（novelquickapp React 流式块）
  once_cell::sync::Lazy::new(|| {
    regex_lite::Regex::new("&quot;play_url&quot;:&quot;(.*?)&quot;").expect("valid regex")
  }),
  // 格式 2：未转义 JSON，值里用 \u002F 表示斜杠（hainanyuyue _ROUTER_DATA）
  once_cell::sync::Lazy::new(|| {
    regex_lite::Regex::new(r#""play_url"\s*:\s*"([^"]+)""#).expect("valid regex")
  }),
];

async fn run_single_download<R: Runtime>(
  yt_dlp: &PathBuf,
  task_id: &str,
  url: &str,
  settings: &DownloadSettings,
  dl: &VideoDownloader,
  app: &tauri::AppHandle<R>,
  force_refresh_cookie: bool,
  attempt: u32,
) -> Result<(), String> {
  run_single_download_inner(
    yt_dlp,
    task_id,
    url,
    settings,
    dl,
    app,
    force_refresh_cookie,
    attempt,
  )
  .await
}

#[allow(clippy::too_many_arguments)]
async fn run_single_download_inner<R: Runtime>(
  yt_dlp: &PathBuf,
  task_id: &str,
  url: &str,
  settings: &DownloadSettings,
  dl: &VideoDownloader,
  app: &tauri::AppHandle<R>,
  force_refresh_cookie: bool,
  attempt: u32,
) -> Result<(), String> {
  // 最先创建日志文件，确保任何阶段都有迹可循。
  // **追加模式（2026-12-12）**：重试都往同一文件追加，保留每一轮的「嗅探
  // 直取结果 → yt-dlp 报错」完整证据链——旧的 fs::write 覆盖会让第 2 次
  // 重试把第 1 次的记录全部抹掉，失败排查时只能看到最后一轮。
  let log_dir = tools_dir().join("logs");
  let _ = std::fs::create_dir_all(&log_dir);
  let log_path = log_dir.join(format!("download_{}.log", task_id));
  let start_time = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
  let start_instant = std::time::Instant::now();
  let attempt_header = if attempt > 0 {
    format!(
      "\n[{}] === 第 {} 次重试（策略: {}） ===\n",
      start_time,
      attempt,
      if url.contains("youtube.com") || url.contains("youtu.be") {
        match attempt {
          1 => "mweb",
          2 => "web_embedded",
          3 => "tv",
          4 => "web+mweb",
          5 => "web",
          _ => "默认",
        }
      } else {
        "默认"
      }
    )
  } else {
    format!("[{}] 任务启动\nURL: {}\n", start_time, url)
  };
  let _ = std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&log_path)
    .and_then(|mut f| {
      use std::io::Write;
      f.write_all(attempt_header.as_bytes())
    });

  let output_dir = if settings.download_dir.is_empty() {
    default_download_dir()
  } else {
    PathBuf::from(&settings.download_dir)
  };

  // 确保目录存在
  let _ = std::fs::create_dir_all(&output_dir);

  // 阶段 1：正在准备
  dl.set_task_status_text(task_id, "正在准备下载...".to_string())
    .await;
  let _ = app.emit(
    "video-download:status",
    &serde_json::json!({
      "taskId": task_id,
      "statusText": "正在准备下载...",
      "status": "downloading"
    }),
  );

  // 临时信息文件（yt-dlp 把标题/分辨率等信息写入这里，避免和 stdout 的进度输出混在一起）
  let info_file = tools_dir().join(format!("info_{}.txt", task_id));
  let _ = std::fs::remove_file(&info_file); // 清理旧文件

  let mut args: Vec<String> = vec![
    "--no-playlist".to_string(),
    "--geo-bypass".to_string(),
    "--newline".to_string(), // 强制进度输出用换行符，方便逐行读取
    "--concurrent-fragments".to_string(),
    "4".to_string(),
    "--retries".to_string(),
    "10".to_string(),
    "--fragment-retries".to_string(),
    "10".to_string(),
    "--extractor-retries".to_string(),
    "3".to_string(),
    "--file-access-retries".to_string(),
    "3".to_string(),
    "--socket-timeout".to_string(),
    "30".to_string(),
    "--merge-output-format".to_string(),
    "mp4".to_string(),
    "--windows-filenames".to_string(),
    "--format-sort".to_string(),
    "res,fps,hdr:12,vcodec,acodec,br".to_string(),
    "--format-sort-force".to_string(),
    "--add-header".to_string(),
    "User-Agent:Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_string(),
    "--add-header".to_string(),
    "Accept-Language:zh-CN,zh;q=0.9,en;q=0.8".to_string(),
    "-P".to_string(),
    output_dir.to_string_lossy().to_string(),
    // 把视频信息写入文件，避免和 stdout 进度输出混在一起
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_TITLE:%(title)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_RESOLUTION:%(resolution)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_UPLOADER:%(uploader|Unknown)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_THUMBNAIL:%(thumbnail)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_VIEW_COUNT:%(view_count|NA)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_LIKE_COUNT:%(like_count|NA)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_COMMENT_COUNT:%(comment_count|NA)s".to_string(),
    info_file.to_string_lossy().to_string(),
    "--print-to-file".to_string(),
    "before_dl:BW_INFO_UPLOAD_DATE:%(upload_date|NA)s".to_string(),
    info_file.to_string_lossy().to_string(),
  ];

  // 分享链接（yt-dlp 无提取器的平台）：先经云端解析出直链再下载。
  // 是否支持由云端路由判断（支持红果系/腾讯火龙漫剧等），客户端不再维护
  // 平台域名清单——云端加了新平台，客户端无需发版。本地兜底只覆盖红果系。
  let is_hongguo = url.contains("novelquickapp.com/s/")
    || url.contains("hainanyuyue.com/s/")
    || url.contains("hainanyuyue.com/share/");
  // wco.tv / wcostream 系列：Cloudflare + 自研混淆，yt-dlp 过不了；
  // 走本地 Python 解析器（curl_cffi 模拟 Chrome TLS）拿真实 CDN 直链
  let is_wco = url.contains("wco.tv/")
    || url.contains("wcostream.")
    || url.contains("wcofun.")
    || url.contains("wcostream.org/");
  // 云端候选：红果系 + 已接入云端的其他平台（qq.com 漫剧分享页）
  let is_cloud_candidate = is_hongguo
    || (url.contains("qq.com/") && (url.contains("/kairos/share/") || url.contains("manju")));
  let mut hongguo_fixed_name: Option<String> = None;
  let url: String = if is_wco {
    // wco 系列：本地 Python 解析器（curl_cffi 模拟 Chrome TLS 过 Cloudflare）。
    // 直链有时效且绑定会话，解析后立即下载，不能当作普通 URL 复用。
    dl.set_task_status_text(task_id, "解析 wco 视频源...".to_string())
      .await;
    match resolve_wco_url(url).await {
      Ok((direct, title)) => {
        log::info!("[video_download] wco 解析成功（title={title:?}）");
        dl.set_task_status_text(task_id, "解析成功，开始下载...".to_string())
          .await;
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let base = title
          .trim()
          .chars()
          .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
              '_'
            } else {
              c
            }
          })
          .collect::<String>();
        hongguo_fixed_name = Some(format!("{}_{}.%(ext)s", base, stamp));
        direct
      }
      Err(e) => {
        log::warn!("[video_download] wco 解析失败: {e}");
        return Err(format!("wco 视频解析失败：{e}"));
      }
    }
  } else if is_cloud_candidate {
    dl.set_task_status_text(task_id, "解析分享链接...".to_string())
      .await;
    // 云端优先：解析逻辑在服务端，平台改版不用发客户端；失败回退本地解析
    let resolved = match resolve_share_url_via_cloud(url, None).await {
      Ok((direct, cloud_title)) => {
        log::info!("[video_download] 云端解析成功（title={cloud_title:?}）");
        Ok((direct, cloud_title))
      }
      Err(cloud_err) => {
        // 本地兜底只有红果系解析；其他平台（如腾讯漫剧）没有本地实现，
        // 直接把云端错误透传，避免产生误导性的 yt-dlp Unsupported URL
        if !is_hongguo {
          return Err(format!("云端解析失败：{cloud_err}"));
        }
        log::warn!("[video_download] 云端解析失败，回退本地解析: {cloud_err}");
        dl.set_task_status_text(task_id, "云端解析不可用，使用本地解析...".to_string())
          .await;
        resolve_hongguo_share_url(url).await.map(|d| (d, None))
      }
    };
    match resolved {
      Ok((direct, cloud_title)) => {
        log::info!(
          "[video_download] 分享链接解析成功: {} -> direct ({} bytes)",
          url,
          direct.len()
        );
        dl.set_task_status_text(task_id, "解析成功，开始下载...".to_string())
          .await;
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        // 有云端标题用标题做文件名（云端能拿到时更友好），否则退回 URL 主干
        let base = cloud_title
          .filter(|t| !t.trim().is_empty())
          .map(|t| {
            t.trim()
              .chars()
              .map(|c| {
                if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                  '_'
                } else {
                  c
                }
              })
              .collect::<String>()
          })
          .unwrap_or_else(|| {
            std::path::Path::new(url)
              .file_stem()
              .map(|n| n.to_string_lossy().to_string())
              .unwrap_or_else(|| "hongguo".to_string())
              .split(['?', '&'])
              .next()
              .unwrap_or("hongguo")
              .to_string()
          });
        hongguo_fixed_name = Some(format!("{}_{}.%(ext)s", base, stamp));
        direct
      }
      Err(e) => {
        log::warn!("[video_download] 分享链接解析失败: {e}");
        return Err(format!("短剧链接解析失败：{e}"));
      }
    }
  } else {
    url.to_string()
  };
  let url: &str = url.as_str();

  // 输出文件名：红果直链无标题，URL 尾巴含非法字符，必须用固定名
  args.push("-o".to_string());
  args.push(hongguo_fixed_name.unwrap_or_else(|| {
    // index.m3u8 这类无元数据直链：不同视频 %(title)s/%(id)s 恒相同
    // （都是 "index"），同名文件互相覆盖 → 用 平台名_时间戳 保证唯一
    if bare_stream_needs_timestamp_name(url) {
      let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
      format!("{}_{}.%(ext)s", bare_stream_platform_label(url), stamp)
    } else {
      build_filename_template(settings)
    }
  }));

  // 代理：显式选择时立即解析；跟随模式推迟到 Cookie 提取之后 —— 跟随
  // 「实际导出成功 Cookie 的账号」，保证下载 IP 与 Cookie 会话同源，
  // 避免 YouTube 因 IP 与会话不匹配触发人机验证（旧实现跟随手动指定的
  // 账号，可能与实际提供 Cookie 的账号脱节）。
  let is_follow_mode =
    settings.proxy_id.is_none() || settings.proxy_id.as_deref() == Some("follow");
  let effective_proxy = if is_follow_mode {
    None
  } else {
    effective_proxy_url(settings, None).await
  };
  if let Some(proxy_url) = effective_proxy.clone() {
    args.push("--proxy".to_string());
    args.push(proxy_url);
  }

  // 任务线路（非跟随模式）：显式选代理=脱敏后的代理地址；直连=直连
  if !is_follow_mode {
    let route = match &effective_proxy {
      Some(url) => proxy_url_to_route_display(Some(url.as_str())),
      None => proxy_url_to_route_display(None), // 显式直连 / 本地代理失效回落
    };
    dl.set_task_proxy_route(task_id, route.clone()).await;
    let _ = app.emit(
      "video-download:status",
      &serde_json::json!({
        "taskId": task_id,
        "status": "downloading",
        "proxyRoute": route
      }),
    );
  }

  // 代理信息 + 完整命令 写入日志
  let proxy_info = match effective_proxy {
    Some(url) => format!("代理: {}\n", url),
    None => {
      if is_follow_mode {
        "代理: 跟随模式（将在 Cookie 提取后按实际提供 Cookie 的账号解析）\n".to_string()
      } else {
        "代理: 直连（不使用代理）\n".to_string()
      }
    }
  };
  let log_content = format!(
    "[{}] 开始下载\n{}\n命令: {} {}\n\n",
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
    proxy_info,
    yt_dlp.to_string_lossy(),
    args.join(" ")
  );
  let _ = std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&log_path)
    .and_then(|mut f| {
      use std::io::Write;
      f.write_all(log_content.as_bytes())
    });

  // 分辨率
  if settings.max_height > 0 {
    args.push("-f".to_string());
    args.push(format!(
      "bv*[height<={}]+ba/b[height<={}]/best[height<={}]",
      settings.max_height, settings.max_height, settings.max_height
    ));
  } else {
    args.push("-f".to_string());
    args.push("bv*+ba/bestvideo+bestaudio/best".to_string());
  }

  // YouTube 专用 header + player_client（根据重试次数换策略）
  let is_youtube = url.contains("youtube.com") || url.contains("youtu.be");
  let is_douyin = is_douyin_url(url);
  if is_youtube {
    args.push("--add-header".to_string());
    args.push("Referer:https://www.youtube.com/".to_string());
    args.push("--add-header".to_string());
    args.push("Origin:https://www.youtube.com".to_string());

    // n-challenge JS 运行时（QuickJS）：显式传路径，不依赖用户机 PATH 里有没有
    // deno/node（用户机不可能装）。缺失时 challenge 解不了 → 只返回图片格式 →
    //「Requested format is not available」（2026-12-11 用户机日志定位的根因）。
    if let Some((rt, rp)) = ensure_js_runtime(app).await {
      args.push("--js-runtimes".to_string());
      args.push(format!("{rt}:{}", rp.display()));
    }

    // attempt 0: 默认（不传 player_client，让 yt-dlp 自己选）
    // 2026-12-11 实测（yt-dlp 2026.12.06，带登录 Cookie）：
    //   mweb ✓ / web_embedded ✓ / tv 时好时坏（报「页面需刷新」）/ web、web+mweb
    //   触发 yt-dlp 内部 bug（new_player_ytcfg）→ 把实测能出的 client 放前面，
    //   必挂的 web 系列放最后兜底
    // attempt 1: mweb
    // attempt 2: web_embedded
    // attempt 3: tv
    // attempt 4: web + mweb
    // attempt 5: web
    let player_clients = match attempt {
      1 => "mweb",
      2 => "web_embedded",
      3 => "tv",
      4 => "web,mweb",
      5 => "web",
      _ => "",
    };
    if !player_clients.is_empty() {
      args.push("--extractor-args".to_string());
      args.push(format!("youtube:player_client={}", player_clients));
    }
  }

  // 抖音：重试时降级格式 + 设置 Referer（借鉴爆文库）
  if is_douyin && attempt > 0 {
    // 降级为 best/bv*+ba
    if let Some(f_idx) = args.iter().position(|a| a == "-f") {
      args[f_idx + 1] = "best/bv*+ba".to_string();
    }
    args.push("--add-header".to_string());
    args.push("Referer:https://www.douyin.com/".to_string());
  }

  // 抖音：加载签名插件（官方提取器缺少 x-secsdk-web-signature，固定 403）
  if is_douyin {
    match ensure_douyin_plugin() {
      Ok(dir) => {
        args.push("--plugin-dirs".to_string());
        args.push(dir.to_string_lossy().to_string());
      }
      Err(e) => log::warn!("[video_download] 抖音签名插件准备失败: {}", e),
    }
  }

  // ffmpeg 路径
  let ffmpeg_path = tools_dir().join(ffmpeg_filename());
  if ffmpeg_path.exists() {
    args.push("--ffmpeg-location".to_string());
    args.push(ffmpeg_path.to_string_lossy().to_string());
  }

  // 下载封面（2026-12-02 可选开关）：封面与视频同名放同一目录；
  // 有 ffmpeg 时统一转 jpg（YouTube 默认 webp）。无 ffmpeg 时保留原始格式。
  if settings.download_thumbnail {
    args.push("--write-thumbnail".to_string());
    if ffmpeg_path.exists() {
      args.push("--convert-thumbnails".to_string());
      args.push("jpg".to_string());
    }
  }

  // cookie - 从浏览器导出
  let mut cookie_error: Option<String> = None;
  // 实际导出成功 Cookie 的账号（None = VPS 老链路），供代理跟随使用
  let mut cookie_provider: Option<i64> = None;
  let is_tiktok = url.contains("tiktok.com");
  // 嗅探来源窗口身份：点哪个窗口的下载按钮，就用哪个窗口的 Cookie。
  // 放在外层作用域：代理跟随（下方跟随模式块）不依赖 Cookie 提取开关/成败
  let sniffer_profile_id = {
    let inner = dl.inner.lock().await;
    inner
      .tasks
      .get(task_id)
      .and_then(|t| t.sniffer_profile_id.clone())
  };
  // 窗口归属账号：代理跟随用，不依赖 Cookie 提取成败
  let sniffer_account_id = sniffer_window_account_id(sniffer_profile_id.as_deref());
  // TikTok 有专用 API 提取器，不需要 cookie
  // 抖音的访客 cookie 与请求签名都由插件自行注册，跳过浏览器 cookie 导出：
  // 等待 CDP 必然超时（浏览器运行时独占 Cookie 库），而过期的 cookie 文件
  // 会让接口只返回带水印的低清格式。
  // 手填/批量任务也走提取：无嗅探窗口身份时，提取函数内部会从「开了视频
  // 嗅探的账号」本地 profile 读取（2026-12-14 21:26 用户拍板恢复）。
  if settings.cookie_from_browser && !is_tiktok && !is_douyin {
    dl.set_task_status_text(task_id, "正在提取浏览器 Cookie...".to_string())
      .await;
    let _ = app.emit(
      "video-download:status",
      &serde_json::json!({
        "taskId": task_id,
        "statusText": "正在提取浏览器 Cookie...",
        "status": "downloading"
      }),
    );
    match export_vps_cookies_to_file(
      force_refresh_cookie,
      dl,
      app,
      Some(url),
      Some(&log_path),
      sniffer_profile_id.as_deref(),
      Some(task_id),
    )
    .await
    {
      Ok(outcome) => {
        cookie_provider = outcome.provider;
        let cookie_file = outcome.path;
        // 检查 cookie 文件是否包含对应平台的 cookie
        let cookie_content = std::fs::read_to_string(&cookie_file).unwrap_or_default();
        let lower_url = url.to_lowercase();
        let needs_douyin = is_douyin_url(&lower_url);
        let needs_tiktok = lower_url.contains("tiktok.com");
        let needs_bilibili = lower_url.contains("bilibili.com") || lower_url.contains("b23.tv");
        let needs_youtube = lower_url.contains("youtube.com") || lower_url.contains("youtu.be");

        let has_platform_cookie = (needs_douyin
          && cookie_content.to_lowercase().contains("douyin.com"))
          || (needs_tiktok && cookie_content.to_lowercase().contains("tiktok.com"))
          // bilibili 与提取链 platform_check 同规则：必须有 SESSDATA 登录会话，
          // 游客 Cookie（bilibili.com 域但无登录态）不算数——否则 YouTube 窗口
          // 的杂烩导出会被误判为有效来源（2026-12-06 实测踩坑）
          || (needs_bilibili
            && cookie_content.to_lowercase().contains("bilibili.com")
            && cookie_content.to_lowercase().contains("sessdata"))
          || (needs_youtube
            && (cookie_content.to_lowercase().contains("youtube.com")
              || cookie_content.to_lowercase().contains("google.com")))
          || (!needs_douyin && !needs_tiktok && !needs_bilibili && !needs_youtube);

        // YouTube 登录态检查：只有 VISITOR_INFO1_LIVE/PREF 这类游客 cookie
        // 而没有 SID/__Secure-1PSID/SAPISID 登录会话时（窗口只是匿名浏览过
        // YouTube，从未登录），YouTube 会对可疑 IP 触发
        // "Sign in to confirm you're not a bot" —— 提前把根因告诉用户
        let has_youtube_login = {
          let lower_cookie = cookie_content.to_lowercase();
          lower_cookie.contains("psid") || lower_cookie.contains("sapisid")
        };

        if has_platform_cookie {
          log::info!(
            "[video_download] 使用浏览器 cookie: {}",
            cookie_file.display()
          );
          args.push("--cookies".to_string());
          args.push(cookie_file.to_string_lossy().to_string());
          // 来源描述挂到任务上：下载列表/任务详情可见「Cookie 来自哪个窗口」
          let cookie_source_text = if needs_youtube && !has_youtube_login {
            format!(
              "Cookie 来自 {}（未登录 YouTube，仅游客 Cookie）",
              outcome.source_desc
            )
          } else {
            format!("Cookie 来自 {}", outcome.source_desc)
          };
          dl.set_task_cookie_source(task_id, cookie_source_text.clone())
            .await;
          let cookie_status_text = if needs_youtube && !has_youtube_login {
            // 游客 cookie 仍传给 yt-dlp（聊胜于无），但明确提示可能被风控
            log::warn!(
            "[video_download] Cookie 文件有 youtube.com 域但无登录会话（SID/PSID/SAPISID 缺失），Cookie 源窗口未登录 YouTube"
          );
            "Cookie 源窗口未登录 YouTube（仅游客 Cookie），易触发人机验证...".to_string()
          } else {
            "Cookie 提取完成，正在启动下载...".to_string()
          };
          dl.set_task_status_text(task_id, cookie_status_text.clone())
            .await;
          let _ = app.emit(
            "video-download:status",
            &serde_json::json!({
              "taskId": task_id,
              "statusText": cookie_status_text,
              "status": "downloading",
              "cookieSource": cookie_source_text
            }),
          );
        } else {
          log::info!(
          "[video_download] Cookie 文件无对应平台 cookie，跳过 --cookies，让 yt-dlp 自行获取访客 cookie"
        );
          let no_platform_text =
            format!("Cookie 来自 {}（无平台 Cookie，访客）", outcome.source_desc);
          dl.set_task_cookie_source(task_id, no_platform_text.clone())
            .await;
          dl.set_task_status_text(task_id, "无平台 Cookie，yt-dlp 自动获取...".to_string())
            .await;
          let _ = app.emit(
            "video-download:status",
            &serde_json::json!({
              "taskId": task_id,
              "statusText": "无平台 Cookie，yt-dlp 自动获取...",
              "status": "downloading",
              "cookieSource": no_platform_text
            }),
          );
        }
      }
      Err(e) => {
        // 嗅探窗口直取失败（含无窗口身份）：不再有候选链/共享池兜底。
        // 游客 Cookie 提示类失败继续裸跑（yt-dlp 自取访客 cookie），
        // 其余失败同样继续——yt-dlp 报错信息会带出真实原因。
        log::warn!("[video_download] Cookie 导出失败: {}", e);
        cookie_error = Some(e);
        dl.set_task_cookie_source(task_id, "Cookie 提取失败".to_string())
          .await;
        dl.set_task_status_text(task_id, "Cookie 提取失败，继续下载...".to_string())
          .await;
        let _ = app.emit(
          "video-download:status",
          &serde_json::json!({
            "taskId": task_id,
            "statusText": "Cookie 提取失败，继续下载...",
            "status": "downloading",
            "cookieSource": "Cookie 提取失败"
          }),
        );
      }
    }
  }

  // 跟随模式：按「嗅探来源窗口归属账号」解析下载代理——优先 Cookie 实际
  // 提供账号；提取失败/未识别时仍按窗口身份解析（2026-12-14：跟随嗅探
  // 窗口不再依赖 Cookie 提取成败，保证下载 IP 与窗口账号节点同源）
  if is_follow_mode {
    let follow_aid = cookie_provider.or(sniffer_account_id);
    if follow_aid != cookie_provider {
      log::info!(
        "[video_download] Cookie 提取未识别归属账号，按嗅探来源窗口解析跟随账号 id={follow_aid:?}"
      );
    }
    let follow_proxy = effective_proxy_url(settings, follow_aid).await;
    match follow_proxy {
      Some(proxy_url) => {
        // 任务线路（跟随模式且成功解析到代理）：标注跟随的账号 + 脱敏地址。
        // 必须在 args.push(proxy_url) 之前计算（proxy_url 随后被 move 进 args）
        let account_route = match follow_aid {
          Some(aid) => format!(
            "跟随账号 {aid} 节点：{}",
            proxy_url_to_route_display(Some(proxy_url.as_str()))
          ),
          None => proxy_url_to_route_display(Some(proxy_url.as_str())),
        };
        args.push("--proxy".to_string());
        let line = format!("代理（跟随实际 Cookie 源账号）: {}\n", proxy_url);
        let _ = std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(&log_path)
          .and_then(|mut f| {
            use std::io::Write;
            f.write_all(line.as_bytes())
          });
        args.push(proxy_url);
        dl.set_task_proxy_route(task_id, account_route.clone())
          .await;
        let _ = app.emit(
          "video-download:status",
          &serde_json::json!({
            "taskId": task_id,
            "status": "downloading",
            "proxyRoute": account_route
          }),
        );
      }
      None => {
        let line = "代理（跟随模式）: Cookie 提供账号节点不可用/转代理失败 → 直连\n".to_string();
        let _ = std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(&log_path)
          .and_then(|mut f| {
            use std::io::Write;
            f.write_all(line.as_bytes())
          });
        // 任务线路（跟随模式但无可跟随节点）→ 直连
        let direct_route = proxy_url_to_route_display(None);
        dl.set_task_proxy_route(task_id, direct_route.clone()).await;
        let _ = app.emit(
          "video-download:status",
          &serde_json::json!({
            "taskId": task_id,
            "status": "downloading",
            "proxyRoute": direct_route
          }),
        );
      }
    }
  }

  args.push(url.to_string());

  // 记录完整命令到日志（所有参数加完之后）
  let _ = std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&log_path)
    .and_then(|mut f| {
      use std::io::Write;
      writeln!(
        f,
        "完整命令: {} {}\n",
        yt_dlp.to_string_lossy(),
        args.join(" ")
      )
    });

  if let Some(ce) = &cookie_error {
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&log_path)
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(f, "Cookie 状态: {}", ce)
      });
  }

  log::info!(
    "[video_download] 启动下载: {} (yt-dlp: {})",
    url,
    yt_dlp.display()
  );

  // 诊断：先把路径信息写到日志
  {
    let exists = yt_dlp.exists();
    let args_str = args.join(" ");
    let prelude_ms = start_instant.elapsed().as_millis();
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&log_path)
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(f, "\n[诊断] yt-dlp 路径: {}", yt_dlp.display())?;
        writeln!(f, "[诊断] 文件是否存在: {}", exists)?;
        writeln!(f, "[诊断] 完整命令: {} {}", yt_dlp.display(), args_str)?;
        writeln!(
          f,
          "[诊断] 准备 spawn 进程...（任务启动→spawn 前耗时 {prelude_ms}ms）"
        )?;
        Ok(())
      });
  }

  // 阶段 3：正在启动 yt-dlp
  dl.set_task_status_text(task_id, "正在启动下载器...".to_string())
    .await;
  let _ = app.emit(
    "video-download:status",
    &serde_json::json!({
      "taskId": task_id,
      "statusText": "正在启动下载器...",
      "status": "downloading"
    }),
  );

  // 抖音与其他平台统一走 yt-dlp CLI；抖音请求签名由上面的插件补上
  let mut yt_cmd = {
    let mut cmd = std::process::Command::new(yt_dlp);
    cmd
      .args(args)
      .env("PYTHONIOENCODING", "utf-8")
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped());
    #[cfg(target_os = "windows")]
    {
      use std::os::windows::process::CommandExt;
      cmd.creation_flags(0x08000000);
    }
    cmd
  };
  // 记录下载开始时刻：兜底挑文件时只认本任务期间新出现/改动的文件，
  // 防止把目录里以前任务的旧视频当成本次下载的结果。
  let download_started = std::time::SystemTime::now() - std::time::Duration::from_secs(5);
  let mut child = match yt_cmd.spawn() {
    Ok(c) => c,
    Err(e) => {
      let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .and_then(|mut f| {
          use std::io::Write;
          writeln!(f, "[诊断] spawn 失败: {}", e)?;
          Ok(())
        });
      return Err(format!("启动 yt-dlp 失败: {}", e));
    }
  };

  // 注册 PID，用于暂停/取消时 kill
  let pid = child.id();
  dl.register_pid(task_id, pid).await;

  // 写启动日志
  let _ = std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&log_path)
    .and_then(|mut f| {
      use std::io::Write;
      writeln!(f, "[诊断] 进程已启动，PID: {}", pid)?;
      writeln!(f, "[诊断] 等待进程完成 (wait_with_output)...")?;
      Ok(())
    });

  // 实时读取输出：两个线程分别读 stdout/stderr，通过 channel 发回
  use std::io::{BufRead, BufReader};

  let child_stdout = child.stdout.take().expect("stdout not piped");
  let child_stderr = child.stderr.take().expect("stderr not piped");

  let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<(String, String)>();

  // stdout 读取线程
  let tx_out = line_tx.clone();
  let log_path_out = log_path.clone();
  std::thread::spawn(move || {
    let mut reader = BufReader::new(child_stdout);
    let mut total_bytes: usize = 0;
    let mut line_count: usize = 0;
    let mut buf: Vec<u8> = Vec::new();
    loop {
      buf.clear();
      match reader.read_until(b'\n', &mut buf) {
        Ok(0) => break, // EOF
        Ok(n) => {
          total_bytes += n;
          // 去掉末尾的 \n 和 \r
          while buf.ends_with(b"\n") || buf.ends_with(b"\r") {
            buf.pop();
          }
          let line = String::from_utf8_lossy(&buf).to_string();
          if !line.is_empty() {
            line_count += 1;
            let _ = tx_out.send((line, "stdout".to_string()));
          }
        }
        Err(e) => {
          let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path_out)
            .and_then(|mut f| {
              use std::io::Write;
              writeln!(f, "[诊断] stdout 读取错误: {}", e)?;
              Ok(())
            });
          break;
        }
      }
    }
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&log_path_out)
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(
          f,
          "[诊断] stdout 线程结束，共 {} 行，{} 字节",
          line_count, total_bytes
        )?;
        Ok(())
      });
  });

  // stderr 读取线程
  let tx_err = line_tx.clone();
  let log_path_err = log_path.clone();
  std::thread::spawn(move || {
    let mut reader = BufReader::new(child_stderr);
    let mut total_bytes: usize = 0;
    let mut line_count: usize = 0;
    let mut buf: Vec<u8> = Vec::new();
    loop {
      buf.clear();
      match reader.read_until(b'\n', &mut buf) {
        Ok(0) => break, // EOF
        Ok(n) => {
          total_bytes += n;
          while buf.ends_with(b"\n") || buf.ends_with(b"\r") {
            buf.pop();
          }
          let line = String::from_utf8_lossy(&buf).to_string();
          if !line.is_empty() {
            line_count += 1;
            let _ = tx_err.send((line, "stderr".to_string()));
          }
        }
        Err(e) => {
          let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path_err)
            .and_then(|mut f| {
              use std::io::Write;
              writeln!(f, "[诊断] stderr 读取错误: {}", e)?;
              Ok(())
            });
          break;
        }
      }
    }
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&log_path_err)
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(
          f,
          "[诊断] stderr 线程结束，共 {} 行，{} 字节",
          line_count, total_bytes
        )?;
        Ok(())
      });
  });

  // 丢掉我们自己的 sender，两个 reader 都结束后 channel 自然关闭
  drop(line_tx);

  let mut stdout_lines: Vec<String> = Vec::new();
  let mut stderr_lines: Vec<String> = Vec::new();
  let mut completed = false;
  let mut error_output = String::new();
  // 上一次发出进度事件的原始行：m3u8 碎片下载会重复输出完全相同的进度行
  // （2501 碎片可产生 2.7 万行），逐行发事件会以数百次/秒的频率轰炸前端
  let mut last_progress_line = String::new();
  // 进度事件限流：主窗口在后台（最小化/隐藏）时 WebView2 会被节流挂起，
  // 高频 progress 事件的 IPC eval 请求在队列里堆积，用户切回主窗口时积压
  // 事件一次性爆发，导致白屏/未响应数秒。因此：主窗口不可见时直接跳过
  // emit（前端切回时由 video_download_list_tasks 全量拉取兜底）；可见时
  // 限制为每任务每 250ms 最多一条。
  let mut last_progress_emit: Option<std::time::Instant> = None;

  // 异步循环：接收行 + 更新状态
  loop {
    tokio::select! {
      Some((line, source)) = line_rx.recv() => {
        let trimmed = line.trim();
        if trimmed.is_empty() {
          continue;
        }

        // 收集
        if source == "stdout" {
          stdout_lines.push(trimmed.to_string());
        } else {
          stderr_lines.push(trimmed.to_string());
        }

        // ERROR 行
        if trimmed.starts_with("ERROR:") {
          error_output.push_str(trimmed);
          error_output.push('\n');
        }

        // 解析阶段反馈（[youtube]、[info] 等非下载/合并阶段的输出）
        if trimmed.starts_with("[") && !trimmed.starts_with("[download]")
          && !trimmed.starts_with("[Merger]")
          && !trimmed.starts_with("[ExtractAudio]")
          && !trimmed.starts_with("[debug]")
        {
          if let Some(status_text) = extract_status_text(trimmed) {
            let display_text = if attempt > 0 {
              format!("{} (第 {} 次重试)", status_text, attempt)
            } else {
              status_text
            };
            dl.set_task_status_text(task_id, display_text.clone()).await;
            let event = serde_json::json!({
              "taskId": task_id,
              "statusText": display_text,
              "status": "downloading"
            });
            let _ = app.emit("video-download:status", &event);
          }
        }

        // 进度行：[download]  23.9% of   81.01MiB at   11.11MiB/s ETA 00:05
        if trimmed.starts_with("[download]") && trimmed.contains("% of") {
          // 与上一行完全相同的进度（碎片下载高频重复输出）跳过，不发事件不重算
          if trimmed == last_progress_line {
            continue;
          }
          last_progress_line = trimmed.to_string();
          if let Some((percent, total, speed)) = parse_download_line(trimmed) {
            let downloaded = if total > 0 {
              (total as f64 * percent / 100.0) as u64
            } else {
              0
            };
            let speed_text = format_size_per_sec(speed);
            dl.update_task_progress(task_id, percent, speed_text.clone(), speed, downloaded, total).await;
            // 读取峰值速度
            let peak_text = {
              let inner = dl.inner.lock().await;
              inner.tasks.get(task_id).map(|t| t.peak_speed_text.clone()).unwrap_or_default()
            };
            let event = serde_json::json!({
              "taskId": task_id,
              "progress": percent,
              "speedText": speed_text,
              "peakSpeedText": peak_text,
              "downloaded": downloaded,
              "total": total,
              "status": "downloading"
            });
            let now = std::time::Instant::now();
            let within_cooldown = match last_progress_emit {
              Some(t) => now.duration_since(t) < std::time::Duration::from_millis(250),
              None => false,
            };
            if !within_cooldown {
              // 主窗口不可见（最小化/隐藏）时跳过 emit，防止后台 WebView2
              // 节流期间事件堆积、切回时爆发卡死 UI。任务状态本身已在内存
              // 更新（update_task_progress），前端切回时全量拉取兜底。
              let main_window_ready = match app.get_webview_window("main") {
                Some(win) => {
                  let visible = win.is_visible().unwrap_or(true);
                  let minimized = win.is_minimized().unwrap_or(false);
                  visible && !minimized
                }
                None => true,
              };
              if main_window_ready {
                last_progress_emit = Some(now);
                let _ = app.emit("video-download:progress", &event);
              } else {
                // 重置节流计时：窗口一直不可见时每次都走到这里，切回前台
                // 后第一条进度立即发出，避免前端长时间停留在旧进度
                last_progress_emit = None;
              }
            }
          }
        }

        // 文件名（Destination）
        if trimmed.contains("[download] Destination:") {
          if let Some(dest) = trimmed.split("Destination:").nth(1) {
            let fname = dest.trim().trim_matches('"').to_string();
            if !fname.is_empty() {
              dl.set_task_filename(task_id, fname.clone()).await;
              // 下载开始了，尝试从 info 文件读取视频标题和分辨率
              read_info_from_file(&info_file, task_id, dl, app).await;
            }
          }
        }

        // 合并（最终文件名）
        if trimmed.starts_with("[Merger]") || trimmed.starts_with("[ExtractAudio]") {
          if let Some(merged) = trimmed
            .split("Merging formats into")
            .nth(1)
            .or_else(|| trimmed.split("Destination:").nth(1))
          {
            let fname = merged.trim().trim_matches('"').to_string();
            if !fname.is_empty() {
              dl.set_task_filename(task_id, fname).await;
            }
          }
        }

        // 已下载过
        // 格式: "[download] 文件名 has already been downloaded"
        if trimmed.contains("has already been downloaded") {
          completed = true;
          // 从行里提取文件名
          if let Some(rest) = trimmed.strip_prefix("[download]") {
            if let Some(end) = rest.find("has already been downloaded") {
              let fname = rest[..end].trim().trim_matches('"').to_string();
              if !fname.is_empty() {
                dl.set_task_filename(task_id, fname).await;
              }
            }
          }
          read_info_from_file(&info_file, task_id, dl, app).await;
        }
      }

      // 看门狗：进程已退出但管道 EOF 迟迟不来（ffmpeg 等孙进程继承写句柄、
      // PyInstaller onefile 子进程也可能持有写端），reader 线程永远等不到
      // EOF，channel 不关闭，任务就卡死在「等待中」（实测：B 站版权番 CDN
      // 超时重试期间 yt-dlp 退出后任务仍挂起）。5 秒无输出探一次进程状态，
      // 已退出就强制收尾，退出码和已收到的输出照常走下面的完成逻辑。
      _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {
        if child.try_wait().is_ok_and(|s| s.is_some()) {
          let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .and_then(|mut f| {
              use std::io::Write;
              writeln!(
                f,
                "[诊断] 看门狗：进程已退出但管道未 EOF（疑似孙进程持有写句柄），强制收尾"
              )?;
              Ok(())
            });
          break;
        }
      }

      // channel 关闭了（两个 reader 都结束），等待进程退出
      else => {
        break;
      }
    }
  }

  // 等待进程退出并获取状态
  let status = match child.wait() {
    Ok(s) => s,
    Err(e) => {
      log::error!("[video_download] wait 失败: {}", e);
      return Err(format!("等待进程失败: {}", e));
    }
  };

  // 把完整输出写到日志
  let _ = std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&log_path)
    .and_then(|mut f| {
      use std::io::Write;
      writeln!(f, "\n[诊断] 进程退出，退出码: {:?}", status.code())?;
      writeln!(f, "[诊断] stdout 行数: {}", stdout_lines.len())?;
      writeln!(f, "[诊断] stderr 行数: {}", stderr_lines.len())?;
      if !stdout_lines.is_empty() {
        writeln!(f, "\n--- stdout ---")?;
        for line in &stdout_lines {
          writeln!(f, "{}", line)?;
        }
        writeln!(f, "--- stdout end ---")?;
      }
      if !stderr_lines.is_empty() {
        writeln!(f, "\n--- stderr ---")?;
        for line in &stderr_lines {
          writeln!(f, "{}", line)?;
        }
        writeln!(f, "--- stderr end ---")?;
      }
      Ok(())
    });

  let stdout_output = stdout_lines.join("\n");

  if status.success() || completed {
    log::info!("[video_download] 下载完成: {}", url);

    // 最后再读一次 info 文件，确保拿到标题和分辨率
    read_info_from_file(&info_file, task_id, dl, app).await;
    // 清理临时 info 文件
    let _ = std::fs::remove_file(&info_file);

    // 读取实际文件大小（从 filename 反查）
    let inner_snapshot = dl.inner.lock().await;
    let task_filename = inner_snapshot
      .tasks
      .get(task_id)
      .and_then(|t| t.filename.clone());
    let task_title = inner_snapshot
      .tasks
      .get(task_id)
      .and_then(|t| t.title.clone());
    let task_resolution = inner_snapshot
      .tasks
      .get(task_id)
      .and_then(|t| t.resolution.clone());
    drop(inner_snapshot);

    // 写详细调试日志
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(log_path.clone())
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(f, "\n[调试] 进程退出码: {:?}", status.code())?;
        writeln!(f, "[调试] 输出目录: {}", output_dir.display())?;
        writeln!(f, "[调试] 任务 filename: {:?}", task_filename)?;
        writeln!(f, "[调试] 任务 title: {:?}", task_title)?;
        writeln!(f, "[调试] 任务 resolution: {:?}", task_resolution)?;
        Ok(())
      });

    let actual_file = {
      // 优先用视频 ID 在输出目录中搜索最终文件（最可靠）
      // 支持 YouTube、B 站等能从 URL 提取 ID 的平台
      let video_id = extract_video_id(url);
      if let Some(ref id) = video_id {
        if let Some(found) = find_final_video_file(&output_dir, id) {
          Some(found)
        } else {
          // ID 搜索没找到，fallback 到 filename
          let from_filename = task_filename.as_ref().map(|fname| {
            let p = PathBuf::from(fname);
            if p.is_absolute() && p.exists() {
              p
            } else {
              output_dir.join(fname)
            }
          });
          // filename 也找不到的话，兜底：在本任务开始后新出现的视频文件里找最大的
          if from_filename.as_ref().is_none_or(|p| !p.exists()) {
            find_largest_video_file(&output_dir, download_started)
          } else {
            from_filename
          }
        }
      } else {
        // 无法提取视频 ID，先用 filename 尝试
        let from_filename = task_filename.as_ref().map(|fname| {
          let p = PathBuf::from(fname);
          if p.is_absolute() && p.exists() {
            p
          } else {
            output_dir.join(fname)
          }
        });
        // filename 路径不存在，兜底：在本任务开始后新出现的视频文件里找最大的
        if from_filename.as_ref().is_none_or(|p| !p.exists()) {
          find_largest_video_file(&output_dir, download_started)
        } else {
          from_filename
        }
      }
    };

    if let Some(file_path) = actual_file {
      let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .and_then(|mut f| {
          use std::io::Write;
          writeln!(f, "[调试] 计算文件路径: {}", file_path.display())?;
          writeln!(f, "[调试] 文件是否存在: {}", file_path.exists())?;
          Ok(())
        });

      if file_path.exists() {
        if let Ok(meta) = std::fs::metadata(&file_path) {
          dl.set_task_total(task_id, meta.len()).await;
          // 把 filename 统一为绝对路径，方便前端打开
          dl.set_task_filename(task_id, file_path.to_string_lossy().to_string())
            .await;
          let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .and_then(|mut f| {
              use std::io::Write;
              writeln!(f, "[调试] 文件大小: {} bytes", meta.len())?;
              writeln!(f, "[调试] 最终路径: {}", file_path.display())
            });
        }

        // 下载成功报告：追加写到下载目录「下载报告.txt」（不覆盖）
        let (r_title, r_uploader, r_view, r_comment) = {
          let inner = dl.inner.lock().await;
          let t = inner.tasks.get(task_id);
          (
            t.and_then(|x| x.title.clone()),
            t.and_then(|x| x.uploader.clone()),
            t.and_then(|x| x.view_count),
            t.and_then(|x| x.comment_count),
          )
        };
        append_download_report(
          &output_dir,
          url,
          r_title.as_deref(),
          r_uploader.as_deref(),
          r_view,
          r_comment,
          &file_path,
        );
      } else {
        // 文件不存在，列出目录看看有什么
        let _ = std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(&log_path)
          .and_then(|mut f| {
            use std::io::Write;
            writeln!(f, "[调试] !!! 文件不存在，列出目录内容:")?;
            if let Ok(entries) = std::fs::read_dir(&output_dir) {
              for entry in entries.flatten() {
                let _ = writeln!(f, "  - {}", entry.file_name().to_string_lossy());
              }
            }
            Ok(())
          });
      }
    }

    // 标记完成
    if !completed {
      dl.set_task_completed(task_id).await;
      let event = serde_json::json!({
        "taskId": task_id,
        "progress": 100,
        "status": "completed"
      });
      let _ = app.emit("video-download:progress", &event);
    }

    // 发送完整的 task 对象到前端，确保 filename/title 等字段同步
    {
      let inner = dl.inner.lock().await;
      if let Some(task) = inner.tasks.get(task_id) {
        let _ = app.emit("video-download:task-completed", &task);
      }
    }

    // 写完成日志
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&log_path)
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(
          f,
          "\n[{}] 下载完成",
          chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        )
      });

    // 上报视频下载记录到服务器
    let final_title = task_title.clone().unwrap_or_default();
    let final_resolution = task_resolution.clone().unwrap_or_default();
    let (final_size, final_view, final_like, final_comment) = {
      let inner = dl.inner.lock().await;
      let t = inner.tasks.get(task_id);
      (
        t.map(|x| x.total).unwrap_or(0),
        t.and_then(|x| x.view_count).unwrap_or(0),
        t.and_then(|x| x.like_count).unwrap_or(0),
        t.and_then(|x| x.comment_count).unwrap_or(0),
      )
    };
    log_video_download_to_server(
      url,
      "success",
      &final_resolution,
      final_size,
      &output_dir.to_string_lossy(),
      "",
      &final_title,
      final_view,
      final_like,
      final_comment,
    );

    Ok(())
  } else {
    let code = status.code().unwrap_or(-1);
    let mut error_msg = extract_error_message(&error_output);

    // error_output 只收集了以 "ERROR:" 开头的行；进程被杀/崩溃/Windows 命令行
    // 报错（如 9009 找不到文件）时没有这种行 → 把 stderr 尾部喂给提取器兜底，
    // 避免真实原因（Python traceback 末帧等）被「下载失败」四个字吞掉
    if error_output.trim().is_empty() && !stderr_lines.is_empty() {
      let combined = format!("{}\n{}", stderr_lines.join("\n"), stdout_output);
      error_msg = extract_error_message(&combined);
    }

    // 如果 stdout 和 stderr 都几乎是空的，说明读取可能有问题
    if stdout_output.is_empty() && error_output.trim().is_empty() {
      error_msg = match code {
        // Windows ERROR_FILE_NOT_FOUND (9009)：yt-dlp.exe 本体或其依赖缺失
        //（杀毒软件隔离/用户手删 tools 目录都可能造成）
        9009 => {
          "下载器程序缺失 (exit 9009)：yt-dlp 可能被杀毒软件隔离或已损坏，请到设置里重新下载组件"
            .to_string()
        }
        _ => format!("下载失败 (exit {})，未读取到进程输出", code),
      };
    } else if code == 9009 {
      error_msg = format!(
        "{}（exit 9009：yt-dlp 可能被杀毒软件隔离或已损坏，请重新下载组件）",
        error_msg
      );
    }

    // 如果 cookie 导出失败，把这个信息也加上
    if let Some(ce) = cookie_error {
      error_msg = format!("{} (Cookie 不可用: {})", error_msg, ce);
    }

    // Cookie 类失败 + 有明确 Cookie 源账号 → 登记该账号近期失效：下轮重试
    // 提取时跳过它，从下一个候选账号拿新鲜 Cookie（2026-12-14 实测：1750
    // 本地 Cookie 已被 YouTube 轮换作废，重试 6 次全死磕同一个账号）
    if let Some(aid) = cookie_provider {
      if is_cookie_error(&error_msg) {
        record_failed_cookie_provider(aid);
        let _ = std::fs::OpenOptions::new()
          .create(true)
          .append(true)
          .open(&log_path)
          .and_then(|mut f| {
            use std::io::Write;
            writeln!(
              f,
              "[{}] [Cookie来源] 账号 {} 的 Cookie 被目标平台判定失效（15 分钟内候选遍历跳过）",
              chrono::Local::now().format("%H:%M:%S"),
              aid
            )
          });
      }
    }

    log::error!(
      "[video_download] 失败 (exit {}): {} - {}",
      code,
      url,
      error_msg
    );

    // 用户主动取消/暂停（kill 进程产生非零退出码）不是真实失败：
    // 保持任务当前状态（Cancelled/Paused），不上报服务器、不写失败日志
    let user_stopped = {
      let inner = dl.inner.lock().await;
      inner
        .tasks
        .get(task_id)
        .map(|t| matches!(t.status, DownloadStatus::Paused | DownloadStatus::Cancelled))
        .unwrap_or(false)
    };
    if user_stopped {
      log::info!(
        "[video_download] 任务 {} 已被用户停止（{:?}），跳过失败上报",
        task_id,
        {
          let inner = dl.inner.lock().await;
          inner.tasks.get(task_id).map(|t| t.status.clone())
        }
      );
      return Err(error_msg);
    }

    // 写失败日志
    let _ = std::fs::OpenOptions::new()
      .create(true)
      .append(true)
      .open(&log_path)
      .and_then(|mut f| {
        use std::io::Write;
        writeln!(
          f,
          "\n[{}] 下载失败 (exit {}): {}",
          chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
          code,
          error_msg
        )
      });

    // 上报视频下载失败记录到服务器
    log_video_download_to_server(
      url,
      "failed",
      "",
      0,
      &output_dir.to_string_lossy(),
      &error_msg,
      "",
      0,
      0,
      0,
    );

    Err(error_msg)
  }
}

/// 上报视频下载记录到服务器（异步，不阻塞下载流程）
fn log_video_download_to_server(
  url: &str,
  result: &str,
  resolution: &str,
  file_size: u64,
  output_dir: &str,
  message: &str,
  title: &str,
  view_count: u64,
  like_count: u64,
  comment_count: u64,
) {
  // 异步上报，不阻塞下载
  let url = url.to_string();
  let result = result.to_string();
  let resolution = resolution.to_string();
  let output_dir = output_dir.to_string();
  let message = message.to_string();
  let title = title.to_string();

  tauri::async_runtime::spawn(async move {
    if let Some((username, password)) = crate::bwbrowser_cloud::BWBROWSER_AUTH.get_credentials() {
      let form_data = format!(
        "action=log_video_download&username={}&password={}&url={}&result={}&resolution={}&file_size={}&output_dir={}&message={}&title={}&view_count={}&like_count={}&comment_count={}",
        urlencode(&username),
        urlencode(&password),
        urlencode(&url),
        urlencode(&result),
        urlencode(&resolution),
        file_size,
        urlencode(&output_dir),
        urlencode(&message),
        urlencode(&title),
        view_count,
        like_count,
        comment_count,
      );

      let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
      let _ = client
        .post(crate::cloud_domain::BWBROWSER_API_URL)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_data)
        .send()
        .await;

      log::info!(
        "[video_download] 上报下载记录: url={}, result={}",
        url,
        result
      );
    }
  });
}

/// 从错误输出中提取有用的信息（只保留 ERROR 行或第一行）
fn extract_error_message(output: &str) -> String {
  for line in output.lines() {
    let line = line.trim();
    if line.starts_with("ERROR:") {
      return line.to_string();
    }
  }
  for line in output.lines() {
    let lower = line.to_lowercase();
    if lower.contains("error") || lower.contains("failed") || lower.contains("cannot") {
      return line.trim().to_string();
    }
  }
  // 跳过 WARNING，找真正的错误或最后一行非空行（yt-dlp 崩溃时最后几行
  // 往往是 Python traceback 的关键帧，比开头的信息更有定位价值）
  let mut last_meaningful = "";
  for line in output.lines() {
    let trimmed = line.trim();
    if !trimmed.is_empty() && !trimmed.starts_with("WARNING:") {
      last_meaningful = trimmed;
    }
  }
  if !last_meaningful.is_empty() {
    return last_meaningful.to_string();
  }
  "下载失败（进程无任何输出，可能被系统拦截或提前终止）".to_string()
}

/// 判断是否为 cookie 相关错误
fn is_cookie_error(error_msg: &str) -> bool {
  let lower = error_msg.to_lowercase();
  lower.contains("page needs to be reloaded")
    || lower.contains("cookie")
    || lower.contains("sign in")
    || lower.contains("login required")
    || lower.contains("consent")
    || lower.contains("age verification")
    || lower.contains("unable to extract")
    // 2026-12-11 实测补充：带登录 Cookie 时 YouTube 对被降级/风控的会话
    // 常返回空格式集（只给需要 PO Token 的流）→ 同一份 Cookie 换 client
    // 硬试无意义，应归为 Cookie 类错误触发刷新 Cookie 重试
    || lower.contains("requested format is not available")
    // yt-dlp(2026.12.06) web client 登录态内部 bug（new_player_ytcfg 未定义），
    // 同会话下换 client 或换 Cookie 源都可能救回
    || lower.contains("new_player_ytcfg")
}

/// 判断是否为 401 鉴权错误：网页源需要登录态（Cookie 源账号在源站的
/// session 已失效）。与 is_cookie_error 分开，仅用于非 YouTube 源的
/// 「重试时换下一个 Cookie 源账号」逻辑，不影响 YouTube 既有人机验证策略。
fn is_auth_401_error(error_msg: &str) -> bool {
  let lower = error_msg.to_lowercase();
  lower.contains("http error 401") || lower.contains("401: unauthorized")
}

/// 音频下载实时回调载荷（供 AI 洗稿展示下载速度/进度/日志）。
#[derive(Debug, Clone, Default)]
pub struct AudioDlProgress {
  /// 0-100；负数表示该行只是日志，没有进度
  pub percent: f64,
  /// 可读速度文本，如 "1.23 MB/s"
  pub speed_text: String,
  pub downloaded: u64,
  pub total: u64,
  /// yt-dlp 原始输出行（便于排查问题）
  pub log: String,
}

/// 复用「视频下载」的 yt-dlp / 代理 / Cookie 逻辑，仅抽取音频。
/// 供 AI 洗稿等模块调用，避免另建一套下载系统。
/// `on_progress` 会随 yt-dlp 输出实时回调（下载速度 / 百分比 / 原始日志行）。
///
/// 策略：先按音频直取（`bestaudio` + `-x`）；若失败则回退为「视频下载」方式，
/// 先下载视频再本地用 ffmpeg 抽取音频，保证拿到可转写的音频文件。
pub async fn download_audio_for_asr<R: Runtime>(
  app: &tauri::AppHandle<R>,
  url: &str,
  workdir: &std::path::Path,
  mut on_progress: impl FnMut(AudioDlProgress) + Send,
) -> Result<PathBuf, String> {
  let url = url.trim();
  if url.is_empty() {
    return Err("视频链接为空".to_string());
  }
  let _ = std::fs::create_dir_all(workdir);

  // yt-dlp 路径：优先使用「视频下载」页已保存的路径，其次 tools_dir 内的本地二进制
  let dl = get_downloader();
  let (saved_path, settings) = {
    let inner = dl.inner.lock().await;
    (inner.yt_dlp_path.clone(), inner.settings.clone())
  };
  let yt_dlp = saved_path.filter(|p| p.exists()).unwrap_or_else(|| {
    let local = tools_dir().join(yt_dlp_filename());
    if local.exists() {
      local
    } else {
      PathBuf::from("yt-dlp")
    }
  });

  // 公共参数（音频直取 / 视频回退两种方式共用）
  let mut common: Vec<String> = vec![
    "--no-playlist".to_string(),
    "--no-warnings".to_string(),
    "--newline".to_string(),
    "--retries".to_string(),
    "10".to_string(),
    "--fragment-retries".to_string(),
    "10".to_string(),
    // TikTok 等平台偶发 403 / 连接重置，让 yt-dlp 自身也多重试页面抓取
    "--extractor-retries".to_string(),
    "10".to_string(),
    "--socket-timeout".to_string(),
    "30".to_string(),
    "--add-header".to_string(),
    "User-Agent:Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_string(),
    "--add-header".to_string(),
    "Accept-Language:zh-CN,zh;q=0.9,en;q=0.8".to_string(),
  ];

  // ffmpeg（抽取音频 / 合并音视频必需）
  let ffmpeg_path = tools_dir().join(ffmpeg_filename());
  if ffmpeg_path.exists() {
    common.push("--ffmpeg-location".to_string());
    common.push(ffmpeg_path.to_string_lossy().to_string());
  }

  // 代理：沿用「视频下载」页的代理设置（服务端指派优先）；
  // 跟随模式推迟到 Cookie 提取之后，跟随「实际导出成功 Cookie 的账号」
  let is_follow_mode =
    settings.proxy_id.is_none() || settings.proxy_id.as_deref() == Some("follow");
  let mut cookie_provider: Option<i64> = None;
  let proxy = if is_follow_mode {
    None
  } else {
    effective_proxy_url(&settings, None).await
  };
  if let Some(ref proxy_url) = proxy {
    common.push("--proxy".to_string());
    common.push(proxy_url.clone());
  }
  log::info!(
    "[ai_rewrite] 下载音频 url={} | yt-dlp={} | proxy={} | cookie_from_browser={}",
    url,
    yt_dlp.display(),
    proxy.as_deref().unwrap_or("直连"),
    settings.cookie_from_browser
  );

  let lower = url.to_lowercase();
  let is_youtube = lower.contains("youtube.com") || lower.contains("youtu.be");
  let is_tiktok = lower.contains("tiktok.com");
  let is_douyin = is_douyin_url(&lower);
  if is_youtube {
    common.push("--add-header".to_string());
    common.push("Referer:https://www.youtube.com/".to_string());
    common.push("--add-header".to_string());
    common.push("Origin:https://www.youtube.com".to_string());
  }
  if is_douyin {
    common.push("--add-header".to_string());
    common.push("Referer:https://www.douyin.com/".to_string());
  }

  // Cookie：沿用「视频下载」的浏览器 Cookie 提取逻辑（抖音/YouTube 等需要）
  if settings.cookie_from_browser && !is_tiktok {
    match export_vps_cookies_to_file(true, dl, app, Some(url), None, None, None).await {
      Ok(outcome) => {
        cookie_provider = outcome.provider;
        common.push("--cookies".to_string());
        common.push(outcome.path.to_string_lossy().to_string());
      }
      Err(e) => {
        log::warn!("[ai_rewrite] 浏览器 Cookie 提取失败，继续尝试下载: {}", e);
      }
    }
  }

  // 跟随模式：Cookie 提取完成后按「实际提供 Cookie 的账号」解析下载代理
  if is_follow_mode {
    if let Some(proxy_url) = effective_proxy_url(&settings, cookie_provider).await {
      common.push("--proxy".to_string());
      common.push(proxy_url);
    }
  }

  // YouTube n-challenge JS 运行时（QuickJS），与视频下载路径同规则
  if url.contains("youtube.com") || url.contains("youtu.be") {
    if let Some((rt, rp)) = ensure_js_runtime(app).await {
      common.push("--js-runtimes".to_string());
      common.push(format!("{rt}:{}", rp.display()));
    }
  }

  // TikTok 等平台会按 TLS 指纹 + JS 挑战做拦截，单次请求常偶发 403 / 连接重置，
  // 因此整体重试多次；每次都是「先直取音频，失败再下载视频后本地抽音频」。
  // 实测单次成功率约 3/5，重试 6 次后失败概率极低。
  let max_attempts: usize = 6;
  let mut use_impersonate = true;
  let mut last_err = String::new();

  for attempt in 1..=max_attempts {
    if attempt > 1 {
      on_progress(AudioDlProgress {
        percent: -1.0,
        log: format!("第 {} 次尝试失败：{}；3 秒后重试", attempt - 1, last_err),
        ..Default::default()
      });
      tokio::time::sleep(Duration::from_secs(3)).await;
    }

    // ---- 方式一：直接下载音频（bestaudio + 抽取 mp3） ----
    let mut audio_args = common.clone();
    if use_impersonate {
      push_impersonate(&mut audio_args);
    }
    audio_args.extend([
      "-f".to_string(),
      "bestaudio/best".to_string(),
      "-x".to_string(),
      "--audio-format".to_string(),
      "mp3".to_string(),
      "-o".to_string(),
      workdir.join("audio.%(ext)s").to_string_lossy().to_string(),
    ]);
    audio_args.push(url.to_string());

    let audio_err = match run_ytdlp(&yt_dlp, &audio_args, &mut on_progress).await {
      Ok(()) => match find_output(workdir, "audio.") {
        Some(found) => return Ok(found),
        None => "下载完成但未找到音频文件".to_string(),
      },
      Err(e) => {
        if e.to_lowercase().contains("impersonate") {
          use_impersonate = false;
        }
        e
      }
    };

    // ---- 方式二（回退）：按「视频下载」方式下载视频，再本地用 ffmpeg 抽音频 ----
    on_progress(AudioDlProgress {
      percent: -1.0,
      log: format!("音频下载失败：{audio_err}；改用视频方式下载后本地抽取音频"),
      ..Default::default()
    });

    let mut video_args = common.clone();
    if use_impersonate {
      push_impersonate(&mut video_args);
    }
    video_args.extend([
      "-f".to_string(),
      "bv*+ba/bestvideo+bestaudio/best".to_string(),
      "--merge-output-format".to_string(),
      "mp4".to_string(),
      "-o".to_string(),
      workdir.join("video.%(ext)s").to_string_lossy().to_string(),
    ]);
    video_args.push(url.to_string());

    match run_ytdlp(&yt_dlp, &video_args, &mut on_progress).await {
      Ok(()) => {
        if let Some(video) = find_output(workdir, "video.") {
          on_progress(AudioDlProgress {
            percent: -1.0,
            log: "视频已下载，正在用 ffmpeg 抽取音频…".to_string(),
            ..Default::default()
          });
          let audio_out = workdir.join("audio.mp3");
          extract_audio_with_ffmpeg(&video, &audio_out).await?;
          let _ = std::fs::remove_file(&video);
          return Ok(audio_out);
        }
        last_err = "视频下载完成但未找到视频文件".to_string();
      }
      Err(e) => {
        if e.to_lowercase().contains("impersonate") {
          use_impersonate = false;
        }
        last_err = format!("视频方式下载也失败：{e}（音频方式失败：{audio_err}）");
      }
    }
  }

  Err(format!("下载失败（已重试 {max_attempts} 次）：{last_err}"))
}

/// 用 yt-dlp 拉取平台原生字幕（TikTok/YouTube 自带的自动 CC），解析为逐段时间轴
/// （[{start,end,text}]，单位秒）。拿不到返回空 Vec（调用方回退语音转写），不报错。
pub async fn fetch_native_subtitles<R: Runtime>(
  app: &tauri::AppHandle<R>,
  url: &str,
  workdir: &std::path::Path,
) -> Vec<serde_json::Value> {
  let url = url.trim();
  if url.is_empty() {
    return Vec::new();
  }
  let _ = std::fs::create_dir_all(workdir);
  let dl = get_downloader();
  let (saved_path, settings) = {
    let inner = dl.inner.lock().await;
    (inner.yt_dlp_path.clone(), inner.settings.clone())
  };
  let yt_dlp = saved_path.filter(|p| p.exists()).unwrap_or_else(|| {
    let local = tools_dir().join(yt_dlp_filename());
    if local.exists() {
      local
    } else {
      PathBuf::from("yt-dlp")
    }
  });

  let mut args: Vec<String> = vec![
    "--skip-download".to_string(),
    "--write-auto-sub".to_string(),
    "--write-sub".to_string(),
    "--sub-langs".to_string(),
    ".*".to_string(),
    "--sub-format".to_string(),
    "vtt/srt/best".to_string(),
    "--no-warnings".to_string(),
    "--no-playlist".to_string(),
    "--socket-timeout".to_string(),
    "20".to_string(),
    "-o".to_string(),
    workdir
      .join("native_subs.%(ext)s")
      .to_string_lossy()
      .to_string(),
  ];
  // 代理：显式本地代理立即解析；跟随模式推迟到 Cookie 提取后（跟随实际提供 Cookie 的账号）
  let is_follow_mode =
    settings.proxy_id.is_none() || settings.proxy_id.as_deref() == Some("follow");
  let mut cookie_provider: Option<i64> = None;
  let resolved_proxy = if is_follow_mode {
    None
  } else {
    effective_proxy_url(&settings, None).await
  };
  if let Some(proxy_url) = resolved_proxy {
    args.push("--proxy".to_string());
    args.push(proxy_url);
  } else if !is_follow_mode {
    log::info!("[ai_rewrite] 原生字幕拉取为直连");
  }
  let lower = url.to_lowercase();
  let is_youtube = lower.contains("youtube.com") || lower.contains("youtu.be");
  if is_youtube {
    args.push("--add-header".to_string());
    args.push("User-Agent:Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_string());
    args.push("--add-header".to_string());
    args.push("Referer:https://www.youtube.com/".to_string());
  }
  // Cookie：登录墙/年龄限制/会员视频的字幕也需要登录态，与「视频下载」同一套提取逻辑
  let is_tiktok = lower.contains("tiktok.com");
  if settings.cookie_from_browser && !is_tiktok {
    match export_vps_cookies_to_file(true, dl, app, Some(url), None, None, None).await {
      Ok(outcome) => {
        cookie_provider = outcome.provider;
        args.push("--cookies".to_string());
        args.push(outcome.path.to_string_lossy().to_string());
      }
      Err(e) => log::warn!("[ai_rewrite] 字幕拉取的浏览器 Cookie 提取失败，继续尝试: {e}"),
    }
  }
  // 跟随模式：Cookie 提取完成后按「实际提供 Cookie 的账号」解析下载代理
  if is_follow_mode {
    if let Some(proxy_url) = effective_proxy_url(&settings, cookie_provider).await {
      args.push("--proxy".to_string());
      args.push(proxy_url);
    }
  }
  args.push(url.to_string());

  let mut noop = |_p: AudioDlProgress| {};
  if let Err(e) = run_ytdlp(&yt_dlp, &args, &mut noop).await {
    log::info!("[ai_rewrite] 平台原生字幕拉取失败（回退语音转写）：{e}");
    return Vec::new();
  }

  // 解析命中的字幕文件（取最大的一个，通常就是主语言字幕）
  let mut segs: Vec<serde_json::Value> = Vec::new();
  let mut candidates: Vec<PathBuf> = std::fs::read_dir(workdir)
    .map(|entries| {
      entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
          p.file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.starts_with("native_subs.") && (n.ends_with(".vtt") || n.ends_with(".srt")))
            .unwrap_or(false)
        })
        .collect()
    })
    .unwrap_or_default();
  candidates.sort_by_key(|p| std::cmp::Reverse(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)));
  if let Some(first) = candidates.first().cloned() {
    match std::fs::read_to_string(&first) {
      Ok(text) => {
        segs = parse_subtitle_segments(&text);
        log::info!(
          "[ai_rewrite] 平台原生字幕命中：{}（{} 段）",
          first
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("subtitle"),
          segs.len()
        );
      }
      Err(e) => log::info!("[ai_rewrite] 字幕文件读取失败：{e}"),
    }
  }
  // 清理临时字幕文件
  for p in candidates {
    let _ = std::fs::remove_file(p);
  }
  segs
}

/// 用 yt-dlp `--dump-json --skip-download` 拉取视频元信息（播放量/点赞/评论/时长/
/// 分辨率/上传时间/作者/标题等，平台给多少拿多少）。供 AI 洗稿展示在任务条目上。
/// 失败返回 None（调用方降级不阻塞）。耗时通常 2~8 秒，与下载前的页面解析同级。
pub async fn fetch_video_meta<R: Runtime>(
  app: &tauri::AppHandle<R>,
  url: &str,
  workdir: &std::path::Path,
) -> Option<serde_json::Value> {
  let url = url.trim();
  if url.is_empty() {
    return None;
  }
  let _ = std::fs::create_dir_all(workdir);
  let dl = get_downloader();
  let (saved_path, settings) = {
    let inner = dl.inner.lock().await;
    (inner.yt_dlp_path.clone(), inner.settings.clone())
  };
  let yt_dlp = saved_path.filter(|p| p.exists()).unwrap_or_else(|| {
    let local = tools_dir().join(yt_dlp_filename());
    if local.exists() {
      local
    } else {
      PathBuf::from("yt-dlp")
    }
  });

  let mut args: Vec<String> = vec![
    "--dump-json".to_string(),
    "--skip-download".to_string(),
    "--no-warnings".to_string(),
    "--no-playlist".to_string(),
    "--socket-timeout".to_string(),
    "20".to_string(),
  ];
  // 代理 / Cookie：与字幕拉取同一套策略（显式代理立即用；跟随模式推迟到 Cookie 后）
  let is_follow_mode =
    settings.proxy_id.is_none() || settings.proxy_id.as_deref() == Some("follow");
  let mut cookie_provider: Option<i64> = None;
  let resolved_proxy = if is_follow_mode {
    None
  } else {
    effective_proxy_url(&settings, None).await
  };
  if let Some(proxy_url) = resolved_proxy {
    args.push("--proxy".to_string());
    args.push(proxy_url);
  }
  let lower = url.to_lowercase();
  let is_youtube = lower.contains("youtube.com") || lower.contains("youtu.be");
  let is_tiktok = lower.contains("tiktok.com");
  if is_youtube {
    args.push("--add-header".to_string());
    args.push("User-Agent:Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36".to_string());
    args.push("--add-header".to_string());
    args.push("Referer:https://www.youtube.com/".to_string());
  }
  if settings.cookie_from_browser && !is_tiktok {
    match export_vps_cookies_to_file(true, dl, app, Some(url), None, None, None).await {
      Ok(outcome) => {
        cookie_provider = outcome.provider;
        args.push("--cookies".to_string());
        args.push(outcome.path.to_string_lossy().to_string());
      }
      Err(e) => log::warn!("[ai_rewrite] 元信息拉取的 Cookie 提取失败，继续尝试: {e}"),
    }
  }
  if is_follow_mode {
    if let Some(proxy_url) = effective_proxy_url(&settings, cookie_provider).await {
      args.push("--proxy".to_string());
      args.push(proxy_url);
    }
  }

  // 跑一次 --dump-json 拿全量元信息（JSON 打在 stdout）；TikTok 偶发 403 需
  // 指纹伪装，失败含 impersonate 回退，最多重试 2 次，全失败返回 None。
  let mut use_impersonate = true;
  let mut last_err = String::new();
  for attempt in 0..2 {
    if attempt > 0 {
      tokio::time::sleep(std::time::Duration::from_secs(2)).await;
      log::info!("[ai_rewrite] 元信息重试第 {attempt} 次（上次：{last_err}）");
    }
    let mut run_args = args.clone();
    if use_impersonate {
      push_impersonate(&mut run_args);
    }
    run_args.push(url.to_string());
    let mut cmd = tokio::process::Command::new(&yt_dlp);
    cmd
      .args(&run_args)
      .env("PYTHONIOENCODING", "utf-8")
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped())
      .kill_on_drop(true);
    #[cfg(target_os = "windows")]
    {
      const CREATE_NO_WINDOW: u32 = 0x0800_0000;
      cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = match cmd.spawn() {
      Ok(c) => c,
      Err(e) => {
        last_err = format!("进程启动失败：{e}");
        continue;
      }
    };
    match child.wait_with_output().await {
      Ok(out) => {
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        for line in text.lines() {
          let line = line.trim();
          if line.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
              return Some(v);
            }
          }
        }
        last_err = String::from_utf8_lossy(&out.stderr)
          .lines()
          .last()
          .unwrap_or("输出中未找到 JSON")
          .to_string();
        if last_err.to_lowercase().contains("impersonate") {
          use_impersonate = false;
        }
      }
      Err(e) => {
        last_err = format!("输出读取失败：{e}");
      }
    }
  }
  log::info!("[ai_rewrite] 视频元信息拉取失败（不影响洗稿）：{last_err}");
  None
}

/// 解析 VTT/SRT 文本为逐段时间轴（秒）；去掉内嵌标签，合并自动字幕的滚动重复行。
fn parse_subtitle_segments(text: &str) -> Vec<serde_json::Value> {
  use serde_json::json;
  let to_secs = |h: &str, m: &str, s: &str, ms: &str| -> f64 {
    h.parse::<f64>().unwrap_or(0.0) * 3600.0
      + m.parse::<f64>().unwrap_or(0.0) * 60.0
      + s.parse::<f64>().unwrap_or(0.0)
      + format!("0.{ms}").parse::<f64>().unwrap_or(0.0)
  };
  let Ok(re_time) = regex_lite::Regex::new(
    r"(\d{1,2}):(\d{2}):(\d{2})[.,](\d{1,3})\s*-->\s*(\d{1,2}):(\d{2}):(\d{2})[.,](\d{1,3})",
  ) else {
    return Vec::new();
  };
  let Ok(re_tag) = regex_lite::Regex::new(r"<[^>]*>|\{[^}]*\}") else {
    return Vec::new();
  };

  let mut segs: Vec<(f64, f64, String)> = Vec::new();
  let mut lines = text.lines().peekable();
  while let Some(line) = lines.next() {
    let Some(caps) = re_time.captures(line) else {
      continue;
    };
    let start = to_secs(&caps[1], &caps[2], &caps[3], &caps[4]);
    let end = to_secs(&caps[5], &caps[6], &caps[7], &caps[8]);
    let mut buf = String::new();
    while let Some(next) = lines.peek() {
      let n = next.trim();
      if n.is_empty() || re_time.is_match(n) || n.chars().all(|c| c.is_ascii_digit()) {
        break;
      }
      if !buf.is_empty() {
        buf.push(' ');
      }
      buf.push_str(n);
      lines.next();
    }
    let t = re_tag.replace_all(&buf, "").trim().to_string();
    if t.is_empty() || end <= start {
      continue;
    }
    if let Some((_, last_end, last_t)) = segs.last_mut() {
      if *last_t == t {
        if end > *last_end {
          *last_end = end;
        }
        continue;
      }
    }
    segs.push((start, end, t));
  }
  segs
    .into_iter()
    .map(|(s, e, t)| json!({ "start": s, "end": e, "text": t }))
    .collect()
}

/// 加浏览器指纹模拟参数（TikTok 等按 TLS 指纹拦截，需要伪装成真实浏览器）。
fn push_impersonate(args: &mut Vec<String>) {
  args.push("--impersonate".to_string());
  args.push("chrome".to_string());
}

/// 运行一次 yt-dlp，实时把输出转成进度回调；失败时返回带 stderr 摘要的错误。
async fn run_ytdlp(
  yt_dlp: &std::path::Path,
  args: &[String],
  on_progress: &mut (impl FnMut(AudioDlProgress) + Send),
) -> Result<(), String> {
  use tokio::io::AsyncBufReadExt;

  let mut cmd = tokio::process::Command::new(yt_dlp);
  cmd
    .args(args)
    .env("PYTHONIOENCODING", "utf-8")
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);
  #[cfg(target_os = "windows")]
  {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
  }

  let mut child = cmd.spawn().map_err(|e| format!("启动 yt-dlp 失败：{e}"))?;
  log::info!(
    "[ai_rewrite] yt-dlp 启动: url={}",
    args.last().map(|s| s.as_str()).unwrap_or("")
  );
  let stdout = child
    .stdout
    .take()
    .ok_or_else(|| "无法读取 yt-dlp 输出".to_string())?;
  let stderr = child
    .stderr
    .take()
    .ok_or_else(|| "无法读取 yt-dlp 错误输出".to_string())?;

  // stderr 用独立异步任务排空，避免管道写满阻塞子进程
  let err_buf = Arc::new(tokio::sync::Mutex::new(String::new()));
  {
    let err_buf = err_buf.clone();
    tokio::spawn(async move {
      use tokio::io::AsyncBufReadExt;
      let mut lines = tokio::io::BufReader::new(stderr).lines();
      while let Ok(Some(line)) = lines.next_line().await {
        let mut b = err_buf.lock().await;
        if b.len() < 8000 {
          b.push_str(&line);
          b.push('\n');
        }
      }
    });
  }

  // 实时读取 stdout：进度行解析出速度/百分比，其余行作为日志
  let run = async move {
    let mut lines = tokio::io::BufReader::new(stdout).lines();
    let mut last_log = String::new();
    while let Ok(Some(line)) = lines.next_line().await {
      let trimmed = line.trim();
      if trimmed.is_empty() {
        continue;
      }
      // [download]  23.9% of 81.01MiB at 11.11MiB/s ETA 00:05
      if trimmed.starts_with("[download]") && trimmed.contains("% of") {
        if let Some((percent, total, speed)) = parse_download_line(trimmed) {
          let downloaded = if total > 0 {
            (total as f64 * percent / 100.0) as u64
          } else {
            0
          };
          on_progress(AudioDlProgress {
            percent,
            speed_text: format_size_per_sec(speed),
            downloaded,
            total,
            log: trimmed.to_string(),
          });
          last_log.clear();
          continue;
        }
      }
      if trimmed != last_log {
        let brief: String = trimmed.chars().take(300).collect();
        log::info!("[ai_rewrite][yt-dlp] {brief}");
        on_progress(AudioDlProgress {
          percent: -1.0,
          log: brief,
          ..Default::default()
        });
        last_log = trimmed.to_string();
      }
    }
    child
      .wait()
      .await
      .map_err(|e| format!("等待 yt-dlp 结束失败：{e}"))
  };

  let status = match tokio::time::timeout(Duration::from_secs(900), run).await {
    Ok(Ok(s)) => s,
    Ok(Err(e)) => {
      log::warn!("[ai_rewrite] yt-dlp 等待失败: {e}");
      return Err(e);
    }
    Err(_) => {
      log::warn!("[ai_rewrite] yt-dlp 下载超时（900 秒）");
      return Err("下载超时（900 秒）".to_string());
    }
  };

  if !status.success() {
    let err = err_buf.lock().await.clone();
    let brief: String = err.trim().chars().take(400).collect();
    log::warn!(
      "[ai_rewrite] yt-dlp 退出码={:?} 错误={}",
      status.code(),
      brief
    );
    return Err(format!("下载失败：{brief}"));
  }
  Ok(())
}

/// 在 workdir 中查找以 `prefix` 开头的产物文件。
fn find_output(workdir: &std::path::Path, prefix: &str) -> Option<PathBuf> {
  let rd = std::fs::read_dir(workdir).ok()?;
  for entry in rd.flatten() {
    let p = entry.path();
    if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
      if name.starts_with(prefix) {
        return Some(p);
      }
    }
  }
  None
}

/// source_url 是否指向本地已存在的视频/音频文件（洗稿跳过下载与云端查重/补拉）。
pub fn is_local_video(source_url: &str) -> bool {
  let p = std::path::Path::new(source_url.trim());
  if !p.is_file() {
    return false;
  }
  matches!(
    p.extension()
      .and_then(|e| e.to_str())
      .map(|e| e.to_lowercase())
      .as_deref(),
    Some(
      "mp4"
        | "mkv"
        | "webm"
        | "mov"
        | "avi"
        | "flv"
        | "ts"
        | "m4v"
        | "wmv"
        | "3gp"
        | "mp3"
        | "m4a"
        | "wav"
    )
  )
}

/// 列出本地文件夹内全部视频/音频文件（洗稿批量入口，递归一层）。
pub fn list_local_videos(dir: &str) -> Vec<String> {
  let mut out: Vec<String> = Vec::new();
  let Ok(entries) = std::fs::read_dir(dir) else {
    return out;
  };
  for e in entries.flatten() {
    let p = e.path();
    if p.is_file() {
      let name = p.to_string_lossy().to_string();
      if is_local_video(&name) {
        out.push(name);
      }
    }
  }
  out.sort();
  out
}

/// 用 ffmpeg 从视频中抽取 mp3 音频（本地兜底，不依赖 yt-dlp 后处理）。
pub(crate) async fn extract_audio_with_ffmpeg(
  video: &std::path::Path,
  out: &std::path::Path,
) -> Result<(), String> {
  let bundled = tools_dir().join(ffmpeg_filename());
  let ffmpeg = if bundled.exists() {
    bundled
  } else {
    PathBuf::from("ffmpeg")
  };

  let mut cmd = tokio::process::Command::new(&ffmpeg);
  cmd
    .arg("-y")
    .arg("-i")
    .arg(video)
    .arg("-vn")
    .arg("-acodec")
    .arg("libmp3lame")
    .arg("-q:a")
    .arg("4")
    .arg(out)
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);
  #[cfg(target_os = "windows")]
  {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
  }

  let output = tokio::time::timeout(Duration::from_secs(600), cmd.output())
    .await
    .map_err(|_| "ffmpeg 抽取音频超时（600 秒）".to_string())?
    .map_err(|e| format!("启动 ffmpeg 失败：{e}"))?;

  if !output.status.success() {
    let err = String::from_utf8_lossy(&output.stderr);
    let brief: String = err.trim().chars().take(400).collect();
    return Err(format!("ffmpeg 抽取音频失败：{brief}"));
  }
  if !out.exists() {
    return Err("ffmpeg 未生成音频文件".to_string());
  }
  Ok(())
}

/// 按下载 URL 判定平台，返回 CDP `Network.getCookies` 的过滤 URL 清单。
/// 返回空 = 未知平台，调用方回退全量导出（getAllCookies）。
/// 说明：YouTube 的登录会话 Cookie（SID 系）在 .google.com 域，必须一并带上；
/// 抖音含分享域 iesdouyin.com；B 站含短链 b23.tv（cookie 落在 bilibili.com）。
fn cookie_match_urls(download_url: Option<&str>) -> Vec<&'static str> {
  let lower = download_url.unwrap_or("").to_lowercase();
  if is_douyin_url(&lower) {
    vec!["https://www.douyin.com/", "https://www.iesdouyin.com/"]
  } else if lower.contains("tiktok.com") {
    vec!["https://www.tiktok.com/"]
  } else if lower.contains("bilibili.com") || lower.contains("b23.tv") {
    vec!["https://www.bilibili.com/", "https://b23.tv/"]
  } else if lower.contains("youtube.com") || lower.contains("youtu.be") {
    vec![
      "https://www.youtube.com/",
      "https://www.google.com/",
      "https://youtu.be/",
    ]
  } else {
    Vec::new()
  }
}

/// 按设置拼文件名模板（yt-dlp -o）。
/// 六个组件（上传者/上传日期/标题/视频ID/播放量/平台）按 filename_order
/// （用户勾选顺序）用下划线连接；未记录顺序的已启用组件按固定顺序补后
/// （兼容旧配置）；全部关闭时兜底 `%(id)s`（否则同名互相覆盖，
/// yt-dlp 会判「已下载」跳过）。
fn build_filename_template(settings: &DownloadSettings) -> String {
  // (键, yt-dlp 模板片段)；顺序 = 兜底固定顺序
  let candidates: [(&str, &str); 6] = [
    ("uploader", "%(uploader|Unknown)s"),
    ("upload_date", "%(upload_date>%Y%m%d|NA)s"),
    ("title", "%(title).80B"),
    ("video_id", "%(id)s"),
    ("view_count", "%(view_count|NA)s"),
    // extractor 为 yt-dlp 平台名（Youtube/TikTok/Douyin/BiliBili 等）
    ("platform", "%(extractor_key|Unknown)s"),
  ];
  let enabled = |key: &str| -> bool {
    match key {
      "uploader" => settings.filename_include_uploader,
      "upload_date" => settings.filename_include_upload_date,
      "title" => settings.filename_include_title,
      "video_id" => settings.filename_include_video_id,
      "view_count" => settings.filename_include_view_count,
      "platform" => settings.filename_include_platform,
      _ => false,
    }
  };
  let mut chosen: Vec<&str> = Vec::new();
  // 1) 按 filename_order（用户勾选顺序）拼已启用组件
  for key in &settings.filename_order {
    if let Some((_, tpl)) = candidates.iter().find(|(k, _)| k == key) {
      if enabled(key) && !chosen.contains(tpl) {
        chosen.push(tpl);
      }
    }
  }
  // 2) 已启用但不在顺序清单里的组件，按固定顺序补到后面（兼容旧配置）
  for (k, tpl) in candidates.iter() {
    if enabled(k) && !chosen.contains(tpl) {
      chosen.push(tpl);
    }
  }
  if chosen.is_empty() {
    "%(id)s.%(ext)s".to_string()
  } else {
    format!("{}.%(ext)s", chosen.join("_"))
  }
}

/// 从 URL 判定平台中文名（下载报告「平台」字段用）
fn platform_label(url: &str) -> &'static str {
  let lower = url.to_lowercase();
  if is_douyin_url(&lower) {
    "抖音"
  } else if lower.contains("tiktok.com") {
    "TikTok"
  } else if lower.contains("bilibili.com") || lower.contains("b23.tv") {
    "哔哩哔哩"
  } else if lower.contains("youtube.com") || lower.contains("youtu.be") {
    "YouTube"
  } else if lower.contains("novelquickapp.com/s/")
    || lower.contains("hainanyuyue.com/s/")
    || lower.contains("hainanyuyue.com/share/")
  {
    "红果短剧"
  } else if lower.contains("wco") {
    "WCOStream"
  } else {
    "其他"
  }
}

/// 追加一条下载成功报告到下载目录的「下载报告.txt」（不覆盖，只追加）。
/// 每条以分隔线开头，字段：下载时间/作者/标题/链接/播放量/评论/平台/存放路径。
/// 平台不提供的统计项写「未提供」。
fn append_download_report(
  output_dir: &std::path::Path,
  url: &str,
  title: Option<&str>,
  uploader: Option<&str>,
  view_count: Option<u64>,
  comment_count: Option<u64>,
  file_path: &std::path::Path,
) {
  let fmt_count = |v: Option<u64>| -> String {
    match v {
      Some(n) => {
        // 千分位
        let s = n.to_string();
        let mut out = String::new();
        let bytes = s.as_bytes();
        for (i, c) in s.chars().enumerate() {
          if i > 0 && (bytes.len() - i) % 3 == 0 {
            out.push(',');
          }
          out.push(c);
        }
        out
      }
      None => "未提供".to_string(),
    }
  };
  let line = format!(
    "──────────────────────────\n下载时间: {}\n作者: {}\n标题: {}\n链接: {}\n播放量: {}\n评论: {}\n平台: {}\n存放路径: {}\n\n",
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
    uploader.unwrap_or("未知"),
    title.unwrap_or("未知"),
    url,
    fmt_count(view_count),
    fmt_count(comment_count),
    platform_label(url),
    file_path.display(),
  );
  let report_path = output_dir.join("下载报告.txt");
  match std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&report_path)
    .and_then(|mut f| {
      use std::io::Write;
      f.write_all(line.as_bytes())
    }) {
    Ok(_) => log::info!("[video_download] 下载报告已追加: {}", report_path.display()),
    Err(e) => log::warn!("[video_download] 下载报告写入失败: {e}"),
  }
}

/// Cookie 导出结果：文件路径 + 实际提供账号（供代理跟随）+ 任务列表展示的来源描述
struct CookieExportOutcome {
  path: PathBuf,
  provider: Option<i64>,
  source_desc: String,
}

/// 用 yt-dlp 从本地 Chromium profile 目录直读 Cookie（窗口未开时的本地兜底）：
/// --cookies-from-browser chrome:<user_data>:Default 读库+解密，按 cookie_url
/// 的域过滤导出，写成 Netscape 格式。
async fn extract_cookies_via_ytdlp(
  yt_dlp_path: &std::path::Path,
  browser_arg: &str,
  output_path: &std::path::Path,
  cookie_url: &str,
) -> Result<usize, String> {
  let tmp_path = output_path.with_extension("tmp.txt");
  let _ = std::fs::remove_file(&tmp_path);

  let mut cmd = tokio::process::Command::new(yt_dlp_path);
  cmd
    .arg("--cookies-from-browser")
    .arg(browser_arg)
    .arg("--cookies")
    .arg(&tmp_path)
    .arg("--skip-download")
    .arg("--no-warnings")
    .arg("--no-playlist")
    .arg(cookie_url)
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());

  #[cfg(target_os = "windows")]
  {
    cmd.creation_flags(0x08000000);
  }

  // 本地读库 + 写 cookie 文件，10 秒绰绰有余
  let output = tokio::time::timeout(std::time::Duration::from_secs(10), cmd.output())
    .await
    .map_err(|_| "yt-dlp 提取 Cookie 超时（10秒）".to_string())?
    .map_err(|e| format!("yt-dlp 进程启动失败: {}", e))?;

  if !tmp_path.exists() {
    let stderr = String::from_utf8_lossy(&output.stderr);
    return Err(format!(
      "yt-dlp 未生成 Cookie 文件: {}",
      stderr.lines().next().unwrap_or("未知错误")
    ));
  }

  let content =
    std::fs::read_to_string(&tmp_path).map_err(|e| format!("读取临时 Cookie 文件失败: {}", e))?;
  let count = content
    .lines()
    .filter(|l| !l.starts_with('#') && l.contains('\t'))
    .count();

  std::fs::rename(&tmp_path, output_path).map_err(|e| format!("移动 Cookie 文件失败: {}", e))?;
  Ok(count)
}

/// 嗅探来源窗口已关闭时的本地兜底（2026-12-14 用户要求恢复）：账号开了视频
/// 嗅探 → 从该窗口 profile 的本地数据读 Cookie。链路：yt-dlp 直读 profile
/// （最全面）→ CDP（窗口其实开着时）→ SQLite（bwbrowser 统一 Cookie 库兜底）。
/// 成功后 Cookie 已写入 cookie_path，由调用方做平台把关。
async fn try_export_profile_fresh(
  profile: &crate::profile::types::BrowserProfile,
  cookie_path: &std::path::Path,
  cookie_url: &str,
) -> Result<(), String> {
  let profile_id = profile.id.to_string();
  let profiles_dir = crate::profile::manager::ProfileManager::instance().get_profiles_dir();
  let user_data_dir = profile.get_profile_data_path(&profiles_dir);

  // 1) yt-dlp 直读 profile（最全面，含登录 Cookie）
  if !cookie_url.is_empty() {
    let yt_dlp = tools_dir().join(yt_dlp_filename());
    if yt_dlp.exists() && user_data_dir.exists() {
      let arg = format!("chrome:{}:Default", user_data_dir.to_string_lossy());
      match extract_cookies_via_ytdlp(&yt_dlp, &arg, cookie_path, cookie_url).await {
        Ok(count) if count > 0 => {
          log::info!(
            "[video_download] Cookie 已刷新（yt-dlp 直读 profile「{}」，{} 条）",
            profile.name,
            count
          );
          return Ok(());
        }
        Ok(_) => log::warn!(
          "[video_download] yt-dlp 提取到 0 条（{}），尝试 CDP",
          profile.name
        ),
        Err(e) => log::warn!("[video_download] yt-dlp 提取 Cookie 失败: {}，尝试 CDP", e),
      }
    }
  }

  // 2) CDP 实时导出（窗口其实开着但 process_id 缺登记时能救回）
  let cdp_match_urls = cookie_match_urls(if cookie_url.is_empty() {
    None
  } else {
    Some(cookie_url)
  });
  match crate::cookie_sync::export_cookies_via_cdp(profile, &cdp_match_urls).await {
    Ok(cookie_json) => {
      let cookies: Vec<serde_json::Value> =
        serde_json::from_str(&cookie_json).map_err(|e| format!("解析 cookie 失败: {e}"))?;
      log::info!(
        "[video_download] 通过 CDP 导出到 {} 条 cookie",
        cookies.len()
      );
      let txt = cookies_to_netscape(&cookies);
      std::fs::write(cookie_path, txt).map_err(|e| format!("写入 cookie 文件失败: {e}"))?;
      Ok(())
    }
    Err(cdp_err) => {
      // 3) SQLite 数据库兜底（bwbrowser 统一 Cookie 库）
      log::warn!("[video_download] CDP 导出失败: {cdp_err}，回退 SQLite");
      let result = crate::cookie_manager::CookieManager::read_cookies(&profile_id)
        .map_err(|e| format!("Cookie 导出失败（CDP 不可用，SQLite: {e}）"))?;
      let all_cookies: Vec<crate::cookie_manager::UnifiedCookie> =
        result.domains.into_iter().flat_map(|d| d.cookies).collect();
      log::info!(
        "[video_download] 从 Cookie 数据库读取到 {} 条 cookie",
        all_cookies.len()
      );
      let txt = crate::cookie_manager::CookieManager::format_netscape_cookies(&all_cookies);
      std::fs::write(cookie_path, txt).map_err(|e| format!("写入 cookie 文件失败: {e}"))?;
      Ok(())
    }
  }
}

/// 账号后台是否配置了登录节点（只查字段，不启动 Xray 侧车）。
/// 手填候选排序用：有节点的账号优先，保证下载 IP 与 Cookie 会话同源
/// （直连 IP 拿着有效 Cookie 也会被 YouTube 人机验证拦截，2026-12-14 实测）。
async fn account_has_proxy_node(account_id: i64) -> bool {
  match crate::bwbrowser_cloud::BWBROWSER_AUTH
    .get_account_detail(account_id)
    .await
  {
    Ok(d) => d
      .proxy_node
      .as_deref()
      .map(|s| !s.trim().is_empty())
      .unwrap_or(false),
    Err(_) => false,
  }
}

/// 当前登录用户名下的云端账号 id 集合（归属隔离，2026-12-15 用户拍板
/// 「按归属隔离，自己用自己的」）。服务端按 owner_id=当前用户 过滤，管理员
/// 传自己的 uid 也拿不到全公司账号，因此这台机器上其它归属人的 profile 不会
/// 被手填/批量候选池拿来提取 Cookie（12-14 精简 Cookie 链后，本地 profile
/// 遍历事实上又形成了一种共享池，这里补上归属边界）。
/// 60 秒缓存：一次下载任务的重试轮次（YouTube 最多 6 轮）不必反复拉列表，
/// 也不至于账号归属变动后长期不生效。
type OwnedAccountIdsCache =
  std::sync::Mutex<Option<(std::time::Instant, std::collections::HashSet<i64>)>>;
static OWNED_ACCOUNT_IDS_CACHE: once_cell::sync::Lazy<OwnedAccountIdsCache> =
  once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));
const OWNED_ACCOUNT_IDS_TTL_SECS: u64 = 60;

async fn owned_account_ids() -> Option<std::collections::HashSet<i64>> {
  if let Ok(g) = OWNED_ACCOUNT_IDS_CACHE.lock() {
    if let Some((t, ids)) = g.as_ref() {
      if t.elapsed().as_secs() < OWNED_ACCOUNT_IDS_TTL_SECS {
        return Some(ids.clone());
      }
    }
  }
  let uid = crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id()?;
  if uid <= 0 {
    return None;
  }
  // 服务端 page_size 硬上限 200，按页拉全，避免账号多的时候漏掉后半段。
  const PAGE_SIZE: i32 = 200;
  let mut set: std::collections::HashSet<i64> = std::collections::HashSet::new();
  for page in 1..=50 {
    let resp = crate::bwbrowser_cloud::BWBROWSER_AUTH
      .list_cloud_accounts(
        page, PAGE_SIZE, None, None, Some(uid), None, None, None, None, None,
      )
      .await
      .ok()?;
    let accounts = resp.accounts.unwrap_or_default();
    let got = accounts.len();
    for a in accounts {
      // 「自己用自己的」（2026-12-16 收窄）：只收主归属=我的账号。
      // 服务端按 owner_id 过滤后还会做主/子账号家族展开——名下母账号的
      // 子账号即使归属别人也会被附加进返回（2026-12-16 实测：bjz 名下
      // 1769 的子账号 1416 归属 dhq，混进候选池被提取 Cookie）。家族
      // 附加行带的是真实 owner_id，在这里精确收窄。
      if a.id > 0 && a.owner_id == Some(uid) {
        set.insert(a.id);
      }
    }
    if got < PAGE_SIZE as usize {
      break;
    }
  }
  if let Ok(mut g) = OWNED_ACCOUNT_IDS_CACHE.lock() {
    *g = Some((std::time::Instant::now(), set.clone()));
  }
  Some(set)
}

/// 从 profile 名后缀解析云端账号 id（`xxx_<账号id>`）；本地自建 profile 返回 None。
fn profile_account_id(profile_name: &str) -> Option<i64> {
  profile_name
    .rsplit_once('_')
    .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
    .filter(|id| *id > 0)
}

/// 平台显示名（任务操作建议文案用）
fn platform_display_name(platform_tag: &str) -> &'static str {
  match platform_tag {
    "douyin" => "抖音",
    "tiktok" => "TikTok",
    "bilibili" => "B站",
    _ => "YouTube",
  }
}

/// 保底登录窗口的平台起始页：下载哪个平台就开哪个站，员工点登录即可
fn login_helper_start_url(platform_tag: &str) -> &'static str {
  match platform_tag {
    "douyin" => "https://www.douyin.com",
    "tiktok" => "https://www.tiktok.com",
    "bilibili" => "https://www.bilibili.com",
    _ => "https://www.youtube.com",
  }
}

/// 保底登录窗口（2026-12-16 三层兜底第 3 层，用户拍板「全部自动弹」）：
/// 固定名本地 profile，不绑云端账号、不属于任何归属人——每台机器自己的，
/// 不违反归属隔离。名字无 _账号id 后缀 → 嗅探扩展默认注入
/// （is_profile_sniffer_allowed 对本地 profile 放行）、手填候选池放行
/// （profile_account_id 返回 None）：员工在里面对平台登录后，嗅探入口和
/// 手填兜底两条路都能用它的登录态。直连起步（用户拍板），YouTube 直连
/// 下载仍可能遇人机验证，节点方案后续再议。
static LAST_LOGIN_WINDOW_LAUNCH: once_cell::sync::Lazy<
  std::sync::Mutex<Option<std::time::Instant>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));
const LOGIN_WINDOW_DEDUPE_SECS: u64 = 300;
const LOGIN_HELPER_PROFILE_NAME: &str = "下载登录助手";

/// 自动弹出保底登录窗口（5 分钟去重：批量任务一次失败一排，不能连弹）。
/// 创建失败/内核未下载时静默降级为 false（任务建议文案仍然保留）。
/// 注意：create_profile_with_group / launch_browser_profile_impl 都吃具体
/// 类型 AppHandle（非泛型），所以这里从 ai_agent::APP_HANDLE 全局拿句柄，
/// 不经 export 泛型参数转发。
async fn open_login_helper_window(
  platform_tag: &str,
  task_id: Option<&str>,
  log_task: &impl Fn(&str),
) -> bool {
  {
    let mut last = match LAST_LOGIN_WINDOW_LAUNCH.lock() {
      Ok(g) => g,
      Err(_) => return false,
    };
    if let Some(t) = last.as_ref() {
      if t.elapsed().as_secs() < LOGIN_WINDOW_DEDUPE_SECS {
        log_task("保底登录窗口刚弹过（5 分钟去重窗口内），本次跳过自动弹出");
        return false;
      }
    }
    *last = Some(std::time::Instant::now());
  }

  let app = match crate::ai_agent::APP_HANDLE.get() {
    Some(a) => a,
    None => {
      log_task("保底登录窗口启动失败：应用句柄尚未初始化");
      return false;
    }
  };

  let pm = crate::profile::manager::ProfileManager::instance();
  let profile = match pm.list_profiles() {
    Ok(profiles) => profiles
      .into_iter()
      .find(|p| p.name == LOGIN_HELPER_PROFILE_NAME),
    Err(_) => None,
  };
  let profile = match profile {
    Some(p) => p,
    None => {
      // 首次：自动创建（wayfern 内核，取一个已下载的版本；无内核则降级）
      let version = crate::downloaded_browsers_registry::get_downloaded_browser_versions(
        "wayfern".to_string(),
      )
      .ok()
      .and_then(|v| v.into_iter().next());
      let Some(version) = version else {
        log_task("保底登录窗口创建失败：没有已下载的浏览器内核");
        return false;
      };
      match pm
        .create_profile_with_group(
          app,
          LOGIN_HELPER_PROFILE_NAME,
          "wayfern",
          &version,
          "stable",
          None,
          None,
          None,
          None,
          false,
          None,
          None,
        )
        .await
      {
        Ok(p) => p,
        Err(e) => {
          log_task(&format!("保底登录窗口创建失败: {e}"));
          return false;
        }
      }
    }
  };

  // 登录窗口固定直连（2026-12-16 用户拍板「和其他无节点账号一样走直连」）：
  // 11:40 版本曾自动往这个 profile 挂云端代理，坏节点会导致整窗断网
  // （实测挂了 cloud_1289 后窗口显示「Connect to the internet」）。现在
  // 任何残留代理统一清掉——这个 profile 是固定用途的直连窗口，不承载用户
  // 手动代理配置；要代理登录请直接用账号窗口。
  if profile
    .proxy_id
    .as_deref()
    .map(|s| !s.trim().is_empty())
    .unwrap_or(false)
  {
    log_task(&format!(
      "清理登录窗口残留代理 {}（旧版自动挂载，坏节点会导致断网），固定直连",
      profile.proxy_id.as_deref().unwrap_or("")
    ));
    let _ = pm
      .update_profile_proxy(app.clone(), &profile.id.to_string(), None)
      .await;
  }

  let start_url = login_helper_start_url(platform_tag);
  // 开小窗（980x760）并自动避开主程序窗口，不全屏不遮挡（2026-12-16 用户要求）
  // 硬件加速 Some(true)：登录页面渲染更流畅（WebGL 指纹后端不动，只加合成/光栅 GPU 开关）
  let options = crate::browser_runner::LaunchOptions {
    gate: crate::launch_gate::FingerprintGate::Advisory,
    window_override: Some((980, 760)),
    gpu_acceleration: Some(true),
    ..Default::default()
  };
  match crate::browser_runner::launch_browser_profile_impl(
    app.clone(),
    profile,
    Some(start_url.to_string()),
    options,
  )
  .await
  {
    Ok(_) => {
      log_task(&format!(
        "已自动打开保底登录窗口「{LOGIN_HELPER_PROFILE_NAME}」（起始页 {start_url}），请在窗口里登录后重新发起下载"
      ));
      let _ = app.emit(
        "video-download:login-window-opened",
        &serde_json::json!({
          "profileName": LOGIN_HELPER_PROFILE_NAME,
          "startUrl": start_url,
          "platform": platform_tag,
          "taskId": task_id,
        }),
      );
      true
    }
    Err(e) => {
      log_task(&format!("保底登录窗口启动失败: {e}"));
      false
    }
  }
}

// 近期被目标平台判定 Cookie 失效的账号（yt-dlp 报 cookies invalid / 人机验证
// 后登记）：本地库里的 Cookie 可能已被浏览器轮换作废（yt-dlp 的警告原话
// "no longer valid ... rotated in the browser"），同一轮重试继续用它只会死磕
// 同一个过期账号。key=账号 id，value=登记时间，TTL 内候选遍历跳过。
static FAILED_COOKIE_PROVIDERS: once_cell::sync::Lazy<
  std::sync::Mutex<std::collections::HashMap<i64, std::time::Instant>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));
const FAILED_COOKIE_PROVIDER_TTL_SECS: u64 = 15 * 60;

fn record_failed_cookie_provider(account_id: i64) {
  if let Ok(mut m) = FAILED_COOKIE_PROVIDERS.lock() {
    m.insert(account_id, std::time::Instant::now());
  }
}

fn is_recently_failed_provider(account_id: i64) -> bool {
  if let Ok(m) = FAILED_COOKIE_PROVIDERS.lock() {
    if let Some(t) = m.get(&account_id) {
      return t.elapsed().as_secs() < FAILED_COOKIE_PROVIDER_TTL_SECS;
    }
  }
  false
}

/// profile 本地 Cookie 库的修改时间（新 Chromium 在 Default/Network/Cookies，
/// 旧版在 Default/Cookies）：越新说明该窗口最近被用过，本地 Cookie 越可能
/// 还没被源站轮换作废。读不到按最旧处理（排最后）。
fn profile_cookie_mtime(profile: &crate::profile::types::BrowserProfile) -> std::time::SystemTime {
  let profiles_dir = crate::profile::manager::ProfileManager::instance().get_profiles_dir();
  let user_data = profile.get_profile_data_path(&profiles_dir);
  [
    user_data.join("Default").join("Network").join("Cookies"),
    user_data.join("Default").join("Cookies"),
  ]
  .iter()
  .filter_map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
  .max()
  .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
}

/// Cookie 提取（2026-12-14 精简后只认本地 profile，不再有云端快照/共享池）。
/// ① 用户在某个窗口点嗅探「下载」按钮时，扩展分身随请求上报该窗口的
/// profile id——锁定这个窗口 CDP 实时导出（窗口关了则读同账号本地库）。
/// ② 批量/手填入口没有窗口身份，才降级遍历本机 profile：只取「归属当前
/// 登录用户 + 开了视频嗅探」的账号（2026-12-15 归属隔离），逐个尝试直到
/// platform_check 通过。旧「候选账号链 + 公司共享池」两级降级已整体移除。
async fn export_vps_cookies_to_file<R: Runtime>(
  _force_refresh: bool,
  dl: &VideoDownloader,
  _app: &tauri::AppHandle<R>, // 2026-12-14 Cookie 链精简后不再用 AppHandle，保留占位（按位置传参，调用点不受影响）
  download_url: Option<&str>,
  task_log_path: Option<&std::path::Path>,
  // 嗅探来源窗口的 profile id（Some = 用户点该窗口嗅探下载按钮）
  sniffer_profile_id: Option<&str>,
  // 关联任务的 id（Some = 用户可见的下载任务）：失败操作建议写到任务上 +
  // 保底登录窗口只对用户交互任务自动弹出；AI 洗稿等后台链路传 None。
  task_id: Option<&str>,
) -> Result<CookieExportOutcome, String> {
  // 返回值：cookie 文件路径 + 窗口归属账号 id（从 profile 名后缀解析，供代理
  // 跟随使用，无法识别时 None）+ 来源描述。
  // 任务日志辅助：Cookie 来源链路的关键节点直接写进 download_<task>.log，
  // 方便用户排查「这次 Cookie 是从哪个窗口提取的」。
  // （log::info! 在发布包里被 tauri_plugin_log Off 吞掉，任务日志是唯一可见落点）
  let log_task = move |msg: &str| {
    if let Some(p) = task_log_path {
      let line = format!(
        "[{}] [Cookie来源] {}\n",
        chrono::Local::now().format("%H:%M:%S"),
        msg
      );
      let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(p)
        .and_then(|mut f| {
          use std::io::Write;
          f.write_all(line.as_bytes())
        });
    }
  };

  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles = pm.list_profiles().map_err(|e| e.to_string())?;

  // 按平台分文件缓存 cookie，避免 YouTube 的 cookie 覆盖抖音的
  let platform_tag = match download_url {
    Some(u) => {
      let lower = u.to_lowercase();
      if is_douyin_url(&lower) {
        "douyin"
      } else if lower.contains("tiktok.com") {
        "tiktok"
      } else if lower.contains("bilibili.com") || lower.contains("b23.tv") {
        "bilibili"
      } else {
        "youtube"
      }
    }
    None => "youtube",
  };
  let cookie_path = tools_dir().join(format!("cookies_{}.txt", platform_tag));

  // 平台登录态把关：要求导出结果含目标平台 cookie（YouTube 还须有登录会话），
  // 不满足视为无有效登录态（嗅探直取失败）。
  let platform_check = |txt: &str| -> bool {
    let lower = txt.to_lowercase();
    let has_domain = match platform_tag {
      "douyin" => lower.contains("douyin.com"),
      "tiktok" => lower.contains("tiktok.com"),
      // bilibili：必须有 SESSDATA（B 站登录会话标志）才算平台 Cookie——
      // 只查域名会把窗口 profile 里浏览过 B 站留下的游客 Cookie 当成有效
      // 来源（如 YouTube 窗口的杂烩导出）（2026-12-06 实测踩坑）。
      "bilibili" => lower.contains("bilibili.com") && lower.contains("sessdata"),
      _ => lower.contains("youtube.com") || lower.contains("google.com"),
    };
    // YouTube 游客 cookie 必触发人机验证，必须有登录会话（SID 系）才值得用
    // bilibili 同理：游客 cookie 下不了登录/大会员内容，必须 SESSDATA 才算数
    if platform_tag == "youtube" || platform_tag == "bilibili" {
      has_domain
        && (lower.contains("psid") || lower.contains("sapisid") || lower.contains("sessdata"))
    } else {
      has_domain
    }
  };
  // ===== 嗅探来源窗口直取（唯一 Cookie 来源）=====
  // 用户在某个窗口里点嗅探「下载」按钮时，扩展分身随请求上报了该窗口的
  // profile id——直接锁定这个窗口 CDP 实时导出（运行窗口扫描已随前台焦点
  // 猜测一并移除：点下载那一刻焦点早已切回主程序，猜测多窗口下天然不可靠）。
  if let Some(spid) = sniffer_profile_id.filter(|s| !s.trim().is_empty()) {
    if let Some(sp) = profiles.iter().find(|p| p.id.to_string() == spid) {
      let match_urls_sniff = cookie_match_urls(download_url);
      let t_sniff = std::time::Instant::now();
      if sp.process_id.is_some() || crate::profile::trash::is_running_locally(sp) {
        match crate::cookie_sync::export_cookies_via_cdp(sp, &match_urls_sniff).await {
          Ok(cookie_json) => {
            let sniff_ms = t_sniff.elapsed().as_millis();
            let parsed: Result<Vec<serde_json::Value>, _> = serde_json::from_str(&cookie_json);
            match parsed {
              Ok(cookies) => {
                let txt = cookies_to_netscape(&cookies);
                if platform_check(&txt) {
                  std::fs::write(&cookie_path, &txt)
                    .map_err(|e| format!("写入 cookie 文件失败: {e}"))?;
                  dl.set_last_cookie_time(now_secs()).await;
                  log::info!(
                    "[video_download] Cookie 来自嗅探来源窗口「{}」（用户点下载的窗口，CDP 实时导出 {}ms，{} 条）",
                    sp.name,
                    sniff_ms,
                    cookies.len()
                  );
                  log_task(&format!(
                    "✓ Cookie 来自嗅探来源窗口「{}」（用户点下载按钮的窗口，CDP 实时导出 {sniff_ms}ms，{} 条）",
                    sp.name,
                    cookies.len()
                  ));
                  let aid = sp
                    .name
                    .rsplit_once('_')
                    .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
                    .filter(|id| *id > 0);
                  return Ok(CookieExportOutcome {
                    path: cookie_path,
                    provider: aid,
                    source_desc: format!("嗅探窗口「{}」", sp.name),
                  });
                }
                log_task(&format!(
                  "嗅探来源窗口「{}」无目标平台登录 Cookie（{} 条，{sniff_ms}ms）",
                  sp.name,
                  cookies.len()
                ));
                if let Some(tid) = task_id {
                  dl.set_task_advice(
                    tid,
                    format!(
                      "请在窗口「{}」里登录 {} 后重新点下载（此入口只使用你点的这个窗口的登录态，不会自动换号）",
                      sp.name,
                      platform_display_name(platform_tag)
                    ),
                  )
                  .await;
                }
              }
              Err(e) => {
                log_task(&format!(
                  "嗅探来源窗口「{}」CDP cookie 解析失败: {e}",
                  sp.name
                ));
                if let Some(tid) = task_id {
                  dl.set_task_advice(
                    tid,
                    format!(
                      "请在窗口「{}」里登录 {} 后重新点下载（此入口只使用你点的这个窗口的登录态，不会自动换号）",
                      sp.name,
                      platform_display_name(platform_tag)
                    ),
                  )
                  .await;
                }
              }
            }
          }
          Err(e) => {
            log_task(&format!("嗅探来源窗口「{}」CDP 导出失败: {e}", sp.name));
            if let Some(tid) = task_id {
              dl.set_task_advice(
                tid,
                format!(
                  "请确认窗口「{}」已打开并登录 {}，然后重新点下载（此入口只使用你点的这个窗口的登录态，不会自动换号）",
                  sp.name,
                  platform_display_name(platform_tag)
                ),
              )
              .await;
            }
          }
        }
      } else {
        log_task(&format!("嗅探来源窗口「{}」已关闭", sp.name));
        // 窗口没开 + 账号开了视频嗅探 → 从该窗口 profile 的本地 Cookie 库
        // 读取（yt-dlp 直读 → CDP → SQLite 兜底）（2026-12-14 用户要求恢复）
        if crate::video_sniffer_settings::is_profile_sniffer_allowed(&sp.name) {
          log_task("账号已开启视频嗅探 → 从本地 profile 读取 Cookie");
          match try_export_profile_fresh(sp, &cookie_path, download_url.unwrap_or("")).await {
            Ok(()) => {
              let txt = std::fs::read_to_string(&cookie_path).unwrap_or_default();
              if platform_check(&txt) {
                dl.set_last_cookie_time(now_secs()).await;
                let aid = sp
                  .name
                  .rsplit_once('_')
                  .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
                  .filter(|id| *id > 0);
                log_task(&format!(
                  "✓ Cookie 来自嗅探来源窗口「{}」本地 profile（窗口未开）",
                  sp.name
                ));
                return Ok(CookieExportOutcome {
                  path: cookie_path,
                  provider: aid,
                  source_desc: format!("嗅探窗口「{}」本地", sp.name),
                });
              }
              log_task("本地 profile 读取的 Cookie 无目标平台登录态，视为提取失败");
              if let Some(tid) = task_id {
                dl.set_task_advice(
                  tid,
                  format!(
                    "窗口「{}」已关闭且本地 Cookie 无 {} 登录态：请重新打开该窗口并登录 {} 后重新点下载",
                    sp.name,
                    platform_display_name(platform_tag),
                    platform_display_name(platform_tag)
                  ),
                )
                .await;
              }
            }
            Err(e) => {
              log_task(&format!("本地 profile Cookie 读取失败: {e}"));
              if let Some(tid) = task_id {
                dl.set_task_advice(
                  tid,
                  format!(
                    "窗口「{}」已关闭且本地 Cookie 读取失败：请重新打开该窗口并登录 {} 后重新点下载",
                    sp.name,
                    platform_display_name(platform_tag)
                  ),
                )
                .await;
              }
            }
          }
        } else {
          log_task("账号未开启视频嗅探，窗口未开时不读本地 Cookie");
        }
      }
    } else {
      log_task(&format!("嗅探来源窗口 profile {spid} 不在本机"));
    }
  }

  // 没有嗅探窗口身份（手填/批量入口）：从「开了视频嗅探、且归属当前登录
  // 用户」的账号本地 profile 读 Cookie（2026-12-14 21:26 用户拍板，
  // 2026-12-15 补归属隔离）。仅本地读取——无云端候选清单、无服务端快照、
  // 无共享池；逐个尝试直到 platform_check 通过（拿到目标平台登录态），
  // 全失败才报错走访客裸跑。
  if sniffer_profile_id
    .filter(|s| !s.trim().is_empty())
    .is_none()
  {
    // 归属隔离（2026-12-15 用户拍板「按归属隔离，自己用自己的」）：候选池
    // 只保留当前登录用户名下的云端账号 profile，管理员也不越界到全公司。
    // 本地自建 profile（名字无 _账号id 后缀）不属于任何云端归属人，天然是
    // 本机使用者自己的，照旧放行。拿不到归属集合（未登录/云端不可用）时不
    // 放行任何云端账号，宁可让员工在已登录窗口点嗅探「下载」按钮，也不冒
    // 越界用别人 Cookie 的风险。
    let owned_ids = owned_account_ids().await;
    match &owned_ids {
      Some(s) => log_task(&format!(
        "归属隔离：当前用户名下 {} 个云端账号参与 Cookie 候选",
        s.len()
      )),
      None => log_task(
        "归属隔离：未能获取当前用户账号归属（未登录/云端不可用），云端账号候选全部跳过；请在已登录的窗口里点嗅探「下载」按钮发起下载",
      ),
    }
    // 有后台节点的账号排前面：Cookie 与下载 IP 同源，避免直连 IP 触发
    // 人机验证（2026-12-14 21:32 实测：3873 Cookie 有效但无节点→直连→挂）
    let mut node_first: Vec<&crate::profile::types::BrowserProfile> = Vec::new();
    let mut node_less: Vec<&crate::profile::types::BrowserProfile> = Vec::new();
    for p in profiles.iter().filter(|p| {
      if !crate::video_sniffer_settings::is_profile_sniffer_allowed(&p.name) {
        return false;
      }
      match profile_account_id(&p.name) {
        Some(aid) => owned_ids.as_ref().is_some_and(|s| s.contains(&aid)),
        None => true,
      }
    }) {
      let aid = p
        .name
        .rsplit_once('_')
        .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
        .filter(|id| *id > 0);
      let has_node = match aid {
        Some(a) => account_has_proxy_node(a).await,
        None => false,
      };
      if has_node {
        node_first.push(p);
      } else {
        node_less.push(p);
      }
    }
    // 分区内按本地 Cookie 库更新时间降序：最近被用过的窗口，其 Cookie 最
    // 可能还没被源站轮换作废（2026-12-14 实测：1750 本地 Cookie 过期被判
    // invalid，3984 的新鲜 Cookie 一次过）
    node_first.sort_by_key(|p| std::cmp::Reverse(profile_cookie_mtime(p)));
    node_less.sort_by_key(|p| std::cmp::Reverse(profile_cookie_mtime(p)));
    // 近期被判 Cookie 失效的账号挪到最后兜底：先试没失败过的候选，全失败
    // 了再回头死马当活马医（账号可能在窗口里重新登录过）
    let ordered: Vec<&crate::profile::types::BrowserProfile> =
      node_first.into_iter().chain(node_less).collect();
    let (tryable, degraded): (Vec<_>, Vec<_>) = ordered.into_iter().partition(|p| {
      let aid = p
        .name
        .rsplit_once('_')
        .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
        .filter(|id| *id > 0);
      match aid {
        Some(a) => !is_recently_failed_provider(a),
        None => true,
      }
    });
    // 本次实际尝试过的窗口名（失败建议文案列出可登录的窗口清单）
    let mut tried_names: Vec<String> = Vec::new();
    for sp in tryable.into_iter().chain(degraded) {
      tried_names.push(sp.name.clone());
      let aid_for_log = sp
        .name
        .rsplit_once('_')
        .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
        .filter(|id| *id > 0);
      let degraded_note = if aid_for_log
        .map(is_recently_failed_provider)
        .unwrap_or(false)
      {
        "（近期 Cookie 失效记录在案，兜底重试）"
      } else {
        ""
      };
      log_task(&format!(
        "手填任务：尝试从视频嗅探账号「{}」本地 profile 读取 Cookie{}",
        sp.name, degraded_note
      ));
      match try_export_profile_fresh(sp, &cookie_path, download_url.unwrap_or("")).await {
        Ok(()) => {
          let txt = std::fs::read_to_string(&cookie_path).unwrap_or_default();
          if platform_check(&txt) {
            dl.set_last_cookie_time(now_secs()).await;
            let aid = sp
              .name
              .rsplit_once('_')
              .and_then(|(_, sfx)| sfx.parse::<i64>().ok())
              .filter(|id| *id > 0);
            log_task(&format!(
              "✓ Cookie 来自视频嗅探账号「{}」本地 profile",
              sp.name
            ));
            return Ok(CookieExportOutcome {
              path: cookie_path,
              provider: aid,
              source_desc: format!("嗅探账号「{}」本地", sp.name),
            });
          }
          log_task(&format!(
            "账号「{}」本地 Cookie 无目标平台登录态，换下一个",
            sp.name
          ));
        }
        Err(e) => log_task(&format!("账号「{}」本地读取失败: {e}", sp.name)),
      }
    }
    // 三层兜底（2026-12-16 用户拍板）第 2+3 层：候选全部失效时给出可登录
    // 窗口名单 + 自动弹出保底登录窗口（仅用户交互任务）。
    let platform_name = platform_display_name(platform_tag);
    if let Some(tid) = task_id {
      let advice = if tried_names.is_empty() {
        if owned_ids.is_none() {
          "未能获取你的账号归属（未登录云端/网络不可用）：请登录云端账号，或在一个已登录目标平台的窗口里点嗅探「下载」按钮发起下载".to_string()
        } else {
          format!(
            "你没有可用的视频嗅探账号窗口：请在账号列表为账号开启视频嗅探，或在一个已登录 {platform_name} 的窗口里点嗅探「下载」按钮发起下载"
          )
        }
      } else {
        // 文案分场景（2026-12-16 用户反馈：没开嗅探时唯一候选是登录助手，
        // 统一叫「视频嗅探账号」让人困惑）：登录助手单独措辞，嗅探账号照旧。
        let helper_tried = tried_names
          .iter()
          .any(|n| n == LOGIN_HELPER_PROFILE_NAME);
        let sniff: Vec<String> = tried_names
          .iter()
          .filter(|n| **n != LOGIN_HELPER_PROFILE_NAME)
          .take(5)
          .map(|n| format!("「{n}」窗口"))
          .collect();
        if helper_tried && sniff.is_empty() {
          format!(
            "还没有可用的登录态：请在「下载登录助手」窗口登录 {platform_name}，登录成功后点「重试」继续下载"
          )
        } else {
          let mut listed = sniff.join("、");
          if tried_names.len() > 5 {
            listed += &format!(" 等{}个窗口", tried_names.len());
          }
          if helper_tried {
            listed = format!("{listed}、「{LOGIN_HELPER_PROFILE_NAME}」窗口");
          }
          format!(
            "这些账号窗口的登录态均已失效：请在 {listed} 登录 {platform_name}，至少有一个窗口登录成功才能正常下载"
          )
        }
      };
      dl.set_task_advice(tid, advice).await;
      // 保底：自动弹出专用登录窗口（5 分钟去重在函数内），仅用户交互任务
      open_login_helper_window(platform_tag, Some(tid), &log_task).await;
    }
    return Err(
      "没有归属你名下的账号能提供目标平台登录 Cookie（各账号本地库均无有效登录态，其它归属人的账号不会使用）：请在目标平台已登录的窗口里点嗅探「下载」按钮发起下载".to_string(),
    );
  }
  Err(
    "嗅探来源窗口 Cookie 提取失败：请确认该窗口已登录目标平台且浏览器正在运行，再重新发起下载"
      .to_string(),
  )
}

/// 把 CDP 导出的 cookie JSON 数组转成 Netscape cookies.txt 格式
fn cookies_to_netscape(cookies: &[serde_json::Value]) -> String {
  let mut txt = String::from("# Netscape HTTP Cookie File\n");
  for c in cookies {
    let domain = c["domain"].as_str().unwrap_or("");
    let flag = if domain.starts_with('.') {
      "TRUE"
    } else {
      "FALSE"
    };
    let path = c["path"].as_str().unwrap_or("/");
    let secure = if c["secure"].as_bool().unwrap_or(false) {
      "TRUE"
    } else {
      "FALSE"
    };
    let expires = c["expires"].as_f64().unwrap_or(0.0) as u64;
    let name = c["name"].as_str().unwrap_or("");
    let value = c["value"].as_str().unwrap_or("");
    txt.push_str(&format!(
      "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
      domain, flag, path, secure, expires, name, value
    ));
  }
  txt
}

fn now_secs() -> i64 {
  use std::time::{SystemTime, UNIX_EPOCH};
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_secs() as i64)
    .unwrap_or(0)
}

/// 从文件名提取标题
fn extract_title_from_filename(filename: &str) -> Option<String> {
  // 格式: "标题 [id].mp4" 或 "标题.mp4"
  let path = std::path::Path::new(filename);
  let stem = path.file_stem()?.to_str()?;

  // 去掉末尾的 [id] 部分
  if let Some(bracket_pos) = stem.rfind(" [") {
    Some(stem[..bracket_pos].trim().to_string())
  } else {
    Some(stem.to_string())
  }
}

/// 终止指定 PID 的进程
fn kill_process(pid: u32) {
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let _ = Command::new("taskkill")
      .args(["/F", "/T", "/PID", &pid.to_string()])
      .stdout(Stdio::null())
      .stderr(Stdio::null())
      .creation_flags(0x08000000)
      .status();
  }
  #[cfg(not(windows))]
  {
    use nix::sys::signal::{self, Signal};
    use nix::unistd::Pid;
    let _ = signal::kill(Pid::from_raw(pid as i32), Signal::SIGTERM);
  }
}

/// 解析 yt-dlp 进度行
/// 格式: "[download]  12.3% of 52.0MiB at  2.1MiB/s ETA 00:00:20"
/// 或自定义模板: "[download]  12.3% of 54525952 at 2202009 ETA 20"
fn parse_progress(line: &str) -> Option<(f64, String, u64, u64)> {
  // 提取百分比：找 "%" 前面的数字
  let pct_end = line.find('%')?;
  let before_pct = &line[..pct_end];
  let pct_start = before_pct.rfind(|c: char| !c.is_ascii_digit() && c != '.' && c != ' ')? + 1;
  let progress_str = before_pct[pct_start..].trim();
  let progress: f64 = progress_str.parse().ok()?;

  // 提取总大小：找 "of " 后面的部分
  let of_pos = line.find(" of ")? + 4;
  let after_of = &line[of_pos..];
  // 找到 " at " 之前的是大小
  let at_pos = after_of.find(" at ")?;
  let size_str = after_of[..at_pos].trim();

  let (total, speed_text) = parse_size_and_speed(size_str, &after_of[at_pos + 4..]);

  let downloaded = if total > 0 && progress > 0.0 {
    (total as f64 * progress / 100.0) as u64
  } else {
    0
  };

  Some((progress, speed_text, downloaded, total))
}

/// 解析大小字符串和速度字符串
fn parse_size_and_speed(size_str: &str, rest: &str) -> (u64, String) {
  // 解析大小
  let total = parse_human_size(size_str);

  // 解析速度：取 "at " 后面到 ETA 之前的部分
  let speed_text = if let Some(eta_pos) = rest.find(" ETA") {
    rest[..eta_pos].trim().to_string()
  } else {
    rest.trim().to_string()
  };

  // 如果速度是纯数字（字节/秒），格式化为可读形式
  let speed_text =
    if speed_text.chars().all(|c| c.is_ascii_digit() || c == '.') && !speed_text.is_empty() {
      let bytes = speed_text.parse::<f64>().unwrap_or(0.0) as u64;
      format_size_per_sec(bytes)
    } else {
      speed_text
    };

  (total, speed_text)
}

fn parse_human_size(s: &str) -> u64 {
  // m3u8 估算大小形如 "~   1.98GiB"（~ 后跟多个空格），去掉 ~ 后必须再 trim，
  // 否则数字段从空格开始解析成 0 → 整个下载期间 total=0，前端不显示进度条。
  let s = s.trim().trim_start_matches('~').trim();
  if s.is_empty() {
    return 0;
  }

  // 找到数字和单位的分界
  let num_end = s
    .find(|c: char| !c.is_ascii_digit() && c != '.')
    .unwrap_or(s.len());
  let num: f64 = s[..num_end].parse().unwrap_or(0.0);
  // 单位只取第一个连续字母段：容错 "GiB in 00:00:32"（下载完成行）、
  // "MiB/s"（速度）这类带尾巴的写法，避免单位匹配不上按 1 计算成几字节。
  let unit = s[num_end..]
    .trim()
    .split(|c: char| !c.is_ascii_alphabetic())
    .next()
    .unwrap_or("")
    .to_lowercase();

  let multiplier: u64 = match unit.as_str() {
    "b" | "" => 1,
    "kib" | "ki" | "kb" | "k" => 1024,
    "mib" | "mi" | "mb" | "m" => 1024 * 1024,
    "gib" | "gi" | "gb" | "g" => 1024 * 1024 * 1024,
    _ => 1,
  };

  (num * multiplier as f64) as u64
}

/// 解析 yt-dlp 进度行
/// 格式: "[download]  23.9% of   81.01MiB at   11.11MiB/s ETA 00:05"
/// 返回: (百分比, 总字节数, 速度字节/秒)
fn parse_download_line(line: &str) -> Option<(f64, u64, u64)> {
  // 提取百分比
  let percent_str = line.find('%').and_then(|end| {
    let start = line[..end].rfind(|c: char| !c.is_ascii_digit() && c != '.' && c != ' ')? + 1;
    Some(line[start..end].trim())
  })?;
  let percent: f64 = percent_str.parse().ok()?;

  // 提取总大小 ("of XXX" 后面)
  let total = line
    .find("of ")
    .map(|pos| {
      let rest = line[pos + 3..].trim();
      let end = rest.find(" at ").unwrap_or(rest.len());
      parse_human_size(&rest[..end])
    })
    .unwrap_or(0);

  // 提取速度 ("at XXX/s" 部分)
  let speed = line
    .find(" at ")
    .map(|pos| {
      let rest = line[pos + 4..].trim();
      let end = rest.find(" ETA ").unwrap_or(rest.len());
      let speed_str = &rest[..end];
      // 去掉末尾的 "/s"
      let speed_str = speed_str.strip_suffix("/s").unwrap_or(speed_str);
      parse_human_size(speed_str)
    })
    .unwrap_or(0);

  Some((percent, total, speed))
}

/// 从 info 文件读取视频标题、分辨率和缩略图
async fn read_info_from_file<R: Runtime>(
  info_file: &std::path::Path,
  task_id: &str,
  dl: &VideoDownloader,
  app: &tauri::AppHandle<R>,
) {
  if let Ok(content) = std::fs::read_to_string(info_file) {
    for line in content.lines() {
      let line = line.trim();
      if let Some(title) = line.strip_prefix("BW_INFO_TITLE:") {
        let title = title.trim().to_string();
        if !title.is_empty() && title != "NA" {
          dl.set_task_title(task_id, title).await;
        }
      } else if let Some(resolution) = line.strip_prefix("BW_INFO_RESOLUTION:") {
        let resolution = resolution.trim().to_string();
        if !resolution.is_empty() && resolution != "NA" {
          dl.set_task_resolution(task_id, resolution).await;
        }
      } else if let Some(uploader) = line.strip_prefix("BW_INFO_UPLOADER:") {
        let uploader = uploader.trim().to_string();
        if !uploader.is_empty() && uploader != "NA" && uploader != "Unknown" {
          let mut inner = dl.inner.lock().await;
          if let Some(task) = inner.tasks.get_mut(task_id) {
            task.uploader = Some(uploader);
          }
        }
      } else if let Some(thumbnail) = line.strip_prefix("BW_INFO_THUMBNAIL:") {
        let thumbnail = thumbnail.trim().to_string();
        if !thumbnail.is_empty() && thumbnail != "NA" {
          let mut inner = dl.inner.lock().await;
          if let Some(task) = inner.tasks.get_mut(task_id) {
            task.thumbnail = Some(thumbnail);
          }
          drop(inner);
          let _ = app.emit("video-download:task-updated", task_id);
        }
      } else if let Some(upload_date) = line.strip_prefix("BW_INFO_UPLOAD_DATE:") {
        let upload_date = upload_date.trim().to_string();
        if !upload_date.is_empty() && upload_date != "NA" {
          let mut inner = dl.inner.lock().await;
          if let Some(task) = inner.tasks.get_mut(task_id) {
            task.upload_date = Some(upload_date);
          }
          drop(inner);
          let _ = app.emit("video-download:task-updated", task_id);
        }
      }
    }

    // 播放/点赞/评论数（数值字段允许缺失，NA 或解析失败跳过）
    let mut stats: (Option<u64>, Option<u64>, Option<u64>) = (None, None, None);
    for line in content.lines() {
      let line = line.trim();
      let parse_count = |s: &str| -> Option<u64> {
        let s = s.trim();
        if s.is_empty() || s == "NA" {
          return None;
        }
        // yt-dlp 数值可能带千分位或小数（如 "123456.0"），归一后解析
        let cleaned: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
        if cleaned.is_empty() {
          None
        } else {
          cleaned.parse::<u64>().ok()
        }
      };
      if let Some(v) = line.strip_prefix("BW_INFO_VIEW_COUNT:") {
        stats.0 = parse_count(v);
      } else if let Some(v) = line.strip_prefix("BW_INFO_LIKE_COUNT:") {
        stats.1 = parse_count(v);
      } else if let Some(v) = line.strip_prefix("BW_INFO_COMMENT_COUNT:") {
        stats.2 = parse_count(v);
      }
    }
    if stats.0.is_some() || stats.1.is_some() || stats.2.is_some() {
      dl.set_task_video_stats(task_id, stats.0, stats.1, stats.2)
        .await;
    }
  }
}

fn format_size_per_sec(bytes: u64) -> String {
  if bytes >= 1024 * 1024 * 1024 {
    format!("{:.2} GB/s", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
  } else if bytes >= 1024 * 1024 {
    format!("{:.2} MB/s", bytes as f64 / (1024.0 * 1024.0))
  } else if bytes >= 1024 {
    format!("{:.2} KB/s", bytes as f64 / 1024.0)
  } else {
    format!("{} B/s", bytes)
  }
}

/// 从峰值速度文本解析回字节数（用于比较）
fn parse_peak_speed_bytes(text: &str) -> u64 {
  if text.is_empty() {
    return 0;
  }
  // 去掉 "/s" 后缀后用 parse_human_size 解析
  let cleaned = text.strip_suffix("/s").unwrap_or(text);
  parse_human_size(cleaned)
}

/// 从 yt-dlp 输出行提取用户可读的状态文本
fn extract_status_text(line: &str) -> Option<String> {
  let line = line.trim();

  // [youtube] xxx: Downloading webpage → 正在获取视频信息
  // [youtube] xxx: Downloading web embedded client config → 正在加载播放器配置
  // [youtube] xxx: Downloading player ... → 正在加载播放器
  // [youtube] xxx: Downloading web embedded player API JSON → 正在解析播放器
  // [youtube] xxx: Downloading tv downgraded player API JSON → 正在解析播放器
  // [youtube] [jsc:deno] Solving JS challenges using deno → 正在通过 JS 验证
  // [info] xxx: Downloading 1 format(s): 399+251 → 已找到视频格式，准备下载
  // [youtube] xxx: Downloading yt initial data response → 正在获取初始数据

  if line.contains("Downloading webpage") {
    return Some("正在获取视频信息...".to_string());
  }
  if line.contains("Downloading player") {
    return Some("正在加载播放器...".to_string());
  }
  if line.contains("Solving JS challenges") {
    return Some("正在通过安全验证...".to_string());
  }
  if line.contains("Downloading") && line.contains("player") {
    return Some("正在解析播放器...".to_string());
  }
  if line.contains("Downloading initial data") || line.contains("initial data response") {
    return Some("正在获取初始数据...".to_string());
  }
  if line.contains("Downloading web embedded client") {
    return Some("正在加载客户端配置...".to_string());
  }
  if line.starts_with("[info]") && line.contains("Downloading") && line.contains("format") {
    return Some("已找到视频格式，准备下载...".to_string());
  }
  if line.contains("Downloading") && line.contains("api json") {
    return Some("正在获取视频数据...".to_string());
  }
  if line.starts_with("[youtube] Extracting URL") {
    return Some("正在解析视频链接...".to_string());
  }

  // m3u8 / HLS 直链（观影等平台）常见阶段
  if line.contains("m3u8 information") || line.contains("m3u8 manifest") {
    return Some("正在解析视频流...".to_string());
  }
  if line.contains("Checking m3u8 live status") {
    return Some("正在检查视频流...".to_string());
  }
  if line.starts_with("[Fixup") {
    // 大文件封装修复可能持续十几秒，此时进度已 100% 但任务未完成，
    // 必须给用户明确反馈，否则像"卡死"
    return Some("正在修复视频封装...".to_string());
  }
  if line.contains("Following redirect") {
    return Some("正在跟随跳转...".to_string());
  }

  // 其他 [xxx] 行，去掉前缀，取最后一部分
  if let Some(colon_pos) = line.find(':') {
    let after = &line[colon_pos + 1..];
    let trimmed = after.trim();
    // 不把原始 URL 当状态文案显示（如 "[generic] Extracting URL: https://..."）
    if !trimmed.is_empty() && trimmed.len() < 80 && !trimmed.contains("://") {
      return Some(trimmed.to_string());
    }
  }

  None
}

/// 判断某 URL 是否属于抖音平台（含精选页直链域名 douyinvod）。
/// 抖音网页端直链是 `v26-web.douyinvod.com/...`（不含 douyin.com），
/// 这类地址也需走抖音的 Referer + 签名插件 + cookie 链路，否则 yt-dlp generic
/// 下载带签名直链会 403 失败（实测精进)。
/// 注意：v(short).douyin.com 是分享跳转短链，www.douyin.com 是页面。
fn is_douyin_url(url: &str) -> bool {
  let lower = url.to_lowercase();
  lower.contains("douyin.com")
    || lower.contains("v.douyin.com")
    || lower.contains("douyinvod.com")
    || lower.contains("douyinstatic.com")
    || lower.contains("iesdouyin.com")
}

/// 直链流 URL 是否需要「平台名_时间戳」命名：
/// index.m3u8 这类直链没有任何元数据，%(title)s/%(id)s 恒为 "index"，
/// 不同视频生成同名文件互相覆盖（yt-dlp 还会误判 "has already been
/// downloaded" 直接跳过下载）→ 必须用唯一命名。已知平台有真实元数据，
/// 保持默认命名不变。
fn bare_stream_needs_timestamp_name(url: &str) -> bool {
  let lower = url.to_lowercase();
  let known_platform = lower.contains("youtube.com")
    || lower.contains("youtu.be")
    || lower.contains("tiktok.com")
    || lower.contains("bilibili.com")
    || lower.contains("b23.tv")
    || is_douyin_url(url);
  if known_platform {
    return false; // 已知平台有真实元数据（甚至经 yt-dlp 原生 extractor），保持默认命名
  }
  // 未知平台的第三方 CDN 直链（各类 img / vod / CDN 域名）：yt-dlp generic
  // 拿不到真实标题，常把 URL 路径当 %(title)s/%(id)s 展开——超长文件名里
  // 的斜杠会被当成子目录 → "unable to open for writing: No such file or
  // directory"。这类裸流必须用「平台标签_时间戳」唯一命名，绝不依赖 title。
  // ⚠️ 不再看 URL stem 是否为 index/video 等通用名：CDN 直链的 stem 再"像样"
  //    （如 b_B02d45....mp4）也是无元数据的乱串，展开必炸，一律时间戳命名。
  true
}

/// 从直链 URL 提取平台标签作文件名前缀：svip.xgplay17.com → xgplay17；
/// 快手 CDN 直链（域名无 kuaishou/kwai 字样，但 URL 带 kcdntag=p:kuaishou）
/// → 统一标 kuaishou，方便辨别。
fn bare_stream_platform_label(url: &str) -> String {
  // 快手 CDN 特征：参数里的 kcdntag=p:kuaishou / ss=vpm / kwai-not
  let lower = url.to_lowercase();
  if lower.contains("kuaishou")
    || lower.contains("kwai")
    || lower.contains("kcdntag")
    || lower.contains("ndcimgs.com")
  {
    return "kuaishou".to_string();
  }
  let host = url
    .split("://")
    .nth(1)
    .unwrap_or("")
    .split(['/', ':', '?'])
    .next()
    .unwrap_or("");
  let parts: Vec<&str> = host.split('.').collect();
  // 取主域段（倒数第二段）；单段 host 用它自己
  let label = if parts.len() >= 2 {
    parts[parts.len() - 2]
  } else {
    parts.first().copied().unwrap_or("video")
  };
  let sanitized: String = label
    .chars()
    .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
    .collect();
  if sanitized.is_empty() {
    "video".to_string()
  } else {
    sanitized
  }
}

/// 从文本中提取视频 URL（YouTube、Bilibili、抖音等常见视频平台）
/// 支持从分享文本中提取 URL（如抖音分享：`https://v.douyin.com/xxx/` 复制此链接...）
fn extract_video_urls(text: &str) -> Vec<String> {
  let mut urls = Vec::new();
  let url_re = regex_lite::Regex::new(r#"https?://[^\s'"<>`\]]+"#).unwrap();
  for caps in url_re.captures_iter(text) {
    let url = caps
      .get(0)
      .map(|m| m.as_str().trim_end_matches('/').to_string());
    let url = match url {
      Some(u) if !u.is_empty() => u,
      _ => continue,
    };
    let lower = url.to_lowercase();
    let is_video_url = lower.contains("youtube.com")
      || lower.contains("youtu.be")
      || lower.contains("bilibili.com")
      || lower.contains("b23.tv")
      || lower.contains("vimeo.com")
      || lower.contains("tiktok.com")
      || lower.contains("douyin.com")
      || lower.contains("kuaishou.com")
      || lower.contains("xigua.com")
      || lower.contains("ixigua.com")
      || lower.contains("weibo.com") && lower.contains("/video/")
      || lower.contains("twitter.com") && (lower.contains("/status/") || lower.contains("/video/"))
      || lower.contains("x.com") && (lower.contains("/status/") || lower.contains("/video/"))
      || lower.contains("reddit.com") && lower.contains("/video/")
      || lower.contains("twitch.tv");
    if is_video_url {
      urls.push(url);
    }
  }
  urls
}

fn extract_youtube_id(url: &str) -> Option<String> {
  // 常见格式:
  // - https://www.youtube.com/watch?v=ID
  // - https://youtu.be/ID
  // - https://www.youtube.com/shorts/ID
  // - https://www.youtube.com/embed/ID
  let url_lower = url.to_lowercase();

  // youtu.be/ID
  if url_lower.contains("youtu.be/") {
    let after = url.split_once("youtu.be/")?.1;
    let id = after.split(['?', '&', '/', '#']).next()?;
    if !id.is_empty() {
      return Some(id.to_string());
    }
  }

  // v=ID 参数
  if let Some(after) = url.split_once("v=") {
    let id = after.1.split(['&', '#']).next()?;
    if !id.is_empty() {
      return Some(id.to_string());
    }
  }

  // /shorts/ID, /embed/ID, /v/ID
  for pattern in ["/shorts/", "/embed/", "/v/"] {
    if let Some(pos) = url_lower.find(pattern) {
      let after = &url[pos + pattern.len()..];
      let id = after.split(['?', '&', '/', '#']).next()?;
      if !id.is_empty() {
        return Some(id.to_string());
      }
    }
  }

  None
}

/// 从 B 站 URL 提取 BV 号
fn extract_bilibili_id(url: &str) -> Option<String> {
  // 常见格式:
  // - https://www.bilibili.com/video/BV1Xz421X7YQ
  // - https://b23.tv/BV1Xz421X7YQ
  // - https://www.bilibili.com/video/BV1Xz421X7YQ?p=1
  let url_lower = url.to_lowercase();

  if !url_lower.contains("bilibili.com") && !url_lower.contains("b23.tv") {
    return None;
  }

  // 查找 BV 号（BV + 10 位字母数字）
  let mut chars = url.chars();
  while let Some(c) = chars.next() {
    if c == 'B' || c == 'b' {
      let rest: String = chars.clone().take(11).collect();
      if rest.len() >= 11 {
        let rest_lower = rest.to_lowercase();
        if rest_lower.starts_with('v') {
          let id_part: String = rest.chars().take(11).collect();
          let id = format!("B{}", id_part);
          // 验证：BV 后面跟 10 位字母数字
          let after_bv: Vec<char> = id.chars().skip(2).collect();
          if after_bv.len() == 10 && after_bv.iter().all(|c| c.is_ascii_alphanumeric()) {
            return Some(id);
          }
        }
      }
    }
  }

  None
}

/// 从 URL 提取视频 ID（优先 YouTube，其次 B 站）
fn extract_video_id(url: &str) -> Option<String> {
  extract_youtube_id(url)
    .or_else(|| extract_bilibili_id(url))
    .or_else(|| {
      // TikTok: /video/<纯数字ID>。完成后靠 ID 在输出目录定位实际文件——
      // Windows 下 stdout 管道会丢文件名里的 emoji，只有 ID 是可靠的。
      let idx = url.find("/video/")?;
      let rest = &url[idx + 7..];
      let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
      if id.len() >= 8 {
        Some(id)
      } else {
        None
      }
    })
}

/// 在输出目录中查找包含视频 ID 的最大视频文件
fn find_final_video_file(output_dir: &PathBuf, video_id: &str) -> Option<PathBuf> {
  let mut largest: Option<(PathBuf, u64)> = None;

  if let Ok(entries) = std::fs::read_dir(output_dir) {
    for entry in entries.flatten() {
      let path = entry.path();
      if !path.is_file() {
        continue;
      }
      let name = path.file_name()?.to_string_lossy().to_string();
      // 文件名包含视频 ID，且是视频格式（mp4, mkv, webm, mov, avi）
      let name_lower = name.to_lowercase();
      let is_video = name_lower.ends_with(".mp4")
        || name_lower.ends_with(".mkv")
        || name_lower.ends_with(".webm")
        || name_lower.ends_with(".mov")
        || name_lower.ends_with(".avi");
      if !is_video {
        continue;
      }
      // 跳过临时文件（.part, .ytdl）
      if name_lower.ends_with(".part") || name_lower.ends_with(".ytdl") {
        continue;
      }
      if !name.contains(video_id) {
        continue;
      }
      if let Ok(meta) = std::fs::metadata(&path) {
        let size = meta.len();
        match &largest {
          Some((_, s)) if size > *s => {
            largest = Some((path, size));
          }
          None => {
            largest = Some((path, size));
          }
          _ => {}
        }
      }
    }
  }

  largest.map(|(p, _)| p)
}

/// 在输出目录中查找最大的视频文件（兜底用，当 ID 和 filename 都找不到时）。
/// 只考虑 `min_modified` 之后有改动的文件——下载目录里往往有以前任务的
/// 旧视频，不看时间会把旧文件当成刚下载的结果，点「打开」就打开了别的视频。
fn find_largest_video_file(
  output_dir: &PathBuf,
  min_modified: std::time::SystemTime,
) -> Option<PathBuf> {
  let mut largest: Option<(PathBuf, u64)> = None;

  if let Ok(entries) = std::fs::read_dir(output_dir) {
    for entry in entries.flatten() {
      let path = entry.path();
      if !path.is_file() {
        continue;
      }
      let name = path.file_name()?.to_string_lossy().to_string();
      let name_lower = name.to_lowercase();
      // 视频格式（mp4, mkv, webm, mov, avi, m4v, flv, wmv）
      let is_video = name_lower.ends_with(".mp4")
        || name_lower.ends_with(".mkv")
        || name_lower.ends_with(".webm")
        || name_lower.ends_with(".mov")
        || name_lower.ends_with(".avi")
        || name_lower.ends_with(".m4v")
        || name_lower.ends_with(".flv")
        || name_lower.ends_with(".wmv");
      if !is_video {
        continue;
      }
      // 跳过临时文件（.part, .ytdl, .tmp）
      if name_lower.ends_with(".part")
        || name_lower.ends_with(".ytdl")
        || name_lower.ends_with(".tmp")
      {
        continue;
      }
      if let Ok(meta) = std::fs::metadata(&path) {
        let size = meta.len();
        // 小于 100KB 的忽略（可能是残留的小文件）
        if size < 100 * 1024 {
          continue;
        }
        // 下载开始前就存在的文件属于以前的任务，跳过。
        // 不能用 mtime：yt-dlp 默认把文件 mtime 设成视频的上传时间（--mtime 默认
        // 开启），刚下完的文件 mtime 可能是几年前的；创建时间才是真实下载时刻，
        // yt-dlp 不会改它。created 不可用时退回 mtime。
        let file_time = meta
          .created()
          .or_else(|_| meta.modified())
          .unwrap_or(min_modified);
        if file_time < min_modified {
          continue;
        }
        match &largest {
          Some((_, s)) if size > *s => {
            largest = Some((path, size));
          }
          None => {
            largest = Some((path, size));
          }
          _ => {}
        }
      }
    }
  }

  largest.map(|(p, _)| p)
}

// 全局单例
static DOWNLOADER: std::sync::OnceLock<Arc<VideoDownloader>> = std::sync::OnceLock::new();

pub fn get_downloader() -> &'static Arc<VideoDownloader> {
  DOWNLOADER.get_or_init(|| Arc::new(VideoDownloader::new()))
}

// ========== Tauri Commands ==========

#[tauri::command]
pub async fn video_download_list_tasks() -> Result<Vec<DownloadTask>, String> {
  Ok(get_downloader().list_tasks().await)
}

/// 用户点「知道了」关闭等待横幅后重置保底登录窗口的 5 分钟去重：
/// 否则去重窗口内点「重试」不会再弹登录窗口（2026-12-16 用户反馈）。
#[tauri::command]
pub async fn video_download_reset_login_helper_dedupe() -> Result<(), String> {
  if let Ok(mut last) = LAST_LOGIN_WINDOW_LAUNCH.lock() {
    *last = None;
  }
  Ok(())
}

/// 手动打开「下载登录助手」窗口（下载页按钮兜底，2026-12-16）：当前用户
/// 名下没有开启视频嗅探的账号时，点「下载登录助手」按钮直接拉起固定登录
/// profile——和下载失败自动弹的是同一个窗口，在里面登录后重试即可。
/// 手动点击绕过 5 分钟去重（先清零再弹，保证一定弹出）。
#[tauri::command]
pub async fn video_download_open_login_helper(
  platform: Option<String>,
) -> Result<bool, String> {
  if let Ok(mut last) = LAST_LOGIN_WINDOW_LAUNCH.lock() {
    *last = None;
  }
  let tag = platform.as_deref().unwrap_or("youtube");
  // 手动路径没有任务日志文件，写 log::info（调试包可见），方便排查挂节点/断网问题
  let logger = |msg: &str| log::info!("[登录助手] {msg}");
  Ok(open_login_helper_window(tag, None, &logger).await)
}

#[tauri::command]
pub async fn video_download_add<R: Runtime>(
  url: String,
  app: tauri::AppHandle<R>,
) -> Result<String, String> {
  if url.trim().is_empty() {
    return Err("URL 不能为空".to_string());
  }
  let id = get_downloader()
    .add_task(url.trim().to_string(), &app)
    .await;
  Ok(id)
}

#[tauri::command]
pub async fn video_download_add_batch<R: Runtime>(
  urls: Vec<String>,
  app: tauri::AppHandle<R>,
) -> Result<Vec<String>, String> {
  let mut ids = Vec::new();
  for url in urls {
    if !url.trim().is_empty() {
      let id = get_downloader()
        .add_task(url.trim().to_string(), &app)
        .await;
      ids.push(id);
    }
  }
  Ok(ids)
}

/// 判断是否为「账号主页/频道」URL（批量下载入口）。
/// 详情页（/video/、watch、shorts 等）不算主页。
fn is_profile_url(url: &str) -> bool {
  let lower = url.to_lowercase();
  // 明确的详情页 → 不是主页
  let detail = is_douyin_url(&lower) && (lower.contains("/video/") || lower.contains("/note/"))
    || lower.contains("youtube.com/watch")
    || lower.contains("youtube.com/shorts")
    || lower.contains("youtu.be/")
    || lower.contains("bilibili.com/video/")
    || lower.contains("/festival/")
    || lower.contains("tiktok.com/") && lower.contains("/video/");
  if detail {
    return false;
  }
  // 主页/频道特征
  lower.contains("tiktok.com/@")
    || lower.contains("douyin.com/@")
    || lower.contains("youtube.com/@")
    || lower.contains("youtube.com/channel/")
    || lower.contains("youtube.com/c/")
    || lower.contains("youtube.com/user/")
    || lower.contains("bilibili.com/space/")
    || lower.contains("ixigua.com/home/")
    || lower.contains("kuaishou.com/profile/")
}

/// 粘贴账号主页链接 → yt-dlp --flat-playlist 流式展开该账号全部视频，
/// **每解析到一条就立即 add_task 入队**（不等清单读完）：第一个视频马上开始
/// 下载，后续逐条补入，已有任务进度互不影响。--print 每行输出「url<TAB>id」，
/// url 缺失时按平台用 id 拼详情页地址。
#[tauri::command]
pub async fn video_download_enqueue_profile<R: Runtime>(
  url: String,
  app: tauri::AppHandle<R>,
) -> Result<serde_json::Value, String> {
  let url = url.trim().to_string();
  if !is_profile_url(&url) {
    return Err("请粘贴账号主页链接（如 tiktok.com/@用户名、youtube.com/@频道）".to_string());
  }

  // yt-dlp 路径：设置里的优先，否则工具目录
  let yt_dlp = {
    let inner = get_downloader().inner.lock().await;
    inner.yt_dlp_path.clone()
  }
  .unwrap_or_else(|| {
    let local = tools_dir().join(yt_dlp_filename());
    if local.exists() {
      local
    } else {
      PathBuf::from("yt-dlp")
    }
  });

  let mut cmd = tokio::process::Command::new(&yt_dlp);
  cmd
    .args([
      "--flat-playlist",
      "--print",
      "%(url)s\t%(id)s",
      "--no-warnings",
      "--ignore-errors",
      "--skip-download",
      &url,
    ])
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);
  #[cfg(target_os = "windows")]
  {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
  }
  let mut child = cmd
    .spawn()
    .map_err(|e| format!("启动 yt-dlp 失败: {}", e))?;

  // stderr 异步丢弃（不读会塞满管道缓冲区导致 yt-dlp 卡死）
  if let Some(stderr) = child.stderr.take() {
    tauri::async_runtime::spawn(async move {
      use tokio::io::AsyncReadExt;
      let mut e = stderr;
      let mut buf = [0u8; 4096];
      loop {
        match e.read(&mut buf).await {
          Ok(0) | Err(_) => break,
          Ok(_) => {}
        }
      }
    });
  }

  let stdout = child
    .stdout
    .take()
    .ok_or_else(|| "无法读取 yt-dlp 输出".to_string())?;
  use tokio::io::AsyncBufReadExt;
  let mut lines = tokio::io::BufReader::new(stdout).lines();

  // 主页标题（展示用）：从 URL 取 @用户名/空间号
  let title = {
    let l = url.to_lowercase();
    if let Some(pos) = url.find("/@") {
      let rest = &url[pos + 2..];
      let name: String = rest
        .chars()
        .take_while(|c| *c != '/' && *c != '?')
        .collect();
      if !name.is_empty() {
        format!("@{name}")
      } else {
        "账号视频".to_string()
      }
    } else if l.contains("bilibili.com/space/") {
      let rest = url.split("space/").nth(1).unwrap_or("");
      let uid: String = rest
        .chars()
        .take_while(|c| *c != '/' && *c != '?')
        .collect();
      format!("B站空间 {uid}")
    } else {
      "账号视频".to_string()
    }
  };

  // 流式逐行：每条立即入队。行间隔 90s 无输出视为卡死停止。
  let idle_timeout = std::time::Duration::from_secs(90);
  let mut enqueued = 0usize;
  let mut found = 0usize;
  let mut stop_reason: Option<String> = None;
  loop {
    let line: String = match tokio::time::timeout(idle_timeout, lines.next_line()).await {
      Ok(Ok(Some(l))) => l,
      Ok(Ok(None)) => break, // 清单读完，正常结束
      Ok(Err(e)) => {
        stop_reason = Some(format!("读取输出失败: {e}"));
        break;
      }
      Err(_) => {
        stop_reason = Some("展开清单超时（90 秒无新输出），已停止展开".to_string());
        break;
      }
    };
    let l = line.trim();
    if l.is_empty() || l == "NA" {
      continue;
    }
    let (u, id) = match l.split_once('\t') {
      Some((a, b)) => (a.trim(), b.trim()),
      None => (l, ""),
    };
    // url 缺失时按平台用 id 拼详情页
    let final_url = if u.starts_with("http") {
      u.to_string()
    } else if !id.is_empty() {
      let lower = url.to_lowercase();
      if lower.contains("tiktok.com/@") {
        let pos = match url.find("/@") {
          Some(p) => p,
          None => continue,
        };
        let rest = &url[pos + 2..];
        let user: String = rest
          .chars()
          .take_while(|c| *c != '/' && *c != '?')
          .collect();
        format!("https://www.tiktok.com/@{user}/video/{id}")
      } else if lower.contains("youtube.com/@")
        || lower.contains("youtube.com/channel/")
        || lower.contains("youtube.com/c/")
        || lower.contains("youtube.com/user/")
      {
        format!("https://www.youtube.com/watch?v={id}")
      } else if lower.contains("bilibili.com/space/") {
        format!("https://www.bilibili.com/video/{id}")
      } else {
        continue;
      }
    } else {
      continue;
    };
    if !final_url.starts_with("http") {
      continue;
    }
    found += 1;
    // 立即入队：add_task 内置 URL 去重，try_start_next 受并发数约束排队
    let _ = get_downloader().add_task(final_url, &app).await;
    enqueued += 1;
  }
  let _ = child.wait().await;

  if enqueued == 0 {
    return Err(stop_reason.unwrap_or_else(|| "该主页没有解析到可下载的视频".to_string()));
  }

  log::info!(
    "[video_download] 主页流式入队: {title} {enqueued} 条{}",
    stop_reason
      .as_deref()
      .map(|s| format!("（{s}）"))
      .unwrap_or_default()
  );
  Ok(serde_json::json!({
    "enqueued": enqueued,
    "total": found,
    "title": title,
    "stopped_reason": stop_reason,
  }))
}

#[tauri::command]
pub async fn video_download_cancel<R: Runtime>(
  task_id: String,
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().cancel_task(&task_id, &app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_pause<R: Runtime>(
  task_id: String,
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().pause_task(&task_id, &app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_resume<R: Runtime>(
  task_id: String,
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().retry_task(&task_id, &app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_retry<R: Runtime>(
  task_id: String,
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().retry_task(&task_id, &app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_delete<R: Runtime>(
  task_id: String,
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().delete_task(&task_id, &app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_clear_finished() -> Result<(), String> {
  get_downloader().clear_finished().await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_pause_all<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
  get_downloader().pause_all(&app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_retry_all<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
  get_downloader().retry_all(&app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_start_pending<R: Runtime>(
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().try_start_next(&app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_delete_all<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
  get_downloader().delete_all(&app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_get_settings() -> Result<DownloadSettings, String> {
  Ok(get_downloader().get_settings().await)
}

/// 视频下载用的代理简要信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoDownloadProxyItem {
  pub id: String,
  pub name: String,
  pub proxy_type: String,
  pub host: String,
  pub port: u16,
}

#[tauri::command]
pub async fn video_download_list_proxies() -> Result<Vec<VideoDownloadProxyItem>, String> {
  let stored = crate::proxy_manager::PROXY_MANAGER.get_stored_proxies();
  let list: Vec<VideoDownloadProxyItem> = stored
    .iter()
    .map(|p| VideoDownloadProxyItem {
      id: p.id.clone(),
      name: p.name.clone(),
      proxy_type: p.proxy_settings.proxy_type.clone(),
      host: p.proxy_settings.host.clone(),
      port: p.proxy_settings.port,
    })
    .collect();
  Ok(list)
}

#[tauri::command]
pub async fn video_download_update_settings<R: Runtime>(
  app: tauri::AppHandle<R>,
  settings: DownloadSettings,
) -> Result<(), String> {
  let was_auto_paste = get_downloader().get_settings().await.auto_paste_download;
  let is_auto_paste = settings.auto_paste_download;
  log::info!(
    "[video_download] update_settings: auto_paste {} -> {}, cookie_from_browser {} -> {}",
    was_auto_paste,
    is_auto_paste,
    get_downloader().get_settings().await.cookie_from_browser,
    settings.cookie_from_browser
  );
  get_downloader().update_settings(settings).await;

  // 根据 auto_paste_download 变化自动启停剪贴板监控
  if was_auto_paste != is_auto_paste {
    if is_auto_paste {
      log::info!("[video_download] 启动剪贴板监控");
      get_downloader().start_clipboard_monitor(app).await;
    } else {
      log::info!("[video_download] 停止剪贴板监控");
      get_downloader().stop_clipboard_monitor().await;
    }
  } else {
    log::info!("[video_download] auto_paste 未变化，跳过监控启停");
  }
  Ok(())
}

#[tauri::command]
pub async fn video_download_start_clipboard_monitor<R: Runtime>(
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  get_downloader().start_clipboard_monitor(app).await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_stop_clipboard_monitor() -> Result<(), String> {
  get_downloader().stop_clipboard_monitor().await;
  Ok(())
}

#[tauri::command]
pub async fn video_download_set_yt_dlp_path(path: String) -> Result<(), String> {
  get_downloader().set_yt_dlp_path(PathBuf::from(path)).await;
  Ok(())
}

// ========== 工具管理 (yt-dlp / ffmpeg / ffprobe) ==========

/// 工具状态
#[derive(Debug, Clone, Serialize)]
pub struct ToolStatus {
  pub yt_dlp: bool,
  pub ffmpeg: bool,
  pub ffprobe: bool,
  pub yt_dlp_path: Option<String>,
  pub ffmpeg_path: Option<String>,
  pub ffprobe_path: Option<String>,
  pub yt_dlp_version: Option<String>,
  pub ffmpeg_version: Option<String>,
  pub ffprobe_version: Option<String>,
}

/// 获取工具目录
pub(crate) fn tools_dir() -> PathBuf {
  let app_dir = crate::app_dirs::data_dir();
  app_dir.join("video-tools")
}

/// 抖音签名插件源码（编译期嵌入，运行时写入工具目录）
const DOUYIN_PLUGIN_SOURCE: &str =
  include_str!("../yt-dlp-plugins/douyin_fix/yt_dlp_plugins/extractor/douyin_fix.py");

/// 把抖音签名插件写入工具目录，返回 `--plugin-dirs` 需要的目录
fn ensure_douyin_plugin() -> Result<PathBuf, String> {
  let plugin_dir = tools_dir().join("yt-dlp-plugins");
  let plugin_file = plugin_dir
    .join("douyin_fix")
    .join("yt_dlp_plugins")
    .join("extractor")
    .join("douyin_fix.py");
  let up_to_date = std::fs::read_to_string(&plugin_file)
    .map(|content| content == DOUYIN_PLUGIN_SOURCE)
    .unwrap_or(false);
  if !up_to_date {
    if let Some(parent) = plugin_file.parent() {
      std::fs::create_dir_all(parent).map_err(|e| format!("创建插件目录失败: {e}"))?;
    }
    std::fs::write(&plugin_file, DOUYIN_PLUGIN_SOURCE).map_err(|e| format!("写入插件失败: {e}"))?;
  }
  Ok(plugin_dir)
}

/// yt-dlp 二进制文件名（按平台）
fn yt_dlp_filename() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "yt-dlp.exe"
  }
  #[cfg(target_os = "macos")]
  {
    "yt-dlp_macos"
  }
  #[cfg(target_os = "linux")]
  {
    "yt-dlp_linux"
  }
}

/// yt-dlp GitHub 下载 URL（按平台）
fn yt_dlp_download_url() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp.exe"
  }
  #[cfg(target_os = "macos")]
  {
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_macos"
  }
  #[cfg(target_os = "linux")]
  {
    "https://github.com/yt-dlp/yt-dlp/releases/latest/download/yt-dlp_linux"
  }
}

/// ffmpeg 二进制文件名（按平台）
fn ffmpeg_filename() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "ffmpeg.exe"
  }
  #[cfg(not(target_os = "windows"))]
  {
    "ffmpeg"
  }
}

/// ffprobe 二进制文件名（按平台）
fn ffprobe_filename() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "ffprobe.exe"
  }
  #[cfg(not(target_os = "windows"))]
  {
    "ffprobe"
  }
}

/// 轻量检查：yt-dlp 文件是否存在（不启动进程，纯文件判断）
fn yt_dlp_exists() -> bool {
  let dir = tools_dir();
  dir.join(yt_dlp_filename()).exists()
}

/// 轻量检查：三个工具文件是否都存在（不启动进程，纯文件判断，不阻塞）
#[tauri::command]
pub async fn video_download_tools_exist() -> bool {
  let dir = tools_dir();
  dir.join(yt_dlp_filename()).exists()
    && dir.join(ffmpeg_filename()).exists()
    && dir.join(ffprobe_filename()).exists()
}

/// 检查工具是否存在（纯文件判断，不检查系统 PATH）
pub async fn check_tools() -> ToolStatus {
  // 用 spawn_blocking 包装，版本检测的同步进程调用不会阻塞 tokio worker 线程
  // 这样 video_download_add 等命令不会被 check_tools 阻塞排队
  tokio::task::spawn_blocking(|| {
    let dir = tools_dir();
    log::info!(
      "[video_download] check_tools: tools_dir = {}",
      dir.display()
    );

    let yt_dlp_path = dir.join(yt_dlp_filename());
    let ffmpeg_path = dir.join(ffmpeg_filename());
    let ffprobe_path = dir.join(ffprobe_filename());

    let yt_dlp = yt_dlp_path.exists();
    let ffmpeg = ffmpeg_path.exists();
    let ffprobe = ffprobe_path.exists();

    log::info!(
      "[video_download] check_tools: yt-dlp={}({}), ffmpeg={}({}), ffprobe={}({})",
      yt_dlp,
      yt_dlp_path.display(),
      ffmpeg,
      ffmpeg_path.display(),
      ffprobe,
      ffprobe_path.display()
    );

    let yt_dlp_version = if yt_dlp {
      get_tool_version(&yt_dlp_path, "--version")
        .ok()
        .map(|v| v.trim().to_string())
    } else {
      None
    };
    let ffmpeg_version = if ffmpeg {
      get_tool_version(&ffmpeg_path, "-version")
        .ok()
        .and_then(|v| extract_ffmpeg_version(&v))
    } else {
      None
    };
    let ffprobe_version = if ffprobe {
      get_tool_version(&ffprobe_path, "-version")
        .ok()
        .and_then(|v| extract_ffmpeg_version(&v))
    } else {
      None
    };

    if yt_dlp && yt_dlp_version.is_none() {
      log::warn!("[video_download] yt-dlp 文件存在但版本检测失败，仍视为可用");
    }
    if ffmpeg && ffmpeg_version.is_none() {
      log::warn!("[video_download] ffmpeg 文件存在但版本检测失败，仍视为可用");
    }

    ToolStatus {
      yt_dlp,
      ffmpeg,
      ffprobe,
      yt_dlp_path: if yt_dlp {
        Some(yt_dlp_path.to_string_lossy().to_string())
      } else {
        None
      },
      ffmpeg_path: if ffmpeg {
        Some(ffmpeg_path.to_string_lossy().to_string())
      } else {
        None
      },
      ffprobe_path: if ffprobe {
        Some(ffprobe_path.to_string_lossy().to_string())
      } else {
        None
      },
      yt_dlp_version,
      ffmpeg_version,
      ffprobe_version,
    }
  })
  .await
  .unwrap_or(ToolStatus {
    yt_dlp: false,
    ffmpeg: false,
    ffprobe: false,
    yt_dlp_path: None,
    ffmpeg_path: None,
    ffprobe_path: None,
    yt_dlp_version: None,
    ffmpeg_version: None,
    ffprobe_version: None,
  })
}

/// 工具下载：优先自家服务器镜像（SERVER_TOOLS_BASE_URL，国内直连快），
/// 失败回退官方源（GitHub）。官方源下载时若带代理提示（触发任务账号的
/// 节点，2026-12-15 用户拍板）则走代理，无提示则直连。
async fn download_tool_file<R: Runtime>(
  server_url: Option<&str>,
  fallback_url: &str,
  target: &std::path::Path,
  app: &tauri::AppHandle<R>,
  tool_name: &str,
  proxy_hint: Option<String>,
) -> Result<(), String> {
  if let Some(surl) = server_url {
    match download_file_with_progress(surl, target, app, tool_name, None).await {
      Ok(()) => {
        log::info!(
          "[video_download] {} 已从服务器镜像下载: {}",
          tool_name,
          surl
        );
        return Ok(());
      }
      Err(e) => {
        log::warn!(
          "[video_download] {} 服务器镜像下载失败（{}），回退官方源: {}",
          tool_name,
          e,
          fallback_url
        );
        let _ = std::fs::remove_file(target);
      }
    }
  }
  download_file_with_progress(fallback_url, target, app, tool_name, proxy_hint.as_deref()).await
}

/// 运行工具获取版本输出（带 5 秒超时，避免卡住下载流程）
fn get_tool_version(path: &std::path::Path, arg: &str) -> Result<String, String> {
  let path = path.to_path_buf();
  let arg = arg.to_string();
  let (tx, rx) = std::sync::mpsc::channel();
  std::thread::spawn(move || {
    let mut cmd = std::process::Command::new(&path);
    cmd.arg(&arg).env("PYTHONIOENCODING", "utf-8");
    #[cfg(target_os = "windows")]
    {
      use std::os::windows::process::CommandExt;
      cmd.creation_flags(0x08000000);
    }
    let result = cmd
      .output()
      .map_err(|e| format!("执行失败: {}", e))
      .and_then(|output| String::from_utf8(output.stdout).map_err(|e| format!("解码失败: {}", e)));
    let _ = tx.send(result);
  });
  match rx.recv_timeout(std::time::Duration::from_secs(5)) {
    Ok(result) => result,
    Err(_) => Err("版本检测超时".to_string()),
  }
}

/// 从 ffmpeg -version 输出中提取版本号（第一行的第二个字段）
/// 例如: "ffmpeg version 6.1.1 Copyright ..." -> "6.1.1"
fn extract_ffmpeg_version(output: &str) -> Option<String> {
  output.lines().next().and_then(|line| {
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() >= 3
      && (parts[0].to_ascii_lowercase().contains("ffmpeg")
        || parts[0].to_ascii_lowercase().contains("ffprobe"))
    {
      Some(parts[2].to_string())
    } else {
      None
    }
  })
}

fn which(name: &str) -> Option<PathBuf> {
  let exe_name = if cfg!(windows) {
    format!("{}.exe", name)
  } else {
    name.to_string()
  };

  if let Ok(path) = std::env::var("PATH") {
    for dir in std::env::split_paths(&path) {
      let full = dir.join(&exe_name);
      if full.exists() {
        return Some(full);
      }
    }
  }
  None
}

/// 下载 yt-dlp
pub async fn download_yt_dlp<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
  let dl = get_downloader();
  if !dl.begin_tool_download("yt-dlp").await {
    log::info!("[video_download] yt-dlp 已在下载中，跳过");
    return Ok(());
  }

  let result = download_yt_dlp_inner(&app).await;
  dl.end_tool_download("yt-dlp").await;
  result
}

async fn download_yt_dlp_inner<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<(), String> {
  let dir = tools_dir();
  std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {}", e))?;

  let target = dir.join(yt_dlp_filename());
  let url = yt_dlp_download_url();
  // 服务器镜像：yt-dlp.exe 已托管；其他平台文件未上传，None 直接走官方源
  #[cfg(target_os = "windows")]
  let server_url = Some(format!(
    "{}/{}",
    crate::cloud_domain::SERVER_TOOLS_BASE_URL,
    yt_dlp_filename()
  ));
  #[cfg(not(target_os = "windows"))]
  let server_url: Option<String> = None;

  log::info!("[video_download] 下载 yt-dlp...");
  download_tool_file(server_url.as_deref(), url, &target, app, "yt-dlp", None).await?;

  // macOS/Linux 上需要加执行权限
  #[cfg(not(target_os = "windows"))]
  {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(&target) {
      let mut perms = meta.permissions();
      perms.set_mode(perms.mode() | 0o755);
      let _ = std::fs::set_permissions(&target, perms);
    }
  }

  get_downloader().set_yt_dlp_path(target).await;

  log::info!("[video_download] yt-dlp 下载完成");
  Ok(())
}

/// ffmpeg 下载 URL（按平台）
fn ffmpeg_download_url() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip"
  }
  #[cfg(target_os = "macos")]
  {
    "https://evermeet.cx/ffmpeg/getrelease/zip"
  }
  #[cfg(target_os = "linux")]
  {
    "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-linux64-gpl.tar.xz"
  }
}

/// QuickJS（quickjs-ng）可执行文件名 —— yt-dlp EJS n-challenge 的 JS 运行时。
/// 仅 1-2MB 单文件，用户零安装（程序自动备好），比 deno（约 100MB）轻得多。
/// 2026-12-11 实测：--no-js-runtimes --js-runtimes quickjs:<path> 单独用它
/// 完整解出 n-challenge（136+251 解析成功）。
fn quickjs_filename() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "qjs.exe"
  }
  #[cfg(not(target_os = "windows"))]
  {
    "qjs"
  }
}

/// QuickJS 下载 URL（按平台，quickjs-ng 官方 releases 原生单文件二进制，
/// 与 ffmpeg 同走 GitHub，不新增托管面）。
fn quickjs_download_url() -> &'static str {
  #[cfg(target_os = "windows")]
  {
    "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-windows-x86_64.exe"
  }
  #[cfg(target_os = "macos")]
  {
    #[cfg(target_arch = "aarch64")]
    {
      "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-darwin-arm64"
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
      "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-darwin-x86_64"
    }
  }
  #[cfg(target_os = "linux")]
  {
    #[cfg(target_arch = "aarch64")]
    {
      "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-linux-aarch64"
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
      "https://github.com/quickjs-ng/quickjs/releases/latest/download/qjs-linux-x86_64"
    }
  }
}

/// 确保 QuickJS（yt-dlp n-challenge 的 JS 运行时）就绪。
/// 2026-12-11 用户机日志实锤：没有 JS 运行时时 YouTube 的 n challenge
/// 解不了 →「Only images are available」→「Requested format is not available」，
/// 换多好的 Cookie 都没用。用户机不可能装 node/deno，程序自己备好 qjs。
/// 返回 (运行时名, 路径)，传给 yt-dlp --js-runtimes。
/// 注意：本机已装 deno/node 的环境不受影响——它们默认启用且优先级更高，
/// 这里显式补 quickjs 只为没有运行时的机器兜底。
/// 失败不阻塞下载（退回旧行为，由日志告警）。
async fn ensure_js_runtime<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<(String, PathBuf)> {
  let dir = tools_dir();
  let qjs_path = dir.join(quickjs_filename());
  if qjs_path.exists() {
    return Some(("quickjs".to_string(), qjs_path));
  }
  let dl = get_downloader();
  if !dl.begin_tool_download("quickjs").await {
    log::info!("[video_download] quickjs 已在下载中，跳过");
    return None;
  }
  let result = ensure_quickjs_inner(app, &dir, &qjs_path).await;
  dl.end_tool_download("quickjs").await;
  result
}

async fn ensure_quickjs_inner<R: Runtime>(
  app: &tauri::AppHandle<R>,
  _dir: &std::path::Path,
  qjs_path: &std::path::Path,
) -> Option<(String, PathBuf)> {
  let url = quickjs_download_url();
  let target = qjs_path.to_path_buf();
  // 服务器镜像：qjs-windows-x86_64.exe 已托管；其他平台未上传走官方源
  #[cfg(target_os = "windows")]
  let server_url = Some(format!(
    "{}/qjs-windows-x86_64.exe",
    crate::cloud_domain::SERVER_TOOLS_BASE_URL
  ));
  #[cfg(not(target_os = "windows"))]
  let server_url: Option<String> = None;
  log::info!("[video_download] 下载 QuickJS（yt-dlp n-challenge JS 运行时，约 2MB）...");
  // quickjs-ng 的 release 资产是原生二进制本体（非压缩包），直接下载落位
  if let Err(e) =
    download_tool_file(server_url.as_deref(), url, &target, app, "quickjs", None).await
  {
    log::warn!(
      "[video_download] QuickJS 下载失败（{e}），本次跳过（n-challenge 将无法求解，YouTube 可能只返回图片格式）"
    );
    let _ = std::fs::remove_file(&target);
    return None;
  }
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
  }
  if qjs_path.exists() {
    log::info!("[video_download] QuickJS 就绪: {}", qjs_path.display());
    Some(("quickjs".to_string(), qjs_path.to_path_buf()))
  } else {
    log::warn!(
      "[video_download] QuickJS 下载后未找到 {}，本次跳过",
      qjs_path.display()
    );
    None
  }
}

/// 下载 ffmpeg + ffprobe
pub async fn download_ffmpeg<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
  let dl = get_downloader();
  if !dl.begin_tool_download("ffmpeg").await {
    log::info!("[video_download] ffmpeg 已在下载中，跳过");
    return Ok(());
  }

  let result = download_ffmpeg_inner(&app).await;
  dl.end_tool_download("ffmpeg").await;
  result
}

async fn download_ffmpeg_inner<R: Runtime>(app: &tauri::AppHandle<R>) -> Result<(), String> {
  let dir = tools_dir();
  std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {}", e))?;

  let url = ffmpeg_download_url();

  // 按平台选择归档文件名和解压方式
  #[cfg(target_os = "linux")]
  let archive_path = dir.join("ffmpeg.tar.xz");
  #[cfg(not(target_os = "linux"))]
  let archive_path = dir.join("ffmpeg.zip");

  // 服务器镜像：Windows 的 BtbN 归档已托管（与 GitHub 同名）；其他平台走官方源
  #[cfg(target_os = "windows")]
  let server_url = Some(format!(
    "{}/ffmpeg-master-latest-win64-gpl.zip",
    crate::cloud_domain::SERVER_TOOLS_BASE_URL
  ));
  #[cfg(not(target_os = "windows"))]
  let server_url: Option<String> = None;

  log::info!("[video_download] 下载 ffmpeg...");
  download_tool_file(
    server_url.as_deref(),
    url,
    &archive_path,
    app,
    "ffmpeg",
    None,
  )
  .await?;

  // 解压
  log::info!("[video_download] 解压 ffmpeg...");
  let extractor = crate::extraction::Extractor;
  #[cfg(target_os = "linux")]
  {
    extractor
      .extract_tar_xz(&archive_path, &dir, None)
      .await
      .map_err(|e| format!("解压失败: {}", e))?;
  }
  #[cfg(not(target_os = "linux"))]
  {
    extractor
      .extract_zip(&archive_path, &dir, None)
      .await
      .map_err(|e| format!("解压失败: {}", e))?;
  }

  // evermeet.cx 的 ffmpeg zip 只含 ffmpeg 单个二进制，ffprobe 必须单独下载，
  // 否则 macOS 上工具检查永远缺 ffprobe、视频下载不可用。
  #[cfg(target_os = "macos")]
  {
    let ffprobe_archive = dir.join("ffprobe.zip");
    download_file_with_progress(
      "https://evermeet.cx/ffmpeg/getrelease/ffprobe/zip",
      &ffprobe_archive,
      app,
      "ffprobe",
      None,
    )
    .await?;
    extractor
      .extract_zip(&ffprobe_archive, &dir, None)
      .await
      .map_err(|e| format!("解压 ffprobe 失败: {}", e))?;
    let _ = std::fs::remove_file(&ffprobe_archive);
  }

  // 找到解压出来的 ffmpeg 和 ffprobe
  // 解压后结构可能是:
  //   1. video-tools/ffmpeg (macOS evermeet.cx: 根目录直接是二进制)
  //   2. video-tools/bin/ffmpeg (flatten 后，单层目录被拍平)
  //   3. video-tools/xxx/bin/ffmpeg (没被拍平，保留原始子目录)
  let mut found_ffmpeg = None;
  let mut found_ffprobe = None;

  // 先检查根目录（macOS evermeet.cx 的 zip 解压后直接在根目录）
  let root_ffmpeg = dir.join(ffmpeg_filename());
  let root_ffprobe = dir.join(ffprobe_filename());
  if root_ffmpeg.exists() {
    found_ffmpeg = Some(root_ffmpeg);
  }
  if root_ffprobe.exists() {
    found_ffprobe = Some(root_ffprobe);
  }

  // 再检查直接的 bin 目录（flatten 后的情况）
  if found_ffmpeg.is_none() || found_ffprobe.is_none() {
    let direct_bin = dir.join("bin");
    if direct_bin.exists() {
      let ffmpeg = direct_bin.join(ffmpeg_filename());
      let ffprobe = direct_bin.join(ffprobe_filename());
      if found_ffmpeg.is_none() && ffmpeg.exists() {
        found_ffmpeg = Some(ffmpeg);
      }
      if found_ffprobe.is_none() && ffprobe.exists() {
        found_ffprobe = Some(ffprobe);
      }
    }
  }

  // 如果直接 bin 没找到，再遍历子目录查找（兼容未拍平的情况）
  if found_ffmpeg.is_none() || found_ffprobe.is_none() {
    if let Ok(entries) = std::fs::read_dir(&dir) {
      for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.file_name().and_then(|n| n.to_str()) != Some("bin") {
          let bin_dir = path.join("bin");
          if bin_dir.exists() {
            let ffmpeg = bin_dir.join(ffmpeg_filename());
            let ffprobe = bin_dir.join(ffprobe_filename());
            if found_ffmpeg.is_none() && ffmpeg.exists() {
              found_ffmpeg = Some(ffmpeg);
            }
            if found_ffprobe.is_none() && ffprobe.exists() {
              found_ffprobe = Some(ffprobe);
            }
          }
        }
      }
    }
  }

  // 复制到工具目录根
  if let Some(src) = found_ffmpeg {
    let dst = dir.join(ffmpeg_filename());
    let _ = std::fs::copy(&src, &dst);
    // macOS/Linux 上需要加执行权限
    #[cfg(not(target_os = "windows"))]
    {
      use std::os::unix::fs::PermissionsExt;
      if let Ok(meta) = std::fs::metadata(&dst) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o755);
        let _ = std::fs::set_permissions(&dst, perms);
      }
    }
  }
  if let Some(src) = found_ffprobe {
    let dst = dir.join(ffprobe_filename());
    let _ = std::fs::copy(&src, &dst);
    #[cfg(not(target_os = "windows"))]
    {
      use std::os::unix::fs::PermissionsExt;
      if let Ok(meta) = std::fs::metadata(&dst) {
        let mut perms = meta.permissions();
        perms.set_mode(perms.mode() | 0o755);
        let _ = std::fs::set_permissions(&dst, perms);
      }
    }
    // 单独发 ffprobe 的完成进度，让前端显示独立提示框
    let _ = app.emit(
      "video-download:tool-download-progress",
      serde_json::json!({
        "tool": "ffprobe",
        "progress": 100.0,
        "downloaded": 1,
        "total": 1,
      }),
    );
  }

  // 清理归档
  let _ = std::fs::remove_file(&archive_path);

  log::info!("[video_download] ffmpeg 下载完成");
  Ok(())
}

/// 带进度的文件下载。`proxy_url` = Some 时走该代理（socks5://...），官方源
///（GitHub）下载跟随账号节点用；自家服务器镜像国内直连更快，传 None。
async fn download_file_with_progress<R: Runtime>(
  url: &str,
  target: &std::path::Path,
  app: &tauri::AppHandle<R>,
  tool_name: &str,
  proxy_url: Option<&str>,
) -> Result<(), String> {
  let mut builder = reqwest::Client::builder();
  if let Some(p) = proxy_url {
    builder = builder.proxy(reqwest::Proxy::all(p).map_err(|e| format!("代理配置失败: {}", e))?);
  }
  let client = builder
    .build()
    .map_err(|e| format!("创建客户端失败: {}", e))?;

  let resp = client
    .get(url)
    .send()
    .await
    .map_err(|e| format!("下载失败: {}", e))?;

  // 非 2xx 一律失败（404/5xx 的 HTML 错误页绝不能落盘当成二进制——2026-12-15
  // 实测镜像文件名对不上时 404 页被存成 qjs.exe，138 字节垃圾导致 n-challenge 挂）
  let status = resp.status();
  if !status.is_success() {
    return Err(format!("HTTP {}: {}", status.as_u16(), url));
  }
  // 服务器返回的错误页有时也带 200（反代层），再按内容类型和大小兜底拦一道
  if let Some(ct) = resp.headers().get(reqwest::header::CONTENT_TYPE) {
    let ct = ct.to_str().unwrap_or("").to_lowercase();
    if ct.contains("text/html") {
      return Err(format!("下载到 HTML 错误页（疑似反代拦截）: {}", url));
    }
  }
  let total_size = resp.content_length().unwrap_or(0);
  let mut downloaded: u64 = 0;

  use tokio::io::AsyncWriteExt;
  let mut file = tokio::fs::File::create(target)
    .await
    .map_err(|e| format!("创建文件失败: {}", e))?;

  let mut stream = resp.bytes_stream();
  use futures_util::StreamExt;

  while let Some(chunk) = stream.next().await {
    let chunk = chunk.map_err(|e| format!("下载错误: {}", e))?;
    file
      .write_all(&chunk)
      .await
      .map_err(|e| format!("写入文件失败: {}", e))?;
    downloaded += chunk.len() as u64;

    // 发送进度事件
    if total_size > 0 {
      let progress = (downloaded as f64 / total_size as f64) * 100.0;
      let _ = app.emit(
        "video-download:tool-download-progress",
        serde_json::json!({
          "tool": tool_name,
          "progress": progress,
          "downloaded": downloaded,
          "total": total_size,
        }),
      );
    }
  }

  file.flush().await.map_err(|e| e.to_string())?;
  Ok(())
}

#[tauri::command]
pub async fn video_download_check_tools() -> Result<ToolStatus, String> {
  Ok(check_tools().await)
}

#[tauri::command]
pub async fn video_download_download_yt_dlp<R: Runtime>(
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  let res = download_yt_dlp(app).await;
  if res.is_ok() {
    // 手动下载/更新 yt-dlp 成功同样视为一次升级检测（更新按钮旁时间刷新）
    write_update_check(&local_today(), now_secs());
  }
  res
}

/// 更新或下载 yt-dlp：先尝试 yt-dlp -U 自更新，失败则从 GitHub 下载
#[tauri::command]
pub async fn video_download_update_tool<R: Runtime>(
  app: tauri::AppHandle<R>,
) -> Result<String, String> {
  let dir = tools_dir();
  std::fs::create_dir_all(&dir).map_err(|e| format!("创建目录失败: {}", e))?;

  let yt_dlp_path = dir.join(yt_dlp_filename());

  // 如果文件存在，先尝试 yt-dlp -U 自更新
  if yt_dlp_path.exists() {
    log::info!("[video_download] 尝试 yt-dlp -U 自更新...");
    let _ = app.emit(
      "video-download:tool-update-status",
      serde_json::json!({ "status": "updating", "message": "正在自更新 yt-dlp..." }),
    );

    let mut tcmd = tokio::process::Command::new(&yt_dlp_path);
    tcmd
      .arg("-U")
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped());
    #[cfg(target_os = "windows")]
    {
      tcmd.creation_flags(0x08000000);
    }
    let output = tcmd.output().await;

    match output {
      Ok(result) => {
        let stdout = String::from_utf8_lossy(&result.stdout).to_string();
        let stderr = String::from_utf8_lossy(&result.stderr).to_string();
        let combined = format!("{}\n{}", stdout, stderr);

        if result.status.success() {
          log::info!("[video_download] yt-dlp 自更新成功");
          let _ = app.emit(
            "video-download:tool-update-status",
            serde_json::json!({ "status": "done", "message": "yt-dlp 更新成功" }),
          );
          return Ok("yt-dlp 自更新成功".to_string());
        }

        // 检查是否是网络错误或不可用
        let is_network_error = combined.contains("unable")
          || combined.contains("connection")
          || combined.contains("timeout")
          || combined.contains("proxy")
          || combined.contains("403")
          || combined.contains("ERROR");

        if !is_network_error {
          // 不是网络错误，可能是版本已最新
          log::info!("[video_download] yt-dlp 已是最新版本");
          let _ = app.emit(
            "video-download:tool-update-status",
            serde_json::json!({ "status": "done", "message": "yt-dlp 已是最新版本" }),
          );
          return Ok("yt-dlp 已是最新版本".to_string());
        }

        log::warn!(
          "[video_download] yt-dlp -U 失败，回退到 GitHub 下载: {}",
          combined.trim()
        );
      }
      Err(e) => {
        log::warn!(
          "[video_download] yt-dlp -U 执行失败，回退到 GitHub 下载: {}",
          e
        );
      }
    }
  }

  // 文件不存在或自更新失败：优先服务器镜像（国内直连快），失败再走 GitHub。
  // 无账号上下文（前端手动触发），两段都直连。
  let _ = app.emit(
    "video-download:tool-update-status",
    serde_json::json!({ "status": "downloading", "message": "正在下载 yt-dlp（优先服务器镜像）..." }),
  );

  let url = yt_dlp_download_url();
  #[cfg(target_os = "windows")]
  let server_url = Some(format!(
    "{}/{}",
    crate::cloud_domain::SERVER_TOOLS_BASE_URL,
    yt_dlp_filename()
  ));
  #[cfg(not(target_os = "windows"))]
  let server_url: Option<String> = None;
  download_tool_file(
    server_url.as_deref(),
    url,
    &yt_dlp_path,
    &app,
    "yt-dlp",
    None,
  )
  .await?;

  // macOS/Linux 上需要加执行权限
  #[cfg(not(target_os = "windows"))]
  {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(&yt_dlp_path) {
      let mut perms = meta.permissions();
      perms.set_mode(perms.mode() | 0o755);
      let _ = std::fs::set_permissions(&yt_dlp_path, perms);
    }
  }

  get_downloader().set_yt_dlp_path(yt_dlp_path).await;

  let _ = app.emit(
    "video-download:tool-update-status",
    serde_json::json!({ "status": "done", "message": "yt-dlp 下载完成" }),
  );

  log::info!("[video_download] yt-dlp 下载完成");

  // 检查 ffmpeg 和 ffprobe 是否存在，不存在则下载
  let ffmpeg_path = dir.join(ffmpeg_filename());
  let ffprobe_path = dir.join(ffprobe_filename());

  if !ffmpeg_path.exists() || !ffprobe_path.exists() {
    log::info!("[video_download] 检测到 ffmpeg/ffprobe 缺失，开始下载...");
    let _ = app.emit(
      "video-download:tool-update-status",
      serde_json::json!({ "status": "downloading", "message": "正在下载 ffmpeg/ffprobe..." }),
    );
    download_ffmpeg(app.clone()).await?;
    let _ = app.emit(
      "video-download:tool-update-status",
      serde_json::json!({ "status": "done", "message": "ffmpeg 下载完成" }),
    );
    log::info!("[video_download] ffmpeg 下载完成");
  } else {
    log::info!("[video_download] ffmpeg/ffprobe 已存在，跳过下载");
  }

  Ok("工具更新完成".to_string())
}

#[tauri::command]
pub async fn video_download_download_ffmpeg<R: Runtime>(
  app: tauri::AppHandle<R>,
) -> Result<(), String> {
  download_ffmpeg(app).await
}

#[tauri::command]
pub async fn video_download_is_downloading_tools() -> Result<bool, String> {
  Ok(get_downloader().is_downloading_tools().await)
}

// ========== 每日 yt-dlp 升级检测 ==========

/// 每日检测结果持久化文件（video-tools/last_update_check.json），
/// 前端「更新工具」按钮旁显示检测时间。
fn update_check_file() -> PathBuf {
  tools_dir().join("last_update_check.json")
}

/// 读取上次每日检测记录 (本地日期 "YYYY-MM-DD", 时间戳秒)
fn read_update_check() -> Option<(String, i64)> {
  let text = std::fs::read_to_string(update_check_file()).ok()?;
  let v: serde_json::Value = serde_json::from_str(&text).ok()?;
  let day = v.get("day")?.as_str()?.to_string();
  let ts = v.get("ts")?.as_i64()?;
  Some((day, ts))
}

fn write_update_check(day: &str, ts: i64) {
  let json = serde_json::json!({ "day": day, "ts": ts });
  let _ = std::fs::write(update_check_file(), json.to_string());
}

fn local_today() -> String {
  chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// 并发保护：同一天多个下载请求并发进来只跑一次检测
static DAILY_UPDATE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 上次每日检测时间戳（文件不存在或损坏 → 0）
pub fn get_last_update_check_ts() -> i64 {
  read_update_check().map(|(_, ts)| ts).unwrap_or(0)
}

#[tauri::command]
pub async fn video_download_get_last_update_check() -> Result<i64, String> {
  Ok(get_last_update_check_ts())
}

#[tauri::command]
pub async fn video_download_get_last_cookie_time() -> Result<i64, String> {
  Ok(get_downloader().get_last_cookie_time().await)
}

/// 打开下载目录（在资源管理器/访达中显示）
#[tauri::command]
pub async fn video_download_open_dir(path: String) -> Result<(), String> {
  // 规范化路径（Windows 下把 / 转成 \）
  let target = if cfg!(windows) {
    PathBuf::from(path.replace('/', "\\"))
  } else {
    PathBuf::from(&path)
  };
  let dir = if target.is_file() {
    target.parent().map(|d| d.to_path_buf()).unwrap_or(target)
  } else {
    target
  };

  log::info!("[video_download] open_dir 请求, 原始路径: {}", path);
  log::info!("[video_download] open_dir 目标目录: {}", dir.display());
  log::info!("[video_download] open_dir 目录是否存在: {}", dir.exists());

  if !dir.exists() {
    log::error!("[video_download] open_dir 失败: 目录不存在");
    return Err("目录不存在".to_string());
  }

  let dir_str = dir.to_string_lossy().to_string();

  #[cfg(target_os = "windows")]
  {
    log::info!("[video_download] open_dir 执行: explorer \"{}\"", dir_str);
    // Windows: 用 explorer 打开目录
    std::process::Command::new("explorer")
      .arg(&dir_str)
      .spawn()
      .map_err(|e| format!("Failed to open dir: {e}"))?;
  }
  #[cfg(target_os = "macos")]
  {
    std::process::Command::new("open")
      .arg(&dir_str)
      .spawn()
      .map_err(|e| format!("Failed to open dir: {e}"))?;
  }
  #[cfg(target_os = "linux")]
  {
    std::process::Command::new("xdg-open")
      .arg(&dir_str)
      .spawn()
      .map_err(|e| format!("Failed to open dir: {e}"))?;
  }

  Ok(())
}

/// 获取日志目录路径
#[tauri::command]
pub async fn video_download_get_log_dir() -> Result<String, String> {
  let dir = tools_dir().join("logs");
  let _ = std::fs::create_dir_all(&dir);
  Ok(dir.to_string_lossy().to_string())
}

/// 获取指定任务的日志文件路径
#[tauri::command]
pub async fn video_download_get_task_log_path(task_id: String) -> Result<String, String> {
  let dir = tools_dir().join("logs");
  let _ = std::fs::create_dir_all(&dir);
  let path = dir.join(format!("download_{}.log", task_id));
  Ok(path.to_string_lossy().to_string())
}

/// 打开失败时的自愈定位：任务记录的文件名可能因 Windows stdout 编码
/// 丢失 emoji 等字符（emoji→空格）。从记录名里提取数字 ID，在原目录里
/// 按名字含该 ID 的视频文件找回真实路径。
fn relocate_broken_file(path: &std::path::Path) -> Option<PathBuf> {
  let name = path.file_name()?.to_string_lossy().to_string();
  let id = name
    .split(|c: char| !c.is_ascii_digit())
    .filter(|s| s.len() >= 8)
    .max_by_key(|s| s.len())?;
  let dir = path.parent()?;
  let mut best: Option<(PathBuf, u64)> = None;
  for entry in std::fs::read_dir(dir).ok()?.flatten() {
    let p = entry.path();
    if !p.is_file() {
      continue;
    }
    let n = p.file_name()?.to_string_lossy().to_string();
    let nl = n.to_lowercase();
    let is_video = [
      ".mp4", ".mkv", ".webm", ".mov", ".avi", ".m4v", ".flv", ".wmv",
    ]
    .iter()
    .any(|e| nl.ends_with(e));
    if !is_video || !n.contains(id) {
      continue;
    }
    if let Ok(meta) = std::fs::metadata(&p) {
      if best.as_ref().is_none_or(|(_, s)| meta.len() > *s) {
        best = Some((p, meta.len()));
      }
    }
  }
  best.map(|(p, _)| p)
}

/// 用默认程序打开视频文件
#[tauri::command]
pub async fn video_download_open_file(path: String) -> Result<(), String> {
  // 规范化路径（Windows 下把 / 转成 \）
  let mut p = if cfg!(windows) {
    PathBuf::from(path.replace('/', "\\"))
  } else {
    PathBuf::from(&path)
  };

  // 记录名打不开时先尝试自愈定位（文件名里 emoji 等字符丢失的场景）
  if !p.exists() {
    if let Some(found) = relocate_broken_file(&p) {
      log::info!("[video_download] open_file 自愈定位: {}", found.display());
      p = found;
    }
  }

  log::info!("[video_download] open_file 请求, 原始路径: {}", path);
  log::info!("[video_download] open_file 规范化后: {}", p.display());
  log::info!("[video_download] open_file 文件是否存在: {}", p.exists());
  log::info!("[video_download] open_file 是否文件: {}", p.is_file());

  if !p.exists() {
    log::error!("[video_download] open_file 失败: 文件不存在");
    return Err("文件不存在".to_string());
  }

  let file_str = p.to_string_lossy().to_string();

  #[cfg(target_os = "windows")]
  {
    // Windows 下用 explorer 直接打开文件（更可靠，支持中文路径）
    log::info!("[video_download] open_file 执行: explorer \"{}\"", file_str);
    match std::process::Command::new("explorer")
      .arg(&file_str)
      .spawn()
    {
      Ok(_) => {
        log::info!("[video_download] open_file explorer 启动成功");
      }
      Err(e) => {
        log::error!("[video_download] open_file explorer 启动失败: {}", e);
        // fallback: 用 cmd /c start
        log::info!("[video_download] open_file fallback 到 cmd /c start");
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", &file_str]);
        #[cfg(target_os = "windows")]
        {
          use std::os::windows::process::CommandExt;
          cmd.creation_flags(0x08000000);
        }
        cmd
          .spawn()
          .map_err(|e| format!("Failed to open file: {e}"))?;
      }
    }
  }
  #[cfg(target_os = "macos")]
  {
    std::process::Command::new("open")
      .arg(&file_str)
      .spawn()
      .map_err(|e| format!("Failed to open file: {e}"))?;
  }
  #[cfg(target_os = "linux")]
  {
    std::process::Command::new("xdg-open")
      .arg(&file_str)
      .spawn()
      .map_err(|e| format!("Failed to open file: {e}"))?;
  }

  Ok(())
}

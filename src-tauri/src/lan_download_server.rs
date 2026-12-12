//! 局域网下载站（2026-12-12）：局域网用户经网页提交视频下载，由本机的
//! 视频下载链路（Cookie 链 / yt-dlp / 统一任务队列）下载，完成后直接
//! HTTP 传输文件给局域网用户。
//!
//! 设计要点：
//! - **独立服务，绑定 0.0.0.0**：绝不复用 api_server 的监听——那边挂着
//!   profile 控制等敏感路由且只绑 127.0.0.1，暴露到局域网是安全事故。
//!   本服务只有 5 个窄路由，全部围绕下载任务。
//! - **免登录（2026-12-12 用户决策）**：局域网环境视为安全，不做访问码
//!   与 token 鉴权——之前访问码方案在服务重启后 token 失效导致下载报
//!   401，用户明确要求去掉。路由本身极窄且只读任务表，无路径注入面。
//! - **统一队列**：提交直接调 VideoDownloader::add_task（与嗅探/手动同一
//!   队列），任务标 source="lan"，网页列表展示全部任务与来源。
//! - **文件传输安全**：路径只从任务表取（id → filename + download_dir），
//!   状态必须 Completed，绝无用户可控路径参数——不存在目录穿越面。

use axum::{
  extract::{Path as AxumPath, State},
  http::{header, StatusCode},
  response::{IntoResponse, Response},
  routing::{get, post},
  Json, Router,
};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;
use tokio_util::io::ReaderStream;

use crate::video_downloader::VideoDownloader;

const LAN_PAGE_HTML: &str = include_str!("../resources/lan_download.html");

/// 服务内部状态（axum State）
#[derive(Clone)]
struct LanServerState {
  app_handle: tauri::AppHandle,
}

#[derive(Default)]
pub struct LanDownloadServer {
  port: Option<u16>,
  shutdown_tx: Option<mpsc::Sender<()>>,
  task_handle: Option<tokio::task::JoinHandle<()>>,
}

static LAN_SERVER: std::sync::OnceLock<Arc<Mutex<LanDownloadServer>>> = std::sync::OnceLock::new();

fn lan_server() -> &'static Arc<Mutex<LanDownloadServer>> {
  LAN_SERVER.get_or_init(|| Arc::new(Mutex::new(LanDownloadServer::default())))
}

impl LanDownloadServer {
  /// 启动服务（已在运行则先停旧的再起新的，端口变更即时生效）
  pub async fn start(app: tauri::AppHandle, port: u16) -> Result<(), String> {
    // 旧实例可能不存在（首次启动），stop 失败不影响启动
    let _ = Self::stop().await;

    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{port}"))
      .await
      .map_err(|e| format!("端口 {port} 占用或不可用: {e}"))?;
    let actual_port = listener.local_addr().map_err(|e| e.to_string())?.port();

    let state = LanServerState {
      app_handle: app.clone(),
    };

    let app_router = Router::new()
      .route("/", get(lan_index))
      .route("/api/download", post(lan_submit))
      .route("/api/tasks", get(lan_tasks))
      .route("/api/task/{id}/cancel", post(lan_task_cancel))
      .route("/api/task/{id}/retry", post(lan_task_retry))
      .route("/api/task/{id}/delete", post(lan_task_delete))
      .route("/api/file/{id}", get(lan_file))
      .with_state(state);

    let (shutdown_tx, mut shutdown_rx) = mpsc::channel(1);
    let task_handle = tokio::spawn(async move {
      let server = axum::serve(listener, app_router);
      tokio::select! {
        _ = server => {},
        _ = shutdown_rx.recv() => {},
      }
    });

    let mut guard = lan_server().lock().unwrap();
    guard.port = Some(actual_port);
    guard.shutdown_tx = Some(shutdown_tx);
    guard.task_handle = Some(task_handle);
    log::info!("[lan_download] 局域网下载站已启动，0.0.0.0:{actual_port}");
    Ok(())
  }

  /// 停止服务（未运行时静默返回 Ok）
  pub async fn stop() -> Result<(), String> {
    // 锁内只做字段摘取（std MutexGuard 非 Send，绝不能持有它跨 await），
    // 通知与等待都在锁外执行
    let (tx, handle) = {
      let mut guard = lan_server().lock().unwrap();
      (guard.shutdown_tx.take(), guard.task_handle.take())
    };
    if let Some(tx) = tx {
      let _ = tx.send(()).await;
    }
    if let Some(handle) = handle {
      let _ = handle.await;
    }
    let mut guard = lan_server().lock().unwrap();
    guard.port = None;
    Ok(())
  }

  pub async fn status() -> LanServerStatus {
    let guard = lan_server().lock().unwrap();
    LanServerStatus {
      running: guard.port.is_some(),
      port: guard.port,
      addresses: if guard.port.is_some() {
        lan_ip_addresses(guard.port.unwrap_or(0))
      } else {
        Vec::new()
      },
    }
  }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LanServerStatus {
  pub running: bool,
  pub port: Option<u16>,
  /// 本机局域网访问地址（http://IP:port），给用户复制分发
  pub addresses: Vec<String>,
}

/// 枚举本机局域网 IPv4 地址：UDP connect 技巧拿默认路由出口 IP；
/// 多目标依次尝试（外网探测被防火墙拦时换国内公共 DNS），
/// 全失败时返回空，前端提示用户 ipconfig 自查。
fn lan_ip_addresses(port: u16) -> Vec<String> {
  let mut out = Vec::new();
  for target in ["8.8.8.8:80", "223.5.5.5:53", "114.114.114.114:53"] {
    if let Ok(s) = std::net::UdpSocket::bind("0.0.0.0:0") {
      if s.connect(target).is_ok() {
        if let Ok(addr) = s.local_addr() {
          let ip = addr.ip().to_string();
          if !addr.ip().is_loopback()
            && !out
              .iter()
              .any(|u: &String| u.as_str().contains(ip.as_str()))
          {
            out.push(format!("http://{ip}:{port}"));
          }
        }
      }
    }
    if !out.is_empty() {
      break;
    }
  }
  out
}

// ==================== 提交下载 ====================

#[derive(Deserialize)]
struct SubmitRequest {
  urls: Vec<String>,
}

/// 提交结果：每个 URL 一条（成功带 taskId，失败带 error），批量粘贴时
/// 部分行无效不拖累其他行
#[derive(Debug, serde::Serialize)]
struct SubmitItem {
  url: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  task_id: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  error: Option<String>,
}

async fn lan_submit(
  State(state): State<LanServerState>,
  Json(req): Json<SubmitRequest>,
) -> Response {
  let dl = crate::video_downloader::get_downloader().clone();
  let mut results: Vec<SubmitItem> = Vec::new();
  for raw in &req.urls {
    let url = raw.trim().to_string();
    if url.is_empty() {
      continue; // 批量粘贴的空行/纯空白直接忽略
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
      results.push(SubmitItem {
        url,
        task_id: None,
        error: Some("不是有效的 http(s) 链接".to_string()),
      });
      continue;
    }
    let task_id = dl.add_task(url.clone(), &state.app_handle).await;
    dl.set_task_source(&task_id, "lan").await;
    log::info!("[lan_download] 局域网任务已入队: {task_id}");
    results.push(SubmitItem {
      url,
      task_id: Some(task_id),
      error: None,
    });
  }
  Json(serde_json::json!({ "results": results })).into_response()
}

// ==================== 任务列表 ====================

async fn lan_tasks(State(_state): State<LanServerState>) -> Response {
  let dl = crate::video_downloader::get_downloader();
  let tasks = dl.list_tasks().await;
  // 网页需要快照级字段：进度/状态/速度/大小/失败原因/来源。
  // 直接复用 DownloadTask 的 serde 结构（字段本就 Serialize）。
  Json(serde_json::json!({ "tasks": tasks })).into_response()
}

// ==================== 任务操作（取消/重试/删除） ====================

macro_rules! lan_task_op {
  ($fn_name:ident, $method:expr) => {
    async fn $fn_name(
      State(state): State<LanServerState>,
      AxumPath(id): AxumPath<String>,
    ) -> Response {
      let dl = crate::video_downloader::get_downloader().clone();
      $method(&dl, &id, &state.app_handle).await;
      Json(serde_json::json!({ "ok": true })).into_response()
    }
  };
}

lan_task_op!(lan_task_cancel, VideoDownloader::cancel_task);
lan_task_op!(lan_task_retry, VideoDownloader::retry_task);
lan_task_op!(lan_task_delete, VideoDownloader::delete_task);

// ==================== 文件传输 ====================

/// 完成任务的文件传输：Content-Disposition 带原文件名（浏览器另存为用），
/// tokio_util ReaderStream 流式发送（几个 GB 的视频不能整读进内存）。
/// 路径仅由 task_id 反查任务表得到，用户无法注入任意路径。
async fn lan_file(
  State(_state): State<LanServerState>,
  AxumPath(id): AxumPath<String>,
) -> Response {
  let dl = crate::video_downloader::get_downloader();
  let settings = dl.get_settings().await;
  let (filename, status_ok) = {
    let tasks = dl.list_tasks().await;
    match tasks.iter().find(|t| t.id == id) {
      Some(t) => (
        t.filename.clone().unwrap_or_default(),
        matches!(t.status, crate::video_downloader::DownloadStatus::Completed),
      ),
      None => (String::new(), false),
    }
  };
  if !status_ok || filename.is_empty() {
    return (
      StatusCode::NOT_FOUND,
      Json(serde_json::json!({ "error": "任务不存在或尚未完成，没有可传输的文件" })),
    )
      .into_response();
  }
  let dir = if settings.download_dir.trim().is_empty() {
    crate::video_downloader::default_download_dir()
  } else {
    PathBuf::from(&settings.download_dir)
  };
  let path = dir.join(&filename);
  let file = match tokio::fs::File::open(&path).await {
    Ok(f) => f,
    Err(e) => {
      log::warn!("[lan_download] 文件打开失败 {path:?}: {e}");
      return (
        StatusCode::NOT_FOUND,
        Json(serde_json::json!({ "error": format!("文件已被移动或删除: {filename}") })),
      )
        .into_response();
    }
  };
  let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);
  // 文件名进 header 要符合 RFC 5987（中文/空格/引号安全）
  let encoded: String = filename
    .bytes()
    .map(|b| {
      if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_') {
        (b as char).to_string()
      } else {
        format!("%{b:02X}")
      }
    })
    .collect();
  let mime = mime_guess::from_path(&filename).first_or_octet_stream();
  let stream = ReaderStream::new(file);
  let body = axum::body::Body::from_stream(stream);
  (
    StatusCode::OK,
    [
      (header::CONTENT_TYPE, mime.to_string()),
      (
        header::CONTENT_DISPOSITION,
        format!("attachment; filename*=UTF-8''{encoded}"),
      ),
      (header::CONTENT_LENGTH, size.to_string()),
    ],
    body,
  )
    .into_response()
}

// ==================== 网页入口 ====================

async fn lan_index() -> axum::response::Html<&'static str> {
  axum::response::Html(LAN_PAGE_HTML)
}

// ==================== Tauri 命令 ====================

/// 启动局域网下载站（设置保存时调用；已在运行则按新配置重启）
#[tauri::command]
pub async fn lan_download_server_start(app: tauri::AppHandle, port: u16) -> Result<(), String> {
  LanDownloadServer::start(app, port).await
}

/// 停止局域网下载站
#[tauri::command]
pub async fn lan_download_server_stop() -> Result<(), String> {
  LanDownloadServer::stop().await
}

/// 查询运行状态 + 局域网访问地址
#[tauri::command]
pub async fn lan_download_server_status() -> LanServerStatus {
  LanDownloadServer::status().await
}

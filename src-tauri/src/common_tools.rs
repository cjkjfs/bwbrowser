//! 工具库（2026-12-13）：从云端 common_tools.php 拉取公司可见的工具清单，
//! 批量下载安装包并静默/向导安装。
//!
//! - 清单：`common_tools.php?action=list_api&token=...&company_id=N`，
//!   服务端按 company_ids 隔离（空=全公司可见）。前端「清单为空 → 不显示
//!   工具库 TAB」。
//! - 下载：reqwest 流式写盘 + `common-tools:progress` 事件（tool_id、
//!   phase、progress、msg），前端 250ms 节流渲染。
//! - 安装：`ShellExecuteW runas` 触发 UAC 提权执行安装包（静默参数来自
//!   服务端 silent_arg，为空则只启动向导）；无参数时 `open` 仅下载。
//! - 已装检测：本地标记文件（settings 目录 common_tools_installed.json），
//!   安装成功后记录 tool_id + version；重装系统/换机后点「标记未安装」重置。

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

use crate::cloud_domain::{CLOUD_API_URL, CLOUD_ROOT};

/// 服务端开放清单接口的固定 token（common_tools.php 内同名常量）
const COMMON_TOOLS_API_TOKEN: &str = "wbtk_7f3a9c2e51d84b60";

/// 清单接口 URL：https://baowenku.com/tk/common_tools.php
fn common_tools_api_url() -> String {
  // CLOUD_API_URL = https://baowenku.com；tk 目录拼在站点根下
  format!("{CLOUD_API_URL}/tk/common_tools.php")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommonTool {
  pub name: String,
  pub category: String,
  pub version: String,
  pub win_url: String,
  #[serde(default)]
  pub mac_url: String,
  #[serde(default)]
  pub silent_arg: String,
  #[serde(default)]
  pub icon_url: String,
  #[serde(default)]
  pub description: String,
  #[serde(default)]
  pub fetch_hint: String,
}

#[derive(Debug, Deserialize)]
struct ListApiResponse {
  ok: bool,
  #[serde(default)]
  msg: Option<String>,
  #[serde(default)]
  tools: Vec<CommonTool>,
}

/// 下载安装进度事件（前端 listen("common-tools:progress")）
#[derive(Debug, Clone, Serialize)]
struct ToolProgressEvent {
  /// 前端传回的批次 id（每次批量操作唯一，用于丢弃过期事件）
  batch_id: String,
  tool_name: String,
  /// download | install | done | error
  phase: String,
  /// 0-100（download 阶段有效）
  progress: f64,
  #[serde(skip_serializing_if = "Option::is_none")]
  msg: Option<String>,
}

fn emit_progress(app: &AppHandle, ev: ToolProgressEvent) {
  let _ = app.emit("common-tools:progress", &ev);
}

/// 已装标记持久化路径（settings 目录下）
fn installed_marker_path() -> Result<PathBuf, String> {
  let dir = crate::app_dirs::settings_dir();
  std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
  Ok(dir.join("common_tools_installed.json"))
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct InstalledMarker {
  /// tool name → version（工具名做 key，服务端改名相当于新工具）
  installed: std::collections::HashMap<String, String>,
}

fn load_installed_marker() -> InstalledMarker {
  let Ok(path) = installed_marker_path() else {
    return InstalledMarker::default();
  };
  match std::fs::read(&path) {
    Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
    Err(_) => InstalledMarker::default(),
  }
}

fn save_installed_marker(m: &InstalledMarker) -> Result<(), String> {
  let path = installed_marker_path()?;
  let data = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
  // 原子写：临时文件 + rename
  let tmp = path.with_extension("json.tmp");
  std::fs::write(&tmp, &data).map_err(|e| e.to_string())?;
  std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
  Ok(())
}

/// 下载目录：系统临时目录下 common_tools_install/<随机子目录>，装完清理
fn batch_download_dir() -> Result<PathBuf, String> {
  let base = std::env::temp_dir().join("common_tools_install");
  std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
  Ok(base)
}

/// 串行安装锁：必须用 tokio Mutex——std MutexGuard 不是 Send，
/// 跨 .await 持有会导致 tauri command 的 future 不满足 Send 约束
static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 拉取公司可见的工具清单
#[tauri::command]
pub async fn common_tools_list(company_id: i64) -> Result<Vec<CommonTool>, String> {
  let url = format!(
    "{}?action=list_api&token={}&company_id={}",
    common_tools_api_url(),
    COMMON_TOOLS_API_TOKEN,
    company_id.max(0)
  );
  let client = reqwest::Client::new();
  let resp = client
    .get(&url)
    .timeout(std::time::Duration::from_secs(15))
    .send()
    .await
    .map_err(|e| format!("网络请求失败: {e}"))?;
  if !resp.status().is_success() {
    return Err(format!("服务端返回 HTTP {}", resp.status().as_u16()));
  }
  let body: ListApiResponse = resp
    .json()
    .await
    .map_err(|e| format!("响应解析失败: {e}"))?;
  if !body.ok {
    return Err(body.msg.unwrap_or_else(|| "清单接口返回失败".to_string()));
  }
  Ok(body.tools)
}

/// 查询已装标记（name → version）
#[tauri::command]
pub async fn common_tools_installed_map(
) -> Result<std::collections::HashMap<String, String>, String> {
  Ok(load_installed_marker().installed)
}

/// 手动重置某个工具的已装标记
#[tauri::command]
pub async fn common_tools_reset_installed(name: String) -> Result<(), String> {
  let mut m = load_installed_marker();
  m.installed.remove(&name);
  save_installed_marker(&m)
}

/// 批量下载安装：**下载阶段并发**（多任务同时跑，各自推 `common-tools:progress`
/// 进度事件，前端每行一条进度条），**安装阶段串行**（安装器并发跑会互相抢锁/
/// 弹多个 UAC）。返回整体结果（成功数/失败明细）。
#[tauri::command]
pub async fn common_tools_batch_install(
  app: AppHandle,
  batch_id: String,
  tools: Vec<CommonTool>,
) -> Result<serde_json::Value, String> {
  if tools.is_empty() {
    return Err("未选择任何工具".to_string());
  }

  let dir = batch_download_dir()?;
  let mut errors: Vec<serde_json::Value> = Vec::new();

  // 未配置直链的直接记失败，不进下载队列
  let downloadable: Vec<CommonTool> = tools
    .iter()
    .filter(|t| {
      if t.win_url.trim().is_empty() {
        errors.push(serde_json::json!({
          "name": t.name,
          "error": "服务端未配置 Windows 直链",
        }));
        return false;
      }
      true
    })
    .cloned()
    .collect();

  // ---------- 阶段一：并发下载（最多 3 个同时，各自推 0-100 进度） ----------
  use futures_util::StreamExt;
  let download_futures = downloadable.into_iter().map(|tool| {
    let app = app.clone();
    let batch_id = batch_id.clone();
    let dir = dir.clone();
    async move {
      emit_progress(
        &app,
        ToolProgressEvent {
          batch_id: batch_id.clone(),
          tool_name: tool.name.clone(),
          phase: "download".into(),
          progress: 0.0,
          msg: Some("开始下载".into()),
        },
      );
      let filename = filename_from_url(&tool.win_url, &tool.name);
      let dest = dir.join(&filename);
      match download_with_progress(&app, &batch_id, &tool.name, &tool.win_url, &dest).await {
        Ok(_) => Ok((tool, dest)),
        Err(e) => {
          let msg = format!("下载失败: {e}");
          emit_progress(
            &app,
            ToolProgressEvent {
              batch_id,
              tool_name: tool.name.clone(),
              phase: "error".into(),
              progress: 0.0,
              msg: Some(msg.clone()),
            },
          );
          Err((tool.name.clone(), msg))
        }
      }
    }
  });
  let results: Vec<Result<(CommonTool, PathBuf), (String, String)>> =
    futures_util::stream::iter(download_futures)
      .buffer_unordered(3)
      .collect()
      .await;
  let mut downloaded: Vec<(CommonTool, PathBuf)> = Vec::new();
  for r in results {
    match r {
      Ok(pair) => downloaded.push(pair),
      Err((name, msg)) => errors.push(serde_json::json!({ "name": name, "error": msg })),
    }
  }

  // ---------- 阶段二：串行安装（下载全并发完成后逐个装，防 UAC 抢锁） ----------
  let _lock = INSTALL_LOCK.lock().await;
  let mut ok_count = 0u32;
  for (tool, dest) in &downloaded {
    let name = &tool.name;
    emit_progress(
      &app,
      ToolProgressEvent {
        batch_id: batch_id.clone(),
        tool_name: name.clone(),
        phase: "install".into(),
        progress: 100.0,
        msg: Some("启动安装（如弹出 UAC 请点「是」）".into()),
      },
    );
    match run_installer(dest, tool.silent_arg.trim()) {
      Ok(_) => {
        let mut m = load_installed_marker();
        m.installed.insert(name.clone(), tool.version.clone());
        if let Err(e) = save_installed_marker(&m) {
          log::warn!("[common_tools] 已装标记写入失败: {e}");
        }
        emit_progress(
          &app,
          ToolProgressEvent {
            batch_id: batch_id.clone(),
            tool_name: name.clone(),
            phase: "done".into(),
            progress: 100.0,
            msg: Some("完成".into()),
          },
        );
        ok_count += 1;
      }
      Err(e) => {
        emit_progress(
          &app,
          ToolProgressEvent {
            batch_id: batch_id.clone(),
            tool_name: name.clone(),
            phase: "error".into(),
            progress: 100.0,
            msg: Some(format!("安装失败: {e}")),
          },
        );
        errors.push(serde_json::json!({ "name": name, "error": format!("安装失败: {e}") }));
      }
    }
    // 下载缓存清理（装完即删，不占盘）
    let _ = tokio::fs::remove_file(dest).await;
  }

  Ok(serde_json::json!({
    "ok": true,
    "installed": ok_count,
    "failed": errors.len(),
    "errors": errors,
  }))
}

/// 从 URL 抽文件名；抽不出用工具名拼 .exe
fn filename_from_url(url: &str, fallback_name: &str) -> String {
  let path = url.split(['?', '#']).next().unwrap_or(url);
  let name = path.rsplit(['/']).next().unwrap_or("");
  if name.len() > 4 && name.to_lowercase().rfind('.').is_some() {
    name.to_string()
  } else {
    format!("{fallback_name}.exe")
  }
}

/// 流式下载 + 进度事件（每 2% 或每 5MB 发一次）
async fn download_with_progress(
  app: &AppHandle,
  batch_id: &str,
  tool_name: &str,
  url: &str,
  dest: &PathBuf,
) -> Result<u64, String> {
  let client = reqwest::Client::new();
  let resp = client
    .get(url)
    .header(
      "User-Agent",
      "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
    )
    .timeout(std::time::Duration::from_secs(1800))
    .send()
    .await
    .map_err(|e| format!("请求失败: {e}"))?;
  if !resp.status().is_success() {
    return Err(format!("HTTP {}", resp.status().as_u16()));
  }
  let total = resp.content_length().unwrap_or(0);
  let mut file = tokio::fs::File::create(dest)
    .await
    .map_err(|e| format!("创建文件失败: {e}"))?;
  use futures_util::StreamExt;
  let mut stream = resp.bytes_stream();
  let mut downloaded: u64 = 0;
  let mut last_emitted: u64 = 0;
  // 每 2% 发一次（或至少 5MB）
  let emit_step = if total > 0 {
    (total / 50).max(5 * 1024 * 1024)
  } else {
    5 * 1024 * 1024
  };
  while let Some(chunk) = stream.next().await {
    let chunk = chunk.map_err(|e| format!("下载中断: {e}"))?;
    file
      .write_all(&chunk)
      .await
      .map_err(|e| format!("写盘失败: {e}"))?;
    downloaded += chunk.len() as u64;
    if downloaded - last_emitted >= emit_step {
      last_emitted = downloaded;
      let progress = if total > 0 {
        (downloaded as f64 / total as f64 * 100.0).min(99.0)
      } else {
        0.0
      };
      emit_progress(
        app,
        ToolProgressEvent {
          batch_id: batch_id.to_string(),
          tool_name: tool_name.to_string(),
          phase: "download".into(),
          progress,
          msg: None,
        },
      );
    }
  }
  file.flush().await.map_err(|e| e.to_string())?;
  drop(file);
  Ok(downloaded)
}

/// 执行安装包：有 silent_arg 走 ShellExecuteExW runas 提权静默装；
/// 无参走 open（不提权，仅启动安装向导）。等待安装进程退出（最多 10 分钟）。
#[cfg(windows)]
fn run_installer(installer_path: &Path, silent_arg: &str) -> Result<(), String> {
  use std::ffi::OsStr;
  use std::os::windows::ffi::OsStrExt;
  use windows::core::PCWSTR;
  use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
  use windows::Win32::System::Threading::WaitForSingleObject;
  use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
  use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

  let to_wide = |s: &str| -> Vec<u16> { OsStr::new(s).encode_wide().chain(Some(0)).collect() };

  let path_w = to_wide(installer_path.to_string_lossy().as_ref());
  let verb_w = to_wide(if silent_arg.is_empty() {
    "open"
  } else {
    "runas"
  });
  let params_w: Vec<u16> = if silent_arg.is_empty() {
    Vec::new()
  } else {
    to_wide(silent_arg)
  };
  let dir_w: Vec<u16> = installer_path
    .parent()
    .map(|p| to_wide(p.to_string_lossy().as_ref()))
    .unwrap_or_else(|| vec![0]);

  let mut sei = SHELLEXECUTEINFOW {
    cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
    fMask: SEE_MASK_NOCLOSEPROCESS,
    lpVerb: PCWSTR(verb_w.as_ptr()),
    lpFile: PCWSTR(path_w.as_ptr()),
    lpParameters: if params_w.is_empty() {
      PCWSTR::null()
    } else {
      PCWSTR(params_w.as_ptr())
    },
    lpDirectory: PCWSTR(dir_w.as_ptr()),
    nShow: SW_SHOWNORMAL.0,
    ..Default::default()
  };
  let hr = unsafe { ShellExecuteExW(&mut sei) };
  if hr.is_err() {
    let err = std::io::Error::last_os_error();
    // 用户点了 UAC「否」（ERROR_CANCELLED = 1223）
    if err.raw_os_error() == Some(1223) {
      return Err("用户取消了 UAC 授权".to_string());
    }
    return Err(format!("启动安装器失败: {err}"));
  }
  // hProcess 非空则等安装器退出（静默安装通常是短时进程；向导场景用户自己操作）
  if !sei.hProcess.is_invalid() {
    unsafe {
      // 最多等 10 分钟（600000ms）；超时或完成都关句柄
      let ev = WaitForSingleObject(sei.hProcess, 600_000);
      if ev == WAIT_OBJECT_0 {
        let _ = CloseHandle(sei.hProcess);
      }
    }
  }
  Ok(())
}

#[cfg(not(windows))]
fn run_installer(_installer_path: &PathBuf, _silent_arg: &str) -> Result<(), String> {
  Err("当前系统不支持 Windows 安装包".to_string())
}

/// 打开工具库网页版（备用入口：服务端 common_tools.php 管理页）
#[allow(dead_code)]
fn web_page_url() -> String {
  format!("{CLOUD_ROOT}/tk/common_tools.php")
}

//! ai_rewrite.rs — 本地 AI 洗稿（网关客户端 + 流水线）
//!
//! 分工边界（与服务器 `tk/ai_rewrite_api.php` 约定）：
//!   本地程序：下载(yt-dlp) → 抽音频 → ASR → 爆点分析 → 洗稿 → 打分，全部本地完成
//!   服务器  ：鉴权 / 下发密钥与提示词 / 链接去重 / 入库 / 用量计费
//!
//! 凭证复用：本地已保存的爆文浏览器云端账号（username/password），
//! 用它向网关换取 `ai_client_tokens` 令牌，后续请求带 X-Auth-Token。
//!
//! 自动复用：处理前先 `check`，命中历史转写/结果时直接复用，不再重复下载与调用 API。

use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

use crate::bwbrowser_cloud::BWBROWSER_AUTH;
use crate::cloud_domain::{AI_AGENT_CRON_API_URL, AI_REWRITE_API_URL};
use crate::xray_worker_storage::XrayWorkerConfig;

// ============================================================
// 类型
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiProxyConfig {
  #[serde(default)]
  pub host: String,
  #[serde(default, rename = "type")]
  pub kind: String,
  #[serde(default)]
  pub user: String,
  #[serde(default)]
  pub pass: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiEndpointConfig {
  #[serde(default)]
  pub provider: String,
  #[serde(default)]
  pub base_url: String,
  #[serde(default)]
  pub api_key: String,
  #[serde(default)]
  pub model: String,
  #[serde(default)]
  pub proxy: AiProxyConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiPrompts {
  #[serde(default)]
  pub analyze: String,
  #[serde(default)]
  pub rewrite: String,
  #[serde(default)]
  pub score: String,
  #[serde(default)]
  pub translate: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiCredentials {
  #[serde(default)]
  pub asr: AiEndpointConfig,
  #[serde(default)]
  pub llm: AiEndpointConfig,
  #[serde(default)]
  pub translate: AiEndpointConfig,
  #[serde(default)]
  pub prompts: AiPrompts,
  /// 本地优先转写（公司级云端开关：enabled + 模型档位）
  #[serde(default)]
  pub local_asr: LocalAsrCloudCfg,
}

/// 云端同步的本地转写偏好（公司级开关与模型档位；语言等机器细节仍在本地文件）。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LocalAsrCloudCfg {
  #[serde(default)]
  pub enabled: bool,
  #[serde(default = "default_local_asr_model")]
  pub model: String,
}

/// 可编辑的接口配置（与服务器后台「AI 接口配置」同一份数据，双向同步）。
/// 本程序与云端后台都写服务器 ai_rewrite_config 表，谁最后保存谁生效。
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AiApiConfig {
  #[serde(default)]
  pub asr: AiEndpointConfig,
  #[serde(default)]
  pub llm: AiEndpointConfig,
  #[serde(default)]
  pub translate: AiEndpointConfig,
  #[serde(default)]
  pub local_asr: LocalAsrCloudCfg,
}

// ============================================================
// 管理器
// ============================================================

pub struct AiRewriteManager {
  client: Client,
  token: Mutex<Option<String>>,
}

lazy_static::lazy_static! {
  pub static ref AI_REWRITE: AiRewriteManager = AiRewriteManager::new();
  /// 运行中/刚结束任务的实时状态（task_key -> 最新 progress payload + _updated_at）。
  /// AI 助手的 query_running_tasks 工具读这里；前端任务面板继续走事件流。
  static ref RUNNING_TASKS: tokio::sync::Mutex<std::collections::HashMap<String, Value>> =
    tokio::sync::Mutex::new(std::collections::HashMap::new());
}

/// 终态条目在表里的最长保留时间：超过后写入时顺带清洗，防表无限膨胀。
const RUNNING_TASKS_TTL_SECS: u64 = 2 * 60 * 60;

/// 停止标志：置位后尚未开跑的任务不再开始（标记为中断），
/// 正在处理的任务跑完当前这条后停止。新批次启动时自动复位。
static AI_REWRITE_STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 把一条 progress 上报记入运行表（emit 与助手查询共用的真相源）。
async fn track_running(payload: Value) {
  let mut map = RUNNING_TASKS.lock().await;
  let now = crate::proxy_manager::now_secs();
  // 清洗超时终态条目。
  let stale: Vec<String> = map
    .iter()
    .filter(|(_, v)| {
      let stage = v.get("stage").and_then(|s| s.as_str()).unwrap_or("");
      matches!(stage, "done" | "error")
        && v.get("_updated_at").and_then(|t| t.as_u64()).unwrap_or(0) + RUNNING_TASKS_TTL_SECS < now
    })
    .map(|(k, _)| k.clone())
    .collect();
  for k in stale {
    map.remove(&k);
  }
  let key = payload
    .get("task_key")
    .and_then(|k| k.as_str())
    .unwrap_or("")
    .to_string();
  if key.is_empty() {
    return;
  }
  // 先取落盘需要的字段（payload 马上要被 move 进 entry）
  let p_stage = payload
    .get("stage")
    .and_then(|s| s.as_str())
    .unwrap_or("")
    .to_string();
  let p_percent = payload.get("percent").and_then(|p| p.as_u64()).unwrap_or(0);
  let p_message = payload
    .get("message")
    .and_then(|s| s.as_str())
    .unwrap_or("")
    .to_string();
  let p_title = payload
    .get("title")
    .and_then(|s| s.as_str())
    .unwrap_or("")
    .to_string();
  let p_platform = payload
    .get("platform")
    .and_then(|s| s.as_str())
    .unwrap_or("")
    .to_string();
  let p_src = payload
    .get("source_url")
    .and_then(|s| s.as_str())
    .unwrap_or("")
    .to_string();

  let mut entry = payload;
  if let Value::Object(ref mut m) = entry {
    m.insert("_updated_at".to_string(), json!(now));
  }
  map.insert(key.clone(), entry);
  drop(map);
  // 同步落盘任务状态（download 中间百分比除外，避免高频写盘）：
  // 页面切走再回来时，任务列表按落盘恢复真实进度，而不是误标「中断」。
  if p_stage != "download" || p_percent >= 100 {
    tasks_patch(
      &key,
      &p_src,
      progress_store_patch(&json!({
        "stage": p_stage,
        "percent": p_percent,
        "message": p_message,
        "title": p_title,
        "platform": p_platform,
        "source_url": p_src,
      })),
    );
  }
}

/// 运行表快照（AI 助手的进度查询工具）。
#[tauri::command]
pub async fn ai_rewrite_running_tasks() -> Result<Value, String> {
  let map = RUNNING_TASKS.lock().await;
  let mut tasks: Vec<Value> = map.values().cloned().collect();
  drop(map);
  tasks.sort_by_key(|v| v.get("_updated_at").and_then(|t| t.as_u64()).unwrap_or(0));
  Ok(json!({ "success": true, "tasks": tasks }))
}

/// 停止当前批次的洗稿任务：尚未开跑的不再开始（标为中断），
/// 正在处理的任务跑完当前这条后停止。
#[tauri::command]
pub fn ai_rewrite_stop() -> Result<Value, String> {
  AI_REWRITE_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
  Ok(json!({ "success": true }))
}

// ============================================================
// 本地 ASR（faster-whisper）：仅 AI 助手视频分析旁白转写仍在用；
// 洗稿流水线已统一走云端 ASR。配置机器级，存本地不上云。
// ============================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LocalAsrConfig {
  /// true = 提取文案交给本地 faster-whisper；false = 云端 ASR（按 token 计费）
  pub enabled: bool,
  /// Python 解释器路径；空 = 用 PATH 里的 "python"
  pub python_path: String,
  /// faster-whisper 模型名：tiny/base/small/medium/large-v3
  pub model: String,
  /// 识别语言（BCP-47 如 zh/en）；空 = 自动检测
  pub language: String,
}

fn default_local_asr_model() -> String {
  "small".to_string()
}

impl Default for LocalAsrConfig {
  fn default() -> Self {
    Self {
      enabled: false,
      python_path: String::new(),
      model: default_local_asr_model(),
      language: String::new(),
    }
  }
}

/// 配置文件路径：机器级（不按账号隔离），与任务落盘同目录。
fn local_asr_store_path() -> PathBuf {
  crate::app_dirs::data_dir().join("ai-rewrite-local-asr.json")
}

pub(crate) fn local_asr_config() -> LocalAsrConfig {
  let path = local_asr_store_path();
  std::fs::read_to_string(&path)
    .ok()
    .and_then(|text| serde_json::from_str(&text).ok())
    .unwrap_or_default()
}

#[tauri::command]
pub fn ai_rewrite_get_local_asr() -> Result<Value, String> {
  let cfg = local_asr_config();
  serde_json::to_value(&cfg).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn ai_rewrite_save_local_asr(cfg: LocalAsrConfig) -> Result<Value, String> {
  let path = local_asr_store_path();
  if let Some(dir) = path.parent() {
    std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败：{e}"))?;
  }
  let text = serde_json::to_string_pretty(&cfg).map_err(|e| e.to_string())?;
  let tmp = path.with_extension("json.tmp");
  std::fs::write(&tmp, &text).map_err(|e| format!("写入失败：{e}"))?;
  std::fs::rename(&tmp, &path).map_err(|e| format!("保存失败：{e}"))?;
  Ok(json!({ "success": true }))
}

/// 本地 ASR 支持的模型档位（与转录脚本可用的 WhisperModel 参数一致）。
const LOCAL_ASR_MODEL_IDS: [&str; 5] = ["tiny", "base", "small", "medium", "large-v3"];

lazy_static::lazy_static! {
  /// 模型预下载互斥标志：同一时间只允许一个下载任务。
  static ref LOCAL_MODEL_DOWNLOADING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
}

/// 程序托管的嵌入式 Python 目录（一键安装落点，数据目录内）。
fn managed_python_dir() -> PathBuf {
  crate::app_dirs::data_dir().join("local-asr").join("python")
}

fn managed_python_exe() -> PathBuf {
  if cfg!(windows) {
    managed_python_dir().join("python.exe")
  } else {
    managed_python_dir().join("bin").join("python3")
  }
}

/// 解释器候选列表（按优先级）：配置路径 → 托管嵌入式 → 系统 PATH。
fn python_candidates() -> Vec<(String, &'static str)> {
  let mut out: Vec<(String, &'static str)> = Vec::new();
  let cfg = local_asr_config();
  let custom = cfg.python_path.trim().to_string();
  if !custom.is_empty() {
    out.push((custom, "custom"));
  }
  let managed = managed_python_exe();
  if managed.exists() {
    out.push((managed.to_string_lossy().into_owned(), "managed"));
  }
  out.push(("python".to_string(), "system"));
  out
}

/// 本地 Python 解释器路径：按候选优先级取第一个。
pub(crate) fn local_python_path() -> String {
  python_candidates()
    .into_iter()
    .next()
    .map(|(p, _)| p)
    .unwrap_or_else(|| "python".to_string())
}

/// 模型预下载脚本：与转录脚本同一套 tqdm 钩子思路，把 HF 下载进度
/// （百分比/字节/平滑速度）按 JSON 行打到 stdout，下载本体走 download_model。
const LOCAL_MODEL_DOWNLOAD_PY: &str = r#"import sys, json, time

def out(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)

try:
    import faster_whisper.utils as fwu
except ImportError:
    out({"type": "error", "message": "Python 未安装 faster-whisper：请先执行 pip install faster-whisper"})
    sys.exit(1)

try:
    import threading
    import tqdm.std
    class _HookTqdm(tqdm.std.tqdm):
        def __init__(self, *a, **kw):
            kw.pop("name", None)
            kw["disable"] = True
            self._dl_done = 0
            self._dl_last_t = 0.0
            self._dl_speed = 0.0
            self._dl_lock = threading.Lock()
            super().__init__(*a, **kw)
        def update(self, n=0):
            if getattr(self, "unit", "") != "B":
                return
            try:
                step = int(n or 0)
            except (TypeError, ValueError):
                step = 0
            with self._dl_lock:
                self._dl_done += step
                now = time.monotonic()
                if self._dl_last_t > 0 and now > self._dl_last_t:
                    inst = step / (now - self._dl_last_t)
                    self._dl_speed = inst if self._dl_speed <= 0 else self._dl_speed * 0.7 + inst * 0.3
                self._dl_last_t = now
                t = int(self.total or 0)
                if t > 0 and self._dl_done > 0:
                    pct = min(99, self._dl_done * 100 // t)
                    out({"type": "download_progress", "percent": pct, "done": self._dl_done, "total": t, "speed": int(self._dl_speed)})
    fwu.disabled_tqdm = _HookTqdm
except Exception:
    pass

model_size = sys.argv[1]
out({"type": "info", "message": "开始下载模型 " + model_size})

# hf_xet 下载路径不经过 tqdm，进度由 Rust 侧轮询缓存目录补齐：
# 这里把缓存目录和模型总大小报给 Rust，轮询用。
try:
    from huggingface_hub.constants import HF_HUB_CACHE
    out({"type": "cache_dir", "path": HF_HUB_CACHE})
except Exception:
    pass
try:
    from huggingface_hub import HfApi
    import re as _re
    _pats = _re.compile(r"^(config\.json|preprocessor_config\.json|model\.bin|tokenizer\.json|vocabulary\..*)$")
    _info = HfApi(timeout=15).model_info("Systran/faster-whisper-" + model_size, files_metadata=True)
    _total = sum((f.size or 0) for f in (_info.siblings or []) if _pats.match(f.rfilename or ""))
    if _total > 0:
        out({"type": "total", "bytes": _total})
except Exception:
    pass

try:
    path = fwu.download_model(model_size)
except Exception as e:
    out({"type": "error", "message": "模型下载失败：" + str(e)})
    sys.exit(1)
out({"type": "done", "path": str(path)})
"#;

/// 检查本地模型是否已下载到 HF 缓存（结果供设置页展示「已下载/下载」按钮态）。
/// 纯 Rust 文件级探测，不 spawn Python：snapshots 目录存在 + model.bin 已就位 +
/// blobs 无 .incomplete 残片即视为完整。不依赖 huggingface_hub 的快照完整性
/// 判定（新版会把缺 .gitattributes/README 等无关推理的元数据也判为不完整，
/// 导致权重明明已下载却永远显示「未下载」）。
fn hf_hub_cache_dir() -> Option<PathBuf> {
  if let Ok(v) = std::env::var("HF_HUB_CACHE") {
    if !v.trim().is_empty() {
      return Some(PathBuf::from(v));
    }
  }
  if let Ok(v) = std::env::var("HF_HOME") {
    if !v.trim().is_empty() {
      return Some(PathBuf::from(v).join("hub"));
    }
  }
  dirs::home_dir().map(|h| h.join(".cache").join("huggingface").join("hub"))
}

fn local_model_cached(model: &str) -> bool {
  if !LOCAL_ASR_MODEL_IDS.contains(&model) {
    return false;
  }
  let Some(cache) = hf_hub_cache_dir() else {
    return false;
  };
  let repo = cache.join(format!("models--Systran--faster-whisper-{model}"));
  let snapshots = repo.join("snapshots");
  let Ok(entries) = std::fs::read_dir(&snapshots) else {
    return false;
  };
  for entry in entries.flatten() {
    let snap = entry.path();
    if !snap.join("model.bin").exists() {
      continue;
    }
    // blobs 里还有 .incomplete 残片 = 权重没下完整
    let blobs = repo.join("blobs");
    if let Ok(files) = std::fs::read_dir(&blobs) {
      let has_incomplete = files
        .flatten()
        .any(|f| f.file_name().to_string_lossy().ends_with(".incomplete"));
      if has_incomplete {
        continue;
      }
    }
    return true;
  }
  false
}

#[tauri::command]
pub async fn ai_rewrite_check_local_model(model: String) -> Result<Value, String> {
  if !LOCAL_ASR_MODEL_IDS.contains(&model.as_str()) {
    return Err(format!("不支持的模型：{model}"));
  }
  let cached = tokio::task::spawn_blocking(move || local_model_cached(&model))
    .await
    .unwrap_or(false);
  Ok(json!({ "cached": cached }))
}

/// 模型预下载：spawn 后台任务拉全量模型文件，命令立即返回；
/// 进度/速度/结果通过 `ai-rewrite:model-download` 事件上报（含收尾的 done/error）。
#[tauri::command]
pub async fn ai_rewrite_download_local_model(
  app: tauri::AppHandle,
  model: String,
) -> Result<Value, String> {
  use std::sync::atomic::Ordering;
  if !LOCAL_ASR_MODEL_IDS.contains(&model.as_str()) {
    return Err(format!("不支持的模型：{model}"));
  }
  if LOCAL_MODEL_DOWNLOADING
    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
    .is_err()
  {
    return Err("已有模型正在下载，请等待完成".to_string());
  }
  use tauri::Emitter;
  let python = local_python_path();
  tokio::spawn(async move {
    if let Err(msg) = run_local_model_download(&app, &python, &model).await {
      let _ = app.emit(
        "ai-rewrite:model-download",
        json!({ "model": model, "status": "error", "message": msg }),
      );
    }
    LOCAL_MODEL_DOWNLOADING.store(false, Ordering::SeqCst);
  });
  Ok(json!({ "started": true }))
}

/// 统计 HF 缓存中该模型 blobs/*.incomplete 的总字节数（目录不存在时为 0）。
/// hf_xet 的 Rust 下载路径不经过 tqdm，但所有路径都写 .incomplete，轮询即可补齐进度。
async fn incomplete_blob_bytes(cache_dir: &Path, model: &str) -> u64 {
  let blobs = cache_dir
    .join(format!("models--Systran--faster-whisper-{model}"))
    .join("blobs");
  let mut done: u64 = 0;
  let Ok(mut entries) = tokio::fs::read_dir(&blobs).await else {
    return 0;
  };
  while let Ok(Some(entry)) = entries.next_entry().await {
    if entry.file_name().to_string_lossy().ends_with(".incomplete") {
      done += entry.metadata().await.map(|m| m.len()).unwrap_or(0);
    }
  }
  done
}

/// 预下载任务体：逐行解析 Python 进度并转发到事件通道；百分比单调不回退。
async fn run_local_model_download(
  app: &tauri::AppHandle,
  python: &str,
  model: &str,
) -> Result<(), String> {
  use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
  use std::sync::Arc;
  use tauri::Emitter;
  use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

  let emit = |status: &str, percent: u32, done: u64, total: u64, speed: u64, message: &str| {
    let _ = app.emit(
      "ai-rewrite:model-download",
      json!({
        "model": model,
        "status": status,
        "percent": percent,
        "done": done,
        "total": total,
        "speed": speed,
        "message": message,
      }),
    );
  };

  let mut cmd = tokio::process::Command::new(python);
  cmd
    .arg("-")
    .arg(model)
    .env("PYTHONIOENCODING", "utf-8")
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());
  let mut child = cmd
    .spawn()
    .map_err(|e| format!("启动 Python（{python}）失败：{e}；请在设置里填写正确的 Python 路径"))?;
  if let Some(mut stdin) = child.stdin.take() {
    let _ = stdin.write_all(LOCAL_MODEL_DOWNLOAD_PY.as_bytes()).await;
  }
  let stdout = child.stdout.take().ok_or("无法读取模型下载进度")?;
  let stderr = child.stderr.take().ok_or("无法读取模型下载错误输出")?;
  let stderr_task = tokio::spawn(async move {
    let mut buf = String::new();
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
      buf.push_str(&line);
      buf.push('\n');
    }
    buf
  });
  let mut stdout_lines = BufReader::new(stdout).lines();
  let last_pct = Arc::new(AtomicU32::new(0));

  // hf_xet 下载路径不经过 tqdm（进度钩子收不到事件），由 Python 上报缓存目录
  // 和模型总大小，这里轮询 blobs/*.incomplete 的字节数补齐进度与速度。
  let dl_meta: Arc<Mutex<(Option<PathBuf>, u64)>> = Arc::new(Mutex::new((None, 0)));
  let stop_poll = Arc::new(AtomicBool::new(false));
  let poll_task = {
    let dl_meta = dl_meta.clone();
    let stop_poll = stop_poll.clone();
    let last_pct = last_pct.clone();
    let poll_model = model.to_string();
    let poll_app = app.clone();
    tokio::spawn(async move {
      let mut last_done: u64 = 0;
      let mut last_t: Option<std::time::Instant> = None;
      let mut speed: f64 = 0.0;
      while !stop_poll.load(Ordering::Relaxed) {
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
        let (cache_dir, total) = {
          let guard = dl_meta.lock().await;
          (guard.0.clone(), guard.1)
        };
        let Some(cache_dir) = cache_dir else {
          continue;
        };
        // 下载收尾时 .incomplete 会被改名成正式文件，进度单调不回退
        let done = incomplete_blob_bytes(&cache_dir, &poll_model)
          .await
          .max(last_done);
        let now = std::time::Instant::now();
        if let Some(t0) = last_t {
          let dt = now.duration_since(t0).as_secs_f64();
          if dt > 0.0 {
            let inst = (done - last_done) as f64 / dt;
            speed = if speed <= 0.0 {
              inst
            } else {
              speed * 0.6 + inst * 0.4
            };
          }
        }
        last_t = Some(now);
        last_done = done;
        let mut pct = last_pct.load(Ordering::Relaxed);
        if total > 0 && done > 0 {
          pct = pct.max(((done * 100 / total) as u32).min(99));
          last_pct.store(pct, Ordering::Relaxed);
        }
        let _ = poll_app.emit(
          "ai-rewrite:model-download",
          json!({
            "model": poll_model,
            "status": "downloading",
            "percent": pct,
            "done": done,
            "total": total,
            "speed": speed as u64,
            "message": "",
          }),
        );
      }
    })
  };

  let mut finished = false;
  let mut last_err = String::new();

  while let Ok(Some(line)) = stdout_lines.next_line().await {
    let v: Value = match serde_json::from_str(line.trim()) {
      Ok(v) => v,
      Err(_) => continue,
    };
    match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
      "download_progress" => {
        let pct = v.get("percent").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
        let next = pct.max(last_pct.load(Ordering::Relaxed));
        last_pct.store(next, Ordering::Relaxed);
        emit(
          "downloading",
          next,
          v.get("done").and_then(|d| d.as_u64()).unwrap_or(0),
          v.get("total").and_then(|t| t.as_u64()).unwrap_or(0),
          v.get("speed").and_then(|s| s.as_u64()).unwrap_or(0),
          "",
        );
      }
      "cache_dir" => {
        if let Some(p) = v.get("path").and_then(|p| p.as_str()) {
          dl_meta.lock().await.0 = Some(PathBuf::from(p));
        }
      }
      "total" => {
        let b = v.get("bytes").and_then(|b| b.as_u64()).unwrap_or(0);
        if b > 0 {
          dl_meta.lock().await.1 = b;
        }
      }
      "info" => {
        let msg = v.get("message").and_then(|m| m.as_str()).unwrap_or("");
        emit(
          "downloading",
          last_pct.load(Ordering::Relaxed),
          0,
          0,
          0,
          msg,
        );
      }
      "error" => {
        last_err = v
          .get("message")
          .and_then(|m| m.as_str())
          .unwrap_or("模型下载失败")
          .to_string();
      }
      "done" => finished = true,
      _ => {}
    }
  }

  stop_poll.store(true, Ordering::Relaxed);
  let _ = poll_task.await;
  let status = child.wait().await;
  if finished && status.map(|s| s.success()).unwrap_or(false) {
    emit("done", 100, 0, 0, 0, "模型下载完成");
    return Ok(());
  }
  let stderr_tail: String = stderr_task.await.unwrap_or_default();
  Err(if last_err.is_empty() {
    format!("模型下载失败：{}", truncate(&stderr_tail, 400))
  } else {
    last_err
  })
}

lazy_static::lazy_static! {
  /// 本地转写环境安装互斥标志：同一时间只允许一个安装任务。
  static ref LOCAL_ENV_INSTALLING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
}

/// 托管嵌入式 Python 版本（官方 embeddable 包；faster-whisper 支持 3.8-3.12）。
const MANAGED_PY_VERSION: &str = "3.11.9";
/// pip 默认走清华 PyPI 镜像（国内下载快），失败回退官方源。
const PYPI_MIRROR: &str = "https://pypi.tuna.tsinghua.edu.cn/simple";

/// 运行 Python 子命令并捕获输出（timeout_secs 兜底防挂死）。
async fn run_python_output(
  py: &str,
  args: &[&str],
  timeout_secs: u64,
) -> Result<std::process::Output, String> {
  tokio::time::timeout(
    std::time::Duration::from_secs(timeout_secs),
    tokio::process::Command::new(py)
      .args(args)
      .env("PYTHONIOENCODING", "utf-8")
      .stdin(std::process::Stdio::null())
      .output(),
  )
  .await
  .map_err(|_| "命令执行超时".to_string())?
  .map_err(|e| format!("启动失败：{e}"))
}

/// 探测解释器：能启动且 import faster_whisper 成功返回 true；
/// 能启动但缺库返回 false；无法启动返回 Err（换下一个候选）。
async fn probe_python(py: &str) -> Result<bool, String> {
  let out = run_python_output(py, &["-c", "import faster_whisper"], 30).await?;
  Ok(out.status.success())
}

/// 检查本地转写环境：按候选顺序探测，返回
/// `{ python, source: custom|managed|system|null, hasWhisper }`。
#[tauri::command]
pub async fn ai_rewrite_check_local_env() -> Result<Value, String> {
  for (python, source) in python_candidates() {
    if let Ok(has_whisper) = probe_python(&python).await {
      return Ok(json!({ "python": python, "source": source, "hasWhisper": has_whisper }));
    }
  }
  Ok(json!({ "python": Value::Null, "source": Value::Null, "hasWhisper": false }))
}

/// 一键安装本地转写环境（Windows）：嵌入式 Python + pip + faster-whisper
/// 装进数据目录，不动系统 Python。进度通过 `ai-rewrite:env-install`
/// 事件上报（installing/done/error + stage/percent/message）。
#[tauri::command]
pub async fn ai_rewrite_install_local_env(app: tauri::AppHandle) -> Result<Value, String> {
  use std::sync::atomic::Ordering;
  if !cfg!(windows) {
    return Err(
      "自动安装目前仅支持 Windows；macOS/Linux 请安装 Python 后执行 pip install faster-whisper"
        .to_string(),
    );
  }
  if LOCAL_ENV_INSTALLING
    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
    .is_err()
  {
    return Err("环境正在安装中，请等待完成".to_string());
  }
  use tauri::Emitter;
  tokio::spawn(async move {
    if let Err(msg) = run_local_env_install(&app).await {
      let _ = app.emit(
        "ai-rewrite:env-install",
        json!({ "status": "error", "message": msg }),
      );
    }
    LOCAL_ENV_INSTALLING.store(false, Ordering::SeqCst);
  });
  Ok(json!({ "started": true }))
}

/// 流式下载文件到本地并回调 0-100 百分比。
async fn download_file_progress(
  client: &Client,
  url: &str,
  dest: &Path,
  on_progress: impl Fn(u8),
) -> Result<(), String> {
  use futures_util::StreamExt;
  use tokio::io::AsyncWriteExt;

  let resp = client
    .get(url)
    .send()
    .await
    .and_then(|r| r.error_for_status())
    .map_err(|e| format!("下载失败（{url}）：{e}"))?;
  let total = resp.content_length().unwrap_or(0);
  let mut stream = resp.bytes_stream();
  let mut file = tokio::fs::File::create(dest)
    .await
    .map_err(|e| format!("创建文件失败：{e}"))?;
  let mut done: u64 = 0;
  let mut last_pct = 255u8;
  while let Some(chunk) = stream.next().await {
    let chunk = chunk.map_err(|e| format!("下载中断：{e}"))?;
    file
      .write_all(&chunk)
      .await
      .map_err(|e| format!("写入失败：{e}"))?;
    done += chunk.len() as u64;
    if let Some(pct) = done
      .checked_mul(100)
      .and_then(|v| v.checked_div(total))
      .map(|v| v.min(100) as u8)
    {
      if pct != last_pct {
        last_pct = pct;
        on_progress(pct);
      }
    }
  }
  file.flush().await.map_err(|e| format!("写入失败：{e}"))?;
  Ok(())
}

/// 解压 zip 到目标目录（enclosed_name 防路径穿越）。
fn unzip_to(zip_path: &Path, dest: &Path) -> Result<(), String> {
  let file = std::fs::File::open(zip_path).map_err(|e| format!("打开压缩包失败：{e}"))?;
  let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("读取压缩包失败：{e}"))?;
  for i in 0..archive.len() {
    let mut entry = archive.by_index(i).map_err(|e| format!("解压失败：{e}"))?;
    let enclosed = entry.enclosed_name().ok_or_else(|| {
      format!(
        "压缩包含非法路径：{}",
        String::from_utf8_lossy(entry.name_raw())
      )
    })?;
    let out_path = dest.join(enclosed);
    if entry.is_dir() {
      std::fs::create_dir_all(&out_path).map_err(|e| format!("创建目录失败：{e}"))?;
    } else {
      if let Some(parent) = out_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
      }
      let mut out = std::fs::File::create(&out_path)
        .map_err(|_e| format!("写入失败：{}", out_path.display()))?;
      std::io::copy(&mut entry, &mut out).map_err(|e| format!("写入失败：{e}"))?;
    }
  }
  Ok(())
}

/// 打开嵌入式 Python 的 site-packages：python3XY._pth 里 "#import site" → "import site"。
fn patch_pth(py_dir: &Path, version: &str) -> Result<(), String> {
  let nums: String = version.split('.').take(2).collect::<Vec<_>>().join("");
  let pth = py_dir.join(format!("python{nums}._pth"));
  let text =
    std::fs::read_to_string(&pth).map_err(|e| format!("读取 {} 失败：{e}", pth.display()))?;
  if text.starts_with("import site") || text.contains("\nimport site") {
    return Ok(());
  }
  std::fs::write(&pth, text.replace("#import site", "import site"))
    .map_err(|e| format!("写入 {} 失败：{e}", pth.display()))
}

/// 安装任务体：下载/解压嵌入式 Python → 装 pip → 装 faster-whisper → 校验。
/// 各步骤幂等，中途失败重试会跳过已完成的部分。
async fn run_local_env_install(app: &tauri::AppHandle) -> Result<(), String> {
  use tauri::Emitter;

  let emit = |stage: &str, percent: u32, message: &str| {
    let _ = app.emit(
      "ai-rewrite:env-install",
      json!({ "status": "installing", "stage": stage, "percent": percent, "message": message }),
    );
  };

  let client = Client::builder()
    .connect_timeout(std::time::Duration::from_secs(30))
    .build()
    .map_err(|e| format!("初始化下载器失败：{e}"))?;
  let base = crate::app_dirs::data_dir().join("local-asr");
  std::fs::create_dir_all(&base).map_err(|e| format!("创建目录失败：{e}"))?;
  let py_dir = managed_python_dir();
  let py_exe = managed_python_exe();

  if !py_exe.exists() {
    emit("下载 Python", 5, "正在下载嵌入式 Python…");
    let zip_path = base.join("python-embed.zip");
    download_file_progress(
      &client,
      &format!(
        "https://www.python.org/ftp/python/{MANAGED_PY_VERSION}/python-{MANAGED_PY_VERSION}-embed-amd64.zip"
      ),
      &zip_path,
      |p| emit("下载 Python", 5 + p as u32 * 35 / 100, ""),
    )
    .await?;
    match std::fs::metadata(&zip_path) {
      Ok(m) if m.len() > 1024 * 1024 => {}
      _ => return Err("下载的 Python 包不完整，请重试".to_string()),
    }
    emit("解压 Python", 42, "正在解压…");
    unzip_to(&zip_path, &py_dir)?;
    let _ = std::fs::remove_file(&zip_path);
    patch_pth(&py_dir, MANAGED_PY_VERSION)?;
  }
  let py = py_exe.to_string_lossy().to_string();

  emit("准备 pip", 46, "");
  let has_pip = run_python_output(&py, &["-m", "pip", "--version"], 60)
    .await
    .map(|o| o.status.success())
    .unwrap_or(false);
  if !has_pip {
    emit("安装 pip", 50, "正在安装 pip…");
    let get_pip = base.join("get-pip.py");
    download_file_progress(
      &client,
      "https://bootstrap.pypa.io/get-pip.py",
      &get_pip,
      |_| {},
    )
    .await?;
    let out = run_python_output(
      &py,
      &[
        get_pip.to_string_lossy().as_ref(),
        "--no-warn-script-location",
      ],
      600,
    )
    .await?;
    let _ = std::fs::remove_file(&get_pip);
    if !out.status.success() {
      return Err(format!(
        "pip 安装失败：{}",
        truncate(&String::from_utf8_lossy(&out.stderr), 400)
      ));
    }
  }

  let has_fw = run_python_output(&py, &["-c", "import faster_whisper"], 120)
    .await
    .map(|o| o.status.success())
    .unwrap_or(false);
  if !has_fw {
    emit(
      "安装 faster-whisper",
      58,
      "正在下载 faster-whisper 及依赖（约 200MB，请耐心等待）…",
    );
    let attempts: [Vec<&str>; 2] = [vec!["-i", PYPI_MIRROR], Vec::new()];
    let mut install_err = String::new();
    for index_args in attempts {
      let mut args: Vec<&str> = vec![
        "-m",
        "pip",
        "install",
        "--no-warn-script-location",
        "--disable-pip-version-check",
      ];
      args.extend(index_args);
      args.push("faster-whisper");
      emit("安装 faster-whisper", 70, "依赖较多，正在安装…");
      let out = run_python_output(&py, &args, 1800).await?;
      if out.status.success() {
        install_err.clear();
        break;
      }
      install_err = truncate(&String::from_utf8_lossy(&out.stderr), 400);
    }
    if !install_err.is_empty() {
      return Err(format!("faster-whisper 安装失败：{install_err}"));
    }
  }

  emit("校验环境", 95, "正在校验…");
  match run_python_output(&py, &["-c", "import faster_whisper"], 120).await {
    Ok(o) if o.status.success() => {}
    _ => return Err("环境安装完成但校验失败，请重试一键安装".to_string()),
  }
  let _ = app.emit(
    "ai-rewrite:env-install",
    json!({ "status": "done", "percent": 100, "message": "本地转写环境安装完成" }),
  );
  Ok(())
}

lazy_static::lazy_static! {
  /// AI 洗稿已启动的 Xray 侧车线路（URI → worker），按 URI 复用。
  static ref XRAY_WORKERS: Mutex<HashMap<String, XrayWorkerConfig>> =
    Mutex::new(HashMap::new());
}

impl Default for AiRewriteManager {
  fn default() -> Self {
    Self::new()
  }
}

fn truncate(s: &str, max: usize) -> String {
  let s = s.trim();
  if s.chars().count() <= max {
    return s.to_string();
  }
  let head: String = s.chars().take(max).collect();
  format!("{head}…")
}

/// 代理解析结果：直连 / 普通代理（reqwest 直用）/ 高级协议（Xray 侧车转本地 socks5）。
#[derive(Debug, PartialEq)]
enum ProxyTarget {
  Direct,
  Plain { url: String },
  Xray { uri: String },
}

/// 解析代理配置。host 为空表示直连；
/// vless/trojan 的 host 存完整 URI（与代理中心一致），经 Xray 侧车中转；
/// 其余为 host:port（或带认证的 host:port），由 reqwest 直连。
fn classify_proxy(p: &AiProxyConfig) -> ProxyTarget {
  let host = p.host.trim();
  if host.is_empty() {
    return ProxyTarget::Direct;
  }
  let kind = p.kind.trim().to_lowercase();
  let uri = if host.starts_with("vless://") || host.starts_with("trojan://") {
    Some(host.to_string())
  } else if kind == "vless" || kind == "trojan" {
    Some(format!("{kind}://{host}"))
  } else {
    None
  };
  if let Some(uri) = uri {
    return ProxyTarget::Xray { uri };
  }
  let scheme = match kind.as_str() {
    "socks5" | "socks" => "socks5",
    _ => "http",
  };
  let auth = if p.user.trim().is_empty() {
    String::new()
  } else if p.pass.is_empty() {
    format!("{}@", p.user)
  } else {
    format!("{}:{}@", p.user, p.pass)
  };
  ProxyTarget::Plain {
    url: format!("{scheme}://{auth}{host}"),
  }
}

/// 取 URI 对应的 Xray 侧车线路，没有则启动。
/// 命中缓存先做 SOCKS 握手存活检查，失联则停掉重建；侧车带 owner 看门狗，程序退出自灭。
async fn xray_worker_for(uri: &str) -> Result<XrayWorkerConfig, String> {
  let mut pool = XRAY_WORKERS.lock().await;
  if let Some(w) = pool.get(uri) {
    if crate::xray_worker_runner::authenticated_socks_ready(w).await {
      return Ok(w.clone());
    }
    log::warn!(
      "AI 洗稿 Xray 侧车线路已失联，正在重启（端口 {}）",
      w.local_port
    );
    let _ = crate::xray_worker_runner::stop_xray_worker(&w.id).await;
    pool.remove(uri);
  }
  let worker = crate::xray_worker_runner::start_xray_worker(None, uri)
    .await
    .map_err(|e| format!("Xray 代理线路启动失败：{e}"))?;
  log::info!("AI 洗稿 Xray 侧车线路就绪（端口 {}）", worker.local_port);
  pool.insert(uri.to_string(), worker.clone());
  Ok(worker)
}

/// 把代理配置解析成 reqwest 可用的代理 URL；直连返回 None。
pub(crate) async fn resolve_proxy_url(p: &AiProxyConfig) -> Result<Option<String>, String> {
  match classify_proxy(p) {
    ProxyTarget::Direct => Ok(None),
    ProxyTarget::Plain { url } => Ok(Some(url)),
    ProxyTarget::Xray { uri } => {
      let w = xray_worker_for(&uri).await?;
      Ok(Some(format!(
        "socks5://{}:{}@127.0.0.1:{}",
        w.username, w.password, w.local_port
      )))
    }
  }
}

// ============================================================
// 管理器
// ============================================================

impl AiRewriteManager {
  pub fn new() -> Self {
    let client = Client::builder()
      .timeout(std::time::Duration::from_secs(60))
      .connect_timeout(std::time::Duration::from_secs(10))
      // 云端 ai_rewrite_api.php / ai_agent_cron_api.php 强制直连
      //（2026-11-28，同 bwbrowser_cloud），本机代理抖动不连累计费/密钥链路
      .no_proxy()
      .build()
      .unwrap_or_else(|_| Client::new());
    let token = Self::load_token();
    Self {
      client,
      token: Mutex::new(token),
    }
  }

  // --- 令牌持久化 ---

  fn token_file() -> PathBuf {
    crate::settings_manager::SettingsManager::instance()
      .get_settings_dir()
      .join("ai_rewrite_token.json")
  }

  fn load_token() -> Option<String> {
    let path = Self::token_file();
    let content = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&content).ok()?;
    v.get("token")
      .and_then(|t| t.as_str())
      .filter(|t| !t.is_empty())
      .map(|t| t.to_string())
  }

  fn save_token(token: &str) {
    let path = Self::token_file();
    if let Some(parent) = path.parent() {
      let _ = std::fs::create_dir_all(parent);
    }
    let body = json!({ "token": token, "saved_at": chrono::Local::now().to_rfc3339() });
    let _ = std::fs::write(path, body.to_string());
  }

  // --- 网关调用 ---

  /// 原始请求：不校验 success，返回服务器 JSON（用于 login 等需要读 message 的场景）。
  async fn call_raw(&self, body: Value) -> Result<Value, String> {
    self.post_json(AI_REWRITE_API_URL, body).await
  }

  async fn post_json(&self, url: &str, body: Value) -> Result<Value, String> {
    let token = self.token.lock().await.clone();
    let mut req = self.client.post(url).json(&body);
    if let Some(t) = token {
      req = req.header("X-Auth-Token", t);
    }
    let resp = req
      .send()
      .await
      .map_err(|e| format!("连接服务器失败：{e}"))?;
    let status = resp.status();
    let text = resp
      .text()
      .await
      .map_err(|e| format!("读取响应失败：{e}"))?;
    serde_json::from_str::<Value>(&text).map_err(|_| {
      format!(
        "服务器响应异常（HTTP {}）：{}",
        status.as_u16(),
        truncate(&text, 200)
      )
    })
  }

  /// 标准调用：action 必填，success!=true 时返回 message 作为错误。
  async fn call_to(&self, url: &str, action: &str, params: Value) -> Result<Value, String> {
    let mut map = match params {
      Value::Object(m) => m,
      _ => serde_json::Map::new(),
    };
    map.insert("action".to_string(), json!(action));
    let v = self.post_json(url, Value::Object(map)).await?;
    if v.get("success").and_then(|b| b.as_bool()) != Some(true) {
      let msg = v
        .get("message")
        .and_then(|s| s.as_str())
        .unwrap_or("请求失败");
      return Err(msg.to_string());
    }
    Ok(v)
  }

  /// 用本地保存的云端账号密码登录网关，换取令牌。
  async fn login(&self) -> Result<Value, String> {
    let (username, password) = BWBROWSER_AUTH
      .get_credentials()
      .ok_or_else(|| "请先在「爆文浏览器」登录云端账号".to_string())?;
    let v = self
      .call_raw(json!({
          "action": "login",
          "username": username,
          "password": password,
          "device": "desktop-local",
      }))
      .await?;
    if v.get("success").and_then(|b| b.as_bool()) != Some(true) {
      let msg = v
        .get("message")
        .and_then(|s| s.as_str())
        .unwrap_or("登录失败");
      return Err(msg.to_string());
    }
    let token = v
      .get("token")
      .and_then(|t| t.as_str())
      .ok_or("服务器未返回 token")?
      .to_string();
    *self.token.lock().await = Some(token.clone());
    Self::save_token(&token);
    Ok(v)
  }

  pub(crate) async fn ensure_login(&self) -> Result<(), String> {
    if self.token.lock().await.is_some() {
      return Ok(());
    }
    self.login().await.map(|_| ())
  }

  /// 带自动重登的调用：令牌失效（401）时自动重登一次。
  async fn call_auth(&self, action: &str, params: Value) -> Result<Value, String> {
    self.call_auth_to(AI_REWRITE_API_URL, action, params).await
  }

  async fn call_auth_to(&self, url: &str, action: &str, params: Value) -> Result<Value, String> {
    self.ensure_login().await?;
    match self.call_to(url, action, params.clone()).await {
      Ok(v) => Ok(v),
      Err(e) => {
        if e.contains("未登录") || e.contains("令牌") {
          self.login().await?;
          self.call_to(url, action, params).await
        } else {
          Err(e)
        }
      }
    }
  }

  // --- 业务接口 ---

  pub async fn ping(&self) -> Result<Value, String> {
    self.call_auth("ping", json!({})).await
  }

  pub async fn precheck(&self) -> Result<Value, String> {
    self.call_auth("precheck", json!({})).await
  }

  pub async fn credentials(&self) -> Result<AiCredentials, String> {
    let v = self.call_auth("credentials", json!({})).await?;
    serde_json::from_value::<AiCredentials>(v).map_err(|e| format!("解析服务器密钥配置失败：{e}"))
  }

  /// 读取可编辑的接口配置（与云端后台同一份，接口设置对话框用）。
  pub async fn api_config(&self) -> Result<AiApiConfig, String> {
    let v = self.call_auth("ai_config_get", json!({})).await?;
    serde_json::from_value::<AiApiConfig>(v).map_err(|e| format!("解析接口配置失败：{e}"))
  }

  /// 保存接口配置到服务器（云端后台与本程序共用一份数据）。
  pub async fn save_api_config(&self, cfg: &AiApiConfig) -> Result<(), String> {
    self
      .call_auth(
        "ai_config_save",
        json!({
            "config": {
                "asr": cfg.asr,
                "llm": cfg.llm,
                "translate": cfg.translate,
                "local_asr": cfg.local_asr,
            }
        }),
      )
      .await?;
    Ok(())
  }

  pub async fn fetch_videos(&self, params: Value) -> Result<Value, String> {
    self.call_auth("videos", params).await
  }

  /// 已入库的洗稿成果列表。
  pub async fn fetch_results(&self, params: Value) -> Result<Value, String> {
    self.call_auth("results", params).await
  }

  /// 单条成果详情（转写 / 爆点分析 / 洗稿文案 / 打分）。
  pub async fn fetch_result(&self, task_id: i64) -> Result<Value, String> {
    self
      .call_auth("result", json!({ "task_id": task_id }))
      .await
  }

  pub async fn check(&self, source_url: &str, video_id: &str) -> Result<Value, String> {
    self
      .call_auth(
        "check",
        json!({ "source_url": source_url, "video_id": video_id }),
      )
      .await
  }

  /// 上报单步结果 + 用量（服务器入库并计费）。
  pub async fn report(&self, body: Value) -> Result<Value, String> {
    self.call_auth("report", body).await
  }

  /// AI 助手 cron 网关（ai_agent_cron_api.php）：平台数据更新触发/查询。
  /// 与洗稿网关同 token 表，401 重登语义一致。
  pub async fn cron_call(&self, action: &str, params: Value) -> Result<Value, String> {
    self
      .call_auth_to(AI_AGENT_CRON_API_URL, action, params)
      .await
  }
}

// ============================================================
// Tauri 命令：账号 / 状态 / 数据拉取
// ============================================================

/// 登录 + 余额预检 + 密钥就绪状态（页面进入时调用）。
#[tauri::command]
pub async fn ai_rewrite_status() -> Result<Value, String> {
  AI_REWRITE.ensure_login().await?;
  let ping = AI_REWRITE.ping().await.unwrap_or(json!({}));
  let pre = AI_REWRITE.precheck().await?;
  Ok(json!({
      "success": true,
      "server_time": ping.get("server_time").cloned().unwrap_or(Value::Null),
      "billing": pre.get("billing").cloned().unwrap_or(Value::Null),
      "config_ready": pre.get("config_ready").cloned().unwrap_or(Value::Bool(false)),
  }))
}

// ============================================================
// 本地流水线：下载 → ASR → 爆点分析 → 洗稿 → 打分
// ============================================================

/// 从模型输出里抽取 JSON 对象。
/// 兼容真实 LLM 输出的多种“不合法”形态：
///   1) 被 ```json ... ``` 代码围栏包裹；
///   2) 前后夹带解释性文字；
///   3) 字符串内出现裸换行 / 制表符（严格 JSON 不允许）；
///   4) 因 max_tokens 触顶被截断、括号未闭合。
fn extract_json(text: &str) -> Option<Value> {
  let trimmed = text.trim();

  // 1) 直接解析
  if let Some(v) = parse_json_value(trimmed) {
    return Some(v);
  }

  // 2) 去掉 markdown 代码围栏
  let unfenced = strip_code_fence(trimmed);
  let body = unfenced.trim();
  if body != trimmed {
    if let Some(v) = parse_json_value(body) {
      return Some(v);
    }
  }

  // 3) 截取首个平衡的 {...} / [...] 片段
  let (fragment, closed) = json_span(body)?;
  if closed {
    if let Some(v) = parse_json_value(&fragment) {
      return Some(v);
    }
  }

  // 4) 修正字符串内的裸控制字符后重试
  let cleaned = escape_control_chars(&fragment);
  if let Some(v) = parse_json_value(&cleaned) {
    return Some(v);
  }

  // 5) 输出被截断：补全未闭合的字符串与括号，尽量救回可用结果
  if !closed {
    log::warn!("[ai_rewrite] 模型输出疑似被截断，已修补为部分 JSON");
    if let Some(v) = parse_json_value(&close_open_json(&cleaned)) {
      return Some(v);
    }
  }
  None
}

/// 洗稿结果结构校验：必须是对象且 hook 或 body 非空。
/// 拦截模型偶发的 [0]、[] 等垃圾输出（合法 JSON 但毫无意义），避免假成功。
fn validate_rewrite_json(v: &Value) -> Result<(), String> {
  if !v.is_object() {
    return Err(format!(
      "洗稿结果不是有效的文案对象（模型异常输出）：{}",
      truncate(&serde_json::to_string(v).unwrap_or_default(), 120)
    ));
  }
  let hook = v.get("hook").and_then(|x| x.as_str()).unwrap_or("").trim();
  let body_len = match v.get("body") {
    Some(Value::Array(a)) => a
      .iter()
      .filter_map(|x| x.as_str())
      .map(|s| s.trim().chars().count())
      .sum::<usize>(),
    Some(Value::String(s)) => s.trim().chars().count(),
    _ => 0,
  };
  if hook.is_empty() && body_len == 0 {
    return Err("洗稿结果缺少 hook 与 body（模型异常输出），请重试".to_string());
  }
  Ok(())
}

/// 严格解析，只接受对象或数组（拒绝裸字符串/数字）。
fn parse_json_value(s: &str) -> Option<Value> {
  match serde_json::from_str::<Value>(s) {
    Ok(v) if v.is_object() || v.is_array() => Some(v),
    _ => None,
  }
}

/// 去掉 ```json ... ``` 代码围栏（含首行的语言标记）。
fn strip_code_fence(s: &str) -> String {
  let s = s.trim();
  if !s.starts_with("```") {
    return s.to_string();
  }
  // 丢弃首行（``` 或 ```json）
  let inner = match s.find('\n') {
    Some(i) => &s[i + 1..],
    None => "",
  };
  // 丢弃结尾的 ```
  match inner.rfind("```") {
    Some(i) => inner[..i].trim().to_string(),
    None => inner.trim().to_string(),
  }
}

/// 扫描首个平衡的 JSON 片段，返回 (片段, 是否完整闭合)。
/// 正确跳过字符串内部的括号与转义字符。
fn json_span(s: &str) -> Option<(String, bool)> {
  let start = s.find(['{', '['])?;
  let mut depth: i32 = 0;
  let mut in_str = false;
  let mut escaped = false;
  let mut end: Option<usize> = None;
  for (i, ch) in s.char_indices() {
    if i < start {
      continue;
    }
    if in_str {
      if escaped {
        escaped = false;
      } else if ch == '\\' {
        escaped = true;
      } else if ch == '"' {
        in_str = false;
      }
      continue;
    }
    match ch {
      '"' => in_str = true,
      '{' | '[' => depth += 1,
      '}' | ']' => {
        depth -= 1;
        if depth <= 0 {
          end = Some(i + ch.len_utf8());
          break;
        }
      }
      _ => {}
    }
  }
  match end {
    Some(e) => Some((s[start..e].to_string(), true)),
    None => Some((s[start..].to_string(), false)),
  }
}

/// 转义字符串内部的裸控制字符（换行/回车/制表符等），使其符合严格 JSON。
fn escape_control_chars(s: &str) -> String {
  let mut out = String::with_capacity(s.len() + 8);
  let mut in_str = false;
  let mut escaped = false;
  for ch in s.chars() {
    if in_str {
      if escaped {
        out.push(ch);
        escaped = false;
        continue;
      }
      match ch {
        '\\' => {
          out.push(ch);
          escaped = true;
        }
        '"' => {
          out.push(ch);
          in_str = false;
        }
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        c if (c as u32) < 0x20 => out.push(' '),
        c => out.push(c),
      }
    } else {
      out.push(ch);
      if ch == '"' {
        in_str = true;
      }
    }
  }
  out
}

/// 修补被截断的 JSON：丢弃不完整的尾部 token，补全未闭合的字符串与括号。
fn close_open_json(s: &str) -> String {
  let s = trim_dangling_tail(s);
  let mut out = String::with_capacity(s.len() + 16);
  let mut stack: Vec<char> = Vec::new();
  let mut in_str = false;
  let mut escaped = false;
  for ch in s.chars() {
    out.push(ch);
    if in_str {
      if escaped {
        escaped = false;
      } else if ch == '\\' {
        escaped = true;
      } else if ch == '"' {
        in_str = false;
      }
      continue;
    }
    match ch {
      '"' => in_str = true,
      '{' => stack.push('}'),
      '[' => stack.push(']'),
      '}' | ']' => {
        stack.pop();
      }
      _ => {}
    }
  }
  if in_str {
    out.push('"');
  }
  while let Some(c) = stack.pop() {
    out.push(c);
  }
  out
}

/// 丢弃被截断的尾部：尾部空白、逗号，以及只有键没有值的 `"key":`。
fn trim_dangling_tail(s: &str) -> String {
  let mut t = s.trim_end().to_string();
  loop {
    if t.ends_with(',') {
      t.pop();
      t = t.trim_end().to_string();
      continue;
    }
    if t.ends_with(':') {
      let at = t.rfind([',', '{', '[']).map(|p| p + 1).unwrap_or(0);
      t.truncate(at);
      t = t.trim_end().to_string();
      continue;
    }
    break;
  }
  t
}

/// 本地临时工作目录（每个任务一个子目录）。
fn task_workdir(task_key: &str) -> PathBuf {
  let dir = crate::app_dirs::data_dir()
    .join("ai-rewrite-tmp")
    .join(task_key);
  let _ = std::fs::create_dir_all(&dir);
  dir
}

/// 为无 video_id 的自定义链接生成稳定的任务目录 key。
fn url_task_key(url: &str) -> String {
  use std::collections::hash_map::DefaultHasher;
  use std::hash::{Hash, Hasher};
  let mut h = DefaultHasher::new();
  url.hash(&mut h);
  format!("u{:x}", h.finish())
}

/// 从链接推断平台（youtube / tiktok / douyin）；识别不出返回空串。
/// 平台展示名（提示词用）。
fn platform_display_name(platform: &str) -> &'static str {
  match platform {
    "tiktok" | "douyin" => "抖音/TikTok",
    "youtube" => "YouTube",
    "local" => "本地视频",
    "manual" => "粘贴文案",
    _ => "未指定平台",
  }
}

/// 平台差异化爆点判定标准（分析步骤用）：不同平台流量分发逻辑不同，爆点标准必须区别开。
fn platform_analysis_note(platform: &str) -> String {
  let criteria = match platform {
    "tiktok" | "douyin" => "黄金前3秒钩子是生死线（信息流刷到即划走）；完播率/重播率权重最高；爆点=强情绪冲击、即时反转、争议话题（驱动评论区讨论）、视觉奇观、强身份代入；节奏必须快，铺垫超过10秒即大量流失；结尾需引导互动。",
    "youtube" => "前30秒留存钩子与完整叙事结构并重；观众预期更长内容、铺垫容忍度高，可章节式推进、悬念跨段维持；爆点=信息增量、深度拆解、独家视角；标题决定点击率。",
    _ => "平台未知，按通用短视频网感标准判定：前3秒钩子、情绪张力、反转密度、口语节奏。",
  };
  format!(
    "【平台爆点判定标准】本视频来自平台「{}」。{} 分析时请严格按该平台的流量逻辑判定爆点与结构，points 中需说明「为什么在这个平台能爆」。",
    platform_display_name(platform),
    criteria
  )
}

/// 平台风格一句话（洗稿/打分上下文用）；未知平台返回空串（不注入）。
fn platform_style_note(platform: &str) -> String {
  match platform {
    "tiktok" | "douyin" => {
      "抖音/TikTok：黄金3秒强钩子、快节奏、完播率导向、强情绪冲击、结尾引导互动".to_string()
    }
    "youtube" => "YouTube：30秒内留住人、完整叙事、信息增量、章节式悬念推进".to_string(),
    _ => String::new(),
  }
}

/// 打分 8 维病毒框架追加段（与服务端 lib 保持一致；客户端路径此前缺失）。
fn score_eight_dim_note() -> String {
  "\n\n【补充评分要求（最高优先级）】\n在按提示词评分维度输出的同时，dimensions 数组必须额外并列加入以下 8 个病毒传播维度，逐项打分（0-100）：\n1. hook 钩子强度：前3秒能否让人停止滑动（悬念/冲突/反常识开场）\n2. emotion 情绪峰值：是否激发强烈情绪（愤怒/意难平/爽/好奇/共鸣）且持续有起伏\n3. conflict 观点冲突：是否包含争议性观点、立场对撞或「多数人不知道」的信息差\n4. twist 反转揭示：是否有预期违背、信息后置的揭示时刻，出现位置是否合理\n5. quote 金句密度：是否存在可截取传播、可直接引用的记忆点句子\n6. climax 故事高潮：叙事张力是否有明确爬升与顶点，收尾是否接住\n7. utility 实用价值：观众能否获得可转述的谈资/知识/情绪价值\n8. originality 原创度：与常见同类文案的差异化程度，是否摆脱模板腔\ndimensions 数组最终 = 提示词要求的全部维度 + 上述 8 维，一个都不能少。总分由你综合权衡，但任一维度低于 40 分时总分不得高于 69。".to_string()
}

/// 洗稿输出追加段：要求模型额外产出一份 Markdown 汇报文档（report_markdown 字段），
/// 前端详情页按「报告」样式渲染（大标题带小字、加粗重点、表格）。不改动用户自定义提示词。
fn rewrite_report_note() -> String {
  "\n\n【输出要求补充：汇报文档（最高优先级，除 JSON 外必须额外给出）】\n除按提示词要求输出 JSON 结构外，JSON 内必须额外包含一个字段 \"report_markdown\"（字符串，内容为 Markdown 文档）。该文档是给运营人员看的「洗稿成果汇报」，像工作汇报一样分区块呈现，要求：\n1. 开头一级标题：# 洗稿成果报告，随后一行小字引用（> 开头）说明本次洗稿策略一句话。\n2. 用二级标题（##）分区块，至少包含：## 新稿速览、## 爆点拆解、## 结构对照、## 发布建议。\n3. 「新稿速览」：新标题加粗呈现，hook/正文要点用列表，重点词句用 **加粗** 标出（画重点）。\n4. 「爆点拆解」：表格呈现——列头为 | 爆点 | 类型 | 原稿依据 | 用在哪 |，每行一个爆点；类型取 悬念/反转/情绪/信息差/爽点。\n5. 「结构对照」：表格呈现——列头为 | 段落 | 原稿结构 | 新稿结构 | 变化 |，覆盖开头/铺垫/反转/高潮/收尾。\n6. 「发布建议」：建议发布平台与时长、标签（tags 原样列出）、注意事项，用列表。\n7. Markdown 语法必须严格正确：表格用 | 分隔且含表头分隔行（|---|），加粗用成对 **，禁止使用 HTML 标签。\n8. 汇报中所有内容必须来自 JSON 各字段与原稿事实，禁止编造；语言与文案一致（原文英语则报告用英语，中文则中文）。".to_string()
}

/// 粘贴链接等来源不带 platform 字段，补拉实时数据前用它兜底。
fn infer_platform_from_url(url: &str) -> String {
  let lower = url.to_lowercase();
  if lower.contains("youtube.com") || lower.contains("youtu.be") {
    "youtube".to_string()
  } else if lower.contains("tiktok.com") {
    "tiktok".to_string()
  } else if lower.contains("douyin.com") || lower.contains("v.douyin.com") {
    "douyin".to_string()
  } else {
    String::new()
  }
}

/// 从标题提取集数线索：S03E12 / EP12 / Episode 5 / 第12集 / 第十二话 / 12集。
/// 返回 0 表示没有可信线索。只扫标题，不扫长文案（避免正文数字误配）。
fn extract_episode_hint(title: &str) -> i64 {
  use regex_lite::Regex;
  let t = title.trim();
  if t.is_empty() {
    return 0;
  }
  // S03E12 / s3 e12
  if let Ok(re) = Regex::new(r"(?i)\bS\d{1,3}\s*E\s*(\d{1,4})\b") {
    if let Some(c) = re.captures(t) {
      if let Ok(n) = c[1].parse::<i64>() {
        if n > 0 {
          return n;
        }
      }
    }
  }
  // EP12 / Ep.12 / episode 5 / eps 12（要求 ep 开头紧跟数字或分隔符，避免误配普通单词）
  if let Ok(re) = Regex::new(r"(?i)\bEP(?:ISODE|S)?\s*[.\-#]?\s*(\d{1,4})\b") {
    if let Some(c) = re.captures(t) {
      if let Ok(n) = c[1].parse::<i64>() {
        if n > 0 {
          return n;
        }
      }
    }
  }
  // 第12集 / 第 12 话 / 第12回
  if let Ok(re) = Regex::new(r"第\s*(\d{1,4})\s*[集话回]") {
    if let Some(c) = re.captures(t) {
      if let Ok(n) = c[1].parse::<i64>() {
        if n > 0 {
          return n;
        }
      }
    }
  }
  // 第十二集（中文数字）：regex-lite 对 unicode 字符类支持有限，手动扫描「第…集/话/回」
  if let Some(start) = t.find('第') {
    let after = &t[start + '第'.len_utf8()..];
    if let Some(ei) = after.find(['集', '话', '回']) {
      let inner = after[..ei].trim();
      if !inner.is_empty()
        && inner
          .chars()
          .all(|c| "零〇一二两三四五六七八九十百".contains(c))
      {
        let n = cn_num_to_int(inner);
        if n > 0 {
          return n;
        }
      }
    }
  }
  // 「12集」「12话」紧凑写法
  if let Ok(re) = Regex::new(r"(\d{1,4})\s*[集话回]") {
    if let Some(c) = re.captures(t) {
      if let Ok(n) = c[1].parse::<i64>() {
        if n > 0 {
          return n;
        }
      }
    }
  }
  0
}

/// 中文数字转整数：支持 零〇一二两三四五六七八九十百 组合（如 十二=12、二十三=23、一百零五=105）。
fn cn_num_to_int(s: &str) -> i64 {
  let mut total = 0i64;
  let mut cur = 0i64;
  for ch in s.chars() {
    let dv = match ch {
      '零' | '〇' => 0,
      '一' => 1,
      '二' | '两' => 2,
      '三' => 3,
      '四' => 4,
      '五' => 5,
      '六' => 6,
      '七' => 7,
      '八' => 8,
      '九' => 9,
      '十' => {
        cur = if cur == 0 { 1 } else { cur };
        total += cur * 10;
        cur = 0;
        continue;
      }
      '百' => {
        cur = if cur == 0 { 1 } else { cur };
        total += cur * 100;
        cur = 0;
        continue;
      }
      _ => return 0,
    };
    cur = cur * 10 + dv;
  }
  total + cur
}

/// 把上游接口的报错（余额不足、鉴权失败等）原样带出来，
/// 避免只报「未返回文本」这种看不出原因的误导信息。
fn format_api_error(label: &str, v: &Value, raw: &str, http_status: u16) -> String {
  let flat = v
    .get("message")
    .and_then(|m| m.as_str())
    .unwrap_or("")
    .trim();
  let nested = v
    .pointer("/error/message")
    .and_then(|m| m.as_str())
    .unwrap_or("")
    .trim();
  let detail = if !flat.is_empty() { flat } else { nested };
  if !detail.is_empty() {
    let code = v
      .get("code")
      .and_then(|c| c.as_i64())
      .map(|c| format!("code {c}"))
      .or_else(|| {
        v.pointer("/error/code")
          .and_then(|c| c.as_str())
          .map(|c| c.to_string())
      });
    return match code {
      Some(c) => format!("{label} 接口报错（{c}）：{detail}"),
      None => format!("{label} 接口报错：{detail}"),
    };
  }
  format!(
    "{label} 未返回内容（HTTP {http_status}）——模型把结果写进了思考区但没给出正文，或输出被限长截断；可尝试换非推理模型或调大 max_tokens。响应片段：{}",
    truncate(raw, 200)
  )
}

/// OpenAI 兼容 ASR：POST {base_url}/audio/transcriptions（multipart）。
/// 先按 verbose_json 请求以获取真实逐段时间戳；供应商不支持时自动降级普通请求。
async fn asr_transcribe(
  cfg: &AiEndpointConfig,
  audio_path: &Path,
) -> Result<(String, Value, Vec<Value>), String> {
  if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
    return Err("服务器未配置 ASR 密钥".to_string());
  }
  let base = cfg.base_url.trim().trim_end_matches('/');
  let url = if base.ends_with("/audio/transcriptions") {
    base.to_string()
  } else {
    format!("{base}/audio/transcriptions")
  };

  // ASR 长音频（10 分钟+）转写也可能超 5 分钟，与 LLM 同步放宽
  let mut builder = Client::builder().timeout(std::time::Duration::from_secs(900));
  if let Some(px) = resolve_proxy_url(&cfg.proxy).await? {
    builder = builder.proxy(reqwest::Proxy::all(&px).map_err(|e| format!("代理配置无效：{e}"))?);
  } else {
    // 直连 = 真直连：屏蔽系统/环境变量代理（TUN 等透明代理不受影响）
    builder = builder.no_proxy();
  }
  let client = builder
    .build()
    .map_err(|e| format!("HTTP 客户端创建失败：{e}"))?;

  let asr_post = |response_format: Option<&'static str>| {
    let client = client.clone();
    let url = url.clone();
    let api_key = cfg.api_key.clone();
    let model = cfg.model.clone();
    async move {
      let mut form = reqwest::multipart::Form::new().text("model", model);
      if let Some(rf) = response_format {
        form = form.text("response_format", rf);
      }
      let form = form
        .file("file", audio_path)
        .await
        .map_err(|e| format!("读取音频文件失败：{e}"))?;
      let resp = client
        .post(&url)
        .bearer_auth(&api_key)
        .multipart(form)
        .send()
        .await
        .map_err(|e| format!("ASR 请求失败：{}", err_chain(&e)))?;
      let status = resp.status();
      let raw = resp
        .text()
        .await
        .map_err(|e| format!("读取 ASR 响应失败：{e}"))?;
      let v: Value = serde_json::from_str(&raw).map_err(|_| {
        format!(
          "ASR 响应异常（HTTP {}）：{}",
          status.as_u16(),
          truncate(&raw, 200)
        )
      })?;
      Ok::<(Value, u16, String), String>((v, status.as_u16(), raw))
    }
  };

  let (v, status, raw) = match asr_post(Some("verbose_json")).await {
    Ok(ok) => ok,
    Err(_) => asr_post(None).await?,
  };
  let segs = asr_parse_segments(&v);

  let transcript = v
    .get("text")
    .and_then(|t| t.as_str())
    .unwrap_or("")
    .trim()
    .to_string();
  if transcript.is_empty() {
    return Err(format_api_error("ASR", &v, &raw, status));
  }

  let usage = json!({
      "duration": v.get("duration").cloned().unwrap_or(Value::Null),
      "seconds": v.get("duration").cloned().unwrap_or(Value::Null),
  });
  Ok((transcript, usage, segs))
}

/// 本地转录的 Python 脚本：faster-whisper 逐段转写，进度/结果按 JSON 行打到 stdout。
/// 有 CUDA 时自动用 GPU（float16），否则 CPU（int8）；VAD 过滤跳过静音段减少幻觉。
pub(crate) const LOCAL_ASR_PY: &str = r#"import sys, json

def out(obj):
    print(json.dumps(obj, ensure_ascii=False), flush=True)

try:
    from faster_whisper import WhisperModel
except ImportError:
    out({"type": "error", "message": "Python 未安装 faster-whisper：请先执行 pip install faster-whisper"})
    sys.exit(1)

try:
    import threading
    import tqdm.std
    import faster_whisper.utils as _fwu
    class _HookTqdm(tqdm.std.tqdm):
        def __init__(self, *a, **kw):
            kw.pop("name", None)
            kw["disable"] = True
            self._dl_done = 0
            self._dl_pct = -1
            self._dl_lock = threading.Lock()
            super().__init__(*a, **kw)
        def update(self, n=0):
            if getattr(self, "unit", "") != "B":
                return
            try:
                step = int(n or 0)
            except (TypeError, ValueError):
                step = 0
            with self._dl_lock:
                self._dl_done += step
                t = int(self.total or 0)
                if t > 0 and self._dl_done > 0:
                    pct = min(99, self._dl_done * 100 // t)
                    if pct != self._dl_pct:
                        self._dl_pct = pct
                        out({"type": "download_progress", "percent": pct, "done": self._dl_done, "total": t})
    _fwu.disabled_tqdm = _HookTqdm
except Exception:
    pass

model_size, audio_path, language = sys.argv[1], sys.argv[2], sys.argv[3]
device, compute = "cpu", "int8"
try:
    import ctranslate2
    if ctranslate2.get_cuda_device_count() > 0:
        device, compute = "cuda", "float16"
except Exception:
    pass
out({"type": "info", "message": "加载本地模型 " + model_size + "（" + device + "），首次使用需下载模型文件"})
# hf_xet 下载路径不经过 tqdm，进度由 Rust 侧轮询缓存目录补齐：
# 这里把缓存目录和模型总大小报给 Rust，轮询用。
try:
    from huggingface_hub.constants import HF_HUB_CACHE
    out({"type": "cache_dir", "path": HF_HUB_CACHE})
except Exception:
    pass
try:
    from huggingface_hub import HfApi
    import re as _re
    _pats = _re.compile(r"^(config\.json|preprocessor_config\.json|model\.bin|tokenizer\.json|vocabulary\..*)$")
    _info = HfApi(timeout=15).model_info("Systran/faster-whisper-" + model_size, files_metadata=True)
    _total = sum((f.size or 0) for f in (_info.siblings or []) if _pats.match(f.rfilename or ""))
    if _total > 0:
        out({"type": "total", "bytes": _total})
except Exception:
    pass
model = WhisperModel(model_size, device=device, compute_type=compute)
# 显式指定语言时用带标点的 initial_prompt 引导解码风格，让输出自带逗号句号
init_prompt = ""
if language == "zh":
    init_prompt = "大家好，今天我们来聊一个很有意思的话题，首先，我要感谢大家的支持。"
elif language == "en":
    init_prompt = "Hello everyone, today we are going to talk about something really interesting, so let's get started."
segments, info = model.transcribe(audio_path, language=language or None, beam_size=5, vad_filter=True,
                                  word_timestamps=True, initial_prompt=init_prompt or None)
lang = (getattr(info, "language", "") or "")
zh = lang.startswith("zh")
sent_p, mid_p = ("。", "，") if zh else (".", ",")
total = float(info.duration or 0.0)
parts = []

def finish(cur, st, en):
    # 收条：去掉结尾悬着的逗号，句末补句号（已有终止标点则不重复）
    txt = "".join(cur).strip().rstrip("，,、；;：: ")
    if txt and txt[-1] not in "。．.!！?？":
        txt += sent_p
    if txt:
        parts.append({"start": st, "end": en, "text": txt})

for s in segments:
    try:
        words = [(float(w.start), float(w.end), w.word) for w in (s.words or [])]
    except Exception:
        words = []
    if not words:
        text = (s.text or "").strip()
        if text:
            parts.append({"start": float(s.start), "end": float(s.end), "text": text})
    else:
        # 词间停顿断句：>=1.0s 收句开新条，>=0.45s 补逗号；字幕条带真实时间
        cur = []
        cur_st = words[0][0]
        prev_end = cur_st
        for i, (wst, wen, wtxt) in enumerate(words):
            gap = wst - prev_end if cur else 0.0
            if cur and gap >= 1.0:
                finish(cur, cur_st, prev_end)
                cur = []
                cur_st = wst
            elif cur and gap >= 0.45 and cur[-1][-1] not in "，,、；;：:.。．!！?？":
                cur.append(mid_p)
            tok = wtxt if not zh else wtxt.strip()
            if not cur:
                tok = tok.strip()
            cur.append(tok)
            prev_end = wen
        finish(cur, cur_st, prev_end)
    if total > 0:
        out({"type": "progress", "percent": min(99, int(float(s.end) / total * 100))})
transcript_text = ("".join(p["text"] for p in parts) if zh
                   else " ".join(p["text"] for p in parts))
out({"type": "done", "text": transcript_text, "segments": parts, "duration": total})
"#;

/// 本地 faster-whisper 转写：spawn Python 子进程，逐行解析进度，
/// 停止标志置位时杀掉子进程。返回与 asr_transcribe 相同的三元组。
pub(crate) async fn local_transcribe(
  audio_path: &Path,
  cfg: &LocalAsrConfig,
  on_progress: &(dyn Fn(&str, u32, String) + Send + Sync),
) -> Result<(String, Value, Vec<Value>), String> {
  use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

  let python = local_python_path();

  let mut cmd = tokio::process::Command::new(&python);
  cmd
    .arg("-")
    .arg(&cfg.model)
    .arg(audio_path)
    .arg(&cfg.language)
    .env("PYTHONIOENCODING", "utf-8")
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped());

  let mut child = cmd
    .spawn()
    .map_err(|e| format!("启动 Python（{python}）失败：{e}；请在设置里填写正确的 Python 路径"))?;
  if let Some(mut stdin) = child.stdin.take() {
    let _ = stdin.write_all(LOCAL_ASR_PY.as_bytes()).await;
    drop(stdin);
  }
  let stdout = child.stdout.take().ok_or("无法读取转录进程输出")?;
  let stderr = child.stderr.take().ok_or("无法读取转录进程错误输出")?;
  let stderr_task = tokio::spawn(async move {
    let mut buf = String::new();
    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
      buf.push_str(&line);
      buf.push('\n');
    }
    buf
  });
  let mut stdout_lines = BufReader::new(stdout).lines();

  let mut transcript = String::new();
  let mut segs: Vec<Value> = Vec::new();
  let mut duration = Value::Null;
  let mut last_err = String::new();

  // hf_xet 下载路径不经过 tqdm（进度钩子收不到事件），Python 会上报缓存目录
  // 和模型总大小，趁 stdout 安静的间隙轮询 blobs/*.incomplete 补齐下载进度。
  let mut dl_cache: Option<PathBuf> = None;
  let mut dl_total: u64 = 0;
  let mut dl_done: u64 = 0;
  let mut dl_pct: u32 = 0;
  let mut dl_last_t: Option<std::time::Instant> = None;
  let mut dl_speed: f64 = 0.0;

  loop {
    tokio::select! {
      line = stdout_lines.next_line() => {
        let line = match line {
          Ok(Some(l)) => l,
          Ok(None) => break,
          Err(e) => {
            last_err = format!("读取转录输出失败：{e}");
            break;
          }
        };
        let v: Value = match serde_json::from_str(line.trim()) {
          Ok(v) => v,
          Err(_) => continue,
        };
        match v.get("type").and_then(|t| t.as_str()).unwrap_or("") {
          "progress" => {
            let pct = v.get("percent").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
            on_progress("progress", pct, format!("本地转写中 {pct}%"));
          }
          "download_progress" => {
            let pct = v.get("percent").and_then(|p| p.as_u64()).unwrap_or(0) as u32;
            let done = v.get("done").and_then(|d| d.as_u64()).unwrap_or(0) as f64 / 1_000_000.0;
            let total = v.get("total").and_then(|t| t.as_u64()).unwrap_or(0) as f64 / 1_000_000.0;
            let msg = if total > 0.0 {
              format!("正在下载模型 {pct}%（{done:.0}MB / {total:.0}MB）")
            } else {
              format!("正在下载模型 {pct}%")
            };
            on_progress("download_progress", pct, msg);
          }
          "cache_dir" => {
            if let Some(p) = v.get("path").and_then(|p| p.as_str()) {
              dl_cache = Some(PathBuf::from(p));
            }
          }
          "total" => {
            let b = v.get("bytes").and_then(|b| b.as_u64()).unwrap_or(0);
            if b > 0 {
              dl_total = b;
            }
          }
          "info" => {
            let msg = v.get("message").and_then(|m| m.as_str()).unwrap_or("");
            on_progress("info", 0, msg.to_string());
          }
          "error" => {
            last_err = v
              .get("message")
              .and_then(|m| m.as_str())
              .unwrap_or("本地转录失败")
              .to_string();
          }
          "done" => {
            transcript = v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
            segs = asr_parse_segments(&v);
            duration = v.get("duration").cloned().unwrap_or(Value::Null);
          }
          _ => {}
        }
      }
      _ = async {
        loop {
          tokio::time::sleep(std::time::Duration::from_millis(800)).await;
          if let Some(cache) = dl_cache.as_ref() {
            let prev = dl_done;
            // 下载收尾时 .incomplete 会被改名成正式文件，进度单调不回退
            dl_done = dl_done.max(incomplete_blob_bytes(cache, &cfg.model).await);
            let now = std::time::Instant::now();
            if let Some(t0) = dl_last_t {
              let dt = now.duration_since(t0).as_secs_f64();
              if dt > 0.0 {
                let inst = (dl_done - prev) as f64 / dt;
                dl_speed = if dl_speed <= 0.0 { inst } else { dl_speed * 0.6 + inst * 0.4 };
              }
            }
            dl_last_t = Some(now);
            if dl_total > 0 && dl_done > 0 {
              dl_pct = dl_pct.max(((dl_done * 100 / dl_total) as u32).min(99));
            }
            if dl_done > prev {
              let spd = if dl_speed > 0.0 {
                format!(" · {:.1}MB/s", dl_speed / 1_000_000.0)
              } else {
                String::new()
              };
              let msg = if dl_total > 0 {
                format!(
                  "正在下载模型 {dl_pct}%（{:.0}MB / {:.0}MB）{spd}",
                  dl_done as f64 / 1_000_000.0,
                  dl_total as f64 / 1_000_000.0
                )
              } else {
                format!("正在下载模型（已下载 {:.0}MB）{spd}", dl_done as f64 / 1_000_000.0)
              };
              on_progress("download_progress", dl_pct, msg);
            }
          }
          if AI_REWRITE_STOP.load(std::sync::atomic::Ordering::Relaxed) {
            break;
          }
        }
      } => {
        let _ = child.kill().await;
        return Err("已手动停止".to_string());
      }
    }
  }

  let status = child.wait().await;
  let stderr_tail: String = stderr_task
    .await
    .unwrap_or_default()
    .lines()
    .rev()
    .take(6)
    .collect::<Vec<_>>()
    .into_iter()
    .rev()
    .collect::<Vec<_>>()
    .join("\n");
  if transcript.is_empty() {
    if status.map(|s| s.success()).unwrap_or(false) && last_err.is_empty() {
      return Err("本地转录未产出文本".to_string());
    }
    return Err(if last_err.is_empty() {
      format!("本地转录失败：{}", truncate(&stderr_tail, 400))
    } else {
      last_err
    });
  }
  let usage = json!({
      "engine": "faster-whisper",
      "model": cfg.model,
      "duration": duration,
  });
  Ok((transcript, usage, segs))
}

/// 从 verbose_json 响应提取真实逐段时间轴（[{start,end,text}]，单位秒）。
fn asr_parse_segments(v: &Value) -> Vec<Value> {
  let mut out = Vec::new();
  if let Some(arr) = v.get("segments").and_then(|s| s.as_array()) {
    for s in arr {
      let start = s.get("start").and_then(|x| x.as_f64()).unwrap_or(0.0);
      let end = s.get("end").and_then(|x| x.as_f64()).unwrap_or(start);
      let text = s
        .get("text")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
      if end > start && !text.is_empty() {
        out.push(json!({ "start": start, "end": end, "text": text }));
      }
    }
  }
  out
}

/// 归一化提供商类型，决定请求协议。
///   openai    → /chat/completions（OpenAI / ChatGPT / DeepSeek / 通义 / 月之暗面等兼容接口）
///   anthropic → /messages（Claude）
///   gemini    → /models/{model}:generateContent（Google Gemini）
fn provider_kind(p: &str) -> &'static str {
  let p = p.trim().to_lowercase();
  if p.contains("claude") || p.contains("anthropic") {
    "anthropic"
  } else if p.contains("gemini") || p.contains("google") || p.contains("vertex") {
    "gemini"
  } else {
    "openai"
  }
}

/// 拼接错误完整原因链（reqwest 顶层 Display 不含底层 cause，排查网络问题必需）
fn err_chain(e: &impl std::error::Error) -> String {
  let mut msg = e.to_string();
  let mut src = std::error::Error::source(e);
  while let Some(s) = src {
    msg.push_str(&format!("｜原因：{s}"));
    src = s.source();
  }
  msg
}

/// 多提供商 LLM 调用：按 provider 自动适配 Claude / ChatGPT(OpenAI) / Gemini 等协议。
async fn llm_chat(
  cfg: &AiEndpointConfig,
  system_prompt: &str,
  user_content: &str,
) -> Result<(String, Value), String> {
  if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
    return Err("服务器未配置 LLM 密钥".to_string());
  }
  let kind = provider_kind(&cfg.provider);
  let base = cfg.base_url.trim().trim_end_matches('/');

  // Claude 官方 API 对数据中心 IP 风控极严：未配置专用代理时禁止直连，避免封号
  if kind == "anthropic" && cfg.proxy.host.trim().is_empty() {
    return Err(
      "Claude API 必须走指定代理线路（直连可能封号），请在后台「AI 接口配置」或本程序「接口设置」填写 LLM 代理"
        .to_string(),
    );
  }

  // 900 秒：group/group 随机池会路由到推理模型（Doubao-Seed-2.1-Pro 等），
  // 思考 + 生成 10 分钟长文案的非流式请求实测可超 5 分钟，300s 必超时
  let mut builder = Client::builder().timeout(std::time::Duration::from_secs(900));
  if let Some(px) = resolve_proxy_url(&cfg.proxy).await? {
    builder = builder.proxy(reqwest::Proxy::all(&px).map_err(|e| format!("代理配置无效：{e}"))?);
  } else {
    // 直连 = 真直连：屏蔽系统/环境变量代理（TUN 等透明代理不受影响）
    builder = builder.no_proxy();
  }
  let client = builder
    .build()
    .map_err(|e| format!("HTTP 客户端创建失败：{e}"))?;

  let resp = match kind {
    "anthropic" => {
      let url = if base.ends_with("/messages") {
        base.to_string()
      } else {
        format!("{base}/messages")
      };
      let body = json!({
          "model": cfg.model,
          // 16384：推理模型思考消耗计入输出预算，8192 会在洗稿长 JSON 中途截断
          "max_tokens": 16384,
          "temperature": 0.7,
          "system": system_prompt,
          "messages": [{ "role": "user", "content": user_content }],
      });
      client
        .post(&url)
        .header("x-api-key", &cfg.api_key)
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
    }
    "gemini" => {
      // base 形如 https://generativelanguage.googleapis.com/v1beta
      let url = format!(
        "{base}/models/{}:generateContent?key={}",
        cfg.model, cfg.api_key
      );
      let body = json!({
          "system_instruction": { "parts": [{ "text": system_prompt }] },
          "contents": [{ "role": "user", "parts": [{ "text": user_content }] }],
          "generationConfig": { "temperature": 0.7, "maxOutputTokens": 16384 },
      });
      client.post(&url).json(&body).send().await
    }
    _ => {
      let url = if base.ends_with("/chat/completions") {
        base.to_string()
      } else {
        format!("{base}/chat/completions")
      };
      let body = json!({
          "model": cfg.model,
          "temperature": 0.7,
          // 16384：推理模型思考消耗计入输出预算，8192 会在洗稿长 JSON 中途截断
          "max_tokens": 16384,
          "messages": [
              { "role": "system", "content": system_prompt },
              { "role": "user", "content": user_content },
          ],
      });
      client
        .post(&url)
        .bearer_auth(&cfg.api_key)
        .json(&body)
        .send()
        .await
    }
  }
  .map_err(|e| format!("LLM 请求失败：{}", err_chain(&e)))?;

  let status = resp.status();
  let text = resp
    .text()
    .await
    .map_err(|e| format!("读取 LLM 响应失败：{e}"))?;
  let v: Value = serde_json::from_str(&text).map_err(|_| {
    format!(
      "LLM 响应异常（HTTP {}）：{}",
      status.as_u16(),
      truncate(&text, 200)
    )
  })?;

  let content = match kind {
    "anthropic" => v
      .pointer("/content/0/text")
      .and_then(|c| c.as_str())
      .unwrap_or(""),
    "gemini" => v
      .pointer("/candidates/0/content/parts/0/text")
      .and_then(|c| c.as_str())
      .unwrap_or(""),
    _ => v
      .pointer("/choices/0/message/content")
      .and_then(|c| c.as_str())
      .unwrap_or(""),
  }
  .to_string();
  if content.trim().is_empty() {
    // 推理模型兜底：content 为 null 时答案可能整段落在 reasoning_content（思考区），
    // 且思考区末尾常带最终 JSON。提取其中首个平衡的 JSON 片段救回结果。
    if let Some(rc) = v
      .pointer("/choices/0/message/reasoning_content")
      .and_then(|c| c.as_str())
      .filter(|s| !s.trim().is_empty())
    {
      if let Some(j) = extract_json(rc) {
        log::warn!("[ai_rewrite] message.content 为空，已从 reasoning_content 兜底提取 JSON（finish_reason={:?}）",
          v.pointer("/choices/0/finish_reason").and_then(|f| f.as_str()).unwrap_or("?"));
        let usage = v.get("usage").cloned().unwrap_or(json!({}));
        return Ok((serde_json::to_string(&j).unwrap_or_default(), usage));
      }
    }
    return Err(format_api_error("LLM", &v, &text, status.as_u16()));
  }

  let usage = match kind {
    "anthropic" => v.get("usage").cloned().unwrap_or(json!({})),
    "gemini" => v.get("usageMetadata").cloned().unwrap_or(json!({})),
    _ => v.get("usage").cloned().unwrap_or(json!({})),
  };
  Ok((content, usage))
}

fn now_hms() -> String {
  chrono::Local::now().format("%H:%M:%S").to_string()
}

/// 从视频行提取上报所需的基础字段。
fn video_identity(v: &Value) -> Value {
  json!({
      "video_id": v.get("video_id").cloned().unwrap_or(Value::Null),
      // 优先使用稳定页面链接（source_url）；play_url 是带签名的 CDN 直链、有时效，仅作兜底
      "source_url": v
          .get("source_url")
          .or_else(|| v.get("play_url"))
          .cloned()
          .unwrap_or(Value::Null),
      "account_id": v.get("account_id").cloned().unwrap_or(json!(0)),
      "account_type": v.get("account_type").cloned().unwrap_or(Value::Null),
      "platform": v.get("platform").cloned().unwrap_or(Value::Null),
      "title": v.get("title").cloned().unwrap_or(Value::Null),
      "cover_url": v.get("cover_url").cloned().unwrap_or(Value::Null),
      "play_count": v.get("play_count").cloned().unwrap_or(json!(0)),
      "digg_count": v.get("digg_count").cloned().unwrap_or(json!(0)),
      "comment_count": v.get("comment_count").cloned().unwrap_or(json!(0)),
      "video_duration": v.get("video_duration").cloned().unwrap_or(json!(0)),
  })
}

fn merge_identity(identity: &Value, extra: Value) -> Value {
  let mut base = identity.clone();
  if let (Value::Object(b), Value::Object(e)) = (&mut base, extra) {
    for (k, val) in e {
      b.insert(k, val);
    }
  }
  base
}

/// 字节数转可读文本（用于下载进度展示）。
fn fmt_bytes(b: u64) -> String {
  const KB: f64 = 1024.0;
  const MB: f64 = 1024.0 * 1024.0;
  const GB: f64 = 1024.0 * 1024.0 * 1024.0;
  let f = b as f64;
  if f >= GB {
    format!("{:.2}GB", f / GB)
  } else if f >= MB {
    format!("{:.1}MB", f / MB)
  } else if f >= KB {
    format!("{:.0}KB", f / KB)
  } else {
    format!("{b}B")
  }
}

/// 提供商可读名称（用于日志）。
fn provider_label(cfg: &AiEndpointConfig) -> String {
  let name = match provider_kind(&cfg.provider) {
    "anthropic" => "Claude",
    "gemini" => "Gemini",
    _ => "OpenAI/ChatGPT 兼容",
  };
  if cfg.model.trim().is_empty() {
    name.to_string()
  } else {
    format!("{name}（{}）", cfg.model)
  }
}

/// 测试接口配置连通性：从本机（走配置的代理）发一条最小请求。
/// 成功返回模型回复摘要；失败返回带 HTTP 状态码与响应体的详细错误，便于定位配置问题。
#[tauri::command]
pub async fn ai_rewrite_test_endpoint(endpoint: AiEndpointConfig) -> Result<String, String> {
  let base = endpoint.base_url.trim().trim_end_matches('/');
  let key = endpoint.api_key.trim();
  let model = endpoint.model.trim();
  if base.is_empty() || key.is_empty() || model.is_empty() {
    return Err("接口地址 / API Key / 模型 三项都必须填写".to_string());
  }
  let kind = provider_kind(&endpoint.provider);

  // 与运行时 llm_chat 保持一致：Claude 官方 API 未配代理直接提示（直连可能封号）
  if kind == "anthropic" && endpoint.proxy.host.trim().is_empty() {
    return Err(
      "Claude API 必须走指定代理线路（直连可能封号），请先在下方选择代理线路".to_string(),
    );
  }

  let mut builder = Client::builder().timeout(std::time::Duration::from_secs(60));
  if let Some(px) = resolve_proxy_url(&endpoint.proxy).await? {
    builder = builder.proxy(reqwest::Proxy::all(&px).map_err(|e| format!("代理配置无效：{e}"))?);
  } else {
    // 与运行时 llm_chat 一致：直连时屏蔽系统/环境变量代理
    builder = builder.no_proxy();
  }
  let client = builder
    .build()
    .map_err(|e| format!("HTTP 客户端创建失败：{e}"))?;

  let resp = match kind {
    "anthropic" => {
      let url = format!("{base}/messages");
      let body = json!({
          "model": model,
          "max_tokens": 16,
          "messages": [{ "role": "user", "content": "只回复 ok" }],
      });
      client
        .post(&url)
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01")
        .json(&body)
        .send()
        .await
    }
    "gemini" => {
      let url = format!("{base}/models/{model}:generateContent?key={key}");
      let body = json!({
          "contents": [{ "role": "user", "parts": [{ "text": "只回复 ok" }] }],
          "generationConfig": { "maxOutputTokens": 16 },
      });
      client.post(&url).json(&body).send().await
    }
    _ => {
      let url = format!("{base}/chat/completions");
      let body = json!({
          "model": model,
          "max_tokens": 16,
          "messages": [{ "role": "user", "content": "只回复 ok" }],
      });
      client.post(&url).bearer_auth(key).json(&body).send().await
    }
  }
  .map_err(|e| {
    format!(
      "连接失败（未收到响应）：{} —— 检查接口地址是否正确、本机网络/代理能否访问该地址",
      err_chain(&e)
    )
  })?;

  let status = resp.status().as_u16();
  let text = resp.text().await.unwrap_or_default();
  if status != 200 {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    return Err(format!(
      "HTTP {status}：{} —— 401/403=Key 无效，404=接口地址路径不对，400=模型名或参数不被接受",
      truncate(&compact, 300)
    ));
  }
  let j: Value = serde_json::from_str(&text)
    .map_err(|_| format!("HTTP 200 但响应不是 JSON：{}", truncate(&text, 200)))?;
  let reply = match kind {
    "anthropic" => j["content"][0]["text"].as_str().unwrap_or("").to_string(),
    "gemini" => j["candidates"][0]["content"]["parts"][0]["text"]
      .as_str()
      .unwrap_or("")
      .to_string(),
    _ => j["choices"][0]["message"]["content"]
      .as_str()
      .unwrap_or("")
      .to_string(),
  };
  let reply = reply.trim().to_string();
  Ok(format!(
    "✅ 连接成功，模型「{model}」回复：{}",
    if reply.is_empty() { "(空)" } else { &reply }
  ))
}

/// 判断文本是否已是中文：统计 CJK 汉字与拉丁字母数量，
/// 汉字数 ≥ 拉丁字母数的一半即视为中文（兼容夹杂英文品牌词的中文口播）。
/// 中文原文无需再翻译成中文，直接跳过翻译步骤（省 token、省时间）。
fn is_chinese_text(text: &str) -> bool {
  let mut cjk = 0usize;
  let mut latin = 0usize;
  for ch in text.chars() {
    let c = ch as u32;
    if (0x4E00..=0x9FFF).contains(&c)
      || (0x3400..=0x4DBF).contains(&c)
      || (0xF900..=0xFAFF).contains(&c)
    {
      cjk += 1;
    } else if ch.is_ascii_alphabetic() || (0x00C0..=0x024F).contains(&c) {
      latin += 1;
    }
  }
  cjk > 0 && cjk * 2 >= latin
}

/// 处理单个视频，返回该视频的结果摘要。
/// 全程通过 `ai-rewrite:progress`（阶段/百分比/速度）与 `ai-rewrite:log`（日志）实时上报。
async fn process_video(
  app: &tauri::AppHandle<impl tauri::Runtime>,
  video: &Value,
  creds: &AiCredentials,
  index: usize,
  total: usize,
) -> Result<Value, String> {
  use tauri::Emitter;

  // 任务归属：事件只推给发起时的登录账号。同机换号后，旧任务的
  // 转写 / 翻译洗稿进度、日志、内容不会串进新账号的任务列表。
  let owner_uid = crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id();

  let video_id = video
    .get("video_id")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .to_string();
  let title = video
    .get("title")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .to_string();
  let mut identity = video_identity(video);
  let source_url = identity["source_url"].as_str().unwrap_or("").to_string();
  // 粘贴链接等来源不带 platform：按链接兜底推断并写回，否则补拉/上报都会因平台未知而跳过
  if identity["platform"].as_str().unwrap_or("").is_empty() && !source_url.is_empty() {
    identity["platform"] = json!(infer_platform_from_url(&source_url));
  }
  let platform = identity["platform"].as_str().unwrap_or("").to_string();
  let task_key = if video_id.is_empty() {
    url_task_key(&source_url)
  } else {
    video_id.clone()
  };

  // ── 纯文案洗稿模式 ─────────────────────────────────────────────
  // 用户提供现成文案（如剪映识别的字幕），跳过查重/下载/转写全链路，
  // 直接进入分析 → 洗稿 → 打分。转写上报带 asr_manual=1（服务端标记人工转写）。
  let provided_text = video
    .get("provided_text")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .trim()
    .to_string();
  if !provided_text.is_empty() {
    return process_provided_text_video(app, video, &provided_text, creds, index, total).await;
  }

  let emit = |stage: &str, percent: u32, message: &str, speed: &str| {
    if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() != owner_uid {
      return;
    }
    let payload = json!({
        "task_key": task_key,
        "index": index,
        "total": total,
        "video_id": video_id,
        "title": title,
        "source_url": source_url,
        "platform": platform,
        "stage": stage,
        "percent": percent,
        "message": message,
        "speed_text": speed,
    });
    // 运行表与事件流同源：助手的进度查询工具读这份状态。
    tokio::spawn(track_running(payload.clone()));
    let _ = app.emit("ai-rewrite:progress", payload);
  };
  let log = |level: &str, message: &str| {
    if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() != owner_uid {
      return;
    }
    let _ = app.emit(
      "ai-rewrite:log",
      json!({
          "task_key": task_key,
          "index": index,
          "total": total,
          "video_id": video_id,
          "title": title,
          "source_url": source_url,
          "level": level,
          "message": message,
          "time": now_hms(),
      }),
    );
  };
  // 实时把各环节产物推给 UI（转写文案 / 爆点分析 / 洗稿文案 / 打分）
  let content = |field: &str, value: Value| {
    if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() != owner_uid {
      return;
    }
    let _ = app.emit(
      "ai-rewrite:content",
      json!({
          "task_key": task_key,
          "index": index,
          "total": total,
          "video_id": video_id,
          "title": title,
          "source_url": source_url,
          "platform": platform,
          "field": field,
          "value": value,
      }),
    );
    // 内容同步落盘：页面切走时事件无人接收，落盘保证「回来」后转写/洗稿结果不丢
    let store_field = match field {
      "transcript" => "transcript",
      "transcript_segments" => "transcriptSegments",
      "transcript_zh" => "transcriptZh",
      "analyze" => "analyze",
      "rewrite_ref" => "rewriteRef",
      "rewrite" => "rewrite",
      "score" => "scoreJson",
      _ => "",
    };
    if !store_field.is_empty() {
      tasks_patch(&task_key, &source_url, json!({ (store_field): value }));
    }
  };

  emit("start", 0, "准备处理", "");
  log(
    "info",
    &format!(
      "开始处理：{}",
      if title.is_empty() {
        source_url.clone()
      } else {
        title.clone()
      }
    ),
  );
  if !source_url.is_empty() {
    log("info", &format!("链接：{source_url}"));
  }
  // transcript 模式：只提取文案（下载 + 转写），不做补拉/分析/洗稿/评分
  let transcript_only = video.get("mode").and_then(|v| v.as_str()) == Some("transcript");
  // 重新洗稿：跳过「已完成」整体复用，强制重跑分析/洗稿/打分（转写仍复用），最终结果覆盖旧记录
  let force_rerun = video
    .get("force_rerun")
    .and_then(|v| v.as_bool())
    .unwrap_or(false);
  // 本地视频文件：不经下载，ffmpeg 直接抽音轨；跳过云端查重与播放量补拉
  let is_local = crate::video_downloader::is_local_video(&source_url);
  if transcript_only {
    log("info", "本次为「提取文案」模式：仅下载转写，不洗稿");
  }

  // 1) 查重：命中历史转写/结果则复用，避免重复下载与调用（本地文件跳过）
  let mut asr_text: Option<String> = None;
  let mut asr_segs: Vec<Value> = Vec::new();
  let mut done_task_id: i64 = 0;
  if is_local {
    log("info", "本地视频文件：跳过云端查重，直接处理");
  } else {
    match AI_REWRITE.check(&source_url, &video_id).await {
      Ok(chk) => {
        if let Some(t) = chk.get("task") {
          if t.get("done").and_then(|b| b.as_bool()) == Some(true) {
            done_task_id = t.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
          }
          if t.get("asr_status").and_then(|s| s.as_i64()) == Some(2) {
            let text = t.get("asr_text").and_then(|s| s.as_str()).unwrap_or("");
            if !text.trim().is_empty() {
              asr_text = Some(text.to_string());
              emit("asr", 40, "复用历史转写", "");
              log("info", "命中历史转写，跳过下载与 ASR");
            }
          }
        }
        if let Some(c) = chk.get("cache") {
          if c.get("asr_status").and_then(|s| s.as_i64()) == Some(2) {
            let text = c.get("asr_text").and_then(|s| s.as_str()).unwrap_or("");
            if !text.trim().is_empty() {
              asr_text = Some(text.to_string());
              emit("asr", 40, "复用同链接历史转写", "");
              log("info", "命中同链接历史转写，跳过下载与 ASR");
            }
          }
        }
      }
      Err(e) => log("warn", &format!("查重失败（继续处理）：{e}")),
    }
  }

  // 1.5) 命中「已完成」任务 → 直接复用全部结果，跳过下载与所有 API 调用
  //      force_rerun（重新洗稿）时跳过整体复用：转写沿用查重复用值，重跑分析/洗稿/打分并覆盖
  if done_task_id > 0 && !force_rerun {
    match AI_REWRITE.fetch_result(done_task_id).await {
      Ok(det) => {
        emit("done", 100, "复用历史结果", "");
        log(
          "info",
          &format!("复用历史成果 #{done_task_id}（未重复计费）"),
        );
        let t = det.get("task").cloned().unwrap_or_else(|| json!({}));
        let s = det.get("script").cloned().unwrap_or(Value::Null);
        let tr = t.get("transcript").cloned().unwrap_or(json!(""));
        let an = t.get("analyze").cloned().unwrap_or(Value::Null);
        let rw = t.get("rewrite").cloned().unwrap_or(Value::Null);
        let sc = s.get("score_json").cloned().unwrap_or(Value::Null);
        content("transcript", tr.clone());
        content("analyze", an.clone());
        content("rewrite", rw.clone());
        content("score", sc.clone());
        return Ok(json!({
            "video_id": video_id.clone(),
            "title": title.clone(),
            "source_url": source_url.clone(),
            "platform": platform.clone(),
            "task_id": done_task_id,
            "script_id": s.get("id").cloned().unwrap_or(json!(0)),
            "score": s.get("score").cloned().unwrap_or(json!(0)),
            "transcript": tr,
            "analyze": an,
            "rewrite": rw,
            "score_json": sc,
            "reused": true,
            "transcript_only": transcript_only,
            "success": true,
        }));
      }
      Err(e) => log("warn", &format!("读取历史成果失败，改为重新处理：{e}")),
    }
  }
  if force_rerun {
    log(
      "info",
      if done_task_id > 0 {
        "重新洗稿模式：复用转写，重跑爆点分析 / 洗稿 / 打分（结果覆盖旧记录）"
      } else {
        "重新洗稿模式：重跑爆点分析 / 洗稿 / 打分"
      },
    );
  }

  // 1.8) 播放量缺失时实时补拉（按次计费的 fetch_video_data）：拉到的播放量 /
  //      发布时间并入爆点分析；上游明确「视频不存在」则直接跳过该视频，
  //      其余失败（key 未配 / 余额 / 网络 / 超出最近列表）不误伤，继续正常流程。
  let mut live_stats: Option<(i64, String)> = None;
  {
    let play = video
      .get("play_count")
      .and_then(|v| v.as_i64())
      .or_else(|| {
        video
          .get("play_count")
          .and_then(|v| v.as_str())
          .and_then(|s| s.parse::<i64>().ok())
      })
      .unwrap_or(0);
    if play <= 0 && !platform.is_empty() && platform != "local" && !is_local && !transcript_only {
      emit("start", 2, "补取实时播放量", "");
      let mut params = json!({ "platform": platform });
      if video_id.is_empty() {
        params["video_url"] = json!(source_url);
      } else {
        params["video_id"] = json!(video_id);
      }
      if let Some(aid) = video.get("account_id").and_then(|v| v.as_i64()) {
        params["account_id"] = json!(aid);
      }
      if let (Some(aid), at) = (
        params.get("account_id").and_then(|v| v.as_i64()),
        video
          .get("account_type")
          .and_then(|v| v.as_str())
          .unwrap_or(""),
      ) {
        if aid > 0 && !at.is_empty() {
          params["account_type"] = json!(at);
        }
      }
      if platform == "tiktok" {
        // tikwm 无单视频端点，上游按账号主页拉取：从链接解析 @用户名
        if let Some(name) = source_url
          .split('@')
          .nth(1)
          .map(|rest| rest.split('/').next().unwrap_or("").to_string())
          .filter(|n| !n.is_empty())
        {
          params["username"] = json!(name);
        }
      }
      match AI_REWRITE.cron_call("video_data", params).await {
        Ok(v) => {
          let st = v.get("video").cloned().unwrap_or_else(|| json!({}));
          let pc = st
            .get("play_count")
            .and_then(|x| {
              x.as_i64().or_else(|| {
                x.as_str()
                  .and_then(|s| s.replace(',', "").parse::<i64>().ok())
              })
            })
            .unwrap_or(0);
          let ct = match st.get("create_time") {
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => String::new(),
          };
          log(
            "info",
            &format!(
              "实时数据已归档：播放量 {pc}，发布时间 {}",
              if ct.is_empty() { "未知" } else { &ct }
            ),
          );
          live_stats = Some((pc, ct));
        }
        Err(e) => {
          let lower = e.to_lowercase();
          let missing = ["不存在", "已删除", "invalid", "not found"]
            .iter()
            .any(|k| lower.contains(k));
          if missing {
            return Err(format!("视频不存在或已删除，已跳过（{e}）"));
          }
          log("warn", &format!("实时播放量补拉失败（继续处理）：{e}"));
        }
      }
    }
  }

  // 2) 无历史则本地下载 + ASR（下载复用「视频下载」的 yt-dlp / 代理 / Cookie 逻辑）
  let workdir = task_workdir(&task_key);
  if asr_text.is_none() {
    // 0) 优先拉平台原生字幕（TikTok/YouTube 自带 CC，时间轴与画面严格对齐）；
    //    未命中再走下载 + 语音转写
    emit("download", 5, "尝试获取平台原生字幕", "");
    let native = if is_local {
      Vec::new()
    } else {
      crate::video_downloader::fetch_native_subtitles(app, &source_url, &workdir).await
    };
    if !native.is_empty() {
      let joined = native
        .iter()
        .filter_map(|s| s.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join(" ");
      log(
        "info",
        &format!(
          "命中平台原生字幕（{} 段，时间轴与视频对齐），跳过下载与语音转写",
          native.len()
        ),
      );
      asr_text = Some(joined.clone());
      asr_segs = native;
      emit("asr", 40, "使用平台原生字幕", "");
      content("transcript", json!(joined.clone()));
      content("transcript_segments", json!(asr_segs.clone()));
      let body = merge_identity(
        &identity,
        json!({
          "step": "asr",
          "asr_text": joined,
          "usage": { "source": "native_subs" }
        }),
      );
      AI_REWRITE.report(body).await?;
    } else {
      let audio = if is_local {
        // 本地视频/音频文件：ffmpeg 直接抽音轨，不经 yt-dlp
        emit("download", 8, "本地视频抽取音频", "");
        log("info", "本地文件：ffmpeg 直接抽取音频");
        let src_path = std::path::PathBuf::from(source_url.trim());
        if matches!(
          src_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .as_deref(),
          Some("mp3" | "m4a" | "wav")
        ) {
          src_path
        } else {
          let out = workdir.join("audio.mp3");
          crate::video_downloader::extract_audio_with_ffmpeg(&src_path, &out)
            .await
            .map_err(|e| format!("本地视频抽取音频失败：{e}"))?;
          out
        }
      } else {
        emit("download", 5, "准备下载音频", "");
        log(
          "info",
          "调用 yt-dlp 下载音频（复用视频下载的工具/代理/Cookie）",
        );
        log::info!(
          "[ai_rewrite] 开始下载 video_id={:?} url={source_url}",
          identity.get("video_id")
        );
        crate::video_downloader::download_audio_for_asr(app, &source_url, &workdir, |p| {
          if p.percent >= 0.0 {
            // 下载阶段占 5% - 20%
            let pct = (5.0 + (p.percent / 100.0) * 15.0).round() as u32;
            let size = if p.total > 0 {
              format!("{}/{}", fmt_bytes(p.downloaded), fmt_bytes(p.total))
            } else {
              String::new()
            };
            let msg = if size.is_empty() {
              format!("下载中 {}", p.speed_text)
            } else {
              format!("下载中 {} · {}", p.speed_text, size)
            };
            emit("download", pct, &msg, &p.speed_text);
          } else if !p.log.is_empty() {
            log("debug", &p.log);
          }
        })
        .await?
      };
      let name = audio
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("audio")
        .to_string();
      log("info", &format!("音频下载完成：{name}"));
      emit("download", 20, "下载完成", "");

      // 转写来源：本地 faster-whisper（不耗 token）或云端 ASR（按量计费）
      let local_cfg = local_asr_config();
      let (text, usage, segs) = if local_cfg.enabled {
        log(
          "info",
          &format!("开始本地 ASR 转写（模型 {}）…", local_cfg.model),
        );
        let last_pct = std::sync::atomic::AtomicU32::new(22);
        let on_prog = |ev: &str, pct: u32, msg: String| {
          use std::sync::atomic::Ordering;
          if pct > 0 {
            let raw = match ev {
              // 模型首次下载占 22–30，转写占 30–39（完成时固定 40）
              "download_progress" => 22 + pct * 8 / 100,
              "progress" => 30 + pct * 9 / 100,
              _ => last_pct.load(Ordering::Relaxed),
            };
            let next = raw.max(last_pct.load(Ordering::Relaxed));
            last_pct.store(next, Ordering::Relaxed);
            emit("asr", next, &msg, "");
          } else {
            emit("asr", last_pct.load(Ordering::Relaxed), &msg, "");
          }
        };
        local_transcribe(&audio, &local_cfg, &on_prog).await?
      } else {
        emit("asr", 22, "正在转写", "");
        log("info", "开始 ASR 转写…");
        asr_transcribe(&creds.asr, &audio).await?
      };

      let _ = std::fs::remove_file(&audio);
      log(
        "info",
        &format!(
          "转写完成，共 {} 字，{} 段真实时间轴",
          text.chars().count(),
          segs.len()
        ),
      );
      emit("asr", 40, "转写完成", "");
      content("transcript", json!(text.clone()));
      if !segs.is_empty() {
        content("transcript_segments", json!(segs.clone()));
      }
      asr_segs = segs;

      // 本地视频：顺手在视频同目录落一份同名字幕（原文时间轴 SRT），已存在则不覆盖
      if is_local && !asr_segs.is_empty() {
        let vpath = std::path::Path::new(&source_url);
        if let (Some(parent), Some(stem)) = (vpath.parent(), vpath.file_stem()) {
          let srt_path = parent.join(format!("{}.srt", stem.to_string_lossy()));
          if srt_path.exists() {
            log(
              "info",
              &format!("字幕文件已存在，跳过自动保存：{}", srt_path.display()),
            );
          } else {
            match std::fs::write(&srt_path, format_srt_text(&asr_segs)) {
              Ok(_) => log("info", &format!("已自动保存字幕：{}", srt_path.display())),
              Err(e) => log("warn", &format!("自动保存字幕失败：{e}")),
            }
          }
        }
      }

      let body = merge_identity(
        &identity,
        json!({ "step": "asr", "asr_text": text, "usage": usage }),
      );
      AI_REWRITE.report(body).await?;
      asr_text = Some(text);
    }
  }

  let transcript = asr_text.unwrap_or_default();

  // 2.2) 生成原文中文翻译（对照阅读用；失败不影响后续流程）
  //      原文已是中文时跳过翻译，transcript_zh 直接复用原文。
  let mut transcript_zh = String::new();
  if !transcript.trim().is_empty() {
    if is_chinese_text(&transcript) {
      transcript_zh = transcript.clone();
      content("transcript_zh", json!(transcript_zh.clone()));
      log("info", "原文已是中文，跳过翻译");
    } else {
      emit("asr", 42, "生成原文中文翻译", "");
      let sys = "你是字幕翻译。将用户提供的视频解说文案逐段翻译成简体中文：保持原有分段与顺序，不增删内容、不加注释，只输出译文。";
      match llm_chat(&creds.llm, sys, &transcript).await {
        Ok((raw, _)) => {
          let zh = raw
            .trim()
            .trim_start_matches("```")
            .trim_end_matches("```")
            .trim()
            .to_string();
          if !zh.is_empty() {
            content("transcript_zh", json!(zh.clone()));
            transcript_zh = zh;
            log("info", "原文中文翻译完成");
          }
        }
        Err(e) => log("warn", &format!("原文翻译失败（不影响洗稿）：{e}")),
      }
    }
  }

  // 提取文案模式：拿到转写即完成，不进入分析/洗稿/评分
  if transcript_only {
    emit("done", 100, "文案提取完成", "");
    log("info", "文案提取完成（仅转录，未做洗稿）");
    return Ok(json!({
        "video_id": video_id.clone(),
        "title": title.clone(),
        "source_url": source_url.clone(),
        "platform": platform.clone(),
        "transcript": transcript,
        "transcript_zh": transcript_zh,
        "transcript_segments": json!(asr_segs),
        "transcript_only": true,
        "success": true,
    }));
  }

  // 2.5) yt-dlp 元信息探测（播放量/点赞/评论/时长/分辨率/上传时间/作者），
  //      推给前端展示在任务条目链接下方；失败降级不阻塞。转录模式也拉（展示用）。
  let video_meta: Option<Value> = if is_local || source_url.starts_with("text://") {
    None
  } else {
    emit("download", 3, "获取视频信息", "");
    match crate::video_downloader::fetch_video_meta(app, &source_url, &workdir).await {
      Some(meta) => {
        log(
          "info",
          "视频信息已获取（播放量/时长/分辨率等，展示在链接下方）",
        );
        Some(meta)
      }
      None => {
        log("debug", "视频信息拉取失败（跳过展示，不影响流程）");
        None
      }
    }
  };
  if let Some(meta) = &video_meta {
    content("video_meta", meta.clone());
  }
  // meta 的播放量可作 live_stats 的兜底（cron 补拉失败时仍有数据展示）
  let live_stats = match live_stats {
    Some((pc, ct)) if pc > 0 => Some((pc, ct)),
    _ => {
      let mc = video_meta
        .as_ref()
        .and_then(|m| m.get("view_count"))
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
      if mc > 0 {
        let mct = video_meta
          .as_ref()
          .and_then(|m| m.get("upload_date"))
          .and_then(|v| v.as_str())
          .unwrap_or("")
          .to_string();
        Some((mc, mct))
      } else {
        live_stats
      }
    }
  };

  // 3) 爆点分析（实时补拉到的播放量/发布时间一并交给模型做重点判断）
  emit("analyze", 45, "正在分析爆点", "");
  log(
    "info",
    &format!("调用 {} 做爆点分析", provider_label(&creds.llm)),
  );
  let analyze_input = match &live_stats {
    Some((pc, ct)) => format!(
      "【视频文案（来源：平台原生字幕/语音识别）】\n{transcript}\n\n【实时数据（来源：平台数据接口）】播放量：{pc}{}",
      if ct.is_empty() {
        String::new()
      } else {
        format!("，发布时间：{ct}（分析时以此判断内容发布阶段与数据表现是否匹配）")
      }
    ),
    None => format!("【视频文案（来源：平台原生字幕/语音识别）】\n{transcript}"),
  };
  let ep_hint = extract_episode_hint(&title);
  let ep_note = if ep_hint > 0 {
    format!(
      "\n\n【标题集数线索】系统从标题中检测到集数：第 {ep_hint} 集。若与文案内容不矛盾，\"episode\" 请直接采用该值。"
    )
  } else {
    String::new()
  };
  let analyze_input = format!(
    "{analyze_input}\n\n{}\n\n【输出要求补充】除按提示词要求的 JSON 结构输出外，请额外包含三个字段：\"work\"（作品名，从标题与文案识别，如动漫/影视剧名；无法判断则为空字符串）与 \"episode\"（集数，数字）。集数识别要点：从标题、话题标签、文案开头找 EP12、Episode 5、S3E5、第12集、第十二话、12集 等写法；系列连载的续集解说（如「接着上一集」）但未标明具体集数时填 0。前两个字段用于同作品同集的历史记录归档，务必尽力识别。\"authorship\"（来源倾向判断，对象）：仅依据文案写作特征猜测原稿更像 AI 生成/洗稿还是人工写作——\"verdict\" 取 \"ai\"（AI 痕迹偏重）、\"human\"（人工痕迹偏重）、\"unclear\"（无法判断）三选一；\"reasons\" 为 2-4 条字符串依据，须引用文案中的具体特征（如：结构过于工整、句长均匀、叙事高度模板化 → AI 痕迹；口语跳针、节奏不均、细节琐碎不服务主线 → 人工痕迹）。注意：本输入是语音转写稿，语气词等口语现象本身不代表人工写作，重点看结构工整度与模板化程度；这是概率倾向不是检测结论，特征不足时必须选 \"unclear\"，禁止编造。{ep_note}",
    platform_analysis_note(&platform)
  );
  let (analyze_raw, analyze_usage) =
    llm_chat(&creds.llm, &creds.prompts.analyze, &analyze_input).await?;
  let mut analyze_json = extract_json(&analyze_raw)
    .ok_or_else(|| format!("分析结果不是合法 JSON：{}", truncate(&analyze_raw, 200)))?;
  // LLM 没识别出集数而标题里有明确线索时，用标题提取值兜底（归档与展示都依赖它）
  if ep_hint > 0
    && analyze_json
      .get("episode")
      .and_then(|v| v.as_i64())
      .unwrap_or(0)
      == 0
  {
    if let Value::Object(ref mut m) = analyze_json {
      m.insert("episode".to_string(), json!(ep_hint));
    }
    log(
      "info",
      &format!("标题提取到集数线索，采用：第 {ep_hint} 集"),
    );
  }
  log("info", "爆点分析完成");
  emit("analyze", 58, "分析完成", "");
  content("analyze", analyze_json.clone());
  // 补拉到的实时数据随 analyze 上报回传，云端回写任务表后归档进爆点库/作品集数记录
  let mut analyze_extra =
    json!({ "step": "analyze", "analyze_json": analyze_json, "usage": analyze_usage });
  if let Some((pc, ct)) = &live_stats {
    analyze_extra["live_play_count"] = json!(pc);
    if !ct.is_empty() {
      analyze_extra["live_create_time"] = json!(ct);
    }
  }
  let body = merge_identity(&identity, analyze_extra);
  AI_REWRITE.report(body).await?;

  // 4) 洗稿
  emit("rewrite", 62, "正在洗稿", "");
  log("info", "开始生成洗稿文案…");

  // 洗稿前拉取「爆款网感参考」（同作品同集 → 作品记忆 → 同赛道 → 跨赛道 → 兜底）；失败降级不阻塞
  let (ref_label, ref_text, ref_detail) = fetch_points_reference(&analyze_json, &platform)
    .await
    .unwrap_or_default();
  if ref_label.is_empty() {
    log("info", "未注入参考爆点（拉取失败或爆点库为空）");
  } else {
    log("info", &format!("已注入参考爆点（{ref_label}）"));
    content(
      "rewrite_ref",
      json!({ "label": ref_label, "points": ref_detail }),
    );
  }

  let analysis_text = serde_json::to_string_pretty(&analyze_json).unwrap_or_default();
  let plat_style = platform_style_note(&platform);
  let plat_block = if plat_style.is_empty() {
    String::new()
  } else {
    format!(
      "【目标平台】{}（{}）\n\n",
      platform_display_name(&platform),
      plat_style
    )
  };
  let borrowed_note = if ref_text.is_empty() {
    String::new()
  } else {
    "\n\n【输出要求补充】除按提示词要求的 JSON 结构输出外，请额外包含字段 \"borrowed\"（字符串数组，3-6 条）：逐条说明本文借鉴了哪些网感点、用在哪里，格式如「借鉴同赛道第2条的开头悬念钩子，用于本文前3秒」。仅依据上方【爆款网感参考】作答，禁止编造。".to_string()
  };
  let rewrite_input = if ref_text.is_empty() {
    format!("{plat_block}【原始文案】\n{transcript}\n\n【爆点分析】\n{analysis_text}")
  } else {
    format!("{ref_text}\n\n{plat_block}【原始文案】\n{transcript}\n\n【爆点分析】\n{analysis_text}")
  } + borrowed_note.as_str()
    + &rewrite_report_note();
  let (rewrite_raw, rewrite_usage) =
    llm_chat(&creds.llm, &creds.prompts.rewrite, &rewrite_input).await?;
  let rewrite_json = extract_json(&rewrite_raw)
    .ok_or_else(|| format!("洗稿结果不是合法 JSON：{}", truncate(&rewrite_raw, 200)))?;
  validate_rewrite_json(&rewrite_json)?;
  log("info", "洗稿文案生成完成");
  emit("rewrite", 80, "洗稿完成", "");
  content("rewrite", rewrite_json.clone());
  let body = merge_identity(
    &identity,
    json!({ "step": "rewrite", "rewrite_json": rewrite_json, "usage": rewrite_usage }),
  );
  let rewrite_resp = AI_REWRITE.report(body).await?;
  let script_id = rewrite_resp
    .pointer("/result/script_id")
    .and_then(|s| s.as_i64())
    .unwrap_or(0);

  // 5) 打分
  emit("score", 84, "正在打分", "");
  log("info", "开始文案打分…");
  let score_input =
    serde_json::to_string_pretty(&rewrite_json).unwrap_or_default() + &score_eight_dim_note();
  let (score_raw, score_usage) = llm_chat(&creds.llm, &creds.prompts.score, &score_input).await?;
  let score_json = extract_json(&score_raw)
    .ok_or_else(|| format!("打分结果不是合法 JSON：{}", truncate(&score_raw, 200)))?;
  let score_val = score_json.get("score").cloned().unwrap_or(json!(0));
  log("info", &format!("打分完成：{score_val} 分"));
  emit("score", 98, "打分完成", "");
  content("score", score_json.clone());
  let body = merge_identity(
    &identity,
    json!({
        "step": "score",
        "score_json": score_json,
        "script_id": script_id,
        "usage": score_usage,
    }),
  );
  let score_resp = AI_REWRITE.report(body).await?;

  // 清理临时目录
  let _ = std::fs::remove_dir_all(&workdir);

  emit("done", 100, "完成", "");
  log("info", "全流程完成");
  let task_id = rewrite_resp
    .pointer("/result/task/id")
    .and_then(|v| v.as_i64())
    .unwrap_or(0);
  let mut result = json!({
      "video_id": video_id.clone(),
      "title": title.clone(),
      "source_url": source_url.clone(),
      "platform": platform.clone(),
      "task_id": task_id,
      "script_id": script_id,
      "score": score_resp.pointer("/result/score").cloned().unwrap_or(json!(0)),
      "transcript": transcript,
      "transcript_zh": transcript_zh,
      "transcript_segments": json!(asr_segs),
      "analyze": analyze_json,
      "rewrite": rewrite_json,
      "score_json": score_json,
      "success": true,
  });
  // 实时补拉到的数据随成果归档（供 AI 助手与前端任务详情读取）
  if let Some((pc, ct)) = live_stats {
    if let Value::Object(ref mut m) = result {
      m.insert("live_play_count".to_string(), json!(pc));
      if !ct.is_empty() {
        m.insert("live_create_time".to_string(), json!(ct));
      }
    }
  }
  // yt-dlp 元信息随成果归档（前端任务条目展示在链接下方；历史任务重开仍可见）
  if let Some(meta) = video_meta {
    if let Value::Object(ref mut m) = result {
      m.insert("video_meta".to_string(), meta);
    }
  }
  Ok(result)
}

/// 纯文案洗稿：用户提供现成文案（剪映识别字幕等），跳过查重/下载/转写，
/// 直接走 中文翻译(如需) → 爆点分析 → 洗稿 → 打分 全流程。
/// 转写上报带 asr_manual=1（服务端标记人工转写，不重复计费转写步）。
#[allow(clippy::too_many_lines)]
async fn process_provided_text_video(
  app: &tauri::AppHandle<impl tauri::Runtime>,
  video: &Value,
  provided_text: &str,
  creds: &AiCredentials,
  index: usize,
  total: usize,
) -> Result<Value, String> {
  use tauri::Emitter;

  let owner_uid = crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id();
  let video_id = video
    .get("video_id")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .to_string();
  let title = video
    .get("title")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .to_string();
  let mut identity = video_identity(video);
  let source_url = identity["source_url"].as_str().unwrap_or("").to_string();
  if identity["platform"].as_str().unwrap_or("").is_empty() {
    identity["platform"] = json!("manual");
  }
  let platform = identity["platform"].as_str().unwrap_or("").to_string();
  // 文案模式任务 key：内容 hash（同一份文案复用同一任务目录）
  let task_key = if video_id.is_empty() {
    url_task_key(&format!("text::{provided_text}"))
  } else {
    video_id.clone()
  };

  let emit = |stage: &str, percent: u32, message: &str, speed: &str| {
    if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() != owner_uid {
      return;
    }
    let payload = json!({
        "task_key": task_key,
        "index": index,
        "total": total,
        "video_id": video_id,
        "title": title,
        "source_url": source_url,
        "platform": platform,
        "stage": stage,
        "percent": percent,
        "message": message,
        "speed_text": speed,
    });
    tokio::spawn(track_running(payload.clone()));
    let _ = app.emit("ai-rewrite:progress", payload);
  };
  let log = |level: &str, message: &str| {
    if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() != owner_uid {
      return;
    }
    let _ = app.emit(
      "ai-rewrite:log",
      json!({
          "task_key": task_key,
          "index": index,
          "total": total,
          "video_id": video_id,
          "title": title,
          "source_url": source_url,
          "level": level,
          "message": message,
          "time": now_hms(),
      }),
    );
  };
  let content = |field: &str, value: Value| {
    if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() != owner_uid {
      return;
    }
    let _ = app.emit(
      "ai-rewrite:content",
      json!({
          "task_key": task_key,
          "index": index,
          "total": total,
          "video_id": video_id,
          "title": title,
          "source_url": source_url,
          "platform": platform,
          "field": field,
          "value": value,
      }),
    );
    let store_field = match field {
      "transcript" => "transcript",
      "transcript_zh" => "transcriptZh",
      "analyze" => "analyze",
      "rewrite_ref" => "rewriteRef",
      "rewrite" => "rewrite",
      "score" => "scoreJson",
      _ => "",
    };
    if !store_field.is_empty() {
      tasks_patch(&task_key, &source_url, json!({ (store_field): value }));
    }
  };

  emit("asr", 10, "使用提供的文案", "");
  log(
    "info",
    &format!(
      "文案洗稿模式：跳过下载与转写，直接分析（{} 字）",
      provided_text.chars().count()
    ),
  );
  let transcript = provided_text.to_string();
  content("transcript", json!(transcript.clone()));

  // 转写上报（asr_manual=1：人工/外部工具转写，服务端不重复计费转写步）
  let body = merge_identity(
    &identity,
    json!({
        "step": "asr",
        "asr_text": transcript,
        "asr_manual": 1,
        "usage": { "source": "provided_text" }
    }),
  );
  AI_REWRITE.report(body).await?;

  // 中文翻译（对照阅读用；原文已是中文则跳过）
  let mut transcript_zh = String::new();
  if is_chinese_text(&transcript) {
    transcript_zh = transcript.clone();
    content("transcript_zh", json!(transcript_zh.clone()));
    log("info", "文案已是中文，跳过翻译");
  } else {
    emit("asr", 16, "生成中文翻译", "");
    let sys = "你是字幕翻译。将用户提供的视频解说文案逐段翻译成简体中文：保持原有分段与顺序，不增删内容、不加注释，只输出译文。";
    match llm_chat(&creds.llm, sys, &transcript).await {
      Ok((raw, _)) => {
        let zh = raw
          .trim()
          .trim_start_matches("```")
          .trim_end_matches("```")
          .trim()
          .to_string();
        if !zh.is_empty() {
          content("transcript_zh", json!(zh.clone()));
          transcript_zh = zh;
          log("info", "文案中文翻译完成");
        }
      }
      Err(e) => log("warn", &format!("文案翻译失败（不影响洗稿）：{e}")),
    }
  }

  // 爆点分析（与视频流程同构；文案模式没有实时播放量补拉）
  emit("analyze", 45, "正在分析爆点", "");
  log(
    "info",
    &format!("调用 {} 做爆点分析", provider_label(&creds.llm)),
  );
  let analyze_input = format!("【视频文案（来源：用户提供）】\n{transcript}");
  let ep_hint = extract_episode_hint(&title);
  let ep_note = if ep_hint > 0 {
    format!(
      "\n\n【标题集数线索】系统从标题中检测到集数：第 {ep_hint} 集。若与文案内容不矛盾，\"episode\" 请直接采用该值。"
    )
  } else {
    String::new()
  };
  let analyze_input = format!(
    "{analyze_input}\n\n{}\n\n【输出要求补充】除按提示词要求的 JSON 结构输出外，请额外包含三个字段：\"work\"（作品名，从标题与文案识别，如动漫/影视剧名；无法判断则为空字符串）与 \"episode\"（集数，数字）。集数识别要点：从标题、话题标签、文案开头找 EP12、Episode 5、S3E5、第12集、第十二话、12集 等写法；系列连载的续集解说（如「接着上一集」）但未标明具体集数时填 0。前两个字段用于同作品同集的历史记录归档，务必尽力识别。\"authorship\"（来源倾向判断，对象）：仅依据文案写作特征猜测原稿更像 AI 生成/洗稿还是人工写作——\"verdict\" 取 \"ai\"（AI 痕迹偏重）、\"human\"（人工痕迹偏重）、\"unclear\"（无法判断）三选一；\"reasons\" 为 2-4 条字符串依据，须引用文案中的具体特征（如：结构过于工整、句长均匀、叙事高度模板化 → AI 痕迹；口语跳针、节奏不均、细节琐碎不服务主线 → 人工痕迹）。注意：本输入是语音转写稿，语气词等口语现象本身不代表人工写作，重点看结构工整度与模板化程度；这是概率倾向不是检测结论，特征不足时必须选 \"unclear\"，禁止编造。{ep_note}",
    platform_analysis_note(&platform)
  );
  let (analyze_raw, analyze_usage) =
    llm_chat(&creds.llm, &creds.prompts.analyze, &analyze_input).await?;
  let mut analyze_json = extract_json(&analyze_raw)
    .ok_or_else(|| format!("分析结果不是合法 JSON：{}", truncate(&analyze_raw, 200)))?;
  if ep_hint > 0
    && analyze_json
      .get("episode")
      .and_then(|v| v.as_i64())
      .unwrap_or(0)
      == 0
  {
    if let Value::Object(ref mut m) = analyze_json {
      m.insert("episode".to_string(), json!(ep_hint));
    }
    log(
      "info",
      &format!("标题提取到集数线索，采用：第 {ep_hint} 集"),
    );
  }
  log("info", "爆点分析完成");
  emit("analyze", 58, "分析完成", "");
  content("analyze", analyze_json.clone());
  let body = merge_identity(
    &identity,
    json!({ "step": "analyze", "analyze_json": analyze_json, "usage": analyze_usage }),
  );
  AI_REWRITE.report(body).await?;

  // 洗稿（与视频流程同构，含爆款网感参考注入）
  emit("rewrite", 62, "正在洗稿", "");
  log("info", "开始生成洗稿文案…");
  let (ref_label, ref_text, ref_detail) = fetch_points_reference(&analyze_json, &platform)
    .await
    .unwrap_or_default();
  if ref_label.is_empty() {
    log("info", "未注入参考爆点（拉取失败或爆点库为空）");
  } else {
    log("info", &format!("已注入参考爆点（{ref_label}）"));
    content(
      "rewrite_ref",
      json!({ "label": ref_label, "points": ref_detail }),
    );
  }
  let analysis_text = serde_json::to_string_pretty(&analyze_json).unwrap_or_default();
  let plat_style = platform_style_note(&platform);
  let plat_block = if plat_style.is_empty() {
    String::new()
  } else {
    format!(
      "【目标平台】{}（{}）\n\n",
      platform_display_name(&platform),
      plat_style
    )
  };
  let borrowed_note = if ref_text.is_empty() {
    String::new()
  } else {
    "\n\n【输出要求补充】除按提示词要求的 JSON 结构输出外，请额外包含字段 \"borrowed\"（字符串数组，3-6 条）：逐条说明本文借鉴了哪些网感点、用在哪里，格式如「借鉴同赛道第2条的开头悬念钩子，用于本文前3秒」。仅依据上方【爆款网感参考】作答，禁止编造。".to_string()
  };
  let rewrite_input = if ref_text.is_empty() {
    format!("{plat_block}【原始文案】\n{transcript}\n\n【爆点分析】\n{analysis_text}")
  } else {
    format!("{ref_text}\n\n{plat_block}【原始文案】\n{transcript}\n\n【爆点分析】\n{analysis_text}")
  } + borrowed_note.as_str()
    + &rewrite_report_note();
  let (rewrite_raw, rewrite_usage) =
    llm_chat(&creds.llm, &creds.prompts.rewrite, &rewrite_input).await?;
  let rewrite_json = extract_json(&rewrite_raw)
    .ok_or_else(|| format!("洗稿结果不是合法 JSON：{}", truncate(&rewrite_raw, 200)))?;
  validate_rewrite_json(&rewrite_json)?;
  log("info", "洗稿文案生成完成");
  emit("rewrite", 80, "洗稿完成", "");
  content("rewrite", rewrite_json.clone());
  let body = merge_identity(
    &identity,
    json!({ "step": "rewrite", "rewrite_json": rewrite_json, "usage": rewrite_usage }),
  );
  let rewrite_resp = AI_REWRITE.report(body).await?;
  let script_id = rewrite_resp
    .pointer("/result/script_id")
    .and_then(|s| s.as_i64())
    .unwrap_or(0);

  // 打分
  emit("score", 84, "正在打分", "");
  log("info", "开始文案打分…");
  let score_input =
    serde_json::to_string_pretty(&rewrite_json).unwrap_or_default() + &score_eight_dim_note();
  let (score_raw, score_usage) = llm_chat(&creds.llm, &creds.prompts.score, &score_input).await?;
  let score_json = extract_json(&score_raw)
    .ok_or_else(|| format!("打分结果不是合法 JSON：{}", truncate(&score_raw, 200)))?;
  let score_val = score_json.get("score").cloned().unwrap_or(json!(0));
  log("info", &format!("打分完成：{score_val} 分"));
  emit("score", 98, "打分完成", "");
  content("score", score_json.clone());
  let body = merge_identity(
    &identity,
    json!({
        "step": "score",
        "score_json": score_json,
        "script_id": script_id,
        "usage": score_usage,
    }),
  );
  let score_resp = AI_REWRITE.report(body).await?;

  emit("done", 100, "完成", "");
  log("info", "文案洗稿完成");
  let task_id = rewrite_resp
    .pointer("/result/task/id")
    .and_then(|v| v.as_i64())
    .unwrap_or(0);
  Ok(json!({
      "video_id": video_id.clone(),
      "title": title.clone(),
      "source_url": source_url.clone(),
      "platform": platform.clone(),
      "task_id": task_id,
      "script_id": script_id,
      "score": score_resp.pointer("/result/score").cloned().unwrap_or(json!(0)),
      "transcript": transcript,
      "transcript_zh": transcript_zh,
      "analyze": analyze_json,
      "rewrite": rewrite_json,
      "score_json": score_json,
      "provided_text": true,
      "success": true,
  }))
}
fn fmt_plays(n: i64) -> String {
  if n >= 100_000_000 {
    format!("{:.1} 亿", n as f64 / 100_000_000.0)
  } else if n >= 10_000 {
    format!("{} 万", n / 10_000)
  } else {
    format!("{n}")
  }
}

fn str_field(v: &Value, key: &str) -> String {
  v.get(key)
    .and_then(|x| x.as_str())
    .unwrap_or("")
    .trim()
    .to_string()
}

/// keywords 字段兼容数组与字符串两种形态，取前 5 个逗号拼接。
fn join_keywords(v: Option<&Value>) -> String {
  match v {
    Some(Value::Array(a)) => a
      .iter()
      .filter_map(|x| x.as_str())
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty())
      .take(5)
      .collect::<Vec<_>>()
      .join(","),
    Some(Value::String(s)) => s.trim().to_string(),
    _ => String::new(),
  }
}

/// 把一条爆点记录格式化为一行参考文本；with_stages 时附带叙事结构（跨赛道层用）。
fn point_line(r: &Value, with_stages: bool) -> String {
  let hook = truncate(r.get("hook").and_then(|v| v.as_str()).unwrap_or(""), 100);
  let plays = fmt_plays(r.get("play_count").and_then(|v| v.as_i64()).unwrap_or(0));
  let emotion = r
    .get("emotion")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .trim();
  let episode = r.get("episode").and_then(|v| v.as_i64()).unwrap_or(0);
  let ep_tag = if episode > 0 {
    format!(" · 第{episode}集")
  } else {
    String::new()
  };
  let plat = r.get("platform").and_then(|v| v.as_str()).unwrap_or("");
  let plat_tag = match plat {
    "tiktok" | "douyin" => " · 抖音",
    "youtube" => " · YT",
    _ => "",
  };
  let line = if emotion.is_empty() {
    format!("「{hook}」（{plays} 播放{ep_tag}{plat_tag}）")
  } else {
    format!("「{hook}」（{plays} 播放{ep_tag}{plat_tag} · {emotion}）")
  };
  if !with_stages {
    return line;
  }
  let stages: Vec<String> = r
    .get("stages")
    .and_then(|v| v.as_array())
    .map(|a| {
      a.iter()
        .filter_map(|s| s.as_str())
        .map(|s| s.to_string())
        .collect()
    })
    .unwrap_or_default();
  if stages.is_empty() {
    line
  } else {
    format!("{line} 结构：{}", stages.join(" → "))
  }
}

/// 洗稿前从爆点库拉取「爆款网感参考」（同作品同集 → 作品记忆 → 同赛道 → 跨赛道 → 兜底），
/// 格式化为提示词段落。任何失败或库为空都返回 None，洗稿照常进行。
/// 返回 (概要标签, 注入提示词的文本, 给用户看的各层明细)。
async fn fetch_points_reference(
  analyze_json: &Value,
  platform: &str,
) -> Option<(String, String, Value)> {
  let work = str_field(analyze_json, "work");
  let category = str_field(analyze_json, "category");
  let emotion = str_field(analyze_json, "emotion");
  let keywords = join_keywords(analyze_json.get("keywords"));
  let episode = analyze_json
    .get("episode")
    .and_then(|v| v.as_i64())
    .unwrap_or(0);
  if work.is_empty() && category.is_empty() {
    return None;
  }
  let resp = AI_REWRITE
    .call_auth(
      "points_sample",
      json!({
          "work": work,
          "episode": episode,
          "category": category,
          "emotion": emotion,
          "keywords": keywords,
          "platform": platform,
      }),
    )
    .await
    .ok()?;

  let arr = |key: &str| -> Vec<Value> {
    resp
      .get(key)
      .and_then(|v| v.as_array())
      .cloned()
      .unwrap_or_default()
  };
  let work_records = arr("work_records");
  let same_work = arr("same_work");
  let same_track = arr("same_track");
  let cross_track = arr("cross_track");
  let fallback = arr("fallback");
  if work_records.is_empty()
    && same_work.is_empty()
    && same_track.is_empty()
    && cross_track.is_empty()
    && fallback.is_empty()
  {
    return None;
  }

  // 给用户看的各层明细（不包含防雷同等指令文本）
  let detail_lines = |rows: &[Value], with_stages: bool| -> Vec<String> {
    rows.iter().map(|r| point_line(r, with_stages)).collect()
  };
  let detail = json!({
      "work_records": work_records.iter().map(work_record_line).collect::<Vec<_>>(),
      "same_work": detail_lines(&same_work, false),
      "same_track": detail_lines(&same_track, false),
      "cross_track": detail_lines(&cross_track, true),
      "fallback": detail_lines(&fallback, false),
  });

  let mut text = String::from(
    "【爆款网感参考】（来自本公司爆点库的历史爆款，只借鉴其张力、结构与情绪，严禁照抄任何原句）\n",
  );
  let mut counts: Vec<String> = Vec::new();

  if !work_records.is_empty() {
    let mut block = String::from("— 同作品同集历史记录（本集此前处理过的视频与数据）—\n");
    for (i, r) in work_records.iter().enumerate() {
      block.push_str(&format!("{}. {}\n", i + 1, work_record_line(r)));
    }
    block.push_str("可参考此前稿件对该集的处理角度与数据表现，但必须换新的切入角度。\n");
    text.push_str(&block);
    text.push('\n');
    counts.push(format!("同作品同集 {}", work_records.len()));
  }

  if !same_work.is_empty() {
    let mut block = String::from("— 作品记忆：同一作品的历史高热爆点 —\n");
    if let Some(cnt) = resp
      .pointer("/work_summary/analyzed_count")
      .and_then(|c| c.as_i64())
    {
      block.push_str(&format!(
        "该作品已被分析过 {cnt} 次，以下是被验证过能带来播放量的桥段：\n"
      ));
    }
    for (i, r) in same_work.iter().enumerate() {
      block.push_str(&format!("{}. {}\n", i + 1, point_line(r, false)));
    }
    let used: Vec<String> = resp
      .pointer("/work_summary/used_hooks")
      .and_then(|v| v.as_array())
      .map(|a| {
        a.iter()
          .filter_map(|h| h.as_str())
          .map(|s| s.to_string())
          .collect()
      })
      .unwrap_or_default();
    if !used.is_empty() {
      block.push_str("以下开头已被本公司历史稿件使用过，本次必须换不同的切入角度，禁止雷同：\n");
      for (i, h) in used.iter().enumerate() {
        block.push_str(&format!("{}. {h}\n", i + 1));
      }
    }
    text.push_str(&block);
    text.push('\n');
    counts.push(format!("作品记忆 {}", same_work.len()));
  }

  if !same_track.is_empty() {
    let mut block = String::from("— 同赛道高热开头（借鉴其钩子写法）—\n");
    for (i, r) in same_track.iter().enumerate() {
      block.push_str(&format!("{}. {}\n", i + 1, point_line(r, false)));
    }
    text.push_str(&block);
    text.push('\n');
    counts.push(format!("同赛道 {}", same_track.len()));
  }

  if !cross_track.is_empty() {
    let mut block = String::from("— 跨赛道通用网感（借鉴其结构张力与情绪节奏）—\n");
    for (i, r) in cross_track.iter().enumerate() {
      block.push_str(&format!("{}. {}\n", i + 1, point_line(r, true)));
    }
    text.push_str(&block);
    text.push('\n');
    counts.push(format!("跨赛道 {}", cross_track.len()));
  }

  if !fallback.is_empty() {
    let mut block = String::from("— 全库最热参考 —\n");
    for (i, r) in fallback.iter().enumerate() {
      block.push_str(&format!("{}. {}\n", i + 1, point_line(r, false)));
    }
    text.push_str(&block);
    counts.push(format!("兜底 {}", fallback.len()));
  }

  Some((counts.join(" / "), text, detail))
}

/// 同作品同集历史记录的一行摘要：标题 · 播放量 · 发布时间。
fn work_record_line(r: &Value) -> String {
  let title = r.get("title").and_then(|v| v.as_str()).unwrap_or("未命名");
  let play = r
    .get("play_count")
    .and_then(|v| v.as_i64())
    .or_else(|| {
      r.get("play_count")
        .and_then(|v| v.as_str())
        .and_then(|s| s.parse::<i64>().ok())
    })
    .unwrap_or(0);
  let ct = r
    .get("created_at")
    .or_else(|| r.get("create_time"))
    .and_then(|v| v.as_str())
    .unwrap_or("");
  let url = r.get("source_url").and_then(|v| v.as_str()).unwrap_or("");
  let mut line = format!("《{title}》 播放量 {play}");
  if !ct.is_empty() {
    line.push_str(&format!(" · 处理于 {ct}"));
  }
  if !url.is_empty() {
    line.push_str(&format!(" · {url}"));
  }
  line
}

/// 已入库的洗稿成果列表（供页面「历史记录」浏览）。
#[tauri::command]
pub async fn ai_rewrite_results(
  keyword: Option<String>,
  status: Option<String>,
  only_mine: Option<i32>,
  page: Option<u32>,
  page_size: Option<u32>,
) -> Result<Value, String> {
  AI_REWRITE.ensure_login().await?;
  AI_REWRITE
    .fetch_results(json!({
        "keyword": keyword.unwrap_or_default(),
        "status": status.unwrap_or_default(),
        "only_mine": only_mine.unwrap_or(0),
        "page": page.unwrap_or(1).max(1),
        "page_size": page_size.unwrap_or(20).clamp(1, 100),
    }))
    .await
}

/// 单条成果详情：转写 + 爆点分析 + 洗稿文案 + 打分。
#[tauri::command]
pub async fn ai_rewrite_result(task_id: i64) -> Result<Value, String> {
  AI_REWRITE.ensure_login().await?;
  AI_REWRITE.fetch_result(task_id).await
}

/// 按指定链接跑批：入参为前端勾选 / 粘贴的视频链接。
/// 每项至少包含 source_url（稳定页面链接，优先）或 play_url（CDN 直链，兜底），
/// 可附带 video_id/title/platform 等元数据。
/// `wait=false`（AI 助手入口）：校验通过即后台执行并立即返回任务清单，
/// 进度经 `ai_rewrite_running_tasks` / 事件流查询；默认等待全部完成后汇总。
#[tauri::command]
pub async fn ai_rewrite_run_links<R: tauri::Runtime>(
  app: tauri::AppHandle<R>,
  items: Vec<Value>,
  concurrency: Option<usize>,
  wait: Option<bool>,
) -> Result<Value, String> {
  use tauri::Emitter;

  // 新批次自动复位停止标志
  AI_REWRITE_STOP.store(false, std::sync::atomic::Ordering::Relaxed);

  AI_REWRITE.ensure_login().await?;

  // 余额预检
  let pre = AI_REWRITE.precheck().await?;
  if pre.get("config_ready").and_then(|b| b.as_bool()) == Some(false) {
    return Err("服务器尚未配置统一的 AI 密钥，请联系管理员".to_string());
  }

  // 本地文件/文件夹展开：source_url 是本地文件夹 → 展开为其中全部视频；
  // 本地文件 → 标记 platform=local（后续跳过云端查重与播放量补拉）
  let mut expanded: Vec<Value> = Vec::with_capacity(items.len());
  for it in items {
    let src = it
      .get("source_url")
      .or_else(|| it.get("play_url"))
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .trim()
      .to_string();
    if !src.is_empty() && std::path::Path::new(&src).is_dir() {
      for f in crate::video_downloader::list_local_videos(&src) {
        let mut obj = it.clone();
        if let Value::Object(ref mut m) = obj {
          m.insert("source_url".to_string(), json!(f));
          m.insert("platform".to_string(), json!("local"));
          let name = std::path::Path::new(&f)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("本地视频")
            .to_string();
          m.insert("title".to_string(), json!(name));
        }
        expanded.push(obj);
      }
    } else {
      let mut obj = it;
      if crate::video_downloader::is_local_video(&src) {
        if let Value::Object(ref mut m) = obj {
          if m
            .get("platform")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .is_empty()
          {
            m.insert("platform".to_string(), json!("local"));
          }
        }
      }
      expanded.push(obj);
    }
  }
  let items = expanded;

  // 归一化：统一以稳定页面链接（source_url）作为下载链接；
  // play_url 是带签名的 CDN 直链、有时效，仅在没有 source_url 时兜底
  let rows: Vec<Value> = items
    .into_iter()
    .filter_map(|it| {
      let url = it
        .get("source_url")
        .or_else(|| it.get("play_url"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
      if url.is_empty() {
        return None;
      }
      let mut obj = it;
      if let Value::Object(ref mut m) = obj {
        m.insert("source_url".to_string(), json!(url));
      }
      Some(obj)
    })
    .collect();

  if rows.is_empty() {
    return Err("请先勾选视频或粘贴链接".to_string());
  }

  // 工具检查（复用「视频下载」的工具）；全本地文件无需 yt-dlp；
  // 纯文案洗稿条目（provided_text）不下载不转写，两个工具都不需要
  let tools = crate::video_downloader::check_tools().await;
  let has_remote = rows.iter().any(|r| {
    let src = r.get("source_url").and_then(|v| v.as_str()).unwrap_or("");
    if r
      .get("provided_text")
      .and_then(|v| v.as_str())
      .map(|s| !s.trim().is_empty())
      .unwrap_or(false)
    {
      return false;
    }
    !crate::video_downloader::is_local_video(src)
  });
  let need_ffmpeg = rows.iter().any(|r| {
    !r.get("provided_text")
      .and_then(|v| v.as_str())
      .map(|s| !s.trim().is_empty())
      .unwrap_or(false)
  });
  if has_remote && !tools.yt_dlp {
    return Err("未找到 yt-dlp，请先在「视频下载」页安装下载工具".to_string());
  }
  if need_ffmpeg && !tools.ffmpeg {
    return Err("未找到 ffmpeg，无法抽取音频，请先在「视频下载」页安装下载工具".to_string());
  }

  // 领取密钥 + 提示词
  let creds = AI_REWRITE.credentials().await?;

  let total = rows.len();
  // 助手入口的后台模式：任务条目先落盘（任务列表 Tab 立即可见并随事件流更新），
  // 再逐条 detach spawn，函数立即返回。
  let fire_and_forget = wait == Some(false);
  let started: Vec<Value> = rows
    .iter()
    .map(|row| {
      let vid = row.get("video_id").and_then(|v| v.as_str()).unwrap_or("");
      let src = row.get("source_url").and_then(|v| v.as_str()).unwrap_or("");
      json!({
          "task_key": if vid.is_empty() { url_task_key(src) } else { vid.to_string() },
          "video_id": vid,
          "title": row.get("title").and_then(|v| v.as_str()).unwrap_or(""),
          "source_url": src,
          "platform": row.get("platform").and_then(|v| v.as_str()).unwrap_or(""),
      })
    })
    .collect();
  if fire_and_forget {
    let mut stored = tasks_read();
    for (i, summary) in started.iter().enumerate() {
      let row = &rows[i];
      stored.push(json!({
          "key": summary.get("task_key").cloned().unwrap_or(Value::Null),
          "title": summary.get("title").cloned().unwrap_or(Value::Null),
          "url": summary.get("source_url").cloned().unwrap_or(Value::Null),
          "platform": summary.get("platform").cloned().unwrap_or(Value::Null),
          "stage": "pending",
          "percent": 0,
          "message": "",
          "speedText": "",
          "logs": [],
          "status": "pending",
          "via": "assistant",
          "_started_at": crate::proxy_manager::now_secs(),
          "_row": row,
      }));
    }
    tasks_write(&stored)?;
  }

  // 并发度：默认 3，最多 6，避免同时下载 / 调用过多
  let concurrency = concurrency.unwrap_or(3).clamp(1, 6).min(total.max(1));

  let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(concurrency));
  let run_one = |app: tauri::AppHandle<R>,
                 creds: AiCredentials,
                 sem: std::sync::Arc<tokio::sync::Semaphore>,
                 row: Value,
                 i: usize,
                 total: usize| async move {
    let _permit = sem.acquire_owned().await.ok();
    // 与 process_video 相同的归属校验：换号后失败事件不再推给新账号
    let owner_uid = crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id();
    // 已请求停止：本条不开跑，直接标记为中断（正在跑的其他条跑完后整批停止）
    if AI_REWRITE_STOP.load(std::sync::atomic::Ordering::Relaxed) {
      let vid = row.get("video_id").and_then(|v| v.as_str()).unwrap_or("");
      let src = row
        .get("source_url")
        .or_else(|| row.get("play_url"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
      let key = if vid.is_empty() {
        url_task_key(src)
      } else {
        vid.to_string()
      };
      let progress = json!({
          "task_key": key,
          "index": i + 1,
          "total": total,
          "video_id": vid,
          "source_url": src,
          "stage": "interrupted",
          "percent": 100,
          "message": "已手动停止",
          "speed_text": "",
      });
      tokio::spawn(track_running(progress.clone()));
      if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() == owner_uid {
        let _ = app.emit("ai-rewrite:progress", progress);
      }
      return json!({
          "video_id": vid,
          "source_url": src,
          "success": false,
          "error": "已手动停止",
      });
    }
    match process_video(&app, &row, &creds, i + 1, total).await {
      Ok(r) => r,
      Err(e) => {
        let vid = row.get("video_id").and_then(|v| v.as_str()).unwrap_or("");
        let src = row
          .get("source_url")
          .or_else(|| row.get("play_url"))
          .and_then(|v| v.as_str())
          .unwrap_or("");
        let key = if vid.is_empty() {
          url_task_key(src)
        } else {
          vid.to_string()
        };
        let progress = json!({
            "task_key": key,
            "index": i + 1,
            "total": total,
            "video_id": vid,
            "source_url": src,
            "stage": "error",
            "percent": 100,
            "message": e,
            "speed_text": "",
        });
        log::warn!("[ai_rewrite] 任务失败 video_id={vid} src={src} 错误={e}");
        tokio::spawn(track_running(progress.clone()));
        if crate::bwbrowser_cloud::BWBROWSER_AUTH.get_user_id() == owner_uid {
          let _ = app.emit("ai-rewrite:progress", progress);
          let _ = app.emit(
            "ai-rewrite:log",
            json!({
                "task_key": key,
                "index": i + 1,
                "total": total,
                "video_id": vid,
                "source_url": src,
                "level": "error",
                "message": e,
                "time": now_hms(),
            }),
          );
        }
        json!({ "video_id": vid, "source_url": src, "success": false, "error": e })
      }
    }
  };

  if fire_and_forget {
    for (i, row) in rows.into_iter().enumerate() {
      tokio::spawn(run_one(
        app.clone(),
        creds.clone(),
        sem.clone(),
        row,
        i,
        total,
      ));
    }
    return Ok(json!({
        "success": true,
        "async_started": true,
        "total": total,
        "tasks": started,
    }));
  }

  let mut set: tokio::task::JoinSet<Value> = tokio::task::JoinSet::new();
  for (i, row) in rows.into_iter().enumerate() {
    set.spawn(run_one(
      app.clone(),
      creds.clone(),
      sem.clone(),
      row,
      i,
      total,
    ));
  }

  let mut results: Vec<Value> = Vec::with_capacity(total);
  while let Some(joined) = set.join_next().await {
    if let Ok(v) = joined {
      results.push(v);
    }
  }

  let done = results
    .iter()
    .filter(|r| r.get("success").and_then(|b| b.as_bool()) == Some(true))
    .count();
  let failed = total.saturating_sub(done);

  Ok(json!({
      "success": true,
      "total": total,
      "done": done,
      "failed": failed,
      "results": results,
  }))
}

// ============================================================
// 导出剪映中英文字幕（SRT）
// ============================================================

/// 默认翻译提示词（与服务器 ai_rewrite_lib.php 保持一致）。
const DEFAULT_TRANSLATE_PROMPT: &str = "你是专业翻译。请把下面的短视频口播文案翻译成中文。\n\
   要求：\n\
   1. 只翻译，不改写、不增删内容、不总结。\n\
   2. 保持口语化，贴合短视频口播的语气与节奏。\n\
   3. 保留原文的段落与换行结构。\n\
   4. 专有名词（人名、片名、平台名）保留原文或通用译名，不要生造。\n\
   5. 只输出译文本身，不要任何解释、标题或引号。";

/// 把文案切成字幕条目：按行拆分；单行过长时再按句末标点切分。
fn split_into_cues(text: &str) -> Vec<String> {
  let mut out: Vec<String> = Vec::new();
  for line in text.split('\n') {
    let line = line.trim();
    if line.is_empty() {
      continue;
    }
    if line.chars().count() <= 80 {
      out.push(line.to_string());
      continue;
    }
    let mut cur = String::new();
    for ch in line.chars() {
      cur.push(ch);
      if matches!(ch, '.' | '!' | '?' | '。' | '！' | '？' | ';' | '；') {
        let t = cur.trim();
        if !t.is_empty() {
          out.push(t.to_string());
        }
        cur.clear();
      }
    }
    let t = cur.trim();
    if !t.is_empty() {
      out.push(t.to_string());
    }
  }
  out
}

/// 秒 → SRT 时间戳（HH:MM:SS,mmm）。
fn srt_time(secs: f64) -> String {
  let s = secs.max(0.0);
  let h = (s / 3600.0).floor() as u64;
  let m = ((s % 3600.0) / 60.0).floor() as u64;
  let sec = (s % 60.0).floor() as u64;
  let ms = ((s - s.floor()) * 1000.0).round() as u64;
  let ms = if ms >= 1000 { 999 } else { ms };
  format!("{h:02}:{m:02}:{sec:02},{ms:03}")
}

/// 时间轴段落 → SRT 文本（UTF-8 带 BOM，Windows 播放器兼容中文）。
fn format_srt_text(segs: &[Value]) -> String {
  let mut out = String::from("\u{feff}");
  let mut n = 0usize;
  for s in segs {
    let st = s.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let en = s.get("end").and_then(|v| v.as_f64()).unwrap_or(st);
    let tx = s.get("text").and_then(|v| v.as_str()).unwrap_or("").trim();
    if tx.is_empty() || en <= st {
      continue;
    }
    n += 1;
    out.push_str(&format!(
      "{}\n{} --> {}\n{}\n\n",
      n,
      srt_time(st),
      srt_time(en),
      tx
    ));
  }
  out
}

/// 单条文案翻译成中文。
async fn translate_text(
  cfg: &AiEndpointConfig,
  system_prompt: &str,
  text: &str,
) -> Result<String, String> {
  let (out, _usage) = llm_chat(cfg, system_prompt, text).await?;
  Ok(out.trim().to_string())
}

/// 目标语言显示名（写入翻译提示词）。
fn lang_display_name(code: &str) -> &'static str {
  match code {
    "zh" => "中文",
    "en" => "英语",
    "fr" => "法语",
    "es" => "西班牙语",
    "de" => "德语",
    "ru" => "俄语",
    "ja" => "日语",
    "ko" => "韩语",
    "pt" => "葡萄牙语",
    _ => "中文",
  }
}

/// 粗粒度语言检测（启发式）：zh / ja / ko / ru / latn。
/// 拉丁字母语言（英/法/西/德/葡等）统一归 latn，具体方向由目标语言选择决定。
fn detect_lang(text: &str) -> &'static str {
  let (mut zh, mut ja, mut ko, mut cyr, mut total) = (0, 0, 0, 0, 0);
  for ch in text.chars() {
    if ch.is_whitespace() || ch.is_ascii_punctuation() {
      continue;
    }
    let c = ch as u32;
    if matches!(c, 0x4E00..=0x9FFF | 0x3400..=0x4DBF) {
      zh += 1;
      total += 1;
    } else if matches!(c, 0x3040..=0x30FF | 0x31F0..=0x31FF) {
      ja += 1;
      total += 1;
    } else if matches!(c, 0xAC00..=0xD7AF | 0x1100..=0x11FF) {
      ko += 1;
      total += 1;
    } else if matches!(c, 0x0400..=0x04FF) {
      cyr += 1;
      total += 1;
    } else if ch.is_alphabetic() {
      total += 1;
    }
  }
  // 假名/谚文出现即判日/韩（汉字混排）；中文字符占比 ≥30% 判中文
  if ja > 0 {
    return "ja";
  }
  if ko > 0 {
    return "ko";
  }
  if total > 0 && zh * 10 >= total * 3 {
    return "zh";
  }
  if total > 0 && cyr * 2 >= total {
    return "ru";
  }
  "latn"
}

/// 语言族归类：en/fr/es/de/pt/it 等拉丁语言同属 latn，用于「已是目标语言」判断。
fn lang_family(code: &str) -> &'static str {
  match code {
    "zh" => "zh",
    "ja" => "ja",
    "ko" => "ko",
    "ru" => "ru",
    _ => "latn",
  }
}

/// 逐行结构化翻译：让模型输出 JSON（译文 + 检测到的源语言 + 无法翻译的词）。
/// 解析失败时回退：整段输出当译文。
async fn translate_line_structured(
  cfg: &AiEndpointConfig,
  system_prompt: &str,
  text: &str,
) -> Result<(String, Option<String>, Vec<String>), String> {
  let (out, _usage) = llm_chat(cfg, system_prompt, text).await?;
  let out = out.trim();
  if let (Some(s), Some(e)) = (out.find('{'), out.rfind('}')) {
    if e > s {
      if let Ok(v) = serde_json::from_str::<Value>(&out[s..=e]) {
        let t = v
          .get("t")
          .and_then(|x| x.as_str())
          .unwrap_or("")
          .trim()
          .to_string();
        let lang = v
          .get("lang")
          .and_then(|x| x.as_str())
          .map(|s| s.trim().to_string())
          .filter(|s| !s.is_empty());
        let nt: Vec<String> = v
          .get("nt")
          .and_then(|x| x.as_array())
          .map(|a| {
            a.iter()
              .filter_map(|x| x.as_str())
              .map(|s| s.trim().to_string())
              .filter(|s| !s.is_empty() && s.chars().count() <= 60)
              .collect()
          })
          .unwrap_or_default();
        if !t.is_empty() {
          return Ok((t, lang, nt));
        }
      }
    }
  }
  Ok((out.to_string(), None, Vec::new()))
}

// ============================================================
// 术语对照表（原文 ↔ 固定译文；用户可手动设对照，翻译时自动转换）
// ============================================================

/// 大小写不敏感的替换：把 text 中所有出现的 from 替换为 to（保留 from 原始大小写不匹配则用 to 原文）。
fn replace_case_insensitive(text: &str, from: &str, to: &str) -> String {
  if from.is_empty() {
    return text.to_string();
  }
  let lower_text = text.to_lowercase();
  let lower_from = from.to_lowercase();
  let mut result = String::with_capacity(text.len() + 16);
  let mut last = 0;
  let mut search = 0;
  while let Some(pos) = lower_text[search..].find(&lower_from) {
    let abs = search + pos;
    result.push_str(&text[last..abs]);
    // 保留 to 原文大小写
    result.push_str(to);
    last = abs + from.len();
    search = last;
  }
  result.push_str(&text[last..]);
  result
}

/// 一条术语：`s` 原文，`t` 固定对照译文（空 = 保留原文不翻译）。
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GlossaryEntry {
  #[serde(default)]
  pub s: String,
  #[serde(default)]
  pub t: String,
}

/// 词表文件：{data_dir}/translate-terms-{登录账号ID}.json，按登录身份隔离。
fn translate_terms_path() -> PathBuf {
  let uid = crate::bwbrowser_cloud::BWBROWSER_AUTH
    .get_user_id()
    .map(|id| id.to_string())
    .unwrap_or_else(|| "anonymous".to_string());
  crate::app_dirs::data_dir().join(format!("translate-terms-{uid}.json"))
}

/// 云端词表 KV key：存 user_setting（服务端按登录账号隔离）。
/// 同公司不同用户各自一份（用户隔离），不同公司互不可见（公司隔离），换设备自动同步。
const TRANSLATE_TERMS_KEY: &str = "translate_terms";

/// 解析词表 JSON（云端 payload 与本地缓存共用）。
/// 兼容三种格式：裸数组 [{s,t}]、{"terms":[...]}、旧纯字符串数组（视为无对照）。
/// 解析失败返回 None（区分"空词表"与"损坏数据"）。
fn parse_terms_json(text: &str) -> Option<Vec<GlossaryEntry>> {
  let v: Value = serde_json::from_str(text).ok()?;
  let arr = if let Some(a) = v.as_array() {
    a.clone()
  } else {
    v.get("terms")?.as_array()?.clone()
  };
  Some(
    arr
      .iter()
      .filter_map(|x| {
        if let Some(s) = x.as_str() {
          let s = s.trim().to_string();
          if s.is_empty() {
            return None;
          }
          return Some(GlossaryEntry {
            s,
            t: String::new(),
          });
        }
        let obj = x.as_object()?;
        let s = obj.get("s").and_then(|v| v.as_str()).unwrap_or("").trim();
        if s.is_empty() {
          return None;
        }
        let t = obj.get("t").and_then(|v| v.as_str()).unwrap_or("").trim();
        Some(GlossaryEntry {
          s: s.to_string(),
          t: t.to_string(),
        })
      })
      .collect(),
  )
}

/// 本地缓存读取（离线/未登录回退用）。
fn translate_terms_load_local() -> Vec<GlossaryEntry> {
  let Ok(text) = std::fs::read_to_string(translate_terms_path()) else {
    return Vec::new();
  };
  parse_terms_json(&text).unwrap_or_default()
}

/// 本地缓存写入（原子写），始终保存一份，供离线使用。
fn translate_terms_save_local(entries: &[GlossaryEntry]) -> Result<(), String> {
  let path = translate_terms_path();
  if let Some(dir) = path.parent() {
    let _ = std::fs::create_dir_all(dir);
  }
  let list: Vec<Value> = entries
    .iter()
    .map(|e| json!({ "s": e.s, "t": e.t }))
    .collect();
  let json = json!({ "terms": list });
  let tmp = path.with_extension("json.tmp");
  std::fs::write(
    &tmp,
    serde_json::to_vec_pretty(&json).map_err(|e| e.to_string())?,
  )
  .map_err(|e| e.to_string())?;
  std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
  Ok(())
}

/// 读取词表：云端优先（服务器按登录账号隔离，跨设备同步），未登录/断网时回退本地缓存。
async fn translate_terms_load() -> Vec<GlossaryEntry> {
  match crate::bwbrowser_cloud::get_user_setting_impl(TRANSLATE_TERMS_KEY).await {
    Ok(Some(text)) if !text.trim().is_empty() => {
      if let Some(list) = parse_terms_json(&text) {
        // 同步一份到本地缓存（静默，失败无碍）
        let _ = translate_terms_save_local(&list);
        return list;
      }
      translate_terms_load_local()
    }
    _ => translate_terms_load_local(),
  }
}

/// 保存词表：写本地缓存 + 写云端（按账号隔离）。云端失败时报错（提示已存本地）。
async fn translate_terms_save(entries: &[GlossaryEntry]) -> Result<(), String> {
  // 1) 本地缓存（始终写，离线可用）
  let local_err = translate_terms_save_local(entries).err();
  // 2) 云端 user_setting（数组 JSON 形式）
  let payload = serde_json::to_string(entries).map_err(|e| format!("词表序列化失败：{e}"))?;
  match crate::bwbrowser_cloud::save_user_setting_impl(TRANSLATE_TERMS_KEY, &payload).await {
    Ok(()) => Ok(()),
    Err(e) => Err(match local_err {
      Some(le) => format!("词表保存失败：云端{e}；本地{le}"),
      None => format!("词表已存本地缓存，但云端同步失败：{e}"),
    }),
  }
}

#[tauri::command]
pub async fn translate_terms_list() -> Result<Vec<GlossaryEntry>, String> {
  Ok(translate_terms_load().await)
}

/// 添加/更新词条（按原文 s 去重、上限 500 条），返回更新后的全表。
/// 已存在的同原文词条会被更新对照译文，而非重复添加。
#[tauri::command]
pub async fn translate_terms_add(terms: Vec<GlossaryEntry>) -> Result<Vec<GlossaryEntry>, String> {
  let mut list = translate_terms_load().await;
  for e in terms {
    let s = e.s.trim().to_string();
    if s.is_empty() || s.chars().count() > 60 {
      continue;
    }
    let t = e.t.trim().to_string();
    if let Some(found) = list.iter_mut().find(|x| x.s.eq_ignore_ascii_case(&s)) {
      found.t = t;
    } else {
      list.push(GlossaryEntry { s, t });
    }
  }
  if list.len() > 500 {
    list.truncate(500);
  }
  translate_terms_save(&list).await?;
  Ok(list)
}

#[tauri::command]
pub async fn translate_terms_remove(term: String) -> Result<Vec<GlossaryEntry>, String> {
  let key = term.trim().to_string();
  let list: Vec<GlossaryEntry> = translate_terms_load()
    .await
    .into_iter()
    .filter(|x| x.s != key)
    .collect();
  translate_terms_save(&list).await?;
  Ok(list)
}

/// 从洗稿 JSON 中收集字幕条目（hook + body + cta），逐句一条。
/// 与后端 ai_rw_compose_script_text 同规则：模型常把 hook 写成 body 首段开头，
/// 完全相同 / hook 是首段前缀 / 首段是 hook 前缀 → 只保留一份，避免字幕开头念两遍。
fn cues_from_rewrite(rewrite: &Value) -> Vec<String> {
  let norm = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
  let hook = rewrite
    .get("hook")
    .and_then(|v| v.as_str())
    .unwrap_or("")
    .trim()
    .to_string();
  let hook_n = norm(&hook);
  let mut parts: Vec<String> = Vec::new();
  if !hook.is_empty() {
    parts.push(hook);
  }
  let body_items: Vec<String> = match rewrite.get("body") {
    Some(Value::Array(arr)) => arr
      .iter()
      .filter_map(|v| v.as_str())
      .map(|s| s.to_string())
      .collect(),
    Some(Value::String(s)) => vec![s.clone()],
    _ => Vec::new(),
  };
  for (idx, raw) in body_items.iter().enumerate() {
    let p = raw.trim();
    if p.is_empty() {
      continue;
    }
    let p_n = norm(p);
    if idx == 0 && !hook_n.is_empty() {
      if p_n == hook_n {
        continue; // 首段=hook：只留 hook
      }
      if p_n.starts_with(&hook_n) {
        parts.clear();
        parts.push(p.to_string()); // hook 是首段前缀：只留首段
        continue;
      }
      if hook_n.starts_with(&p_n) {
        continue; // 首段是 hook 前缀：只留 hook
      }
    }
    parts.push(p.to_string());
  }
  if let Some(cta) = rewrite.get("cta").and_then(|v| v.as_str()) {
    if !cta.trim().is_empty() {
      parts.push(cta.trim().to_string());
    }
  }
  let text = parts.join("\n");
  split_cues_per_sentence(&text)
}

/// 把文案逐句切成字幕条目（洗稿导出用）：每句一条，不看行长。
/// 英文句末标点须后跟空白或行尾才切（避免 3.5、U.S. 被误切）；中文句末标点直接切。
fn split_cues_per_sentence(text: &str) -> Vec<String> {
  let chars: Vec<char> = text.chars().collect();
  let mut out: Vec<String> = Vec::new();
  let mut cur = String::new();
  for (i, &ch) in chars.iter().enumerate() {
    cur.push(ch);
    let is_end = matches!(ch, '。' | '！' | '？' | '；')
      || (matches!(ch, '.' | '!' | '?' | ';')
        && (i + 1 == chars.len() || chars[i + 1].is_whitespace()));
    if is_end {
      let t = cur.trim();
      if !t.is_empty() {
        out.push(t.to_string());
      }
      cur.clear();
    }
  }
  let t = cur.trim();
  if !t.is_empty() {
    out.push(t.to_string());
  }
  out
}

/// 始终生成两份独立 SRT（原文 + 中文译文），剪映可直接分别导入。
/// 未配置翻译模型时 srt_zh 为空。
#[tauri::command]
pub async fn ai_rewrite_build_srt(
  rewrite: Option<Value>,
  transcript: Option<String>,
  title: Option<String>,
  duration: Option<u32>,
  segments: Option<Value>,
) -> Result<Value, String> {
  // 真实时间轴：ASR verbose_json 的逐段 timestamps（仅转写字幕用；洗稿文稿没有可对齐的真实时间）
  let mut timed: Vec<(f64, f64, String)> = Vec::new();
  if rewrite.is_none() {
    if let Some(Value::Array(arr)) = segments.as_ref() {
      for s in arr {
        let st = s.get("start").and_then(|x| x.as_f64()).unwrap_or(-1.0);
        let en = s.get("end").and_then(|x| x.as_f64()).unwrap_or(-1.0);
        let tx = s
          .get("text")
          .and_then(|x| x.as_str())
          .unwrap_or("")
          .trim()
          .to_string();
        if st >= 0.0 && en > st && !tx.is_empty() {
          timed.push((st, en, tx));
        }
      }
    }
  }
  let use_real = !timed.is_empty();

  let mut cues: Vec<String> = if use_real {
    timed.iter().map(|(_, _, t)| t.clone()).collect()
  } else {
    match rewrite.as_ref() {
      Some(rw) => cues_from_rewrite(rw),
      None => Vec::new(),
    }
  };
  if cues.is_empty() {
    if let Some(tr) = transcript.as_ref() {
      cues = split_into_cues(tr);
    }
  }
  if cues.is_empty() {
    return Err("暂无可导出的文案".to_string());
  }

  // 翻译：复用服务器的翻译配置（免费翻译模型）。未配置时跳过。
  // 全部字幕已是中文时同样跳过（译文即原文）。
  let mut zh: Vec<Option<String>> = vec![None; cues.len()];
  let mut translated = false;
  let mut note = String::new();
  if cues.iter().all(|c| is_chinese_text(c)) {
    zh = cues.iter().map(|c| Some(c.clone())).collect();
    translated = true;
    note = "原文已是中文，无需翻译".to_string();
  } else {
    match AI_REWRITE.credentials().await {
      Ok(creds) => {
        let cfg = creds.translate.clone();
        if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
          note = "未配置翻译模型，仅导出原文".to_string();
        } else {
          let prompt = if creds.prompts.translate.trim().is_empty() {
            DEFAULT_TRANSLATE_PROMPT.to_string()
          } else {
            creds.prompts.translate.clone()
          };
          let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
          let mut set: tokio::task::JoinSet<(usize, Result<String, String>)> =
            tokio::task::JoinSet::new();
          for (i, c) in cues.iter().enumerate() {
            let cfg = cfg.clone();
            let prompt = prompt.clone();
            let c = c.clone();
            let sem = sem.clone();
            set.spawn(async move {
              let _permit = sem.acquire_owned().await.ok();
              (i, translate_text(&cfg, &prompt, &c).await)
            });
          }
          let mut first_err: Option<String> = None;
          while let Some(joined) = set.join_next().await {
            if let Ok((i, r)) = joined {
              match r {
                Ok(t) => zh[i] = Some(t),
                Err(e) => {
                  if first_err.is_none() {
                    first_err = Some(e);
                  }
                }
              }
            }
          }
          if zh.iter().all(|z| z.is_some()) {
            translated = true;
          } else if let Some(e) = first_err {
            note = format!("翻译未完成，仅导出原文：{e}");
          }
        }
      }
      Err(e) => note = format!("获取翻译配置失败，仅导出原文：{e}"),
    }
  }

  // 时间轴：优先 ASR 真实逐段 timestamps；无则按字符数估算（约每秒 4 字符，最少 1.6s），
  // 并可选按视频总时长等比缩放
  let mut starts: Vec<f64> = Vec::with_capacity(cues.len());
  let mut ends: Vec<f64> = Vec::with_capacity(cues.len());
  if use_real {
    for (st, en, _) in timed.iter() {
      starts.push(*st);
      ends.push(*en);
    }
  } else {
    let raw: Vec<f64> = cues
      .iter()
      .map(|c| (c.chars().count() as f64 / 4.0).max(1.6))
      .collect();
    let raw_total: f64 = raw.iter().sum::<f64>() + 0.15 * (cues.len().max(1) - 1) as f64;
    let scale = match duration {
      Some(d) if d > 0 && raw_total > 0.0 => (d as f64) / raw_total,
      _ => 1.0,
    };
    let mut t = 0.0f64;
    for dur in raw {
      starts.push(t);
      t += dur * scale;
      ends.push(t);
      t += 0.15 * scale;
    }
  }

  // 同时构建两份独立 SRT
  let mut srt_en = String::new();
  let mut srt_zh = String::new();
  for (i, c) in cues.iter().enumerate() {
    let head = format!(
      "{}\n{} --> {}\n",
      i + 1,
      srt_time(starts[i]),
      srt_time(ends[i])
    );
    srt_en.push_str(&head);
    srt_en.push_str(c);
    srt_en.push_str("\n\n");
    if let Some(Some(z)) = zh.get(i) {
      srt_zh.push_str(&head);
      srt_zh.push_str(z);
      srt_zh.push_str("\n\n");
    }
  }

  Ok(json!({
      "success": true,
      "cue_count": cues.len(),
      "real_timing": use_real,
      "srt_en": srt_en,
      "srt_zh": srt_zh,
      "translated": translated,
      "title": title.unwrap_or_default(),
      "message": if note.is_empty() {
          format!("已生成 {} 条字幕", cues.len())
      } else {
          note
      },
  }))
}

/// 逐行翻译任务结果：(行索引, (译文, 检测到的源语言, 不可译词列表) 或错误)
type LineTranslateTask = (usize, Result<(String, Option<String>, Vec<String>), String>);

/// 逐行翻译（视频工具「文案」tab）。
/// target_lang：目标语言代码（zh/en/fr/es/de/ru/ja/ko/pt），"auto" 或缺省时智能判断：
/// 内容含中文 → 翻英语，否则 → 翻中文。
/// 返回 translations / target_lang / detected_lang / untranslatable（行号+词，
/// 行号对应过滤空行后的输入索引）/ new_terms（本次 AI 自动补充进词表的词）。
#[tauri::command]
pub async fn ai_rewrite_translate_lines(
  app: tauri::AppHandle,
  lines: Vec<String>,
  target_lang: Option<String>,
) -> Result<Value, String> {
  let cleaned: Vec<String> = lines
    .iter()
    .map(|l| l.trim().to_string())
    .filter(|l| !l.is_empty())
    .collect();
  if cleaned.is_empty() {
    return Err("没有可翻译的内容".to_string());
  }

  // 解析目标语言
  let requested = target_lang
    .as_deref()
    .unwrap_or("auto")
    .trim()
    .to_lowercase();
  let resolved: &'static str = if requested.is_empty() || requested == "auto" {
    if cleaned.iter().any(|l| is_chinese_text(l)) {
      "en"
    } else {
      "zh"
    }
  } else {
    match requested.as_str() {
      "en" => "en",
      "fr" => "fr",
      "es" => "es",
      "de" => "de",
      "ru" => "ru",
      "ja" => "ja",
      "ko" => "ko",
      "pt" => "pt",
      _ => "zh",
    }
  };

  // 整体已是目标语言（同语言族）：跳过模型调用
  let family = lang_family(resolved);
  if cleaned
    .iter()
    .all(|l| lang_family(detect_lang(l)) == family)
  {
    return Ok(json!({
        "translations": cleaned,
        "partial": false,
        "note": "原文已是目标语言，无需翻译",
        "target_lang": resolved,
        "detected_lang": family,
        "untranslatable": [],
        "new_terms": [],
    }));
  }

  // 配置回退链（与旧逻辑一致）：接口设置 translate → 接口设置 LLM →
  // 统一密钥 translate → 统一密钥 LLM。
  // 注意：结构化 JSON 输出必须用内置提示词，忽略用户自定义翻译提示词。
  let mut cfg = AiEndpointConfig::default();
  if let Ok(local) = AI_REWRITE.api_config().await {
    cfg = local.translate;
    if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
      cfg = local.llm;
    }
  }
  if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
    let creds = AI_REWRITE.credentials().await?;
    cfg = creds.translate.clone();
    if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
      cfg = creds.llm.clone();
    }
  }
  if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
    return Err(
      "未配置翻译模型，请先在「AI 洗稿 → 接口设置」里补全翻译接口的地址与密钥".to_string(),
    );
  }

  // 术语对照表注入提示词（上限 120 条，防止提示词无限膨胀）
  // 分两类：有对照 → 强制用固定译文；无对照 → 保留原文不翻译
  let glossary = translate_terms_load().await;
  let glossary_note = if glossary.is_empty() {
    String::new()
  } else {
    let fixed: Vec<&GlossaryEntry> = glossary
      .iter()
      .filter(|e| !e.t.is_empty())
      .take(120)
      .collect();
    let keeplist: Vec<&GlossaryEntry> = glossary
      .iter()
      .filter(|e| e.t.is_empty())
      .take(120)
      .collect();
    let mut note = String::new();
    if !fixed.is_empty() {
      let listed = fixed
        .iter()
        .map(|e| format!("“{}”必须译为“{}”", e.s, e.t))
        .collect::<Vec<_>>()
        .join("；");
      let more = if fixed.len() < glossary.iter().filter(|e| !e.t.is_empty()).count() {
        format!(
          " 等共{}条",
          glossary.iter().filter(|e| !e.t.is_empty()).count()
        )
      } else {
        String::new()
      };
      note.push_str(&format!("\n术语对照（必须严格遵循）：{}{}", listed, more));
    }
    if !keeplist.is_empty() {
      let kept = keeplist
        .iter()
        .map(|e| e.s.as_str())
        .collect::<Vec<_>>()
        .join("、");
      let more = if keeplist.len() < glossary.iter().filter(|e| e.t.is_empty()).count() {
        format!(
          " 等共{}条",
          glossary.iter().filter(|e| e.t.is_empty()).count()
        )
      } else {
        String::new()
      };
      note.push_str(&format!(
        "\n以下词语为用户指定保留原文，翻译时不要翻译：{}{}",
        kept, more
      ));
    }
    note
  };

  let sys_prompt = format!(
    r#"你是专业翻译。把用户给出的单行文本翻译成{}。
要求：
1. 只翻译，不改写、不增删内容，保持口语语气。
2. 专有名词、品牌名、网络流行语等无法准确翻译的词语保留原文。
3. 只输出一个 JSON 对象，禁止输出解释或 markdown 代码块，格式：
{{"t":"译文","lang":"原文语言代码（en/zh/fr/es/de/ru/ja/ko 等）","nt":["本行保留原文或无法翻译的词语，没有则为空数组"]}}"#,
    lang_display_name(resolved),
  );
  let sys_prompt = if glossary_note.is_empty() {
    sys_prompt
  } else {
    format!("{sys_prompt}{glossary_note}")
  };

  // 自适应并发调度：初始 8 路；成功 +1（上限 16），失败减半（保底 4）。
  // 由主循环按当前并发上限补充任务，任务内不再需要信号量。
  const CONC_MIN: usize = 4;
  const CONC_MAX: usize = 16;
  let mut concurrency = 8usize;
  let mut next_line = 0usize;
  let mut inflight = 0usize;
  let mut set: tokio::task::JoinSet<LineTranslateTask> = tokio::task::JoinSet::new();
  {
    let spawn_one = |set: &mut tokio::task::JoinSet<LineTranslateTask>,
                     i: usize,
                     cfg: &AiEndpointConfig,
                     prompt: &str,
                     line: &str| {
      let cfg = cfg.clone();
      let prompt = prompt.to_string();
      let line = line.to_string();
      set.spawn(async move { (i, translate_line_structured(&cfg, &prompt, &line).await) });
    };
    while inflight < concurrency && next_line < cleaned.len() {
      spawn_one(&mut set, next_line, &cfg, &sys_prompt, &cleaned[next_line]);
      next_line += 1;
      inflight += 1;
    }
  }

  let mut out: Vec<String> = cleaned.clone();
  let mut first_err: Option<String> = None;
  let mut ok_count = 0usize;
  let mut detected: Option<String> = None;
  let mut untranslatable: Vec<Value> = Vec::new();
  let mut found_terms: Vec<String> = Vec::new();
  let total_lines = cleaned.len();
  let mut done_lines = 0usize;
  use tauri::Emitter;
  while let Some(joined) = set.join_next().await {
    inflight -= 1;
    // 本行是否成功（成功带译文，供前端逐行实时上屏）
    let mut done_ok: Option<(usize, Option<String>)> = None;
    if let Ok((i, r)) = joined {
      match r {
        Ok((t, lang, nt)) if !t.is_empty() => {
          // 确定性对照替换：已配置固定对照的原文词，即使模型没遵守也硬替换成固定译文
          let mut translated = t;
          for e in &glossary {
            if e.t.is_empty() {
              continue;
            }
            if translated.to_lowercase().contains(&e.s.to_lowercase()) {
              translated = replace_case_insensitive(&translated, &e.s, &e.t);
            }
          }
          out[i] = translated.clone();
          ok_count += 1;
          if detected.is_none() {
            detected = Some(lang.unwrap_or_else(|| detect_lang(&cleaned[i]).to_string()));
          }
          for term in nt {
            let term = term.trim().to_string();
            if term.is_empty() {
              continue;
            }
            untranslatable.push(json!({ "line": i, "term": term }));
            let in_glossary = glossary.iter().any(|x| x.s.eq_ignore_ascii_case(&term));
            let in_found = found_terms.iter().any(|f| f.eq_ignore_ascii_case(&term));
            let known = in_glossary || in_found;
            if !known {
              found_terms.push(term);
            }
          }
          done_ok = Some((i, Some(translated)));
        }
        Ok(_) => {
          done_ok = Some((i, None));
        }
        Err(e) => {
          if first_err.is_none() {
            first_err = Some(e);
          }
          done_ok = Some((i, None));
        }
      }
      // 自适应升降速：成功提速，失败（多为限流/接口异常）降速
      if done_ok.as_ref().and_then(|(_, t)| t.as_ref()).is_some() {
        concurrency = (concurrency + 1).min(CONC_MAX);
      } else {
        concurrency = (concurrency / 2).max(CONC_MIN);
      }
    }
    // 逐行进度上报（成功与失败都计入完成数；成功行带译文供前端实时上屏）
    done_lines += 1;
    let payload = match &done_ok {
      Some((i, Some(t))) => json!({
          "done": done_lines,
          "total": total_lines,
          "line": i,
          "translation": t,
      }),
      Some((i, None)) => json!({
          "done": done_lines,
          "total": total_lines,
          "line": i,
      }),
      None => json!({ "done": done_lines, "total": total_lines }),
    };
    let _ = app.emit("copywriting:translate-progress", payload);
    // 按当前并发上限补充新任务
    while inflight < concurrency && next_line < total_lines {
      let cfg = cfg.clone();
      let prompt = sys_prompt.clone();
      let line = cleaned[next_line].clone();
      let i = next_line;
      set.spawn(async move { (i, translate_line_structured(&cfg, &prompt, &line).await) });
      next_line += 1;
      inflight += 1;
    }
  }

  if ok_count == 0 {
    return Err(first_err.unwrap_or_else(|| "翻译失败".to_string()));
  }

  // AI 发现的不可译词自动补充进词表（以原文保存、无对照、去重、上限保护、静默失败）
  let mut new_terms: Vec<String> = Vec::new();
  if !found_terms.is_empty() {
    let mut list = glossary.clone();
    for t in &found_terms {
      if list.len() >= 500 {
        break;
      }
      if !list.iter().any(|x| x.s.eq_ignore_ascii_case(t)) {
        list.push(GlossaryEntry {
          s: t.clone(),
          t: String::new(),
        });
        new_terms.push(t.clone());
      }
    }
    if !new_terms.is_empty() {
      let _ = translate_terms_save(&list).await;
    }
  }

  let partial = ok_count < cleaned.len();
  Ok(json!({
      "translations": out,
      "partial": partial,
      "note": if partial {
          format!("部分行翻译失败（保留原文）：{}", first_err.unwrap_or_default())
      } else {
          String::new()
      },
      "target_lang": resolved,
      "detected_lang": detected.unwrap_or_default(),
      "untranslatable": untranslatable,
      "new_terms": new_terms,
  }))
}

// ============================================================
// 任务列表持久化（本地 tasks.json）
// ============================================================

/// 持久化任务列表文件路径：{data_dir}/ai-rewrite-tasks-{登录账号ID}.json
/// 按登录身份隔离：账号 A 的任务列表（含助手发起的转写 / 翻译洗稿任务）
/// 不会出现在账号 B 的列表里；未登录时落到 anonymous。
fn tasks_store_path() -> PathBuf {
  let uid = crate::bwbrowser_cloud::BWBROWSER_AUTH
    .get_user_id()
    .map(|id| id.to_string())
    .unwrap_or_else(|| "anonymous".to_string());
  crate::app_dirs::data_dir().join(format!("ai-rewrite-tasks-{uid}.json"))
}

// ============================================================
// 文案工具状态持久化（视频工具「文案」tab 的四个文本区）
// ============================================================

/// 文案工具本地状态文件：{data_dir}/copywriting-state-{登录账号ID}.json
/// 按登录身份隔离，未登录落到 anonymous。
fn copywriting_state_path() -> PathBuf {
  let uid = crate::bwbrowser_cloud::BWBROWSER_AUTH
    .get_user_id()
    .map(|id| id.to_string())
    .unwrap_or_else(|| "anonymous".to_string());
  crate::app_dirs::data_dir().join(format!("copywriting-state-{uid}.json"))
}

/// 读取文案工具状态；文件不存在或损坏时返回空对象。
#[tauri::command]
pub fn copywriting_load_state() -> Result<Value, String> {
  let path = copywriting_state_path();
  let Ok(text) = std::fs::read_to_string(&path) else {
    return Ok(json!({}));
  };
  match serde_json::from_str::<Value>(&text) {
    Ok(v) => Ok(v),
    Err(_) => Ok(json!({})),
  }
}

/// 保存文案工具状态（原子写盘：先写临时文件再改名）。
#[tauri::command]
pub fn copywriting_save_state(state: Value) -> Result<Value, String> {
  let path = copywriting_state_path();
  let dir = path.parent().ok_or("无法确定数据目录")?;
  std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败：{e}"))?;
  let tmp = dir.join(format!("copywriting-state.json.tmp.{}", std::process::id()));
  let data = serde_json::to_vec_pretty(&state).map_err(|e| format!("序列化失败：{e}"))?;
  std::fs::write(&tmp, data).map_err(|e| format!("写入失败：{e}"))?;
  std::fs::rename(&tmp, &path).map_err(|e| format!("保存失败：{e}"))?;
  Ok(json!({ "success": true }))
}

/// 读取已落盘的任务列表。文件不存在 / 损坏时返回空列表。
fn tasks_read() -> Vec<Value> {
  let path = tasks_store_path();
  let Ok(text) = std::fs::read_to_string(&path) else {
    return Vec::new();
  };
  let Ok(v) = serde_json::from_str::<Value>(&text) else {
    return Vec::new();
  };
  match v {
    Value::Array(arr) => arr,
    _ => Vec::new(),
  }
}

/// 原子写盘：先写临时文件再改名，避免断电/崩溃留下半个文件。
fn tasks_write(tasks: &[Value]) -> Result<(), String> {
  let path = tasks_store_path();
  let dir = path.parent().ok_or("无法确定数据目录")?;
  std::fs::create_dir_all(dir).map_err(|e| format!("创建目录失败：{e}"))?;
  let tmp = dir.join(format!("ai-rewrite-tasks.json.tmp.{}", std::process::id()));
  let data = serde_json::to_vec_pretty(tasks).map_err(|e| format!("序列化失败：{e}"))?;
  std::fs::write(&tmp, &data).map_err(|e| format!("写入失败：{e}"))?;
  std::fs::rename(&tmp, &path).map_err(|e| format!("落盘失败：{e}"))?;
  Ok(())
}

/// 读取持久化任务列表（页面进入时调用）。
#[tauri::command]
pub fn ai_rewrite_load_tasks() -> Result<Vec<Value>, String> {
  Ok(tasks_read())
}

/// 全量保存任务列表（页面任务变化后调用：新增完成 / 删除 / 清空）。
#[tauri::command]
pub fn ai_rewrite_save_tasks(tasks: Vec<Value>) -> Result<Value, String> {
  tasks_write(&tasks)?;
  Ok(json!({ "success": true, "count": tasks.len() }))
}

/// 清空任务列表（覆盖为空数组）。
#[tauri::command]
pub fn ai_rewrite_clear_tasks() -> Result<Value, String> {
  tasks_write(&[])?;
  Ok(json!({ "success": true, "count": 0 }))
}

/// 任务落盘补丁的串行锁：读-改-写期间不允许并发任务交错，避免互相覆盖。
static TASKS_PATCH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// progress payload → 落盘条目补丁（字段名与前端 TaskItem 对齐）。
fn progress_store_patch(p: &Value) -> Value {
  let stage = p.get("stage").and_then(|s| s.as_str()).unwrap_or("");
  let status = match stage {
    "done" => "done",
    "error" => "error",
    "interrupted" => "interrupted",
    _ => "running",
  };
  json!({
    "stage": stage,
    "percent": p.get("percent").and_then(|x| x.as_u64()).unwrap_or(0),
    "message": p.get("message").and_then(|x| x.as_str()).unwrap_or(""),
    "status": status,
    "title": p.get("title").and_then(|x| x.as_str()).unwrap_or(""),
    "platform": p.get("platform").and_then(|x| x.as_str()).unwrap_or(""),
    "url": p.get("source_url").and_then(|x| x.as_str()).unwrap_or(""),
  })
}

/// 把增量补丁合并进落盘任务列表。页面切走后事件无人接收，
/// 这份落盘就是「切走再回来」时任务列表恢复的真相源。
fn tasks_patch(task_key: &str, source_url: &str, patch: Value) {
  if task_key.is_empty() && source_url.is_empty() {
    return;
  }
  let Ok(_guard) = TASKS_PATCH_LOCK.lock() else {
    return;
  };
  let mut stored = tasks_read();
  let at = stored.iter().position(|t| {
    (!task_key.is_empty() && t.get("key").and_then(|k| k.as_str()) == Some(task_key))
      || (!source_url.is_empty() && t.get("url").and_then(|u| u.as_str()) == Some(source_url))
  });
  let obj = match at {
    Some(i) => match stored.get_mut(i).and_then(|v| v.as_object_mut()) {
      Some(o) => o,
      None => return,
    },
    None => {
      // 事件先于前端建条到达（助手后台任务、页面未打开等）：补一条最小条目
      let mut o = serde_json::Map::new();
      o.insert("key".to_string(), json!(task_key));
      o.insert("url".to_string(), json!(source_url));
      o.insert("logs".to_string(), json!([]));
      o.insert("persisted".to_string(), json!(true));
      stored.push(Value::Object(o));
      let last = stored.len() - 1;
      match stored.get_mut(last).and_then(|v| v.as_object_mut()) {
        Some(o) => o,
        None => return,
      }
    }
  };
  if let Value::Object(patch_map) = patch {
    for (k, v) in patch_map {
      // 空字符串的 title/platform 不覆盖已有值
      if (k == "title" || k == "platform")
        && v.as_str().map(str::is_empty).unwrap_or(false)
        && obj
          .get(&k)
          .and_then(|x| x.as_str())
          .map(|s| !s.is_empty())
          .unwrap_or(false)
      {
        continue;
      }
      obj.insert(k, v);
    }
  }
  let _ = tasks_write(&stored);
}

/// 读取接口配置（与云端后台「AI 接口配置」同一份数据；接口设置对话框打开时回显）。
#[tauri::command]
pub async fn ai_rewrite_get_api_config() -> Result<AiApiConfig, String> {
  AI_REWRITE.api_config().await
}

/// 保存接口配置到服务器（云端后台与本程序实时同步；下次洗稿立即生效）。
#[tauri::command]
pub async fn ai_rewrite_save_api_config(config: AiApiConfig) -> Result<Value, String> {
  AI_REWRITE.save_api_config(&config).await?;
  Ok(json!({ "success": true }))
}

// ============================================================
// 解说词出处识别（文案 tab：一键识别这段解说词是哪部影视/动漫的哪一集）
// ============================================================

/// 把多行解说词拼接成送识别的文本，控制长度防止提示词过大。
fn join_identify_text(lines: &[String]) -> String {
  let mut text = String::new();
  for ln in lines {
    let s = ln.trim();
    if s.is_empty() {
      continue;
    }
    if !text.is_empty() {
      text.push('\n');
    }
    text.push_str(s);
    if text.chars().count() > 6000 {
      break;
    }
  }
  text.trim().to_string()
}

/// 根据解说内容识别可能属于哪部影视/动漫及其季/集。
/// 两阶段识别（先定作品，再在作品范围内定季/集，收窄范围提升准确率）：
///   阶段 1：只判断作品名称与类型（不猜季/集）；
///   阶段 2：把阶段 1 的作品名作为限定上下文，让模型只回答该作品的季/集与该集剧情。
/// 复用服务器 AI 配置（llm 优先，缺配置时回退 translate），逐条返回结构化结果。
/// 返回: { found, type, title, season, episode, breakdown, evidence, confidence, raw }
#[tauri::command]
pub async fn copywriting_identify_source(lines: Vec<String>) -> Result<Value, String> {
  let text = join_identify_text(&lines);
  if text.is_empty() {
    return Err("解说词为空，无法识别出处".to_string());
  }

  let creds = AI_REWRITE.credentials().await?;
  let mut cfg = creds.llm.clone();
  if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
    cfg = creds.translate.clone();
  }
  if cfg.base_url.trim().is_empty() || cfg.api_key.trim().is_empty() {
    return Err("未配置 AI 模型，请先在「AI 洗稿 → 接口设置」里补全接口地址与密钥".to_string());
  }

  // ---------- 阶段 1：识别作品 ----------
  let sys_prompt1 = "你是一位资深影视/动漫解说内容分析师。用户会给你一段某个影视/动漫的解说口播文案（可能是剪辑的、语序被打乱的片段）。
请只根据其中的角色名、地名、设定、台词、剧情线索，判断它最可能出自哪部影视或动漫作品。这一步只需要判断作品名称和类型，不要猜测季数和集数。
如果判断出作品，请给出该作品的官方中文译名（若为外语作品可同时给出常见中文译名），以及一句话说明判断依据。
只输出一个 JSON 对象，字段如下（不要输出除 JSON 外的任何文字）：
{
  \"found\": true 或 false,      // 是否有把握判断出作品，完全没有把握才 false
  \"type\": \"movie\" 或 \"tv\" 或 \"anime\" 或 \"unknown\",  // 作品类型
  \"title\": \"作品名称（官方中文译名优先）\",  // 无法确定时填空字符串
  \"aliases\": \"该作品的其他常见译名/原名/别名，多个用顿号分隔，没有填空字符串\",
  \"evidence\": \"一句话说明你依据什么线索判断\",  // 简短，中文
  \"confidence\": 数字            // 0 到 1 的置信度
}";

  let user_content1 = format!(
    "请识别以下解说词最可能出自哪部影视或动漫作品（这一步不要猜季/集）：\n\n{}",
    text
  );

  let (raw1, _usage1) = llm_chat(&cfg, sys_prompt1, &user_content1).await?;
  let v1 = extract_json(&raw1).unwrap_or_else(|| json!({ "found": false }));

  let title = v1
    .get("title")
    .and_then(|x| x.as_str())
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
  let aliases = v1
    .get("aliases")
    .and_then(|x| x.as_str())
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
  let found = v1
    .get("found")
    .and_then(|x| x.as_bool())
    .or_else(|| v1.get("found").and_then(|x| x.as_u64()).map(|n| n != 0))
    .unwrap_or(!title.is_empty());
  let stype = v1
    .get("type")
    .and_then(|x| x.as_str())
    .map(|s| s.trim().to_string())
    .unwrap_or_else(|| "unknown".to_string());
  let evidence = v1
    .get("evidence")
    .and_then(|x| x.as_str())
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
  let confidence = v1
    .get("confidence")
    .and_then(|x| x.as_f64())
    .unwrap_or(if found { 0.5 } else { 0.0 });

  // 阶段 1 没识别出作品 → 直接返回，不进入阶段 2
  if !found || title.is_empty() {
    return Ok(json!({
      "found": false,
      "type": stype,
      "title": title,
      "aliases": aliases,
      "season": 0,
      "episode": 0,
      "breakdown": "",
      "evidence": evidence,
      "confidence": confidence,
      "raw": raw1,
    }));
  }

  // ---------- 阶段 2：在作品范围内定位季/集 ----------
  let alias_note = if aliases.is_empty() {
    String::new()
  } else {
    format!("（别名：{}）", aliases)
  };
  let sys_prompt2 = "你是一位资深影视/动漫剧集考据师。已知某段解说词出自下面指定的作品，你的唯一任务是判断这段解说词对应该作品的哪一季、哪一集（若为单季作品或剧场版/电影，季数填 1、集数按该季顺序填；电影填季 0 集 0）。
请结合解说词中的剧情细节、角色状态、场景线索，与该作品的实际剧集内容对照，给出最可能的季数、集数，并概括该集的核心剧情段落。
只输出一个 JSON 对象，字段如下（不要输出除 JSON 外的任何文字）：
{
  \"season\": 数字,              // 季数；电影/剧场版填 0
  \"episode\": 数字,             // 集数/话数；电影/剧场版填 0
  \"breakdown\": \"该集核心剧情段落概括（40字内）\",
  \"evidence\": \"一句话说明你依据什么剧情线索定位到这一集\",  // 简短，中文
  \"confidence\": 数字            // 0 到 1 的置信度，完全无法定位时 season/episode 填 0
}";

  let user_content2 = format!(
    "解说词出自作品：{}{}\n\n请判断以下解说词对应该作品的哪一季哪一集：\n\n{}",
    title, alias_note, text
  );

  let (raw2, _usage2) = llm_chat(&cfg, sys_prompt2, &user_content2).await?;
  let v2 = extract_json(&raw2).unwrap_or_else(|| json!({}));

  let season = v2.get("season").and_then(|x| x.as_u64()).unwrap_or(0);
  let episode = v2.get("episode").and_then(|x| x.as_u64()).unwrap_or(0);
  let breakdown = v2
    .get("breakdown")
    .and_then(|x| x.as_str())
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
  let evidence2 = v2
    .get("evidence")
    .and_then(|x| x.as_str())
    .map(|s| s.trim().to_string())
    .unwrap_or_default();
  let confidence2 = v2
    .get("confidence")
    .and_then(|x| x.as_f64())
    .unwrap_or(if episode > 0 { 0.5 } else { 0.0 });

  Ok(json!({
    "found": found,
    "type": stype,
    "title": title,
    "aliases": aliases,
    "season": season,
    "episode": episode,
    "breakdown": breakdown,
    "evidence": if evidence2.is_empty() { evidence.clone() } else { evidence2 },
    "confidence": confidence2,
    "raw": json!({ "stage1": raw1, "stage2": raw2 }).to_string(),
  }))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn per_sentence_cues() {
    let cues = split_cues_per_sentence(
      "He painted it. No hesitation!\nWhat happened next? He sold 3.5 copies anyway",
    );
    assert_eq!(cues.len(), 4);
    assert_eq!(cues[0], "He painted it.");
    assert_eq!(cues[2], "What happened next?");
    assert_eq!(cues[3], "He sold 3.5 copies anyway");
    let zh = split_cues_per_sentence("你敢信吗？全校最凶的霸王，突然一见钟情！");
    assert_eq!(zh.len(), 2);
  }

  #[test]
  fn chinese_detection() {
    assert!(is_chinese_text("你敢信吗？全校最凶的霸王，突然一见钟情！"));
    assert!(is_chinese_text(
      "今天我们聊聊 TikTok 的 CDN 加速，带宽 100Mbps。"
    ));
    // 英文为主、只夹一两个汉字 → 仍按英文处理，需要翻译
    assert!(!is_chinese_text(
      "He painted it. No hesitation! What happened next?"
    ));
    assert!(!is_chinese_text("I really love 你"));
    // 纯数字/标点不算任何一种语言
    assert!(!is_chinese_text("12345... !!!"));
  }

  #[test]
  fn extract_plain_object() {
    let v = extract_json(r#"{"a":1}"#).unwrap();
    assert_eq!(v.get("a").unwrap().as_i64(), Some(1));
  }

  #[test]
  fn episode_hint_from_title() {
    assert_eq!(extract_episode_hint("Spongebob S3E12 full story"), 12);
    assert_eq!(extract_episode_hint("Doraemon EP45 讲解"), 45);
    assert_eq!(extract_episode_hint("Episode 5 was insane"), 5);
    assert_eq!(extract_episode_hint("哆啦A梦 第12集 解说"), 12);
    assert_eq!(extract_episode_hint("海贼王 第1024话"), 1024);
    assert_eq!(extract_episode_hint("蜡笔小新 第二十三集"), 23);
    assert_eq!(extract_episode_hint("火影 105集 精彩片段"), 105);
    assert_eq!(extract_episode_hint("哆啦A梦第十二话"), 12);
    // 没有线索时为 0
    assert_eq!(extract_episode_hint("Before he was even born..."), 0);
    assert_eq!(
      extract_episode_hint("This cartoon will ruin your childhood"),
      0
    );
    assert_eq!(extract_episode_hint(""), 0);
  }

  #[test]
  fn chinese_number_to_int() {
    assert_eq!(cn_num_to_int("十二"), 12);
    assert_eq!(cn_num_to_int("二十三"), 23);
    assert_eq!(cn_num_to_int("一百零五"), 105);
    assert_eq!(cn_num_to_int("两百"), 200);
    assert_eq!(cn_num_to_int("九"), 9);
    assert_eq!(cn_num_to_int("abc"), 0);
  }

  #[test]
  fn platform_inferred_from_url() {
    assert_eq!(
      infer_platform_from_url("https://www.youtube.com/shorts/jFmOE3Dl-CQ"),
      "youtube"
    );
    assert_eq!(
      infer_platform_from_url("https://youtu.be/jFmOE3Dl-CQ"),
      "youtube"
    );
    assert_eq!(
      infer_platform_from_url("https://www.tiktok.com/@user/video/123"),
      "tiktok"
    );
    assert_eq!(
      infer_platform_from_url("https://v.douyin.com/iabc123/"),
      "douyin"
    );
    assert_eq!(infer_platform_from_url("D:\\videos\\movie.mp4"), "");
  }

  #[test]
  fn extract_fenced_object() {
    let raw = "```json\n{\"title\":\"x\",\"body\":[\"a\",\"b\"]}\n```";
    let v = extract_json(raw).unwrap();
    assert_eq!(v.get("title").unwrap().as_str(), Some("x"));
    assert_eq!(v.get("body").unwrap().as_array().unwrap().len(), 2);
  }

  #[test]
  fn extract_fenced_with_trailing_prose() {
    let raw = "好的，结果如下：\n```json\n{\"score\":88}\n```\n希望对你有帮助。";
    let v = extract_json(raw).unwrap();
    assert_eq!(v.get("score").unwrap().as_i64(), Some(88));
  }

  #[test]
  fn extract_truncated_fenced_object() {
    // 模拟被 max_tokens 截断：围栏未闭合、字符串/数组/对象都没收尾
    let raw = "```json\n{\"title\":\"标题\",\"hook\":\"开场\",\"body\":[\"第一段\",\"第二段";
    let v = extract_json(raw).unwrap();
    assert_eq!(v.get("title").unwrap().as_str(), Some("标题"));
    assert_eq!(v.get("body").unwrap().as_array().unwrap().len(), 2);
  }

  #[test]
  fn extract_truncated_dangling_key() {
    // 截断在“只有键、没有值”的位置，应丢弃该键并闭合
    let v = extract_json("{\"title\":\"标题\",\"cta\":").unwrap();
    assert_eq!(v.get("title").unwrap().as_str(), Some("标题"));
    assert!(v.get("cta").is_none());
  }

  #[test]
  fn extract_bare_newline_in_string() {
    // 字符串内含裸换行（严格 JSON 非法）应被自动转义
    let v = extract_json("{\"body\":[\"第一行\n第二行\"]}").unwrap();
    let body = v.get("body").unwrap().as_array().unwrap();
    assert_eq!(body.len(), 1);
    assert!(body[0].as_str().unwrap().contains("第二行"));
  }

  #[test]
  fn extract_rejects_non_json() {
    assert!(extract_json("这是一段纯文本，没有任何 JSON").is_none());
  }

  #[test]
  fn api_config_json_roundtrip() {
    // 服务器 ai_config_get 下发的形状（proxy.type 带改名、snake_case 字段）
    let v = json!({
        "asr": {
            "provider": "openai_compatible",
            "base_url": "https://api.siliconflow.cn/v1",
            "api_key": "sk-asr",
            "model": "SenseVoice",
            "proxy": { "host": "1.2.3.4:8080", "type": "http", "user": "", "pass": "" }
        },
        "llm": {
            "provider": "anthropic",
            "base_url": "https://api.anthropic.com",
            "api_key": "sk-ant",
            "model": "claude-x",
            "proxy": { "host": "5.6.7.8:1080", "type": "socks5", "user": "u", "pass": "p" }
        },
        "translate": {
            "provider": "openai_compatible",
            "base_url": "",
            "api_key": "",
            "model": "",
            "proxy": { "host": "1.2.3.4:8080", "type": "http", "user": "", "pass": "" }
        }
    });
    let cfg: AiApiConfig = serde_json::from_value(v).unwrap();
    assert_eq!(cfg.llm.provider, "anthropic");
    assert_eq!(cfg.llm.proxy.kind, "socks5");
    assert_eq!(cfg.llm.proxy.host, "5.6.7.8:1080");
    assert_eq!(cfg.asr.proxy.host, "1.2.3.4:8080");
    // 保存时的序列化形状能原样读回
    let back: AiApiConfig = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
    assert_eq!(back.llm.api_key, "sk-ant");
    // 缺省字段反序列化不报错
    let empty: AiApiConfig = serde_json::from_value(json!({})).unwrap();
    assert!(empty.llm.base_url.is_empty());
    assert!(empty.llm.proxy.host.is_empty());
  }

  #[test]
  fn classify_proxy_empty_host_is_direct() {
    assert_eq!(
      classify_proxy(&AiProxyConfig::default()),
      ProxyTarget::Direct
    );
    assert_eq!(
      classify_proxy(&AiProxyConfig {
        host: "   ".to_string(),
        kind: "socks5".to_string(),
        ..Default::default()
      }),
      ProxyTarget::Direct
    );
  }

  #[test]
  fn classify_proxy_plain_schemes() {
    let socks = AiProxyConfig {
      host: "1.2.3.4:1080".to_string(),
      kind: "socks5".to_string(),
      user: "u".to_string(),
      pass: "p".to_string(),
    };
    assert_eq!(
      classify_proxy(&socks),
      ProxyTarget::Plain {
        url: "socks5://u:p@1.2.3.4:1080".to_string()
      }
    );
    let http = AiProxyConfig {
      host: "proxy.example.com:8080".to_string(),
      kind: "HTTPS".to_string(),
      ..Default::default()
    };
    assert_eq!(
      classify_proxy(&http),
      ProxyTarget::Plain {
        url: "http://proxy.example.com:8080".to_string()
      }
    );
  }

  #[test]
  fn classify_proxy_tunnel_protocols_use_xray() {
    // kind 指明高级协议：host 补全成 URI
    let by_kind = AiProxyConfig {
      host: "example.com:443".to_string(),
      kind: "VLESS".to_string(),
      ..Default::default()
    };
    assert_eq!(
      classify_proxy(&by_kind),
      ProxyTarget::Xray {
        uri: "vless://example.com:443".to_string()
      }
    );
    // host 自带完整 URI（代理中心保存的形态）
    let uri = "vless://uuid@example.com:443?security=reality&type=tcp#AI线路";
    let by_uri = AiProxyConfig {
      host: uri.to_string(),
      kind: String::new(),
      ..Default::default()
    };
    assert_eq!(
      classify_proxy(&by_uri),
      ProxyTarget::Xray {
        uri: uri.to_string()
      }
    );
    let trojan = AiProxyConfig {
      host: "trojan://pass@example.com:443?sni=a.com".to_string(),
      kind: "trojan".to_string(),
      ..Default::default()
    };
    assert_eq!(
      classify_proxy(&trojan),
      ProxyTarget::Xray {
        uri: "trojan://pass@example.com:443?sni=a.com".to_string()
      }
    );
  }
}

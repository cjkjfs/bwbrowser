//! 被控端主循环：VPS 注册 → relay 连接 → 指令分发 → 推流；另含本地 WS 服务（局域网直连）

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use super::audio_codec as codec;
use super::capture;
use super::encode;
use super::files;
use super::input;
use super::processes;
use super::protocol::{frame_header, frame_header_audio, frame_header_h264, ClientCommand};
use super::vps;
use super::{hostname, os_name, AgentStatus, RemoteAgentConfig};
use crate::cloud_domain::RELAY_URL;

/// 统一的结构化错误（前端 translateBackendError 解析）
fn structured(code: &str, detail: impl Into<String>) -> String {
  json!({ "code": code, "params": { "detail": detail.into() } }).to_string()
}

/// 把结构化错误渲染成一行可读日志（code + detail），避免日志里出现转义 JSON
fn describe(err: &str) -> String {
  match serde_json::from_str::<serde_json::Value>(err) {
    Ok(v) => {
      let code = v.get("code").and_then(|c| c.as_str()).unwrap_or("UNKNOWN");
      match v
        .get("params")
        .and_then(|p| p.get("detail"))
        .and_then(|d| d.as_str())
      {
        Some(detail) => format!("{code}: {detail}"),
        None => code.to_string(),
      }
    }
    Err(_) => err.to_string(),
  }
}

fn set_status(status: &Arc<Mutex<AgentStatus>>, f: impl FnOnce(&mut AgentStatus)) {
  if let Ok(mut st) = status.lock() {
    f(&mut st);
  }
}

/// select 分支用：无进行中的下载时永久挂起，不占用分支
async fn recv_download(rx: &mut Option<tokio::sync::mpsc::Receiver<String>>) -> Option<String> {
  match rx.as_mut() {
    Some(rx) => rx.recv().await,
    None => std::future::pending().await,
  }
}

/// 单连接会话状态（指令处理 + 推流参数）
struct SessionCtx {
  password: String,
  authed: bool,
  control_mode: String,
  quality: u8,
  fps: u8,
  scale: f32,
  /// 当前捕获的显示器索引（Windows 恒为 0 = 整块虚拟屏幕）
  monitor: usize,
  streaming: bool,
  upload: Option<files::Upload>,
  upload_error: Option<String>,
  /// 上一帧原始像素：静止帧检测（与当前帧逐字节相同则不推流，桌面场景可省 80% 带宽）
  prev_bgra: Option<Vec<u8>>,
  /// 上次真正发送帧的时刻（fps 节流，静止时不占用窗口）
  last_sent: Option<Instant>,
  /// 上次截屏检查时刻（静止画面下把截屏检查降到 ~7Hz，省 CPU）
  last_poll: Option<Instant>,
  /// H264 编码可用（失败一次即永久回退 JPEG，避免刷错误）
  h264_ok: bool,
  /// 下一帧强制 IDR（viewer 新接入/重新开始推流）
  force_key: bool,
  /// 累计成功发送的帧数（排障：区分「没进推流」还是「推了但 viewer 渲染不出」）
  frames_sent: u64,
  /// 声音传输开关（viewer set_audio 下发）。开启时 audio 为 Some，
  /// 采集线程持续产出 Opus 包，select 分支取走发送。
  audio: Option<super::audio::AudioCapture>,
}

impl SessionCtx {
  fn new(cfg: &RemoteAgentConfig) -> Self {
    Self {
      password: cfg.password.clone(),
      authed: false,
      control_mode: "full".to_string(),
      quality: cfg.quality,
      fps: cfg.fps,
      scale: cfg.scale,
      monitor: 0,
      streaming: false,
      upload: None,
      upload_error: None,
      prev_bgra: None,
      last_sent: None,
      last_poll: None,
      h264_ok: true,
      force_key: true,
      frames_sent: 0,
      audio: None,
    }
  }

  /// 声音传输开关。开启：启动 WASAPI loopback 采集线程（设备异常只记日志，
  /// audio 保持 None，不影响画面推流）；关闭：drop 采集会话，线程随之退出。
  fn set_audio(&mut self, enabled: bool) {
    if enabled {
      if self.audio.is_some() {
        return;
      }
      match super::audio::AudioCapture::start() {
        Ok(cap) => {
          crate::remote_agent::log_remote_file("声音传输开启（WASAPI loopback + Opus 32k）");
          self.audio = Some(cap);
        }
        Err(e) => {
          crate::remote_agent::log_remote_file(&format!("声音传输启动失败: {e}"));
        }
      }
    } else if self.audio.take().is_some() {
      crate::remote_agent::log_remote_file("声音传输关闭");
    }
  }

  /// 画面参数（质量/帧率/缩放/显示器）变化后旧帧缓存失效，下一帧必须重发
  fn invalidate_frame(&mut self) {
    self.prev_bgra = None;
  }

  /// 处理一条指令，返回要回复的 JSON 文本列表
  fn handle(&mut self, cmd: &ClientCommand) -> Vec<String> {
    let mut replies = Vec::new();
    match cmd {
      ClientCommand::Auth { password } => {
        if *password == self.password {
          self.authed = true;
          crate::remote_agent::log_remote_file("鉴权通过（auth_ok）");
          let (sw, sh) = capture::screen_size();
          let displays: Vec<serde_json::Value> = (0..capture::display_count())
            .filter_map(|i| capture::display_info(i).map(|d| (i, d)))
            .map(|(i, d)| json!({"index": i, "width": d.width, "height": d.height}))
            .collect();
          // 排障：确认被控端到底上报了几个屏（镜像/合盖时 active 列表只有 1 个）
          crate::remote_agent::log_remote_file(&format!(
            "viewer 鉴权通过，上报显示器 {} 个: {}",
            displays.len(),
            displays
              .iter()
              .map(|d| { format!("{}({}x{})", d["index"], d["width"], d["height"]) })
              .collect::<Vec<_>>()
              .join(", ")
          ));
          replies.push(
            json!({
              "type": "auth_ok",
              "screen_width": sw,
              "screen_height": sh,
              "fps": self.fps,
              "quality": self.quality,
              "scale": self.scale,
              "hostname": hostname(),
              "os": os_name(),
              "displays": displays,
            })
            .to_string(),
          );
        } else {
          // viewer 密码不符会立刻收到 auth_fail 并断开，表现为「接入后 1~2 秒秒断」；
          // 此前无任何日志，无法判断 viewer 到底连上了没有。
          crate::remote_agent::log_remote(&format!(
            "用户 {} viewer 密码校验失败，拒绝连接",
            crate::remote_agent::current_user()
          ));
          replies.push(json!({"type": "auth_fail", "message": "Wrong password"}).to_string());
        }
      }
      ClientCommand::Heartbeat => {
        replies.push(json!({"type": "heartbeat_ack"}).to_string());
      }
      ClientCommand::StartStream => {
        if !self.authed {
          replies.push(json!({"type": "error", "message": "Auth required"}).to_string());
        } else {
          self.streaming = true;
          crate::remote_agent::log_remote_file("StartStream: 推流开启(force_key)");
          // viewer 新接入必须立刻见到首帧，即使画面与上次会话结束时相同
          self.invalidate_frame();
          self.force_key = true;
        }
      }
      ClientCommand::StopStream => {
        self.streaming = false;
      }
      // viewer 解码漂移时请求立即刷 IDR：下个 tick_push 出的就是关键帧
      ClientCommand::RequestKeyframe => {
        self.force_key = true;
      }
      // viewer 不支持 WebCodecs：本会话永久回退 JPEG，否则推的 H264 全被丢弃，
      // viewer 卡在"正在连接"、10 秒后 TCP 缓冲灌满报 10053 断连
      ClientCommand::DisableH264 => {
        if self.h264_ok {
          self.h264_ok = false;
          self.invalidate_frame();
          self.force_key = true;
          crate::remote_agent::log_remote_file(
            "viewer 不支持 WebCodecs，本会话回退 JPEG（disable_h264）",
          );
        }
      }
      // 远程推送应用更新（远程管理「推送更新」按钮，2026-12-03）：
      // 先回执让主控端立即得知已触发，后台任务再走 检查→下载→安装→重启；
      // 重启期间本机会短暂离线，恢复后即新版本
      ClientCommand::AppUpdate => {
        if !self.authed {
          replies.push(json!({"type": "error", "message": "Auth required"}).to_string());
        } else {
          replies.push(
            json!({
              "type": "app_update_accepted",
              "current_version": crate::app_auto_updater::AppAutoUpdater::get_current_version(),
            })
            .to_string(),
          );
          crate::app_auto_updater::spawn_remote_update();
          crate::remote_agent::log_remote(&format!(
            "用户 {} 远程推送应用更新，后台开始检查安装",
            crate::remote_agent::current_user()
          ));
        }
      }
      ClientCommand::SetQuality { quality } => {
        self.quality = (*quality).clamp(10, 100);
        self.invalidate_frame();
      }
      ClientCommand::SetFps { fps } => {
        self.fps = (*fps).clamp(5, 60);
      }
      ClientCommand::SetScale { scale } => {
        self.scale = (*scale).clamp(0.25, 1.0);
        self.invalidate_frame();
      }
      ClientCommand::SetMode { mode } => {
        self.control_mode = mode.clone();
        replies.push(json!({"type": "mode_changed", "mode": mode}).to_string());
      }
      ClientCommand::SetMonitor { monitor } => {
        if !self.authed {
          replies.push(json!({"type": "error", "message": "Auth required"}).to_string());
        } else {
          let count = capture::display_count();
          let m = if count == 0 {
            0
          } else {
            (*monitor).clamp(0, count as i32 - 1) as usize
          };
          if self.monitor != m {
            self.monitor = m;
            // 分辨率随切屏变化，旧帧缓存长度不再匹配
            self.invalidate_frame();
            // H264：两屏分辨率相同时编码器不会因尺寸重建，不强制 IDR 就会
            // 继续输出参考旧屏内容的 P 帧，viewer 切屏后画面纹丝不动
            // （要等 IntraFramePeriod 的下一个周期才有 IDR，最长约 8 秒）。
            self.force_key = true;
          }
          match capture::display_info(m) {
            Some(d) => {
              input::set_active_display(d.origin_x, d.origin_y, d.scale);
              replies.push(
                json!({
                  "type": "monitor_changed",
                  "monitor": m,
                  "width": d.width,
                  "height": d.height
                })
                .to_string(),
              );
            }
            None => {
              replies.push(json!({"type": "monitor_changed", "monitor": m}).to_string());
            }
          }
        }
      }
      // 声音传输开关：需要鉴权（防未授权连接偷听被控端声音）
      ClientCommand::SetAudio { enabled } => {
        if !self.authed {
          replies.push(json!({"type": "error", "message": "Auth required"}).to_string());
        } else {
          self.set_audio(*enabled);
          replies.push(
            json!({
              "type": "audio_state",
              "enabled": enabled,
              // 被控端采集可能启动失败（无输出设备/非 Windows），如实回给 viewer
              "active": self.audio.is_some()
            })
            .to_string(),
          );
        }
      }
      ClientCommand::MouseMoveRelative { dx, dy } => {
        if self.control_mode != "view" {
          input::mouse_move_relative(*dx, *dy);
        }
      }
      ClientCommand::MouseMove { x, y } => {
        if self.control_mode != "view" {
          input::mouse_move(*x, *y);
        }
      }
      ClientCommand::MouseDown { button } => {
        if self.control_mode != "view" {
          input::mouse_button(button.as_deref().unwrap_or("left"), true);
        }
      }
      ClientCommand::MouseUp { button } => {
        if self.control_mode != "view" {
          input::mouse_button(button.as_deref().unwrap_or("left"), false);
        }
      }
      ClientCommand::MouseClick { button } => {
        if self.control_mode != "view" {
          let b = button.as_deref().unwrap_or("left");
          input::mouse_button(b, true);
          input::mouse_button(b, false);
        }
      }
      ClientCommand::MouseScroll { dy, .. } => {
        if self.control_mode != "view" {
          input::mouse_scroll(*dy);
        }
      }
      ClientCommand::KeyDown { key } => {
        if self.control_mode != "view" {
          input::key_event(key, true);
        }
      }
      ClientCommand::KeyUp { key } => {
        if self.control_mode != "view" {
          input::key_event(key, false);
        }
      }
      ClientCommand::TypeText { text } => {
        if self.control_mode != "view" {
          input::type_text(text);
        }
      }
      ClientCommand::GetCursorPos => {
        let (x, y) = input::cursor_pos();
        replies.push(json!({"type": "cursor_pos", "x": x, "y": y}).to_string());
      }
      ClientCommand::FileList { path } => {
        if self.authed {
          replies.push(files::list(path));
        }
      }
      ClientCommand::FileDownload { .. } => {
        // 下载需要流式发送多条消息，由上层异步处理（见 relay/local 循环），此处不处理
      }
      ClientCommand::FileUploadStart { path, name, size } => {
        if self.authed {
          match files::begin_upload(path, name, *size) {
            Ok(u) => {
              self.upload = Some(u);
              self.upload_error = None;
              replies.push(json!({"type": "file_upload_ready", "success": true}).to_string());
            }
            Err(e) => {
              self.upload = None;
              self.upload_error = Some(e.clone());
              replies.push(
                json!({"type": "file_upload_ready", "success": false, "message": e}).to_string(),
              );
            }
          }
        }
      }
      ClientCommand::FileUploadChunk { data } => {
        // 起始失败后 upload 为空，后续分块直接忽略，等 file_upload_end 统一报错
        if let Some(u) = self.upload.as_mut() {
          match files::write_chunk(u, data) {
            Ok(progress) => replies.push(progress),
            Err(e) => {
              self.upload = None;
              self.upload_error = Some(e.clone());
              replies.push(
                json!({"type": "file_upload_result", "success": false, "message": e}).to_string(),
              );
            }
          }
        }
      }
      ClientCommand::FileUploadEnd => match self.upload.take() {
        Some(u) => replies.push(files::finish_upload(u)),
        None => {
          let msg = self
            .upload_error
            .take()
            .unwrap_or_else(|| "没有进行中的上传".to_string());
          replies.push(
            json!({"type": "file_upload_result", "success": false, "message": msg}).to_string(),
          );
        }
      },
      ClientCommand::FileMkdir { path, name } => {
        if self.authed {
          replies.push(files::make_dir(path, name));
        }
      }
      ClientCommand::FileRename { path, new_name } => {
        if self.authed {
          replies.push(files::rename(path, new_name));
        }
      }
      ClientCommand::FileDelete { path } => {
        if self.authed {
          replies.push(files::remove(path));
        }
      }
      // 远程任务管理器：进程列表 + 结束进程
      ClientCommand::TaskList => {
        if self.authed {
          crate::remote_agent::log_remote_file("远程任务管理器：查看进程列表");
          replies.push(processes::task_list());
        }
      }
      ClientCommand::TaskKill { pid, tree } => {
        if self.authed {
          replies.push(processes::task_kill(*pid, *tree));
        }
      }
    }
    replies
  }
}

/// 一次截屏编码的结果。画面与上帧相同时 changed=false（JPEG 为空，
/// 不缩放不编码），bgra 为 None 表示复用调用方已有的帧缓存。
struct CapturedFrame {
  w: u32,
  h: u32,
  jpeg: Vec<u8>,
  changed: bool,
  bgra: Option<Vec<u8>>,
}

/// 阻塞线程里截屏 + 编码一帧。光标合成进像素里，光标移动会体现为变化。
fn capture_jpeg_blocking(
  quality: u8,
  scale: f32,
  monitor: usize,
  prev: Option<Vec<u8>>,
  skip_jpeg: bool,
) -> Result<CapturedFrame, String> {
  let frame = capture::capture_screen_monitor(monitor)?;
  let changed = prev.as_deref() != Some(frame.bgra.as_slice());
  if !changed {
    // 画面没变：原样归还帧缓存，不缩放不编码
    return Ok(CapturedFrame {
      w: frame.w,
      h: frame.h,
      jpeg: Vec::new(),
      changed: false,
      bgra: prev,
    });
  }
  // H264 模式跳过 JPEG 编码（省一整次全分辨率 CPU 压缩，H264 用不到它）
  let (tw, th, jpeg) = if skip_jpeg {
    (frame.w, frame.h, Vec::new())
  } else {
    encode::bgra_to_jpeg(&frame.bgra, frame.w, frame.h, quality, scale)?
  };
  Ok(CapturedFrame {
    w: tw,
    h: th,
    jpeg,
    changed: true,
    bgra: Some(frame.bgra),
  })
}

/// 音频包推送：取走采集线程所有已就绪的 Opus 包，逐个按 AUDI 帧头打包发送。
/// 返回 false 表示发送失败（viewer 已不可达），调用方应停音频/断连处理。
async fn push_audio<S, M>(sink: &mut S, ctx: &mut SessionCtx) -> bool
where
  S: futures_util::Sink<M> + Unpin,
  M: From<Vec<u8>>,
{
  loop {
    let pkt = {
      let cap = match ctx.audio.as_mut() {
        Some(c) => c,
        None => return true,
      };
      match cap.try_recv() {
        Some(p) => p,
        None => return true,
      }
    };
    let mut payload = Vec::with_capacity(frame_header_audio(0, 0, 0).len() + pkt.data.len());
    payload.extend_from_slice(&frame_header_audio(
      codec::HEADER_SAMPLE_RATE,
      codec::HEADER_CHANNELS,
      pkt.data.len() as u32,
    ));
    payload.extend_from_slice(&pkt.data);
    if sink.send(payload.into()).await.is_err() {
      ctx.set_audio(false);
      return false;
    }
  }
}

/// 通用帧推送：截屏 → 静止检测 → 降采样 → JPEG → >III 头 + 二进制。
/// 返回是否真的发送了帧（静止画面返回 false，调用方不更新 fps 节流窗口）。
async fn push_frame<S, M>(sink: &mut S, ctx: &mut SessionCtx) -> Result<bool, String>
where
  S: futures_util::Sink<M> + Unpin,
  M: From<Vec<u8>>,
  S::Error: std::fmt::Display,
{
  let q = ctx.quality;
  let scale = ctx.scale;
  let scale_for_reencode = scale;
  let monitor = ctx.monitor;
  let prev = ctx.prev_bgra.take();
  let h264 = ctx.h264_ok;
  let mut captured =
    match tokio::task::spawn_blocking(move || capture_jpeg_blocking(q, scale, monitor, prev, h264))
      .await
    {
      Ok(Ok(frame)) => frame,
      Ok(Err(e)) => {
        crate::remote_agent::log_remote_file(&format!("截屏失败 capture_jpeg_blocking: {e}"));
        return Err(structured("REMOTE_DESKTOP_INTERNAL", e));
      }
      Err(e) => {
        return Err(structured(
          "REMOTE_DESKTOP_INTERNAL",
          format!("截屏任务异常: {e}"),
        ))
      }
    };
  let w = captured.w;
  let h = captured.h;
  // H264 需要完整 bgra 原帧；先取出来再决定归属
  let bgra = captured.bgra.take();
  ctx.prev_bgra = bgra.clone();
  if !captured.changed {
    return Ok(false);
  }
  let mut payload = Vec::with_capacity(16 + captured.jpeg.len());
  if ctx.h264_ok {
    // H264 路径：全分辨率 bgra + scale 在阻塞线程里重编码（尺寸变化自动重建编码器）
    match bgra.as_deref() {
      Some(b) if b.len() == (w * h * 4) as usize => {
        let fb = ctx.force_key;
        ctx.force_key = false;
        let b = b.to_vec();
        match tokio::task::spawn_blocking(move || {
          encode::encode_h264(&b, w, h, scale_for_reencode, fb)
        })
        .await
        {
          Ok(Ok((tw, th, bitstream))) if !bitstream.is_empty() => {
            payload.extend_from_slice(&frame_header_h264(tw, th, bitstream.len() as u32));
            payload.extend_from_slice(&bitstream);
            sink
              .send(payload.into())
              .await
              .map_err(|e| structured("REMOTE_DESKTOP_UNREACHABLE", format!("帧发送失败: {e}")))?;
            return Ok(true);
          }
          Ok(Err(e)) => {
            ctx.h264_ok = false;
            log::warn!("H264 编码失败，本次及后续回退 JPEG: {e}");
          }
          Ok(Ok(_)) => {
            // 空流（延迟帧等）：不发
            return Ok(false);
          }
          Err(e) => {
            return Err(structured(
              "REMOTE_DESKTOP_INTERNAL",
              format!("H264 编码任务异常: {e}"),
            ))
          }
        }
      }
      _ => {
        // H264 需要完整 bgra；拿不到就回退 JPEG
        ctx.h264_ok = false;
      }
    }
  }
  payload.extend_from_slice(&frame_header(w, h, captured.jpeg.len() as u32));
  payload.extend_from_slice(&captured.jpeg);
  sink
    .send(payload.into())
    .await
    .map_err(|e| structured("REMOTE_DESKTOP_UNREACHABLE", format!("帧发送失败: {e}")))?;
  Ok(true)
}

/// ticker 分支共用：fps 节流 + 静止降频后推送一帧
async fn tick_push<S, M>(sink: &mut S, ctx: &mut SessionCtx) -> Result<(), String>
where
  S: futures_util::Sink<M> + Unpin,
  M: From<Vec<u8>>,
  S::Error: std::fmt::Display,
{
  let now = Instant::now();
  let fps_gap = Duration::from_millis((1000 / ctx.fps.max(1) as u64).max(10));
  if ctx
    .last_sent
    .is_some_and(|t| now.duration_since(t) < fps_gap)
  {
    return Ok(());
  }
  // 静止画面下把截屏检查降到 ~7Hz：既省 CPU，又保证画面一变就在 150ms 内出帧
  if ctx
    .last_poll
    .is_some_and(|t| now.duration_since(t) < Duration::from_millis(150))
  {
    return Ok(());
  }
  ctx.last_poll = Some(now);
  if push_frame(sink, ctx).await? {
    ctx.last_sent = Some(now);
    ctx.frames_sent = ctx.frames_sent.saturating_add(1);
    // 每 ~180 帧（约 6 秒@30fps）记一次，确认推流在持续产出画面
    if ctx.frames_sent % 180 == 0 {
      crate::remote_agent::log_remote_file(&format!("推流正常，已累计发送 {} 帧", ctx.frames_sent));
    }
  }
  Ok(())
}

/// ==================== relay 主循环（重试直到 stop） ====================
pub async fn run_agent_loop(
  mut cfg: RemoteAgentConfig,
  creds: (String, String),
  stop: Arc<AtomicBool>,
  status: Arc<Mutex<AgentStatus>>,
) {
  // 后台心跳：保持云端在线状态，直到 stop（server.py heartbeat 线程等价物）
  // 失败此前被完全吞掉：心跳一断，云端列表就把这台机器标成离线，
  // 而本地毫无痕迹。只在状态翻转时记一行，避免每 30 秒刷屏。
  // uuid 从 status 里取：身份冲突换发新 uuid 后，心跳跟着新身份走，
  // 旧条目不再续心跳，云端列表会在超时后把它标离线，避免「幽灵双份」。
  //
  // ⚠️ 心跳必须跟随 relay WS 的真实在线状态（relay_connected）：
  // WS 断开重连/连不上期间如果照发 HTTP 心跳，云端列表会一直显示「在线」，
  // 但 viewer 连 relay 实际收到 Target offline —— 即「显示在线却连不上」。
  // 规则：WS 在线 → 正常心跳；WS 不在线且此前在线过 → 立即 unregister（云端
  // 置 offline，秒级生效，不等 60 秒 sweep）并停发心跳，恢复后自动续上。
  let hb = {
    let stop = stop.clone();
    let status = status.clone();
    tokio::spawn(async move {
      let mut healthy = true;
      let mut ever_online = false;
      let mut system = sysinfo::System::new_all();
      system.refresh_all();
      while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_secs(30)).await;
        if stop.load(Ordering::SeqCst) {
          break;
        }
        let (uuid, relay_up) = status
          .lock()
          .map(|s| (s.uuid.clone(), s.relay_connected))
          .unwrap_or_default();
        if uuid.is_empty() {
          continue;
        }
        if !relay_up {
          // WS 不在线：若此前上报过在线，立即让云端下线（unregister=置 offline）
          if ever_online {
            ever_online = false;
            if let Err(e) = vps::unregister(&uuid).await {
              crate::remote_agent::log_remote(&format!(
                "用户 {} 云端下线通知失败（等待 60s sweep 兜底）: {}",
                crate::remote_agent::current_user(),
                describe(&e)
              ));
            } else {
              crate::remote_agent::log_remote(&format!(
                "用户 {} relay 已断开，云端设备标记下线",
                crate::remote_agent::current_user()
              ));
            }
          }
          continue;
        }
        let hardware = crate::remote_agent::hardware::snapshot_with_system(&mut system);
        let hardware = serde_json::to_string(&hardware).unwrap_or_else(|_| "{}".to_string());
        match vps::heartbeat(&uuid, &hardware).await {
          Ok(()) => {
            ever_online = true;
            if !healthy {
              crate::remote_agent::log_remote(&format!(
                "用户 {} VPS 心跳恢复",
                crate::remote_agent::current_user()
              ));
              healthy = true;
            }
          }
          Err(e) => {
            if healthy {
              crate::remote_agent::log_remote(&format!(
                "用户 {} VPS 心跳失败: {}",
                crate::remote_agent::current_user(),
                describe(&e)
              ));
              healthy = false;
            }
          }
        }
      }
      // stop 置位（用户关闭被控端/退出应用）：退出前最后通知一次云端下线，
      // 否则条目要等 60 秒 sweep 才变灰，期间显示「在线」但已无法连接。
      if ever_online {
        let uuid = status.lock().map(|s| s.uuid.clone()).unwrap_or_default();
        if !uuid.is_empty() {
          let _ = vps::unregister(&uuid).await;
        }
      }
    })
  };

  let mut permission_denied = false;
  // 身份策略（2026-11-26 定稿）：同机一个 ID、换机增加不顶替。
  // - uuid 是每台机器固定生成的（存本地配置），跨机天然不同 ID，各自独立
  //   注册互不影响（换机增加）。
  // - 同机双开/重连：relay 服务端同 uuid 新连接一律踢旧放新（code=4002
  //   "Replaced"）。被顶实例识别 4002 后「让位」：不再立即重连（避免互踢
  //   风暴），转入 120 秒长退避试探；HTTP 心跳继续发，云端条目保持 online，
  //   viewer 由接管实例的 WS 服务 —— 对外仍是一台机器。接管实例退出后，
  //   让位实例下次试探自动接管回来自愈。
  // - 不再换发新 uuid（旧逻辑会造成同机云端显示两份 + 幽灵旧条目）。
  let mut backoff_secs: u64;
  while !stop.load(Ordering::SeqCst) && !permission_denied {
    let outcome = agent_cycle(&mut cfg, &creds, &stop, &status).await;
    match outcome {
      Err(e) => {
        set_status(&status, |s| {
          s.last_error = Some(e.clone());
          s.vps_registered = false;
          s.relay_connected = false;
        });
        // 云端权限被撤：不要再重试刷服务端，直接整体停止，
        // 由权限守护任务在权限恢复时重新拉起
        if crate::remote_agent::error_code(&e).as_deref() == Some("NO_REMOTE_PERMISSION") {
          crate::remote_agent::log_remote(&format!(
            "用户 {} 远程桌面被拒绝（users.php 权限组未开通），被控端下线",
            crate::remote_agent::current_user()
          ));
          permission_denied = true;
          continue;
        }
        // 服务端 4002 = 本实例被同机另一实例顶替（同 uuid 踢旧放新）
        if e.contains("code=4002") || e.contains("Replaced by new connection") {
          // 让位：心跳照发维持云端条目 online（viewer 由接管实例服务），
          // 120 秒后试探重连，接管实例退出则自动接管回来。
          set_status(&status, |s| s.relay_connected = true);
          crate::remote_agent::log_remote(&format!(
            "用户 {} 本机另一实例已接管远程被控端，本实例让位（120 秒后试探，接管实例退出则自动接管）",
            crate::remote_agent::current_user()
          ));
          backoff_secs = 120;
        } else {
          backoff_secs = 10;
          // 其余失败（服务端关闭连接、保活超时、网络中断）此前完全静默，
          // 掉线无从排查；记一条带原因的日志，和上面的重连配对即可还原时间线。
          crate::remote_agent::log_remote(&format!(
            "用户 {} relay 断开（{}），10 秒后重连",
            creds.0,
            describe(&e)
          ));
        }
      }
      Ok(()) => {
        backoff_secs = 10;
      }
    }
    let waited = std::time::Instant::now() + Duration::from_secs(backoff_secs);
    while std::time::Instant::now() < waited {
      if stop.load(Ordering::SeqCst) {
        break;
      }
      tokio::time::sleep(Duration::from_secs(2)).await;
    }
  }
  hb.abort();
  if permission_denied {
    let _ = crate::remote_agent::stop_agent().await;
  }
}

async fn agent_cycle(
  cfg: &mut RemoteAgentConfig,
  creds: &(String, String),
  stop: &Arc<AtomicBool>,
  status: &Arc<Mutex<AgentStatus>>,
) -> Result<(), String> {
  // 1. client_login（云端校验 allow_remote_desktop 权限）
  let identity = vps::client_login().await.inspect_err(|e| {
    set_status(status, |s| s.last_error = Some(e.clone()));
    crate::remote_agent::log_remote(&format!("client_login 失败: {}", e));
  })?;
  let _ = creds;
  set_status(status, |s| s.vps_registered = false);

  // 2. register
  let os_info = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
  vps::register(
    &cfg.uuid,
    &hostname(),
    &os_info,
    env!("CARGO_PKG_VERSION"),
    &vps::local_ips_json(),
    &crate::remote_agent::hardware::snapshot_json(),
    "",
    cfg.port,
    &cfg.password,
    &identity,
  )
  .await?;
  set_status(status, |s| s.vps_registered = true);

  // 3. relay 连接
  let mut url = url::Url::parse(RELAY_URL).map_err(|e| e.to_string())?;
  url
    .query_pairs_mut()
    .append_pair("role", "client")
    .append_pair("uuid", &cfg.uuid)
    .append_pair("hostname", &hostname());

  let (ws, _) = tokio_tungstenite::connect_async(url.as_str())
    .await
    .map_err(|e| structured("REMOTE_DESKTOP_UNREACHABLE", format!("relay 连接失败: {e}")))?;
  crate::remote_agent::log_remote_file(&format!("relay 连接成功 uuid={}（等待 viewer）", cfg.uuid));
  crate::remote_agent::log_remote(&format!(
    "用户 {} relay 连接成功 uuid={}（等待 viewer）",
    creds.0, cfg.uuid
  ));
  set_status(status, |s| {
    s.relay_connected = true;
    s.last_error = None;
  });

  let (mut writer, mut reader) = ws.split();
  let mut ctx = SessionCtx::new(cfg);
  let mut ticker = tokio::time::interval(Duration::from_millis(1000 / 30));
  // 音频包发送节奏：20ms 一帧，与 Opus 帧大小匹配；channel 满丢包可接受
  let mut audio_tick = tokio::time::interval(Duration::from_millis(20));
  // viewer 断开后本端不发任何数据，nginx/中间设备会因空闲超时断开，
  // 且断连信号经常丢失（TCP 半开），reader 永远等不到报错，形成"在线但连不上"的僵尸连接。
  // 定期发心跳保活，超过 40 秒收不到任何回应即判定连接已死并重连。
  let mut keepalive = tokio::time::interval(Duration::from_secs(10));
  // 保活判定用墙上时钟而非单调钟：单调钟在系统休眠期间不前进（macOS/Linux 尤甚），
  // 只靠它会漏掉「休眠期间 TCP 半开、唤醒后连接已死」的僵尸连接 —— 表现为被控端
  // 一直显示在线但 viewer 永远连不上，且不自愈。墙上时钟包含休眠时长，唤醒即判定重连。
  let mut last_alive = std::time::SystemTime::now();
  // 文件下载走 channel 异步生产，主循环在下面的分支里转发。若直接 await 整个文件，
  // 主循环会被钉住读不到服务端 Ping（Python websockets 默认 20s ping_timeout），
  // 大文件传到一半连接就被服务端判死。viewer 逐文件串行下载，故同时只保留一个会话。
  let mut download_rx: Option<tokio::sync::mpsc::Receiver<String>> = None;

  loop {
    tokio::select! {
      msg = reader.next() => {
        // 任何一条收到的消息（服务端 Ping、heartbeat_ack、viewer 指令）都证明连接是活的，
        // 统一在此刷新墙上时钟，供保活分支判断是否已成僵尸连接。
        if matches!(msg, Some(Ok(_))) {
          last_alive = std::time::SystemTime::now();
        }
        match msg {
          Some(Ok(Message::Text(text))) => {
            if let Ok(cmd) = serde_json::from_str::<ClientCommand>(&text) {
              match &cmd {
                // 下载是「start + N 个分块 + end」的流式发送，交给独立任务生产、主循环转发，
                // 避免在 handle 里同步读整个文件而卡住推流/保活
                ClientCommand::FileDownload { path } if ctx.authed => {
                  if download_rx.is_none() {
                    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
                    let path = path.clone();
                    tokio::spawn(async move {
                      let _ = files::produce_download(&path, tx).await;
                    });
                    download_rx = Some(rx);
                  }
                }
                _ => {
                  let replies = ctx.handle(&cmd);
                  let cmd_type = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
                    .unwrap_or_else(|| "?".to_string());
                  crate::remote_agent::log_remote_file(&format!(
                    "relay: 收到指令 {cmd_type} -> {} 条回复",
                    replies.len()
                  ));
                  for reply in replies {
                    if writer.send(Message::Text(reply.into())).await.is_err() {
                      break;
                    }
                  }
                }
              }
            } else if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
              // 未知类型消息（如 viewer_connected 通知），仅记录
              if v.get("type").and_then(|t| t.as_str()) == Some("viewer_connected") {
                set_status(status, |s| s.viewers = s.viewers.saturating_add(1));
                let n = status.lock().unwrap().viewers;
                crate::remote_agent::log_remote(&format!(
                  "用户 {} viewer 接入（当前 {} 个）",
                  creds.0, n
                ));
              } else if v.get("type").and_then(|t| t.as_str()) == Some("viewer_disconnected") {
                // viewer 断开后停止推流，避免继续 30FPS 截屏+编码空烧 CPU；
                // 下一个 viewer 接入时会重新发送 StartStream 恢复推流
                ctx.streaming = false;
                // 声音传输同样停止：采集线程随 set_audio(false) 退出
                ctx.set_audio(false);
                set_status(status, |s| s.viewers = s.viewers.saturating_sub(1));
                let n = status.lock().unwrap().viewers;
                crate::remote_agent::log_remote(&format!(
                  "用户 {} viewer 断开（当前 {} 个）",
                  creds.0, n
                ));
              }
            }
          }
          Some(Ok(Message::Binary(_))) => {}
          Some(Ok(Message::Pong(_))) => {}
          Some(Ok(Message::Close(frame))) => {
            // 服务端主动关闭（空闲回收、重启、踢下线、双活拒绝 4003）：此前落进下面的
            // 通配分支被静默忽略，要等下一次 reader 轮询才发现，这里直接判定为断线
            // 并交给外层重连。code 写进错误串供外层区分处理（4003=身份冲突→换新身份）。
            // 无 close frame 时用 RFC6455 的 1005（No Status Received）占位。
            let (code, reason) = frame
              .as_ref()
              .map(|f| (f.code, f.reason.to_string()))
              .unwrap_or((
                tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Iana(1005),
                String::new(),
              ));
            return Err(structured(
              "REMOTE_DESKTOP_UNREACHABLE",
              format!("relay 服务端关闭连接: code={code} reason={reason}"),
            ));
          }
          Some(Ok(_)) => {}
          Some(Err(e)) => {
            return Err(structured("REMOTE_DESKTOP_UNREACHABLE", format!("relay 接收错误: {e}")));
          }
          None => {
            return Err(structured("REMOTE_DESKTOP_UNREACHABLE", "relay 连接已关闭"));
          }
        }
      }
      chunk = recv_download(&mut download_rx) => {
        match chunk {
          Some(text) => {
            if writer.send(Message::Text(text.into())).await.is_err() {
              // 连接已不可用：丢弃接收端，生产任务随 tx 发送失败自然结束
              download_rx = None;
            }
          }
          None => download_rx = None,
        }
      }
      _ = ticker.tick() => {
        if ctx.streaming {
          if let Err(e) = tick_push(&mut writer, &mut ctx).await {
            // 发送失败说明 viewer 端已不可达：停流避免空烧 CPU，等重连后 viewer 重新 StartStream。
            // 此前静默处理，推流失败时日志里毫无痕迹，viewer 秒断无从排查。
            ctx.streaming = false;
            crate::remote_agent::log_remote(&format!(
              "用户 {} 推流失败: {}",
              creds.0,
              describe(&e)
            ));
            set_status(status, |s| s.last_error = Some(e));
            tokio::time::sleep(Duration::from_millis(500)).await;
          }
        }
      }
      _ = audio_tick.tick() => {
        if ctx.audio.is_some() && !push_audio(&mut writer, &mut ctx).await {
          // 音频发送失败 = viewer 已不可达：整条连接判定为死，交给外层重连
          return Err(structured(
            "REMOTE_DESKTOP_UNREACHABLE",
            "音频帧发送失败，连接已断开",
          ));
        }
      }
      _ = keepalive.tick() => {
        // 墙上时钟倒退（NTP 校时）时 elapsed() 报 Err，视为未超时，避免误判掉线
        let stalled = last_alive
          .elapsed()
          .map(|d| d > Duration::from_secs(40))
          .unwrap_or(false);
        if stalled {
          return Err(structured(
            "REMOTE_DESKTOP_UNREACHABLE",
            "relay 保活超时（40 秒无任何回应），判定连接已死",
          ));
        }
        // relay_server.py 的在线判定只认应用层 {"type":"heartbeat"} 文本（它据此刷新 last_seen），
        // WebSocket Ping 只在协议层被自动 Pong、不刷新 last_seen：只发 Ping 会在
        // HEARTBEAT_TIMEOUT(120s) 后被服务端从 clients 表里摘掉 —— 本端仍显示已连接，
        // 但 viewer 一律收到 "Target offline"。两者都发，既保 TCP 又刷新服务端在线状态。
        if writer
          .send(Message::Text(json!({"type": "heartbeat"}).to_string().into()))
          .await
          .is_err()
        {
          return Err(structured(
            "REMOTE_DESKTOP_UNREACHABLE",
            "relay 心跳发送失败，连接已断开",
          ));
        }
        if writer.send(Message::Ping(Default::default())).await.is_err() {
          return Err(structured(
            "REMOTE_DESKTOP_UNREACHABLE",
            "relay 保活发送失败，连接已断开",
          ));
        }
      }
    }
    if stop.load(Ordering::SeqCst) {
      break;
    }
  }

  set_status(status, |s| {
    s.relay_connected = false;
    s.viewers = 0;
  });
  Ok(())
}

/// ==================== 本地 WS 服务（局域网直连，axum） ====================
pub async fn run_local_server(
  cfg: RemoteAgentConfig,
  stop: Arc<AtomicBool>,
  status: Arc<Mutex<AgentStatus>>,
) {
  let (port, fps, quality, scale) = (cfg.port, cfg.fps, cfg.quality, cfg.scale);
  let app = axum::Router::new()
    .route(
      "/ws",
      axum::routing::get({
        let cfg = cfg.clone();
        let stop = stop.clone();
        let status = status.clone();
        move |ws: axum::extract::ws::WebSocketUpgrade| {
          let cfg = cfg.clone();
          let stop = stop.clone();
          let status = status.clone();
          async move { ws.on_upgrade(move |socket| local_session(socket, cfg, stop, status)) }
        }
      }),
    )
    // 局域网发现：控制端扫网段时打这个端点，免密，只暴露主机名/系统/分辨率/端口
    .route(
      "/discover",
      axum::routing::get(move || async move {
        let (w, h) = capture::screen_size();
        axum::Json(json!({
          "online": true,
          "name": hostname(),
          "os": os_name(),
          "width": w,
          "height": h,
          "port": port,
        }))
      }),
    )
    .route(
      "/info",
      axum::routing::get(move || async move {
        let (w, h) = capture::screen_size();
        axum::Json(json!({
          "width": w,
          "height": h,
          "fps": fps,
          "quality": quality,
          "scale": scale,
          "name": hostname(),
          "os": os_name(),
        }))
      }),
    )
    // 被控端自带 viewer：局域网内浏览器打开 http://<ip>:<port>/ 就能直接控制
    .route("/", axum::routing::get(handle_viewer_index))
    .route("/client.js", axum::routing::get(handle_viewer_js));

  // 监听所有网卡，局域网内的 viewer 才能直连（优先局域网）。只绑回环会让局域网
  // 直连必然失败、全部回落到公网中继，内网文件传输也要绕公网。接入仍需 auth 密码。
  let listener = match tokio::net::TcpListener::bind(("0.0.0.0", cfg.port)).await {
    Ok(l) => {
      crate::remote_agent::log_remote_file(&format!(
        "本地 WS 服务已监听 0.0.0.0:{}（局域网直连入口）",
        cfg.port
      ));
      l
    }
    Err(e) => {
      let err = structured(
        "REMOTE_DESKTOP_UNREACHABLE",
        format!("本地服务启动失败: {e}"),
      );
      set_status(&status, |s| s.last_error = Some(err.clone()));
      crate::remote_agent::log_remote(&format!("本地服务启动失败: {e}"));
      return;
    }
  };

  // 阻塞直到 stop（graceful shutdown 收尾）
  let _ = axum::serve(listener, app)
    .with_graceful_shutdown(async move {
      while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(300)).await;
      }
    })
    .await;
}

async fn local_session(
  mut ws: axum::extract::ws::WebSocket,
  cfg: RemoteAgentConfig,
  stop: Arc<AtomicBool>,
  status: Arc<Mutex<AgentStatus>>,
) {
  use axum::extract::ws::Message as WsMsg;

  let mut ctx = SessionCtx::new(&cfg);
  let mut ticker = tokio::time::interval(Duration::from_millis(1000 / 30));
  // 音频包发送节奏：与 relay 路径一致（20ms 一帧）
  let mut audio_tick = tokio::time::interval(Duration::from_millis(20));
  let mut download_rx: Option<tokio::sync::mpsc::Receiver<String>> = None;
  crate::remote_agent::log_remote_file("local_session: 新连接建立");
  set_status(&status, |s| s.viewers = s.viewers.saturating_add(1));

  loop {
    tokio::select! {
      msg = ws.recv() => {
        match msg {
          Some(Ok(WsMsg::Text(text))) => {
            if let Ok(cmd) = serde_json::from_str::<ClientCommand>(&text) {
              match &cmd {
                ClientCommand::FileDownload { path } if ctx.authed => {
                  if download_rx.is_none() {
                    let (tx, rx) = tokio::sync::mpsc::channel::<String>(64);
                    let path = path.clone();
                    tokio::spawn(async move {
                      let _ = files::produce_download(&path, tx).await;
                    });
                    download_rx = Some(rx);
                  }
                }
                _ => {
                  let replies = ctx.handle(&cmd);
                  // 看不到指令进没进、回没回，就没法判断是 viewer 没连上还是被控端没处理。
                  // 指令本身含敏感字段（auth 密码），只记类型不记内容。
                  let cmd_type = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
                    .unwrap_or_else(|| "?".to_string());
                  crate::remote_agent::log_remote_file(&format!(
                    "local_session: 收到指令 {cmd_type} -> {} 条回复",
                    replies.len()
                  ));
                  for reply in replies {
                    if ws.send(WsMsg::Text(reply.into())).await.is_err() {
                      break;
                    }
                  }
                }
              }
            }
          }
          Some(Ok(WsMsg::Close(_))) => {
            crate::remote_agent::log_remote_file(&format!(
              "local_session: 连接关闭，streaming={}",
              ctx.streaming
            ));
            break;
          }
          Some(Err(e)) => {
            crate::remote_agent::log_remote_file(&format!("local_session: 接收错误: {e}"));
            break;
          }
          None => {
            crate::remote_agent::log_remote_file("local_session: 连接结束(None)");
            break;
          }
          _ => {}
        }
      }
      chunk = recv_download(&mut download_rx) => {
        match chunk {
          Some(text) => {
            if ws.send(WsMsg::Text(text.into())).await.is_err() {
              download_rx = None;
            }
          }
          None => download_rx = None,
        }
      }
      _ = ticker.tick() => {
        if ctx.streaming {
          if let Err(e) = tick_push(&mut ws, &mut ctx).await {
            // 截屏失败：向前端报告具体错误，同时写状态+日志，避免 viewer 无限 loading
            crate::remote_agent::log_remote_file(&format!(
              "local_session: 推流失败: {}",
              e
            ));
            let err_msg = format!("{{\"type\":\"capture_error\",\"message\":\"{}\"}}", e.replace('"', "\\\""));
            let _ = ws.send(WsMsg::Text(err_msg.into())).await;
            set_status(&status, |s| s.last_error = Some(e.clone()));
            crate::remote_agent::log_remote(&format!("viewer 截屏失败: {}", e));
            tokio::time::sleep(Duration::from_millis(500)).await;
          }
        }
      }
      _ = audio_tick.tick() => {
        if ctx.audio.is_some() && !push_audio(&mut ws, &mut ctx).await {
          // 连接已不可用：结束会话（ctx drop 停采集线程）
          break;
        }
      }
    }
    if stop.load(Ordering::SeqCst) {
      break;
    }
  }
  set_status(&status, |s| s.viewers = s.viewers.saturating_sub(1));
  crate::remote_agent::log_remote_file("local_session: 退出");
}

/// viewer 资源随二进制一起更新，禁止浏览器缓存：旧 client.js 被缓存后，
/// 新模式（如「文件传输」）不生效，仍显示旧版界面的「仅查看」。
const VIEWER_NO_STORE: &str = "no-store, no-cache, must-revalidate";

/// 被控端内置 viewer 首页：局域网内浏览器直接打开 `http://<ip>:<port>/` 即可控制。
/// 资源用 include_str! 编进二进制，不依赖安装目录里的静态文件。
async fn handle_viewer_index() -> impl axum::response::IntoResponse {
  (
    [(axum::http::header::CACHE_CONTROL, VIEWER_NO_STORE)],
    axum::response::Html(include_str!("web/index.html")),
  )
}

/// viewer 前端脚本
async fn handle_viewer_js() -> impl axum::response::IntoResponse {
  (
    [
      (
        axum::http::header::CONTENT_TYPE,
        "application/javascript; charset=utf-8",
      ),
      (axum::http::header::CACHE_CONTROL, VIEWER_NO_STORE),
    ],
    include_str!("web/client.js"),
  )
}

#[cfg(test)]
mod tests {
  use super::*;

  fn ctx(authed: bool) -> SessionCtx {
    let mut c = SessionCtx::new(&RemoteAgentConfig::default());
    c.authed = authed;
    c
  }

  /// file_list 必须回复 file_list_result —— viewer 5 秒收不到就显示
  /// 「服务器未响应文件列表请求」，这正是此前的故障现象。
  #[test]
  fn file_list_replies_with_result() {
    let cmd: ClientCommand = serde_json::from_str(r#"{"type":"file_list","path":""}"#).unwrap();
    let replies = ctx(true).handle(&cmd);
    assert_eq!(replies.len(), 1);
    let v: serde_json::Value = serde_json::from_str(&replies[0]).unwrap();
    assert_eq!(v["type"], "file_list_result");
    assert_eq!(v["success"], true);
    assert!(v["entries"].is_array());
  }

  #[test]
  fn file_list_silent_before_auth() {
    let cmd: ClientCommand = serde_json::from_str(r#"{"type":"file_list","path":""}"#).unwrap();
    assert!(ctx(false).handle(&cmd).is_empty());
  }
}

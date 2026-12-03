//! 被控端协议：viewer → 被控端的 JSON 指令 + 视频帧打包（与 server.py 兼容）

use serde::Deserialize;

/// viewer 下发的指令（JSON，type 字段为 snake_case，与 server.py 一致）
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientCommand {
  Auth {
    password: String,
  },
  StartStream,
  StopStream,
  /// viewer 解码漂移/花屏时请求立即刷新关键帧（IDR），不必等下个周期。
  /// 本地 WS 无 TCP 中间件的持连保活，P 帧一丢参考链就断，需要能主动拉干净帧。
  RequestKeyframe,
  /// viewer 不支持 WebCodecs（或解码器建不起来），要求本会话回退 JPEG。
  DisableH264,
  SetQuality {
    quality: u8,
  },
  SetFps {
    fps: u8,
  },
  SetScale {
    scale: f32,
  },
  SetMode {
    mode: String,
  },
  SetMonitor {
    monitor: i32,
  },
  /// 声音传输开关（viewer 端「声音」按钮下发）。开启后被控端启动 WASAPI
  /// loopback 采集 + Opus 编码，以 AUDI 二进制帧发送；关闭即停止采集。
  SetAudio {
    enabled: bool,
  },
  MouseMoveRelative {
    dx: i32,
    dy: i32,
  },
  MouseMove {
    x: i32,
    y: i32,
  },
  MouseDown {
    button: Option<String>,
  },
  MouseUp {
    button: Option<String>,
  },
  MouseClick {
    button: Option<String>,
  },
  MouseScroll {
    dy: i32,
  },
  KeyDown {
    key: String,
  },
  KeyUp {
    key: String,
  },
  TypeText {
    text: String,
  },
  Heartbeat,
  GetCursorPos,
  // 文件传输（remote_app.php 的文件管理面板）
  FileList {
    path: String,
  },
  FileDownload {
    path: String,
  },
  FileUploadStart {
    path: String,
    name: String,
    size: u64,
  },
  FileUploadChunk {
    data: String,
  },
  FileUploadEnd,
  // 文件管理面板的目录/文件操作
  FileMkdir {
    path: String,
    name: String,
  },
  FileRename {
    path: String,
    new_name: String,
  },
  FileDelete {
    path: String,
  },
  // 远程任务管理器（2026-11-26）：进程列表 + 结束进程
  TaskList,
  TaskKill {
    pid: u32,
    /// 结束进程树（taskkill /T 连子进程）；缺省 false=仅本进程。
    /// 2026-12-03 加：任务管理器右键菜单区分「结束进程 / 结束进程树」
    #[serde(default)]
    tree: bool,
  },
  /// 远程推送应用更新（远程管理「推送更新」按钮下发，2026-12-03）：
  /// 被控端收下后回 app_update_accepted，后台立即检查 VPS 新版 →
  /// 有则静默下载安装并自动重启（更新期间该机器短暂离线）。
  /// 旧版被控端不认识本指令会静默忽略（反序列化失败丢弃该条消息）。
  AppUpdate,
}

/// 大端 >III 帧头（宽、高、JPEG 长度），与 server.py `struct.pack(">III", ...)` 一致
pub fn frame_header(w: u32, h: u32, len: u32) -> [u8; 12] {
  let mut b = [0u8; 12];
  b[0..4].copy_from_slice(&w.to_be_bytes());
  b[4..8].copy_from_slice(&h.to_be_bytes());
  b[8..12].copy_from_slice(&len.to_be_bytes());
  b
}

/// H264 帧魔数（紧跟在 12 字节头后）：viewer 以此区分 JPEG（无 tag）与 H264
pub const H264_TAG: u32 = 0x4832_3634; // "H264"

/// 音频帧 20 字节头：>III 头 + "AUDI" tag + 4 字节预留。
/// w = 采样率(48000)、h = 声道数(1)、len = Opus 包长；预留字段当前恒 0。
pub const AUDIO_TAG: u32 = 0x4155_4449; // "AUDI"

pub fn frame_header_audio(sample_rate: u32, channels: u16, len: u32) -> [u8; 20] {
  let mut b = [0u8; 20];
  b[0..4].copy_from_slice(&sample_rate.to_be_bytes());
  b[4..8].copy_from_slice(&(channels as u32).to_be_bytes());
  b[8..12].copy_from_slice(&len.to_be_bytes());
  b[12..16].copy_from_slice(&AUDIO_TAG.to_be_bytes());
  // b[16..20] 恒 0（预留）
  b
}

/// H264 帧 16 字节头：>III 头 + "H264" tag。JPEG 帧维持 12 字节头不变。
pub fn frame_header_h264(w: u32, h: u32, len: u32) -> [u8; 16] {
  let mut b = [0u8; 16];
  b[0..12].copy_from_slice(&frame_header(w, h, len));
  b[12..16].copy_from_slice(&H264_TAG.to_be_bytes());
  b
}

#[cfg(test)]
mod tests {
  use super::ClientCommand;

  /// remote_app.php 会下发的每一种指令都必须能反序列化：未知变体会让整条消息
  /// 解析失败被静默丢弃（file_list 曾因此超时），故用测试锁住协议覆盖。
  #[test]
  fn every_viewer_command_deserializes() {
    let samples = [
      r#"{"type":"auth","password":"x"}"#,
      r#"{"type":"start_stream"}"#,
      r#"{"type":"stop_stream"}"#,
      r#"{"type":"request_keyframe"}"#,
      r#"{"type":"disable_h264"}"#,
      r#"{"type":"set_quality","quality":65}"#,
      r#"{"type":"set_fps","fps":30}"#,
      r#"{"type":"set_scale","scale":1.0}"#,
      r#"{"type":"set_mode","mode":"full"}"#,
      r#"{"type":"set_monitor","monitor":1}"#,
      r#"{"type":"set_audio","enabled":true}"#,
      r#"{"type":"mouse_move","x":1,"y":2}"#,
      r#"{"type":"mouse_move_relative","dx":1,"dy":2}"#,
      r#"{"type":"mouse_down","button":"left"}"#,
      r#"{"type":"mouse_up","button":"left"}"#,
      r#"{"type":"mouse_click","button":"left"}"#,
      r#"{"type":"mouse_scroll","dx":0,"dy":-1}"#,
      r#"{"type":"key_down","key":"a"}"#,
      r#"{"type":"key_up","key":"a"}"#,
      r#"{"type":"type_text","text":"hi"}"#,
      r#"{"type":"heartbeat"}"#,
      r#"{"type":"get_cursor_pos"}"#,
      r#"{"type":"file_list","path":""}"#,
      r#"{"type":"file_download","path":"/tmp/a"}"#,
      r#"{"type":"file_upload_start","path":"/tmp","name":"a","size":1}"#,
      r#"{"type":"file_upload_chunk","data":"AAAA"}"#,
      r#"{"type":"file_upload_end"}"#,
      r#"{"type":"file_mkdir","path":"/tmp","name":"a"}"#,
      r#"{"type":"file_rename","path":"/tmp/a","new_name":"b"}"#,
      r#"{"type":"file_delete","path":"/tmp/a"}"#,
      r#"{"type":"task_list"}"#,
      r#"{"type":"task_kill","pid":123}"#,
      r#"{"type":"task_kill","pid":123,"tree":true}"#,
      r#"{"type":"app_update"}"#,
    ];
    for s in samples {
      assert!(
        serde_json::from_str::<ClientCommand>(s).is_ok(),
        "viewer 指令无法反序列化: {s}"
      );
    }
  }
}

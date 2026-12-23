//! 账号浏览器「再次点击启动」时，把已经运行的浏览器主窗口弹出到前台。
//!
//! 已启动的账号再次点击启动时不能起第二个内核（会撞 user-data-dir 锁），
//! 后端直接返回已运行；但用户期望的是「把那个窗口弹出来」。这里做 best-effort：
//! 找到该 profile 已运行的浏览器进程 → 枚举其顶层主窗口 → 最小化则还原、
//! 再置前激活。找不到进程或窗口时返回 false，不影响调用方按原逻辑返回。

use crate::profile::types::BrowserProfile;

/// 把 `profile` 对应的已运行浏览器主窗口还原并置前。返回是否成功激活了窗口。
pub async fn focus_running_browser_window(profile: &BrowserProfile) -> bool {
  let Some(pid) = resolve_running_browser_pid(profile).await else {
    log::info!(
      "focus_running_browser_window: profile '{}' ({}) 未找到运行中的浏览器进程",
      profile.name,
      profile.id
    );
    return false;
  };
  #[cfg(target_os = "windows")]
  {
    let activated = focus_windows_for_pid(pid);
    log::info!(
      "focus_running_browser_window: profile '{}' pid={pid} activated={activated}",
      profile.name
    );
    activated
  }
  #[cfg(not(target_os = "windows"))]
  {
    let _ = pid;
    log::info!(
      "focus_running_browser_window: 非 Windows 平台暂不置前 (profile '{}' pid={pid})",
      profile.name
    );
    false
  }
}

/// 解析 profile 当前真正在跑的浏览器主进程 PID：先查内核注册表，
/// 再按 profile 数据目录扫描进程（Wayfern），最后回退到 metadata 里记录的 PID。
async fn resolve_running_browser_pid(profile: &BrowserProfile) -> Option<u32> {
  let pm = crate::profile::manager::ProfileManager::instance();
  let profiles_dir = pm.get_profiles_dir();

  // 1. Chromium 内核（含 wayfern 标签但以默认 Chromium 内核启动的实例）
  let chromium_path = crate::ephemeral_dirs::chromium_profile_data_path(profile, &profiles_dir);
  if let Some(instance) = crate::chromium_manager::ChromiumManager::instance()
    .find_by_profile(&chromium_path.to_string_lossy())
  {
    if crate::proxy_storage::is_process_running(instance.process_id) {
      return Some(instance.process_id);
    }
  }

  // 2. Wayfern 内核：内存实例表 + 进程命令行扫描（GUI 重启后仍能找回）
  if profile.browser == "wayfern" {
    let effective = crate::ephemeral_dirs::get_effective_profile_path(profile, &profiles_dir);
    if let Some(found) = crate::wayfern_manager::WayfernManager::instance()
      .find_wayfern_by_profile(&effective.to_string_lossy())
      .await
    {
      if let Some(pid) = found.processId {
        if crate::proxy_storage::is_process_running(pid) {
          return Some(pid);
        }
      }
    }
  }

  // 3. 兜底：profile 记录的 PID 仍存活
  profile
    .process_id
    .filter(|pid| crate::proxy_storage::is_process_running(*pid))
}

#[cfg(target_os = "windows")]
fn focus_windows_for_pid(pid: u32) -> bool {
  use windows::core::BOOL;
  use windows::Win32::Foundation::{HWND, LPARAM};
  use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId,
    IsWindowVisible, GW_OWNER,
  };

  struct EnumCtx {
    pid: u32,
    windows: Vec<HWND>,
  }

  unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumCtx);
    let mut window_pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, Some(&mut window_pid));
    if window_pid != ctx.pid {
      return BOOL(1);
    }
    // 只看可见、有标题、无 owner 的顶层窗口（跳过 Chromium 的隐藏消息/辅助窗口）
    if !IsWindowVisible(hwnd).as_bool() || GetWindowTextLengthW(hwnd) <= 0 {
      return BOOL(1);
    }
    let owned = GetWindow(hwnd, GW_OWNER)
      .map(|owner| !owner.0.is_null())
      .unwrap_or(false);
    if owned {
      return BOOL(1);
    }
    ctx.windows.push(hwnd);
    BOOL(1)
  }

  let mut ctx = EnumCtx {
    pid,
    windows: Vec::new(),
  };
  let _ = unsafe {
    EnumWindows(
      Some(enum_proc),
      LPARAM(&mut ctx as *mut EnumCtx as isize),
    )
  };
  if ctx.windows.is_empty() {
    return false;
  }

  // 优先 Chromium 系主窗口类名（Chrome_WidgetWin_1）；没有就退回第一个候选
  let main_window = unsafe {
    ctx
      .windows
      .iter()
      .copied()
      .find(|hwnd| {
        let mut buf = [0u16; 64];
        let len = GetClassNameW(*hwnd, &mut buf);
        if len <= 0 {
          return false;
        }
        let class = String::from_utf16_lossy(&buf[..len as usize]);
        class == "Chrome_WidgetWin_1"
      })
      .unwrap_or(ctx.windows[0])
  };

  unsafe { activate_window(main_window) }
}

#[cfg(target_os = "windows")]
unsafe fn activate_window(hwnd: windows::Win32::Foundation::HWND) -> bool {
  use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
  use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SetForegroundWindow,
    SetWindowPos, ShowWindow, SwitchToThisWindow, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE,
    SWP_NOSIZE, SWP_SHOWWINDOW, SW_SHOW, SW_RESTORE,
  };

  // 最小化的先还原；没最小化也显式 SHOW 一次（可能被 hide 到托盘）
  let cmd = if IsIconic(hwnd).as_bool() {
    SW_RESTORE
  } else {
    SW_SHOW
  };
  let _ = ShowWindow(hwnd, cmd);

  // 顶层置顶再取消置顶：绕开 Windows 的前台锁，让窗口确实浮到最前面
  let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
  let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
  let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
  let _ = BringWindowToTop(hwnd);
  let _ = SetForegroundWindow(hwnd);

  if GetForegroundWindow().0 != hwnd.0 {
    // 前台锁拒绝时：临时挂接当前线程与前台/目标线程的输入队列再激活
    let fg = GetForegroundWindow();
    let fg_thread = if fg.0.is_null() {
      0
    } else {
      GetWindowThreadProcessId(fg, None)
    };
    let target_thread = GetWindowThreadProcessId(hwnd, None);
    let cur_thread = GetCurrentThreadId();
    let attach_fg = fg_thread != 0 && fg_thread != cur_thread;
    let attach_target = target_thread != 0 && target_thread != cur_thread;
    if attach_fg {
      let _ = AttachThreadInput(cur_thread, fg_thread, true);
    }
    if attach_target {
      let _ = AttachThreadInput(cur_thread, target_thread, true);
    }
    let _ = BringWindowToTop(hwnd);
    let _ = SetForegroundWindow(hwnd);
    if attach_target {
      let _ = AttachThreadInput(cur_thread, target_thread, false);
    }
    if attach_fg {
      let _ = AttachThreadInput(cur_thread, fg_thread, false);
    }
  }

  if GetForegroundWindow().0 != hwnd.0 {
    // 最后的兜底：老式切换 API，对前台锁不敏感（仍可能被系统限制）
    SwitchToThisWindow(hwnd, true);
  }

  GetForegroundWindow().0 == hwnd.0
}

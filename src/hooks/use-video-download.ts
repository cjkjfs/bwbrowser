import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { showToast } from "@/lib/toast-utils";

export type DownloadStatus =
  | "waiting"
  | "downloading"
  | "paused"
  | "completed"
  | "error"
  | "cancelled";

export interface DownloadTask {
  id: string;
  url: string;
  title: string | null;
  status: DownloadStatus;
  progress: number;
  speed_text: string;
  peak_speed_text: string;
  downloaded: number;
  total: number;
  filename: string | null;
  resolution: string | null;
  error_msg: string | null;
  status_text: string | null;
  started_at: number | null;
  finished_at: number | null;
  thumbnail: string | null;
  /** 本次下载 Cookie 的实际来源（如「账号 3926（本机 profile「xx」）」） */
  cookie_source: string | null;
  /** 本次下载实际走的线路（如「跟随账号 3984 节点：socks5 经本机侧车转发」/「http://1.2.3.4:8080」/「直连」） */
  proxy_route: string | null;
  /** Cookie 提取失败时的操作建议（失败红字下方独立展示，2026-12-16 三层兜底） */
  advice?: string | null;
  /** 下载时的播放量（yt-dlp view_count；平台不提供或旧任务为 undefined/null） */
  view_count?: number | null;
  /** 下载时的点赞数 */
  like_count?: number | null;
  /** 下载时的评论数 */
  comment_count?: number | null;
  /** 视频上传日期（yt-dlp upload_date，YYYYMMDD；平台不提供为 null） */
  upload_date?: string | null;
}

export interface DownloadSettings {
  download_dir: string;
  max_concurrent: number;
  max_height: number;
  /** 失败重试次数（2026-12-16）：任务失败后再重试几次，总尝试 = 1 + 该值，默认 2。 */
  max_retries: number;
  auto_paste_download: boolean;
  cookie_from_browser: boolean;
  cookie_from_system_browser: boolean;
  proxy_id: string | null;
  /** 文件名组件六开关（2026-12-02）：拼接顺序按 filename_order（勾选顺序）。 */
  filename_include_uploader: boolean;
  filename_include_upload_date: boolean;
  filename_include_title: boolean;
  filename_include_video_id: boolean;
  filename_include_view_count: boolean;
  filename_include_platform: boolean;
  /** 组件启用顺序记录（勾选顺序）：值为 uploader/upload_date/title/video_id/view_count/platform。 */
  filename_order: string[];
  /** 同时下载视频封面（与视频同名 jpg，放同一目录）。 */
  download_thumbnail: boolean;
  /** 局域网下载站：开关（开站后局域网同事可通过网页提交下载任务）。 */
  lan_server_enabled: boolean;
  /** 局域网下载站监听端口。 */
  lan_server_port: number;
}

export interface ProxyItem {
  id: string;
  name: string;
  proxy_type: string;
  host: string;
  port: number;
}

export interface ToolStatus {
  yt_dlp: boolean;
  ffmpeg: boolean;
  ffprobe: boolean;
  yt_dlp_path: string | null;
  ffmpeg_path: string | null;
  ffprobe_path: string | null;
  yt_dlp_version: string | null;
  ffmpeg_version: string | null;
  ffprobe_version: string | null;
}

const defaultSettings: DownloadSettings = {
  download_dir: "",
  max_concurrent: 10,
  max_height: 0,
  max_retries: 2,
  auto_paste_download: false,
  cookie_from_browser: true,
  cookie_from_system_browser: true,
  proxy_id: null,
  filename_include_uploader: true,
  filename_include_upload_date: false,
  filename_include_title: true,
  filename_include_video_id: true,
  filename_include_view_count: false,
  filename_include_platform: false,
  filename_order: [],
  download_thumbnail: false,
  lan_server_enabled: false,
  lan_server_port: 10130,
};

/** 单条任务的最新进度快照（节流合并用） */
interface PendingProgressMapEntry {
  progress: number;
  speed_text: string;
  peak_speed_text: string;
  downloaded: number;
  total: number;
  status: DownloadStatus;
}

/** taskId → 最新进度快照（250ms 内高频进度事件的合并缓冲） */
type PendingProgressMap = Map<string, PendingProgressMapEntry>;

export function useVideoDownload() {
  const [tasks, setTasks] = useState<DownloadTask[]>([]);
  const [settings, setSettings] = useState<DownloadSettings>(defaultSettings);
  const [toolStatus, setToolStatus] = useState<ToolStatus | null>(null);
  const [lastCookieTime, setLastCookieTime] = useState<number>(0);
  // 每日 yt-dlp 升级检测：上次检测时间戳（秒），0 = 尚未检测
  const [lastUpdateCheck, setLastUpdateCheck] = useState<number>(0);
  const [proxyList, setProxyList] = useState<ProxyItem[]>([]);
  const [isLoading, setIsLoading] = useState(false);

  /** 保底登录窗口等待登录中（2026-12-16）：窗口弹出后持续横幅提示，
   *  用户点「重试」或对应任务下载成功后清除；不自动消失（循环等待登录）。 */
  const [loginHelper, setLoginHelper] = useState<{
    taskId?: string | null;
    platform?: string;
    startUrl?: string;
  } | null>(null);
  const dismissLoginHelper = useCallback(() => {
    setLoginHelper(null);
    // 点「知道了」= 用户明确关闭提示：同步重置保底登录窗口的 5 分钟去重，
    // 否则去重窗口内点「重试」失败时不会再弹登录窗口（2026-12-16 用户反馈）
    invoke("video_download_reset_login_helper_dedupe").catch(() => {});
  }, []);
  const [isCheckingTools, setIsCheckingTools] = useState(false);
  const unlistenRef = useRef<Array<() => void>>([]);
  // 进度事件节流：yt-dlp 每条进度行都发一次事件，10 个并发下载时每秒几十条，
  // 每条都 setTasks 会把整页 UI 拖死。改为先把最新进度攒进 Map，250ms 合并 flush
  // 一次（只给有更新的 task 换新对象，其余 task 保持原引用，配合 TaskRow 的 memo
  // 让未变化的行完全跳过重渲染）。
  const pendingProgressRef = useRef<PendingProgressMap | null>(null);
  const progressFlushTimerRef = useRef<number | null>(null);

  // 加载任务列表
  const loadTasks = useCallback(async () => {
    try {
      const result = await invoke<DownloadTask[]>("video_download_list_tasks");
      setTasks(result);
    } catch (e) {
      console.error("[video_download] 加载任务失败:", e);
    }
  }, []);

  // 事件驱动的 loadTasks 防抖：task-added/updated/deleted 每次都全量拉列表，
  // 批量粘贴几十条 URL 时会连发几十次 invoke + setTasks，页面刚挂载就叠上
  // 进度事件流，把主线程拖死。300ms 内的多次触发合并成一次。
  const loadTasksTimerRef = useRef<number | null>(null);
  const scheduleLoadTasks = useCallback(() => {
    if (loadTasksTimerRef.current !== null) return;
    loadTasksTimerRef.current = window.setTimeout(() => {
      loadTasksTimerRef.current = null;
      void loadTasks();
    }, 300);
  }, [loadTasks]);

  // 加载设置
  const loadSettings = useCallback(async () => {
    try {
      const result = await invoke<DownloadSettings>(
        "video_download_get_settings",
      );
      // UI 已收敛为仅「Cookie 来源」一个功能：总开关不再暴露。
      // 老用户若把 cookie_from_browser 关过，这里一次性归位为 true，
      // 否则 Cookie 来源（账号/VPS）整条提取链都会被关掉。
      if (!result.cookie_from_browser) {
        const fixed = { ...result, cookie_from_browser: true };
        setSettings(fixed);
        try {
          await invoke("video_download_update_settings", {
            settings: fixed,
          });
        } catch {
          /* 回写失败不影响本次会话使用 */
        }
        return;
      }
      setSettings(result);
    } catch (e) {
      console.error("[video_download] 加载设置失败:", e);
    }
  }, []);

  // 加载最后 cookie 获取时间
  const loadLastCookieTime = useCallback(async () => {
    try {
      const result = await invoke<number>(
        "video_download_get_last_cookie_time",
      );
      setLastCookieTime(result);
    } catch (e) {
      console.error("[video_download] 获取 cookie 时间失败:", e);
    }
  }, []);

  // 加载上次每日 yt-dlp 升级检测时间（更新按钮旁展示）
  const loadLastUpdateCheck = useCallback(async () => {
    try {
      const result = await invoke<number>(
        "video_download_get_last_update_check",
      );
      setLastUpdateCheck(result);
    } catch (e) {
      console.error("[video_download] 获取升级检测时间失败:", e);
    }
  }, []);

  // 加载代理列表：先把公司云端代理同步到本地（公司代理平时不落本地库，
  // 只在代理管理页增删时同步），再读本地列表——保证「下载代理」选择器里
  // 始终能看到公司代理资源。未登录云端 / 网络失败时静默降级为本地已有代理。
  // 返回最新列表：调用方（下载页确认选择时）需要用它做云端 id → 本地 uuid 映射。
  const loadProxies = useCallback(async (): Promise<ProxyItem[]> => {
    try {
      await invoke("bwbrowser_sync_proxies_to_local");
    } catch {
      /* 未登录或网络失败：只用本地已有代理 */
    }
    try {
      const result = await invoke<ProxyItem[]>("video_download_list_proxies");
      setProxyList(result);
      return result;
    } catch (e) {
      console.error("[video_download] 加载代理列表失败:", e);
      return [];
    }
  }, []);

  // 打开目录（在资源管理器中显示）
  const openDir = useCallback(async (path: string) => {
    try {
      await invoke("video_download_open_dir", { path });
    } catch (e) {
      console.error("[video_download] 打开目录失败:", e);
    }
  }, []);

  // 用默认程序打开文件
  const openFile = useCallback(async (path: string) => {
    try {
      await invoke("video_download_open_file", { path });
    } catch (e) {
      console.error("[video_download] 打开文件失败:", e);
    }
  }, []);

  // 打开任务日志文件
  const openTaskLog = useCallback(async (taskId: string) => {
    try {
      const path = await invoke<string>("video_download_get_task_log_path", {
        taskId,
      });
      await invoke("video_download_open_file", { path });
    } catch (e) {
      console.error("[video_download] 打开日志失败:", e);
    }
  }, []);

  // 打开日志目录
  const openLogDir = useCallback(async () => {
    try {
      const path = await invoke<string>("video_download_get_log_dir");
      await invoke("video_download_open_dir", { path });
    } catch (e) {
      console.error("[video_download] 打开日志目录失败:", e);
    }
  }, []);

  // 轻量检查工具文件是否存在（不调版本检测，不阻塞下载流程）
  const toolsExist = useCallback(async () => {
    try {
      return await invoke<boolean>("video_download_tools_exist");
    } catch (e) {
      console.error("[video_download] tools_exist 检查失败:", e);
      return false;
    }
  }, []);

  // 添加下载任务
  const addDownload = useCallback(
    async (url: string): Promise<string | null> => {
      try {
        const id = await invoke<string>("video_download_add", { url });
        await loadTasks();
        return id;
      } catch (e) {
        console.error("[video_download] 添加任务失败:", e);
        return null;
      }
    },
    [loadTasks],
  );

  // 批量添加
  const addBatchDownload = useCallback(
    async (urls: string[]): Promise<string[]> => {
      try {
        const ids = await invoke<string[]>("video_download_add_batch", {
          urls,
        });
        await loadTasks();
        return ids;
      } catch (e) {
        console.error("[video_download] 批量添加失败:", e);
        return [];
      }
    },
    [loadTasks],
  );

  // 取消任务
  const cancelTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke("video_download_cancel", { taskId });
        await loadTasks();
      } catch (e) {
        console.error("[video_download] 取消任务失败:", e);
      }
    },
    [loadTasks],
  );

  // 暂停任务
  const pauseTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke("video_download_pause", { taskId });
        await loadTasks();
      } catch (e) {
        console.error("[video_download] 暂停任务失败:", e);
      }
    },
    [loadTasks],
  );

  // 继续任务
  const resumeTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke("video_download_resume", { taskId });
        await loadTasks();
      } catch (e) {
        console.error("[video_download] 继续任务失败:", e);
      }
    },
    [loadTasks],
  );

  // 重试任务
  const retryTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke("video_download_retry", { taskId });
        await loadTasks();
      } catch (e) {
        console.error("[video_download] 重试任务失败:", e);
      }
    },
    [loadTasks],
  );

  // 删除任务
  const deleteTask = useCallback(
    async (taskId: string) => {
      try {
        await invoke("video_download_delete", { taskId });
        await loadTasks();
      } catch (e) {
        console.error("[video_download] 删除任务失败:", e);
      }
    },
    [loadTasks],
  );

  // 清除已完成任务
  const clearFinished = useCallback(async () => {
    try {
      await invoke("video_download_clear_finished");
      await loadTasks();
    } catch (e) {
      console.error("[video_download] 清除失败:", e);
    }
  }, [loadTasks]);

  // 全部暂停
  const pauseAll = useCallback(async () => {
    try {
      await invoke("video_download_pause_all");
      await loadTasks();
    } catch (e) {
      console.error("[video_download] 全部暂停失败:", e);
    }
  }, [loadTasks]);

  // 全部重试
  const retryAll = useCallback(async () => {
    try {
      await invoke("video_download_retry_all");
      await loadTasks();
    } catch (e) {
      console.error("[video_download] 全部重试失败:", e);
    }
  }, [loadTasks]);

  // 启动等待中的下载（工具就绪后调用）
  const startPending = useCallback(async () => {
    try {
      await invoke("video_download_start_pending");
      await loadTasks();
    } catch (e) {
      console.error("[video_download] 启动等待下载失败:", e);
    }
  }, [loadTasks]);

  // 全部删除
  const deleteAll = useCallback(async () => {
    try {
      await invoke("video_download_delete_all");
      await loadTasks();
    } catch (e) {
      console.error("[video_download] 全部删除失败:", e);
    }
  }, [loadTasks]);

  // 更新设置
  const updateSettings = useCallback(async (newSettings: DownloadSettings) => {
    try {
      await invoke("video_download_update_settings", { settings: newSettings });
      setSettings(newSettings);
    } catch (e) {
      console.error("[video_download] 更新设置失败:", e);
    }
  }, []);

  // 设置 yt-dlp 路径
  const setYtDlpPath = useCallback(async (path: string) => {
    try {
      await invoke("video_download_set_yt_dlp_path", { path });
    } catch (e) {
      console.error("[video_download] 设置 yt-dlp 路径失败:", e);
    }
  }, []);

  // 监听进度事件
  useEffect(() => {
    let cancelled = false;

    const setupListeners = async () => {
      // 任务开始下载
      const unlistenStarted = await listen(
        "video-download:task-started",
        (event) => {
          const taskId = event.payload as string;
          if (cancelled) return;
          setTasks((prev) =>
            prev.map((t) =>
              t.id === taskId
                ? {
                    ...t,
                    status: "downloading" as const,
                    started_at: Date.now() / 1000,
                  }
                : t,
            ),
          );
        },
      );

      // 状态更新（解析阶段反馈）
      const unlistenStatus = await listen("video-download:status", (event) => {
        const payload = event.payload as {
          taskId: string;
          statusText?: string;
          status?: string;
          cookieSource?: string;
          proxyRoute?: string;
          advice?: string;
        };
        if (cancelled) return;
        setTasks((prev) =>
          prev.map((t) =>
            t.id === payload.taskId
              ? {
                  ...t,
                  ...(payload.statusText !== undefined
                    ? { status_text: payload.statusText }
                    : {}),
                  ...(payload.status !== undefined
                    ? { status: payload.status as DownloadStatus }
                    : {}),
                  ...(payload.cookieSource !== undefined
                    ? { cookie_source: payload.cookieSource }
                    : {}),
                  ...(payload.proxyRoute !== undefined
                    ? { proxy_route: payload.proxyRoute }
                    : {}),
                  ...(payload.advice !== undefined
                    ? { advice: payload.advice }
                    : {}),
                }
              : t,
          ),
        );
      });

      // 保底登录窗口已自动打开（2026-12-16 三层兜底第 3 层）：持久横幅 + toast 提醒
      const unlistenLoginWindow = await listen(
        "video-download:login-window-opened",
        (event) => {
          const payload = event.payload as {
            profileName: string;
            startUrl: string;
            platform?: string;
            taskId?: string | null;
          };
          if (cancelled) return;
          setLoginHelper({
            taskId: payload.taskId ?? null,
            platform: payload.platform,
            startUrl: payload.startUrl,
          });
          showToast({
            type: "success",
            title: "已打开登录窗口",
            description: `已在窗口「${payload.profileName}」打开 ${payload.startUrl}，请先在窗口里登录，然后点下载页的「重试」`,
            duration: 8000,
          });
        },
      );

      // 进度更新（高频，节流合并见 pendingProgressRef 注释）
      const unlistenProgress = await listen(
        "video-download:progress",
        (event) => {
          const payload = event.payload as {
            taskId: string;
            progress: number;
            speedText: string;
            peakSpeedText: string;
            downloaded: number;
            total: number;
            status: string;
          };
          if (cancelled) return;
          if (pendingProgressRef.current === null) {
            pendingProgressRef.current = new Map();
          }
          pendingProgressRef.current.set(payload.taskId, {
            progress: payload.progress,
            speed_text: payload.speedText,
            peak_speed_text: payload.peakSpeedText,
            downloaded: payload.downloaded,
            total: payload.total,
            status: payload.status as DownloadStatus,
          });
          if (progressFlushTimerRef.current !== null) return;
          progressFlushTimerRef.current = window.setTimeout(() => {
            progressFlushTimerRef.current = null;
            const pending = pendingProgressRef.current;
            pendingProgressRef.current = new Map();
            if (!pending || pending.size === 0) return;
            setTasks((prev) =>
              prev.map((t) => {
                const p = pending.get(t.id);
                return p ? { ...t, ...p } : t;
              }),
            );
          }, 250);
        },
      );

      // 任务完成
      const unlistenCompleted = await listen(
        "video-download:task-completed",
        (event) => {
          const task = event.payload as DownloadTask;
          if (cancelled) return;
          setTasks((prev) =>
            prev.map((t) => (t.id === task.id ? { ...t, ...task } : t)),
          );
          // 等待登录的目标任务下载成功 → 清掉登录等待横幅
          setLoginHelper((prev) =>
            prev && prev.taskId === task.id && task.status === "completed"
              ? null
              : prev,
          );
        },
      );

      // 任务错误
      const unlistenError = await listen(
        "video-download:task-error",
        (event) => {
          const task = event.payload as DownloadTask;
          if (cancelled) return;
          setTasks((prev) =>
            prev.map((t) => (t.id === task.id ? { ...t, ...task } : t)),
          );
        },
      );

      // 任务添加
      const unlistenAdded = await listen("video-download:task-added", () => {
        if (cancelled) return;
        scheduleLoadTasks();
      });

      // 任务删除
      const unlistenTaskDeleted = await listen(
        "video-download:task-deleted",
        () => {
          if (cancelled) return;
          scheduleLoadTasks();
        },
      );

      // 任务元数据更新（解析到缩略图/标题/清晰度时，实时刷新列表，让预览图及时出现）
      const unlistenTaskUpdated = await listen(
        "video-download:task-updated",
        () => {
          if (cancelled) return;
          scheduleLoadTasks();
        },
      );

      unlistenRef.current = [
        unlistenStarted,
        unlistenProgress,
        unlistenStatus,
        unlistenCompleted,
        unlistenError,
        unlistenAdded,
        unlistenTaskDeleted,
        unlistenTaskUpdated,
        unlistenLoginWindow,
      ];
    };

    setupListeners();

    return () => {
      cancelled = true;
      unlistenRef.current.forEach((fn) => fn());
      unlistenRef.current = [];
      if (progressFlushTimerRef.current !== null) {
        window.clearTimeout(progressFlushTimerRef.current);
        progressFlushTimerRef.current = null;
      }
      if (loadTasksTimerRef.current !== null) {
        window.clearTimeout(loadTasksTimerRef.current);
        loadTasksTimerRef.current = null;
      }
      pendingProgressRef.current = null;
    };
  }, [scheduleLoadTasks]);

  // 初始加载
  useEffect(() => {
    setIsLoading(true);
    Promise.all([
      loadTasks(),
      loadSettings(),
      loadLastCookieTime(),
      loadProxies(),
    ]).finally(() => setIsLoading(false));
  }, [loadTasks, loadSettings, loadLastCookieTime, loadProxies]);

  // 检查工具状态
  const checkTools = useCallback(async (): Promise<ToolStatus | null> => {
    setIsCheckingTools(true);
    try {
      const result = await invoke<ToolStatus>("video_download_check_tools");
      setToolStatus(result);
      return result;
    } catch (e) {
      console.error("[video_download] 检查工具失败:", e);
      return null;
    } finally {
      setIsCheckingTools(false);
    }
  }, []);

  // 检查后端是否正在下载工具
  const isDownloadingTools = useCallback(async (): Promise<boolean> => {
    try {
      return await invoke<boolean>("video_download_is_downloading_tools");
    } catch {
      return false;
    }
  }, []);

  // 下载 yt-dlp
  const downloadYtDlp = useCallback(async (): Promise<boolean> => {
    try {
      await invoke("video_download_download_yt_dlp");
      await checkTools();
      return true;
    } catch (e) {
      console.error("[video_download] 下载 yt-dlp 失败:", e);
      return false;
    }
  }, [checkTools]);

  // 更新工具：先 yt-dlp -U，失败从 GitHub 下载
  const updateTool = useCallback(async (): Promise<boolean> => {
    try {
      await invoke<string>("video_download_update_tool");
      await checkTools();
      return true;
    } catch (e) {
      console.error("[video_download] 更新工具失败:", e);
      return false;
    }
  }, [checkTools]);

  // 下载 ffmpeg
  const downloadFfmpeg = useCallback(async (): Promise<boolean> => {
    try {
      await invoke("video_download_download_ffmpeg");
      await checkTools();
      return true;
    } catch (e) {
      console.error("[video_download] 下载 ffmpeg 失败:", e);
      return false;
    }
  }, [checkTools]);

  // 从剪贴板读取并下载
  const pasteAndDownload = useCallback(async (): Promise<number> => {
    try {
      const { readText } = await import("@tauri-apps/plugin-clipboard-manager");
      const text = await readText();
      if (!text) return 0;

      const urls = (text.match(/https?:\/\/[^\s'"<>`\]]+/g) || [])
        .map((u) => u.trim())
        .filter((u) => u.length > 0);

      if (urls.length === 0) return 0;

      const ids = await addBatchDownload(urls);
      return ids.length;
    } catch (e) {
      console.error("[video_download] 粘贴下载失败:", e);
      return 0;
    }
  }, [addBatchDownload]);

  // 注：剪贴板自动监控由后端 Rust 线程实现（200ms 轮询）
  // 前端只保留手动粘贴下载功能
  // 设置开关通过 updateSettings 传到后端，后端自动启停监控

  // 初始用轻量文件检查，不调版本检测，不阻塞下载流程
  useEffect(() => {
    toolsExist().then((exist) => {
      if (!exist) checkTools();
    });
  }, [toolsExist, checkTools]);

  return {
    tasks,
    settings,
    toolStatus,
    lastCookieTime,
    lastUpdateCheck,
    proxyList,
    isLoading,
    loginHelper,
    dismissLoginHelper,
    isCheckingTools,
    loadTasks,
    addDownload,
    addBatchDownload,
    cancelTask,
    pauseTask,
    resumeTask,
    retryTask,
    deleteTask,
    clearFinished,
    pauseAll,
    retryAll,
    startPending,
    deleteAll,
    updateSettings,
    setYtDlpPath,
    checkTools,
    isDownloadingTools,
    toolsExist,
    downloadYtDlp,
    updateTool,
    downloadFfmpeg,
    pasteAndDownload,
    loadLastCookieTime,
    loadLastUpdateCheck,
    loadProxies,
    openDir,
    openFile,
    openTaskLog,
    openLogDir,
  };
}

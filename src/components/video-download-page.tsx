"use client";

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { memo, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  LuCheck,
  LuChevronsUpDown,
  LuCopy,
  LuDownload,
  LuEye,
  LuFileText,
  LuFolderOpen,
  LuGlobe,
  LuInfo,
  LuKey,
  LuLightbulb,
  LuLink,
  LuLoader,
  LuPause,
  LuPlay,
  LuRefreshCw,
  LuRotateCcw,
  LuSettings,
  LuSparkles,
  LuTrash2,
  LuX,
} from "react-icons/lu";
import { toast } from "sonner";
import {
  ProxyPickerDialog,
  type ProxyPickerSelection,
} from "@/components/proxy-picker-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { confirmDialog } from "@/components/ui/confirm-dialog";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Textarea } from "@/components/ui/textarea";
import { useBwbrowserPermissions } from "@/hooks/use-bwbrowser-permissions";
import {
  type DownloadTask,
  useVideoDownload,
} from "@/hooks/use-video-download";
import { dismissToast, showLaunchProgressToast } from "@/lib/toast-utils";
import { cn } from "@/lib/utils";

interface VideoDownloadPageProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  subPage?: boolean;
  embedded?: boolean;
  /** 跳转到 AI 洗稿页（查看提取/洗稿结果）。 */
  onNavigateAiRewrite?: () => void;
}

/** AI 洗稿后台任务的进度事件负载（只取需要字段）。 */
interface AiRewriteProgressPayload {
  task_key?: string;
  source_url?: string;
  stage?: string;
  percent?: number;
  message?: string;
}

/** 已投递 AI 洗稿的本地视频（跨页面持久）：filename → mode。 */
const AI_REWRITE_SENT_KEY = "ai_rewrite_sent_tasks";

/** 跨页面「查看」请求 key（与 ai-rewrite-page 约定一致）。 */
const AI_REWRITE_VIEW_KEY = "ai_rewrite_view_request";

type AiRewriteSentMode = "rewrite" | "transcript";

interface AiRewriteSentEntry {
  mode: AiRewriteSentMode;
  percent: number;
  /** 后台任务已完成：按钮显示「查看」，点击进入 AI 洗稿任务列表看结果。 */
  done?: boolean;
}

/** 文件名组成组件的设置键（六段，可任意组合；拼接顺序按勾选顺序） */
type FilenamePartKey =
  | "filename_include_uploader"
  | "filename_include_upload_date"
  | "filename_include_title"
  | "filename_include_video_id"
  | "filename_include_view_count"
  | "filename_include_platform";

/**
 * 文件名组件清单。rust 键 = settings.filename_order 里记录的名字
 * （与 Rust 端 build_filename_template 的键一致）；fixed 顺序 = 兜底顺序。
 */
const FILENAME_PARTS: {
  key: FilenamePartKey;
  rust: string;
  label: string;
}[] = [
  { key: "filename_include_uploader", rust: "uploader", label: "上传者" },
  {
    key: "filename_include_upload_date",
    rust: "upload_date",
    label: "上传日期",
  },
  { key: "filename_include_title", rust: "title", label: "标题" },
  { key: "filename_include_video_id", rust: "video_id", label: "视频ID" },
  { key: "filename_include_view_count", rust: "view_count", label: "播放量" },
  { key: "filename_include_platform", rust: "platform", label: "平台" },
];

/** 把内存中的投递表写回 localStorage（mode + 完成标记；percent 由后端运行表恢复）。 */
function persistAiRewriteSent(map: Map<string, AiRewriteSentEntry>) {
  localStorage.setItem(
    AI_REWRITE_SENT_KEY,
    JSON.stringify(
      Object.fromEntries(
        [...map].map(([k, v]) => [
          k,
          { mode: v.mode, ...(v.done ? { done: true } : {}) },
        ]),
      ),
    ),
  );
}

export function VideoDownloadPage({
  open,
  onOpenChange,
  subPage,
  embedded = false,
  onNavigateAiRewrite,
}: VideoDownloadPageProps) {
  const { canAiRewrite } = useBwbrowserPermissions();
  const [proxySelectOpen, setProxySelectOpen] = useState(false);

  const {
    tasks,
    settings,
    toolStatus,
    lastCookieTime,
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
    loadTasks,
    downloadYtDlp,
    downloadFfmpeg,
    checkTools,
    isDownloadingTools,
    toolsExist,
    pasteAndDownload,
    openDir,
    openFile,
    proxyList,
    loadProxies,
    lastUpdateCheck,
    loadLastUpdateCheck,
    loginHelper,
    dismissLoginHelper,
  } = useVideoDownload();

  const [urlInput, setUrlInput] = useState("");
  const [activeTab, setActiveTab] = useState("tasks");
  // 任务列表分块渲染：历史任务全量落盘，列表可能有几百上千条，打开页面
  // 瞬间全量渲染会卡死 UI。默认只渲染前 50 条，点「显示更多」每次加 100 条。
  const [visibleTaskCount, setVisibleTaskCount] = useState(50);

  // 「下载代理」选择弹窗（公共 ProxyPickerDialog）。
  // proxy_id 语义（见 use-video-download）：null = 跟随 Cookie 源账号后台登录节点；
  // "direct" = 直连；本地 uuid = 指定本地代理。
  // 云端代理通过 ProxyPickerDialog 选择（云端 id "bwbrowser_{n}"），确认时先把
  // 云端代理同步到本地（loadProxies），再按 host:port / URI 匹配出本地 uuid 写入。

  // 当前选中代理的展示串：跟随 / 直连 / 本地代理名（供按钮文案显示）
  const proxyLabel = useMemo(() => {
    const pid = settings.proxy_id;
    if (pid === null) return "跟随 Cookie 源账号（推荐）";
    if (pid === "direct") return "直连（不使用代理）";
    if (pid === "follow" || pid === "") return "跟随 Cookie 源账号（推荐）";
    const p = proxyList.find((x) => x.id === pid);
    if (p) {
      return `${p.name} (${p.proxy_type === "vless" || p.proxy_type === "trojan" ? `${p.proxy_type} 节点` : `${p.proxy_type}://${p.host}:${p.port}`})`;
    }
    // 本地库中找不到（可能被删除）：显示占位，提示重新选择
    return "跟随 Cookie 源账号（推荐）";
  }, [settings.proxy_id, proxyList]);

  // 确认选择：把公共组件返回的 selection 映射为 settings.proxy_id 写入
  // （公共组件不负责关闭弹窗，关闭由调用方处理——这里确认后立即关）
  const handleProxySelection = useCallback(
    (selection: ProxyPickerSelection) => {
      if (selection.kind === "follow") {
        // 跟随 Cookie 源账号的后台登录节点
        setProxySelectOpen(false);
        void updateSettings({ ...settings, proxy_id: null });
        return;
      }
      if (selection.kind === "direct") {
        setProxySelectOpen(false);
        void updateSettings({ ...settings, proxy_id: "direct" });
        return;
      }
      // 云端代理：先同步到本地再映射为本地 uuid（Rust 端 build_proxy_url
      // 按本地 uuid 查找，云 id "bwbrowser_{n}" 不能直接落库）
      setProxySelectOpen(false);
      const cloudProxy = selection.proxy;
      void (async () => {
        try {
          const list = await loadProxies();
          // 同步到本地后 host/port/type 与云端一致（vless/trojan 也按此匹配，
          // 本地 ProxyItem 不含 URI，没有必要按 URI 全串匹配）
          const local = list.find(
            (lp) =>
              lp.proxy_type === cloudProxy.proxy_settings.proxy_type &&
              lp.host === cloudProxy.proxy_settings.host &&
              lp.port === cloudProxy.proxy_settings.port,
          );
          if (local) {
            await updateSettings({ ...settings, proxy_id: local.id });
            toast.success(`已选用代理：${local.name}`);
          } else {
            toast.error("云端代理同步到本地失败，请稍后重试");
          }
        } catch (e) {
          console.error("[video_download] 同步/映射云端代理失败:", e);
          toast.error("代理选择失败，请稍后重试");
        }
      })();
    },
    [settings, updateSettings, loadProxies],
  );

  /** 把已完成的本地视频投递给 AI 洗稿：后端后台运行（wait:false，条目自动落盘），
   *  进度事件驱动本页百分比显示，完成后轻提示。投递前按内存记录与落盘任务列表去重。 */
  const [aiRewriteSent, setAiRewriteSent] = useState<
    Map<string, AiRewriteSentEntry>
  >(new Map());
  const aiRewriteSentRef = useRef<Map<string, AiRewriteSentEntry>>(new Map());
  /** 查看 AI 洗稿结果：写入查看请求后跳转洗稿页（其挂载时切任务列表并高亮定位）。 */
  const onViewAiRewriteResult = useCallback(
    (task: DownloadTask) => {
      if (!task.filename) return;
      localStorage.setItem(
        AI_REWRITE_VIEW_KEY,
        JSON.stringify({ url: task.filename, ts: Date.now() }),
      );
      onNavigateAiRewrite?.();
    },
    [onNavigateAiRewrite],
  );
  const sendToAiRewrite = useCallback(
    async (task: DownloadTask, mode: "rewrite" | "transcript") => {
      const fname = task.filename;
      if (!fname) return;
      if (aiRewriteSentRef.current.has(fname)) {
        toast.info("该视频已在 AI 洗稿任务列表中，请勿重复投递");
        return;
      }
      try {
        const saved = await invoke<unknown[]>("ai_rewrite_load_tasks");
        const dup = (saved ?? []).some(
          (t) =>
            t &&
            typeof t === "object" &&
            (t as Record<string, unknown>).url === fname,
        );
        if (dup) {
          toast.info("该视频已在 AI 洗稿任务列表中，请勿重复投递");
          return;
        }
      } catch {
        // 读不到历史任务：跳过落盘去重，仅按内存记录去重
      }
      const entry = { mode, percent: 0 };
      aiRewriteSentRef.current.set(fname, entry);
      setAiRewriteSent((prev) => {
        const next = new Map(prev).set(fname, entry);
        persistAiRewriteSent(next);
        return next;
      });
      try {
        await invoke("ai_rewrite_run_links", {
          items: [
            {
              source_url: fname,
              title: task.title || fname,
              ...(mode === "transcript" ? { mode: "transcript" } : {}),
            },
          ],
          concurrency: 1,
          wait: false,
        });
        toast.success("任务已进入任务列表");
      } catch (e) {
        aiRewriteSentRef.current.delete(fname);
        setAiRewriteSent((prev) => {
          const next = new Map(prev);
          next.delete(fname);
          persistAiRewriteSent(next);
          return next;
        });
        toast.error(e instanceof Error ? e.message : String(e));
      }
    },
    [],
  );
  const [downloadingTools, setDownloadingTools] = useState<string[]>([]);
  const [toolDownloadProgress, setToolDownloadProgress] = useState<
    Record<string, number>
  >({});
  const [toolDownloadInfoMap, setToolDownloadInfoMap] = useState<
    Record<string, { downloaded: number; total: number }>
  >({});
  const [updatingTool, setUpdatingTool] = useState(false);
  const [updateStatus, setUpdateStatus] = useState<string | null>(null);
  const autoDownloadingRef = useRef(false);

  // AI 洗稿后台任务进度 + 完成通知：本页显示百分比，完成/失败轻提示
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];
    listen<AiRewriteProgressPayload>("ai-rewrite:progress", (event) => {
      const p = event.payload;
      const src = (p.source_url ?? "").trim();
      const entry = aiRewriteSentRef.current.get(src);
      if (!entry) return;
      if (p.stage === "done" || p.stage === "error") {
        if (p.stage === "done") {
          // 保留记录并标记完成：按钮变「查看」，点击进入洗稿任务列表看结果
          const updated = { ...entry, percent: 100, done: true };
          aiRewriteSentRef.current.set(src, updated);
          setAiRewriteSent((prev) => {
            const next = new Map(prev).set(src, updated);
            persistAiRewriteSent(next);
            return next;
          });
          toast.success(entry.mode === "transcript" ? "提取完成" : "洗稿完成");
        } else {
          aiRewriteSentRef.current.delete(src);
          setAiRewriteSent((prev) => {
            const next = new Map(prev);
            next.delete(src);
            persistAiRewriteSent(next);
            return next;
          });
          toast.error(
            `${entry.mode === "transcript" ? "提取失败" : "洗稿失败"}：${(p.message ?? "").slice(0, 80)}`,
          );
        }
      } else {
        const percent =
          typeof p.percent === "number"
            ? Math.max(0, Math.min(100, Math.round(p.percent)))
            : 0;
        const updated = { ...entry, percent };
        aiRewriteSentRef.current.set(src, updated);
        setAiRewriteSent((prev) => new Map(prev).set(src, updated));
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisteners.push(fn);
      })
      .catch(() => {});
    return () => {
      disposed = true;
      for (const fn of unlisteners) fn();
    };
  }, []);

  // 恢复持久化的投递记录：切走页面/重开页面后进度显示不丢。
  // percent 从后端运行表（ai_rewrite_running_tasks）恢复；不在运行表或已终态的记录清除。
  useEffect(() => {
    let saved: Record<string, { mode: AiRewriteSentMode; done?: boolean }> = {};
    try {
      const raw = localStorage.getItem(AI_REWRITE_SENT_KEY);
      if (raw) saved = JSON.parse(raw) as typeof saved;
    } catch {
      return;
    }
    const names = Object.keys(saved).filter((k) => k && saved[k]?.mode);
    if (names.length === 0) return;
    let cancelled = false;
    (async () => {
      let running: {
        source_url?: string;
        stage?: string;
        percent?: number;
      }[] = [];
      try {
        const res = await invoke<{
          tasks?: {
            source_url?: string;
            stage?: string;
            percent?: number;
          }[];
        }>("ai_rewrite_running_tasks");
        running = res.tasks ?? [];
      } catch {
        // 后端查询失败：按无运行任务处理（记录将被清除）
      }
      if (cancelled) return;
      const next = new Map<string, AiRewriteSentEntry>();
      for (const name of names) {
        if (saved[name].done) {
          // 已完成：直接恢复「查看」状态，不依赖运行表
          next.set(name, { mode: saved[name].mode, percent: 100, done: true });
          continue;
        }
        const hit = running.find((r) => (r.source_url ?? "").trim() === name);
        if (hit && hit.stage !== "done" && hit.stage !== "error") {
          next.set(name, {
            mode: saved[name].mode,
            percent:
              typeof hit.percent === "number"
                ? Math.max(0, Math.min(100, Math.round(hit.percent)))
                : 0,
          });
        }
      }
      aiRewriteSentRef.current = next;
      persistAiRewriteSent(next);
      setAiRewriteSent(new Map(next));
    })();
    return () => {
      cancelled = true;
    };
  }, []);
  const downloadingToolsRef = useRef<string[]>([]);
  const toolProgressRef = useRef<Record<string, number>>({});
  const toolInfoRef = useRef<
    Record<string, { downloaded: number; total: number }>
  >({});
  const toolCheckedRef = useRef(false);

  // 监听工具下载进度
  useEffect(() => {
    const unlisten = listen<{
      tool: string;
      progress: number;
      downloaded: number;
      total: number;
    }>("video-download:tool-download-progress", (event) => {
      const { tool, progress, downloaded, total } = event.payload;

      toolProgressRef.current[tool] = progress;
      toolInfoRef.current[tool] = { downloaded, total };

      setToolDownloadProgress((prev) => ({ ...prev, [tool]: progress }));
      setToolDownloadInfoMap((prev) => ({
        ...prev,
        [tool]: { downloaded, total },
      }));

      // 每个工具用独立的 toast 提示框，显示各自的下载进度
      const active = downloadingToolsRef.current;
      if (active.includes(tool)) {
        const toastId = `tool-download-progress-${tool}`;
        const label =
          tool === "yt-dlp" ? "yt-dlp" : tool === "ffmpeg" ? "ffmpeg" : tool;
        const downloadedMB = (downloaded / 1024 / 1024).toFixed(1);
        const totalMB = total > 0 ? (total / 1024 / 1024).toFixed(1) : "?";
        showLaunchProgressToast(
          toastId,
          `正在下载 ${label}...`,
          progress,
          `${downloadedMB} MB / ${totalMB} MB`,
        );
      }
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  // 监听工具更新状态（含每日自动 yt-dlp 升级检测的进度/结果）
  useEffect(() => {
    const unlisten = listen<{ status: string; message: string }>(
      "video-download:tool-update-status",
      (event) => {
        setUpdateStatus(event.payload.message);
        if (event.payload.status === "done") {
          setUpdatingTool(false);
          toast.success(event.payload.message);
          setTimeout(() => setUpdateStatus(null), 3000);
          // 自动检测/手动更新完成后刷新「上次检测时间」
          loadLastUpdateCheck();
        }
      },
    );
    return () => {
      unlisten.then((f) => f());
    };
  }, [loadLastUpdateCheck]);

  // 更新下载工具：yt-dlp 和 ffmpeg 并行更新，各自独立 toast 提示框显示进度
  const handleUpdateTool = useCallback(async () => {
    if (updatingTool) return;
    setUpdatingTool(true);
    setUpdateStatus("正在更新工具...");

    const active = ["yt-dlp", "ffmpeg", "ffprobe"];
    downloadingToolsRef.current = active;
    setDownloadingTools(active);
    // yt-dlp 和 ffmpeg 立即显示进度框；ffprobe 随 ffmpeg 下载完成后由后端事件触发
    ["yt-dlp", "ffmpeg"].forEach((t) => {
      setToolDownloadProgress((prev) => ({ ...prev, [t]: 0 }));
      showLaunchProgressToast(
        `tool-download-progress-${t}`,
        `正在更新 ${t}...`,
        0,
        "准备中...",
      );
    });
    // ffprobe 初始提示框（等待 ffmpeg 解压后填充）
    showLaunchProgressToast(
      "tool-download-progress-ffprobe",
      "正在更新 ffprobe...",
      0,
      "等待 ffmpeg 解压...",
    );

    const results = await Promise.all([
      downloadYtDlp().then(
        () => true,
        (e) => {
          console.error("yt-dlp 更新失败:", e);
          return false;
        },
      ),
      downloadFfmpeg().then(
        () => true,
        (e) => {
          console.error("ffmpeg 更新失败:", e);
          return false;
        },
      ),
    ]);

    downloadingToolsRef.current = [];
    toolProgressRef.current = {};
    toolInfoRef.current = {};
    active.forEach((t) => dismissToast(`tool-download-progress-${t}`));
    setDownloadingTools([]);
    setToolDownloadInfoMap({});

    const allOk = results.every((r) => r);
    if (allOk) {
      setUpdateStatus(null);
      toast.success("工具更新完成");
    } else {
      const failed = active.filter((_, i) => !results[i]);
      toast.error(`${failed.join("、")} 更新失败`, {
        description: "请检查网络连接后重试",
      });
      setUpdateStatus(null);
    }
    setUpdatingTool(false);
    // 手动更新完成后同步「上次检测时间」（后端在下载成功时落盘）
    loadLastUpdateCheck();
  }, [updatingTool, downloadYtDlp, downloadFfmpeg, loadLastUpdateCheck]);

  // 自动下载工具的公共函数（支持并发下载多个工具以节省时间）
  const autoDownloadTools = useCallback(
    async (missing: string[]) => {
      const isFirstTime = !toolStatus?.yt_dlp && !toolStatus?.ffmpeg;

      try {
        const needYtDlp = missing.includes("yt-dlp");
        const needFfmpeg =
          missing.includes("ffmpeg") || missing.includes("ffprobe");

        const active: string[] = [];
        const tasks: Promise<boolean>[] = [];

        // 缺失的工具并行下载，每个工具独立 toast 提示框显示各自进度
        if (needYtDlp) {
          active.push("yt-dlp");
          tasks.push(
            downloadYtDlp().then(
              () => true,
              (e) => {
                console.error("yt-dlp 下载失败:", e);
                return false;
              },
            ),
          );
        }
        if (needFfmpeg) {
          active.push("ffmpeg");
          // ffprobe 随 ffmpeg 一起下载（同一 zip），加入 active 让进度监听器接受其完成事件
          active.push("ffprobe");
          tasks.push(
            downloadFfmpeg().then(
              () => true,
              (e) => {
                console.error("ffmpeg 下载失败:", e);
                return false;
              },
            ),
          );
        }

        if (active.length === 0) return true;

        downloadingToolsRef.current = active;
        setDownloadingTools(active);
        // yt-dlp 和 ffmpeg 立即显示进度框；ffprobe 随 ffmpeg 解压完成后由后端事件触发
        const immediate = active.filter((t) => t !== "ffprobe");
        immediate.forEach((t) => {
          setToolDownloadProgress((prev) => ({ ...prev, [t]: 0 }));
          showLaunchProgressToast(
            `tool-download-progress-${t}`,
            `${isFirstTime ? "首次配置：" : ""}正在下载 ${t}...`,
            0,
            "准备中...",
          );
        });
        if (active.includes("ffprobe")) {
          showLaunchProgressToast(
            "tool-download-progress-ffprobe",
            `${isFirstTime ? "首次配置：" : ""}正在下载 ffprobe...`,
            0,
            "等待 ffmpeg 解压...",
          );
        }

        const results = await Promise.all(tasks);
        const allOk = results.every((r) => r);
        if (!allOk) throw new Error("部分工具下载失败");

        downloadingToolsRef.current = [];
        toolProgressRef.current = {};
        toolInfoRef.current = {};
        active.forEach((t) => dismissToast(`tool-download-progress-${t}`));
        await checkTools();

        toast.success("工具下载完成", {
          description: isFirstTime
            ? "首次配置完成，已准备好开始下载视频"
            : "已准备好开始下载视频",
        });

        return true;
      } catch (e) {
        console.error("自动下载工具失败:", e);
        downloadingToolsRef.current = [];
        toolProgressRef.current = {};
        toolInfoRef.current = {};
        // 关闭所有可能残留的工具 toast
        ["yt-dlp", "ffmpeg", "ffprobe"].forEach((t) =>
          dismissToast(`tool-download-progress-${t}`),
        );
        toast.error("工具下载失败", {
          description: "请在设置中手动点击下载按钮",
        });
        return false;
      } finally {
        setDownloadingTools([]);
        setToolDownloadInfoMap({});
        autoDownloadingRef.current = false;
      }
    },
    [
      toolStatus?.yt_dlp,
      toolStatus?.ffmpeg,
      downloadYtDlp,
      downloadFfmpeg,
      checkTools,
    ],
  );

  // 确保工具状态已加载，如果缺失则自动下载
  const _ensureToolsReady = useCallback(async () => {
    if (autoDownloadingRef.current) return false;

    let status = toolStatus;
    if (!status) {
      status = await checkTools();
    }

    const missing: string[] = [];
    if (!status?.yt_dlp) missing.push("yt-dlp");
    if (!status?.ffmpeg) missing.push("ffmpeg");

    if (missing.length === 0) return true;

    autoDownloadingRef.current = true;
    const ok = await autoDownloadTools(missing);
    if (ok) {
      startPending();
    }
    return ok;
  }, [toolStatus, checkTools, autoDownloadTools, startPending]);

  // 监听缺少工具事件，自动下载
  useEffect(() => {
    if (!open) return;

    const unlisten = listen<string[]>(
      "video-download:tools-missing",
      async (event) => {
        if (autoDownloadingRef.current) return;
        autoDownloadingRef.current = true;

        const missing = event.payload;
        const ok = await autoDownloadTools(missing);
        if (ok) {
          startPending();
        }
      },
    );

    return () => {
      unlisten.then((f) => f());
    };
  }, [open, autoDownloadTools, startPending]);

  // 页面打开时检查工具文件是否存在，不存在则自动下载
  useEffect(() => {
    if (!open) {
      toolCheckedRef.current = false;
      return;
    }
    if (toolCheckedRef.current) return;

    // 打开页面时加载「上次升级检测时间」（更新按钮旁展示）
    loadLastUpdateCheck();

    let cancelled = false;

    (async () => {
      // 用轻量文件存在性检查代替 checkTools，不调版本检测，不阻塞下载流程
      const exist = await toolsExist();

      console.log(
        "[video-download] 工具文件检查:",
        exist ? "全部存在" : "有缺失",
      );

      if (cancelled) return;

      if (!exist) {
        // 文件缺失，确定缺哪些，触发自动下载
        const missing: string[] = [];
        // 只在缺失时才调 checkTools 获取详细状态（此时不阻塞，因为下载还没开始）
        const status = await checkTools();
        if (cancelled || !status) return;
        if (!status.yt_dlp) missing.push("yt-dlp");
        if (!status.ffmpeg) missing.push("ffmpeg");
        if (!status.ffprobe) missing.push("ffprobe");

        if (missing.length === 0) {
          toolCheckedRef.current = true;
          return;
        }

        toolCheckedRef.current = true;
        if (autoDownloadingRef.current) return;

        // 检查后端是否已经在下载工具（页面切换后重新打开时避免重复下载）
        const backendDownloading = await isDownloadingTools();
        if (cancelled) return;

        if (backendDownloading) {
          console.log("[video-download] 后端已在下载工具，等待完成");
          autoDownloadingRef.current = true;
          // 轮询等待后端下载完成
          const poll = async () => {
            while (!cancelled) {
              await new Promise((r) => setTimeout(r, 2000));
              if (cancelled) return;
              const still = await isDownloadingTools();
              if (!still) {
                await checkTools();
                const hasWaiting = tasks.some(
                  (t) => t.status === "waiting" || t.status === "paused",
                );
                if (hasWaiting) startPending();
                autoDownloadingRef.current = false;
                return;
              }
            }
          };
          poll();
          return;
        }

        autoDownloadingRef.current = true;
        const ok = await autoDownloadTools(missing);

        if (cancelled || !ok) return;

        const hasWaiting = tasks.some(
          (t) => t.status === "waiting" || t.status === "paused",
        );
        if (hasWaiting) {
          startPending();
        }
      } else {
        toolCheckedRef.current = true;
        // 工具文件都存在，后台异步刷新版本信息（不阻塞下载）
        checkTools();
      }
    })();

    return () => {
      cancelled = true;
    };
  }, [
    open,
    toolsExist,
    checkTools,
    isDownloadingTools,
    autoDownloadTools,
    startPending,
    tasks,
    loadLastUpdateCheck,
  ]);

  // 统计
  const stats = useMemo(() => {
    const downloading = tasks.filter((t) => t.status === "downloading").length;
    const waiting = tasks.filter((t) => t.status === "waiting").length;
    const paused = tasks.filter((t) => t.status === "paused").length;
    const completed = tasks.filter((t) => t.status === "completed").length;
    const failed = tasks.filter((t) => t.status === "error").length;
    // 全局下载速度（所有下载中任务的已下载字节之和的简化估算）
    const totalDownloaded = tasks
      .filter((t) => t.status === "downloading")
      .reduce((sum, t) => sum + t.downloaded, 0);
    return { downloading, waiting, paused, completed, failed, totalDownloaded };
  }, [tasks]);

  // 把并发下载的多个工具进度聚合为单个对象，供任务行展示
  const combinedToolInfo = useMemo(() => {
    if (downloadingTools.length === 0) return null;
    let downloaded = 0;
    let total = 0;
    for (const t of downloadingTools) {
      const info = toolDownloadInfoMap[t];
      if (info) {
        downloaded += info.downloaded;
        total += info.total;
      }
    }
    return {
      tool:
        downloadingTools.length > 1 ? "yt-dlp + ffmpeg" : downloadingTools[0],
      downloaded,
      total,
    };
  }, [downloadingTools, toolDownloadInfoMap]);

  // 主页批量：从剪贴板读取账号主页链接 → 流式展开全部视频逐条入队
  const [profileLoading, setProfileLoading] = useState(false);
  const handleDownloadProfile = useCallback(async () => {
    let text = "";
    try {
      const { readText } = await import("@tauri-apps/plugin-clipboard-manager");
      text = await readText();
    } catch (e) {
      console.error("[video_download] 剪贴板读取失败:", e);
    }
    const url = (text.match(/https?:\/\/[^\s'"<>`\]]+/g) || [])[0];
    if (!url) {
      toast.error("剪贴板没有主页链接（如 tiktok.com/@用户名）");
      return;
    }
    setProfileLoading(true);
    try {
      const r = await invoke<{
        enqueued: number;
        total: number;
        title: string;
      }>("video_download_enqueue_profile", { url });
      toast.success(
        `「${r.title}」已入队 ${r.enqueued} 个视频（共发现 ${r.total} 个）`,
      );
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      toast.error(`主页下载失败：${msg}`);
    } finally {
      setProfileLoading(false);
    }
  }, []);

  // ===== 下载登录助手（原「启动嗅探浏览器」，2026-11-22 建，2026-12-16 改名） =====
  // 从云端账号里找开启了「视频嗅探」的账号，弹选择器（可多选）批量启动；
  // 启动命令复用 bwbrowser_launch_account（不带 override_url），进度事件
  // account-launch-progress 原位显示；同一账号浏览器关闭事件清除已启动状态。
  interface SnifferAccount {
    id: number;
    account_name: string;
    platform?: string | null;
    env_uuid?: string | null;
    proxy_node?: string | null;
    /** 选择器展示的账号详情 */
    phone_id?: string | null;
    bind_phone?: string | null;
    owner_name?: string | null;
    /** 主归属人用户 id：候选过滤用（自己用自己的，家族附加子账号排除） */
    owner_id?: number | null;
    account_nickname?: string | null;
    followers?: number | null;
    cookie_updated_at?: string | null;
  }
  const [snifferPickerOpen, setSnifferPickerOpen] = useState(false);
  const [snifferCandidates, setSnifferCandidates] = useState<SnifferAccount[]>(
    [],
  );
  const [snifferChecked, setSnifferChecked] = useState<Set<number>>(new Set());
  const [snifferLoadingList, setSnifferLoadingList] = useState(false);
  const [snifferLaunching, setSnifferLaunching] = useState<Set<number>>(
    new Set(),
  );
  const [snifferProgress, setSnifferProgress] = useState<
    Record<number, { pct: number; label: string }>
  >({});
  // 选择器 3 秒倒计时自动启动：默认勾选=上次启动的账号（localStorage），
  // 倒计时期间手动改勾选/取消/手动启动都会打断。
  const [snifferCountdown, setSnifferCountdown] = useState<number | null>(null);

  // ===== 嗅探账号统计展示（2026-12-16） =====
  // 页面挂载即加载「已开启视频嗅探 ∩ 本人归属账号」列表，按钮上显示数量，
  // 点开 Popover 查看账号明细（名称/平台/Cookie 更新时间）；打开时自动刷新。
  const [snifferStats, setSnifferStats] = useState<SnifferAccount[]>([]);
  const [snifferStatsLoading, setSnifferStatsLoading] = useState(false);
  const [snifferStatsOpen, setSnifferStatsOpen] = useState(false);
  // 使用说明弹层（2026-12-16 用户要求，给小白看的下载指南）
  const [helpOpen, setHelpOpen] = useState(false);

  const loadSnifferStats = useCallback(async () => {
    setSnifferStatsLoading(true);
    try {
      const auth = await invoke<{ user?: { id?: string } } | null>(
        "bwbrowser_get_user",
      );
      const meId = Number(auth?.user?.id ?? 0);
      if (!meId) {
        setSnifferStats([]);
        return;
      }
      const [state, accounts] = await Promise.all([
        invoke<{ accounts?: number[] }>("get_video_sniffer_state"),
        (async () => {
          // 翻页拉归属人本人的账号（ownerId=meId，服务端过滤）
          const all: Array<SnifferAccount> = [];
          for (let pg = 1; ; pg++) {
            const result = await invoke<{
              accounts: Array<SnifferAccount & { launch_allowed?: boolean }>;
              total?: number;
            }>("bwbrowser_list_accounts", {
              page: pg,
              pageSize: 200,
              platform: null,
              keyword: null,
              ownerId: meId,
              companyId: null,
              sortBy: null,
              sortOrder: null,
            });
            const rows = result.accounts ?? [];
            all.push(...rows);
            if (
              rows.length < 200 ||
              (result.total != null && all.length >= result.total)
            ) {
              break;
            }
          }
          return all;
        })(),
      ]);
      const enabled = Array.isArray(state.accounts) ? state.accounts : [];
      setSnifferStats(
        accounts.filter(
          (a) =>
            enabled.includes(a.id) &&
            (a.owner_id ?? 0) === meId &&
            (a as { launch_allowed?: boolean }).launch_allowed !== false,
        ),
      );
    } catch (e) {
      console.error("[sniffer_stats] 加载嗅探账号统计失败:", e);
      setSnifferStats([]);
    } finally {
      setSnifferStatsLoading(false);
    }
  }, []);

  // 挂载时加载一次；每次展开 Popover 自动刷新
  useEffect(() => {
    void loadSnifferStats();
  }, [loadSnifferStats]);
  useEffect(() => {
    if (snifferStatsOpen) void loadSnifferStats();
  }, [snifferStatsOpen, loadSnifferStats]);

  // 单个账号启动：进度事件 → snifferProgress；成功标记已启动
  const launchSnifferAccount = useCallback(
    async (account: SnifferAccount): Promise<boolean> => {
      if (snifferLaunching.has(account.id)) return false;
      setSnifferLaunching((prev) => new Set(prev).add(account.id));
      setSnifferProgress((prev) => ({
        ...prev,
        [account.id]: { pct: 0, label: "正在启动..." },
      }));
      const unlisten = await listen<{
        account_id: number;
        pct: number;
        label: string;
      }>("account-launch-progress", (event) => {
        if (event.payload.account_id !== account.id) return;
        const pct = Math.min(100, Math.max(0, event.payload.pct));
        setSnifferProgress((prev) => ({
          ...prev,
          [account.id]: { pct, label: event.payload.label || "正在启动..." },
        }));
      });
      try {
        const result = await invoke<string>("bwbrowser_launch_account", {
          accountId: account.id,
          accountName: account.account_name || String(account.id),
          envUuid: account.env_uuid ?? null,
          proxyNode: account.proxy_node ?? null,
          platform: account.platform ?? null,
        });
        setSnifferProgress((prev) => ({
          ...prev,
          [account.id]: { pct: 100, label: "已启动" },
        }));
        if (result === "ALREADY_RUNNING") {
          toast.info(
            `账号「${account.account_name || account.id}」浏览器已在运行，无需重复启动`,
          );
        } else {
          toast.success(`账号「${account.account_name || account.id}」已启动`);
        }
        return true;
      } catch (e) {
        const msg =
          e instanceof Error
            ? e.message
            : typeof e === "string"
              ? e
              : "启动失败";
        toast.error(
          `启动「${account.account_name || account.id}」失败：${msg}`,
        );
        setSnifferProgress((prev) => {
          const next = { ...prev };
          delete next[account.id];
          return next;
        });
        return false;
      } finally {
        unlisten();
        setSnifferLaunching((prev) => {
          const next = new Set(prev);
          next.delete(account.id);
          return next;
        });
      }
    },
    [snifferLaunching],
  );

  // 账号浏览器关闭 → 清除该账号的启动中/进度状态（允许再次启动）
  useEffect(() => {
    const unlisten = listen<{ account_id: number }>(
      "account-browser-closed",
      (event) => {
        const id = event.payload.account_id;
        setSnifferLaunching((prev) => {
          if (!prev.has(id)) return prev;
          const next = new Set(prev);
          next.delete(id);
          return next;
        });
        setSnifferProgress((prev) => {
          if (!(id in prev)) return prev;
          const next = { ...prev };
          delete next[id];
          return next;
        });
      },
    );
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, []);

  // 按钮点击：拉嗅探名单 ∩ 归属人本人的云端账号，0 个提示、1 个直启、多个弹选择器
  // 只看本人账号（ownerId=当前登录用户），看不到别人的。
  // forcePicker（Shift+点击）= 跳过一切默认直启，强制弹出账号选择器。
  const handleLaunchSnifferBrowser = useCallback(
    async (forcePicker = false) => {
      setSnifferLoadingList(true);
      try {
        const auth = await invoke<{ user?: { id?: string } } | null>(
          "bwbrowser_get_user",
        );
        const meId = Number(auth?.user?.id ?? 0);
        if (!meId) {
          toast.error("未登录云端账号，无法确定账号归属");
          return;
        }
        const [state, accounts] = await Promise.all([
          invoke<{ accounts?: number[] }>("get_video_sniffer_state"),
          (async () => {
            // 翻页拉归属人本人的账号（ownerId=meId，服务端过滤）
            const all: Array<SnifferAccount> = [];
            for (let pg = 1; ; pg++) {
              const result = await invoke<{
                accounts: Array<SnifferAccount & { launch_allowed?: boolean }>;
                total?: number;
              }>("bwbrowser_list_accounts", {
                page: pg,
                pageSize: 200,
                platform: null,
                keyword: null,
                ownerId: meId,
                companyId: null,
                sortBy: null,
                sortOrder: null,
              });
              const rows = result.accounts ?? [];
              all.push(...rows);
              if (
                rows.length < 200 ||
                (result.total != null && all.length >= result.total)
              ) {
                break;
              }
            }
            return all;
          })(),
        ]);
        const enabled = Array.isArray(state.accounts) ? state.accounts : [];
        const candidates = accounts.filter(
          (a) =>
            enabled.includes(a.id) &&
            (a.owner_id ?? 0) === meId &&
            (a as { launch_allowed?: boolean }).launch_allowed !== false,
        );
        if (candidates.length === 0) {
          // 兜底（2026-12-16 用户要求）：没有任何开启视频嗅探的账号时，
          // 「下载登录助手」按钮直接拉起固定登录窗口（与下载失败自动弹的
          // 是同一个），在窗口里登录后重试；开嗅探开关仍是可选路径。
          // 平台跟链接输入框走：douyin/tiktok/bilibili 域名命中才切起始页。
          const platform = /douyin\.com/.test(urlInput)
            ? "douyin"
            : /tiktok\.com/.test(urlInput)
              ? "tiktok"
              : /bilibili\.com/.test(urlInput)
                ? "bilibili"
                : "youtube";
          const opened = await invoke<boolean>(
            "video_download_open_login_helper",
            { platform },
          );
          toast.info(
            opened
              ? "没有开启视频嗅探的账号——已打开「下载登录助手」窗口，在窗口里登录后重试；也可以到「云端账号」页给账号打开「视频嗅探」开关"
              : "没有开启视频嗅探的账号，且「下载登录助手」窗口打开失败（浏览器内核未下载？）——到「云端账号」页给账号打开「视频嗅探」开关后重试",
          );
          return;
        }
        if (candidates.length === 1 && !forcePicker) {
          await launchSnifferAccount(candidates[0]);
          return;
        }
        setSnifferCandidates(candidates);
        // 默认勾选 = 上次启动的账号（与本次候选取交集）。
        // 只有 1 个待启动账号（候选唯一、或默认勾选仅剩 1 个）→ 直接拉起；
        // 默认勾选 ≥2 → 弹窗 + 3 秒倒计时确认；Shift+点击强制走选择器。
        const SNIFFER_DEFAULT_KEY = "video_download_sniffer_default";
        let valid: number[] = [];
        try {
          const saved: number[] = JSON.parse(
            localStorage.getItem(SNIFFER_DEFAULT_KEY) || "[]",
          );
          valid = Array.isArray(saved)
            ? saved.filter((id) => candidates.some((a) => a.id === id))
            : [];
        } catch {
          valid = [];
        }
        if (!forcePicker && valid.length === 1) {
          const target = candidates.find((a) => a.id === valid[0]);
          if (target) {
            await launchSnifferAccount(target);
            return;
          }
        }
        setSnifferChecked(new Set(valid));
        setSnifferCountdown(!forcePicker && valid.length > 1 ? 3 : null);
        setSnifferPickerOpen(true);
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        toast.error(`获取嗅探账号失败：${msg}`);
      } finally {
        setSnifferLoadingList(false);
      }
    },
    [launchSnifferAccount, urlInput],
  );

  // 选择器「启动」：顺序启动勾选账号（浏览器启动重，避免并发抢占资源）
  const launchCheckedSnifferAccounts = useCallback(async () => {
    const targets = snifferCandidates.filter((a) => snifferChecked.has(a.id));
    if (targets.length === 0) return;
    // 本次发起的勾选存为下次的默认
    try {
      localStorage.setItem(
        "video_download_sniffer_default",
        JSON.stringify(targets.map((t) => t.id)),
      );
    } catch {
      // localStorage 不可用时忽略
    }
    setSnifferCountdown(null);
    let ok = 0;
    for (const t of targets) {
      if (await launchSnifferAccount(t)) ok += 1;
    }
    if (targets.length > 1) {
      if (ok === targets.length) {
        toast.success(`已打开 ${ok} 个登录/嗅探浏览器`);
      } else {
        toast.error(`启动完成：成功 ${ok}/${targets.length}，失败的见上方提示`);
      }
    }
    setSnifferPickerOpen(false);
  }, [snifferCandidates, snifferChecked, launchSnifferAccount]);

  // 3 秒倒计时：到 0 自动启动默认勾选；弹窗关闭即停
  useEffect(() => {
    if (!snifferPickerOpen || snifferCountdown === null) return;
    if (snifferCountdown <= 0) {
      void launchCheckedSnifferAccounts();
      return;
    }
    const timer = setTimeout(
      () => setSnifferCountdown((c) => (c === null ? null : c - 1)),
      1000,
    );
    return () => clearTimeout(timer);
  }, [snifferPickerOpen, snifferCountdown, launchCheckedSnifferAccounts]);

  // 选择器里的勾选切换：任何手动介入都打断本次自动启动
  const toggleSnifferCheck = useCallback((id: number) => {
    setSnifferCountdown(null);
    setSnifferChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }, []);

  // 开始下载
  const handleStartDownload = useCallback(async () => {
    const urls = (urlInput.match(/https?:\/\/[^\s'"<>`\]]+/g) || [])
      .map((u) => u.trim())
      .filter((u) => u.length > 0);

    if (urls.length === 0) {
      toast.error("请输入有效的视频链接");
      return;
    }

    let added = false;
    if (urls.length === 1) {
      const id = await addDownload(urls[0]);
      if (id) {
        added = true;
        setUrlInput("");
      }
    } else {
      const ids = await addBatchDownload(urls);
      if (ids.length > 0) {
        added = true;
        setUrlInput("");
      }
    }

    if (added) {
      toast.success(
        urls.length === 1
          ? "已添加到下载队列"
          : `已添加 ${urls.length} 个下载任务`,
      );
    }
  }, [urlInput, addDownload, addBatchDownload]);

  // 选择下载目录
  const handleChooseDir = useCallback(async () => {
    try {
      const selected = await openDialog({
        directory: true,
        multiple: false,
        title: "选择下载目录",
      });
      if (selected && typeof selected === "string") {
        updateSettings({ ...settings, download_dir: selected });
      }
    } catch (e) {
      console.error("选择目录失败:", e);
    }
  }, [settings, updateSettings]);

  // 打开下载目录
  const handleOpenDir = useCallback(async () => {
    if (settings.download_dir) {
      try {
        await openDir(settings.download_dir);
      } catch (e) {
        console.error("打开目录失败:", e);
      }
    }
  }, [settings.download_dir, openDir]);

  // 取消任务
  const handleCancel = useCallback(
    async (task: DownloadTask) => {
      await cancelTask(task.id);
      toast.info("已取消下载");
    },
    [cancelTask],
  );

  const cookieSourceSummary =
    "嗅探下载：Cookie 来自你点下载按钮的那个窗口（唯一来源）";

  // 切换粘贴自动下载
  const toggleAutoPaste = useCallback(() => {
    updateSettings({
      ...settings,
      auto_paste_download: !settings.auto_paste_download,
    });
  }, [settings, updateSettings]);

  // 切换文件名组成组件（2026-12-02 六独立开关；勾选顺序记入 filename_order）
  const toggleFilenamePart = useCallback(
    (key: FilenamePartKey) => {
      const part = FILENAME_PARTS.find((p) => p.key === key);
      if (!part) return;
      const order = settings.filename_order ?? [];
      const isOn = settings[key];
      // 开：追加到顺序尾部（先开的排前面）；关：从顺序里移除（再开时重新排尾）。
      // 顺序键用 Rust 端短键名（uploader/view_count/...），保证双端拼接顺序一致。
      const nextOrder = isOn
        ? order.filter((k) => k !== part.rust)
        : [...order, part.rust];
      updateSettings({
        ...settings,
        [key]: !isOn,
        filename_order: nextOrder,
      });
    },
    [settings, updateSettings],
  );

  // 当前实际生效的文件名组件顺序（先按 filename_order 勾选顺序，未记录的按兜底顺序补后）
  const orderedFilenameParts = useMemo((): FilenamePartKey[] => {
    const enabled = (k: FilenamePartKey) => settings[k] === true;
    const result: FilenamePartKey[] = [];
    const push = (k: FilenamePartKey) => {
      if (enabled(k) && !result.includes(k)) result.push(k);
    };
    // 1) 按 filename_order（用户勾选顺序）
    for (const rustKey of settings.filename_order ?? []) {
      const p = FILENAME_PARTS.find((x) => x.rust === rustKey);
      if (p) push(p.key);
    }
    // 2) 已启用但未记录顺序的，按兜底固定顺序补后（兼容旧配置）
    for (const p of FILENAME_PARTS) push(p.key);
    return result;
  }, [settings]);

  // 文件名预览（与 Rust 端 build_filename_template 拼接规则一致）
  const filenamePreview = useMemo(() => {
    if (orderedFilenameParts.length === 0) return "视频ID.mp4";
    const label = (k: FilenamePartKey) =>
      FILENAME_PARTS.find((p) => p.key === k)?.label ?? k;
    return `${orderedFilenameParts.map(label).join("_")}.mp4`;
  }, [orderedFilenameParts]);

  // 切换下载封面（2026-12-02）
  const toggleDownloadThumbnail = useCallback(() => {
    updateSettings({
      ...settings,
      download_thumbnail: !settings.download_thumbnail,
    });
  }, [settings, updateSettings]);

  // ===== 局域网下载站（2026-12-12）：局域网同事通过网页提交下载任务 =====
  interface LanServerStatus {
    running: boolean;
    port: number;
    addresses: string[];
  }

  const [lanServerStatus, setLanServerStatus] =
    useState<LanServerStatus | null>(null);
  const [lanPortInput, setLanPortInput] = useState("10130");
  const [lanToggling, setLanToggling] = useState(false);
  // 用户正在编辑端口时，不让 settings 回流覆盖输入框
  const lanInputsDirtyRef = useRef(false);

  // settings 从后端加载完成后同步本地输入框（仅在用户未编辑时）
  useEffect(() => {
    if (!lanInputsDirtyRef.current) {
      setLanPortInput(String(settings.lan_server_port || 10130));
    }
  }, [settings]);

  const refreshLanServerStatus = useCallback(async () => {
    try {
      const s = await invoke<LanServerStatus>("lan_download_server_status");
      setLanServerStatus(s);
    } catch (_e) {
      setLanServerStatus(null);
    }
  }, []);

  // 页面挂载时查一次运行状态（后端重启会自动恢复站点）
  useEffect(() => {
    void refreshLanServerStatus();
  }, [refreshLanServerStatus]);

  const parseLanConfig = useCallback((): number | null => {
    const port = Number.parseInt(lanPortInput, 10);
    if (!Number.isInteger(port) || port < 1024 || port > 65535) {
      toast.error("端口需为 1024-65535 之间的数字");
      return null;
    }
    return port;
  }, [lanPortInput]);

  // 开/关站：开站先保存设置再启动服务；关站直接停止
  const toggleLanServer = useCallback(async () => {
    if (lanToggling) return;
    setLanToggling(true);
    try {
      if (settings.lan_server_enabled) {
        await invoke("lan_download_server_stop");
        updateSettings({ ...settings, lan_server_enabled: false });
        toast.success("局域网下载站已停止");
      } else {
        const port = parseLanConfig();
        if (port === null) return;
        await updateSettings({
          ...settings,
          lan_server_enabled: true,
          lan_server_port: port,
        });
        await invoke("lan_download_server_start", { port });
        toast.success(`局域网下载站已启动（端口 ${port}）`);
      }
      await refreshLanServerStatus();
    } catch (e) {
      console.error("[lan_download] 启停失败:", e);
      toast.error(`操作失败：${String(e)}`);
    } finally {
      setLanToggling(false);
    }
  }, [
    lanToggling,
    parseLanConfig,
    refreshLanServerStatus,
    settings,
    updateSettings,
  ]);

  // 修改端口后应用：保存设置；站点运行中则重启生效
  const applyLanConfig = useCallback(async () => {
    const port = parseLanConfig();
    if (port === null) return;
    try {
      await updateSettings({
        ...settings,
        lan_server_port: port,
      });
      lanInputsDirtyRef.current = false;
      if (lanServerStatus?.running) {
        await invoke("lan_download_server_stop");
        await invoke("lan_download_server_start", { port });
        toast.success("端口已应用，下载站已重启");
      } else {
        toast.success("配置已保存");
      }
      await refreshLanServerStatus();
    } catch (e) {
      console.error("[lan_download] 应用配置失败:", e);
      toast.error(`操作失败：${String(e)}`);
    }
  }, [
    lanServerStatus?.running,
    parseLanConfig,
    refreshLanServerStatus,
    settings,
    updateSettings,
  ]);

  // 复制局域网地址（发给同事）
  const copyLanAddresses = useCallback(async () => {
    const list = lanServerStatus?.addresses ?? [];
    if (list.length === 0) return;
    try {
      await navigator.clipboard.writeText(list.join("\n"));
      toast.success(`已复制 ${list.length} 个局域网地址`);
    } catch (_e) {
      toast.error("复制失败，请手动选择地址复制");
    }
  }, [lanServerStatus]);

  const lanConfigDirty =
    lanPortInput !== String(settings.lan_server_port || 10130);

  // 切换并发数
  const handleConcurrentChange = useCallback(
    (value: string) => {
      updateSettings({ ...settings, max_concurrent: parseInt(value, 10) });
    },
    [settings, updateSettings],
  );

  const urlCount = useMemo(() => {
    return urlInput.split("\n").filter((u) => u.trim().startsWith("http"))
      .length;
  }, [urlInput]);

  const content = (
    <Tabs
      defaultValue="tasks"
      value={activeTab}
      onValueChange={setActiveTab}
      className="flex-1 flex flex-col min-h-0"
    >
      <TabsList
        className={`w-full ${(subPage || embedded) && "!bg-transparent !p-0 !h-auto !rounded-none justify-start gap-4 border-b pb-3 mb-0"}`}
      >
        <TabsTrigger
          value="tasks"
          className={`flex items-center gap-2 ${(subPage || embedded) && "!flex-none !rounded-none !bg-transparent !shadow-none data-[state=active]:!bg-transparent data-[state=active]:!text-foreground data-[state=active]:!shadow-none text-muted-foreground hover:text-foreground !px-1 !py-1 text-xs"}`}
        >
          <LuDownload className="w-4 h-4" />
          任务列表
          {stats.downloading > 0 && (
            <Badge variant="secondary" className="ml-1 text-[10px] h-4 px-1.5">
              {stats.downloading}
            </Badge>
          )}
        </TabsTrigger>
        <TabsTrigger
          value="settings"
          className={`flex items-center gap-2 ${(subPage || embedded) && "!flex-none !rounded-none !bg-transparent !shadow-none data-[state=active]:!bg-transparent data-[state=active]:!text-foreground data-[state=active]:!shadow-none text-muted-foreground hover:text-foreground !px-1 !py-1 text-xs"}`}
        >
          <LuSettings className="w-4 h-4" />
          下载设置
        </TabsTrigger>
      </TabsList>

      <TabsContent
        value="tasks"
        className="flex-1 flex flex-col mt-4 gap-4 min-h-0"
      >
        {/* 保底登录窗口等待登录横幅（2026-12-16）：弹出登录窗口后持续提示，
            点「重试」重新发起下载；下载成功或手动关闭才消失 */}
        {loginHelper && (
          <div className="bg-amber-50 dark:bg-amber-950/40 border border-amber-300 dark:border-amber-700 rounded-lg p-3 flex items-center gap-3 shrink-0">
            <LuLightbulb className="w-5 h-5 text-amber-600 dark:text-amber-400 shrink-0" />
            <div className="min-w-0 flex-1">
              <p className="text-sm font-medium text-amber-800 dark:text-amber-300">
                等待登录：已打开登录窗口
                {loginHelper.platform
                  ? `（${
                      {
                        douyin: "抖音",
                        tiktok: "TikTok",
                        bilibili: "B站",
                      }[loginHelper.platform] ?? "YouTube"
                    }）`
                  : ""}
                ，请先在窗口里登录
              </p>
              <p className="text-xs text-amber-700 dark:text-amber-400/80 mt-0.5">
                登录完成后点「重试」继续下载；此提示保留到下载成功或你手动关闭
              </p>
            </div>
            <div className="flex items-center gap-2 shrink-0">
              <Button
                size="sm"
                onClick={() => {
                  let targetId = loginHelper.taskId ?? null;
                  if (!targetId || !tasks.some((t) => t.id === targetId)) {
                    // 事件没带任务 id 或任务已不在列表：找最新的失败任务兜底
                    targetId =
                      tasks.find((t) => t.status === "error")?.id ?? null;
                  }
                  if (targetId) {
                    // 保留横幅（循环等待登录）：重试成功自动清除；再失败提示仍在
                    retryTask(targetId);
                  }
                }}
              >
                <LuRotateCcw className="w-4 h-4 mr-1" />
                重试
              </Button>
              <Button variant="ghost" size="sm" onClick={dismissLoginHelper}>
                知道了
              </Button>
            </div>
          </div>
        )}
        {/* 链接输入区 */}
        <div className="bg-card border rounded-lg p-4 shrink-0">
          <div className="flex items-center gap-2 mb-2">
            <LuLink className="w-4 h-4 text-muted-foreground" />
            <span className="text-sm font-medium">粘贴链接下载</span>
          </div>
          <p className="text-xs text-muted-foreground mb-3">
            支持 YouTube、抖音、B站、Twitter 等 1000+ 网站，每行一个链接
          </p>
          <Textarea
            placeholder="粘贴视频链接，每行一个&#10;例如：&#10;https://www.youtube.com/watch?v=xxx&#10;https://www.douyin.com/video/xxx"
            value={urlInput}
            onChange={(e) => setUrlInput(e.target.value)}
            className="h-24 resize-none font-mono text-xs"
          />
          <div className="flex items-center justify-between mt-3">
            <div className="flex items-center gap-3">
              <span className="text-xs text-muted-foreground">
                {urlCount} 个链接
              </span>
              <button
                type="button"
                role="switch"
                aria-checked={settings.auto_paste_download}
                onClick={toggleAutoPaste}
                className={`relative inline-flex h-4 w-7 items-center rounded-full transition-colors ${
                  settings.auto_paste_download ? "bg-primary" : "bg-muted"
                }`}
                title="开启后复制视频链接自动添加到下载队列"
              >
                <span
                  className={`inline-block h-3 w-3 transform rounded-full bg-white transition-transform ${
                    settings.auto_paste_download
                      ? "translate-x-3.5"
                      : "translate-x-0.5"
                  }`}
                />
              </button>
              <span className="text-xs text-muted-foreground">
                复制自动下载
              </span>
            </div>
            <div className="flex items-center gap-2">
              <Button
                variant="outline"
                size="sm"
                onClick={async () => {
                  const count = await pasteAndDownload();
                  if (count > 0) {
                    toast.success(`已从剪贴板添加 ${count} 个任务`);
                  } else {
                    toast.info("剪贴板没有视频链接");
                  }
                }}
              >
                粘贴并下载
              </Button>
              <Button onClick={handleStartDownload} size="sm">
                <LuPlay className="w-4 h-4 mr-1" />
                开始下载
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={profileLoading}
                title="粘贴账号主页链接（tiktok.com/@用户名、youtube.com/@频道、bilibili.com/space 等），展开该账号全部视频逐个入队"
                onClick={handleDownloadProfile}
              >
                {profileLoading ? (
                  <LuLoader className="w-4 h-4 mr-1 animate-spin" />
                ) : (
                  <LuLink className="w-4 h-4 mr-1" />
                )}
                {profileLoading ? "展开中..." : "主页全部视频"}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                disabled={snifferLoadingList || snifferLaunching.size > 0}
                title="打开开启了视频嗅探的云端账号浏览器（下载 / 登录用）；单一默认账号直接拉起，多个默认账号弹窗 3 秒倒计时确认。Shift+点击强制弹出账号选择器"
                onClick={(e) => void handleLaunchSnifferBrowser(e.shiftKey)}
              >
                {snifferLoadingList || snifferLaunching.size > 0 ? (
                  <LuLoader className="w-4 h-4 mr-1 animate-spin" />
                ) : (
                  <LuGlobe className="w-4 h-4 mr-1" />
                )}
                {snifferLaunching.size > 0
                  ? `启动中(${snifferLaunching.size})`
                  : snifferLoadingList
                    ? "查找账号..."
                    : "下载登录助手"}
              </Button>
              <Popover
                open={snifferStatsOpen}
                onOpenChange={setSnifferStatsOpen}
              >
                <PopoverTrigger asChild>
                  <Button
                    variant="outline"
                    size="sm"
                    title="我已开启「视频嗅探」的账号（只统计归属人=当前登录用户的账号）；下载提取 Cookie 只会从这些账号里找"
                  >
                    {snifferStatsLoading ? (
                      <LuLoader className="w-4 h-4 mr-1 animate-spin" />
                    ) : (
                      <LuEye className="w-4 h-4 mr-1" />
                    )}
                    嗅探账号 {snifferStats.length}
                  </Button>
                </PopoverTrigger>
                <PopoverContent className="w-80 p-3" align="end">
                  <div className="flex items-center justify-between mb-2">
                    <span className="text-sm font-medium">
                      已开启视频嗅探的账号（{snifferStats.length}）
                    </span>
                    <Button
                      variant="ghost"
                      size="sm"
                      className="h-7 px-2"
                      disabled={snifferStatsLoading}
                      title="刷新列表"
                      onClick={() => void loadSnifferStats()}
                    >
                      <LuRefreshCw
                        className={cn(
                          "w-3.5 h-3.5",
                          snifferStatsLoading && "animate-spin",
                        )}
                      />
                    </Button>
                  </div>
                  {snifferStats.length === 0 ? (
                    <p className="text-xs text-muted-foreground py-4 text-center">
                      {snifferStatsLoading
                        ? "加载中..."
                        : "没有已开启视频嗅探的账号——到「云端账号」页编辑你的账号，打开「视频嗅探」开关"}
                    </p>
                  ) : (
                    <ScrollArea className="max-h-64">
                      <div className="space-y-1 pr-2">
                        {snifferStats.map((a) => (
                          <div
                            key={a.id}
                            className="rounded-md border border-border px-3 py-2"
                          >
                            <span className="block truncate text-sm font-medium">
                              {a.account_name || a.id}
                              {a.account_nickname &&
                              a.account_nickname !== a.account_name
                                ? `（${a.account_nickname}）`
                                : ""}
                            </span>
                            <span className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
                              {a.platform && <span>{a.platform}</span>}
                              {a.phone_id && <span>手机 {a.phone_id}</span>}
                              <span>
                                {a.cookie_updated_at
                                  ? `Cookie ${a.cookie_updated_at.slice(0, 16).replace("T", " ")}`
                                  : "Cookie 未更新"}
                              </span>
                            </span>
                          </div>
                        ))}
                      </div>
                    </ScrollArea>
                  )}
                </PopoverContent>
              </Popover>
              <Popover open={helpOpen} onOpenChange={setHelpOpen}>
                <PopoverTrigger asChild>
                  <Button
                    variant="outline"
                    size="sm"
                    title="下载使用说明（新手必看）"
                  >
                    <LuInfo className="w-4 h-4 mr-1" />
                    使用说明
                  </Button>
                </PopoverTrigger>
                <PopoverContent className="w-[420px] p-0" align="end">
                  <ScrollArea className="max-h-[70vh]">
                    <div className="p-4 space-y-4 text-sm">
                      <div>
                        <p className="font-medium mb-1.5">
                          ① 怎么下载（3 步搞定）
                        </p>
                        <ol className="list-decimal list-inside text-xs text-muted-foreground space-y-1">
                          <li>把视频链接粘贴到上面的框里，一行一个</li>
                          <li>
                            点「开始下载」；链接在剪贴板里就直接点「粘贴并下载」
                          </li>
                          <li>等进度条走完，视频自动保存到下载目录</li>
                        </ol>
                      </div>
                      <div>
                        <p className="font-medium mb-1.5">
                          ② 提示「要登录」怎么办
                        </p>
                        <ol className="list-decimal list-inside text-xs text-muted-foreground space-y-1">
                          <li>
                            点「下载登录助手」按钮，会弹出一个小浏览器窗口
                          </li>
                          <li>
                            在这个小窗里登录对应平台（YouTube / 抖音 / TikTok /
                            B站）
                          </li>
                          <li>回到下载页点「重试」，就能继续下载</li>
                        </ol>
                      </div>
                      <div>
                        <p className="font-medium mb-1.5">
                          ③ 「嗅探账号」是什么
                        </p>
                        <p className="text-xs text-muted-foreground leading-relaxed">
                          到「云端账号」页编辑账号，打开「视频嗅探」开关。
                          开了的账号下载时自动使用它的登录状态，不用每次手动登录。
                          「嗅探账号 N」按钮可以查看哪些账号开了；
                          「下载登录助手」按钮平时用来打开账号浏览器，
                          没有任何嗅探账号时会直接打开登录小窗。
                        </p>
                      </div>
                      <div>
                        <p className="font-medium mb-1.5">④ 常见提示怎么看</p>
                        <ul className="text-xs text-muted-foreground space-y-1.5">
                          <li>
                            「等待登录」橙色横幅：按提示去登录窗口登录，
                            登录完点横幅上的「重试」；下载成功后横幅自动消失
                          </li>
                          <li>
                            任务行有提示文字：照着做就行；
                            点「重试」按钮可重新下载失败的任务
                          </li>
                          <li>
                            右上角设置里可调：最大分辨率（清晰度）、
                            同时下载数、失败重试次数（失败自动重试几次）
                          </li>
                        </ul>
                      </div>
                    </div>
                  </ScrollArea>
                </PopoverContent>
              </Popover>
            </div>
          </div>
        </div>

        {/* 下载统计 */}
        <div className="grid grid-cols-5 gap-2 shrink-0">
          <div className="bg-card border rounded-lg p-3 text-center">
            <div className="text-xl font-bold text-primary">
              {stats.downloading}
            </div>
            <div className="text-xs text-muted-foreground">下载中</div>
          </div>
          <div className="bg-card border rounded-lg p-3 text-center">
            <div className="text-xl font-bold">{stats.waiting}</div>
            <div className="text-xs text-muted-foreground">等待中</div>
          </div>
          <div className="bg-card border rounded-lg p-3 text-center">
            <div className="text-xl font-bold text-warning">{stats.paused}</div>
            <div className="text-xs text-muted-foreground">已暂停</div>
          </div>
          <div className="bg-card border rounded-lg p-3 text-center">
            <div className="text-xl font-bold text-success">
              {stats.completed}
            </div>
            <div className="text-xs text-muted-foreground">已完成</div>
          </div>
          <div className="bg-card border rounded-lg p-3 text-center">
            <div className="text-xl font-bold text-destructive">
              {stats.failed}
            </div>
            <div className="text-xs text-muted-foreground">失败</div>
          </div>
        </div>

        {/* 任务列表 */}
        <div className="flex items-center justify-between shrink-0">
          <div className="flex items-center gap-2">
            {updatingTool && updateStatus && (
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <LuLoader className="w-3.5 h-3.5 animate-spin" />
                <span>{updateStatus}</span>
                {combinedToolInfo && (
                  <span>
                    {(combinedToolInfo.downloaded / 1024 / 1024).toFixed(1)} /{" "}
                    {combinedToolInfo.total > 0
                      ? (combinedToolInfo.total / 1024 / 1024).toFixed(1)
                      : "?"}{" "}
                    MB
                  </span>
                )}
              </div>
            )}
            {downloadingTools.length > 0 && combinedToolInfo && (
              <Progress
                value={
                  combinedToolInfo.total > 0
                    ? (combinedToolInfo.downloaded / combinedToolInfo.total) *
                      100
                    : 0
                }
                className="w-24 h-2"
              />
            )}
            <Button
              variant="outline"
              size="sm"
              onClick={handleUpdateTool}
              disabled={updatingTool}
              title={
                lastUpdateCheck > 0
                  ? `上次升级检测: ${formatUpdateCheckTime(lastUpdateCheck)}（每天首次下载自动检测）`
                  : "更新 yt-dlp（每天首次下载时自动检测升级）"
              }
            >
              {updatingTool ? (
                <LuLoader className="w-4 h-4 mr-1 animate-spin" />
              ) : (
                <LuRefreshCw className="w-4 h-4 mr-1" />
              )}
              {updatingTool ? "更新中" : "更新工具"}
              {!updatingTool && (
                <span className="ml-1 text-[10px] text-muted-foreground">
                  {formatUpdateCheckTime(lastUpdateCheck)}
                </span>
              )}
            </Button>
            <Button variant="ghost" size="sm" onClick={loadTasks}>
              <LuRefreshCw className="w-4 h-4 mr-1" />
              刷新
            </Button>
          </div>
          <div className="flex items-center gap-1">
            <Button
              variant="ghost"
              size="sm"
              onClick={pauseAll}
              disabled={stats.downloading + stats.waiting === 0}
              title="全部暂停"
            >
              <LuPause className="w-3.5 h-3.5 mr-1" />
              全部暂停
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={retryAll}
              disabled={stats.failed + stats.paused === 0}
              title="全部重试"
            >
              <LuRotateCcw className="w-3.5 h-3.5 mr-1" />
              全部重试
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={clearFinished}
              disabled={stats.completed + stats.failed === 0}
              title="清除已完成"
            >
              <LuTrash2 className="w-3.5 h-3.5 mr-1" />
              清除已完成
            </Button>
            <Button
              variant="ghost"
              size="sm"
              onClick={() => {
                void (async () => {
                  const ok = await confirmDialog("确定要删除全部任务吗？", {
                    kind: "danger",
                  });
                  if (ok) deleteAll();
                })();
              }}
              disabled={tasks.length === 0}
              className="text-destructive hover:text-destructive"
              title="全部删除"
            >
              <LuX className="w-3.5 h-3.5 mr-1" />
              全部删除
            </Button>
            <Button variant="ghost" size="sm" onClick={handleOpenDir}>
              <LuFolderOpen className="w-4 h-4 mr-1" />
              打开目录
            </Button>
          </div>
        </div>

        {/* Radix ScrollArea 的 viewport 内层 div 是 display:table，最小宽度随内容增长：
            超长无空格字符串（视频链接、yt-dlp 报错）会把它撑出视口并挤出按钮。
            blockViewport 让该层回到 block 布局，truncate/break-all 才能生效。 */}
        <ScrollArea blockViewport className="flex-1 min-h-0 border rounded-lg">
          {tasks.length === 0 ? (
            <div className="flex flex-col items-center justify-center py-16 text-muted-foreground">
              <LuDownload className="w-12 h-12 mb-3 opacity-30" />
              <p className="text-sm">暂无下载任务</p>
              <p className="text-xs mt-1">粘贴视频链接开始下载</p>
            </div>
          ) : (
            <div className="divide-y">
              {tasks.slice(0, visibleTaskCount).map((task, idx) => {
                // 第一个等待中的任务显示工具下载进度
                const showToolProgress =
                  downloadingTools.length > 0 &&
                  combinedToolInfo &&
                  task.status === "waiting" &&
                  idx === tasks.findIndex((t) => t.status === "waiting");
                return (
                  <TaskRow
                    key={task.id}
                    task={task}
                    onPause={pauseTask}
                    onResume={resumeTask}
                    onRetry={retryTask}
                    onDelete={deleteTask}
                    onCancel={handleCancel}
                    onOpenFile={openFile}
                    onOpenDir={openDir}
                    toolDownloadInfo={
                      showToolProgress ? combinedToolInfo : null
                    }
                    aiRewriteEnabled={canAiRewrite}
                    onSendAiRewrite={sendToAiRewrite}
                    onViewAiRewriteResult={onViewAiRewriteResult}
                    aiRewriteProgress={
                      task.filename
                        ? aiRewriteSent.get(task.filename)
                        : undefined
                    }
                  />
                );
              })}
              {tasks.length > visibleTaskCount && (
                <div className="flex justify-center py-3">
                  <Button
                    variant="outline"
                    size="sm"
                    onClick={() => setVisibleTaskCount((c) => c + 100)}
                  >
                    显示更多（还有 {tasks.length - visibleTaskCount} 条）
                  </Button>
                </div>
              )}
            </div>
          )}
        </ScrollArea>
      </TabsContent>

      <TabsContent
        value="settings"
        className="flex-1 mt-4 space-y-6 min-h-0 overflow-auto"
      >
        <div className="bg-card border rounded-lg p-4 space-y-5">
          <h3 className="text-sm font-medium mb-2">下载设置</h3>

          {/* 下载目录 */}
          <div className="space-y-2">
            <Label>下载目录</Label>
            <div className="flex gap-2">
              <Input
                value={settings.download_dir}
                readOnly
                placeholder="默认下载目录"
                className="flex-1"
              />
              <Button variant="outline" onClick={handleChooseDir}>
                <LuFolderOpen className="w-4 h-4 mr-1" />
                选择
              </Button>
            </div>
          </div>

          {/* 最大分辨率 / 同时下载数 / 失败重试次数（2026-12-16 用户要求一行三列） */}
          <div className="grid grid-cols-3 gap-4">
            <div className="space-y-2">
              <Label>最大分辨率</Label>
              <Select
                value={settings.max_height.toString()}
                onValueChange={(v) =>
                  updateSettings({ ...settings, max_height: parseInt(v, 10) })
                }
              >
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="0">最高画质</SelectItem>
                  <SelectItem value="2160">4K (2160p)</SelectItem>
                  <SelectItem value="1440">2K (1440p)</SelectItem>
                  <SelectItem value="1080">1080p</SelectItem>
                  <SelectItem value="720">720p</SelectItem>
                  <SelectItem value="480">480p</SelectItem>
                  <SelectItem value="360">360p</SelectItem>
                </SelectContent>
              </Select>
            </div>

            <div className="space-y-2">
              <Label>同时下载数</Label>
              <Select
                value={settings.max_concurrent.toString()}
                onValueChange={handleConcurrentChange}
              >
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="0">无限制</SelectItem>
                  <SelectItem value="1">1 个</SelectItem>
                  <SelectItem value="2">2 个</SelectItem>
                  <SelectItem value="3">3 个</SelectItem>
                  <SelectItem value="5">5 个</SelectItem>
                  <SelectItem value="10">10 个</SelectItem>
                  <SelectItem value="20">20 个</SelectItem>
                  <SelectItem value="50">50 个</SelectItem>
                </SelectContent>
              </Select>
            </div>

            <div className="space-y-2">
              <Label>失败重试次数</Label>
              <Select
                value={Number(settings.max_retries ?? 2).toString()}
                onValueChange={(v) =>
                  updateSettings({ ...settings, max_retries: parseInt(v, 10) })
                }
              >
                <SelectTrigger>
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="0">不重试</SelectItem>
                  <SelectItem value="1">1 次</SelectItem>
                  <SelectItem value="2">2 次（默认）</SelectItem>
                  <SelectItem value="3">3 次</SelectItem>
                  <SelectItem value="5">5 次</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>

          {/* 文件名组成六开关（2026-12-02）：拼接顺序按勾选顺序 */}
          <div className="space-y-2">
            <Label>文件名组成</Label>
            <div className="grid grid-cols-3 gap-x-4 gap-y-2">
              {FILENAME_PARTS.map((item) => {
                const on = settings[item.key];
                const orderNo = orderedFilenameParts.indexOf(item.key);
                return (
                  <div key={item.key} className="flex items-center gap-3">
                    <button
                      type="button"
                      role="switch"
                      aria-checked={on}
                      onClick={() => toggleFilenamePart(item.key)}
                      className={`relative inline-flex h-4 w-7 items-center rounded-full transition-colors ${
                        on ? "bg-primary" : "bg-muted"
                      }`}
                      title={`文件名包含${item.label}${item.key === "filename_include_upload_date" ? "（平台不提供上传日期时该段显示 NA）" : item.key === "filename_include_view_count" ? "（下载时播放量，平台不提供时显示 NA）" : item.key === "filename_include_platform" ? "（如 Youtube/TikTok）" : ""}`}
                    >
                      <span
                        className={`inline-block h-3 w-3 transform rounded-full bg-white transition-transform ${
                          on ? "translate-x-3.5" : "translate-x-0.5"
                        }`}
                      />
                    </button>
                    <span className="text-xs text-muted-foreground">
                      {on && orderNo >= 0 && (
                        <span className="mr-1 font-medium text-foreground">
                          {orderNo + 1}.
                        </span>
                      )}
                      {item.label}
                    </span>
                  </div>
                );
              })}
            </div>
            <p className="text-xs text-muted-foreground">
              当前文件名：{filenamePreview}
              <span className="ml-2 opacity-70">
                （按勾选顺序排列，先勾的排前面）
              </span>
              {!settings.filename_include_video_id &&
                !settings.filename_include_title &&
                "（无标题/ID，同名视频可能互相覆盖）"}
            </p>
          </div>

          {/* 下载封面（2026-12-02 可选开关） */}
          <div className="space-y-2">
            <Label>下载封面</Label>
            <div className="flex items-center gap-3">
              <button
                type="button"
                role="switch"
                aria-checked={settings.download_thumbnail}
                onClick={toggleDownloadThumbnail}
                className={`relative inline-flex h-4 w-7 items-center rounded-full transition-colors ${
                  settings.download_thumbnail ? "bg-primary" : "bg-muted"
                }`}
                title="开启后同时保存视频封面（与视频同名 jpg，放同一目录）"
              >
                <span
                  className={`inline-block h-3 w-3 transform rounded-full bg-white transition-transform ${
                    settings.download_thumbnail
                      ? "translate-x-3.5"
                      : "translate-x-0.5"
                  }`}
                />
              </button>
              <span className="text-xs text-muted-foreground">
                {settings.download_thumbnail
                  ? "保存封面（与视频同名 jpg）"
                  : "不保存封面"}
              </span>
            </div>
          </div>

          {/* 局域网下载站（2026-12-12）：同事通过网页提交下载任务，用这台机器下载后直接传回 */}
          <div className="space-y-3 border-t pt-4">
            <div className="flex items-center justify-between">
              <Label>局域网下载站</Label>
              <div className="flex items-center gap-2">
                {lanServerStatus?.running && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-primary/10 px-2 py-0.5 text-xs text-primary">
                    <span className="size-1.5 rounded-full bg-primary" />
                    运行中 · 端口 {lanServerStatus.port}
                  </span>
                )}
              </div>
            </div>
            <div className="flex items-center gap-3">
              <button
                type="button"
                role="switch"
                aria-checked={settings.lan_server_enabled}
                disabled={lanToggling}
                onClick={() => void toggleLanServer()}
                className={`relative inline-flex h-4 w-7 items-center rounded-full transition-colors ${
                  settings.lan_server_enabled ? "bg-primary" : "bg-muted"
                }`}
                title={
                  settings.lan_server_enabled
                    ? "点击停止局域网下载站"
                    : "点击启动局域网下载站"
                }
              >
                <span
                  className={`inline-block h-3 w-3 transform rounded-full bg-white transition-transform ${
                    settings.lan_server_enabled
                      ? "translate-x-3.5"
                      : "translate-x-0.5"
                  }`}
                />
              </button>
              <span className="text-xs text-muted-foreground">
                {lanToggling
                  ? "正在切换..."
                  : settings.lan_server_enabled
                    ? lanServerStatus?.running
                      ? "同事可在浏览器打开下方地址提交下载"
                      : "已开启（等待服务启动，或重启应用恢复）"
                    : "关闭（开启后占用一个局域网端口）"}
              </span>
            </div>
            <p className="text-xs text-muted-foreground">
              开启后，同一局域网的同事用浏览器打开下方地址，粘贴视频链接（可批量），任务进入和本机一致的下载队列；完成后在网页里点「保存到我的电脑」，文件自动存入同事浏览器的下载位置（浏览器设置里可改为桌面）。局域网环境免登录，无访问码。
            </p>
            <div className="flex items-center gap-2">
              <span className="w-24 shrink-0 text-xs text-muted-foreground">
                端口
              </span>
              <Input
                className="h-8 w-28"
                value={lanPortInput}
                onChange={(e) => {
                  lanInputsDirtyRef.current = true;
                  setLanPortInput(e.target.value);
                }}
                placeholder="10130"
                inputMode="numeric"
              />
            </div>
            <div className="flex items-center gap-2">
              {lanConfigDirty && (
                <Button
                  variant="outline"
                  size="sm"
                  className="h-7"
                  onClick={() => void applyLanConfig()}
                >
                  应用配置
                </Button>
              )}
            </div>
            {lanServerStatus?.running &&
              (lanServerStatus.addresses?.length ?? 0) > 0 && (
                <div className="space-y-1.5 rounded-md border bg-muted/40 p-2.5">
                  <p className="text-xs font-medium">局域网访问地址</p>
                  {lanServerStatus.addresses.map((addr) => (
                    <div
                      key={addr}
                      className="flex items-center gap-2 font-mono text-xs"
                    >
                      <span className="min-w-0 flex-1 truncate">{addr}</span>
                      <button
                        type="button"
                        className="shrink-0 text-muted-foreground transition-colors hover:text-primary"
                        title="复制地址"
                        onClick={() => {
                          void navigator.clipboard
                            .writeText(addr)
                            .then(() => toast.success(`已复制 ${addr}`))
                            .catch(() => toast.error("复制失败"));
                        }}
                      >
                        <LuCopy className="size-3.5" />
                      </button>
                    </div>
                  ))}
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 mt-1 w-full"
                    onClick={() => void copyLanAddresses()}
                  >
                    <LuCopy className="mr-1 size-3.5" />
                    复制全部地址发给同事
                  </Button>
                </div>
              )}
          </div>

          {/* 下载代理 */}
          <div className="space-y-2">
            <Label>下载代理</Label>
            <Button
              variant="outline"
              role="combobox"
              aria-expanded={proxySelectOpen}
              onClick={() => setProxySelectOpen(true)}
              className="h-9 w-full justify-between px-3 font-normal"
            >
              <span className="min-w-0 flex-1 truncate text-left">
                {proxyLabel}
              </span>
              <LuChevronsUpDown className="ml-2 size-4 shrink-0 opacity-50" />
            </Button>
            {settings.proxy_id === null && (
              <p className="text-xs text-muted-foreground">
                跟随模式：自动跟随实际提供 Cookie 的账号（前台运行窗口 →
                云端清单第一个账号）的后台登录节点，都不可用时直连
              </p>
            )}
            {settings.proxy_id === "follow" && (
              <p className="text-xs text-muted-foreground">
                跟随模式：自动跟随实际提供 Cookie 的账号（前台运行窗口 →
                云端清单第一个账号）的后台登录节点，都不可用时直连
              </p>
            )}
            {settings.proxy_id === "direct" && (
              <p className="text-xs text-muted-foreground">
                视频下载将直连（不使用代理）
              </p>
            )}
            {settings.proxy_id &&
              settings.proxy_id !== "direct" &&
              settings.proxy_id !== "follow" && (
                <p className="text-xs text-muted-foreground">
                  视频下载将通过所选代理进行
                </p>
              )}
          </div>

          {/* 下载代理选择弹窗（公共 ProxyPickerDialog）：
              companyId=null 展示默认公司云端代理（与 bwbrowser_sync_proxies_to_local
              同步范围一致）；选中云端节点后在 handleProxySelection 里同步到本地并
              映射为本地 uuid 写入 settings.proxy_id。
              打开时顺带刷新本地列表，保证按钮文案回显（跟随/直连/代理名）不过期 */}
          <ProxyPickerDialog
            open={proxySelectOpen}
            onOpenChange={(open) => {
              setProxySelectOpen(open);
              if (open) void loadProxies();
            }}
            companyId={null}
            headerTitle="下载代理"
            confirmLabel="选用"
            followLabel="跟随 Cookie 源账号（推荐）"
            initialFollow={settings.proxy_id === null}
            initialSelectedId={
              settings.proxy_id === "direct" ? "__direct__" : null
            }
            initialProxyNode={
              settings.proxy_id === null ||
              settings.proxy_id === "direct" ||
              settings.proxy_id === "follow"
                ? null
                : (() => {
                    const p = proxyList.find((x) => x.id === settings.proxy_id);
                    // 本地代理按 host:port 在云端列表里找等价节点预选
                    // （公共组件 host:port 匹配不区分协议，vless/trojan 同 IP:端口也能命中）
                    return p ? `${p.host}:${p.port}` : null;
                  })()
            }
            onConfirm={(selection) => handleProxySelection(selection)}
          />

          {/* Cookie 来源（唯一来源：嗅探窗口直取） */}
          <div className="space-y-2">
            <div className="flex items-center justify-between py-2">
              <div className="space-y-0.5">
                <Label>Cookie 来源（嗅探窗口）</Label>
                <p className="text-xs text-muted-foreground">
                  {cookieSourceSummary}
                </p>
              </div>
            </div>
            <div className="flex items-center justify-between pl-1 py-1 border-t">
              <div className="text-xs text-muted-foreground space-y-1">
                <div>
                  在目标平台已登录的窗口里点嗅探「下载」按钮 →
                  自动用该窗口的登录态； 手填/批量入口不提取
                  Cookie（访客模式下载）
                </div>
                <div>
                  {lastCookieTime > 0
                    ? `上次获取: ${formatCookieTime(lastCookieTime)}`
                    : "尚未获取 Cookie"}
                </div>
              </div>
            </div>
          </div>
        </div>

        {/* 下载工具状态 */}
        <div className="bg-card border rounded-lg p-4 space-y-4">
          <div className="flex items-center justify-between">
            <h3 className="text-sm font-medium">下载工具</h3>
            <Button variant="ghost" size="sm" onClick={checkTools}>
              <LuRefreshCw className="w-3.5 h-3.5 mr-1" />
              刷新
            </Button>
          </div>

          <div className="space-y-3">
            {/* yt-dlp */}
            <div className="p-2 bg-muted/30 rounded-md space-y-2">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-3">
                  <div
                    className={`w-2 h-2 rounded-full ${
                      toolStatus?.yt_dlp ? "bg-success" : "bg-destructive"
                    }`}
                  />
                  <div>
                    <div className="text-sm font-medium">yt-dlp</div>
                    <div className="text-xs text-muted-foreground">
                      {toolStatus?.yt_dlp
                        ? toolStatus.yt_dlp_version
                          ? `v${toolStatus.yt_dlp_version}`
                          : "已就绪"
                        : "未安装"}
                    </div>
                  </div>
                </div>
                {toolStatus?.yt_dlp ? (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={downloadingTools.includes("yt-dlp")}
                    onClick={async () => {
                      setToolDownloadProgress((prev) => ({
                        ...prev,
                        "yt-dlp": 0,
                      }));
                      setDownloadingTools(["yt-dlp"]);
                      const ok = await downloadYtDlp();
                      setDownloadingTools([]);
                      if (ok) {
                        toast.success("yt-dlp 更新成功");
                        checkTools();
                      } else {
                        toast.error("yt-dlp 更新失败");
                      }
                    }}
                  >
                    {downloadingTools.includes("yt-dlp") ? "更新中..." : "更新"}
                  </Button>
                ) : (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={downloadingTools.includes("yt-dlp")}
                    onClick={async () => {
                      setToolDownloadProgress((prev) => ({
                        ...prev,
                        "yt-dlp": 0,
                      }));
                      setDownloadingTools(["yt-dlp"]);
                      const ok = await downloadYtDlp();
                      setDownloadingTools([]);
                      if (ok) {
                        toast.success("yt-dlp 下载完成");
                        checkTools();
                      } else {
                        toast.error("yt-dlp 下载失败");
                      }
                    }}
                  >
                    {downloadingTools.includes("yt-dlp") ? "下载中..." : "下载"}
                  </Button>
                )}
              </div>
              {downloadingTools.includes("yt-dlp") && (
                <div className="space-y-1">
                  <Progress
                    value={toolDownloadProgress["yt-dlp"] || 0}
                    className="h-1.5"
                  />
                  <div className="text-xs text-muted-foreground text-right">
                    {(toolDownloadProgress["yt-dlp"] || 0).toFixed(1)}%
                  </div>
                </div>
              )}
            </div>

            {/* ffmpeg */}
            <div className="p-2 bg-muted/30 rounded-md space-y-2">
              <div className="flex items-center justify-between">
                <div className="flex items-center gap-3">
                  <div
                    className={`w-2 h-2 rounded-full ${
                      toolStatus?.ffmpeg ? "bg-success" : "bg-destructive"
                    }`}
                  />
                  <div>
                    <div className="text-sm font-medium">ffmpeg</div>
                    <div className="text-xs text-muted-foreground">
                      {toolStatus?.ffmpeg
                        ? toolStatus.ffmpeg_version
                          ? `v${toolStatus.ffmpeg_version}`
                          : "已就绪"
                        : "未安装（视频合并需要）"}
                    </div>
                  </div>
                </div>
                {toolStatus?.ffmpeg ? (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={downloadingTools.includes("ffmpeg")}
                    onClick={async () => {
                      setToolDownloadProgress((prev) => ({
                        ...prev,
                        ffmpeg: 0,
                      }));
                      setDownloadingTools(["ffmpeg"]);
                      const ok = await downloadFfmpeg();
                      setDownloadingTools([]);
                      if (ok) {
                        toast.success("ffmpeg 更新成功");
                        checkTools();
                      } else {
                        toast.error("ffmpeg 更新失败");
                      }
                    }}
                  >
                    {downloadingTools.includes("ffmpeg") ? "更新中..." : "更新"}
                  </Button>
                ) : (
                  <Button
                    size="sm"
                    variant="outline"
                    disabled={downloadingTools.includes("ffmpeg")}
                    onClick={async () => {
                      setToolDownloadProgress((prev) => ({
                        ...prev,
                        ffmpeg: 0,
                      }));
                      setDownloadingTools(["ffmpeg"]);
                      const ok = await downloadFfmpeg();
                      setDownloadingTools([]);
                      if (ok) {
                        toast.success("ffmpeg 下载完成");
                        checkTools();
                      } else {
                        toast.error("ffmpeg 下载失败");
                      }
                    }}
                  >
                    {downloadingTools.includes("ffmpeg") ? "下载中..." : "下载"}
                  </Button>
                )}
              </div>
              {downloadingTools.includes("ffmpeg") && (
                <div className="space-y-1">
                  <Progress
                    value={toolDownloadProgress.ffmpeg || 0}
                    className="h-1.5"
                  />
                  <div className="text-xs text-muted-foreground text-right">
                    {(toolDownloadProgress.ffmpeg || 0).toFixed(1)}%
                  </div>
                </div>
              )}
            </div>

            {/* ffprobe */}
            <div className="flex items-center justify-between p-2 bg-muted/30 rounded-md">
              <div className="flex items-center gap-3">
                <div
                  className={`w-2 h-2 rounded-full ${
                    toolStatus?.ffprobe ? "bg-success" : "bg-destructive"
                  }`}
                />
                <div>
                  <div className="text-sm font-medium">ffprobe</div>
                  <div className="text-xs text-muted-foreground">
                    {toolStatus?.ffprobe
                      ? toolStatus.ffprobe_version
                        ? `v${toolStatus.ffprobe_version}`
                        : "已就绪"
                      : "未安装"}
                  </div>
                </div>
              </div>
              <div className="text-xs text-muted-foreground">
                随 ffmpeg 一起更新
              </div>
            </div>
          </div>

          <p className="text-xs text-muted-foreground">
            工具保存在应用数据目录的 video-tools 文件夹下
          </p>
        </div>

        <div className="bg-card border rounded-lg p-4 text-xs text-muted-foreground space-y-2">
          <h3 className="text-sm font-medium text-foreground mb-2">关于</h3>
          <p>• 基于 yt-dlp，支持 1000+ 视频网站</p>
          <p>• 自动使用爆文浏览器的登录 Cookie</p>
          <p>• 视频默认保存为 MP4 格式</p>
        </div>
      </TabsContent>
    </Tabs>
  );

  // 嗅探账号多选启动弹窗（嵌入式/弹窗两种挂载形态都要渲染）
  const snifferPickerDialog = (
    <Dialog open={snifferPickerOpen} onOpenChange={setSnifferPickerOpen}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>选择要启动的嗅探账号</DialogTitle>
        </DialogHeader>
        <div className="max-h-72 space-y-1 overflow-y-auto">
          {snifferCandidates.map((a) => {
            const prog = snifferProgress[a.id];
            const checked = snifferChecked.has(a.id);
            const launching = snifferLaunching.has(a.id);
            return (
              <button
                key={a.id}
                type="button"
                disabled={launching}
                className={cn(
                  "flex w-full items-center gap-2 rounded-md border px-3 py-2 text-left text-sm transition-colors",
                  checked ? "border-primary/40 bg-primary/5" : "border-border",
                  launching && "opacity-60",
                )}
                onClick={() => toggleSnifferCheck(a.id)}
              >
                <span
                  className={cn(
                    "grid size-4 shrink-0 place-items-center rounded border",
                    checked
                      ? "border-primary bg-primary text-primary-foreground"
                      : "border-muted-foreground/40",
                  )}
                >
                  {checked && <LuCheck className="size-3" />}
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-medium">
                    {a.account_name || a.id}
                    {a.account_nickname && a.account_nickname !== a.account_name
                      ? `（${a.account_nickname}）`
                      : ""}
                  </span>
                  {prog ? (
                    <span className="block text-xs text-muted-foreground">
                      {prog.label} {prog.pct}%
                    </span>
                  ) : (
                    <span className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-xs text-muted-foreground">
                      {a.platform && <span>{a.platform}</span>}
                      {a.phone_id && <span>手机 {a.phone_id}</span>}
                      {a.bind_phone && <span>绑定 {a.bind_phone}</span>}
                      <span>
                        {a.cookie_updated_at
                          ? `Cookie ${a.cookie_updated_at.slice(0, 16).replace("T", " ")}`
                          : "Cookie 未更新"}
                      </span>
                    </span>
                  )}
                </span>
              </button>
            );
          })}
        </div>
        <div className="flex items-center justify-between">
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              setSnifferCountdown(null);
              setSnifferChecked((prev) =>
                prev.size === snifferCandidates.length
                  ? new Set()
                  : new Set(snifferCandidates.map((a) => a.id)),
              );
            }}
          >
            {snifferChecked.size === snifferCandidates.length
              ? "全不选"
              : "全选"}
          </Button>
          <div className="flex items-center gap-2">
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                setSnifferCountdown(null);
                setSnifferPickerOpen(false);
              }}
            >
              取消
            </Button>
            <Button
              size="sm"
              disabled={snifferChecked.size === 0 || snifferLaunching.size > 0}
              onClick={() => void launchCheckedSnifferAccounts()}
            >
              {snifferLaunching.size > 0
                ? `启动中(${snifferLaunching.size})`
                : snifferCountdown !== null && snifferCountdown > 0
                  ? `启动(${snifferChecked.size}) · ${snifferCountdown}s`
                  : `启动(${snifferChecked.size})`}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );

  if (embedded) {
    return (
      <div className="flex h-full min-h-0 w-full flex-col gap-0 overflow-hidden p-6">
        {content}
        {snifferPickerDialog}
      </div>
    );
  }

  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent
          className={`max-w-4xl flex flex-col ${subPage ? "!bg-transparent !border-none !shadow-none" : ""}`}
        >
          <DialogHeader className={subPage ? "hidden" : ""}>
            <DialogTitle className="flex items-center gap-2">
              <LuDownload className="w-5 h-5" />
              视频下载
            </DialogTitle>
          </DialogHeader>

          {content}
        </DialogContent>
      </Dialog>
      {snifferPickerDialog}
    </>
  );
}

function formatCookieTime(timestamp: number): string {
  if (!timestamp) return "从未获取";
  const date = new Date(timestamp * 1000);
  const now = new Date();
  const diff = now.getTime() - date.getTime();
  const minutes = Math.floor(diff / 60000);
  const hours = Math.floor(diff / 3600000);

  if (minutes < 1) return "刚刚";
  if (minutes < 60) return `${minutes} 分钟前`;
  if (hours < 24) return `${hours} 小时前`;
  return date.toLocaleString("zh-CN", {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

// 每日 yt-dlp 升级检测时间的展示格式：当天只显示 HH:MM，跨天显示 MM-DD HH:MM
function formatUpdateCheckTime(timestamp: number): string {
  if (!timestamp) return "尚未检测";
  const date = new Date(timestamp * 1000);
  const now = new Date();
  const hm = date.toLocaleTimeString("zh-CN", {
    hour: "2-digit",
    minute: "2-digit",
  });
  if (date.toDateString() === now.toDateString()) return hm;
  return `${String(date.getMonth() + 1).padStart(2, "0")}-${String(
    date.getDate(),
  ).padStart(2, "0")} ${hm}`;
}

/**
 * 任务行（memo 化）：进度事件节流后只有被更新的 task 会拿到新对象引用，
 * 其余行 props 全等直接跳过重渲染——列表很长 + 并发下载时不再整页 DOM diff。
 * 注意：行回调必须是稳定引用（pauseTask 等 hook 里的 useCallback），task.id 由
 * 行内自己带上，父级不要包内联箭头函数，否则 memo 失效。
 */
const TaskRow = memo(function TaskRow({
  task,
  onPause,
  onResume,
  onRetry,
  onDelete,
  onCancel,
  onOpenFile,
  onOpenDir,
  toolDownloadInfo,
  aiRewriteEnabled,
  onSendAiRewrite,
  onViewAiRewriteResult,
  aiRewriteProgress,
}: {
  task: DownloadTask;
  onPause: (taskId: string) => void;
  onResume: (taskId: string) => void;
  onRetry: (taskId: string) => void;
  onDelete: (taskId: string) => void;
  onCancel: (task: DownloadTask) => void;
  onOpenFile: (path: string) => void;
  onOpenDir: (path: string) => void;
  toolDownloadInfo: {
    tool: string;
    downloaded: number;
    total: number;
  } | null;
  /** AI 洗稿权限开启时，完成后可一键送入洗稿/提取文案。 */
  aiRewriteEnabled: boolean;
  onSendAiRewrite: (task: DownloadTask, mode: "rewrite" | "transcript") => void;
  onViewAiRewriteResult: (task: DownloadTask) => void;
  /** 该视频已投递 AI 洗稿且正在后台运行：按钮位置显示进度。 */
  aiRewriteProgress?: AiRewriteSentEntry;
}) {
  const statusConfig: Record<
    string,
    {
      label: string;
      variant: "secondary" | "default" | "destructive" | "outline";
      icon: typeof LuPlay;
    }
  > = {
    waiting: { label: "等待中", variant: "secondary", icon: LuPlay },
    downloading: { label: "下载中", variant: "default", icon: LuPlay },
    paused: { label: "已暂停", variant: "secondary", icon: LuPause },
    completed: { label: "已完成", variant: "default", icon: LuCheck },
    error: { label: "失败", variant: "destructive", icon: LuX },
    cancelled: { label: "已取消", variant: "outline", icon: LuX },
  };

  const config = statusConfig[task.status] || statusConfig.waiting;
  const StatusIcon = config.icon;

  const formatSize = (bytes: number) => {
    if (bytes >= 1024 * 1024 * 1024)
      return `${(bytes / 1024 / 1024 / 1024).toFixed(2)} GB`;
    if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(2)} MB`;
    if (bytes >= 1024) return `${(bytes / 1024).toFixed(2)} KB`;
    return `${bytes} B`;
  };

  const formatDuration = (seconds: number) => {
    if (seconds < 60) return `${Math.floor(seconds)} 秒`;
    if (seconds < 3600)
      return `${Math.floor(seconds / 60)} 分 ${Math.floor(seconds % 60)} 秒`;
    return `${Math.floor(seconds / 3600)} 时 ${Math.floor((seconds % 3600) / 60)} 分`;
  };

  /** 秒级时间戳 → 本地时间「年-月-日 时:分:秒」（started_at 为 Unix 秒）。 */
  const formatDateTime = (seconds: number) => {
    const d = new Date(seconds * 1000);
    const p = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`;
  };

  /** 播放/点赞/评论数缩写显示（12345 → 1.2万）。 */
  const formatCountShort = (n: number | null | undefined) => {
    if (n === null || n === undefined || n <= 0) return null;
    if (n >= 100000000)
      return `${(n / 100000000).toFixed(1).replace(/\.0$/, "")}亿`;
    if (n >= 10000) return `${(n / 10000).toFixed(1).replace(/\.0$/, "")}万`;
    return n.toLocaleString("en-US");
  };

  const remaining =
    task.total > task.downloaded ? task.total - task.downloaded : 0;

  return (
    <div className="p-3 hover:bg-muted/30 transition-colors flex items-start gap-3">
      {task.thumbnail && (
        <button
          type="button"
          className={
            task.filename
              ? "shrink-0 cursor-pointer hover:opacity-80 transition-opacity mt-1"
              : "shrink-0 cursor-default mt-1"
          }
          onClick={() => {
            if (task.filename) onOpenFile(task.filename);
          }}
          disabled={!task.filename}
        >
          {/* biome-ignore lint/performance/noImgElement: remote thumbnail, next/image optimization unavailable in Tauri */}
          <img
            src={task.thumbnail}
            alt=""
            className="w-24 h-14 object-cover rounded border bg-muted/50"
            loading="lazy"
            referrerPolicy="no-referrer"
          />
        </button>
      )}
      <div className="flex-1 min-w-0 overflow-hidden">
        <div>
          <div>
            {/* 状态行：操作按钮在左（badge 左侧），速度/剩余量跟随 badge */}
            <div className="flex items-center gap-1 mb-1">
              {task.status === "downloading" && (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => onPause(task.id)}
                  title="暂停"
                >
                  <LuPause className="w-4 h-4" />
                </Button>
              )}
              {task.status === "paused" && (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => onResume(task.id)}
                  title="继续"
                >
                  <LuPlay className="w-4 h-4" />
                </Button>
              )}
              {task.status === "error" && (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => onRetry(task.id)}
                  title="重试"
                >
                  <LuRotateCcw className="w-4 h-4" />
                </Button>
              )}
              {(task.status === "waiting" ||
                task.status === "downloading" ||
                task.status === "paused") && (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => onCancel(task)}
                  title="取消"
                >
                  <LuX className="w-4 h-4" />
                </Button>
              )}
              <Button
                variant="ghost"
                size="sm"
                onClick={() => onDelete(task.id)}
                title="删除"
              >
                <LuTrash2 className="w-4 h-4" />
              </Button>
              <Badge
                variant={config.variant}
                className="text-[10px] h-4 px-1.5 font-normal shrink-0 ml-1"
              >
                <StatusIcon className="w-3 h-3 mr-0.5" />
                {config.label}
              </Badge>
              {task.status === "completed" && task.url && (
                <button
                  type="button"
                  className="min-w-0 flex-1 flex items-center gap-1 text-left text-xs text-muted-foreground hover:text-primary transition-colors"
                  title={`打开视频链接：${task.url}（点击复制）`}
                  onClick={() => {
                    void navigator.clipboard
                      .writeText(task.url)
                      .then(() => toast.success("视频链接已复制"))
                      .catch(() => {
                        window.open(task.url, "_blank");
                      });
                  }}
                >
                  <LuLink className="w-3 h-3 shrink-0" />
                  <span className="truncate">{task.url}</span>
                </button>
              )}
              {task.speed_text && task.status === "downloading" && (
                <span className="text-xs text-muted-foreground shrink-0">
                  {task.speed_text}
                </span>
              )}
              {task.total > 0 && task.status === "downloading" && (
                <span className="text-xs text-muted-foreground shrink-0">
                  剩余 {formatSize(remaining)}
                </span>
              )}
            </div>
            <p
              className="text-sm font-medium truncate break-all"
              title={task.title || task.filename || task.url}
            >
              {task.title || task.filename || task.url}
            </p>
            {!task.title && task.filename && (
              <p
                className="text-xs text-muted-foreground truncate break-all"
                title={task.url}
              >
                {task.url}
              </p>
            )}
            {task.cookie_source && (
              <p
                className="text-xs text-muted-foreground mt-0.5 truncate"
                title={task.cookie_source}
              >
                <LuKey className="w-3 h-3 inline mr-1 -mt-px" />
                {task.cookie_source}
              </p>
            )}
            {task.proxy_route && (
              <p
                className="text-xs text-muted-foreground mt-0.5 truncate"
                title={task.proxy_route}
              >
                <LuGlobe className="w-3 h-3 inline mr-1 -mt-px" />
                {task.proxy_route}
              </p>
            )}
            {task.error_msg && (
              <p className="text-xs text-destructive mt-1 line-clamp-2 break-all">
                {task.error_msg}
              </p>
            )}
            {task.status === "error" && task.advice && (
              <p
                className="text-xs text-amber-600 dark:text-amber-400 mt-0.5 break-all"
                title={task.advice}
              >
                <LuLightbulb className="w-3 h-3 inline mr-1 -mt-px" />
                {task.advice}
              </p>
            )}
          </div>
        </div>

        {(task.status === "downloading" ||
          task.status === "paused" ||
          task.status === "waiting") && (
          <div className="mt-2 space-y-1.5">
            {toolDownloadInfo ? (
              <>
                <Progress
                  value={
                    toolDownloadInfo.total > 0
                      ? (toolDownloadInfo.downloaded / toolDownloadInfo.total) *
                        100
                      : 0
                  }
                  className="h-2"
                />
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span className="font-medium flex items-center gap-1">
                    <LuDownload className="w-3 h-3" />
                    正在下载 {toolDownloadInfo.tool}
                  </span>
                  <span>
                    {(toolDownloadInfo.downloaded / 1024 / 1024).toFixed(1)} MB
                    /{" "}
                    {toolDownloadInfo.total > 0
                      ? (toolDownloadInfo.total / 1024 / 1024).toFixed(1)
                      : "?"}{" "}
                    MB
                  </span>
                </div>
              </>
            ) : task.total > 0 ? (
              <>
                <Progress value={task.progress} className="h-2" />
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span className="font-medium">
                    {task.progress.toFixed(1)}%
                  </span>
                  <span>
                    {formatSize(task.downloaded)} / {formatSize(task.total)}
                  </span>
                  {task.speed_text && <span>{task.speed_text}</span>}
                </div>
              </>
            ) : (
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <LuLoader className="w-3.5 h-3.5 animate-spin" />
                <span>
                  {task.status === "waiting"
                    ? "等待下载..."
                    : task.status === "paused"
                      ? "已暂停"
                      : task.status_text || "正在解析视频信息..."}
                </span>
              </div>
            )}
          </div>
        )}

        {task.status === "completed" && (
          <div className="space-y-2">
            <div className="h-0.5 rounded-full bg-success/30 overflow-hidden">
              <div className="h-full bg-success w-full" />
            </div>
            <div className="flex items-center gap-4 text-xs text-muted-foreground">
              {task.total > 0 && <span>{formatSize(task.total)}</span>}
              {task.resolution && <span>{task.resolution}</span>}
              {task.upload_date && (
                <span title="视频上传日期">上传 {task.upload_date}</span>
              )}
              {formatCountShort(task.view_count) && (
                <span title="下载时的播放量">
                  ▶ {formatCountShort(task.view_count)}
                </span>
              )}
              {formatCountShort(task.like_count) && (
                <span title="下载时的点赞数">
                  👍 {formatCountShort(task.like_count)}
                </span>
              )}
              {formatCountShort(task.comment_count) && (
                <span title="下载时的评论数">
                  💬 {formatCountShort(task.comment_count)}
                </span>
              )}
              {task.peak_speed_text && <span>峰值 {task.peak_speed_text}</span>}
              {task.started_at && task.finished_at && (
                <span>
                  用时 {formatDuration(task.finished_at - task.started_at)}
                </span>
              )}
              {task.started_at && (
                <span title="开始下载时间">
                  开始 {formatDateTime(task.started_at)}
                </span>
              )}
              {task.filename && (
                <>
                  <span className="flex-1" />
                  {aiRewriteEnabled &&
                    (aiRewriteProgress?.done ? (
                      <button
                        type="button"
                        className="text-primary hover:underline flex items-center gap-1"
                        title="查看提取/洗稿结果"
                        onClick={() => onViewAiRewriteResult(task)}
                      >
                        <LuFileText className="w-3 h-3" />
                        {aiRewriteProgress.mode === "transcript"
                          ? "查看文案"
                          : "查看洗稿"}
                      </button>
                    ) : aiRewriteProgress ? (
                      <span
                        className="flex items-center gap-1.5 text-primary"
                        title={
                          aiRewriteProgress.mode === "transcript"
                            ? "提取文案进行中"
                            : "AI 洗稿进行中"
                        }
                      >
                        <span className="text-xs whitespace-nowrap">
                          {aiRewriteProgress.mode === "transcript"
                            ? "提取中"
                            : "洗稿中"}{" "}
                          {aiRewriteProgress.percent}%
                        </span>
                        <span className="w-14 h-1.5 rounded-full bg-muted overflow-hidden">
                          <span
                            className="block h-full bg-primary transition-all duration-500"
                            style={{ width: `${aiRewriteProgress.percent}%` }}
                          />
                        </span>
                      </span>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="text-primary hover:underline flex items-center gap-1"
                          title="提取视频文案（转写，不洗稿）"
                          onClick={() => onSendAiRewrite(task, "transcript")}
                        >
                          <LuFileText className="w-3 h-3" />
                          提取文案
                        </button>
                        <button
                          type="button"
                          className="text-primary hover:underline flex items-center gap-1"
                          title="转写并 AI 洗稿"
                          onClick={() => onSendAiRewrite(task, "rewrite")}
                        >
                          <LuSparkles className="w-3 h-3" />
                          一键洗稿
                        </button>
                      </>
                    ))}
                  <button
                    type="button"
                    className="text-primary hover:underline flex items-center gap-1"
                    onClick={() => {
                      if (task.filename) onOpenFile(task.filename);
                    }}
                  >
                    打开视频
                  </button>
                  <button
                    type="button"
                    className="text-primary hover:underline flex items-center gap-1"
                    onClick={() => {
                      if (task.filename) onOpenDir(task.filename);
                    }}
                  >
                    <LuFolderOpen className="w-3 h-3" />
                    打开目录
                  </button>
                </>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  );
});

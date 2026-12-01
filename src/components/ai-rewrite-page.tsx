"use client";

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open, save } from "@tauri-apps/plugin-dialog";
import { writeTextFile } from "@tauri-apps/plugin-fs";
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  AnimatePresence,
  motion,
  useAnimationControls,
  useReducedMotion,
} from "motion/react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import {
  LuBot,
  LuCircleCheck,
  LuCircleX,
  LuCopy,
  LuExternalLink,
  LuFileDown,
  LuFileText,
  LuFolderOpen,
  LuHistory,
  LuLoader,
  LuNotebookPen,
  LuPaperclip,
  LuRefreshCw,
  LuRotateCcw,
  LuSettings2,
  LuSparkles,
  LuSquare,
  LuTrash2,
} from "react-icons/lu";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { toast } from "sonner";
import { AiAssistantPage } from "@/components/ai-assistant-page";
import { AiRewriteSettingsDialog } from "@/components/ai-rewrite-settings-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { confirmDialog } from "@/components/ui/confirm-dialog";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Textarea } from "@/components/ui/textarea";
import { cn } from "@/lib/utils";

interface AiRewritePageProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  subPage?: boolean;
  embedded?: boolean;
}

interface AiStatus {
  server_time?: string;
  config_ready?: boolean;
  billing?: Record<string, unknown> | null;
}

interface ProgressPayload {
  task_key: string;
  index: number;
  total: number;
  video_id: string;
  title: string;
  source_url?: string;
  platform?: string;
  stage: string;
  percent: number;
  message: string;
  speed_text?: string;
}

interface LogPayload {
  task_key: string;
  index?: number;
  video_id?: string;
  source_url?: string;
  level: string;
  message: string;
  time: string;
}

interface RunResult {
  video_id?: string;
  title?: string;
  source_url?: string;
  platform?: string;
  task_id?: number;
  script_id?: number;
  score?: number;
  transcript?: string;
  transcript_segments?: unknown;
  transcript_zh?: string;
  analyze?: unknown;
  rewrite_ref?: { label?: string; points?: RefPoints };
  rewrite?: unknown;
  score_json?: unknown;
  reused?: boolean;
  success: boolean;
  error?: string;
  /** yt-dlp 元信息（播放量/点赞/评论/时长/分辨率/上传时间/作者） */
  video_meta?: Record<string, unknown>;
}

type TaskStage =
  | "pending"
  | "start"
  | "download"
  | "asr"
  | "analyze"
  | "rewrite"
  | "score"
  | "done"
  | "error";

type TaskStatus = "pending" | "running" | "done" | "error" | "interrupted";

interface TaskLog {
  time: string;
  level: string;
  message: string;
}

interface TaskItem {
  key: string;
  title: string;
  url: string;
  platform?: string;
  stage: TaskStage;
  percent: number;
  message: string;
  speedText: string;
  logs: TaskLog[];
  status: TaskStatus;
  result?: RunResult;
  error?: string;
  /** 实时产物（走到哪一步就推哪一步，不等全流程结束） */
  transcript?: string;
  transcriptSegments?: unknown;
  transcriptZh?: string;
  analyze?: unknown;
  rewriteRef?: { label?: string; points?: RefPoints };
  rewrite?: unknown;
  scoreJson?: unknown;
  /** 是否从本地持久化文件加载（历史已完成任务） */
  persisted?: boolean;
  /** 纯文案洗稿模式：任务由用户粘贴的文案发起（重试/重新洗稿需回传原文） */
  providedText?: string;
  /** yt-dlp 元信息（播放量/点赞/评论/时长/分辨率/上传时间/作者），展示在链接下方 */
  videoMeta?: Record<string, unknown>;
}

/** 爆点库各层参考明细（给用户看，与注入提示词的文本同源） */
interface RefPoints {
  work_records?: string[];
  same_work?: string[];
  same_track?: string[];
  cross_track?: string[];
  fallback?: string[];
}

const REF_LAYER_LABEL: Record<keyof RefPoints, string> = {
  work_records: "同作品同集历史",
  same_work: "作品记忆",
  same_track: "同赛道高热开头",
  cross_track: "跨赛道通用网感",
  fallback: "全库最热",
};

interface ContentPayload {
  task_key: string;
  source_url?: string;
  field:
    | "transcript"
    | "transcript_segments"
    | "transcript_zh"
    | "analyze"
    | "rewrite_ref"
    | "rewrite"
    | "score"
    | "video_meta";
  value: unknown;
}

interface DetailData {
  title?: string;
  platform?: string;
  play_count?: number;
  source_url?: string;
  created_at?: string;
  transcript?: string;
  transcriptSegments?: unknown;
  transcriptZh?: string;
  analyze?: unknown;
  rewriteRef?: { label?: string; points?: RefPoints };
  rewrite?: unknown;
  score?: unknown;
}

const STAGE_LABEL: Record<string, string> = {
  pending: "等待",
  start: "准备",
  download: "下载",
  asr: "转写",
  analyze: "分析",
  rewrite: "洗稿",
  score: "打分",
  done: "完成",
  error: "失败",
  interrupted: "中断",
};

/** 流水线阶段顺序（用于步骤条） */
const PIPELINE_STAGES: { key: TaskStage; label: string }[] = [
  { key: "download", label: "下载" },
  { key: "asr", label: "转写" },
  { key: "analyze", label: "分析" },
  { key: "rewrite", label: "洗稿" },
  { key: "score", label: "打分" },
];

/** 纯文案洗稿任务的步骤条（无下载步骤，转写=接收文案） */
const PIPELINE_STAGES_TEXT: { key: TaskStage; label: string }[] = [
  { key: "asr", label: "文案" },
  { key: "analyze", label: "分析" },
  { key: "rewrite", label: "洗稿" },
  { key: "score", label: "打分" },
];

function stageOrder(stage: TaskStage): number {
  if (stage === "pending") return -1;
  if (stage === "start") return 0;
  if (stage === "done") return PIPELINE_STAGES.length;
  if (stage === "error") return -1;
  const i = PIPELINE_STAGES.findIndex((s) => s.key === stage);
  return i < 0 ? 0 : i;
}

/** 文案洗稿任务的阶段序号（基于 PIPELINE_STAGES_TEXT；文案无下载步） */
function stageOrderText(stage: TaskStage): number {
  if (stage === "pending") return -1;
  if (stage === "start") return 0;
  if (stage === "done") return PIPELINE_STAGES_TEXT.length;
  if (stage === "error") return -1;
  const i = PIPELINE_STAGES_TEXT.findIndex((s) => s.key === stage);
  return i < 0 ? 0 : i;
}

/** 本地视频扩展名（拖入/选择时过滤；无扩展名的路径视为文件夹放行） */
const VIDEO_EXT = /\.(mp4|mkv|mov|avi|webm|flv|ts|m4v|wmv|mpg|mpeg|3gp)$/i;

const PLATFORM_LABEL: Record<string, string> = {
  tiktok: "TikTok",
  youtube: "YouTube",
  douyin: "抖音",
  local: "本地",
  manual: "文案",
};

function platformLabel(p?: string): string {
  if (!p) return "—";
  return PLATFORM_LABEL[p] ?? p;
}

/** 把粘贴框内容按 --- 分隔符拆成多篇文案（空篇丢弃） */
function splitProvidedTexts(raw: string): string[] {
  return raw
    .split(/^\s*-{3,}\s*$/m)
    .map((s) => s.trim())
    .filter((s) => s.length > 0);
}

/** 字符串 hash（32bit，用于生成稳定任务 id） */
function strHash32(s: string): string {
  let h = 5381;
  for (let i = 0; i < s.length; i++) {
    h = ((h << 5) + h + s.charCodeAt(i)) >>> 0;
  }
  return h.toString(16);
}

/** 从文案内容生成默认任务标题（取首行非空行截断） */
function textTaskTitle(text: string): string {
  const first = text
    .split(/\r?\n/)
    .map((s) => s.trim())
    .find((s) => s.length > 0);
  if (!first) return "文案洗稿";
  const compact = first.replace(/\s+/g, " ");
  return compact.length > 24 ? `${compact.slice(0, 24)}…` : compact;
}

function formatCount(n?: number): string {
  if (n === undefined || n === null) return "—";
  if (n >= 100000000)
    return `${(n / 100000000).toFixed(1).replace(/\.0$/, "")}亿`;
  if (n >= 10000) return `${(n / 10000).toFixed(1).replace(/\.0$/, "")}万`;
  if (n >= 1000) return `${(n / 1000).toFixed(1).replace(/\.0$/, "")}k`;
  return String(n);
}

function asArray(v: unknown): unknown[] {
  return Array.isArray(v) ? v : [];
}

function toList(v: unknown): string[] {
  if (Array.isArray(v)) return v.map((x) => String(x));
  if (typeof v === "string") {
    return v
      .split(/[,\n]/)
      .map((s) => s.trim())
      .filter(Boolean);
  }
  return [];
}

function bodyParas(v: unknown): string[] {
  if (Array.isArray(v)) return v.map((x) => String(x));
  if (typeof v === "string") return v.split(/\n+/).filter(Boolean);
  return [];
}

function scoreColor(score?: number | null): string {
  if (score === undefined || score === null) return "text-muted-foreground";
  if (score >= 90) return "text-emerald-500";
  if (score >= 75) return "text-blue-500";
  if (score >= 60) return "text-orange-500";
  return "text-destructive";
}

/** 取洗稿文案的完整纯文本（钩子 + 正文 + 结尾引导）。 */
function rewriteFullText(rewrite: unknown): string {
  const w = (rewrite ?? {}) as Record<string, unknown>;
  return composeScriptText(w, bodyParas(w.body));
}

/**
 * 拼装可朗读整段文案（与后端 ai_rw_compose_script_text 同规则）：
 * 提示词可能要求 hook=body 首段，模型常把 hook 写成首段开头——
 * 完全相同 / hook 是首段前缀 / 首段是 hook 前缀 → 只保留一份，避免开头念两遍。
 */
function composeScriptText(
  rewrite: Record<string, unknown>,
  body: string[],
): string {
  const norm = (s: string) => s.replace(/\s+/g, "");
  const hook = String(rewrite.hook ?? "").trim();
  const hookN = norm(hook);
  const parts: string[] = [];
  if (hook) parts.push(hook);
  body.forEach((raw, idx) => {
    const p = raw.trim();
    if (!p) return;
    const pN = norm(p);
    if (idx === 0 && hookN) {
      if (pN === hookN) return; // 首段=hook：只留 hook
      if (pN.startsWith(hookN)) {
        parts.length = 0;
        parts.push(p); // hook 是首段前缀：只留首段
        return;
      }
      if (hookN.startsWith(pN)) return; // 首段是 hook 前缀：只留 hook
    }
    parts.push(p);
  });
  const cta = String(rewrite.cta ?? "").trim();
  if (cta) parts.push(cta);
  return parts.join("\n");
}

/** 跨页面「查看」请求 key：视频下载页写入，本页挂载时消费（与 video-download-page 一致）。 */
const AI_REWRITE_VIEW_KEY = "ai_rewrite_view_request";

/** 去掉文件名里的非法字符。 */
function safeFileName(name: string): string {
  const s = (name || "字幕").replace(/[\\/:*?"<>|]/g, "_").trim();
  return s.slice(0, 40) || "字幕";
}

/** 复制洗稿文稿到剪贴板。 */
async function copyRewrite(text: string, kind = "洗稿文稿") {
  if (!text.trim()) {
    toast.info(`暂无可复制的${kind}`);
    return;
  }
  try {
    await navigator.clipboard.writeText(text);
    toast.success(`已复制${kind}`);
  } catch (e) {
    toast.error(e instanceof Error ? e.message : String(e));
  }
}

/** 生成并保存 SRT 字幕；lang 决定保存哪个文件（en=原文 / zh=中文译文），各自独立导出。
 *  forceTranscript: true 时无视洗稿文案，用转写 segments 的真实时间轴生成字幕。 */
async function exportSrt(opts: {
  lang: "en" | "zh";
  rewrite?: unknown;
  transcript?: string;
  segments?: unknown;
  title?: string;
  duration?: number;
  forceTranscript?: boolean;
}) {
  const hasRewrite = rewriteFullText(opts.rewrite).trim().length > 0;
  const forceTranscript = opts.forceTranscript === true;
  if (
    !hasRewrite &&
    !(opts.transcript ?? "").trim() &&
    !(forceTranscript && opts.segments)
  ) {
    toast.info("暂无可导出的文案");
    return;
  }
  const loadingId = toast.loading("正在生成字幕…");
  try {
    const res = await invoke<{
      cue_count: number;
      srt_en: string;
      srt_zh: string;
      translated: boolean;
      title: string;
      message?: string;
    }>("ai_rewrite_build_srt", {
      rewrite: forceTranscript ? null : hasRewrite ? opts.rewrite : null,
      transcript: opts.transcript ?? "",
      segments: opts.segments ?? null,
      title: opts.title ?? "",
      duration: opts.duration ?? 0,
    });
    toast.dismiss(loadingId);

    const baseName = safeFileName(opts.title ?? "字幕");
    if (opts.lang === "zh") {
      if (!res.translated || !res.srt_zh.trim()) {
        toast.warning(res.message || "中文翻译未生成，无法导出中文字幕");
        return;
      }
      const zhPath = await save({
        defaultPath: `${baseName}_zh.srt`,
        filters: [{ name: "SRT 字幕（中文）", extensions: ["srt"] }],
      });
      if (zhPath) {
        await writeTextFile(zhPath, res.srt_zh);
        toast.success(`已导出中文字幕（${res.cue_count} 条）`);
      }
    } else {
      if (!res.srt_en.trim()) {
        toast.warning("没有可导出的字幕内容");
        return;
      }
      const enPath = await save({
        defaultPath: `${baseName}_en.srt`,
        filters: [{ name: "SRT 字幕（原文）", extensions: ["srt"] }],
      });
      if (enPath) {
        await writeTextFile(enPath, res.srt_en);
        toast.success(`已导出原文/英文字幕（${res.cue_count} 条）`);
      }
    }
  } catch (e) {
    toast.dismiss(loadingId);
    toast.error(e instanceof Error ? e.message : String(e));
  }
}

export function AiRewritePage({
  open: _open,
  onOpenChange: _onOpenChange,
  subPage: _subPage,
  embedded = false,
}: AiRewritePageProps) {
  const { t } = useTranslation();
  const [tab, setTab] = useState<"run" | "tasks" | "assistant">("run");
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [taskFlash, setTaskFlash] = useState<{ count: number } | null>(null);
  /** 视频下载页「查看」定位：高亮该 url 的任务卡几秒。 */
  const [highlightUrl, setHighlightUrl] = useState<string | null>(null);
  const reduceMotion = useReducedMotion();

  // 「开始分析」→ 任务列表的小人飞行动画
  const runBtnWrap = useRef<HTMLDivElement>(null);
  const tasksTabRef = useRef<HTMLDivElement>(null);
  const flySeq = useRef(0);
  const runKick = useAnimationControls();
  const [flyer, setFlyer] = useState<{
    x0: number;
    y0: number;
    x1: number;
    y1: number;
    key: number;
  } | null>(null);
  const throwRunner = useCallback(() => {
    const from = runBtnWrap.current?.getBoundingClientRect();
    const to = tasksTabRef.current?.getBoundingClientRect();
    if (!from || !to || reduceMotion) return;
    flySeq.current += 1;
    setFlyer({
      x0: from.left + from.width / 2 - 14,
      y0: from.top + from.height / 2 - 14,
      x1: to.left + to.width / 2 - 14,
      y1: to.top + to.height / 2 - 14,
      key: flySeq.current,
    });
  }, [reduceMotion]);

  const [status, setStatus] = useState<AiStatus | null>(null);
  const [loadingStatus, setLoadingStatus] = useState(false);
  const [statusError, setStatusError] = useState<string | null>(null);

  const [customLinks, setCustomLinks] = useState("");
  /** 纯文案洗稿：用户粘贴的现成文案（跳过下载与转写），多篇用 --- 分隔 */
  const [customTexts, setCustomTexts] = useState("");
  const [tasks, setTasks] = useState<TaskItem[]>([]);
  const [summary, setSummary] = useState<{
    total: number;
    done: number;
    failed: number;
  } | null>(null);

  /** 初始加载完成前禁止一切落盘：加载在途时 tasks 还是空的，
   *  此时事件补建的单条或卸载 flush 都会用残缺列表覆盖磁盘、抹掉其他任务。 */
  const loadDoneRef = useRef(false);

  /** 全量落盘任务列表。 */
  const persistTasks = useCallback(async (next: TaskItem[]) => {
    if (!loadDoneRef.current) return;
    try {
      const serializable = next.map((t) => ({
        ...t,
        // 日志截断到 500 条，避免磁盘膨胀
        logs: t.logs.slice(-500),
        persisted: true,
      }));
      await invoke("ai_rewrite_save_tasks", { tasks: serializable });
    } catch (e) {
      console.error("持久化任务列表失败", e);
    }
  }, []);

  /** 防抖持久化：每次 setTasks 后 1s 统一落盘一次，避免每条进度都写磁盘。 */
  const persistTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const schedulePersist = useCallback(
    (next: TaskItem[]) => {
      if (persistTimer.current) clearTimeout(persistTimer.current);
      persistTimer.current = setTimeout(() => {
        void persistTasks(next);
      }, 1000);
    },
    [persistTasks],
  );

  /** 持有 tasks 最新值，供组件卸载时强制落盘使用。 */
  const tasksRef = useRef<TaskItem[]>([]);
  useEffect(() => {
    tasksRef.current = tasks;
  }, [tasks]);

  /** 页面进入时把本地已落盘的任务加载回列表。
   *  后端仍在运行的任务保持 running（页面切走任务并不中断，事件流会继续推进）；
   *  只有后端已不在运行（应用重启等）的才标记为 interrupted。 */
  const loadPersistedTasks = useCallback(async () => {
    loadDoneRef.current = false;
    try {
      const [arr, running] = await Promise.all([
        invoke<unknown[]>("ai_rewrite_load_tasks"),
        invoke<{ tasks?: Array<{ task_key?: string; stage?: string }> }>(
          "ai_rewrite_running_tasks",
        ).catch(() => ({ tasks: [] })),
      ]);
      if (!Array.isArray(arr) || arr.length === 0) {
        // 存储本来就是空的：之后正常落盘没有风险
        loadDoneRef.current = true;
        return;
      }
      const liveKeys = new Set(
        (running?.tasks ?? [])
          .filter(
            (r) =>
              r.task_key &&
              !["done", "error", "interrupted"].includes(r.stage ?? ""),
          )
          .map((r) => r.task_key as string),
      );
      const loaded: TaskItem[] = arr
        .map((raw) => raw as Partial<TaskItem>)
        .filter((t) => t && (t.key || t.url))
        .map((t) => {
          const item = { ...(t as TaskItem), persisted: true };
          if (
            (item.status === "running" || item.status === "pending") &&
            !liveKeys.has(item.key)
          ) {
            return {
              ...item,
              status: "interrupted" as const,
              stage: "error" as TaskStage,
              message: "任务在上次会话中中断",
            };
          }
          return item;
        });
      // 排序：未完成（interrupted）在前，按原始插入顺序；已完成在后
      loaded.sort((a, b) => {
        const aUnfinished = a.status === "interrupted" ? 0 : 1;
        const bUnfinished = b.status === "interrupted" ? 0 : 1;
        return aUnfinished - bUnfinished;
      });
      setTasks(loaded);
      // 加载完成：解锁落盘（此后 events/flush 写的都是完整列表）
      loadDoneRef.current = true;
    } catch (e) {
      // 保持 false：读取失败时本会话禁写，避免用内存残缺状态覆盖磁盘
      console.error("加载持久化任务失败", e);
    }
  }, []);

  useEffect(() => {
    void loadPersistedTasks();
  }, [loadPersistedTasks]);

  /** 视频下载页「查看」请求：切到任务列表、高亮并滚动到对应任务卡。 */
  useEffect(() => {
    let cleanup = () => {};
    try {
      const raw = localStorage.getItem(AI_REWRITE_VIEW_KEY);
      if (raw) {
        localStorage.removeItem(AI_REWRITE_VIEW_KEY);
        const req = JSON.parse(raw) as { url?: string };
        const url = (req.url ?? "").trim();
        if (url) {
          setTab("tasks");
          setHighlightUrl(url);
          const timer = window.setTimeout(() => {
            const el = document.querySelector(
              `[data-task-url="${CSS.escape(url)}"]`,
            );
            el?.scrollIntoView({ behavior: "smooth", block: "center" });
          }, 600);
          const clear = window.setTimeout(() => setHighlightUrl(null), 5000);
          cleanup = () => {
            window.clearTimeout(timer);
            window.clearTimeout(clear);
          };
        }
      }
    } catch {
      // 请求损坏：丢弃
    }
    return cleanup;
  }, []);

  /** 删除单个任务（从列表移除并重新落盘）。 */
  const deleteTask = useCallback(
    (key: string) => {
      setTasks((prev) => {
        const next = prev.filter((t) => t.key !== key && t.url !== key);
        void persistTasks(next);
        return next;
      });
      toast.success("已删除任务");
    },
    [persistTasks],
  );

  /** 清空整个任务列表（含本地落盘文件）。 */
  const clearTasks = useCallback(async () => {
    if (tasks.length === 0) return;
    const ok = await confirmDialog(
      `确定要清空全部 ${tasks.length} 条任务吗？此操作不可撤销。`,
      { kind: "danger", okLabel: "清空", cancelLabel: "取消" },
    ).catch(() => false);
    if (!ok) return;
    setTasks([]);
    setSummary(null);
    try {
      await invoke("ai_rewrite_clear_tasks");
      toast.success("已清空任务列表");
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e));
    }
  }, [tasks]);

  /** 有未完成任务（等待中/处理中）时显示「停止」按钮。 */
  const hasActiveTasks = useMemo(
    () => tasks.some((t) => t.status === "pending" || t.status === "running"),
    [tasks],
  );

  /** 停止当前批次：未开跑的任务标记为中断，正在处理的跑完这条后停止。 */
  const stopTasks = useCallback(async () => {
    try {
      await invoke("ai_rewrite_stop");
      toast.info(
        "已请求停止：正在处理的任务完成后停止，未开始的任务标记为中断",
      );
    } catch (e) {
      toast.error(e instanceof Error ? e.message : String(e));
    }
  }, []);

  const refreshStatus = useCallback(async () => {
    setLoadingStatus(true);
    setStatusError(null);
    try {
      const s = await invoke<AiStatus>("ai_rewrite_status");
      setStatus(s);
    } catch (e) {
      setStatus(null);
      setStatusError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoadingStatus(false);
    }
  }, []);

  useEffect(() => {
    void refreshStatus();
  }, [refreshStatus]);

  const matchTask = useCallback(
    (prev: TaskItem[], key?: string, url?: string): number => {
      if (url) {
        const byUrl = prev.findIndex((t) => t.url && t.url === url);
        if (byUrl >= 0) return byUrl;
      }
      if (key) {
        const byKey = prev.findIndex((t) => t.key === key);
        if (byKey >= 0) return byKey;
      }
      return -1;
    },
    [],
  );

  useEffect(() => {
    const unlisteners: Array<() => void> = [];
    listen<ProgressPayload>("ai-rewrite:progress", (event) => {
      const p = event.payload;
      // AI 助手后台发起的任务不在当前列表里：用事件负载补建条目并切到任务列表，
      // 保证发起即可见（Rust 端同样已落盘，重开页面也能看到）。
      const known = matchTask(tasksRef.current, p.task_key, p.source_url) >= 0;
      setTasks((prev) => {
        const at = matchTask(prev, p.task_key, p.source_url);
        if (at < 0) {
          const item: TaskItem = {
            key: p.task_key,
            title: p.title || p.source_url || p.task_key,
            url: p.source_url || p.task_key,
            platform: p.platform,
            stage: (p.stage as TaskStage) || "pending",
            percent: typeof p.percent === "number" ? p.percent : 0,
            message: p.message ?? "",
            speedText: p.stage === "download" ? (p.speed_text ?? "") : "",
            logs: [],
            status:
              p.stage === "done"
                ? "done"
                : p.stage === "interrupted"
                  ? "interrupted"
                  : p.stage === "error"
                    ? "error"
                    : "running",
          };
          const next = [...prev, item];
          schedulePersist(next);
          return next;
        }
        const next = [...prev];
        const cur = next[at];
        next[at] = {
          ...cur,
          title: cur.title || p.title || "",
          platform: cur.platform || p.platform || cur.platform,
          stage: (p.stage as TaskStage) || cur.stage,
          percent: typeof p.percent === "number" ? p.percent : cur.percent,
          message: p.message ?? cur.message,
          speedText: p.stage === "download" ? (p.speed_text ?? "") : "",
          status:
            p.stage === "done"
              ? "done"
              : p.stage === "interrupted"
                ? "interrupted"
                : p.stage === "error"
                  ? "error"
                  : "running",
        };
        schedulePersist(next);
        return next;
      });
      if (!known) {
        setTab("tasks");
        setTaskFlash({ count: 1 });
        window.setTimeout(() => setTaskFlash(null), 900);
      }
    })
      .then((fn) => unlisteners.push(fn))
      .catch(() => {});

    listen<LogPayload>("ai-rewrite:log", (event) => {
      const l = event.payload;
      setTasks((prev) => {
        const at = matchTask(prev, l.task_key, l.source_url);
        if (at < 0) return prev;
        const next = [...prev];
        const cur = next[at];
        const logs = [
          ...cur.logs,
          { time: l.time, level: l.level, message: l.message },
        ].slice(-300);
        next[at] = { ...cur, logs };
        schedulePersist(next);
        return next;
      });
    })
      .then((fn) => unlisteners.push(fn))
      .catch(() => {});

    listen<ContentPayload>("ai-rewrite:content", (event) => {
      const c = event.payload;
      setTasks((prev) => {
        const at = matchTask(prev, c.task_key, c.source_url);
        if (at < 0) return prev;
        const next = [...prev];
        const cur = next[at];
        const patch: Partial<TaskItem> = {};
        if (c.field === "transcript") patch.transcript = String(c.value ?? "");
        else if (c.field === "transcript_segments")
          patch.transcriptSegments = c.value;
        else if (c.field === "transcript_zh")
          patch.transcriptZh = String(c.value ?? "");
        else if (c.field === "analyze") patch.analyze = c.value;
        else if (c.field === "rewrite_ref")
          patch.rewriteRef = c.value as { label?: string; points?: RefPoints };
        else if (c.field === "rewrite") patch.rewrite = c.value;
        else if (c.field === "score") patch.scoreJson = c.value;
        else if (c.field === "video_meta")
          patch.videoMeta = (c.value ?? {}) as Record<string, unknown>;
        next[at] = { ...cur, ...patch };
        schedulePersist(next);
        return next;
      });
    })
      .then((fn) => unlisteners.push(fn))
      .catch(() => {});

    return () => {
      for (const fn of unlisteners) fn();
      // 组件卸载前强制 flush：清掉 pending timer，立即落盘最新状态。
      // 仅在初始加载已完成时执行——加载在途（快速切走、StrictMode 二次挂载）
      // 时 tasksRef 还是空的，flush 会用空列表抹掉磁盘上的任务。
      if (persistTimer.current) clearTimeout(persistTimer.current);
      if (loadDoneRef.current) void persistTasks(tasksRef.current);
    };
  }, [matchTask, schedulePersist, persistTasks]);

  const customCount = useMemo(
    () => customLinks.split(/\r?\n/).filter((s) => s.trim()).length,
    [customLinks],
  );

  /** 纯文案洗稿：非空篇数（空行/纯分隔符行不算） */
  const textCount = useMemo(
    () => splitProvidedTexts(customTexts).length,
    [customTexts],
  );
  const totalCount = customCount + textCount;

  const runningCount = useMemo(
    () =>
      tasks.filter((t) => t.status === "running" || t.status === "pending")
        .length,
    [tasks],
  );

  /** 往粘贴框追加本地路径（去重、换行拼接） */
  const appendLocalPaths = useCallback((paths: string[]) => {
    const list = paths.filter(Boolean);
    if (list.length === 0) return;
    setCustomLinks((prev) => {
      const have = new Set(
        prev
          .split(/\r?\n/)
          .map((s) => s.trim())
          .filter(Boolean),
      );
      const add = list.filter((p) => !have.has(p));
      if (add.length === 0) return prev;
      const base = prev.trimEnd();
      return base ? `${base}\n${add.join("\n")}` : add.join("\n");
    });
  }, []);

  const pickVideoFiles = useCallback(async () => {
    try {
      const res = await open({
        multiple: true,
        filters: [
          {
            name: "视频文件",
            extensions: [
              "mp4",
              "mkv",
              "mov",
              "avi",
              "webm",
              "flv",
              "ts",
              "m4v",
              "wmv",
              "mpg",
              "mpeg",
              "3gp",
            ],
          },
        ],
      });
      appendLocalPaths(Array.isArray(res) ? res : res ? [res] : []);
    } catch {
      // 用户取消
    }
  }, [appendLocalPaths]);

  const pickVideoDir = useCallback(async () => {
    try {
      const res = await open({ directory: true });
      if (res) appendLocalPaths([res]);
    } catch {
      // 用户取消
    }
  }, [appendLocalPaths]);

  /** 把视频/文件夹直接拖进粘贴框（Tauri 原生拖放，落点限定在粘贴卡内） */
  const dropZoneRef = useRef<HTMLDivElement | null>(null);
  const [dragOver, setDragOver] = useState(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const p = event.payload;
        if (p.type === "leave") {
          setDragOver(false);
          return;
        }
        // Tauri 给物理像素坐标，DOM getBoundingClientRect 是逻辑像素
        const rect = dropZoneRef.current?.getBoundingClientRect();
        const scale = window.devicePixelRatio || 1;
        const inside =
          !!rect &&
          p.position.x / scale >= rect.left &&
          p.position.x / scale <= rect.right &&
          p.position.y / scale >= rect.top &&
          p.position.y / scale <= rect.bottom;
        if (p.type === "enter" || p.type === "over") {
          setDragOver(inside);
          return;
        }
        // drop：只收视频文件和文件夹
        setDragOver(false);
        if (!inside) return;
        const paths = p.paths.filter(
          (f) => !/\.[^./\\]+$/.test(f) || VIDEO_EXT.test(f),
        );
        if (paths.length === 0) return;
        appendLocalPaths(paths);
        toast.info(`已添加 ${paths.length} 个本地视频/文件夹`);
      })
      .then((fn) => {
        unlisten = fn;
      })
      .catch(() => {});
    return () => unlisten?.();
  }, [appendLocalPaths]);

  /** 合并后端运行结果到任务列表（批量跑与单任务重试共用）；失败时保留已到达的阶段，便于看到卡在哪一步。
   *  overwrite=true（重新洗稿）：成功的新结果覆盖旧的 分析/洗稿/打分，不再保留旧值 */
  const applyRunResults = useCallback(
    (results: RunResult[], overwrite?: boolean) => {
      setTasks((prev) => {
        const merged = prev.map((t) => ({ ...t }));
        for (const r of results || []) {
          let at = -1;
          if (r.source_url)
            at = merged.findIndex((t) => t.url === r.source_url);
          if (at < 0 && r.video_id)
            at = merged.findIndex((t) => t.key === r.video_id);
          if (at < 0) continue;
          const cur = merged[at];
          const ow = overwrite && r.success;
          merged[at] = {
            ...cur,
            stage: r.success ? "done" : cur.stage,
            status: r.success ? "done" : "error",
            percent: 100,
            speedText: "",
            message: r.success
              ? r.reused
                ? "复用历史结果"
                : "完成"
              : r.error || "失败",
            error: r.success ? undefined : r.error,
            result: r.success ? r : undefined,
            transcript:
              (ow ? r.transcript : cur.transcript) ??
              (r.transcript as string | undefined),
            transcriptSegments:
              (ow ? r.transcript_segments : cur.transcriptSegments) ??
              r.transcript_segments,
            analyze: (ow ? r.analyze : cur.analyze) ?? r.analyze,
            rewrite: (ow ? r.rewrite : cur.rewrite) ?? r.rewrite,
            scoreJson: (ow ? r.score_json : cur.scoreJson) ?? r.score_json,
          };
        }
        void persistTasks(merged);
        return merged;
      });
    },
    [persistTasks],
  );

  const startRun = useCallback(
    async (mode?: "transcript") => {
      const items: Record<string, unknown>[] = [];
      const initTasks: TaskItem[] = [];
      const seen = new Set<string>();
      const push = (
        item: Record<string, unknown>,
        title: string,
        platform?: string,
      ) => {
        const url = String(item.source_url ?? "");
        if (!url || seen.has(url)) return;
        // 任务列表去重：同 url（含历史/落盘恢复的任务）不重复入列
        if (tasksRef.current.some((t) => t.url === url || t.key === url))
          return;
        seen.add(url);
        if (mode) item.mode = mode;
        items.push(item);
        initTasks.push({
          key: String(item.video_id ?? url),
          title: title || url,
          url,
          platform,
          stage: "pending",
          percent: 0,
          message: "等待中",
          speedText: "",
          logs: [],
          status: "pending",
          providedText:
            typeof item.provided_text === "string"
              ? item.provided_text
              : undefined,
        });
      };
      for (const line of customLinks.split(/\r?\n/)) {
        const u = line.trim();
        if (!u) continue;
        const lower = u.toLowerCase();
        const pf =
          lower.includes("youtube.com") || lower.includes("youtu.be")
            ? "youtube"
            : lower.includes("tiktok.com")
              ? "tiktok"
              : lower.includes("douyin.com")
                ? "douyin"
                : "";
        push({ source_url: u, title: u, platform: pf }, u, pf || undefined);
      }
      // 纯文案洗稿：跳过下载与转写，直接分析 → 洗稿 → 打分。
      // video_id=text-<hash> 让 Rust 端 task_key 稳定可复用；text:// 是占位链接
      //（run_links 归一化要求 source_url 非空才收条目）。
      // 「提取文案」模式对文案条目无意义（文案本身就是转写稿），跳过。
      for (const text of splitProvidedTexts(customTexts)) {
        if (mode === "transcript") continue;
        const id = `text-${strHash32(text)}`;
        push(
          {
            video_id: id,
            source_url: `text://${id}`,
            title: textTaskTitle(text),
            platform: "manual",
            provided_text: text,
          },
          textTaskTitle(text),
          "manual",
        );
      }
      if (items.length === 0) {
        toast.info("请先粘贴链接、本地视频路径或文案");
        return;
      }
      // 保留已有任务（含已落盘的历史任务），追加本次新任务
      setTasks((prev) => [...prev, ...initTasks]);
      setSummary(null);
      setTaskFlash({ count: initTasks.length });
      window.setTimeout(() => setTaskFlash(null), 900);
      void runKick.start(
        { scale: [1, 0.85, 1.12, 1], rotate: [0, -5, 4, 0] },
        { duration: reduceMotion ? 0 : 0.45, ease: "easeOut" },
      );
      throwRunner();
      try {
        const res = await invoke<{
          total: number;
          done: number;
          failed: number;
          results: RunResult[];
        }>("ai_rewrite_run_links", { items, concurrency: 3 });
        setSummary({ total: res.total, done: res.done, failed: res.failed });
        applyRunResults(res.results);
        toast.success(`分析完成：成功 ${res.done}，失败 ${res.failed}`);
        void refreshStatus();
      } catch (e) {
        toast.error(e instanceof Error ? e.message : String(e));
      }
    },
    [
      customLinks,
      customTexts,
      refreshStatus,
      applyRunResults,
      runKick,
      throwRunner,
      reduceMotion,
    ],
  );

  /** 单任务重试：从失败处继续（云端会复用已完成的转写/分析/洗稿，不重复计费） */
  const retryTask = useCallback(
    async (task: TaskItem) => {
      const cur = tasksRef.current.find((t) => t.key === task.key);
      if (!cur || (cur.status !== "error" && cur.status !== "interrupted"))
        return;
      setTasks((prev) =>
        prev.map((t) =>
          t.key === task.key
            ? {
                ...t,
                stage: "pending",
                status: "pending",
                percent: 0,
                message: "重试中",
                speedText: "",
                logs: [],
                error: undefined,
                result: undefined,
              }
            : t,
        ),
      );
      try {
        // 文案洗稿任务：回传原文（无 provided_text 会被当作链接任务走下载/转写）
        const item: Record<string, unknown> = task.providedText
          ? {
              video_id: task.key,
              source_url: task.url,
              title: task.title,
              platform: "manual",
              provided_text: task.providedText,
            }
          : { source_url: task.url };
        const res = await invoke<{
          total: number;
          done: number;
          failed: number;
          results: RunResult[];
        }>("ai_rewrite_run_links", {
          items: [item],
          concurrency: 1,
        });
        applyRunResults(res.results);
        const r = res.results?.[0];
        if (r?.success) {
          setSummary((s) =>
            s
              ? { ...s, done: s.done + 1, failed: Math.max(0, s.failed - 1) }
              : s,
          );
          toast.success("重试成功");
        } else {
          toast.error(`重试失败：${r?.error || "未知错误"}`);
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setTasks((prev) =>
          prev.map((t) =>
            t.key === task.key
              ? {
                  ...t,
                  stage: "error",
                  status: "error",
                  message: msg,
                  error: msg,
                }
              : t,
          ),
        );
        toast.error(`重试失败：${msg}`);
      }
    },
    [applyRunResults],
  );

  /** 重新洗稿：跳过云端「已完成」整体复用，重跑爆点分析/洗稿/打分（转写复用），最终结果覆盖旧结果 */
  const rerunRewrite = useCallback(
    async (task: TaskItem) => {
      const cur = tasksRef.current.find((t) => t.key === task.key);
      if (!cur || cur.status === "pending" || cur.status === "running") return;
      setTasks((prev) =>
        prev.map((t) =>
          t.key === task.key
            ? {
                ...t,
                stage: "analyze",
                status: "running",
                percent: 45,
                message: "重新洗稿中",
                speedText: "",
                logs: [],
                error: undefined,
                // 转写与其译文不会变，保留；分析及之后的结果清除，等重跑结果覆盖
                analyze: undefined,
                rewrite: undefined,
                scoreJson: undefined,
                rewriteRef: undefined,
                result: undefined,
              }
            : t,
        ),
      );
      try {
        // 文案洗稿任务：同样回传原文重跑（force_rerun 对文案模式同样生效）
        const item: Record<string, unknown> = task.providedText
          ? {
              video_id: task.key,
              source_url: task.url,
              title: task.title,
              platform: "manual",
              provided_text: task.providedText,
              force_rerun: true,
            }
          : { source_url: task.url, force_rerun: true };
        const res = await invoke<{
          total: number;
          done: number;
          failed: number;
          results: RunResult[];
        }>("ai_rewrite_run_links", {
          items: [item],
          concurrency: 1,
        });
        applyRunResults(res.results, true);
        const r = res.results?.[0];
        if (r?.success) {
          toast.success("已重新洗稿，最终结果已覆盖");
        } else {
          toast.error(`重新洗稿失败：${r?.error || "未知错误"}`);
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setTasks((prev) =>
          prev.map((t) =>
            t.key === task.key
              ? {
                  ...t,
                  stage: "error",
                  status: "error",
                  message: msg,
                  error: msg,
                }
              : t,
          ),
        );
        toast.error(`重新洗稿失败：${msg}`);
      }
    },
    [applyRunResults],
  );

  const configReady = status?.config_ready === true;

  return (
    <div
      className={cn(
        "flex min-h-0 flex-1 flex-col gap-4 overflow-hidden",
        embedded ? "p-4" : "p-6",
      )}
    >
      {/* 标题 + 状态 */}
      <div className="flex shrink-0 items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <LuSparkles className="size-5 text-primary" />
          <h1 className="text-lg font-semibold">AI 洗稿</h1>
          <span className="text-xs text-muted-foreground">
            接口密钥由云端统一下发；设置里可切换本地/云端转写
          </span>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            className="h-8 gap-1.5 text-xs"
            onClick={() => setSettingsOpen(true)}
          >
            <LuSettings2 className="size-3.5" />
            转写设置
          </Button>
          <Button
            variant="outline"
            size="sm"
            className="h-8 gap-1.5 text-xs"
            onClick={() => void refreshStatus()}
            disabled={loadingStatus}
          >
            {loadingStatus ? (
              <LuLoader className="size-3.5 animate-spin" />
            ) : (
              <LuRefreshCw className="size-3.5" />
            )}
            刷新状态
          </Button>
        </div>
      </div>

      {/* 状态卡 */}
      <div className="flex shrink-0 flex-wrap items-center gap-2 text-xs">
        <StatusBadge
          ok={!!status}
          label={
            status
              ? `已连接 · ${status.server_time ?? ""}`
              : statusError
                ? `连接失败：${statusError}`
                : "未连接"
          }
        />
        <StatusBadge
          ok={configReady}
          label={configReady ? "密钥已就绪" : "服务器未配置 AI 密钥"}
        />
      </div>

      {/* 标签页 */}
      <div className="flex shrink-0 items-center gap-2">
        <TabButton active={tab === "run"} onClick={() => setTab("run")}>
          <LuSparkles className="size-3.5" />
          洗稿操作
        </TabButton>
        <TabButton
          active={tab === "assistant"}
          onClick={() => setTab("assistant")}
        >
          <LuBot className="size-3.5" />
          {t("aiAssistant.title")}
        </TabButton>
        <motion.div
          ref={tasksTabRef}
          className="relative"
          animate={taskFlash ? { scale: [1, 1.16, 1] } : { scale: 1 }}
          transition={{ duration: reduceMotion ? 0 : 0.5, ease: "easeOut" }}
        >
          <TabButton active={tab === "tasks"} onClick={() => setTab("tasks")}>
            <LuHistory className="size-3.5" />
            任务列表
            {tasks.length > 0 && (
              <motion.span
                key={tasks.length}
                initial={{ scale: 0.4, opacity: 0 }}
                animate={{ scale: 1, opacity: 1 }}
                transition={{ type: "spring", stiffness: 520, damping: 18 }}
                className={cn(
                  "ml-0.5 rounded-full px-1.5 text-[10px] font-semibold",
                  runningCount > 0
                    ? "bg-primary/15 text-primary"
                    : "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
                )}
              >
                {runningCount > 0 ? runningCount : tasks.length}
              </motion.span>
            )}
          </TabButton>
          <AnimatePresence>
            {taskFlash && (
              <motion.span
                key="drop"
                initial={{ opacity: 0, y: -22, scale: 0.6 }}
                animate={{
                  opacity: [0, 1, 1, 0],
                  y: 4,
                  scale: [0.6, 1, 1, 0.5],
                }}
                exit={{ opacity: 0 }}
                transition={{
                  duration: reduceMotion ? 0 : 0.8,
                  ease: "easeOut",
                }}
                className="pointer-events-none absolute left-1/2 top-0 z-30 -translate-x-1/2 whitespace-nowrap rounded-full border bg-card px-2 py-0.5 text-[10px] font-medium shadow-sm"
              >
                +{taskFlash.count}
              </motion.span>
            )}
          </AnimatePresence>
        </motion.div>
      </div>

      <AnimatePresence mode="wait" initial={false}>
        {tab === "assistant" ? (
          <motion.div
            key="assistant"
            initial={{ opacity: 0, x: 24 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: 24 }}
            transition={{ duration: reduceMotion ? 0 : 0.22 }}
            className="flex min-h-0 flex-1 flex-col overflow-hidden"
          >
            <AiAssistantPage bare />
          </motion.div>
        ) : tab === "run" ? (
          <motion.div
            key="run"
            initial={{ opacity: 0, x: -16 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: -16 }}
            transition={{ duration: reduceMotion ? 0 : 0.18 }}
            className="flex min-h-0 flex-1 flex-col gap-3 overflow-hidden"
          >
            <div className="min-h-0 flex-1 overflow-y-auto">
              <div className="grid h-full grid-cols-2 gap-3 pr-2">
                {/* 粘贴链接 / 本地视频（左列） */}
                <div
                  ref={dropZoneRef}
                  className={cn(
                    "flex min-h-0 flex-col rounded-lg border bg-card p-4 transition-colors",
                    dragOver &&
                      "border-primary bg-primary/5 ring-1 ring-primary/40",
                  )}
                >
                  <div className="mb-3 flex items-center gap-2 text-sm font-medium">
                    <StepNo n={1} />
                    粘贴链接 / 本地视频
                    <span className="flex-1" />
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1 text-xs"
                      onClick={() => void pickVideoFiles()}
                    >
                      <LuPaperclip className="size-3.5" />
                      选择视频
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1 text-xs"
                      onClick={() => void pickVideoDir()}
                    >
                      <LuFolderOpen className="size-3.5" />
                      选择文件夹
                    </Button>
                  </div>
                  <Textarea
                    value={customLinks}
                    onChange={(e) => setCustomLinks(e.target.value)}
                    placeholder={
                      "每行一个：视频链接、本地视频文件路径或文件夹，例如：\nhttps://www.tiktok.com/@xxx/video/123\nD:\\videos\\movie.mp4\nD:\\videos  （文件夹自动展开其中全部视频）\n也可直接把视频文件拖进这个输入框"
                    }
                    className="min-h-[300px] flex-1 resize-y text-sm"
                  />
                  <div className="mt-1.5 text-xs text-muted-foreground">
                    已粘贴 {customCount} 条；本地文件不调下载与数据接口，仅转写
                    + 洗稿；支持把视频拖进上方输入框
                  </div>
                </div>

                {/* 纯文案洗稿：粘贴现成文案，跳过下载与转写（右列） */}
                <div className="flex min-h-0 flex-col rounded-lg border bg-card p-4">
                  <div className="mb-3 flex items-center gap-2 text-sm font-medium">
                    <StepNo n={2} />
                    <LuNotebookPen className="size-4 text-primary" />
                    粘贴文案直接洗稿
                    <span className="text-xs font-normal text-muted-foreground">
                      （可选）已有现成文案时用：跳过下载与转写
                    </span>
                  </div>
                  <Textarea
                    value={customTexts}
                    onChange={(e) => setCustomTexts(e.target.value)}
                    placeholder={
                      "粘贴现成文案（如剪映识别出的字幕）。多篇文案之间用单独一行 --- 分隔，例如：\n\n第一篇文案的内容……\n\n---\n\n第二篇文案的内容……\n\n每篇文案会各自生成一个洗稿任务，直接进入分析 → 洗稿 → 打分。"
                    }
                    className="min-h-[300px] flex-1 resize-y text-sm"
                  />
                  <div className="mt-1.5 text-xs text-muted-foreground">
                    已粘贴 {textCount} 篇文案；文案任务不下载视频、不做转写，
                    也不查平台数据
                  </div>
                </div>
              </div>
            </div>

            {/* 底部操作条 */}
            <div className="flex shrink-0 items-center gap-3 rounded-lg border bg-card px-4 py-3">
              <motion.div ref={runBtnWrap} animate={runKick}>
                <Button
                  size="sm"
                  className="h-9 gap-1.5 text-sm"
                  onClick={() => void startRun()}
                  disabled={!status || totalCount === 0}
                >
                  <LuSparkles className="size-4" />
                  开始分析
                </Button>
              </motion.div>
              <Button
                size="sm"
                variant="outline"
                className="h-9 gap-1.5 text-sm"
                onClick={() => void startRun("transcript")}
                disabled={!status || totalCount === 0}
              >
                <LuFileText className="size-4" />
                提取文案
              </Button>
              <span className="text-xs text-muted-foreground">
                本次将处理 {totalCount} 条
                {textCount > 0 ? `（含 ${textCount} 篇文案洗稿）` : ""}
                ；任务将加入「任务列表」
              </span>
            </div>
          </motion.div>
        ) : (
          <motion.div
            key="tasks"
            initial={{ opacity: 0, x: 24 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: 24 }}
            transition={{ duration: reduceMotion ? 0 : 0.22 }}
            className="flex min-h-0 flex-1 flex-col gap-3 overflow-hidden"
          >
            {/* 标题 + 停止/清空按钮固定在滚动区外：任务卡展开详情往下滚时按钮始终可见 */}
            {tasks.length > 0 && (
              <div className="flex flex-wrap items-center gap-3 text-sm">
                <span className="font-medium">任务列表</span>
                <span className="text-xs text-muted-foreground">
                  {summary
                    ? `共 ${summary.total} · 成功 ${summary.done} · 失败 ${summary.failed}`
                    : `共 ${tasks.length} 条，处理中…`}
                </span>
                {hasActiveTasks && (
                  <Button
                    variant="outline"
                    size="sm"
                    className="ml-auto h-7 gap-1 text-[11px] text-amber-600 dark:text-amber-500"
                    onClick={() => void stopTasks()}
                  >
                    <LuSquare className="h-3 w-3" />
                    停止
                  </Button>
                )}
                <Button
                  variant="outline"
                  size="sm"
                  className={cn(
                    "h-7 gap-1 text-[11px] text-destructive",
                    !hasActiveTasks && "ml-auto",
                  )}
                  onClick={() => void clearTasks()}
                >
                  清空列表
                </Button>
              </div>
            )}
            <ScrollArea className="min-h-0 flex-1">
              <div className="space-y-3 pr-2">
                {tasks.length === 0 ? (
                  <div className="rounded-md border border-dashed px-3 py-16 text-center text-xs text-muted-foreground">
                    暂无任务，去「洗稿操作」粘贴链接后点击「开始分析」
                  </div>
                ) : (
                  <div className="space-y-3">
                    {tasks.map((t) => (
                      <TaskCard
                        key={t.key}
                        task={t}
                        onDelete={() => deleteTask(t.key || t.url)}
                        onRetry={() => void retryTask(t)}
                        onRerun={() => void rerunRewrite(t)}
                        highlighted={
                          !!highlightUrl &&
                          (t.url === highlightUrl || t.key === highlightUrl)
                        }
                      />
                    ))}
                  </div>
                )}
              </div>
            </ScrollArea>
          </motion.div>
        )}
      </AnimatePresence>

      <AiRewriteSettingsDialog
        open={settingsOpen}
        onOpenChange={setSettingsOpen}
      />

      {/* 被扔进任务列表的小人：从「开始分析」按钮沿抛物线飞向任务列表 Tab */}
      {flyer &&
        createPortal(
          <motion.div
            key={flyer.key}
            className="pointer-events-none fixed left-0 top-0 z-[9999] text-primary drop-shadow-md"
            initial={{
              x: flyer.x0,
              y: flyer.y0,
              scale: 1,
              rotate: 0,
              opacity: 1,
            }}
            animate={{
              x: flyer.x1,
              y: [flyer.y0, Math.min(flyer.y0, flyer.y1) - 70, flyer.y1],
              scale: [1, 0.9, 0.45],
              rotate: [0, 500],
              opacity: [1, 1, 0],
            }}
            transition={{
              duration: 0.85,
              ease: "linear",
              y: { times: [0, 0.42, 1], ease: ["easeOut", "easeIn"] },
              scale: { times: [0, 0.42, 1] },
              opacity: { times: [0, 0.72, 1] },
            }}
            onAnimationComplete={() => setFlyer(null)}
          >
            <svg
              width="28"
              height="28"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeLinejoin="round"
              aria-hidden
            >
              <circle
                cx="12"
                cy="4.6"
                r="2.4"
                fill="currentColor"
                stroke="none"
              />
              <path d="M12 9.5v5.5" />
              <path d="M12 11 7.2 7.8" />
              <path d="M12 11l4.8-3.2" />
              <path d="M12 15 8.6 20.5" />
              <path d="M12 15l3.4 5.5" />
            </svg>
          </motion.div>,
          document.body,
        )}
    </div>
  );
}

/* ============ 任务卡片（阶段步骤条 + 进度/速度 + 日志 + 结果） ============ */

/** 播放/点赞/评论数缩写（12345 → 1.2万；≥1亿 → 亿）。 */
function fmtMetaCount(n: number): string {
  if (n >= 100000000)
    return `${(n / 100000000).toFixed(1).replace(/\.0$/, "")}亿`;
  if (n >= 10000) return `${(n / 10000).toFixed(1).replace(/\.0$/, "")}万`;
  return n.toLocaleString("en-US");
}

/** 秒数 → 可读时长（65 → 1分05秒）。 */
function fmtMetaDuration(sec: number): string {
  if (sec >= 3600) {
    const h = Math.floor(sec / 3600);
    const m = Math.floor((sec % 3600) / 60);
    const s = Math.floor(sec % 60);
    return `${h}时${String(m).padStart(2, "0")}分${String(s).padStart(2, "0")}秒`;
  }
  if (sec >= 60) {
    return `${Math.floor(sec / 60)}分${String(Math.floor(sec % 60)).padStart(2, "0")}秒`;
  }
  return `${Math.floor(sec)}秒`;
}

function TaskCard({
  task,
  onDelete,
  onRetry,
  onRerun,
  highlighted,
}: {
  task: TaskItem;
  onDelete?: () => void;
  onRetry?: () => void;
  onRerun?: () => void;
  /** 外部「查看」定位：高亮该任务卡并滚动到可见。 */
  highlighted?: boolean;
}) {
  const [showLogs, setShowLogs] = useState(false);
  // 日志放大查看（更高的高度）；新日志到达时自动滚动到底部（贴底跟随）
  const [logsExpanded, setLogsExpanded] = useState(false);
  const logsBoxRef = useRef<HTMLDivElement>(null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: 这些依赖是滚动触发器——新日志到达或高度变化时需重新判断是否贴底，效果体本身只读 DOM
  useEffect(() => {
    const el = logsBoxRef.current;
    if (!el) return;
    const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 60;
    if (nearBottom) el.scrollTop = el.scrollHeight;
  }, [task.logs.length, showLogs, logsExpanded]);
  const order = task.providedText
    ? stageOrderText(task.stage)
    : stageOrder(task.stage);
  // 当前任务的步骤条数组（文案任务没有下载步）
  const stages = task.providedText ? PIPELINE_STAGES_TEXT : PIPELINE_STAGES;
  const isDone = task.status === "done";
  const isError = task.status === "error";
  const isInterrupted = task.status === "interrupted";

  const scoreVal = (() => {
    const s = (task.scoreJson ?? task.result?.score_json ?? {}) as Record<
      string,
      unknown
    >;
    return typeof s.score === "number" ? s.score : undefined;
  })();

  const detailData: DetailData = {
    title: task.result?.title ?? task.title,
    platform: task.result?.platform ?? task.platform,
    transcript:
      task.transcript ?? (task.result?.transcript as string | undefined),
    transcriptSegments:
      task.transcriptSegments ?? task.result?.transcript_segments,
    analyze: task.analyze ?? task.result?.analyze,
    rewriteRef:
      task.rewriteRef ??
      (task.result?.rewrite_ref as DetailData["rewriteRef"] | undefined),
    transcriptZh:
      task.transcriptZh ?? (task.result?.transcript_zh as string | undefined),
    rewrite: task.rewrite ?? task.result?.rewrite,
    score: task.scoreJson ?? task.result?.score_json,
  };
  // yt-dlp 元信息：实时 content 事件或历史 result 里都可能有
  const videoMeta = (task.videoMeta ??
    (task.result?.video_meta as Record<string, unknown> | undefined)) as
    | Record<string, unknown>
    | undefined;
  const metaCount = (k: string): number | null => {
    const v = videoMeta?.[k];
    const n =
      typeof v === "number" ? v : typeof v === "string" ? Number(v) : NaN;
    return Number.isFinite(n) && n > 0 ? n : null;
  };
  const metaStr = (k: string): string | null => {
    const v = videoMeta?.[k];
    const s = typeof v === "string" ? v.trim() : "";
    return s && s !== "NA" && s !== "unknown" ? s : null;
  };
  const metaView = metaCount("view_count");
  const metaLike = metaCount("like_count");
  const metaComment = metaCount("comment_count");
  const metaDuration = metaCount("duration");
  const metaRes = metaStr("resolution");
  const metaDate = metaStr("upload_date");
  const metaUploader = metaStr("uploader");
  const metaHasAny =
    metaView ||
    metaLike ||
    metaComment ||
    metaDuration ||
    metaRes ||
    metaDate ||
    metaUploader;
  const hasDetail =
    task.transcript !== undefined ||
    task.analyze !== undefined ||
    task.rewrite !== undefined ||
    task.scoreJson !== undefined ||
    !!task.result;

  const badge = isDone
    ? {
        text: "完成",
        cls: "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400",
      }
    : isInterrupted
      ? { text: "中断", cls: "bg-amber-500/10 text-amber-600" }
      : isError
        ? { text: "失败", cls: "bg-destructive/10 text-destructive" }
        : {
            text: STAGE_LABEL[task.stage] ?? "处理中",
            cls: "bg-primary/10 text-primary",
          };

  return (
    <div
      data-task-url={task.url}
      className={cn(
        "rounded-lg border bg-card p-4 transition-colors",
        highlighted && "border-primary ring-2 ring-primary/40",
      )}
    >
      {/* 头部 */}
      <div className="flex items-center gap-2">
        {isError || isInterrupted ? (
          <LuCircleX
            className={cn(
              "size-4 shrink-0",
              isInterrupted ? "text-amber-500" : "text-destructive",
            )}
          />
        ) : isDone ? (
          <LuCircleCheck className="size-4 shrink-0 text-emerald-500" />
        ) : (
          <LuLoader className="size-4 shrink-0 animate-spin text-primary" />
        )}
        <span
          className="min-w-0 flex-1 truncate text-sm font-medium"
          title={task.title}
        >
          {task.title || task.url}
        </span>
        {task.platform && (
          <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
            {platformLabel(task.platform)}
          </span>
        )}
        {scoreVal !== undefined && (
          <span
            className={cn(
              "shrink-0 text-xs font-semibold",
              scoreColor(scoreVal),
            )}
          >
            {scoreVal} 分
          </span>
        )}
        <span
          className={cn(
            "shrink-0 rounded px-1.5 py-0.5 text-[10px]",
            badge.cls,
          )}
        >
          {badge.text}
        </span>
        {(isDone || isInterrupted || isError) && onRerun && (
          <button
            type="button"
            className="shrink-0 rounded p-1 text-muted-foreground transition-colors hover:bg-primary/10 hover:text-primary"
            title="重新洗稿：重跑爆点分析 / 洗稿 / 打分（转写复用，最终结果覆盖旧结果）"
            onClick={() => void onRerun()}
          >
            <LuRefreshCw className="size-3.5" />
          </button>
        )}
        {(isError || isInterrupted) && onRetry && (
          <button
            type="button"
            className="shrink-0 rounded p-1 text-muted-foreground transition-colors hover:bg-primary/10 hover:text-primary"
            title={`从失败处重试（已完成步骤自动复用，不重复计费）`}
            onClick={() => void onRetry()}
          >
            <LuRotateCcw className="size-3.5" />
          </button>
        )}
        {onDelete && (
          <button
            type="button"
            className="shrink-0 rounded p-1 text-muted-foreground transition-colors hover:bg-destructive/10 hover:text-destructive"
            title="删除此任务"
            onClick={() => void onDelete()}
          >
            <LuTrash2 className="size-3.5" />
          </button>
        )}
      </div>

      {/* 视频信息行：播放/点赞/评论/时长/分辨率/上传时间/作者（拉到才显示） */}
      {metaHasAny && (
        <div className="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11px] text-muted-foreground">
          {metaView && <span title="播放量">▶ {fmtMetaCount(metaView)}</span>}
          {metaLike && <span title="点赞数">👍 {fmtMetaCount(metaLike)}</span>}
          {metaComment && (
            <span title="评论数">💬 {fmtMetaCount(metaComment)}</span>
          )}
          {metaDuration && (
            <span title="视频时长">⏱ {fmtMetaDuration(metaDuration)}</span>
          )}
          {metaRes && <span title="分辨率">🖥 {metaRes}</span>}
          {metaDate && (
            <span title="上传时间">
              📅{" "}
              {/^\d{8}$/.test(metaDate)
                ? `${metaDate.slice(0, 4)}-${metaDate.slice(4, 6)}-${metaDate.slice(6, 8)}`
                : metaDate}
            </span>
          )}
          {metaUploader && (
            <span className="max-w-40 truncate" title={`作者：${metaUploader}`}>
              👤 {metaUploader}
            </span>
          )}
        </div>
      )}

      {/* 步骤条 */}
      <div className="mt-3 flex items-center">
        {stages.map((s, i) => {
          const stepDone = order > i;
          const active = order === i && !isDone && !isError;
          const failedHere = isError && task.stage === s.key;
          return (
            <div
              key={s.key}
              className="flex flex-1 items-center last:flex-none"
            >
              {failedHere && onRetry ? (
                <button
                  type="button"
                  onClick={() => void onRetry()}
                  title="点击重试这一步（已完成步骤自动复用，不重复计费）"
                  className="flex shrink-0 cursor-pointer items-center gap-1 rounded bg-destructive/10 px-1.5 py-0.5 text-[10px] font-medium text-destructive transition-colors hover:bg-destructive/20"
                >
                  <LuCircleX className="size-3" />
                  {s.label}
                  <LuRotateCcw className="size-3" />
                </button>
              ) : (
                <div
                  className={cn(
                    "flex shrink-0 items-center gap-1 rounded px-1.5 py-0.5 text-[10px]",
                    stepDone
                      ? "text-emerald-600 dark:text-emerald-400"
                      : active
                        ? "bg-primary/10 font-medium text-primary"
                        : "text-muted-foreground",
                  )}
                >
                  {stepDone ? (
                    <LuCircleCheck className="size-3" />
                  ) : (
                    <span className="size-1.5 rounded-full bg-current" />
                  )}
                  {s.label}
                </div>
              )}
              {i < stages.length - 1 && (
                <div
                  className={cn(
                    "mx-1 h-px flex-1",
                    stepDone ? "bg-emerald-500/50" : "bg-border",
                  )}
                />
              )}
            </div>
          );
        })}
      </div>

      {/* 进度条 */}
      <div className="mt-2 flex items-center gap-2">
        <Progress value={task.percent} className="h-1.5 flex-1" />
        <span className="shrink-0 text-[10px] tabular-nums text-muted-foreground">
          {Math.round(task.percent)}%
        </span>
      </div>

      {/* 当前状态 + 速度 + 日志开关 */}
      <div className="mt-1.5 flex items-center gap-2 text-xs">
        <span
          className={cn(isError ? "text-destructive" : "text-muted-foreground")}
        >
          {task.message}
        </span>
        {task.speedText && (
          <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-foreground">
            {task.speedText}
          </span>
        )}
        {showLogs && (
          <button
            type="button"
            className="shrink-0 text-[10px] text-primary hover:underline"
            onClick={() => setLogsExpanded((v) => !v)}
          >
            {logsExpanded ? "还原" : "放大"}
          </button>
        )}
        <button
          type="button"
          className="ml-auto shrink-0 text-[10px] text-primary hover:underline"
          onClick={() => setShowLogs((v) => !v)}
        >
          {showLogs ? "收起日志" : `日志 (${task.logs.length})`}
        </button>
      </div>

      {/* 日志 */}
      {showLogs && (
        <div
          ref={logsBoxRef}
          className={cn(
            "mt-2 overflow-auto rounded-md bg-muted/50 p-2 font-mono text-[10px] leading-relaxed",
            logsExpanded ? "max-h-[420px]" : "max-h-48",
          )}
        >
          {task.logs.length === 0 ? (
            <div className="text-muted-foreground">暂无日志</div>
          ) : (
            task.logs.map((l, i) => (
              <div
                key={i}
                className={cn(
                  "whitespace-pre-wrap break-all",
                  l.level === "error"
                    ? "text-destructive"
                    : l.level === "warn"
                      ? "text-orange-500"
                      : l.level === "debug"
                        ? "text-muted-foreground"
                        : "text-foreground",
                )}
              >
                <span className="text-muted-foreground">{l.time} </span>
                {l.message}
              </div>
            ))
          )}
        </div>
      )}

      {/* 产物：走到哪一步就展示哪一步（转写/分析/洗稿/打分逐步出现） */}
      {hasDetail && (
        <div className="mt-3 border-t pt-3">
          {task.result?.reused && (
            <div className="mb-2 inline-flex items-center gap-1 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
              <LuHistory className="size-3" />
              复用历史结果（未重复计费）
            </div>
          )}
          {!isDone && !isError && (
            <div className="mb-2 inline-flex items-center gap-1 text-[10px] text-primary">
              <LuLoader className="size-3 animate-spin" />
              实时生成中，内容会逐步补全
            </div>
          )}
          <DetailView data={detailData} defaultOpen />
        </div>
      )}
    </div>
  );
}

/* ============ 详情展示（转写 / 爆点分析 / 洗稿文案 / 打分） ============ */

function DetailView({
  data,
  defaultOpen = false,
}: {
  data: DetailData;
  defaultOpen?: boolean;
}) {
  const analyze = (data.analyze ?? {}) as Record<string, unknown>;
  const rewrite = (data.rewrite ?? {}) as Record<string, unknown>;
  const score = (data.score ?? {}) as Record<string, unknown>;
  const [showZh, setShowZh] = useState(false);

  const structure = asArray(analyze.structure) as Record<string, unknown>[];
  const points = toList(analyze.points);
  const keywords = toList(analyze.keywords);
  const authorship = analyze.authorship as Record<string, unknown> | undefined;
  const authorshipReasons = asArray(authorship?.reasons);
  const body = bodyParas(rewrite.body);
  const tags = toList(rewrite.tags);
  const kept = toList(rewrite.kept_points);
  const borrowed = toList(rewrite.borrowed);
  const dimensions = asArray(score.dimensions) as Record<string, unknown>[];
  const suggestions = toList(score.suggestions);
  const scoreVal =
    typeof score.score === "number" ? (score.score as number) : undefined;

  const fullText = composeScriptText(rewrite, body);
  const reportMd =
    typeof rewrite.report_markdown === "string" ? rewrite.report_markdown : "";

  return (
    <details open={defaultOpen} className="group space-y-3">
      <summary className="flex cursor-pointer list-none items-center gap-2 text-sm font-medium">
        <span className="min-w-0 truncate">{data.title || "（无标题）"}</span>
        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] text-muted-foreground">
          {platformLabel(data.platform)}
        </span>
        {data.play_count !== undefined && (
          <span className="shrink-0 text-[10px] text-muted-foreground">
            ▶ {formatCount(data.play_count)}
          </span>
        )}
        {scoreVal !== undefined && (
          <span
            className={cn(
              "shrink-0 text-xs font-semibold",
              scoreColor(scoreVal),
            )}
          >
            {scoreVal} 分
          </span>
        )}
        <span className="ml-auto shrink-0 text-[10px] text-muted-foreground group-open:hidden">
          展开
        </span>
        <span className="ml-auto hidden shrink-0 text-[10px] text-muted-foreground group-open:inline">
          收起
        </span>
      </summary>

      <div className="space-y-3">
        {/* 原始信息 */}
        <div className="flex flex-wrap items-center gap-3 text-[11px] text-muted-foreground">
          {data.created_at && <span>分析时间：{data.created_at}</span>}
          {data.source_url &&
            !String(data.source_url).startsWith("text://") && (
              <button
                type="button"
                className="flex items-center gap-1 text-primary hover:underline"
                onClick={() => void openUrl(data.source_url as string)}
              >
                <LuExternalLink className="size-3" />
                原视频链接
              </button>
            )}
        </div>

        {/* ═══ 分组一：原稿区（这个视频原来讲什么）═══ */}
        <div className="overflow-hidden rounded-lg border border-slate-300/70 dark:border-slate-600/70">
          <div className="border-b border-slate-300/70 bg-slate-100/80 px-3 py-2 dark:border-slate-600/70 dark:bg-slate-800/80">
            <div className="flex items-center gap-1.5 text-sm font-bold text-foreground">
              <LuFileText className="size-4 text-slate-500" />
              原稿（原视频讲了什么）
            </div>
          </div>
          <div className="space-y-3 bg-background/60 p-3">
            <Section title="原稿字幕（转写文案）" tone="slate">
              {data.transcript ? (
                <div className="space-y-2">
                  <div className="flex gap-2">
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 text-[11px]"
                      onClick={() =>
                        void exportSrt({
                          lang: "en",
                          transcript: data.transcript,
                          segments: data.transcriptSegments,
                          title: data.title,
                          forceTranscript: true,
                        })
                      }
                    >
                      <LuFileDown className="size-3.5" />
                      导出原文时间轴字幕(SRT)
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 text-[11px]"
                      onClick={() =>
                        void exportSrt({
                          lang: "zh",
                          transcript: data.transcript,
                          segments: data.transcriptSegments,
                          title: data.title,
                          forceTranscript: true,
                        })
                      }
                    >
                      <LuFileDown className="size-3.5" />
                      导出中文时间轴字幕(SRT)
                    </Button>
                  </div>
                  <p className="whitespace-pre-wrap text-xs leading-relaxed">
                    {data.transcript}
                  </p>
                  {/* 中文原文跳过翻译时 zh 与原文相同，不重复展示 */}
                  {data.transcriptZh &&
                    data.transcriptZh !== data.transcript && (
                      <div>
                        <button
                          type="button"
                          className="text-[11px] text-primary hover:underline"
                          onClick={() => setShowZh((v) => !v)}
                        >
                          {showZh ? "收起中文翻译" : "展开中文翻译"}
                        </button>
                        {showZh && (
                          <div className="mt-1.5 rounded-md bg-muted/50 px-2.5 py-2">
                            <p className="whitespace-pre-wrap text-xs leading-relaxed text-foreground">
                              {data.transcriptZh}
                            </p>
                          </div>
                        )}
                      </div>
                    )}
                </div>
              ) : (
                <Empty />
              )}
            </Section>

            <Section title="AI 拆解：这个视频为什么爆" tone="violet">
              <div className="space-y-2 text-xs">
                <KV k="作品" v={analyze.work} />
                <KV
                  k="集数"
                  v={
                    typeof analyze.episode === "number" && analyze.episode > 0
                      ? `第 ${analyze.episode} 集`
                      : ""
                  }
                />
                <KV k="赛道" v={analyze.category} />
                <KV k="开头钩子" v={analyze.hook} />
                <KV k="主导情绪" v={analyze.emotion} />
                <KV k="可复用套路" v={analyze.reusable} />
                <KV k="一句话总结" v={analyze.summary} />
                {typeof authorship?.verdict === "string" && (
                  <div>
                    <div className="flex items-center gap-1.5">
                      <span className="text-muted-foreground">
                        原稿来源倾向（仅供参考）：
                      </span>
                      <span
                        className={cn(
                          "font-medium",
                          authorship.verdict === "ai"
                            ? "text-warning"
                            : authorship.verdict === "human"
                              ? "text-success"
                              : "text-muted-foreground",
                        )}
                      >
                        {authorship.verdict === "ai"
                          ? "AI 痕迹偏重"
                          : authorship.verdict === "human"
                            ? "人工痕迹偏重"
                            : "无法判断"}
                      </span>
                    </div>
                    {authorshipReasons.length > 0 && (
                      <ul className="mt-1 list-disc space-y-0.5 pl-4">
                        {authorshipReasons.map((r, i) => (
                          <li key={i}>{String(r)}</li>
                        ))}
                      </ul>
                    )}
                  </div>
                )}
                {keywords.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-muted-foreground">关键词：</span>
                    {keywords.map((k, i) => (
                      <span
                        key={i}
                        className="rounded bg-muted px-1.5 py-0.5 text-[10px]"
                      >
                        {k}
                      </span>
                    ))}
                  </div>
                )}
                {structure.length > 0 && (
                  <div>
                    <div className="mb-1 text-muted-foreground">结构拆解：</div>
                    <ol className="space-y-1">
                      {structure.map((s, i) => (
                        <li key={i} className="flex gap-2">
                          <span className="shrink-0 font-medium text-primary">
                            {String(s.stage ?? "")}
                          </span>
                          <span>{String(s.desc ?? "")}</span>
                        </li>
                      ))}
                    </ol>
                  </div>
                )}
                {points.length > 0 && (
                  <div>
                    <div className="mb-1 text-muted-foreground">爆点清单：</div>
                    <ul className="list-disc space-y-1 pl-4">
                      {points.map((p, i) => (
                        <li key={i}>{p}</li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            </Section>
          </div>
        </div>

        {/* ═══ 分组二：AI 洗稿成果（可以直接用的新稿）═══ */}
        <div className="overflow-hidden rounded-lg border-2 border-blue-400/70 dark:border-blue-500/60">
          <div className="border-b border-blue-400/70 bg-blue-50 px-3 py-2 dark:border-blue-500/60 dark:bg-blue-950/60">
            <div className="flex items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-sm font-bold text-foreground">
                <LuSparkles className="size-4 text-blue-500" />
                AI 洗稿成果（可以直接用的新稿）
              </div>
              {scoreVal !== undefined && (
                <span
                  className={cn(
                    "shrink-0 text-sm font-bold",
                    scoreColor(scoreVal),
                  )}
                >
                  {scoreVal} 分
                </span>
              )}
            </div>
          </div>
          <div className="space-y-3 bg-background/60 p-3">
            {/* 洗稿成果报告（汇报式排版：标题+小字+重点+表格） */}
            {reportMd && (
              <div className="rounded-md border border-blue-300/70 bg-blue-50/60 px-3 py-2.5 dark:border-blue-500/50 dark:bg-blue-950/40">
                <div className="mb-1.5 flex items-center justify-between gap-2">
                  <span className="text-xs font-semibold text-foreground">
                    📊 洗稿成果报告
                  </span>
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 gap-1.5 text-[11px]"
                    onClick={() => void copyRewrite(reportMd, "成果报告")}
                  >
                    <LuCopy className="size-3.5" />
                    复制报告
                  </Button>
                </div>
                <div className="max-h-[28rem] overflow-y-auto rounded bg-background/80 px-3 py-2">
                  <ReportMarkdown content={reportMd} />
                </div>
              </div>
            )}

            {/* 成品文稿（可直接复制使用） */}
            {fullText && (
              <div className="rounded-md border border-blue-300/70 bg-blue-50/60 px-3 py-2.5 dark:border-blue-500/50 dark:bg-blue-950/40">
                <div className="mb-1.5 flex items-center justify-between gap-2">
                  <span className="text-xs font-semibold text-foreground">
                    📄 成品文稿（复制即用）
                  </span>
                  <Button
                    variant="outline"
                    size="sm"
                    className="h-7 gap-1.5 text-[11px]"
                    onClick={() => void copyRewrite(fullText)}
                  >
                    <LuCopy className="size-3.5" />
                    复制全文
                  </Button>
                </div>
                <p className="max-h-56 overflow-y-auto whitespace-pre-wrap text-xs leading-relaxed">
                  {fullText}
                </p>
              </div>
            )}

            <Section title="本次参考的爆点库" tone="blue">
              <div className="space-y-2 text-xs">
                {data.rewriteRef?.label || data.rewriteRef?.points ? (
                  <div className="rounded bg-blue-500/10 px-2 py-1.5 text-[11px] text-foreground">
                    <div>
                      参考网感（公司爆点库）：
                      {data.rewriteRef.label || "已注入"}
                      —— 爆点库随每次分析/评分自动积累
                    </div>
                    {(() => {
                      const pts = data.rewriteRef.points ?? {};
                      const layers = (
                        Object.keys(REF_LAYER_LABEL) as (keyof RefPoints)[]
                      ).filter((k) => (pts[k] ?? []).length > 0);
                      if (layers.length === 0) return null;
                      return (
                        <details className="mt-1">
                          <summary className="cursor-pointer select-none text-muted-foreground hover:text-foreground">
                            查看参考的爆点库内容
                          </summary>
                          <div className="mt-1 space-y-1.5">
                            {layers.map((k) => (
                              <div key={k}>
                                <div className="font-medium text-muted-foreground">
                                  {REF_LAYER_LABEL[k]}
                                </div>
                                <ul className="list-disc space-y-0.5 pl-4">
                                  {(pts[k] ?? []).map((line, i) => (
                                    <li key={i}>{line}</li>
                                  ))}
                                </ul>
                              </div>
                            ))}
                          </div>
                        </details>
                      );
                    })()}
                  </div>
                ) : (
                  <div className="text-[11px] text-muted-foreground">
                    本次未注入参考爆点（爆点库为空或拉取失败）
                  </div>
                )}
                {borrowed.length > 0 && (
                  <div>
                    <div className="mb-1 text-muted-foreground">
                      本文借鉴的网感点：
                    </div>
                    <ul className="list-disc space-y-0.5 pl-4">
                      {borrowed.map((b, i) => (
                        <li key={i}>{b}</li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            </Section>

            <Section title="分段细看（钩子 / 正文 / 结尾）" tone="blue">
              <div className="space-y-2 text-xs">
                <KV k="标题" v={rewrite.title} />
                <KV k="前3秒钩子" v={rewrite.hook} />
                {body.length > 0 && (
                  <div>
                    <div className="mb-1 text-muted-foreground">正文：</div>
                    <div className="space-y-1.5">
                      {body.map((p, i) => (
                        <p
                          key={i}
                          className="whitespace-pre-wrap leading-relaxed"
                        >
                          {p}
                        </p>
                      ))}
                    </div>
                  </div>
                )}
                <KV k="结尾引导" v={rewrite.cta} />
                {kept.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-muted-foreground">保留爆点：</span>
                    {kept.map((k, i) => (
                      <span
                        key={i}
                        className="rounded bg-muted px-1.5 py-0.5 text-[10px]"
                      >
                        {k}
                      </span>
                    ))}
                  </div>
                )}
                {tags.length > 0 && (
                  <div className="flex flex-wrap items-center gap-1.5">
                    <span className="text-muted-foreground">标签：</span>
                    {tags.map((t, i) => (
                      <span
                        key={i}
                        className="rounded bg-muted px-1.5 py-0.5 text-[10px]"
                      >
                        {t}
                      </span>
                    ))}
                  </div>
                )}
                {data.transcript && (
                  <div className="mt-1 flex flex-wrap gap-2">
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 text-[11px]"
                      onClick={() => {
                        const transcript = data.transcript;
                        if (transcript)
                          void copyRewrite(transcript, "转写文案");
                      }}
                    >
                      <LuCopy className="size-3.5" />
                      复制转写文案
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 text-[11px]"
                      onClick={() =>
                        void exportSrt({
                          lang: "en",
                          rewrite: data.rewrite,
                          transcript: data.transcript,
                          segments: data.transcriptSegments,
                          title: data.title,
                        })
                      }
                    >
                      <LuFileDown className="size-3.5" />
                      导出英文字幕(SRT)
                    </Button>
                    <Button
                      variant="outline"
                      size="sm"
                      className="h-7 gap-1.5 text-[11px]"
                      onClick={() =>
                        void exportSrt({
                          lang: "zh",
                          rewrite: data.rewrite,
                          transcript: data.transcript,
                          segments: data.transcriptSegments,
                          title: data.title,
                        })
                      }
                    >
                      <LuFileDown className="size-3.5" />
                      导出中文字幕(SRT)
                    </Button>
                  </div>
                )}
              </div>
            </Section>

            <Section title="AI 打分与改进建议" tone="amber">
              {scoreVal === undefined && dimensions.length === 0 ? (
                <Empty />
              ) : (
                <div className="space-y-3 text-xs">
                  <div className="flex items-center gap-3">
                    <span
                      className={cn("text-2xl font-bold", scoreColor(scoreVal))}
                    >
                      {scoreVal ?? "—"}
                    </span>
                    {typeof score.level === "string" && (
                      <Badge variant="secondary" className="text-[10px]">
                        {score.level}
                      </Badge>
                    )}
                  </div>
                  {typeof score.summary === "string" &&
                    score.summary !== "" && (
                      <p className="text-muted-foreground">{score.summary}</p>
                    )}
                  {dimensions.length > 0 && (
                    <div className="space-y-2">
                      {dimensions.map((d, i) => {
                        const ds =
                          typeof d.score === "number" ? (d.score as number) : 0;
                        return (
                          <div key={i} className="space-y-1">
                            <div className="flex items-center justify-between">
                              <span>{String(d.name ?? "")}</span>
                              <span
                                className={cn("font-medium", scoreColor(ds))}
                              >
                                {ds}
                              </span>
                            </div>
                            <Progress value={ds} className="h-1.5" />
                            {typeof d.comment === "string" &&
                              d.comment !== "" && (
                                <div className="text-[10px] text-muted-foreground">
                                  {d.comment}
                                </div>
                              )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                  {suggestions.length > 0 && (
                    <div>
                      <div className="mb-1 text-muted-foreground">
                        改进建议：
                      </div>
                      <ul className="list-disc space-y-1 pl-4">
                        {suggestions.map((s, i) => (
                          <li key={i}>{s}</li>
                        ))}
                      </ul>
                    </div>
                  )}
                </div>
              )}
            </Section>
          </div>
        </div>
      </div>
    </details>
  );
}
/** 洗稿成果报告 Markdown 渲染：标题层级分明、表格带边框、加粗重点高亮。 */
function ReportMarkdown({ content }: { content: string }) {
  return (
    <div className="break-words text-xs">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          p: ({ children }) => (
            <p className="my-1.5 leading-relaxed first:mt-0 last:mb-0">
              {children}
            </p>
          ),
          strong: ({ children }) => (
            <strong className="rounded-sm bg-amber-100 px-0.5 font-semibold text-foreground dark:bg-amber-500/20">
              {children}
            </strong>
          ),
          ul: ({ children }) => (
            <ul className="my-1.5 list-disc space-y-1 pl-4">{children}</ul>
          ),
          ol: ({ children }) => (
            <ol className="my-1.5 list-decimal space-y-1 pl-4">{children}</ol>
          ),
          li: ({ children }) => <li className="leading-relaxed">{children}</li>,
          h1: ({ children }) => (
            <h1 className="mt-1 mb-2 border-b border-border pb-1.5 text-base font-bold tracking-wide first:mt-0">
              {children}
            </h1>
          ),
          h2: ({ children }) => (
            <h2 className="mt-3 mb-1.5 flex items-center gap-1.5 text-sm font-bold text-primary first:mt-0">
              <span className="inline-block h-3.5 w-1 rounded bg-primary" />
              {children}
            </h2>
          ),
          h3: ({ children }) => (
            <h3 className="mt-2 mb-1 text-xs font-semibold">{children}</h3>
          ),
          h4: ({ children }) => (
            <h4 className="mt-2 mb-1 text-xs font-semibold text-muted-foreground">
              {children}
            </h4>
          ),
          table: ({ children }) => (
            <div className="my-2 overflow-x-auto">
              <table className="w-full border-collapse text-[11px]">
                {children}
              </table>
            </div>
          ),
          thead: ({ children }) => (
            <thead className="bg-muted/60">{children}</thead>
          ),
          th: ({ children }) => (
            <th className="border border-border px-2 py-1 text-left font-semibold">
              {children}
            </th>
          ),
          td: ({ children }) => (
            <td className="border border-border px-2 py-1 align-top leading-relaxed">
              {children}
            </td>
          ),
          tr: ({ children }) => (
            <tr className="even:bg-muted/20">{children}</tr>
          ),
          code: ({ className, children }) =>
            className ? (
              <code className={className}>{children}</code>
            ) : (
              <code className="rounded bg-muted px-1 py-0.5 text-[11px]">
                {children}
              </code>
            ),
          pre: ({ children }) => (
            <pre className="my-1.5 overflow-x-auto rounded-md bg-muted/60 p-2 text-[11px] [&_code]:bg-transparent [&_code]:p-0">
              {children}
            </pre>
          ),
          a: ({ children, href }) => (
            <a
              href={href}
              target="_blank"
              rel="noreferrer"
              className="text-primary break-all underline"
            >
              {children}
            </a>
          ),
          blockquote: ({ children }) => (
            <blockquote className="my-2 border-l-2 border-primary/50 bg-muted/30 py-1 pl-2.5 text-muted-foreground">
              {children}
            </blockquote>
          ),
          hr: () => <hr className="my-2.5 border-border" />,
        }}
      >
        {content}
      </ReactMarkdown>
    </div>
  );
}

function Section({
  title,
  tone,
  children,
}: {
  title: string;
  tone: "slate" | "violet" | "blue" | "amber";
  children: ReactNode;
}) {
  const toneClass: Record<string, string> = {
    slate: "border-l-slate-400",
    violet: "border-l-violet-400",
    blue: "border-l-blue-400",
    amber: "border-l-amber-400",
  };
  return (
    <div
      className={cn(
        "rounded-md border border-l-4 bg-background/60 px-3 py-2",
        toneClass[tone],
      )}
    >
      <div className="mb-1.5 text-xs font-semibold">{title}</div>
      {children}
    </div>
  );
}

function KV({ k, v }: { k: string; v: unknown }) {
  const text =
    typeof v === "string" ? v : v === undefined || v === null ? "" : String(v);
  if (!text) return null;
  return (
    <div className="flex gap-2">
      <span className="shrink-0 text-muted-foreground">{k}：</span>
      <span className="whitespace-pre-wrap">{text}</span>
    </div>
  );
}

function Empty() {
  return <span className="text-xs text-muted-foreground">（无）</span>;
}

function TabButton({
  active,
  onClick,
  children,
}: {
  active: boolean;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      className={cn(
        "flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs font-medium transition-colors",
        active
          ? "bg-primary/10 text-primary"
          : "text-muted-foreground hover:bg-muted",
      )}
    >
      {children}
    </button>
  );
}

function StepNo({ n }: { n: number }) {
  return (
    <span className="grid size-5 place-items-center rounded-full bg-primary/10 text-[11px] font-semibold text-primary">
      {n}
    </span>
  );
}

function StatusBadge({ ok, label }: { ok: boolean; label: string }) {
  return (
    <span
      className={cn(
        "inline-flex items-center gap-1.5 rounded-md px-2 py-1",
        ok
          ? "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400"
          : "bg-destructive/10 text-destructive",
      )}
    >
      <span
        className={cn(
          "size-1.5 rounded-full",
          ok ? "bg-emerald-500" : "bg-destructive",
        )}
      />
      {label}
    </span>
  );
}

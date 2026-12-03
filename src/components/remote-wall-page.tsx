"use client";

import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import {
  LuArrowLeft,
  LuChevronDown,
  LuChevronUp,
  LuLoaderCircle,
  LuMaximize,
  LuMaximize2,
  LuMinimize,
  LuMinimize2,
} from "react-icons/lu";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

/** 画面墙的一个格子：一台被控机器（仅查看模式）。 */
export interface RemoteWallTarget {
  key: string;
  clientId: number;
  hostname: string;
  account: string;
  /** 登录账号（英文） */
  username: string;
  /** 中文姓名（角标显示） */
  realName: string;
}

/**
 * 每页画面个数上限：三个快捷预设 + 手动输入自定义（合法范围见下）。
 * 这个值只是本页最多显示多少台（放不下的进下一页）；
 * 网格布局不按这个值排，而是按本页实际台数自动计算
 */
const PAGE_PRESETS = [6, 12, 24] as const;
/** 自定义每页数量的合法范围与默认值 */
const PER_PAGE_MIN = 1;
const PER_PAGE_MAX = 99;
const PER_PAGE_DEFAULT = 6;
const PER_PAGE_STORAGE_KEY = "remote_wall_per_page";
/** 头部设置栏显隐（1=隐藏纯画面） */
const HEADER_STORAGE_KEY = "remote_wall_header_hidden";
/**
 * viewer 页顶部工具栏高度（remote_agent web 的 .toolbar 固定 44px，
 * 含主机名/录制/声音/设置按钮）。画面墙把 iframe 上移这段高度：
 * 工具栏正好藏在格子外面，viewer 的画面区域刚好铺满整个格子
 * （画面上下左右都到边，无需改动被控端页面）
 */
const VIEWER_TOOLBAR_HEIGHT = 44;

/**
 * 量取容器尺寸（ResizeObserver）：格子大小按容器与实际台数精确计算，
 * 保证 16:9 格子在不变形的前提下尽量铺满整屏
 */
function useElementSize<T extends HTMLElement>() {
  const ref = useRef<T | null>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      const rect = el.getBoundingClientRect();
      setSize((prev) =>
        prev.w === rect.width && prev.h === rect.height
          ? prev
          : { w: rect.width, h: rect.height },
      );
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  return [ref, size] as const;
}

/**
 * 多画面墙（监控平台式）：单窗口内 N 个实时画面格子平铺，
 * 每页上限为快捷预设（6/12/24）或手动输入自定义，布局按本页实际
 * 台数自动计算（列=⌈√n⌉），格子保持 16:9 不变形，台数为平方数时
 * 正好铺满整屏；
 * 头部全屏按钮（或 F11 语义）→ 主窗口原生全屏铺满整个屏幕；
 * 点格子右上角放大按钮 → 该画面铺满内容区（同一 iframe 不重连），
 * 再点收起回到网格。Esc 键：先退全屏 → 再收起放大的格子。
 *
 * viewer 无 X-Frame-Options / CSP 限制（自研 agent 页面），iframe 直嵌；
 * 连接密码随 URL 自动鉴权（局域网 pwd / 中继 token），与单开窗口一致。
 */
export function RemoteWallPage({
  targets,
  onClose,
}: {
  targets: RemoteWallTarget[];
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [perPage, setPerPage] = useState<number>(() => {
    const saved = Number(localStorage.getItem(PER_PAGE_STORAGE_KEY));
    return saved >= PER_PAGE_MIN && saved <= PER_PAGE_MAX
      ? saved
      : PER_PAGE_DEFAULT;
  });
  /** 手动输入框的草稿：输入过程允许中间态（如清空），失焦/回车才提交 */
  const [perPageDraft, setPerPageDraft] = useState(String(perPage));
  /** 当前页（0 起）；每页 perPage 个，放不下的进下一页 */
  const [page, setPage] = useState(0);
  /** 已解析的 viewer 地址（key → url） */
  const [urls, setUrls] = useState<Record<string, string>>({});
  const [failedKeys, setFailedKeys] = useState<Set<string>>(new Set());
  /** 放大显示的格子（null=网格模式） */
  const [focusedKey, setFocusedKey] = useState<string | null>(null);
  /** 主窗口原生全屏（铺满整个屏幕） */
  const [isFullscreen, setIsFullscreen] = useState(false);
  /** 全屏状态 ref：卸载清理时读取最新值（effect 闭包不重建） */
  const fullscreenRef = useRef(false);
  /** 头部设置栏隐藏（纯画面监控，画面零间隙；记住选择） */
  const [headerHidden, setHeaderHidden] = useState(
    () => localStorage.getItem(HEADER_STORAGE_KEY) === "1",
  );

  useEffect(() => {
    localStorage.setItem(PER_PAGE_STORAGE_KEY, String(perPage));
  }, [perPage]);

  useEffect(() => {
    localStorage.setItem(HEADER_STORAGE_KEY, headerHidden ? "1" : "0");
  }, [headerHidden]);

  const pageCount = Math.max(1, Math.ceil(targets.length / perPage));
  // 换每页个数时页号可能越界，一并重置
  const safePage = Math.min(page, pageCount - 1);
  const visibleTargets = targets.slice(
    safePage * perPage,
    safePage * perPage + perPage,
  );
  // 布局按本页实际台数自动计算（每页选项只是上限）：
  // 列数=⌈√n⌉、行数=⌈n/列数⌉——9 台→3×3、12 台→4×3、48 台→7×7；
  // 台数正好是平方数（4/9/16/25/36/49…）时行列相等，16:9 格子正好铺满整屏
  const count = visibleTargets.length;
  const layout = useMemo(() => {
    if (count <= 0) return [1, 1] as const;
    const cols = Math.ceil(Math.sqrt(count));
    return [cols, Math.ceil(count / cols)] as const;
  }, [count]);

  // 进入画面墙时并行解析所有机器的连接目标（局域网优先 / 中继回退，同单开逻辑）
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const settled = await Promise.all(
        targets.map(async (tg) => {
          try {
            const target = await invoke<{ url: string }>(
              "bwbrowser_remote_management_target",
              { clientId: tg.clientId, mode: "view" },
            );
            return { key: tg.key, url: target.url, ok: true };
          } catch {
            return { key: tg.key, url: "", ok: false };
          }
        }),
      );
      if (cancelled) return;
      const nextUrls: Record<string, string> = {};
      const nextFailed = new Set<string>();
      for (const s of settled) {
        if (s.ok) {
          nextUrls[s.key] = s.url;
        } else {
          nextFailed.add(s.key);
        }
      }
      setUrls(nextUrls);
      setFailedKeys(nextFailed);
    })();
    return () => {
      cancelled = true;
    };
  }, [targets]);

  // 主窗口原生全屏开关（capability: core:window:allow-set-fullscreen）
  // 广播全局事件 bw-wall-fullscreen：page.tsx 收到后隐藏左侧导航栏
  const applyFullscreen = useCallback(async (next: boolean) => {
    try {
      await getCurrentWindow().setFullscreen(next);
      fullscreenRef.current = next;
      setIsFullscreen(next);
      window.dispatchEvent(
        new CustomEvent("bw-wall-fullscreen", { detail: next }),
      );
    } catch {
      // 权限缺失时保持窗口模式，功能不丢
    }
  }, []);

  const toggleFullscreen = useCallback(() => {
    void applyFullscreen(!fullscreenRef.current);
  }, [applyFullscreen]);

  // 离开画面墙（返回列表）时退出全屏并复位导航栏，避免主窗口卡在全屏态
  useEffect(() => {
    return () => {
      if (fullscreenRef.current) {
        void getCurrentWindow()
          .setFullscreen(false)
          .catch(() => {});
        fullscreenRef.current = false;
        window.dispatchEvent(
          new CustomEvent("bw-wall-fullscreen", { detail: false }),
        );
      }
    };
  }, []);

  // Esc：先退全屏 → 再收起放大的格子
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (fullscreenRef.current) {
        void toggleFullscreen();
        return;
      }
      setFocusedKey(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggleFullscreen]);

  // 格子大小按容器实测尺寸精确计算：16:9 格子取「宽约束 / 高约束」中
  // 较小者，网格整体居中——台数为平方数时正好铺满整屏，
  // 其余台数画面紧挨无黑边、上下（或左右）留对称黑边距；
  // 容器尺寸未量到前先按 1fr 列兜底（ResizeObserver 挂载即触发）
  const [gridRef, gridSize] = useElementSize<HTMLDivElement>();
  const gridStyle = useMemo(() => {
    const { w, h } = gridSize;
    const [cols, rows] = layout;
    if (!w || !h) {
      return {
        gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))`,
        alignContent: "start" as const,
      };
    }
    const cellW = Math.min(w / cols, (h / rows) * (16 / 9));
    const cellH = (cellW * 9) / 16;
    return {
      gridTemplateColumns: `repeat(${cols}, ${cellW}px)`,
      gridTemplateRows: `repeat(${rows}, ${cellH}px)`,
      justifyContent: "center" as const,
      alignContent: "center" as const,
    };
  }, [layout, gridSize]);

  const handlePerPageChange = useCallback((n: number) => {
    setPerPage(n);
    setPage(0);
    setFocusedKey(null);
  }, []);

  // 手动输入提交：非法值回退当前值，合法值夹到 1~99 后生效
  useEffect(() => {
    setPerPageDraft(String(perPage));
  }, [perPage]);
  const commitPerPageDraft = useCallback(() => {
    const n = Math.round(Number(perPageDraft));
    if (Number.isFinite(n) && perPageDraft.trim() !== "") {
      const clamped = Math.min(PER_PAGE_MAX, Math.max(PER_PAGE_MIN, n));
      if (clamped !== perPage) {
        handlePerPageChange(clamped);
        return;
      }
    }
    setPerPageDraft(String(perPage));
  }, [perPageDraft, perPage, handlePerPageChange]);

  const handlePageChange = useCallback((p: number) => {
    setPage(p);
    setFocusedKey(null);
  }, []);

  return (
    <div className="flex h-full flex-col bg-background">
      {/* 头部：返回 + 标题 + 每页个数 + 翻页（全屏或用户收起时隐藏，纯画面） */}
      {!isFullscreen && !headerHidden && (
        <div className="flex items-center justify-between border-b border-border px-4 py-2.5">
          <div className="flex items-center gap-3">
            <Button variant="ghost" size="sm" onClick={onClose}>
              <LuArrowLeft className="w-4 h-4 mr-1.5" />
              {t("remoteManagement.wallBack")}
            </Button>
            <h2 className="text-sm font-medium">
              {t("remoteManagement.wallTitle")}
              <span className="ml-2 text-xs font-normal text-muted-foreground">
                {targets.length}
              </span>
            </h2>
            {/* 全屏按钮放左侧：右上角是窗口关闭按钮（min/max/close 固定
                z-50），放右边会与它挤在一起容易误点 */}
            <Button
              variant="outline"
              size="sm"
              onClick={() => void toggleFullscreen()}
              title={t("remoteManagement.wallFullscreen")}
            >
              <LuMaximize className="w-4 h-4" />
            </Button>
          </div>
          <div className="flex items-center gap-1.5">
            <span className="text-xs text-muted-foreground">
              {t("remoteManagement.wallColsPerRow")}
            </span>
            {/* 快捷预设（点击即用） */}
            {PAGE_PRESETS.map((n) => (
              <button
                key={n}
                type="button"
                className={cn(
                  "h-6 rounded-md px-2 text-xs transition-colors",
                  perPage === n
                    ? "bg-primary text-primary-foreground"
                    : "border border-border text-muted-foreground hover:text-foreground",
                )}
                onClick={() => handlePerPageChange(n)}
              >
                {n}
              </button>
            ))}
            {/* 手动输入自定义每页数量：失焦或回车生效，范围 1~99 */}
            <input
              type="number"
              min={PER_PAGE_MIN}
              max={PER_PAGE_MAX}
              className="h-6 w-14 rounded-md border border-border bg-transparent px-1.5 text-center text-xs tabular-nums outline-none focus:border-primary"
              title={t("remoteManagement.wallCustomPerPage")}
              value={perPageDraft}
              onChange={(e) => setPerPageDraft(e.target.value)}
              onBlur={commitPerPageDraft}
              onKeyDown={(e) => {
                if (e.key === "Enter") e.currentTarget.blur();
              }}
            />
            {/* 翻页：当前页放不下（超出每页个数）的机器进下一页 */}
            {pageCount > 1 && (
              <div className="ml-3 flex items-center gap-1">
                <button
                  type="button"
                  className="h-6 rounded-md border border-border px-2 text-xs text-muted-foreground hover:text-foreground disabled:cursor-not-allowed disabled:opacity-40"
                  disabled={safePage === 0}
                  onClick={() => handlePageChange(safePage - 1)}
                >
                  {t("remoteManagement.wallPrev")}
                </button>
                <span className="min-w-16 text-center text-xs tabular-nums text-muted-foreground">
                  {t("remoteManagement.wallPage", {
                    page: safePage + 1,
                    total: pageCount,
                  })}
                </span>
                <button
                  type="button"
                  className="h-6 rounded-md border border-border px-2 text-xs text-muted-foreground hover:text-foreground disabled:cursor-not-allowed disabled:opacity-40"
                  disabled={safePage >= pageCount - 1}
                  onClick={() => handlePageChange(safePage + 1)}
                >
                  {t("remoteManagement.wallNext")}
                </button>
              </div>
            )}
            {/* 收起设置栏：纯画面监控（画面零间隙），要操作时再唤回 */}
            <button
              type="button"
              className="ml-2 flex h-6 w-6 items-center justify-center rounded text-muted-foreground hover:text-foreground"
              title={t("remoteManagement.wallHideSettings")}
              onClick={() => setHeaderHidden(true)}
            >
              <LuChevronUp className="w-4 h-4" />
            </button>
          </div>
        </div>
      )}

      {/* 收起后的悬浮唤回按钮：低透明度不干扰监控，悬停变亮 */}
      {headerHidden && !isFullscreen && (
        <button
          type="button"
          className="fixed left-2 top-2 z-40 flex h-7 w-7 items-center justify-center rounded bg-black/30 text-white opacity-30 transition-opacity hover:opacity-100"
          title={t("remoteManagement.wallShowSettings")}
          onClick={() => setHeaderHidden(false)}
        >
          <LuChevronDown className="h-4 w-4" />
        </button>
      )}

      {/* 画面网格：每格一个 viewer iframe（view 模式，自动鉴权）。
          格子 16:9 按实际台数自动布局，画面正好填满、画面间零间隙 */}
      <div ref={gridRef} className="relative flex-1 overflow-hidden bg-black">
        <div className="grid h-full w-full" style={gridStyle}>
          {visibleTargets.map((tg) => {
            const url = urls[tg.key];
            const isFocused = focusedKey === tg.key;
            const isHidden = focusedKey !== null && !isFocused;
            const label =
              tg.realName || tg.username || tg.hostname || `#${tg.clientId}`;
            return (
              <div
                key={tg.key}
                className={cn(
                  "relative min-h-0 min-w-0 overflow-hidden bg-black",
                  isHidden && "hidden",
                  isFocused && "fixed inset-4 z-40 shadow-2xl",
                  isFocused && isFullscreen && "inset-0",
                )}
                // 格子固定 16:9（画面正好填满不留黑边）；
                // 放大态用 fixed inset 铺满内容区，不套比例
                style={isFocused ? undefined : { aspectRatio: "16 / 9" }}
              >
                {url ? (
                  <iframe
                    src={url}
                    title={label}
                    className="absolute left-0 w-full border-0 bg-black"
                    // 上移 44px 藏掉 viewer 顶部工具栏（设置/录制/声音），
                    // 加高 44px 让画面区域正好铺满格子（四边到边）
                    style={{
                      top: -VIEWER_TOOLBAR_HEIGHT,
                      height: `calc(100% + ${VIEWER_TOOLBAR_HEIGHT}px)`,
                    }}
                  />
                ) : failedKeys.has(tg.key) ? (
                  <div className="flex h-full w-full items-center justify-center text-xs text-muted-foreground">
                    {t("remoteManagement.wallFailed")} · {label}
                  </div>
                ) : (
                  <div className="flex h-full w-full flex-col items-center justify-center gap-2 text-xs text-muted-foreground">
                    <LuLoaderCircle className="h-5 w-5 animate-spin" />
                    {t("remoteManagement.wallConnecting")} · {label}
                  </div>
                )}
                {/* 格子角标：中文姓名（右下角，全屏/放大时常显） */}
                {url && (
                  <div className="pointer-events-none absolute bottom-2 right-2 z-10 max-w-[60%] truncate rounded bg-black/60 px-2 py-0.5 text-[11px] text-white">
                    {label}
                  </div>
                )}
                {/* 放大 / 收起：放大态和全屏网格都放左上角，
                    右上角是 bwbrowser 窗口控制按钮（min/max/close 固定
                    z-50），放右边会叠在关闭按钮下面容易误点 */}
                {url && (
                  <button
                    type="button"
                    className={cn(
                      "absolute z-10 flex h-6 w-6 items-center justify-center rounded bg-black/60 text-white hover:bg-black/80",
                      isFocused
                        ? "left-3 top-3"
                        : isFullscreen
                          ? "left-2 top-2"
                          : "right-2 top-2",
                    )}
                    title={
                      isFocused
                        ? t("remoteManagement.wallUnfocus")
                        : t("remoteManagement.wallFocus")
                    }
                    onClick={() => setFocusedKey(isFocused ? null : tg.key)}
                  >
                    {isFocused ? (
                      <LuMinimize2 className="h-3.5 w-3.5" />
                    ) : (
                      <LuMaximize2 className="h-3.5 w-3.5" />
                    )}
                  </button>
                )}
              </div>
            );
          })}
        </div>
      </div>

      {/* 全屏时的悬浮退出按钮：放左上角（标题栏正下方），避开右上角的
          窗口关闭按钮；低透明度，悬停变亮；Esc 同效 */}
      {isFullscreen && (
        <button
          type="button"
          className="fixed left-4 top-16 z-50 flex h-8 w-8 items-center justify-center rounded bg-black/40 text-white opacity-30 transition-opacity hover:opacity-100"
          title={t("remoteManagement.wallExitFullscreen")}
          onClick={() => void toggleFullscreen()}
        >
          <LuMinimize className="h-4 w-4" />
        </button>
      )}
    </div>
  );
}

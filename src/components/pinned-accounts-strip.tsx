"use client";

import { invoke } from "@tauri-apps/api/core";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { LuLoaderCircle, LuX } from "react-icons/lu";
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip";
import type { BwbrowserAccount } from "@/hooks/use-bwbrowser-accounts";
import { useBwbrowserAuth } from "@/hooks/use-bwbrowser-auth";
import {
  BROWSER_COMPANY_CHANGED_EVENT,
  useBwbrowserCompany,
} from "@/hooks/use-bwbrowser-company";
import { useBwbrowserPermissions } from "@/hooks/use-bwbrowser-permissions";
import {
  getPinnedIds,
  setPinnedIds,
  togglePinnedAccount,
  usePinnedAccountIds,
} from "@/hooks/use-pinned-accounts";
import { showErrorToast } from "@/lib/toast-utils";
import { cn } from "@/lib/utils";

const resolveAvatarUrl = (url?: string | null): string | null => {
  if (!url) return null;
  const v = url.trim();
  if (!v) return null;
  if (/^https?:\/\//i.test(v) || v.startsWith("data:")) return v;
  return `https://baowenku.com/tk/${v.replace(/^\/+/, "")}`;
};

/**
 * 顶部「置顶账号」快捷入口（2026-12-23）：放在工具库 TAB 右侧，
 * 上边头像、下边文字；按置顶顺序依次排列，点击进入（启动）该账号。
 * 置顶由账号列表名称右侧的 📌 按钮操作；这里仅展示、启动与悬停 × 取消。
 */
export function PinnedAccountsStrip(): ReactNode {
  const { isLoggedIn } = useBwbrowserAuth();
  const { isSuperAdmin, permissionsReady } = useBwbrowserPermissions();
  const { selectedCompanyId } = useBwbrowserCompany(
    isSuperAdmin,
    isLoggedIn,
    permissionsReady,
  );
  const [eventCompanyId, setEventCompanyId] = useState<
    number | null | undefined
  >(undefined);
  useEffect(() => {
    const onChanged = (e: Event) => {
      setEventCompanyId((e as CustomEvent<number | null>).detail);
    };
    window.addEventListener(BROWSER_COMPANY_CHANGED_EVENT, onChanged);
    return () =>
      window.removeEventListener(BROWSER_COMPANY_CHANGED_EVENT, onChanged);
  }, []);
  const companyId =
    eventCompanyId !== undefined ? eventCompanyId : selectedCompanyId;

  const pinnedIds = usePinnedAccountIds(companyId);
  const [details, setDetails] = useState<Map<number, BwbrowserAccount>>(
    () => new Map(),
  );
  // 多账号并发启动：Set 记录正在启动的账号，互不阻塞，只拦同账号重复点
  const [launchingIds, setLaunchingIds] = useState<Set<number>>(new Set());
  // 拖拽排序（Pointer Events 方案：Tauri WebView 里 HTML5 draggable
  // 在 button / Tooltip 包裹的元素上不触发 dragstart）
  const [dragOverIndex, setDragOverIndex] = useState<number | null>(null);
  // 拖动中的卡片要跟着鼠标走：dragIndex 标记哪张在拖，dragXOffset 实时位移
  const [dragIndex, setDragIndex] = useState<number | null>(null);
  const [dragXOffset, setDragXOffset] = useState(0);
  const itemRefs = useRef<(HTMLDivElement | null)[]>([]);
  const dragState = useRef<{
    index: number;
    elm: HTMLDivElement;
    pointerId: number;
    startX: number;
    targetIndex: number;
    moved: boolean;
  } | null>(null);
  // 拖拽结束后浏览器仍会派发一次 click，用它拦截，避免误触发启动
  const suppressClick = useRef(false);

  const reorderPinned = useCallback(
    (fromIndex: number, toIndex: number) => {
      if (fromIndex === toIndex) return;
      const cur = getPinnedIds(companyId);
      const next = [...cur];
      const [moved] = next.splice(fromIndex, 1);
      next.splice(toIndex, 0, moved);
      setPinnedIds(companyId, next);
    },
    [companyId],
  );

  const finishDrag = useCallback(() => {
    const ds = dragState.current;
    dragState.current = null;
    setDragOverIndex(null);
    setDragIndex(null);
    setDragXOffset(0);
    if (ds && ds.moved) {
      suppressClick.current = true;
      window.setTimeout(() => {
        suppressClick.current = false;
      }, 300);
      reorderPinned(ds.index, ds.targetIndex);
    }
  }, [reorderPinned]);

  const onItemPointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>, index: number) => {
      if (e.button !== 0) return;
      if (launchingIds.has(pinnedIds[index])) return;
      dragState.current = {
        index,
        elm: e.currentTarget,
        pointerId: e.pointerId,
        startX: e.clientX,
        targetIndex: index,
        moved: false,
      };
      // 不能在这里 setPointerCapture：会把 click 转发到外层容器，
      // 按钮永远收不到点击（表现为"点了没反应"）。拖拽确认后才捕获。
    },
    [launchingIds, pinnedIds],
  );

  const onItemPointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const ds = dragState.current;
      if (!ds) return;
      // 超过 6px 才算拖拽，否则视为点击（正常启动）
      if (!ds.moved && Math.abs(e.clientX - ds.startX) > 6) {
        ds.moved = true;
        setDragIndex(ds.index);
        // 拖拽确认后才捕获指针：移出卡片范围事件也继续下发；
        // 普通点击不捕获，click 才能正常到达按钮
        if (!ds.elm.hasPointerCapture(ds.pointerId)) {
          try {
            ds.elm.setPointerCapture(ds.pointerId);
          } catch {
            /* ignore */
          }
        }
      }
      if (!ds.moved) return;
      // 被拖的图标实时跟随鼠标横向移动
      setDragXOffset(e.clientX - ds.startX);
      // 根据指针与各卡片中心点的位置，算出目标落点
      let target = ds.index;
      let found = false;
      const els = itemRefs.current;
      for (let i = 0; i < els.length; i++) {
        const el = els[i];
        if (!el) continue;
        const r = el.getBoundingClientRect();
        if (e.clientX < r.left + r.width / 2) {
          target = i;
          found = true;
          break;
        }
      }
      if (!found && els.length > 0) target = els.length - 1;
      if (target !== ds.index) {
        ds.targetIndex = target;
        setDragOverIndex(target);
      }
    },
    [],
  );

  const onItemPointerEnd = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const ds = dragState.current;
      // 拖拽确认后捕获发生在按下时的那个元素上，释放也要用它
      const elm = ds?.elm ?? e.currentTarget;
      if (elm.hasPointerCapture(e.pointerId)) {
        try {
          elm.releasePointerCapture(e.pointerId);
        } catch {
          /* ignore */
        }
      }
      finishDrag();
    },
    [finishDrag],
  );

  const onItemPointerCancel = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      const ds = dragState.current;
      const elm = ds?.elm ?? e.currentTarget;
      if (elm.hasPointerCapture(e.pointerId)) {
        try {
          elm.releasePointerCapture(e.pointerId);
        } catch {
          /* ignore */
        }
      }
      dragState.current = null;
      setDragOverIndex(null);
      setDragIndex(null);
      setDragXOffset(0);
    },
    [],
  );

  // 按置顶顺序拉取账号详情（头像、名称、启动权限），失败静默跳过
  useEffect(() => {
    if (!isLoggedIn || pinnedIds.length === 0) {
      setDetails(new Map());
      return;
    }
    let disposed = false;
    void (async () => {
      const results = await Promise.allSettled(
        pinnedIds.map((id) =>
          invoke<BwbrowserAccount>("bwbrowser_get_account_detail", {
            accountId: id,
          }),
        ),
      );
      if (disposed) return;
      const next = new Map<number, BwbrowserAccount>();
      for (let i = 0; i < pinnedIds.length; i++) {
        const r = results[i];
        if (r.status === "fulfilled") next.set(pinnedIds[i], r.value);
      }
      setDetails(next);
    })();
    return () => {
      disposed = true;
    };
  }, [pinnedIds, isLoggedIn]);

  const launchAccount = useCallback(
    async (account: BwbrowserAccount) => {
      if (account.launch_allowed === false) {
        showErrorToast("该账号超出当前套餐的启动配额，无法启动浏览器");
        return;
      }
      // 同一账号重复点击不启动；不同账号可并发启动（互不等待）
      if (launchingIds.has(account.id)) return;
      setLaunchingIds((prev) => new Set(prev).add(account.id));
      try {
        await invoke("bwbrowser_launch_account", {
          accountId: account.id,
          accountName: account.account_name || String(account.id),
          envUuid: account.env_uuid ?? null,
          proxyNode: account.proxy_node ?? null,
          platform: account.platform ?? null,
          targetPlatform: null,
        });
      } catch (err) {
        showErrorToast(
          `启动失败: ${err instanceof Error ? err.message : String(err)}`,
        );
      } finally {
        setLaunchingIds((prev) => {
          const next = new Set(prev);
          next.delete(account.id);
          return next;
        });
      }
    },
    [launchingIds],
  );

  const unpin = useCallback(
    (id: number) => {
      togglePinnedAccount(companyId, id);
      setDetails((prev) => {
        if (!prev.has(id)) return prev;
        const next = new Map(prev);
        next.delete(id);
        return next;
      });
    },
    [companyId],
  );

  if (!isLoggedIn || pinnedIds.length === 0) return null;

  return (
    <div
      data-pinned-strip
      className="ml-2 flex shrink-0 items-center gap-1 overflow-x-auto border-l border-border pl-2 scrollbar-none"
    >
      {pinnedIds.map((id, index) => {
        const acc = details.get(id);
        const name = acc?.account_name || `#${id}`;
        const avatar = resolveAvatarUrl(acc?.avatar_url);
        const isLaunching = launchingIds.has(id);
        const isDragging = dragIndex === index;
        // 标签：优先 tags_list，否则按逗号拆 tags
        const tagText = acc?.tags_list?.length
          ? acc.tags_list.join("、")
          : acc?.tags
            ? acc.tags
                .split(",")
                .map((s) => s.trim())
                .filter(Boolean)
                .join("、")
            : "";
        const tipLines: string[] = [
          acc?.owner_name ? `归属人：${acc.owner_name}` : null,
          acc?.phone_id ? `手机编号：${acc.phone_id}` : null,
          tagText ? `标签：${tagText}` : null,
          acc?.remark ? `备注：${acc.remark}` : null,
        ].filter((x): x is string => x != null);
        return (
          <div
            key={id}
            ref={(el) => {
              itemRefs.current[index] = el;
            }}
            onPointerDown={(e) => onItemPointerDown(e, index)}
            onPointerMove={onItemPointerMove}
            onPointerUp={onItemPointerEnd}
            onPointerCancel={onItemPointerCancel}
            className={cn(
              "group relative shrink-0 touch-none select-none transition-colors",
              dragOverIndex === index &&
                !isDragging &&
                "rounded bg-accent/60 ring-1 ring-primary/40",
              isDragging &&
                "z-20 scale-105 opacity-95 shadow-lg shadow-black/20",
            )}
            style={
              isDragging
                ? {
                    transform: `translateX(${dragXOffset}px)`,
                    willChange: "transform",
                  }
                : undefined
            }
          >
            <Tooltip>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  disabled={isLaunching}
                  onClick={() => {
                    // 拖拽结束后浏览器补发的 click 在这里拦截，避免误启动
                    if (suppressClick.current) {
                      suppressClick.current = false;
                      return;
                    }
                    acc && void launchAccount(acc);
                  }}
                  className="flex min-w-16 max-w-20 flex-col items-center justify-center gap-0.5 rounded px-2 py-1 text-xs font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-foreground disabled:opacity-60"
                >
                  {isLaunching ? (
                    <LuLoaderCircle className="size-6 shrink-0 animate-spin text-primary" />
                  ) : avatar ? (
                    <span
                      role="img"
                      aria-label={name}
                      className="size-6 shrink-0 rounded-full border border-border bg-cover bg-center"
                      style={{ backgroundImage: `url(${avatar})` }}
                    />
                  ) : (
                    <span className="grid size-6 shrink-0 place-items-center rounded-full border border-amber-500/40 bg-amber-500/15 text-[10px] font-bold text-amber-600 dark:text-amber-400">
                      {name.charAt(0).toUpperCase()}
                    </span>
                  )}
                  <span className="w-full truncate text-center text-[10px] leading-none">
                    {name}
                  </span>
                </button>
              </TooltipTrigger>
              <TooltipContent>
                <div className="flex max-w-[280px] flex-col gap-0.5 break-words">
                  <span className="font-medium">{name}</span>
                  {tipLines.map((line) => (
                    <span key={line} className="opacity-90 whitespace-pre-wrap">
                      {line}
                    </span>
                  ))}
                </div>
              </TooltipContent>
            </Tooltip>
            <button
              type="button"
              onClick={() => unpin(id)}
              title="取消置顶"
              className="absolute -top-0.5 -right-0.5 hidden size-3.5 place-items-center rounded-full bg-muted text-muted-foreground hover:bg-destructive hover:text-destructive-foreground group-hover:grid"
            >
              <LuX className="size-2.5" />
            </button>
          </div>
        );
      })}
    </div>
  );
}

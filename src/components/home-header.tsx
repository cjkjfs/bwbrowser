"use client";

import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { useReducedMotion } from "motion/react";
import {
  type ReactNode,
  useCallback,
  useEffect,
  useRef,
  useState,
} from "react";
import { useTranslation } from "react-i18next";
import { GoPlus } from "react-icons/go";
import {
  LuChevronLeft,
  LuChevronRight,
  LuCircleHelp,
  LuSearch,
  LuX,
} from "react-icons/lu";
import { useBwbrowserAuth } from "@/hooks/use-bwbrowser-auth";
import { useCloudAuth } from "@/hooks/use-cloud-auth";
import { useWindowDecorations } from "@/hooks/use-window-decorations";
import { getCurrentOS } from "@/lib/browser-utils";
import {
  PROFILE_SEARCH_EXAMPLES,
  PROFILE_SEARCH_FIELDS,
  PROFILE_SEARCH_OPERATORS,
} from "@/lib/profile-search";
import { cn } from "@/lib/utils";
import type { GroupWithCount } from "@/types";
import { UNGROUPED_DROP_ID, useProfileGroupDrag } from "./profile-group-drag";
import { Button } from "./ui/button";
import { Input } from "./ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "./ui/popover";
import { Tooltip, TooltipContent, TooltipTrigger } from "./ui/tooltip";

const HOLD_MS = 150;
const DRAG_THRESHOLD_PX = 3;

// Any interactive control (buttons, links, inputs) must NOT start a window
// drag when pressed — otherwise the press-and-hold / drag-threshold logic below
// hands the pointer to the OS window-move loop and the control's click never
// fires (e.g. the "+ New" button needing a double-click, and the window
// un-maximizing on Windows). Mirrors the guard handleDoubleClick already uses.
const isInteractiveTarget = (target: EventTarget | null): boolean => {
  if (!(target instanceof Element)) return false;
  const el = target.closest(
    "button, a, [role='button'], input, select, textarea, [contenteditable=''], [contenteditable='true'], [data-pinned-strip]",
  );
  return el !== null;
};

const ALL_FILTER_ID = "__all__";

interface Props {
  onCreateProfileDialogOpen: (open: boolean) => void;
  searchQuery: string;
  onSearchQueryChange: (query: string) => void;
  groups: GroupWithCount[];
  totalProfiles: number;
  selectedGroupId: string | null;
  onGroupSelect: (groupId: string) => void;
  pageTitle?: string;
  /** 爆文库 TAB（2026-11-21）：标题栏显示 工作台/爆文库 切换。
      purchaseActive（2026-12-02）：购买会员面板打开时两个 TAB 都不选中，
      点「工作台」由 onChange(false) 关闭购买页回到工作台。
      2026-12-02：两个 TAB 常显——进网站后台是所有登录用户的入口，
      不再按 vps_bind 绑定状态显隐。 */
  baowenkuTab?: {
    active: boolean;
    onChange: (active: boolean) => void;
    purchaseActive?: boolean;
  };
  /** 工具库 TAB（2026-12-13）：页面内嵌视图切换（同爆文库模式）。
      清单为空时整个字段不传 → TAB 不显示。 */
  toolsTab?: {
    active: boolean;
    onChange: (active: boolean) => void;
  };
  /** 工具库右侧的置顶账号快捷入口（2026-12-23） */
  pinnedAccountsSlot?: ReactNode;
}

/**
 * What the search box understands. The vocabulary is data owned by the parser
 * (`src/lib/profile-search.ts`), so the tokens listed here cannot drift from the
 * ones a query is actually matched against; only the prose beside them is
 * translated, because the tokens themselves have to mean the same thing to
 * everybody who is handed a query.
 */
const SearchSyntaxHelp = () => {
  const { t } = useTranslation();

  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          aria-label={t("search.helpLabel")}
          className="grid size-6 shrink-0 place-items-center rounded-sm text-muted-foreground transition-colors duration-100 hover:bg-accent hover:text-accent-foreground"
        >
          <LuCircleHelp className="size-3.5" />
        </button>
      </PopoverTrigger>
      <PopoverContent
        align="end"
        className="w-96 max-w-[calc(100vw-1.5rem)] p-0"
      >
        <div className="space-y-3 p-3 text-xs">
          <div>
            <p className="font-medium text-foreground">
              {t("search.helpTitle")}
            </p>
            <p className="mt-1 text-muted-foreground">
              {t("search.helpIntro")}
            </p>
          </div>

          <div>
            <p className="font-medium text-foreground">
              {t("search.fieldsTitle")}
            </p>
            <div className="mt-1.5 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
              {PROFILE_SEARCH_FIELDS.map((field) => (
                <div key={field.key} className="contents">
                  <code className="font-mono text-[11px] text-foreground">
                    {field.key}:
                  </code>
                  <span className="text-muted-foreground">
                    {t(field.labelKey)}
                    {field.values ? (
                      <span className="ml-1.5 font-mono text-[10px] text-muted-foreground/70">
                        {field.values.join(" ")}
                      </span>
                    ) : null}
                  </span>
                </div>
              ))}
            </div>
          </div>

          <div>
            <p className="font-medium text-foreground">
              {t("search.operatorsTitle")}
            </p>
            <div className="mt-1.5 grid grid-cols-[auto_1fr] gap-x-3 gap-y-1">
              {PROFILE_SEARCH_OPERATORS.map((operator) => (
                <div key={operator.labelKey} className="contents">
                  <code className="font-mono text-[11px] text-foreground">
                    {operator.token}
                  </code>
                  <span className="text-muted-foreground">
                    {t(operator.labelKey)}
                  </span>
                </div>
              ))}
            </div>
          </div>

          <div>
            <p className="font-medium text-foreground">
              {t("search.examplesTitle")}
            </p>
            <div className="mt-1.5 space-y-1.5">
              {PROFILE_SEARCH_EXAMPLES.map((example) => (
                <div key={example.labelKey}>
                  <code className="font-mono text-[11px] text-foreground">
                    {example.query}
                  </code>
                  <p className="text-muted-foreground">{t(example.labelKey)}</p>
                </div>
              ))}
            </div>
          </div>
        </div>
      </PopoverContent>
    </Popover>
  );
};

/**
 * 会员类型文字配色（2026-12-02）：不同套餐不同颜色，纯彩色文字。
 * 免费版=橙、标准版=蓝、专业版=紫、旗舰版=金；未知套餐回退中性色。
 * 按服务端下发的 plan_name（中文标签）匹配，深浅主题均适配。
 */
function planTone(planName: string): string {
  const name = planName || "";
  if (name.includes("旗舰")) return "text-amber-600 dark:text-amber-400";
  if (name.includes("专业")) return "text-violet-600 dark:text-violet-400";
  if (name.includes("标准")) return "text-sky-600 dark:text-sky-400";
  if (name.includes("免费")) return "text-orange-500 dark:text-orange-400";
  return "text-muted-foreground";
}

/**
 * 工作台 TAB 彩色图标（2026-12-02）：四色圆角方块拼的 dashboard 网格，
 * 自绘 SVG 固定填充色，选中/未选中态都是彩色。
 */
function DashboardIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} aria-hidden="true">
      <rect x="3" y="3" width="8" height="8" rx="2" fill="#3b82f6" />
      <rect x="13" y="3" width="8" height="8" rx="2" fill="#14b8a6" />
      <rect x="3" y="13" width="8" height="8" rx="2" fill="#f59e0b" />
      <rect x="13" y="13" width="8" height="8" rx="2" fill="#8b5cf6" />
    </svg>
  );
}

/**
 * 爆文库 TAB 彩色图标（2026-12-02）：双层火焰——外焰橙、内焰金，
 * 自绘 SVG 固定填充色，呼应「爆」。
 */
function FlameIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} aria-hidden="true">
      <path
        d="M12 2C12 2 5 8.5 5 14a7 7 0 0 0 14 0C19 8.5 12 2 12 2z"
        fill="#f97316"
      />
      <path
        d="M12 9.2c-1.9 2.3-3.1 4.1-3.1 5.9a3.1 3.1 0 0 0 6.2 0c0-1.8-1.2-3.6-3.1-5.9z"
        fill="#fbbf24"
      />
    </svg>
  );
}

/**
 * 工具库 TAB 彩色图标（2026-12-13）：扳手造型，青色固定填充，呼应「工具」。
 */
function ToolsIcon({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" className={className} aria-hidden="true">
      <path
        d="M21.2 6.4a5.4 5.4 0 0 1-7.3 6.6L7.6 19.3a2.1 2.1 0 0 1-3-3l6.3-6.3a5.4 5.4 0 0 1 6.6-7.3l-3 3 .7 2.8 2.8.7 3.2-2.8z"
        fill="#14b8a6"
      />
    </svg>
  );
}

/**
 * 标题栏左上角用户/公司信息区（2026-12-02 方案 A）：头像放大（34px）
 * 左侧贯通两行；第一行 = 用户名 + 职位，第二行 = 公司名 + 会员类型
 * （彩色文字，点击 → 拉取 PHP 服务器套餐充值页 auto_login URL → 派发
 * bw-open-purchase 事件，由 page.tsx 打开内嵌 iframe 面板）。
 * 用户名/职位/头像来自 Bwbrowser 登录态；公司名/会员类型来自云端
 * （teamName / planName，companies 表无 logo 字段故不渲染 logo）。
 */
const UserBadge = () => {
  const { user } = useBwbrowserAuth();
  const { user: cloudUser } = useCloudAuth();
  const [opening, setOpening] = useState(false);

  if (!user && !cloudUser) return null;

  const displayName =
    user?.realName || user?.email || cloudUser?.realName || "";
  const initial = displayName.charAt(0).toUpperCase() || "?";
  const teamRole = user?.teamRole || "";
  const teamName = cloudUser?.teamName || "";
  const planName = cloudUser?.planName || "";
  // 购买权限（2026-12-02）：仅管理岗可点会员类型进购买页。角色取值来自
  // 服务端 users.role（Rust 原样透传为 teamRole）：manager=管理员 /
  // supervisor=主管 / leader=组长；member、hr 等为普通成员不可购买。
  // （注意：不是云登录体系的 owner/admin——那是另一套账号体系。）
  const canBuy =
    !teamRole || ["manager", "supervisor", "leader"].includes(teamRole);

  const handleBuy = async () => {
    if (opening) return;
    setOpening(true);
    try {
      const url = await invoke<string>("bwbrowser_get_purchase_url");
      window.dispatchEvent(
        new CustomEvent<{ url: string }>("bw-open-purchase", {
          detail: { url },
        }),
      );
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      window.dispatchEvent(
        new CustomEvent<{ message: string }>("bw-purchase-error", {
          detail: { message: msg },
        }),
      );
    } finally {
      setOpening(false);
    }
  };

  return (
    <div className="ml-3 flex min-w-0 items-center gap-2.5">
      {user?.avatar ? (
        <span
          role="img"
          aria-label={displayName}
          className="size-[34px] shrink-0 rounded-full bg-cover bg-center"
          style={{ backgroundImage: `url(${user.avatar})` }}
        />
      ) : (
        <span className="grid size-[34px] shrink-0 place-items-center rounded-full bg-primary text-sm font-semibold text-primary-foreground">
          {initial}
        </span>
      )}
      <div className="flex min-w-0 flex-col justify-center gap-0.5">
        <div className="flex items-center gap-2">
          <span
            className="max-w-40 truncate text-[13px] leading-[15px] font-semibold text-card-foreground"
            title={displayName}
          >
            {displayName}
          </span>
          {teamRole ? (
            <span className="text-[11px] leading-[13px] text-muted-foreground">
              {teamRole}
            </span>
          ) : null}
        </div>
        {teamName || planName ? (
          <div className="flex items-center gap-2">
            {teamName ? (
              <span
                className="max-w-44 truncate text-xs leading-[14px] text-muted-foreground"
                title={teamName}
              >
                {teamName}
              </span>
            ) : null}
            {planName ? (
              canBuy ? (
                <button
                  type="button"
                  onClick={handleBuy}
                  disabled={opening}
                  title="点击购买会员"
                  className={[
                    "text-[11px] leading-[13px] font-medium whitespace-nowrap underline-offset-2 transition-colors hover:underline disabled:opacity-60",
                    planTone(planName),
                  ].join(" ")}
                >
                  {opening ? "打开中…" : planName}
                </button>
              ) : (
                <span
                  title="仅管理员可购买会员"
                  className={[
                    "text-[11px] leading-[13px] font-medium whitespace-nowrap",
                    planTone(planName),
                  ].join(" ")}
                >
                  {planName}
                </span>
              )
            ) : null}
          </div>
        ) : null}
      </div>
    </div>
  );
};

const HomeHeader = ({
  onCreateProfileDialogOpen,
  searchQuery,
  onSearchQueryChange,
  groups,
  totalProfiles,
  selectedGroupId,
  onGroupSelect,
  pageTitle,
  baowenkuTab,
  toolsTab,
  pinnedAccountsSlot,
}: Props) => {
  const { t } = useTranslation();
  const profileDrag = useProfileGroupDrag();
  const reducedMotion = useReducedMotion();
  const [platform, setPlatform] = useState<string>("macos");

  useEffect(() => {
    setPlatform(getCurrentOS());
  }, []);

  const isMacOS = platform === "macos";
  const isLinux = platform === "linux";
  const showProfileToolbar = !pageTitle;

  // Same hook the controls use, so the reserved space can never disagree with
  // what is actually drawn.
  const decorations = useWindowDecorations();
  const linuxLayout = decorations.clientSide ? decorations.layout : null;

  // Press-and-hold drag: any pixel of the sys-bar becomes a drag handle after
  // HOLD_MS, but quick clicks still reach buttons/inputs underneath.
  const holdTimeoutRef = useRef<number | null>(null);
  const dragStartRef = useRef<{ x: number; y: number } | null>(null);
  const dragStartedRef = useRef(false);
  const activePointerIdRef = useRef<number | null>(null);
  const dragRootRef = useRef<HTMLDivElement | null>(null);

  const clearHold = useCallback(() => {
    if (holdTimeoutRef.current !== null) {
      window.clearTimeout(holdTimeoutRef.current);
      holdTimeoutRef.current = null;
    }
  }, []);

  const beginDrag = useCallback(() => {
    if (dragStartedRef.current) return;
    dragStartedRef.current = true;
    clearHold();
    void getCurrentWindow().startDragging();
  }, [clearHold]);

  useEffect(() => {
    return () => {
      clearHold();
    };
  }, [clearHold]);

  const handlePointerDown = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (e.button !== 0) return;
      if (isInteractiveTarget(e.target)) return;

      dragStartedRef.current = false;
      dragStartRef.current = { x: e.clientX, y: e.clientY };
      activePointerIdRef.current = e.pointerId;

      clearHold();
      holdTimeoutRef.current = window.setTimeout(() => {
        holdTimeoutRef.current = null;
        beginDrag();
      }, HOLD_MS);
    },
    [beginDrag, clearHold],
  );

  const handlePointerMove = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (
        dragStartedRef.current ||
        dragStartRef.current === null ||
        activePointerIdRef.current !== e.pointerId
      ) {
        return;
      }
      const dx = e.clientX - dragStartRef.current.x;
      const dy = e.clientY - dragStartRef.current.y;
      if (Math.hypot(dx, dy) > DRAG_THRESHOLD_PX) {
        beginDrag();
      }
    },
    [beginDrag],
  );

  const handlePointerEnd = useCallback(
    (e: React.PointerEvent<HTMLDivElement>) => {
      if (activePointerIdRef.current !== e.pointerId) return;
      clearHold();
      dragStartRef.current = null;
      activePointerIdRef.current = null;
      dragStartedRef.current = false;
    },
    [clearHold],
  );

  const handleDoubleClick = useCallback(
    (e: React.MouseEvent<HTMLDivElement>) => {
      if (isInteractiveTarget(e.target)) return;
      clearHold();
      void getCurrentWindow().toggleMaximize();
    },
    [clearHold],
  );

  // Horizontal scroll fades for the group filter strip — when the user
  // has more groups than fit, the right edge fades to hint at overflow.
  const groupsScrollRef = useRef<HTMLDivElement | null>(null);
  const [groupsFadeLeft, setGroupsFadeLeft] = useState(false);
  const [groupsFadeRight, setGroupsFadeRight] = useState(false);
  useEffect(() => {
    if (!showProfileToolbar) return;
    const el = groupsScrollRef.current;
    if (!el) return;
    const update = () => {
      setGroupsFadeLeft(el.scrollLeft > 1);
      setGroupsFadeRight(el.scrollWidth - el.clientWidth - el.scrollLeft > 1);
    };
    update();
    el.addEventListener("scroll", update, { passive: true });
    const ro = new ResizeObserver(update);
    ro.observe(el);
    const mutations = new MutationObserver(update);
    mutations.observe(el, {
      childList: true,
      subtree: true,
      characterData: true,
    });
    return () => {
      el.removeEventListener("scroll", update);
      ro.disconnect();
      mutations.disconnect();
    };
  }, [showProfileToolbar]);

  const isWindows = platform === "windows";

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: titlebar drag surface; the interactive controls inside are real buttons/inputs
    <div
      ref={dragRootRef}
      onPointerDown={handlePointerDown}
      onPointerMove={handlePointerMove}
      onPointerUp={handlePointerEnd}
      onPointerCancel={handlePointerEnd}
      onDoubleClick={handleDoubleClick}
      className={cn(
        "flex h-14 items-center gap-2 border-b border-border bg-card select-none",
        // 56px tall (2026-12-02 方案 A): the left cluster shows two text rows
        // (username+role / company+plan) around a 34px avatar. Windows: the
        // right edge holds only the three 44px native-style controls
        // (minimize + maximize/restore + close, 132px) fixed at top-right
        // with z-50. Reserve 144px so toolbar controls clear them with
        // breathing room and never sit underneath.
        isWindows ? "pl-3 pr-[144px]" : null,
        // Linux reserves its space through the inline style below, because the
        // desktop chooses which side the controls sit on and how many there
        // are. Everything else keeps the plain symmetric padding.
        !isWindows && !isLinux ? "pl-3 pr-3" : null,
      )}
      style={
        isLinux
          ? {
              // Each control is 44px wide; add the usual 12px gutter. Before
              // the layout resolves, fall back to the gutter alone rather than
              // to no padding, which would visibly shift the content.
              paddingLeft: (linuxLayout?.left.length ?? 0) * 44 + 12,
              paddingRight: (linuxLayout?.right.length ?? 0) * 44 + 12,
            }
          : undefined
      }
    >
      {isMacOS && (
        <div
          aria-hidden="true"
          className="mr-1 flex shrink-0 items-center gap-[7px]"
        >
          {/* Reserve space for the macOS native traffic lights — the OS draws
              the colored buttons here through the transparent titlebar. */}
          <div className="size-[11px] rounded-full" />
          <div className="size-[11px] rounded-full" />
          <div className="size-[11px] rounded-full" />
        </div>
      )}

      <UserBadge />

      {/* 爆文库 TAB 切换（2026-11-21）：工作台 / 爆文库，上下排布——
          图标在上、文字在下（2026-12-02）。点爆文库整个内容区变网页。
          2026-12-02：两个 TAB 常显（进网站后台是所有登录用户的入口，
          不再按 vps_bind 绑定状态显隐）。
          data-baowenku-tab：nonModal 弹窗识别用——点 TAB 不关闭弹窗，改为后台暂存（page.tsx park） */}
      <div
        data-baowenku-tab="true"
        className="ml-6 flex shrink-0 items-stretch rounded-md border border-border bg-background p-0.5"
      >
        <button
          type="button"
          className={cn(
            "flex min-w-16 flex-col items-center justify-center gap-0.5 rounded px-3 py-1 text-xs font-medium transition-colors",
            (baowenkuTab &&
              (baowenkuTab.active || baowenkuTab.purchaseActive)) ||
              toolsTab?.active
              ? "text-muted-foreground hover:text-foreground"
              : "bg-primary text-primary-foreground",
          )}
          onClick={() => {
            baowenkuTab?.onChange(false);
            toolsTab?.onChange(false);
          }}
        >
          <DashboardIcon className="size-4 shrink-0" />
          <span className="leading-none">工作台</span>
        </button>
        <button
          type="button"
          className={cn(
            "flex min-w-16 flex-col items-center justify-center gap-0.5 rounded px-3 py-1 text-xs font-medium transition-colors",
            baowenkuTab?.active
              ? "bg-primary text-primary-foreground"
              : "text-muted-foreground hover:text-foreground",
          )}
          onClick={() => baowenkuTab?.onChange(true)}
        >
          <FlameIcon className="size-4 shrink-0" />
          <span className="leading-none">爆文库</span>
        </button>
        {toolsTab && (
          <button
            type="button"
            className={cn(
              "flex min-w-16 flex-col items-center justify-center gap-0.5 rounded px-3 py-1 text-xs font-medium transition-colors",
              toolsTab.active
                ? "bg-primary text-primary-foreground"
                : "text-muted-foreground hover:text-foreground",
            )}
            onClick={() => toolsTab.onChange(true)}
          >
            <ToolsIcon className="size-4 shrink-0" />
            <span className="leading-none">工具库</span>
          </button>
        )}
      </div>

      {pinnedAccountsSlot}

      {/* pageTitle（2026-12-02）：不再渲染标题文字——爆文库 TAB 右侧不显示
          任何文字；该 prop 仅保留用于判断是否隐藏工作台工具条 */}

      {showProfileToolbar && (
        <div className="relative flex min-w-0 flex-1 items-center">
          {groupsFadeLeft && (
            <button
              type="button"
              aria-label={t("header.scrollGroupsLeft")}
              onClick={() => {
                const el = groupsScrollRef.current;
                if (el)
                  el.scrollBy({
                    left: -el.clientWidth * 0.6,
                    behavior:
                      reducedMotion || profileDrag?.active
                        ? "instant"
                        : "smooth",
                  });
              }}
              className="absolute top-1/2 left-0 z-10 grid size-5 -translate-y-1/2 place-items-center rounded-full bg-card/90 text-muted-foreground shadow-sm transition-colors hover:bg-accent hover:text-accent-foreground"
            >
              <LuChevronLeft className="size-3" />
            </button>
          )}
          <div
            ref={groupsScrollRef}
            data-slot="profile-group-strip"
            className="ml-2 flex scrollbar-none items-center gap-3 overflow-x-auto [-ms-overflow-style:none] [&::-webkit-scrollbar]:hidden"
            style={{
              paddingLeft: groupsFadeLeft ? 22 : 0,
              paddingRight: groupsFadeRight ? 22 : 0,
            }}
          >
            {/* "All" filter — shows every profile regardless of group. */}
            {(() => {
              const active = selectedGroupId === ALL_FILTER_ID;
              return (
                <button
                  key="__all__"
                  type="button"
                  onClick={() => {
                    onGroupSelect(ALL_FILTER_ID);
                  }}
                  className={cn(
                    "flex h-7 shrink-0 items-center gap-1.5 px-1 text-xs transition-colors duration-100",
                    active
                      ? "font-medium text-foreground"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  <span>{t("groups.all")}</span>
                  <span className="text-[11px] text-muted-foreground tabular-nums">
                    {totalProfiles}
                  </span>
                </button>
              );
            })()}
            {profileDrag && profileDrag.movingIds.size > 0 && (
              <span
                data-profile-group-drop={UNGROUPED_DROP_ID}
                data-drop-state={
                  profileDrag.targetId === UNGROUPED_DROP_ID
                    ? "target"
                    : profileDrag.canDrop(UNGROUPED_DROP_ID)
                      ? "available"
                      : "unavailable"
                }
                title={t("profileMotion.dragTarget", {
                  group: t("groups.noGroup"),
                })}
                className={cn(
                  "flex h-7 shrink-0 items-center rounded-sm px-2 text-xs text-muted-foreground transition-colors duration-100",
                  profileDrag.targetId === UNGROUPED_DROP_ID &&
                    "bg-accent font-medium text-accent-foreground",
                  !profileDrag.canDrop(UNGROUPED_DROP_ID) && "opacity-40",
                )}
              >
                {t("groups.noGroup")}
              </span>
            )}
            {groups.map((group) => {
              const active = selectedGroupId === group.id;
              const dropTarget = profileDrag?.targetId === group.id;
              return (
                <button
                  key={group.id}
                  type="button"
                  title={group.name}
                  data-profile-group-drop={group.id}
                  data-drop-state={
                    profileDrag?.active
                      ? dropTarget
                        ? "target"
                        : profileDrag.canDrop(group.id)
                          ? "available"
                          : "unavailable"
                      : undefined
                  }
                  aria-current={active ? "true" : undefined}
                  onClick={() => {
                    onGroupSelect(active ? ALL_FILTER_ID : group.id);
                  }}
                  className={cn(
                    "flex h-7 shrink-0 items-center gap-1.5 rounded-sm px-1 text-xs transition-colors duration-100",
                    dropTarget && "bg-accent text-accent-foreground",
                    profileDrag?.active &&
                      !profileDrag.canDrop(group.id) &&
                      "opacity-40",
                    active
                      ? "font-medium text-foreground"
                      : "text-muted-foreground hover:text-foreground",
                  )}
                >
                  <span className="max-w-40 truncate">{group.name}</span>
                  <span className="text-[11px] text-muted-foreground tabular-nums">
                    {group.count}
                  </span>
                </button>
              );
            })}
          </div>
          {groupsFadeRight && (
            <button
              type="button"
              aria-label={t("header.scrollGroupsRight")}
              onClick={() => {
                const el = groupsScrollRef.current;
                if (el)
                  el.scrollBy({
                    left: el.clientWidth * 0.6,
                    behavior:
                      reducedMotion || profileDrag?.active
                        ? "instant"
                        : "smooth",
                  });
              }}
              className="absolute top-1/2 right-0 z-10 grid size-5 -translate-y-1/2 place-items-center rounded-full bg-card/90 text-muted-foreground shadow-sm transition-colors hover:bg-accent hover:text-accent-foreground"
            >
              <LuChevronRight className="size-3" />
            </button>
          )}
        </div>
      )}

      {!showProfileToolbar && <div className="flex-1" />}

      {showProfileToolbar && (
        <div className="relative shrink-0">
          <Input
            type="text"
            placeholder={t("header.searchPlaceholder")}
            value={searchQuery}
            onChange={(e) => {
              onSearchQueryChange(e.target.value);
            }}
            className="h-7 w-36 pr-7 pl-8 text-xs min-[860px]:w-52"
          />
          <LuSearch className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 transform text-muted-foreground" />
          {searchQuery ? (
            <button
              type="button"
              onClick={() => {
                onSearchQueryChange("");
              }}
              className="absolute top-1/2 right-1.5 -translate-y-1/2 transform rounded-sm p-0.5 transition-colors hover:bg-accent hover:text-accent-foreground"
              aria-label={t("header.clearSearch")}
            >
              <LuX className="size-3.5 text-muted-foreground hover:text-foreground" />
            </button>
          ) : null}
        </div>
      )}

      {showProfileToolbar && <SearchSyntaxHelp />}

      {showProfileToolbar && (
        <Tooltip>
          <TooltipTrigger asChild>
            <span className="shrink-0">
              <Button
                size="sm"
                data-onborda="create-profile"
                onClick={() => {
                  onCreateProfileDialogOpen(true);
                }}
                className="flex h-7 items-center gap-1.5 px-2.5 text-xs"
              >
                <GoPlus className="size-3.5" />
                {t("header.newProfile")}
              </Button>
            </span>
          </TooltipTrigger>
          <TooltipContent>{t("header.createProfile")}</TooltipContent>
        </Tooltip>
      )}
    </div>
  );
};

export default HomeHeader;

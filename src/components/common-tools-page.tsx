"use client";

//! 工具库全页视图（2026-12-13）：公司可见工具列表 + 复选批量下载安装。
//! 由 page.tsx 内嵌在内容区（同爆文库/购买会员模式），标题栏「工具库」TAB 切换。
//! 下载阶段并发（每行独立进度条），安装阶段后端串行（防 UAC 抢锁）。

import { invoke } from "@tauri-apps/api/core";
import { useMemo, useState } from "react";
import {
  LuCircleCheck,
  LuDownload,
  LuLoader,
  LuRotateCcw,
  LuTriangleAlert,
} from "react-icons/lu";
import { toast } from "sonner";
import { Logo } from "@/components/icons/logo";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Progress } from "@/components/ui/progress";
import { ScrollArea } from "@/components/ui/scroll-area";
import {
  type CommonTool,
  type ToolTaskState,
  useCommonTools,
} from "@/hooks/use-common-tools";

interface CommonToolsPageProps {
  /** 全页显隐由父级 CSS 控制；此回调把 active 状态同步回父级（关闭按钮用） */
  onNavigateBack: () => void;
  /** 云端用户 company_id（teamId）；null 时不拉清单 */
  companyId: number | null;
}

/** 工具行图标 URL：icon_url 优先，空则按 win_url 域名走 Google s2 favicon */
function toolIconUrl(tool: CommonTool): string {
  if (tool.icon_url?.trim()) return tool.icon_url.trim();
  try {
    const host = new URL(tool.win_url).hostname;
    return `https://www.google.com/s2/favicons?domain=${host}&sz=64`;
  } catch {
    return "";
  }
}

/** 工具行图标：img 加载失败回退首字母块 */
function ToolIcon({ tool }: { tool: CommonTool }) {
  const [broken, setBroken] = useState(false);
  const url = toolIconUrl(tool);
  if (!url || broken) {
    return (
      <span className="grid size-8 shrink-0 place-items-center rounded-lg bg-primary/10 text-sm font-semibold text-primary">
        {tool.name.slice(0, 1)}
      </span>
    );
  }
  return (
    // biome-ignore lint/performance/noImgElement: remote favicon, next/image 不适用
    <img
      src={url}
      alt=""
      className="size-8 shrink-0 rounded-lg object-contain"
      onError={() => setBroken(true)}
    />
  );
}

function phaseLabel(state: ToolTaskState | undefined): string {
  if (!state) return "";
  switch (state.phase) {
    case "queued":
      return "排队中";
    case "download":
      return `下载 ${Math.round(state.progress)}%`;
    case "install":
      return state.msg || "安装中";
    case "done":
      return "✓ 已安装";
    case "error":
      return state.msg || "失败";
    default:
      return "";
  }
}

export function CommonToolsPage({
  onNavigateBack,
  companyId,
}: CommonToolsPageProps) {
  const {
    tools,
    loaded,
    taskStates,
    installedMap,
    batchRunning,
    batchInstall,
    resetInstalled,
  } = useCommonTools(companyId);
  const [selected, setSelected] = useState<Set<string>>(new Set());

  const selectable = useMemo(
    () => (tools ?? []).filter((t) => t.win_url),
    [tools],
  );

  const allSelected =
    selectable.length > 0 && selectable.every((t) => selected.has(t.name));

  const toggleOne = (name: string) => {
    setSelected((prev) => {
      const next = new Set(prev);
      if (next.has(name)) next.delete(name);
      else next.add(name);
      return next;
    });
  };

  const toggleAll = () => {
    setSelected(
      allSelected ? new Set() : new Set(selectable.map((t) => t.name)),
    );
  };

  const startInstall = async () => {
    const list = selectable.filter((t) => selected.has(t.name));
    if (list.length === 0) {
      toast.warning("请先勾选要安装的工具");
      return;
    }
    await batchInstall(list);
    setSelected(new Set());
  };

  const runningCount = Object.values(taskStates).filter((s) =>
    ["queued", "download", "install"].includes(s.phase),
  ).length;

  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* 顶栏：logo 品牌区 + 统计 + 关闭（独立全页，左侧导航已隐藏） */}
      <div className="flex h-10 shrink-0 items-center justify-between border-b border-border bg-card px-4">
        <div className="flex items-center gap-2">
          <Logo className="size-5" />
          <span className="text-sm font-semibold text-card-foreground">
            工具库
          </span>
          <span className="text-xs text-muted-foreground">
            {runningCount > 0
              ? `${runningCount} 个任务进行中`
              : `${selectable.length} 个可用工具`}
          </span>
        </div>
        <button
          type="button"
          onClick={onNavigateBack}
          className="flex size-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted/60 hover:text-foreground"
          aria-label="关闭工具库"
        >
          <svg
            width="10"
            height="10"
            viewBox="0 0 10 10"
            fill="none"
            stroke="currentColor"
            strokeWidth="1.2"
            role="img"
            aria-label="关闭"
          >
            <line x1="1" y1="1" x2="9" y2="9" />
            <line x1="9" y1="1" x2="1" y2="9" />
          </svg>
        </button>
      </div>

      {/* 工具列表（可滚） */}
      <div className="min-h-0 flex-1">
        <ScrollArea className="h-full">
          <div className="mx-auto w-full max-w-3xl px-4 py-2">
            {!loaded ? (
              <div className="flex items-center justify-center gap-2 py-16 text-sm text-muted-foreground">
                <LuLoader className="size-4 animate-spin" />
                加载中...
              </div>
            ) : selectable.length === 0 ? (
              <div className="py-16 text-center text-sm text-muted-foreground">
                当前公司暂无可用工具
              </div>
            ) : (
              <>
                {/* 全选行 */}
                <label className="flex cursor-pointer items-center gap-2 border-b px-1 py-2 text-xs">
                  <input
                    type="checkbox"
                    checked={allSelected}
                    onChange={toggleAll}
                    className="size-3.5 accent-primary"
                    disabled={batchRunning}
                  />
                  <span className="font-medium">全选</span>
                </label>
                {selectable.map((t) => (
                  <ToolRow
                    key={t.name}
                    tool={t}
                    checked={selected.has(t.name)}
                    disabled={batchRunning}
                    state={taskStates[t.name]}
                    installedVersion={installedMap[t.name]}
                    onToggle={() => toggleOne(t.name)}
                    onReset={() => void resetInstalled(t.name)}
                    // 单个下载安装：复用批量通道（单条传入），后端串行安装防 UAC 抢锁
                    onInstall={() => void batchInstall([t])}
                  />
                ))}
              </>
            )}
          </div>
        </ScrollArea>
      </div>

      {/* 底栏：提示 + 批量安装按钮 */}
      <div className="flex shrink-0 items-center justify-between border-t border-border bg-card px-4 py-3">
        <span className="text-xs text-muted-foreground">
          安装时如弹出 UAC 授权框请点「是」；下载并发进行，安装逐个执行
        </span>
        <Button
          size="sm"
          className="h-8 gap-1.5 text-xs"
          disabled={
            batchRunning || selected.size === 0 || selectable.length === 0
          }
          onClick={() => void startInstall()}
        >
          {batchRunning ? (
            <>
              <LuLoader className="size-3.5 animate-spin" />
              安装中...
            </>
          ) : (
            <>
              <LuDownload className="size-3.5" />
              批量下载安装{selected.size > 0 ? `（${selected.size}）` : ""}
            </>
          )}
        </Button>
      </div>
    </div>
  );
}

function ToolRow({
  tool,
  checked,
  disabled,
  state,
  installedVersion,
  onToggle,
  onReset,
  onInstall,
}: {
  tool: CommonTool;
  checked: boolean;
  disabled: boolean;
  state?: ToolTaskState;
  installedVersion?: string;
  onToggle: () => void;
  onReset: () => void;
  onInstall: () => void;
}) {
  const running =
    state && ["queued", "download", "install"].includes(state.phase);
  const failed = state?.phase === "error";
  const justInstalled = state?.phase === "done";
  const installed = installedVersion !== undefined || justInstalled;

  return (
    <div className="flex items-start gap-2.5 border-b py-2.5 last:border-b-0">
      <input
        type="checkbox"
        checked={checked}
        onChange={onToggle}
        className="mt-2.5 size-3.5 shrink-0 accent-primary"
        disabled={disabled}
      />
      <ToolIcon tool={tool} />
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-1.5">
          <span className="text-sm font-medium">{tool.name}</span>
          {tool.category && (
            <Badge variant="secondary" className="h-4 px-1.5 text-[10px]">
              {tool.category}
            </Badge>
          )}
          {tool.version && (
            <span className="text-xs text-primary">v{tool.version}</span>
          )}
          {installed && !running && (
            <span className="inline-flex items-center gap-0.5 text-xs text-success">
              <LuCircleCheck className="size-3" />
              已安装
              <button
                type="button"
                title="重装此工具（清除已装标记后可重新勾选）"
                className="ml-0.5 text-muted-foreground hover:text-foreground"
                onClick={onReset}
              >
                <LuRotateCcw className="size-3" />
              </button>
            </span>
          )}
          {running && (
            <span className="inline-flex items-center gap-1 text-xs text-primary">
              <LuLoader className="size-3 animate-spin" />
              {phaseLabel(state)}
            </span>
          )}
          {failed && (
            <span className="inline-flex items-center gap-0.5 text-xs text-destructive">
              <LuTriangleAlert className="size-3" />
              {phaseLabel(state)}
            </span>
          )}
        </div>
        {tool.description && (
          <p className="mt-0.5 line-clamp-1 text-xs text-muted-foreground">
            {tool.description}
          </p>
        )}
        {state?.phase === "download" && (
          <Progress value={state.progress} className="mt-1.5 h-1" />
        )}
      </div>
      {/* 右侧单装按钮：点击只下载安装这一个工具，不碰勾选状态 */}
      {!running && (
        <Button
          size="sm"
          variant="outline"
          className="h-7 shrink-0 gap-1 text-xs"
          disabled={disabled}
          onClick={onInstall}
        >
          <LuDownload className="size-3" />
          {installed ? "重装" : "下载安装"}
        </Button>
      )}
    </div>
  );
}

/** 重装辅助：清标记后由 UI 层重新勾选 */
export async function markToolReinstallable(name: string) {
  await invoke("common_tools_reset_installed", { name }).catch(() => {});
}

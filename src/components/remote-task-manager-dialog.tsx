"use client";

/**
 * 远程任务管理器弹窗（2026-12-03）：查看 / 结束被控端进程。
 *
 * 入口在远程管理页每台设备的操作列：点「任务管理器」展示该机进程列表，
 * 表头点击排序（默认内存降序，最多 150 条），
 * 可按进程名 / PID / 路径过滤，进程行右键菜单区分「结束进程」(taskkill /F)
 * 与「结束进程树」(taskkill /F /T，连全部子进程)。
 * 连接目标与推送更新同路：bwbrowser_remote_files_target 自动带密码，
 * 局域网优先 / 中继回退，目标按机器缓存避免重复解析。
 */

import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import {
  LuChevronDown,
  LuChevronsUpDown,
  LuChevronUp,
  LuList,
  LuLoaderCircle,
  LuRefreshCw,
  LuSearch,
  LuX,
} from "react-icons/lu";
import { toast } from "sonner";
import { Button } from "@/components/ui/button";
import { confirmDialog } from "@/components/ui/confirm-dialog";
import {
  Dialog,
  DialogContent,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { translateBackendError } from "@/lib/backend-errors";
import { cn } from "@/lib/utils";

/** 弹窗里的一台被控机器（来自远程管理页勾选的在线机器）。 */
export interface TaskManagerMachine {
  key: string;
  clientId: number;
  hostname: string;
  /** 中文姓名（有则优先显示） */
  realName: string;
}

/** 后端解析出的连接目标（bwbrowser_remote_files_target 返回，原样回传）。 */
interface RemoteTarget {
  method: string;
  host: string;
  port: number;
  password: string;
  uuid: string;
  relay_url: string;
  hostname: string;
}

interface RemoteTask {
  pid: number;
  name: string;
  cpu: number;
  mem_mb: number;
  path: string;
}

/** 可排序的列 */
type SortKey = "pid" | "name" | "cpu" | "mem_mb" | "path";
/** 换列时的默认方向：数值列降序（占用最大在前），文本列升序 */
const SORT_DEFAULT_DESC: Record<SortKey, boolean> = {
  pid: false,
  name: false,
  cpu: true,
  mem_mb: true,
  path: false,
};

/** 机器标签显示名：中文姓名优先，回退主机名。 */
function machineLabel(m: TaskManagerMachine): string {
  return m.realName || m.hostname;
}

export function RemoteTaskManagerDialog({
  machines,
  onClose,
}: {
  machines: TaskManagerMachine[];
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [activeIdx, setActiveIdx] = useState(0);
  const [tasks, setTasks] = useState<RemoteTask[]>([]);
  /** 被控端实际进程总数（列表按内存截断时用于计数提示） */
  const [totalTasks, setTotalTasks] = useState(0);
  const [loading, setLoading] = useState(false);
  const [killingPid, setKillingPid] = useState<number | null>(null);
  const [filter, setFilter] = useState("");
  /** 已解析的连接目标缓存（clientId → target），切机器不重复解析 */
  const targetCache = useRef(new Map<number, RemoteTarget>());

  const active = machines[activeIdx];

  const resolveTarget = useCallback(
    async (clientId: number): Promise<RemoteTarget> => {
      const cached = targetCache.current.get(clientId);
      if (cached) return cached;
      const r = await invoke<RemoteTarget>("bwbrowser_remote_files_target", {
        clientId,
        password: null,
      });
      targetCache.current.set(clientId, r);
      return r;
    },
    [],
  );

  const loadTasks = useCallback(
    async (m: TaskManagerMachine, silent = false) => {
      if (!silent) setLoading(true);
      try {
        const target = await resolveTarget(m.clientId);
        const r = await invoke<Record<string, unknown>>(
          "bwbrowser_remote_management_task_list",
          { target },
        );
        const list = Array.isArray(r.tasks) ? (r.tasks as RemoteTask[]) : [];
        setTasks(list);
        setTotalTasks(typeof r.total === "number" ? r.total : list.length);
      } catch (e) {
        setTasks([]);
        toast.error(translateBackendError(t, e));
      } finally {
        setLoading(false);
      }
    },
    [resolveTarget, t],
  );

  // 打开弹窗 / 切换机器标签时自动加载（active 随 activeIdx 变化而变化）
  useEffect(() => {
    if (active) void loadTasks(active);
    setFilter("");
  }, [active, loadTasks]);

  const handleKill = useCallback(
    async (task: RemoteTask, tree: boolean) => {
      if (!active) return;
      const label = machineLabel(active);
      // 结束进程树会连子进程一起杀，确认文案单独提示
      // 确认按钮文案随操作类型变化：结束进程 / 结束进程树
      const ok = await confirmDialog(
        tree
          ? t("remoteManagement.tmKillTreeConfirm", {
              machine: label,
              name: task.name,
              pid: task.pid,
            })
          : t("remoteManagement.tmKillConfirm", {
              machine: label,
              name: task.name,
              pid: task.pid,
            }),
        {
          kind: "danger",
          okLabel: t(
            tree
              ? "remoteManagement.tmKillTree"
              : "remoteManagement.tmKillProcess",
          ),
        },
      );
      if (!ok) return;
      setKillingPid(task.pid);
      try {
        const target = await resolveTarget(active.clientId);
        const r = await invoke<{ ok?: boolean; message?: string }>(
          "bwbrowser_remote_management_task_kill",
          { target, pid: task.pid, tree },
        );
        if (r.ok) {
          toast.success(
            t("remoteManagement.tmKillDone", {
              machine: label,
              name: task.name,
              pid: task.pid,
            }),
          );
        } else {
          toast.error(
            t("remoteManagement.tmKillFail", {
              message: r.message || "taskkill failed",
            }),
          );
        }
        // 无论成败都刷新列表：杀掉的进程消失，杀失败的说明状态有变
        void loadTasks(active, true);
      } catch (e) {
        toast.error(translateBackendError(t, e));
      } finally {
        setKillingPid(null);
      }
    },
    [active, loadTasks, resolveTarget, t],
  );

  // 行右键菜单：记录弹出的屏幕坐标与目标进程
  const [ctxMenu, setCtxMenu] = useState<{
    x: number;
    y: number;
    task: RemoteTask;
  } | null>(null);

  // 菜单打开期间：左键点击 / 窗口尺寸变化 / Esc 都关闭
  useEffect(() => {
    if (!ctxMenu) return;
    const close = () => setCtxMenu(null);
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setCtxMenu(null);
    };
    window.addEventListener("click", close);
    window.addEventListener("resize", close);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("click", close);
      window.removeEventListener("resize", close);
      window.removeEventListener("keydown", onKey);
    };
  }, [ctxMenu]);

  const keyword = filter.trim().toLowerCase();
  const filtered = keyword
    ? tasks.filter(
        (tk) =>
          tk.name.toLowerCase().includes(keyword) ||
          String(tk.pid).includes(keyword) ||
          tk.path.toLowerCase().includes(keyword),
      )
    : tasks;

  // 表头排序：同列再点翻转方向；换列按语义取默认方向
  // （数值列降序=占用最大在前，文本列升序=A→Z）
  const [sortKey, setSortKey] = useState<SortKey>("mem_mb");
  const [sortDesc, setSortDesc] = useState(true);
  const handleSort = useCallback(
    (key: SortKey) => {
      if (key === sortKey) {
        setSortDesc((d) => !d);
      } else {
        setSortKey(key);
        setSortDesc(SORT_DEFAULT_DESC[key]);
      }
    },
    [sortKey],
  );
  const visible = useMemo(() => {
    const dir = sortDesc ? -1 : 1;
    return [...filtered].sort((a, b) => {
      const va = a[sortKey];
      const vb = b[sortKey];
      if (typeof va === "number" && typeof vb === "number") {
        return (va - vb) * dir;
      }
      return (
        String(va).localeCompare(String(vb), "zh-CN", { numeric: true }) * dir
      );
    });
  }, [filtered, sortKey, sortDesc]);

  /** 可排序列头（渲染函数，避免组件身份每轮变化）：箭头指示当前方向。 */
  const sortHead = (label: string, key: SortKey, className?: string) => {
    const isActive = sortKey === key;
    const Icon = !isActive
      ? LuChevronsUpDown
      : sortDesc
        ? LuChevronDown
        : LuChevronUp;
    const rightAlign = className?.includes("text-right") ?? false;
    return (
      <TableHead className={className}>
        <button
          type="button"
          className={cn(
            "inline-flex w-full items-center gap-1 hover:text-foreground",
            rightAlign && "justify-end",
            isActive && "text-foreground",
          )}
          onClick={() => handleSort(key)}
        >
          {label}
          <Icon className="h-3 w-3 shrink-0" />
        </button>
      </TableHead>
    );
  };

  /**
   * 行右键菜单：createPortal 到 body 渲染 fixed 定位
   * （Dialog 内容层带 transform 祖先，直接 fixed 会被其影响）。
   * z-[10050] 必须盖过本项目弹窗的 z-10000 内容层与 z-9999 遮罩层，
   * 否则菜单被压在下面"看不见"= 右键没反应（2026-12-03 实测踩坑）。
   */
  const renderCtxMenu = () => {
    const cm = ctxMenu;
    if (!cm) return null;
    const MENU_W = 150;
    const MENU_H = 82;
    return createPortal(
      // pointer-events-auto：Radix modal 弹窗会给 body 锁 pointer-events:none，
      // portal 到 body 的菜单必须显式恢复，否则显示也点不了；
      // onPointerDown stopPropagation：防止点击菜单被 Radix 判为 outside
      // 交互而关闭整个任务管理器弹窗
      <div
        role="menu"
        className="pointer-events-auto fixed z-[10050] min-w-[150px] overflow-hidden rounded-md border border-border bg-popover p-1 shadow-md"
        style={{
          left: Math.max(4, Math.min(cm.x, window.innerWidth - MENU_W - 8)),
          top: Math.max(4, Math.min(cm.y, window.innerHeight - MENU_H - 8)),
        }}
        onPointerDown={(e) => e.stopPropagation()}
        onContextMenu={(e) => e.preventDefault()}
      >
        <button
          type="button"
          className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-xs text-destructive hover:bg-accent"
          disabled={killingPid !== null}
          onClick={() => {
            setCtxMenu(null);
            void handleKill(cm.task, false);
          }}
        >
          <LuX className="h-3.5 w-3.5 shrink-0" />
          {t("remoteManagement.tmKillProcess")}
        </button>
        <button
          type="button"
          className="flex w-full items-center gap-2 rounded-sm px-2 py-1.5 text-xs text-destructive hover:bg-accent"
          disabled={killingPid !== null}
          onClick={() => {
            setCtxMenu(null);
            void handleKill(cm.task, true);
          }}
        >
          <LuList className="h-3.5 w-3.5 shrink-0" />
          {t("remoteManagement.tmKillTree")}
        </button>
      </div>,
      document.body,
    );
  };

  return (
    <Dialog open onOpenChange={(next) => !next && onClose()}>
      <DialogContent className="flex max-h-[85vh] w-[min(920px,94vw)] max-w-[94vw] flex-col gap-3">
        <DialogHeader>
          <DialogTitle>{t("remoteManagement.tmTitle")}</DialogTitle>
        </DialogHeader>

        {/* 机器标签：多台勾选时切换查看 */}
        {machines.length > 1 && (
          <div className="flex flex-wrap gap-1.5">
            {machines.map((m, i) => (
              <button
                key={m.key}
                type="button"
                className={cn(
                  "h-7 rounded-md px-2.5 text-xs transition-colors",
                  i === activeIdx
                    ? "bg-primary text-primary-foreground"
                    : "border border-border text-muted-foreground hover:text-foreground",
                )}
                onClick={() => setActiveIdx(i)}
              >
                {machineLabel(m)}
              </button>
            ))}
          </div>
        )}

        {/* 过滤 + 刷新 */}
        <div className="flex items-center gap-2">
          <div className="relative flex-1">
            <LuSearch className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input
              value={filter}
              onChange={(e) => setFilter(e.target.value)}
              placeholder={t("remoteManagement.tmSearch")}
              className="h-8 pl-8 text-xs"
            />
          </div>
          <span className="text-xs tabular-nums text-muted-foreground">
            {totalTasks > tasks.length
              ? t("remoteManagement.tmCountCapped", {
                  count: visible.length,
                  total: totalTasks,
                })
              : t("remoteManagement.tmCount", { count: visible.length })}
          </span>
          <Button
            variant="outline"
            size="sm"
            disabled={loading}
            onClick={() => active && void loadTasks(active)}
            title={t("remoteManagement.tmRefresh")}
          >
            {loading ? (
              <LuLoaderCircle className="h-4 w-4 animate-spin" />
            ) : (
              <LuRefreshCw className="h-4 w-4" />
            )}
          </Button>
        </div>

        {/* 进程表：表头点击排序（默认内存降序），滚动区承接 150 条 */}
        <div className="min-h-0 flex-1 overflow-y-auto rounded-md border border-border">
          <Table>
            <TableHeader className="sticky top-0 z-10 bg-background">
              <TableRow>
                {sortHead(t("remoteManagement.tmPid"), "pid", "w-20")}
                {sortHead(t("remoteManagement.tmName"), "name")}
                {sortHead(
                  t("remoteManagement.tmCpu"),
                  "cpu",
                  "w-20 text-right",
                )}
                {sortHead(
                  t("remoteManagement.tmMem"),
                  "mem_mb",
                  "w-24 text-right",
                )}
                {sortHead(t("remoteManagement.tmPath"), "path")}
                <TableHead className="w-16" />
              </TableRow>
            </TableHeader>
            <TableBody>
              {loading ? (
                <TableRow>
                  <TableCell
                    colSpan={6}
                    className="py-10 text-center text-xs text-muted-foreground"
                  >
                    <LuLoaderCircle className="mr-2 inline h-4 w-4 animate-spin" />
                    {t("remoteManagement.tmLoading")}
                  </TableCell>
                </TableRow>
              ) : visible.length === 0 ? (
                <TableRow>
                  <TableCell
                    colSpan={6}
                    className="py-10 text-center text-xs text-muted-foreground"
                  >
                    {t("remoteManagement.tmNoTasks")}
                  </TableCell>
                </TableRow>
              ) : (
                visible.map((tk) => (
                  <TableRow
                    key={tk.pid}
                    className="cursor-context-menu"
                    onContextMenu={(e) => {
                      e.preventDefault();
                      setCtxMenu({ x: e.clientX, y: e.clientY, task: tk });
                    }}
                  >
                    <TableCell className="tabular-nums text-xs text-muted-foreground">
                      {tk.pid}
                    </TableCell>
                    <TableCell
                      className="max-w-48 truncate text-xs font-medium"
                      title={tk.name}
                    >
                      {tk.name}
                    </TableCell>
                    <TableCell className="text-right text-xs tabular-nums">
                      {tk.cpu.toFixed(1)}%
                    </TableCell>
                    <TableCell className="text-right text-xs tabular-nums">
                      {tk.mem_mb.toFixed(1)}
                    </TableCell>
                    <TableCell
                      className="max-w-56 truncate text-xs text-muted-foreground"
                      title={tk.path}
                    >
                      {tk.path || "-"}
                    </TableCell>
                    <TableCell className="text-right">
                      <Button
                        variant="ghost"
                        size="sm"
                        className="h-6 px-2 text-xs text-destructive hover:text-destructive"
                        disabled={killingPid !== null}
                        onClick={() => void handleKill(tk, true)}
                        title={t("remoteManagement.tmKillTree")}
                      >
                        {killingPid === tk.pid ? (
                          <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <>
                            <LuX className="h-3.5 w-3.5" />
                            {t("remoteManagement.tmKill")}
                          </>
                        )}
                      </Button>
                    </TableCell>
                  </TableRow>
                ))
              )}
            </TableBody>
          </Table>
        </div>
      </DialogContent>
      {/* 行右键菜单（portal 到 body，放 Dialog 内不影响 DOM 位置） */}
      {renderCtxMenu()}
    </Dialog>
  );
}

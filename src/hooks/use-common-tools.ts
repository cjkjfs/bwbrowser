"use client";

//! 工具库（2026-12-13）：从云端拉取公司可见工具清单，批量下载安装。
//! 清单为空 → 首页标题栏不显示「工具库」TAB（page.tsx 判断 tools.length）。

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";

export interface CommonTool {
  name: string;
  category: string;
  version: string;
  win_url: string;
  mac_url: string;
  silent_arg: string;
  /** 图标直链；空则前端按 win_url 域名走 favicon 兜底 */
  icon_url: string;
  description: string;
  fetch_hint: string;
}

export type ToolPhase =
  | "idle"
  | "download"
  | "install"
  | "done"
  | "error"
  | "queued";

export interface ToolTaskState {
  phase: ToolPhase;
  progress: number;
  msg: string;
}

interface ProgressEvent {
  batch_id: string;
  tool_name: string;
  phase: string;
  progress: number;
  msg?: string;
}

export function useCommonTools(companyId: number | null) {
  const [tools, setTools] = useState<CommonTool[] | null>(null);
  const [loaded, setLoaded] = useState(false);
  /** 工具名 → 运行状态 */
  const [taskStates, setTaskStates] = useState<Record<string, ToolTaskState>>(
    {},
  );
  const [installedMap, setInstalledMap] = useState<Record<string, string>>({});
  const [batchRunning, setBatchRunning] = useState(false);
  const batchIdRef = useRef(0);

  // 拉清单：company_id 变化或首次挂载
  const refresh = useCallback(async () => {
    if (companyId === null) {
      setTools([]);
      setLoaded(true);
      return;
    }
    try {
      const list = await invoke<CommonTool[]>("common_tools_list", {
        companyId,
      });
      setTools(list ?? []);
    } catch (e) {
      console.error("[common_tools] 拉取清单失败:", e);
      setTools([]);
    } finally {
      setLoaded(true);
    }
  }, [companyId]);

  // 拉本地已装标记
  const refreshInstalled = useCallback(async () => {
    try {
      const m = await invoke<Record<string, string>>(
        "common_tools_installed_map",
      );
      setInstalledMap(m ?? {});
    } catch (_e) {
      setInstalledMap({});
    }
  }, []);

  useEffect(() => {
    void refresh();
    void refreshInstalled();
  }, [refresh, refreshInstalled]);

  // 安装进度事件（batch 过滤：只认最新批次）
  const batchIdRef2 = useRef<string>("");
  useEffect(() => {
    const unlisten = listen<ProgressEvent>("common-tools:progress", (ev) => {
      if (ev.payload.batch_id !== batchIdRef2.current) return;
      const { tool_name, phase, progress, msg } = ev.payload;
      setTaskStates((prev) => ({
        ...prev,
        [tool_name]: {
          phase: phase as ToolPhase,
          progress,
          msg: msg ?? "",
        },
      }));
    });
    return () => {
      void unlisten.then((fn) => fn());
    };
  }, []);

  /** 批量下载安装：逐个排队（后端串行），前端只渲染状态 */
  const batchInstall = useCallback(
    async (selected: CommonTool[]) => {
      if (selected.length === 0 || batchRunning) return;
      setBatchRunning(true);
      const batchId = `batch_${Date.now()}_${++batchIdRef.current}`;
      batchIdRef2.current = batchId;
      // 初始化全部为排队
      const init: Record<string, ToolTaskState> = {};
      for (const t of selected) {
        init[t.name] = { phase: "queued", progress: 0, msg: "排队中" };
      }
      setTaskStates(init);
      try {
        await invoke("common_tools_batch_install", {
          batchId,
          tools: selected,
        });
      } catch (e) {
        console.error("[common_tools] 批量安装失败:", e);
        const msg = String(e);
        setTaskStates((prev) => {
          const next = { ...prev };
          for (const t of selected) {
            if (next[t.name]?.phase === "queued") {
              next[t.name] = { phase: "error", progress: 0, msg };
            }
          }
          return next;
        });
      } finally {
        setBatchRunning(false);
        void refreshInstalled();
      }
    },
    [batchRunning, refreshInstalled],
  );

  /** 重置已装标记 */
  const resetInstalled = useCallback(async (name: string) => {
    try {
      await invoke("common_tools_reset_installed", { name });
      setInstalledMap((prev) => {
        const next = { ...prev };
        delete next[name];
        return next;
      });
    } catch (e) {
      console.error("[common_tools] 重置标记失败:", e);
    }
  }, []);

  return {
    /** null=未加载完成；[]=[] 表示公司无可用工具（TAB 应隐藏） */
    tools,
    loaded,
    taskStates,
    installedMap,
    batchRunning,
    batchInstall,
    resetInstalled,
    refreshInstalled,
  };
}

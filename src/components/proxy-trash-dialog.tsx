"use client";

// 代理回收站弹窗（共用组件，2026-12-17）
// 供以下入口复用：
//  - bwbrowser-proxy-management.tsx（云端代理中心）
//  - proxy-picker-dialog.tsx（云端账号-设置代理）
// 自包含：直接调用 bwbrowser_list_deleted_proxies / restore / purge / purge_all_proxies，
// 恢复或清空后通过 onRestored 通知调用方刷新自己的代理列表。

import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { LuLoaderCircle, LuRotateCcw, LuTrash2 } from "react-icons/lu";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";

interface TrashProxy {
  id: string; // "bwbrowser_{proxy_id}"
  name: string;
  proxy_type: string;
  host: string;
  port: number;
  user_name?: string;
  deleted_at?: string;
}

interface ProxyTrashDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 公司范围（超管切换公司用），null = 全部 */
  companyId?: number | null;
  /** 恢复或清空后回调，调用方用来刷新自己的代理列表 */
  onRestored?: () => void;
}

function extractBwbrowserProxyIdNum(id: string): number | null {
  const match = id.match(/^bwbrowser_(\d+)$/);
  return match ? parseInt(match[1], 10) : null;
}

export function ProxyTrashDialog({
  open,
  onOpenChange,
  companyId,
  onRestored,
}: ProxyTrashDialogProps) {
  const [trashList, setTrashList] = useState<TrashProxy[]>([]);
  const [trashLoading, setTrashLoading] = useState(false);
  const [trashBusyId, setTrashBusyId] = useState<string | null>(null);
  const [isPurgingAll, setIsPurgingAll] = useState(false);

  const loadTrash = useCallback(async () => {
    setTrashLoading(true);
    try {
      const result = await invoke<TrashProxy[]>(
        "bwbrowser_list_deleted_proxies",
        { companyId: companyId ?? null },
      );
      setTrashList(result || []);
    } catch (err) {
      showErrorToast(`加载回收站失败: ${String(err)}`);
      setTrashList([]);
    } finally {
      setTrashLoading(false);
    }
  }, [companyId]);

  // 打开时自动加载
  useEffect(() => {
    if (open) {
      void loadTrash();
    }
  }, [open, loadTrash]);

  const handleRestore = useCallback(
    async (proxy: TrashProxy) => {
      const numId = extractBwbrowserProxyIdNum(proxy.id);
      if (numId === null) return;
      setTrashBusyId(proxy.id);
      try {
        await invoke("bwbrowser_restore_proxy", { proxyId: numId });
        try {
          await invoke("bwbrowser_sync_proxies_to_local");
        } catch (e) {
          console.error("同步恢复到本地失败:", e);
        }
        showSuccessToast(`已恢复「${proxy.name}」`);
        setTrashList((prev) => prev.filter((p) => p.id !== proxy.id));
        onRestored?.();
      } catch (err) {
        showErrorToast(`恢复失败: ${String(err)}`);
      } finally {
        setTrashBusyId(null);
      }
    },
    [onRestored],
  );

  const handlePurge = useCallback(async (proxy: TrashProxy) => {
    const numId = extractBwbrowserProxyIdNum(proxy.id);
    if (numId === null) return;
    setTrashBusyId(proxy.id);
    try {
      await invoke("bwbrowser_purge_proxy", { proxyId: numId });
      showSuccessToast(`已彻底删除「${proxy.name}」`);
      setTrashList((prev) => prev.filter((p) => p.id !== proxy.id));
    } catch (err) {
      showErrorToast(`彻底删除失败: ${String(err)}`);
    } finally {
      setTrashBusyId(null);
    }
  }, []);

  const handlePurgeAll = useCallback(async () => {
    if (
      trashList.length > 0 &&
      !window.confirm(
        `确定要彻底清空回收站吗？共 ${trashList.length} 个代理，清空后不可恢复。`,
      )
    ) {
      return;
    }
    setIsPurgingAll(true);
    try {
      const purged = await invoke<number>("bwbrowser_purge_all_proxies", {
        companyId: companyId ?? null,
      });
      showSuccessToast(`已彻底删除 ${purged} 个代理`);
      setTrashList([]);
      onRestored?.();
    } catch (err) {
      showErrorToast(`清空失败: ${String(err)}`);
    } finally {
      setIsPurgingAll(false);
    }
  }, [trashList.length, companyId, onRestored]);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <LuTrash2 className="h-4 w-4 text-amber-500" />
            回收站
            {trashList.length > 0 && (
              <span className="rounded-full bg-amber-500/10 px-2 py-0.5 text-xs font-medium text-amber-600 dark:text-amber-400">
                {trashList.length}
              </span>
            )}
          </DialogTitle>
          <DialogDescription>
            删除的代理会保留在这里，可恢复；彻底删除后不可恢复。
          </DialogDescription>
        </DialogHeader>

        <div className="max-h-[50vh] overflow-y-auto rounded-md border border-border">
          {trashLoading ? (
            <div className="flex items-center justify-center gap-2 py-10 text-sm text-muted-foreground">
              <LuLoaderCircle className="h-4 w-4 animate-spin" />
              加载中...
            </div>
          ) : trashList.length === 0 ? (
            <div className="py-10 text-center text-sm text-muted-foreground">
              回收站是空的
            </div>
          ) : (
            <ul className="divide-y divide-border">
              {trashList.map((p) => {
                const busy = trashBusyId === p.id;
                return (
                  <li
                    key={p.id}
                    className="flex items-center gap-3 px-3 py-2.5"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex items-center gap-2">
                        <span className="truncate text-sm font-medium">
                          {p.name}
                        </span>
                        <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] uppercase text-muted-foreground">
                          {p.proxy_type}
                        </span>
                      </div>
                      <div className="mt-0.5 truncate text-xs text-muted-foreground">
                        {p.host}:{p.port}
                        {p.deleted_at && (
                          <span className="ml-2">
                            删除于 {p.deleted_at.replace("T", " ").slice(0, 19)}
                          </span>
                        )}
                        {p.user_name && (
                          <span className="ml-2">by {p.user_name}</span>
                        )}
                      </div>
                    </div>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <Button
                        variant="outline"
                        size="sm"
                        disabled={busy}
                        onClick={() => void handleRestore(p)}
                      >
                        {busy ? (
                          <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
                        ) : (
                          <LuRotateCcw className="h-3.5 w-3.5" />
                        )}
                        恢复
                      </Button>
                      <Button
                        variant="destructive"
                        size="sm"
                        disabled={busy}
                        onClick={() => {
                          if (
                            window.confirm(
                              `彻底删除「${p.name}」？此操作不可恢复。`,
                            )
                          ) {
                            void handlePurge(p);
                          }
                        }}
                      >
                        <LuTrash2 className="h-3.5 w-3.5" />
                        彻底删除
                      </Button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </div>

        <DialogFooter>
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            关闭
          </Button>
          <Button
            variant="destructive"
            disabled={trashLoading || trashList.length === 0 || isPurgingAll}
            onClick={() => void handlePurgeAll()}
          >
            {isPurgingAll ? (
              <>
                <LuLoaderCircle className="mr-1 h-3.5 w-3.5 animate-spin" />
                清空中...
              </>
            ) : (
              <>
                <LuTrash2 className="mr-1 h-3.5 w-3.5" />
                清空回收站
              </>
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

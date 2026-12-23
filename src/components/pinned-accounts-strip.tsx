"use client";

import { invoke } from "@tauri-apps/api/core";
import { type ReactNode, useCallback, useEffect, useState } from "react";
import { LuLoaderCircle, LuX } from "react-icons/lu";
import type { BwbrowserAccount } from "@/hooks/use-bwbrowser-accounts";
import { useBwbrowserAuth } from "@/hooks/use-bwbrowser-auth";
import {
  BROWSER_COMPANY_CHANGED_EVENT,
  useBwbrowserCompany,
} from "@/hooks/use-bwbrowser-company";
import { useBwbrowserPermissions } from "@/hooks/use-bwbrowser-permissions";
import {
  togglePinnedAccount,
  usePinnedAccountIds,
} from "@/hooks/use-pinned-accounts";
import { showErrorToast } from "@/lib/toast-utils";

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
  const [launchingId, setLaunchingId] = useState<number | null>(null);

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
      if (launchingId !== null) return;
      setLaunchingId(account.id);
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
        setLaunchingId(null);
      }
    },
    [launchingId],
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
    <div className="ml-2 flex max-w-[320px] shrink-0 items-center gap-1 overflow-x-auto border-l border-border pl-2 scrollbar-none">
      {pinnedIds.map((id) => {
        const acc = details.get(id);
        const name = acc?.account_name || `#${id}`;
        const avatar = resolveAvatarUrl(acc?.avatar_url);
        const isLaunching = launchingId === id;
        return (
          <div key={id} className="group relative shrink-0">
            <button
              type="button"
              disabled={isLaunching}
              onClick={() => acc && void launchAccount(acc)}
              title={`点击启动置顶账号：${name}`}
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

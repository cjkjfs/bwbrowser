"use client";

// 云端代理选择弹窗（公共组件，2026-12-15 从 bwbrowser-cloud-accounts.tsx 抽取）
//
// 职责边界：
//  - 弹窗自身所有状态：打开/列表加载/搜索/分页/选中/节点测试/使用统计/创建/批量导入/编辑/删除/公司切换
//  - 不关心"选中之后拿去做什么"——通过 onConfirm 把结果交给调用方
//  - 云优先：数据直接来自 bwbrowser_list_proxies（云端），不读本地缓存、不同步到本地
//
// 从账号页抽出的配套能力（原文件已删，勿再引用）：
//  - proxyNodeKey / proxyNodeStringFromSettings / proxyNodeDisplay
//  - platformShort / usageOwnerNames
//  - parseBatchProxyLine / BatchParsedProxy
//  - syncProxyGeoToCloud / testSingleProxy / batchTestProxies
//  - handleCreateCloudProxy / handleBatchImportProxies / handleEditCloudProxySave
//  - SRC-IP-CIDR 相关（parseSrcIpRules / loadSrcIpRulesText / computeSrcIpRuleHint / SRC_IP_RULES_KEY）
//    —— 这些是"给账号设代理"专属的账号侧能力，留在账号页通过 headerAction 渲染
//
// 节点健康测试结果缓存（get_cached_proxy_check 后端缓存）：打开弹窗时预填，
// 已测过的节点无需重测即可看到可达/落地 IP；用户手动重测会覆盖缓存值。

import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { FiCheck, FiX } from "react-icons/fi";
import {
  LuCheck,
  LuChevronLeft,
  LuChevronRight,
  LuNetwork,
  LuPencil,
  LuPlay,
  LuPlus,
  LuRefreshCw,
  LuSearch,
  LuTrash2,
  LuUnplug,
  LuX,
} from "react-icons/lu";
import { ProxyFormDialog } from "@/components/proxy-form-dialog";
import { ProxyTrashDialog } from "@/components/proxy-trash-dialog";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import { confirmDialog } from "@/components/ui/confirm-dialog";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import { Textarea } from "@/components/ui/textarea";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { cn } from "@/lib/utils";
import type { ProxyCheckResult, StoredProxy } from "@/types";

// ==================== 对外类型 ====================

export interface CloudProxyItem {
  id: string; // "bwbrowser_{proxy_id}"
  name: string;
  proxy_type: string;
  host: string;
  port: number;
  username: string | null;
  password: string | null;
  vless_uri: string | null;
  is_cloud_managed: boolean;
  country?: string | null;
  city?: string | null;
}

export interface CloudProxyUsageItem {
  proxy_node: string;
  platform: string;
  account_name: string;
  phone_id: string;
  owner_name: string;
  owner_real_name: string;
}

export interface CloudCompany {
  id: number;
  name: string;
}

export type ProxyPickerSelection =
  | { kind: "direct" }
  | { kind: "follow" }
  | {
      kind: "proxy";
      proxy: StoredProxy & { country?: string | null; city?: string | null };
    };

/** 编辑节点弹窗的保存载荷（与 ProxyFormDialog onSave 同形） */
export type ProxyEditPayload = {
  name: string;
  proxySettings: {
    proxy_type: string;
    host: string;
    port: number;
    username?: string;
    password?: string;
    vless_uri?: string;
  };
};

/** 弹窗列表项：云端节点 + 展示用地理信息 */
export type EditableProxy = StoredProxy & {
  country?: string | null;
  city?: string | null;
};

export interface ProxyPickerDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 默认浏览的公司（null=我的公司）。超管可在弹窗内再切换 */
  companyId: number | null | undefined;
  /** 超管专属：可切换节点浏览公司 */
  superAdmin?: boolean;
  /** 超管可用且传入时，显示公司切换下拉（公司取自该数组） */
  companies?: CloudCompany[];
  /** 标题栏追加内容（如账号页显示"设置代理 - 账号名"） */
  headerTitle?: React.ReactNode;
  /** 标题栏按钮（如 SRC-IP 提示），不传不渲染 */
  headerAction?: React.ReactNode;
  /**
   * 确认按钮文案。账号页默认"设置"，下载页可传"选用"
   */
  confirmLabel?: string;
  /** 确认按钮 loading 文案 */
  confirmLoadingLabel?: string;
  /** 是否正在保存（账号页保存代理时置 true，禁用按钮） */
  saving?: boolean;
  /**
   * 当前选中的代理 id（受控）：账号页传入已有代理对应的云端 id（"bwbrowser_"）或 "__direct__"，
   * 弹窗内搜索/翻页/刷新不重置；切换公司时组件会回调 onSelectionChange（__direct__）
   */
  selectedId?: string | null;
  /** 选中变化回调（含直连 __direct__）；账号页保存前同步自身状态用 */
  onSelectionChange?: (id: string | null) => void;
  /**
   * 确认回调。直连返回 { kind: "direct" }；选中代理返回 { kind: "proxy", proxy }。
   * 账号页做应用代理到账号；下载页做云端→本地映射。
   */
  onConfirm: (selection: ProxyPickerSelection) => void;
  /**
   * 编辑节点保存（可选）。默认=仅更新云端节点本身；
   * 账号页注入"把绑定旧节点的账号切换到新节点"的扩展逻辑。
   * target 为被编辑节点（含旧 proxy_settings，供新旧节点对比用）。
   */
  onEditProxySave?: (
    payload: ProxyEditPayload,
    target: EditableProxy,
  ) => Promise<void>;
  /**
   * 打开时把某个已有节点的云端 id 预选（受控初始值；空/未传=不预选）。
   * 与 selectedId 的关系：selectedId 变化会覆盖初始预选；仅首次打开生效。
   */
  initialSelectedId?: string | null;
  /**
   * 打开时按某个账号「已有代理节点串」自动预选（云端 id 或 __direct__）。
   * 用于账号页"设置代理"：打开即高亮账号当前使用的节点；
   * 批量多账号（各自节点不同）传 null 表示不预选，由用户明确选择。
   */
  initialProxyNode?: string | null;
  /**
   * 传入时在直连行上方额外显示"跟随"预设选项（下载页专属：
   * 跟随 Cookie 源账号的后台登录节点）。账号页不传不渲染。
   * 值为选项文案；选中时 onConfirm 返回 { kind: "follow" }。
   */
  followLabel?: string;
  /** 打开时是否预选"跟随"选项（配合 followLabel 使用） */
  initialFollow?: boolean;
}

// ==================== 内部类型 ====================

// 平台显示名：直接用库里完整平台名，空值兜底
function platformShort(p: string): string {
  return p || "其他";
}

// 节点使用归属人（去重姓名，多人全部返回，"、"分隔）——供节点列表「谁在用」列
function usageOwnerNames(
  usageList:
    | {
        proxy_node: string;
        owner_real_name?: string;
        owner_name?: string;
        account_name?: string;
        platform?: string;
        phone_id?: string;
      }[]
    | undefined,
): string {
  if (!usageList || usageList.length === 0) return "";
  const owners = new Set<string>();
  for (const u of usageList) {
    const real = u.owner_real_name || "";
    const name = u.owner_name || "";
    owners.add(real && name ? `${real}(${name})` : real || name || "-");
  }
  return [...owners].join("、");
}

// 从代理设置生成写入账号 proxy_node 的节点串（账号页保存/编辑共用）：
// vless/trojan 用完整 URI；其余 type:host:port[:user:pass]
export function proxyNodeStringFromSettings(ps: {
  proxy_type: string;
  host: string;
  port: number;
  username?: string;
  password?: string;
  vless_uri?: string;
}): string {
  const proxyType = ps.proxy_type || "http";
  if (proxyType === "vless" || proxyType === "trojan") {
    return ps.vless_uri || "";
  }
  if (ps.username && ps.password) {
    return `${proxyType}:${ps.host}:${ps.port}:${ps.username}:${ps.password}`;
  }
  return `${proxyType}:${ps.host}:${ps.port}`;
}

// 账号表 proxy_node 有新旧两种格式（type:host:port[:user:pass] 与旧 host:port），
// 统一提取匹配 key。凭据参与匹配：同 ip:port 但用户名/密码不同的节点是不同节点，
// 「谁在用」等按 key 归组时不能把它们混在一起；无凭据时归一为 host:port，
// 兼容旧格式（host:port）与新格式无凭据（type:host:port）互相匹配。
// vless/trojan/ss 按 URI 全串匹配
export function proxyNodeKey(pn: string): string {
  const s = (pn || "").trim();
  if (!s) return "";
  if (/^(vless|trojan|ss):\/\//i.test(s)) return s;
  const parts = s.split(":");
  const hostIdx = ["http", "socks5"].includes(parts[0].toLowerCase()) ? 1 : 0;
  const host = parts[hostIdx] ?? "";
  const port = parts[hostIdx + 1] ?? "";
  const user = parts[hostIdx + 2] ?? "";
  const pass = parts[hostIdx + 3] ?? "";
  if (user && pass) return `${host}:${port}:${user}:${pass}`;
  return `${host}:${port}`;
}

// 账号列表「节点IP」列的展示串：VLESS/Trojan 显示 类型:host:port，HTTP/SOCKS5 显示 host:port
export function proxyNodeDisplay(pn: string | null | undefined): string {
  const proxy = (pn || "").trim();
  if (!proxy) return "";
  if (proxy.startsWith("vless://") || proxy.startsWith("trojan://")) {
    const scheme = proxy.split("://")[0];
    try {
      const u = new URL(proxy);
      return `${scheme}:${u.hostname}:${u.port}`;
    } catch {
      return proxy.slice(0, 20);
    }
  }
  const parts = proxy.split(":");
  const hostIdx = ["http", "socks5"].includes(parts[0].toLowerCase()) ? 1 : 0;
  return parts.length >= hostIdx + 2
    ? `${parts[hostIdx]}:${parts[hostIdx + 1]}`
    : proxy;
}

// ==================== 批量导入解析 ====================

interface BatchParsedProxy {
  proxy_type: string;
  host: string;
  port: number;
  username?: string;
  password?: string;
  vless_uri?: string;
  name: string;
}

function parseBatchProxyLine(raw: string): BatchParsedProxy | null {
  const text = raw.trim();
  if (!text) return null;

  const uriMatch = text.match(/^(vless|trojan|ss):\/\//i);
  if (uriMatch) {
    const hm = text.match(/@([^:?#]+):(\d+)/);
    if (!hm) return null;
    const frag = text.split("#")[1] || "";
    return {
      proxy_type: uriMatch[1].toLowerCase(),
      host: hm[1],
      port: parseInt(hm[2], 10),
      vless_uri: text,
      name: frag || `${hm[1]}:${hm[2]}`,
    };
  }

  const protoMatch = text.match(
    /^(https?|socks5?):\/\/(?:([^:@/]+)(?::([^@/]+))?@)?([^:@/]+):(\d+)$/i,
  );
  if (protoMatch) {
    const host = protoMatch[4];
    const port = parseInt(protoMatch[5], 10);
    return {
      proxy_type: protoMatch[1].toLowerCase(),
      host,
      port,
      username: protoMatch[2] ? decodeURIComponent(protoMatch[2]) : undefined,
      password: protoMatch[3] ? decodeURIComponent(protoMatch[3]) : undefined,
      name: `${host}:${port}`,
    };
  }

  const parts = text.split(":");
  if (parts.length === 4 && /^\d+$/.test(parts[1])) {
    return {
      proxy_type: "http",
      host: parts[0],
      port: parseInt(parts[1], 10),
      username: parts[2] || undefined,
      password: parts[3] || undefined,
      name: `${parts[0]}:${parts[1]}`,
    };
  }
  if (parts.length === 2 && /^\d+$/.test(parts[1])) {
    return {
      proxy_type: "http",
      host: parts[0],
      port: parseInt(parts[1], 10),
      name: `${parts[0]}:${parts[1]}`,
    };
  }
  return null;
}

// ==================== 打开时按账号节点串预选 ====================

// 在云端列表里找与账号已有 proxy_node 匹配的节点：
//  - 匹配到返回该节点（光标预选）
//  - 显式直连语义（空串）/ 账号无代理 → "__direct__"
//  - 找不到（节点已删/公司不同）→ null（不预选，由用户选择）
function matchProxyNode(
  list: EditableProxy[],
  node: string | null | undefined,
): EditableProxy | "__direct__" | null {
  const pn = (node || "").trim();
  if (!pn) return "__direct__";
  // VLESS/Trojan: 按 URI 全串匹配
  if (pn.startsWith("vless://") || pn.startsWith("trojan://")) {
    return list.find((p) => p.proxy_settings.vless_uri === pn) ?? null;
  }
  // HTTP/SOCKS5: 按 host:port 匹配（支持 type:host:port 和旧格式 host:port）
  const parts = pn.split(":");
  const hostIdx = ["http", "socks5"].includes(parts[0].toLowerCase()) ? 1 : 0;
  const host = parts[hostIdx];
  const port =
    parts.length >= hostIdx + 2 ? parseInt(parts[hostIdx + 1], 10) : 0;
  if (!host || !port) return null;
  return (
    list.find(
      (p) => p.proxy_settings.host === host && p.proxy_settings.port === port,
    ) ?? null
  );
}

// ==================== 组件 ====================

const PROXY_PAGE_SIZE = 10;

export function ProxyPickerDialog({
  open,
  onOpenChange,
  companyId,
  superAdmin = false,
  companies = [],
  headerTitle,
  headerAction,
  confirmLabel = "设置",
  confirmLoadingLabel = "保存中...",
  saving = false,
  selectedId,
  onSelectionChange,
  onConfirm,
  onEditProxySave,
  initialSelectedId,
  initialProxyNode,
  followLabel,
  initialFollow,
}: ProxyPickerDialogProps) {
  const [loading, setLoading] = useState(false);
  const [proxyList, setProxyList] = useState<EditableProxy[]>([]);
  const [searchQuery, setSearchQuery] = useState("");
  const [page, setPage] = useState(0);
  const [internalSelectedId, setInternalSelectedId] = useState<string | null>(
    null,
  );
  const [usage, setUsage] = useState<Map<string, CloudProxyUsageItem[]>>(
    new Map(),
  );
  const [checkResults, setCheckResults] = useState<
    Map<
      string,
      {
        checking: boolean;
        result: ProxyCheckResult | null;
        error: string | null;
      }
    >
  >(new Map());
  const [createDialogOpen, setCreateDialogOpen] = useState(false);
  const [trashDialogOpen, setTrashDialogOpen] = useState(false);
  const [batchDialogOpen, setBatchDialogOpen] = useState(false);
  const [batchText, setBatchText] = useState("");
  const [isBatchImporting, setIsBatchImporting] = useState(false);
  const [editProxy, setEditProxy] = useState<EditableProxy | null>(null);
  const [isSavingEditProxy, setIsSavingEditProxy] = useState(false);
  const [browseCompanyId, setBrowseCompanyId] = useState<number | null>(
    companyId ?? null,
  );
  const BATCH_TEST_CONCURRENCY = 5;

  const selectedIdValue = selectedId ?? internalSelectedId;

  const setSelection = useCallback(
    (id: string | null) => {
      setInternalSelectedId(id);
      onSelectionChange?.(id);
    },
    [onSelectionChange],
  );

  // 打开/companyId 变化时：拉取云端列表
  const loadProxies = useCallback(
    async (cid: number | null) => {
      setLoading(true);
      try {
        const cloud = await invoke<CloudProxyItem[]>("bwbrowser_list_proxies", {
          companyId: cid ?? null,
        });
        const list = (cloud ?? []).map((item) => ({
          id: item.id,
          name: item.name,
          proxy_settings: {
            proxy_type: item.proxy_type,
            host: item.host,
            port: item.port,
            username: item.username ?? undefined,
            password: item.password ?? undefined,
            vless_uri: item.vless_uri ?? undefined,
          },
          is_cloud_managed: item.is_cloud_managed,
          country: item.country ?? undefined,
          city: item.city ?? undefined,
        }));
        setProxyList(list);
        try {
          const usageRes = await invoke<CloudProxyUsageItem[]>(
            "bwbrowser_list_proxy_usage",
            { companyId: cid ?? null },
          );
          const map = new Map<string, CloudProxyUsageItem[]>();
          for (const u of usageRes ?? []) {
            const key = proxyNodeKey(u.proxy_node);
            if (!key) continue;
            const arr = map.get(key);
            if (arr) arr.push(u);
            else map.set(key, [u]);
          }
          setUsage(map);
        } catch {
          setUsage(new Map());
        }
        // 打开时按账号已有节点串预选（initialProxyNode 非空时），
        // followLabel 模式优先预选"跟随"（initialFollow）
        if ((initialProxyNode || initialFollow) && fromOpenRef.current) {
          fromOpenRef.current = false;
          if (initialFollow) {
            setSelection("__follow__");
          } else if (initialProxyNode) {
            const match = matchProxyNode(list, initialProxyNode);
            if (match === "__direct__") {
              setSelection("__direct__");
            } else if (match) {
              setSelection(match.id);
            }
          }
        }
      } catch (e) {
        console.warn("拉取云端代理列表失败:", e);
        setProxyList([]);
      } finally {
        setLoading(false);
      }
    },
    [initialProxyNode, initialFollow, setSelection],
  );

  // 打开时预选目标（initialProxyNode）；供 loadProxies 消费，仅一次
  const fromOpenRef = useRef(false);

  // biome-ignore lint/correctness/useExhaustiveDependencies: 打开弹窗时才重置预选并拉取列表，open 是唯一触发器；browseCompanyId/initialSelectedId 变化不应重开弹窗逻辑
  useEffect(() => {
    if (open) {
      fromOpenRef.current = !!initialProxyNode || !!initialFollow;
      // 受控初始预选（initialSelectedId）仅在打开时写入一次，避免与搜索/翻页互相干扰
      if (initialSelectedId != null) setInternalSelectedId(initialSelectedId);
      const cid = browseCompanyId;
      void loadProxies(cid);
    }
  }, [open]);

  // 打开后：预填缓存测试结果（re-open 弹窗不丢失节点健康状态）
  useEffect(() => {
    if (!open) return;
    const ids = proxyList.map((p) => p.id);
    if (ids.length === 0) return;
    let cancelled = false;
    void (async () => {
      const found = await Promise.all(
        ids.map(async (id) => {
          try {
            const cached = await invoke<ProxyCheckResult | null>(
              "get_cached_proxy_check",
              { proxyId: id },
            );
            return cached?.is_valid ? ([id, cached] as const) : null;
          } catch {
            return null;
          }
        }),
      );
      if (cancelled) return;
      setCheckResults((prev) => {
        let changed = false;
        const next = new Map(prev);
        for (const entry of found) {
          if (!entry || next.has(entry[0])) continue;
          next.set(entry[0], {
            checking: false,
            result: entry[1],
            error: null,
          });
          changed = true;
        }
        return changed ? next : prev;
      });
    })();
    return () => {
      cancelled = true;
    };
  }, [open, proxyList]);

  const refresh = useCallback(() => {
    void loadProxies(browseCompanyId);
  }, [browseCompanyId, loadProxies]);

  // 测试成功后把落地国家/城市/时区回传云端，并就地更新列表
  const syncProxyGeoToCloud = useCallback(
    async (proxy: StoredProxy, result: ProxyCheckResult) => {
      if (!proxy.is_cloud_managed) return;
      const numericId = Number(proxy.id.replace(/^bwbrowser_/, ""));
      if (!numericId) return;
      if (!result.country && !result.city && !result.timezone) return;
      try {
        await invoke("bwbrowser_sync_proxy_geo", {
          proxyId: numericId,
          country: result.country ?? null,
          city: result.city ?? null,
          timezone: result.timezone ?? null,
        });
        setProxyList((prev) =>
          prev.map((p) =>
            p.id === proxy.id
              ? {
                  ...p,
                  country: result.country ?? p.country,
                  city: result.city ?? p.city,
                }
              : p,
          ),
        );
      } catch (e) {
        console.warn("回传节点地理信息失败:", e);
      }
    },
    [],
  );

  const testSingleProxy = useCallback(
    async (proxy: StoredProxy) => {
      setCheckResults((prev) => {
        const next = new Map(prev);
        next.set(proxy.id, { checking: true, result: null, error: null });
        return next;
      });
      try {
        const result = await invoke<ProxyCheckResult>("check_proxy_validity", {
          proxyId: proxy.id,
          proxySettings: proxy.proxy_settings,
        });
        setCheckResults((prev) => {
          const next = new Map(prev);
          next.set(proxy.id, { checking: false, result, error: null });
          return next;
        });
        if (result.is_valid) void syncProxyGeoToCloud(proxy, result);
        return result;
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setCheckResults((prev) => {
          const next = new Map(prev);
          next.set(proxy.id, {
            checking: false,
            result: {
              ip: "",
              timestamp: Math.floor(Date.now() / 1000),
              is_valid: false,
            },
            error: msg,
          });
          return next;
        });
        throw e;
      }
    },
    [syncProxyGeoToCloud],
  );

  const batchTestProxies = useCallback(
    async (proxies: StoredProxy[]) => {
      if (proxies.length === 0) return;
      setCheckResults((prev) => {
        const next = new Map(prev);
        for (const p of proxies) {
          next.set(p.id, { checking: true, result: null, error: null });
        }
        return next;
      });
      let index = 0;
      const errors: Map<string, string> = new Map();
      async function worker() {
        while (index < proxies.length) {
          const currentIndex = index++;
          const proxy = proxies[currentIndex];
          try {
            const result = await invoke<ProxyCheckResult>(
              "check_proxy_validity",
              {
                proxyId: proxy.id,
                proxySettings: proxy.proxy_settings,
              },
            );
            if (result.is_valid) void syncProxyGeoToCloud(proxy, result);
            setCheckResults((prev) => {
              const next = new Map(prev);
              next.set(proxy.id, { checking: false, result, error: null });
              return next;
            });
          } catch (e) {
            const msg = e instanceof Error ? e.message : String(e);
            errors.set(proxy.id, msg);
            setCheckResults((prev) => {
              const next = new Map(prev);
              next.set(proxy.id, {
                checking: false,
                result: {
                  ip: "",
                  timestamp: Math.floor(Date.now() / 1000),
                  is_valid: false,
                },
                error: msg,
              });
              return next;
            });
          }
        }
      }
      const workers = Array.from(
        { length: Math.min(BATCH_TEST_CONCURRENCY, proxies.length) },
        () => worker(),
      );
      await Promise.all(workers);
    },
    [syncProxyGeoToCloud],
  );

  // 创建新代理（云端）
  const handleCreateCloudProxy = useCallback(
    async (payload: {
      name: string;
      proxySettings: {
        proxy_type: string;
        host: string;
        port: number;
        username?: string;
        password?: string;
        vless_uri?: string;
      };
    }) => {
      const isUriType =
        payload.proxySettings.proxy_type === "vless" ||
        payload.proxySettings.proxy_type === "trojan";
      await invoke("bwbrowser_sync_proxy", {
        proxyId: null,
        proxyName: payload.name,
        proxyType: payload.proxySettings.proxy_type,
        host: payload.proxySettings.host,
        port: payload.proxySettings.port,
        username: payload.proxySettings.username ?? null,
        password: payload.proxySettings.password ?? null,
        country: null,
        city: null,
        timezone: null,
        protocolConfig: isUriType
          ? (payload.proxySettings.vless_uri ?? null)
          : null,
        companyId: browseCompanyId ?? null,
      });
      showSuccessToast("代理创建成功");
      await refresh();
    },
    [refresh, browseCompanyId],
  );

  // 批量导入节点
  const handleBatchImportProxies = useCallback(async () => {
    const lines = batchText
      .split(/\r?\n/)
      .map((l) => l.trim())
      .filter((l) => l.length > 0);
    if (lines.length === 0) {
      showErrorToast("请粘贴节点列表", { description: "每行一条" });
      return;
    }
    setIsBatchImporting(true);
    let created = 0;
    const failed: string[] = [];
    for (let i = 0; i < lines.length; i++) {
      const parsed = parseBatchProxyLine(lines[i]);
      if (!parsed?.host || parsed.port <= 0) {
        failed.push(`第${i + 1}行：无法解析`);
        continue;
      }
      const isUriType =
        parsed.proxy_type === "vless" || parsed.proxy_type === "trojan";
      try {
        await invoke("bwbrowser_sync_proxy", {
          proxyId: null,
          proxyName: parsed.name,
          proxyType: parsed.proxy_type,
          host: parsed.host,
          port: parsed.port,
          username: parsed.username ?? null,
          password: parsed.password ?? null,
          country: null,
          city: null,
          timezone: null,
          protocolConfig: isUriType ? (parsed.vless_uri ?? null) : null,
          companyId: browseCompanyId ?? null,
        });
        created++;
      } catch (e) {
        failed.push(`第${i + 1}行：${String(e)}`);
      }
    }
    setIsBatchImporting(false);
    await refresh();
    if (failed.length === 0) {
      showSuccessToast(`批量导入完成，成功 ${created} 个节点`);
      setBatchDialogOpen(false);
    } else {
      showErrorToast(`成功 ${created} 个，失败 ${failed.length} 个`, {
        description: failed.slice(0, 5).join("；"),
      });
      if (created > 0) setBatchDialogOpen(false);
    }
  }, [batchText, refresh, browseCompanyId]);

  // 编辑云端节点：默认仅更新节点本身；账号页注入切换绑定账号逻辑
  const handleEditCloudProxySave = useCallback(
    async (payload: {
      name: string;
      proxySettings: {
        proxy_type: string;
        host: string;
        port: number;
        username?: string;
        password?: string;
        vless_uri?: string;
      };
    }) => {
      const target = editProxy;
      if (!target) return;
      const numericId = Number(target.id.replace(/^bwbrowser_/, "")) || null;
      const isUriType =
        payload.proxySettings.proxy_type === "vless" ||
        payload.proxySettings.proxy_type === "trojan";
      setIsSavingEditProxy(true);
      try {
        await invoke("bwbrowser_sync_proxy", {
          proxyId: numericId,
          proxyName: payload.name,
          proxyType: payload.proxySettings.proxy_type,
          host: payload.proxySettings.host,
          port: payload.proxySettings.port,
          username: payload.proxySettings.username ?? null,
          password: payload.proxySettings.password ?? null,
          country: null,
          city: null,
          timezone: null,
          protocolConfig: isUriType
            ? (payload.proxySettings.vless_uri ?? null)
            : null,
        });
        if (onEditProxySave) {
          await onEditProxySave(payload, target);
        } else {
          showSuccessToast("节点已更新");
        }
        setEditProxy(null);
        await refresh();
      } catch (err) {
        showErrorToast(
          `节点保存失败: ${err instanceof Error ? err.message : String(err)}`,
        );
      } finally {
        setIsSavingEditProxy(false);
      }
    },
    [editProxy, onEditProxySave, refresh],
  );

  const filteredProxies = useMemo(() => {
    if (!searchQuery.trim()) return proxyList;
    const q = searchQuery.toLowerCase();
    return proxyList.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.proxy_settings.host.includes(q) ||
        p.proxy_settings.proxy_type.toLowerCase().includes(q),
    );
  }, [proxyList, searchQuery]);

  const totalPages = Math.max(
    1,
    Math.ceil(filteredProxies.length / PROXY_PAGE_SIZE),
  );
  const currentPage = Math.min(page, totalPages - 1);
  const pageData = filteredProxies.slice(
    currentPage * PROXY_PAGE_SIZE,
    (currentPage + 1) * PROXY_PAGE_SIZE,
  );

  const selectedProxy = selectedIdValue
    ? proxyList.find((p) => p.id === selectedIdValue)
    : null;

  return (
    <>
      <Dialog open={open} onOpenChange={(o) => !o && onOpenChange(false)}>
        <DialogContent
          hideClose
          className="flex max-h-[92vh] w-[880px] max-w-[95vw] flex-col overflow-hidden p-0"
        >
          {/* 标题栏 */}
          <div className="flex shrink-0 items-center justify-between border-b px-4 py-3">
            <div className="flex items-center gap-2">
              <LuNetwork className="h-4 w-4 text-primary" />
              <span className="text-sm font-semibold">
                {headerTitle ?? "设置代理"}
              </span>
            </div>
            <Button
              variant="ghost"
              size="sm"
              className="h-7 w-7 p-0"
              onClick={() => onOpenChange(false)}
            >
              <LuX className="h-4 w-4" />
            </Button>
          </div>

          {/* 同步云端代理提示 */}
          {loading && (
            <div className="flex items-center justify-center gap-2 border-b px-4 py-2 text-xs text-muted-foreground">
              <span className="inline-block h-3 w-3 animate-spin rounded-full border-2 border-muted-foreground/30 border-t-muted-foreground" />
              正在同步云端代理列表...
            </div>
          )}

          {/* 标题栏追加（账号页 SRC-IP 提示等） */}
          {headerAction}

          {/* 搜索栏 */}
          <div className="flex shrink-0 items-center gap-2 border-b px-4 py-2">
            {superAdmin && companies.length > 0 && (
              <Select
                value={
                  browseCompanyId !== null ? String(browseCompanyId) : undefined
                }
                onValueChange={(val) => {
                  const cid = Number(val);
                  setBrowseCompanyId(cid);
                  setSelection("__direct__");
                  setSearchQuery("");
                  setPage(0);
                  void loadProxies(cid);
                }}
              >
                <SelectTrigger className="h-8 w-auto min-w-[110px] max-w-[220px] shrink-0 text-xs">
                  <SelectValue placeholder="节点公司" />
                </SelectTrigger>
                <SelectContent>
                  {companies.map((company) => (
                    <SelectItem key={company.id} value={String(company.id)}>
                      {company.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            )}
            <div className="relative flex-1">
              <LuSearch className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
              <Input
                value={searchQuery}
                onChange={(e) => {
                  setSearchQuery(e.target.value);
                  setPage(0);
                }}
                placeholder="搜索代理名称、IP、类型..."
                className="h-8 pl-7 text-xs"
              />
            </div>
            <Button
              variant="outline"
              size="sm"
              className="h-8 gap-1 text-xs"
              onClick={() => void batchTestProxies(filteredProxies)}
              disabled={filteredProxies.length === 0}
            >
              <LuPlay className="h-3 w-3" />
              批量测试
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-8 gap-1 text-xs"
              onClick={() => void refresh()}
            >
              <LuRefreshCw className="h-3 w-3" />
              刷新
            </Button>
            <Button
              size="sm"
              className="h-8 gap-1 text-xs"
              onClick={() => setCreateDialogOpen(true)}
            >
              <LuPlus className="h-3 w-3" />
              创建节点
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-8 gap-1 border-amber-500/30 bg-amber-500/5 text-xs text-amber-600 hover:bg-amber-500/10 dark:text-amber-400"
              onClick={() => setTrashDialogOpen(true)}
            >
              <LuTrash2 className="h-3 w-3" />
              回收站
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-8 gap-1 text-xs"
              onClick={() => {
                setBatchText("");
                setBatchDialogOpen(true);
              }}
            >
              批量导入
            </Button>
            <span className="shrink-0 text-xs text-muted-foreground">
              共 {filteredProxies.length} 个
            </span>
          </div>

          {/* 代理列表表格 */}
          <div className="min-h-[460px] flex-1 overflow-y-auto">
            {filteredProxies.length === 0 ? (
              <div className="p-8 text-center text-sm text-muted-foreground">
                暂无可用代理，请先在代理中心添加
              </div>
            ) : (
              <table className="w-full table-fixed">
                <thead className="sticky top-0 bg-muted/50 backdrop-blur-sm">
                  <tr className="border-b">
                    <th className="w-8 px-3 py-2 text-left">
                      <Checkbox
                        checked={
                          pageData.length > 0 &&
                          pageData.every((p) => p.id === selectedIdValue)
                        }
                        onCheckedChange={() => {}}
                        className="pointer-events-none opacity-0"
                      />
                    </th>
                    <th className="w-[30%] px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                      代理信息
                    </th>
                    <th className="w-[9%] px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                      类型
                    </th>
                    <th className="w-[8%] px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                      来源
                    </th>
                    <th className="w-[26%] px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                      使用
                    </th>
                    <th className="w-[10%] px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                      状态
                    </th>
                    <th className="w-[9%] px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                      操作
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {followLabel && (
                    <tr
                      onClick={() => setSelection("__follow__")}
                      className={cn(
                        "cursor-pointer border-b transition-colors",
                        selectedIdValue === "__follow__"
                          ? "bg-primary/5"
                          : "hover:bg-muted/30",
                      )}
                    >
                      <td className="px-3 py-2">
                        <Checkbox
                          checked={selectedIdValue === "__follow__"}
                          onCheckedChange={() => setSelection("__follow__")}
                        />
                      </td>
                      <td className="px-2 py-2">
                        <div className="flex items-center gap-2">
                          <LuNetwork className="h-3.5 w-3.5 text-muted-foreground" />
                          <span className="text-xs font-medium">
                            {followLabel}
                          </span>
                        </div>
                      </td>
                      <td className="px-2 py-2">
                        <span className="inline-flex rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                          跟随
                        </span>
                      </td>
                      <td className="px-2 py-2">
                        <span className="inline-flex rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                          系统
                        </span>
                      </td>
                      <td className="px-2 py-2">
                        {selectedIdValue === "__follow__" && (
                          <LuCheck className="h-3.5 w-3.5 text-primary" />
                        )}
                      </td>
                    </tr>
                  )}
                  <tr
                    onClick={() => setSelection("__direct__")}
                    className={cn(
                      "cursor-pointer border-b transition-colors",
                      selectedIdValue === "__direct__"
                        ? "bg-primary/5"
                        : "hover:bg-muted/30",
                    )}
                  >
                    <td className="px-3 py-2">
                      <Checkbox
                        checked={selectedIdValue === "__direct__"}
                        onCheckedChange={() => setSelection("__direct__")}
                      />
                    </td>
                    <td className="px-2 py-2">
                      <div className="flex items-center gap-2">
                        <LuUnplug className="h-3.5 w-3.5 text-muted-foreground" />
                        <span className="text-xs font-medium">
                          不使用代理（直连）
                        </span>
                      </div>
                    </td>
                    <td className="px-2 py-2">
                      <span className="inline-flex rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                        直连
                      </span>
                    </td>
                    <td className="px-2 py-2">
                      <span className="inline-flex rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                        系统
                      </span>
                    </td>
                    <td className="px-2 py-2">
                      {selectedIdValue === "__direct__" && (
                        <LuCheck className="h-3.5 w-3.5 text-primary" />
                      )}
                    </td>
                  </tr>
                  {pageData.map((proxy) => {
                    const isSelected = selectedIdValue === proxy.id;
                    return (
                      <tr
                        key={proxy.id}
                        onClick={() => setSelection(proxy.id)}
                        className={cn(
                          "cursor-pointer border-b transition-colors",
                          isSelected ? "bg-primary/5" : "hover:bg-muted/30",
                        )}
                      >
                        <td className="px-3 py-2">
                          <Checkbox
                            checked={isSelected}
                            onCheckedChange={() => setSelection(proxy.id)}
                          />
                        </td>
                        <td className="px-2 py-2">
                          <div className="flex flex-col">
                            <div className="flex min-w-0 items-center gap-1">
                              {proxy.country && (
                                <span className="inline-flex shrink-0 rounded bg-muted px-1 py-px text-[10px] font-medium text-muted-foreground">
                                  {proxy.country}
                                </span>
                              )}
                              <span
                                className="truncate text-xs font-medium"
                                title={proxy.name}
                              >
                                {proxy.name}
                              </span>
                            </div>
                            <span
                              className="truncate font-mono text-[11px] text-muted-foreground"
                              title={`${proxy.proxy_settings.host}:${proxy.proxy_settings.port}`}
                            >
                              {proxy.proxy_settings.host}:
                              {proxy.proxy_settings.port}
                            </span>
                          </div>
                        </td>
                        <td className="px-2 py-2">
                          <span className="inline-flex rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium">
                            {proxy.proxy_settings.proxy_type}
                          </span>
                        </td>
                        <td className="px-2 py-2">
                          {proxy.is_cloud_managed ? (
                            <span className="inline-flex rounded bg-green-500/10 px-1.5 py-0.5 text-[11px] font-medium text-green-600 dark:text-green-400">
                              云端
                            </span>
                          ) : (
                            <span className="inline-flex rounded bg-muted px-1.5 py-0.5 text-[11px] font-medium text-muted-foreground">
                              本地
                            </span>
                          )}
                        </td>
                        <td className="px-2 py-2">
                          {(() => {
                            const t = proxy.proxy_settings.proxy_type || "http";
                            const key = /^(vless|trojan|ss)$/i.test(t)
                              ? proxy.proxy_settings.vless_uri || ""
                              : (() => {
                                  const ps = proxy.proxy_settings;
                                  const cred =
                                    ps.username && ps.password
                                      ? `:${ps.username}:${ps.password}`
                                      : "";
                                  return `${ps.host}:${ps.port}${cred}`;
                                })();
                            const usageList = key ? usage.get(key) : undefined;
                            if (!usageList || usageList.length === 0) {
                              return (
                                <span className="text-[11px] text-muted-foreground/60">
                                  未使用
                                </span>
                              );
                            }
                            const counts = new Map<string, number>();
                            const lines: string[] = [];
                            for (const u of usageList) {
                              const ps = platformShort(u.platform);
                              counts.set(ps, (counts.get(ps) ?? 0) + 1);
                              const owner =
                                u.owner_real_name || u.owner_name || "-";
                              const ownerFull =
                                u.owner_real_name && u.owner_name
                                  ? `${owner}(${u.owner_name})`
                                  : owner;
                              lines.push(
                                `${u.phone_id || "-"}  ${ownerFull}  ${u.account_name || "-"}  ${ps}`,
                              );
                            }
                            const owners = usageOwnerNames(usageList);
                            return (
                              <span
                                className="inline-block max-w-full cursor-help border-b border-dashed border-muted-foreground/40 text-[11px] leading-5"
                                title={lines.join("\n")}
                              >
                                {[...counts.entries()].map(([ps, n]) => (
                                  <span
                                    key={ps}
                                    className="mr-2 whitespace-nowrap"
                                  >
                                    <span className="font-medium">{ps}</span>{" "}
                                    {n} 个
                                  </span>
                                ))}
                                {owners && (
                                  <span className="mt-0.5 block whitespace-normal text-muted-foreground">
                                    谁在用：{owners}
                                  </span>
                                )}
                              </span>
                            );
                          })()}
                        </td>
                        <td className="px-2 py-2">
                          {(() => {
                            const check = checkResults.get(proxy.id);
                            const checking = check?.checking ?? false;
                            const result = check?.result ?? null;
                            const error = check?.error ?? null;
                            if (checking) {
                              return (
                                <div className="flex items-center gap-1.5">
                                  <span className="inline-block h-3 w-3 animate-spin rounded-full border border-muted-foreground/40 border-t-muted-foreground" />
                                  <span className="text-[11px] text-muted-foreground">
                                    测试中
                                  </span>
                                </div>
                              );
                            }
                            if (result?.is_valid) {
                              return (
                                <div className="flex flex-col gap-0.5">
                                  <div className="flex items-center gap-1">
                                    <FiCheck className="h-3 w-3 text-success" />
                                    <span className="text-[11px] font-medium text-success">
                                      可达
                                    </span>
                                    {typeof result.latency_ms === "number" && (
                                      <span className="text-[10px] text-muted-foreground">
                                        {result.latency_ms}ms
                                      </span>
                                    )}
                                  </div>
                                  {(result.ip ||
                                    result.city ||
                                    result.country) && (
                                    <span
                                      className="truncate text-[10px] text-muted-foreground"
                                      title={
                                        [result.isp, result.timezone]
                                          .filter(Boolean)
                                          .join(" · ") || undefined
                                      }
                                    >
                                      {result.ip && (
                                        <span className="font-mono">
                                          {result.ip}
                                        </span>
                                      )}
                                      {(result.city || result.country) && (
                                        <span>
                                          {result.ip ? " · " : ""}
                                          {[result.city, result.country]
                                            .filter(Boolean)
                                            .join(", ")}
                                        </span>
                                      )}
                                    </span>
                                  )}
                                </div>
                              );
                            }
                            if (result && !result.is_valid) {
                              return (
                                <button
                                  type="button"
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    void testSingleProxy(proxy);
                                  }}
                                  className="flex items-start gap-1 text-left hover:opacity-80"
                                  title={error ?? "不可达，点击重试"}
                                >
                                  <FiX className="mt-0.5 h-3 w-3 text-destructive-text" />
                                  <div className="flex flex-col">
                                    <span className="text-[11px] font-medium text-destructive-text">
                                      不可达
                                    </span>
                                    <span className="text-[10px] text-muted-foreground">
                                      点击重试
                                    </span>
                                  </div>
                                </button>
                              );
                            }
                            return (
                              <button
                                type="button"
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void testSingleProxy(proxy);
                                }}
                                className="inline-flex items-center gap-1 text-[11px] text-muted-foreground hover:text-foreground"
                              >
                                <LuPlay className="h-3 w-3" />
                                测试
                              </button>
                            );
                          })()}
                        </td>
                        <td className="px-2 py-2">
                          {isSelected && (
                            <LuCheck className="h-3.5 w-3.5 text-primary" />
                          )}
                          {proxy.is_cloud_managed && (
                            <button
                              type="button"
                              onClick={(e) => {
                                e.stopPropagation();
                                setEditProxy(proxy);
                              }}
                              title="编辑该节点（绑定的账号自动切换到新节点）"
                              className="mr-1 inline-flex items-center text-[11px] text-muted-foreground hover:text-foreground"
                            >
                              <LuPencil className="h-3 w-3" />
                            </button>
                          )}
                          {proxy.is_cloud_managed && (
                            <button
                              type="button"
                              onClick={async (e) => {
                                e.stopPropagation();
                                const numericId = Number(
                                  proxy.id.replace(/^bwbrowser_/, ""),
                                );
                                if (!numericId) return;
                                const ok = await confirmDialog(
                                  `确定删除节点「${proxy.name}」吗？\n删除后使用该节点的账号将失去代理。`,
                                  { title: "删除节点", kind: "danger" },
                                ).catch(() => false);
                                if (!ok) return;
                                try {
                                  await invoke("bwbrowser_delete_proxy", {
                                    proxyId: numericId,
                                  });
                                  if (selectedIdValue === proxy.id) {
                                    setSelection(null);
                                  }
                                  showSuccessToast("节点已删除");
                                  await refresh();
                                } catch (err) {
                                  showErrorToast(
                                    `删除失败: ${
                                      err instanceof Error
                                        ? err.message
                                        : String(err)
                                    }`,
                                  );
                                }
                              }}
                              title="删除该节点"
                              className="ml-1 inline-flex items-center text-[11px] text-muted-foreground hover:text-destructive"
                            >
                              <LuTrash2 className="h-3 w-3" />
                            </button>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            )}
          </div>

          {/* 底部分页 + 操作 */}
          <div className="flex shrink-0 items-center justify-between border-t px-4 py-2">
            <div className="flex items-center gap-3">
              <span className="text-xs text-muted-foreground">
                每页 {PROXY_PAGE_SIZE} 条
              </span>
              <div className="flex items-center gap-1">
                <Button
                  variant="outline"
                  size="sm"
                  className="h-6 w-6 p-0"
                  disabled={currentPage === 0}
                  onClick={() => setPage(currentPage - 1)}
                >
                  <LuChevronLeft className="h-3 w-3" />
                </Button>
                <span className="px-1 text-xs text-muted-foreground">
                  {currentPage + 1} / {totalPages}
                </span>
                <Button
                  variant="outline"
                  size="sm"
                  className="h-6 w-6 p-0"
                  disabled={currentPage >= totalPages - 1}
                  onClick={() => setPage(currentPage + 1)}
                >
                  <LuChevronRight className="h-3 w-3" />
                </Button>
              </div>
            </div>
            <div className="flex items-center gap-3">
              {selectedIdValue === "__follow__" && (
                <span className="text-xs text-muted-foreground">
                  已选择：{followLabel}
                </span>
              )}
              {selectedIdValue === "__direct__" && (
                <span className="text-xs text-muted-foreground">
                  已选择：不使用代理（直连）
                </span>
              )}
              {selectedProxy &&
                selectedIdValue !== "__direct__" &&
                selectedIdValue !== "__follow__" && (
                  <span className="text-xs text-muted-foreground">
                    已选择：{selectedProxy.name}~
                    {selectedProxy.proxy_settings.host}
                  </span>
                )}
              <div className="flex gap-2">
                <Button
                  variant="outline"
                  size="sm"
                  className="h-7"
                  onClick={() => onOpenChange(false)}
                  disabled={saving}
                >
                  取消
                </Button>
                <Button
                  size="sm"
                  className="h-7"
                  onClick={() => {
                    if (selectedIdValue === "__follow__") {
                      onConfirm({ kind: "follow" });
                    } else if (selectedIdValue === "__direct__") {
                      onConfirm({ kind: "direct" });
                    } else if (selectedIdValue) {
                      const p = proxyList.find((x) => x.id === selectedIdValue);
                      if (p) onConfirm({ kind: "proxy", proxy: p });
                    }
                  }}
                  disabled={!selectedIdValue || saving}
                >
                  {saving ? confirmLoadingLabel : confirmLabel}
                </Button>
              </div>
            </div>
          </div>
        </DialogContent>
      </Dialog>

      {/* 创建节点 */}
      <ProxyFormDialog
        isOpen={createDialogOpen}
        onClose={() => setCreateDialogOpen(false)}
        onSave={handleCreateCloudProxy}
        saveLabel="创建到云端"
      />

      {/* 回收站（共用组件） */}
      <ProxyTrashDialog
        open={trashDialogOpen}
        onOpenChange={setTrashDialogOpen}
        companyId={browseCompanyId}
        onRestored={() => void loadProxies(browseCompanyId)}
      />

      {/* 批量导入 */}
      <Dialog
        open={batchDialogOpen}
        onOpenChange={(open) => {
          if (!isBatchImporting) setBatchDialogOpen(open);
        }}
      >
        <DialogContent className="w-[560px] max-w-[92vw]">
          <DialogHeader>
            <DialogTitle>批量导入节点</DialogTitle>
            <DialogDescription>
              每行一条，支持
              socks5://用户:密码@主机:端口、http(s)://…、host:port:user:pass
              等格式
            </DialogDescription>
          </DialogHeader>
          <Textarea
            value={batchText}
            onChange={(e) => setBatchText(e.target.value)}
            placeholder={
              "socks5://proxy-64577:b31c1468de408406@123.99.195.199:12472\nsocks5://user2:pass2@123.99.195.199:12472"
            }
            className="min-h-[220px] font-mono text-xs"
            disabled={isBatchImporting}
          />
          <DialogFooter>
            <Button
              variant="outline"
              onClick={() => setBatchDialogOpen(false)}
              disabled={isBatchImporting}
            >
              取消
            </Button>
            <Button
              onClick={() => void handleBatchImportProxies()}
              disabled={isBatchImporting}
            >
              {isBatchImporting ? "导入中…" : "开始导入"}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>

      {/* 编辑节点 */}
      <ProxyFormDialog
        isOpen={editProxy !== null}
        editingProxy={editProxy}
        onClose={() => setEditProxy(null)}
        onSave={handleEditCloudProxySave}
        saveLabel={isSavingEditProxy ? "保存并切换中..." : "保存并切换绑定账号"}
      />
    </>
  );
}

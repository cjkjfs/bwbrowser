"use client";

import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useBwbrowserAuth } from "./use-bwbrowser-auth";

// ==================== 类型定义（与 Simprint API 对齐）====================

export interface BwbrowserAccount {
  id: number;
  account_name: string;
  login_account?: string;
  login_password?: string;
  device_id?: string;
  safe_link?: string;
  bind_phone?: string;
  sms_url?: string;
  pure_username?: string;
  nickname?: string;
  platform?: string;
  /** YouTube 频道 ID（UC 开头），编辑账号可修改 */
  channel_id?: string;
  /** 支付信息（2026-12-01，网页后台编辑详情同款）：detail 接口下发，编辑账号维护 */
  adsense_email?: string;
  adsense_pub_id?: string;
  paypal_email?: string;
  /** 支付宝 ID（API 调用标识）；列表接口与 detail 均下发，列表「支付信息」列显示 */
  alipay_id?: string;
  tags?: string;
  tags_list?: string[];
  category?: string;
  remark?: string;
  owner_id?: number;
  owner_name?: string;
  status?: number;
  followers?: number;
  likes?: number;
  video_count?: number;
  total_views?: number;
  visibility?: string;
  avatar_url?: string;
  verified?: boolean;
  cookie_updated_at?: string | null;
  last_logged_in_at?: string | null;
  proxy_node?: string;
  proxy_country?: string;
  proxy_city?: string;
  timezone?: string;
  proxy_timezone?: string;
  proxy_id?: number | null;
  fingerprint_updated_at?: string | null;
  bind_person_id?: number;
  account_type?: string;
  created_at?: string;
  updated_at?: string | null;
  env_uuid?: string;
  phone_id?: string;
  account_nickname?: string;
  /** 账号所属公司；环境列表等请求以此为准，而不是页面当前选中的公司 */
  company_id?: number;

  backup_email?: string;
  /** Google 备用验证码（2026-12-08）：逗号分隔 8 位码（10 个一组，每个用一次），detail 下发、编辑账号维护 */
  google_backup_codes?: string | null;
  /** 备用验证码已用序号（1 基，逗号分隔如 "1,3"），空串 = 全部未用 */
  google_backup_codes_used?: string | null;
  /** Google 账号资料扩展字段（2026-12-08）：detail 下发、编辑账号维护 */
  aux_email?: string | null;
  /** 联系邮箱 */
  contact_email?: string | null;
  /** 辅助电话号码 */
  aux_phone?: string | null;
  /** 用于两步验证的电话号码 */
  twostep_phone?: string | null;
  /** 通行密钥和安全密钥 */
  passkey_keys?: string | null;
  /** 实名人 */
  realname_name?: string | null;
  /** 身份证号 */
  idcard_no?: string | null;
  /** 绑定邮箱（2026-12-06）：detail 接口下发，编辑账号维护（网页后台「账号详情管理」同款字段） */
  bind_email?: string;
  /** 邮箱密码：绑定邮箱的登录密码，detail 接口下发，编辑账号维护 */
  email_password?: string;
  /** 账户余额（PayPal 等，decimal 字符串如 "1118.50"）：自动抓取或编辑账号手动维护 */
  balance?: string | number | null;
  /** 最近一次余额自动抓取时间 */
  balance_scraped_at?: string | null;
  /** 绑定爆文库（2026-11-20）：每归属人唯一；1 = 该账号是归属人的左上角「爆文库」入口 */
  vps_bind?: number;
  // 套餐启动配额：false = 超出套餐配额，启动浏览器按钮置灰
  launch_allowed?: boolean;
  /** 启动网址配置 JSON（{"include_platform":bool,"urls":[...]}），编辑账号维护 */
  start_urls?: string | null;
  /** 账号级硬件加速开关：true = 启动时追加合成/光栅化 GPU 参数（WebGL 仍走虚拟指纹软件渲染） */
  gpu_acceleration?: boolean;
  /** 动态派生平台（2026-12-13）：逗号分隔的派生平台 code（如 "gemini,adsense"），
   * 与母平台共用登录态（derive_from）；服务端 platform_config.json 配置派生关系，
   * 平台统计按派生 code 拆成独立行 */
  derived_platforms?: string | null;
  /** 主/子账号：主/普通账号为 undefined；子账号存其主账号 id，仅在其主账号下以展开态显示 */
  parent_id?: number;
  /** 多母列表附加行：同一子账号挂到第 2 个及以后母账号时，由服务端以该母账号 id 附加*/
  virtual_parent?: number;
  /** 该账号的所有母账号名（多母用「、」连接）；非子账号为 undefined */
  parent_names?: string;
  /** 母账号详细信息数组（含 id/手机编号/登录账号/平台/归属人），快速定位用 */
  parent_accounts?: ParentAccountInfo[];

  /** 置顶标记：由本 hook 内部注入，仅用于展示层识别置顶行（勿持久化/上行） */
  __pinned?: boolean;
}

/** 母账号摘要信息（parent_accounts 元素） */
export interface ParentAccountInfo {
  id?: number;
  account_name?: string;
  device_id?: string;
  login_account?: string;
  platform?: string;
  owner_name?: string;
}

export interface PlatformStat {
  platform: string;
  count: number;
  followers?: number;
}

export interface OwnerStat {
  owner_id: number;
  owner_name: string;
  count: number;
}

export interface CloudUser {
  id: number;
  username?: string;
  real_name?: string;
  company_name?: string;
  sector?: string; // 视频解说赛道，逗号分隔多值
  leave_status?: string; // normal / on_leave / pending / missed / rest / unknown
}

export interface CloudUserListResult {
  success: boolean;
  users?: CloudUser[];
  message?: string;
}

export interface AccountSummary {
  success: boolean;
  total?: number;
  platforms?: PlatformStat[];
  owners?: OwnerStat[];
  company_name?: string;
  message?: string;
}

export interface AccountListResult {
  success: boolean;
  accounts: BwbrowserAccount[];
  total: number;
  can_view_password?: boolean;
  can_view_2fa?: boolean;
  can_view_sms?: boolean;
  is_manager?: boolean;
  is_super_admin?: boolean;
  message?: string;
}

interface UseBwbrowserAccountsReturn {
  accounts: BwbrowserAccount[];
  total: number;
  totalPages: number;
  isLoading: boolean;
  error: string | null;
  canViewPassword: boolean;
  canView2FA: boolean;
  canViewSMS: boolean;
  isManager: boolean;
  isSuperAdmin: boolean;
  // 汇总数据
  summary: AccountSummary | null;
  summaryLoading: boolean;
  // 用户列表（含考勤）
  users: CloudUser[];
  usersLoading: boolean;
  // 过滤
  platformFilter: string;
  ownerFilter: number | null; // null = 全部
  keyword: string;
  currentPage: number;
  pageSize: number;
  setPageSize: (n: number) => void;
  // 服务端排序（全量数据排序，非当前页）：null = 默认按创建时间倒序
  serverSort: { by: string; order: "asc" | "desc" } | null;
  setServerSort: (s: { by: string; order: "asc" | "desc" } | null) => void;
  // 操作
  refresh: () => Promise<void>;
  refreshSummary: () => Promise<void>;
  fetchPage: (
    page: number,
    pageSize?: number,
    platform?: string,
    keyword?: string,
    ownerId?: number | null,
    sortBy?: string | null,
    sortOrder?: "asc" | "desc" | null,
  ) => Promise<void>;
  setPlatformFilter: (platform: string) => void;
  setOwnerFilter: (ownerId: number | null) => void;
  setKeyword: (keyword: string) => void;
  /** 局部更新单个账号的字段（乐观更新用；服务端保存失败时由调用方回滚） */
  patchAccountLocal: (
    accountId: number,
    patch: Partial<BwbrowserAccount>,
  ) => void;
  // 置顶：本地持久化（localStorage，按公司隔离）；置顶账号绕过平台/人员/
  // 关键词筛选与分页，始终注入结果首部（不受服务端筛选限制）
  pinnedIds: number[];
  togglePin: (accountId: number) => void;
  isPinned: (accountId: number) => boolean;
}

/**
 * Bwbrowser 云端账号 Hook（对接 Simprint 账号 API）
 */
const platformFilterKey = (companyId: number | null | undefined) =>
  `bwbrowser_platform_filter:${companyId ?? "default"}`;
const ownerFilterKey = (companyId: number | null | undefined) =>
  `bwbrowser_owner_filter:${companyId ?? "default"}`;
const pinnedKey = (companyId: number | null | undefined) =>
  `bwbrowser_pinned_accounts:${companyId ?? "default"}`;

/** 从 localStorage 读置顶 id 列表（JSON 数组，按置顶先后排序） */
const readPinnedIds = (companyId: number | null | undefined): number[] => {
  if (typeof window === "undefined") return [];
  try {
    const raw = localStorage.getItem(pinnedKey(companyId));
    const arr = raw ? JSON.parse(raw) : [];
    return Array.isArray(arr)
      ? arr.filter((n) => Number.isFinite(n)).map(Number)
      : [];
  } catch {
    return [];
  }
};

export function useBwbrowserAccounts(
  companyId?: number | null,
): UseBwbrowserAccountsReturn {
  const { isLoggedIn } = useBwbrowserAuth();
  const [accounts, setAccounts] = useState<BwbrowserAccount[]>([]);
  const [total, setTotal] = useState(0);
  const [isLoading, setIsLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [canViewPassword, setCanViewPassword] = useState(false);
  const [canView2FA, setCanView2FA] = useState(false);
  const [canViewSMS, setCanViewSMS] = useState(false);
  const [isManager, setIsManager] = useState(false);
  const [isSuperAdmin, setIsSuperAdmin] = useState(false);
  const [currentPage, setCurrentPage] = useState(1);
  // 每页条数持久化到 localStorage（默认 20），非法值回退默认
  const [pageSize, setPageSizeState] = useState(() => {
    if (typeof window === "undefined") return 20;
    const saved = Number(localStorage.getItem("bwbrowser_page_size"));
    return [20, 50, 100, 200, 500, 1000].includes(saved) ? saved : 20;
  });
  const changePageSize = useCallback((n: number) => {
    setPageSizeState(n);
    setCurrentPage(1);
    try {
      localStorage.setItem("bwbrowser_page_size", String(n));
    } catch {}
  }, []);
  // 平台/归属人筛选按公司持久化到 localStorage。重挂时恢复筛选是期望行为
  // （页面顶部有筛选标签明示当前状态）；key 带公司后缀避免跨公司接管，
  // 已删除用户的幽灵 owner 由 users 到齐后的校验重置兜底。
  const [platformFilter, setPlatformFilterState] = useState(() => {
    if (typeof window === "undefined") return "all";
    return localStorage.getItem(platformFilterKey(companyId)) || "all";
  });
  const [ownerFilter, setOwnerFilterState] = useState<number | null>(() => {
    if (typeof window === "undefined") return null;
    const saved = localStorage.getItem(ownerFilterKey(companyId));
    return saved !== null && saved !== "" ? Number(saved) : null;
  });
  const [keyword, setKeywordState] = useState("");
  // 服务端排序：点击粉丝量表头时置位，云端 SQL ORDER BY 全量排序
  const [serverSort, setServerSortState] = useState<{
    by: string;
    order: "asc" | "desc";
  } | null>(null);

  // ========== 置顶（本地持久化 + 绕过服务端筛选） ==========
  // pinnedIds 存 localStorage（按公司隔离）；pinnedAccounts 是各置顶账号的
  // 详情数据（get_account_detail 逐个拉取，天然绕过列表接口的平台/人员/
  // 关键词筛选与分页）。展示时注入结果首部，当前页已有的置顶账号去重。
  const [pinnedIds, setPinnedIdsState] = useState<number[]>(() =>
    readPinnedIds(companyId),
  );
  const [pinnedAccounts, setPinnedAccounts] = useState<BwbrowserAccount[]>([]);
  const pinnedFetchSeqRef = useRef(0);

  const togglePin = useCallback(
    (accountId: number) => {
      setPinnedIdsState((prev) => {
        const next = prev.includes(accountId)
          ? prev.filter((x) => x !== accountId)
          : [...prev, accountId];
        try {
          localStorage.setItem(pinnedKey(companyId), JSON.stringify(next));
        } catch {
          /* ignore */
        }
        return next;
      });
      // 取消置顶时立即从展示列表移除（详情 effect 到达前不残留）
      setPinnedAccounts((prev) => prev.filter((p) => p.id !== accountId));
    },
    [companyId],
  );

  const isPinned = useCallback(
    (accountId: number) => pinnedIds.includes(accountId),
    [pinnedIds],
  );

  // 切换公司时重读该公司的置顶列表（与平台/归属人筛选同模式）
  useEffect(() => {
    setPinnedIdsState(readPinnedIds(companyId));
    setPinnedAccounts([]);
  }, [companyId]);

  // 置顶账号详情拉取：pinnedIds 或登录态变化时逐个取详情（并发），失败静默
  // 跳过（如权限变化后不可见的账号），id 保留、下次变化时重试
  useEffect(() => {
    if (!isLoggedIn || pinnedIds.length === 0) {
      setPinnedAccounts([]);
      return;
    }
    const seq = ++pinnedFetchSeqRef.current;
    void (async () => {
      const results = await Promise.allSettled(
        pinnedIds.map((id) =>
          invoke<BwbrowserAccount>("bwbrowser_get_account_detail", {
            accountId: id,
          }),
        ),
      );
      if (pinnedFetchSeqRef.current !== seq) return; // 已过期，丢弃
      const list: BwbrowserAccount[] = [];
      for (let i = 0; i < pinnedIds.length; i++) {
        const r = results[i];
        if (r.status === "fulfilled") {
          list.push({ ...r.value, __pinned: true });
        } else {
          console.warn(
            "[BwbrowserAccounts] 置顶账号详情获取失败:",
            pinnedIds[i],
            r.reason,
          );
        }
      }
      setPinnedAccounts(list);
    })();
  }, [pinnedIds, isLoggedIn]);

  // 汇总数据
  const [summary, setSummary] = useState<AccountSummary | null>(null);
  const [summaryLoading, setSummaryLoading] = useState(false);

  // 用户列表（含考勤状态）
  const [users, setUsers] = useState<CloudUser[]>([]);
  const [usersLoading, setUsersLoading] = useState(false);

  // in-flight 去重（2026-11-14 性能）：同参数请求进行中不再重复发起，防双 effect/连点请求风暴
  const inflightFetchRef = useRef<string | null>(null);
  const inflightSummaryRef = useRef<number | null>(null);

  const totalPages = Math.max(1, Math.ceil(total / pageSize));

  const fetchPage = useCallback(
    async (
      page: number,
      pSize = pageSize,
      platform = platformFilter,
      kw = keyword,
      ownerId = ownerFilter,
      sortBy = serverSort?.by ?? null,
      sortOrder = serverSort?.order ?? null,
      cid = companyId ?? null,
    ) => {
      if (!isLoggedIn) return;

      // 同参数请求进行中 → 跳过（2026-11-14 防请求风暴）
      const sig = `${page}|${pSize}|${platform}|${kw}|${ownerId}|${sortBy}|${sortOrder}|${cid}`;
      if (inflightFetchRef.current === sig) return;
      inflightFetchRef.current = sig;

      setIsLoading(true);
      setError(null);

      try {
        const result = await invoke<AccountListResult>(
          "bwbrowser_list_accounts",
          {
            page,
            pageSize: pSize,
            platform: platform === "all" ? null : platform,
            keyword: kw || null,
            ownerId: ownerId ?? null,
            companyId: cid,
            sortBy: sortBy || null,
            sortOrder: sortOrder || null,
          },
        );

        if (!result.success) {
          throw new Error(result.message || "获取账号列表失败");
        }

        setAccounts(result.accounts || []);
        setTotal(result.total || 0);
        setCurrentPage(page);
        setPageSizeState(pSize);
        // 置顶账号数据保鲜：当前页里含置顶账号时，以列表最新数据覆盖详情缓存
        setPinnedAccounts((prev) => {
          if (prev.length === 0) return prev;
          const fresh = new Map(
            (result.accounts || []).map((a) => [a.id, a] as const),
          );
          return prev.map((p) => {
            const f = fresh.get(p.id);
            return f ? { ...f, __pinned: true } : p;
          });
        });
        if (typeof result.can_view_password === "boolean") {
          setCanViewPassword(result.can_view_password);
        }
        if (typeof result.can_view_2fa === "boolean") {
          setCanView2FA(result.can_view_2fa);
        }
        if (typeof result.can_view_sms === "boolean") {
          setCanViewSMS(result.can_view_sms);
        }
        if (typeof result.is_manager === "boolean") {
          setIsManager(result.is_manager);
        }
        if (typeof result.is_super_admin === "boolean") {
          setIsSuperAdmin(result.is_super_admin);
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setError(msg);
        console.error("[BwbrowserAccounts] 获取账号列表失败:", e);
      } finally {
        if (inflightFetchRef.current === sig) inflightFetchRef.current = null;
        setIsLoading(false);
      }
    },
    [
      isLoggedIn,
      pageSize,
      platformFilter,
      keyword,
      ownerFilter,
      serverSort,
      companyId,
    ],
  );

  const fetchSummary = useCallback(
    async (ownerId: number | null = ownerFilter) => {
      if (!isLoggedIn) return;

      // 同参数请求进行中 → 跳过（2026-11-14 防请求风暴）
      const sig = ownerId ?? -1;
      if (inflightSummaryRef.current === sig) return;
      inflightSummaryRef.current = sig;

      setSummaryLoading(true);
      try {
        const result = await invoke<AccountSummary>(
          "bwbrowser_get_account_summary",
          {
            ownerId: ownerId ?? null,
            companyId: companyId ?? null,
          },
        );
        if (result.success) {
          setSummary(result);
        }
      } catch (e) {
        console.error("[BwbrowserAccounts] 获取汇总失败:", e);
      } finally {
        if (inflightSummaryRef.current === sig)
          inflightSummaryRef.current = null;
        setSummaryLoading(false);
      }
    },
    [isLoggedIn, ownerFilter, companyId],
  );

  const fetchUsers = useCallback(async () => {
    if (!isLoggedIn) return;

    setUsersLoading(true);
    try {
      const result = await invoke<CloudUserListResult>(
        "bwbrowser_list_cloud_users",
        {
          companyId: companyId ?? null,
        },
      );
      if (result.success && result.users) {
        setUsers(result.users);
      }
    } catch (e) {
      console.error("[BwbrowserAccounts] 获取用户列表失败:", e);
    } finally {
      setUsersLoading(false);
    }
  }, [isLoggedIn, companyId]);

  const refresh = useCallback(() => {
    return fetchPage(currentPage, pageSize);
  }, [fetchPage, currentPage, pageSize]);

  const refreshSummary = useCallback(() => {
    return fetchSummary(ownerFilter);
  }, [fetchSummary, ownerFilter]);

  const setPlatformFilter = useCallback(
    (platform: string) => {
      setPlatformFilterState(platform);
      if (typeof window !== "undefined") {
        localStorage.setItem(platformFilterKey(companyId), platform);
      }
      setCurrentPage(1);
    },
    [companyId],
  );

  const setOwnerFilter = useCallback(
    (ownerId: number | null) => {
      setOwnerFilterState(ownerId);
      if (typeof window !== "undefined") {
        if (ownerId === null) {
          localStorage.removeItem(ownerFilterKey(companyId));
        } else {
          localStorage.setItem(ownerFilterKey(companyId), String(ownerId));
        }
      }
      setCurrentPage(1);
    },
    [companyId],
  );

  const setKeyword = useCallback((kw: string) => {
    setKeywordState(kw);
  }, []);

  // 切换公司时载入该公司持久化的筛选（挂载时重读一次无害）
  useEffect(() => {
    if (typeof window === "undefined") return;
    setPlatformFilterState(
      localStorage.getItem(platformFilterKey(companyId)) || "all",
    );
    const saved = localStorage.getItem(ownerFilterKey(companyId));
    setOwnerFilterState(saved !== null && saved !== "" ? Number(saved) : null);
    setCurrentPage(1);
  }, [companyId]);

  // 幽灵 owner 兜底：users 到齐后若持久化的归属人已不存在则重置为全部
  useEffect(() => {
    if (usersLoading || users.length === 0) return;
    if (ownerFilter !== null && !users.some((u) => u.id === ownerFilter)) {
      setOwnerFilter(null);
    }
  }, [users, usersLoading, ownerFilter, setOwnerFilter]);

  /** 切换服务端排序并回到第 1 页重新拉取 */
  const setServerSort = useCallback(
    (s: { by: string; order: "asc" | "desc" } | null) => {
      setServerSortState(s);
      void fetchPage(
        1,
        pageSize,
        platformFilter,
        keyword,
        ownerFilter,
        s?.by ?? null,
        s?.order ?? null,
      );
    },
    [fetchPage, pageSize, platformFilter, keyword, ownerFilter],
  );

  // 登录状态变化时自动加载
  useEffect(() => {
    if (isLoggedIn) {
      void fetchPage(1, pageSize, platformFilter, keyword, ownerFilter);
      void fetchSummary(ownerFilter);
      void fetchUsers();
    } else {
      setAccounts([]);
      setTotal(0);
      setSummary(null);
      setUsers([]);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [
    isLoggedIn,
    platformFilter,
    ownerFilter,
    fetchSummary,
    pageSize,
    keyword,
    fetchUsers,
    fetchPage,
  ]);

  // 过滤条件变化时自动刷新（带防抖）；挂载后首跳跳过：登录 effect 已拉取，
  // 否则挂载瞬间两个 effect 各请求一次 → 请求翻倍（2026-11-14 性能）
  const skipFilterRefreshRef = useRef(true);
  useEffect(() => {
    if (!isLoggedIn) return;

    if (skipFilterRefreshRef.current) {
      skipFilterRefreshRef.current = false;
      return;
    }

    const timer = setTimeout(() => {
      void fetchPage(1, pageSize, platformFilter, keyword, ownerFilter);
    }, 300);

    return () => clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [platformFilter, keyword, ownerFilter, pageSize, isLoggedIn, fetchPage]);

  // 展示数据 = 置顶行（按置顶顺序，详情已到的）+ 当前页去重行。
  // 置顶行不受平台/人员/关键词筛选与分页影响；组件所有派生逻辑
  // （子账号树、列宽估算、全选等）直接消费该合并结果。
  const displayAccounts = useMemo(() => {
    if (pinnedIds.length === 0) return accounts;
    const detailById = new Map(pinnedAccounts.map((p) => [p.id, p] as const));
    const pinnedRows = pinnedIds
      .map((id) => detailById.get(id))
      .filter((a): a is BwbrowserAccount => Boolean(a));
    const pinnedSet = new Set(pinnedIds);
    return [
      ...pinnedRows,
      // 多母 VP 附加行不参与置顶 id 去重（2026-12-01）：按 id 一刀切会把置顶
      // 子账号挂在第 2/3 个母账号展开区的附加行也吃掉，造成「子账号显示不全」
      // （如置顶 sqyacmyxgs 在 Callingdavitmungro / c0636403510 展开区都应可见）。
      // VP 行带 virtual_parent 标记，只在母账号展开区内渲染，不会与顶部置顶行重复。
      ...accounts.filter(
        (a) =>
          !pinnedSet.has(a.id) ||
          (a.virtual_parent != null && a.virtual_parent > 0),
      ),
    ];
  }, [accounts, pinnedAccounts, pinnedIds]);

  return {
    accounts: displayAccounts,
    /** 局部更新单个账号的字段（乐观更新用；服务端保存失败时由调用方回滚） */
    patchAccountLocal: (
      accountId: number,
      patch: Partial<BwbrowserAccount>,
    ) => {
      setAccounts((prev) =>
        prev.map((a) => (a.id === accountId ? { ...a, ...patch } : a)),
      );
      setPinnedAccounts((prev) =>
        prev.map((p) => (p.id === accountId ? { ...p, ...patch } : p)),
      );
    },
    total,
    totalPages,
    isLoading,
    error,
    canViewPassword,
    canView2FA,
    canViewSMS,
    isManager,
    isSuperAdmin,
    summary,
    summaryLoading,
    users,
    usersLoading,
    refresh,
    refreshSummary,
    fetchPage,
    setPlatformFilter,
    setOwnerFilter,
    setKeyword,
    currentPage,
    pageSize,
    setPageSize: changePageSize,
    platformFilter,
    ownerFilter,
    keyword,
    serverSort,
    setServerSort,
    pinnedIds,
    togglePin,
    isPinned,
  };
}

"use client";

import {
  type ColumnDef,
  flexRender,
  getCoreRowModel,
  getSortedRowModel,
  type SortingState,
  useReactTable,
  type VisibilityState,
} from "@tanstack/react-table";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FiCheck, FiX } from "react-icons/fi";
import {
  LuArrowDown,
  LuArrowUp,
  LuCheck,
  LuChevronDown,
  LuChevronLeft,
  LuChevronRight,
  LuChevronsUpDown,
  LuClock,
  LuCopy,
  LuEye,
  LuEyeOff,
  LuGlobe,
  LuHeartPulse,
  LuInfo,
  LuLoaderCircle,
  LuMonitor,
  LuNetwork,
  LuPencil,
  LuPin,
  LuPinOff,
  LuPlay,
  LuPlus,
  LuRefreshCw,
  LuSearch,
  LuSettings2,
  LuStickyNote,
  LuTrash2,
  LuUnplug,
  LuUserCheck,
  LuUserPlus,
  LuUsers,
  LuWrench,
  LuX,
} from "react-icons/lu";
import { EnvFormDialog } from "@/components/bwbrowser-env-management";
import { ProxyFormDialog } from "@/components/proxy-form-dialog";
import { AnimatedSwitch } from "@/components/ui/animated-switch";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Command,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { confirmDialog } from "@/components/ui/confirm-dialog";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import {
  Popover,
  PopoverContent,
  PopoverTrigger,
} from "@/components/ui/popover";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from "@/components/ui/table";
import { Textarea } from "@/components/ui/textarea";
import {
  Tooltip,
  TooltipContent,
  TooltipTrigger,
} from "@/components/ui/tooltip";
import {
  type BwbrowserAccount,
  type CloudUser,
  useBwbrowserAccounts,
} from "@/hooks/use-bwbrowser-accounts";
import { useBwbrowserAuth } from "@/hooks/use-bwbrowser-auth";
import { useBwbrowserCompany } from "@/hooks/use-bwbrowser-company";
import type { BwbrowserEnvironment } from "@/hooks/use-bwbrowser-environments";
import { BWBROWSER_ENV_DELETED_EVENT } from "@/hooks/use-bwbrowser-environments";
import { useBwbrowserPermissions } from "@/hooks/use-bwbrowser-permissions";
import { useProxyEvents } from "@/hooks/use-proxy-events";
import { translateBackendError } from "@/lib/backend-errors";
import { CLOUD_ROOT } from "@/lib/cloud-config";
import { cloudPrefLoad, cloudPrefSave } from "@/lib/cloud-prefs";
import {
  formatGoogleBackupCode,
  joinGoogleBackupCodes,
  joinGoogleBackupUsed,
  parseGoogleBackupCodes,
  parseGoogleBackupUsed,
} from "@/lib/google-backup-codes";

/** Google 账号资料扩展字段（2026-12-08）：编辑弹窗统一渲染，key 与 editForm/表列一一对应 */
const GOOGLE_PROFILE_FIELDS: {
  key:
    | "aux_email"
    | "contact_email"
    | "aux_phone"
    | "twostep_phone"
    | "passkey_keys"
    | "realname_name"
    | "idcard_no";
  label: string;
  placeholder: string;
  type?: string;
}[] = [
  {
    key: "aux_email",
    label: "辅助邮箱",
    placeholder: "辅助邮箱地址",
    type: "email",
  },
  {
    key: "contact_email",
    label: "联系邮箱",
    placeholder: "联系邮箱地址",
    type: "email",
  },
  { key: "aux_phone", label: "辅助电话号码", placeholder: "辅助电话号码" },
  {
    key: "twostep_phone",
    label: "两步验证电话号码",
    placeholder: "用于两步验证的电话号码",
  },
  {
    key: "passkey_keys",
    label: "通行密钥和安全密钥",
    placeholder: "通行密钥 / 安全密钥（如已创建请描述）",
  },
  { key: "realname_name", label: "实名人", placeholder: "实名认证姓名" },
  { key: "idcard_no", label: "身份证号", placeholder: "身份证号码" },
];

import { textToQrDataUrl } from "@/lib/qrcode";
import {
  extract_phone_numbers,
  isSmsTimeStale,
  normalize_sms_url,
  smsTimeShort,
} from "@/lib/sms-link";
import { showErrorToast, showSuccessToast } from "@/lib/toast-utils";
import { extractSecretFromUrl, generateTOTP } from "@/lib/totp";
import { cn } from "@/lib/utils";
import type { ProxyCheckResult, StoredProxy } from "@/types";

// ==================== 类型定义 ====================

interface BwbrowserUpdateProxyResult {
  success?: boolean;
  geo_pending?: boolean;
  timezone?: string;
  language?: string;
  latitude?: number | null;
  longitude?: number | null;
}

interface BwbrowserCloudAccountsDialogProps {
  isOpen: boolean;
  onClose: () => void;
  /** 嵌入式模式：不显示 Dialog 外壳，直接渲染内容（用于嵌入主页面） */
  embedded?: boolean;
  /** 点击环境列"已绑定"时跳转到环境管理页面编辑该环境 */
  onNavigateToEnvManagement?: (envUuid?: string) => void;
}

// ==================== 常量 ====================

// 云端 Avatar 字段可能是完整 URL、data: 或相对路径，统一转为可直接渲染的地址
function resolveAvatarUrl(raw?: string): string | undefined {
  if (!raw) return undefined;
  const v = raw.trim();
  if (!v) return undefined;
  if (/^(https?:|data:|blob:)/i.test(v)) return v;
  if (v.startsWith("/")) return `${CLOUD_ROOT}${v}`;
  return v;
}

/** 解析账号 start_urls JSON（{"include_platform":bool,"urls":[...]}），坏数据/未配置回默认（平台网址开、无自选） */
function parseAccountStartUrls(raw?: string | null): {
  includePlatform: boolean;
  urls: string[];
} {
  if (raw?.trim()) {
    try {
      const v: unknown = JSON.parse(raw);
      const clean = (arr: unknown[]) =>
        arr.filter((u): u is string => typeof u === "string" && !!u.trim());
      if (Array.isArray(v)) {
        return { includePlatform: true, urls: clean(v) };
      }
      if (v && typeof v === "object") {
        const obj = v as { include_platform?: unknown; urls?: unknown };
        return {
          includePlatform: obj.include_platform !== false,
          urls: Array.isArray(obj.urls) ? clean(obj.urls) : [],
        };
      }
    } catch {
      // 旧数据/坏 JSON 按未配置处理
    }
  }
  return { includePlatform: true, urls: [] };
}

// 常用启动网址快捷项（编辑账号「启动网址」一键添加）
const COMMON_START_URLS = [
  { label: "Claude", url: "https://claude.ai/chat" },
  { label: "ChatGPT", url: "https://chatgpt.com/" },
  { label: "Gemini", url: "https://gemini.google.com/app" },
  { label: "YouTube", url: "https://www.youtube.com" },
];

const PLATFORM_LABELS: Record<string, string> = {
  douyin: "抖音",
  tiktok: "TikTok",
  youtube: "YouTube",
  kuaishou: "快手",
  xiaohongshu: "小红书",
  bilibili: "B站",
  weibo: "微博",
  wechat_video: "视频号",
  xhs: "小红书",
  dy: "抖音",
  wb: "微博",
  netease: "网易",
  outlook: "Outlook",
  toutiao: "头条",
  baijiahao: "百度号",
  wechat_mp: "微信公众号",
  iqiyi: "爱奇艺",
  pdd: "拼多多",
  sohu_video: "搜狐视频",
  xigua: "西瓜视频",
  dian: "大众点评",
  jingdong: "京东",
  taobao: "淘宝",
  tengxun_video: "腾讯视频",
  facebook: "Facebook",
  instagram: "Instagram",
  twitter: "Twitter",
  douyin_hao: "抖音号",
  baidu: "百度",
  zhihu: "知乎",
  mail_163: "网易邮箱",
  qq: "QQ",
  dingtalk: "钉钉",
  csdn: "CSDN",
  juejin: "掘金",
  youku: "优酷",
  mango_tv: "芒果TV",
  meituan: "美团",
  eleme: "饿了么",
};

const PLATFORM_COLORS: Record<string, string> = {
  douyin: "bg-rose-500/10 text-rose-600 dark:text-rose-400 border-rose-500/20",
  tiktok:
    "bg-zinc-900/10 text-zinc-900 dark:bg-zinc-500/10 dark:text-zinc-200 border-zinc-500/20",
  youtube: "bg-red-500/10 text-red-600 dark:text-red-400 border-red-500/20",
  kuaishou:
    "bg-orange-500/10 text-orange-600 dark:text-orange-400 border-orange-500/20",
  xiaohongshu:
    "bg-pink-500/10 text-pink-600 dark:text-pink-400 border-pink-500/20",
  bilibili: "bg-sky-500/10 text-sky-600 dark:text-sky-400 border-sky-500/20",
  weibo:
    "bg-amber-500/10 text-amber-600 dark:text-amber-400 border-amber-500/20",
  wechat_video:
    "bg-emerald-500/10 text-emerald-600 dark:text-emerald-400 border-emerald-500/20",
};

const _PAGE_SIZE = 20;

// 云端代理列表项（对应 Rust 端 BwbrowserProxyItem）
interface CloudProxyItem {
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

// 节点使用明细（对应 Rust 端 BwbrowserProxyUsageItem；每账号一条，客户端按平台聚合计数）
interface CloudProxyUsageItem {
  proxy_node: string;
  platform: string;
  account_name: string;
  phone_id: string;
  owner_name: string;
  owner_real_name: string;
}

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

// 从代理设置生成写入账号 proxy_node 的节点串（与设置代理保存逻辑一致）：
// vless/trojan 用完整 URI；其余 type:host:port[:user:pass]
function proxyNodeStringFromSettings(ps: {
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
function proxyNodeKey(pn: string): string {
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
function proxyNodeDisplay(pn: string | null | undefined): string {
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

// ==================== 节点IP列实测落地 IP ====================
// proxy_node 存的是节点入口（vless URI / 域名:端口），用户要看实际出口
// （落地）IP。客户端批量实测（probe_cloud_proxy_exits）：VLESS 起临时
// xray worker，HTTP/SOCKS5 走代理进程，出口 IP 由探测服务经代理返回。
// 结果按 proxyNodeKey 归组缓存 localStorage（TTL 30 分钟），同节点多账号
// 共享一份，避免每次进页面都全量探测。

interface ProxyExitEntry {
  ip: string;
  country?: string;
  isp?: string;
  /** 探测完成时间（秒级时间戳） */
  ts: number;
  /** 探测失败标记：TTL 内不再重试（防止死循环探测），展示回落原串 */
  err?: boolean;
  /** 失败原因（Rust 返回的可读错误），hover 提示用 */
  err_msg?: string;
}

const PROXY_EXIT_CACHE_KEY = "bwbrowser_proxy_exit_cache_v1";
const PROXY_EXIT_TTL_MS = 30 * 60 * 1000;
/** 单轮探测上限：VLESS 探测要起 xray worker，一页几十个节点时分轮补齐 */
const PROXY_EXIT_BATCH = 6;

function loadProxyExitCache(): Record<string, ProxyExitEntry> {
  try {
    const raw = localStorage.getItem(PROXY_EXIT_CACHE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, ProxyExitEntry>;
    const now = Date.now();
    const fresh: Record<string, ProxyExitEntry> = {};
    for (const [k, v] of Object.entries(parsed)) {
      // 成功条目（ip）与失败条目（err）都按 TTL 保留：失败条目挡住
      // 同 TTL 窗口内的重复探测
      if (v?.ts && now - v.ts * 1000 < PROXY_EXIT_TTL_MS && (v.ip || v.err))
        fresh[k] = v;
    }
    return fresh;
  } catch {
    return {};
  }
}

function saveProxyExitCache(cache: Record<string, ProxyExitEntry>) {
  try {
    localStorage.setItem(PROXY_EXIT_CACHE_KEY, JSON.stringify(cache));
  } catch {
    // 存储满/隐私模式：放弃持久化，本次会话内存态仍可用
  }
}

// 批量导入解析：socks5://user:pass@host:port、http(s)://…、host:port:user:pass、host:port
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

  // protocol://user:pass@host:port 或 protocol://host:port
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

  // host:port:user:pass 或 host:port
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

// 服务端 platform_config 拉取的全量 code->中文名（如 hongguo -> 红果短剧）。
// 拉取成功前 fallback 到本地硬编码表，因此拼音 code 只会在服务端数据到达前短暂出现。
let remotePlatformLabels: Record<string, string> = {};

// ==================== 设备 IP 映射表（SRC-IP-CIDR 提示） ====================
// 用户粘贴的 Clash 风格分流清单（"SRC-IP-CIDR,192.168.168.5/32,us031-70.39.192.115"），
// 全公司共享一份，存公司级云端 KV；localStorage 仅作同步提示用的本机缓存。
const SRC_IP_RULES_KEY = "bwbrowser_src_ip_rules";

function parseSrcIpRules(text: string): Map<number, string> {
  const map = new Map<number, string>();
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim().replace(/^[-*\s]+/, "");
    if (!line || line.startsWith("#")) continue;
    if (!line.startsWith("SRC-IP-CIDR,")) continue;
    const parts = line.split(",");
    const cidr = (parts[1] ?? "").trim();
    const node = (parts[2] ?? "").trim();
    if (!cidr || !node) continue;
    // key 取 IP 末段数字（设备编号对应末段，任意网段均可），value 保持 "IP/掩码,节点" 原格式用于展示
    const slash = cidr.indexOf("/");
    const ip = slash >= 0 ? cidr.slice(0, slash) : cidr;
    const segs = ip.split(".");
    const lastSeg = parseInt(segs[segs.length - 1] ?? "", 10);
    if (!Number.isFinite(lastSeg) || lastSeg <= 0 || lastSeg > 255) continue;
    if (!map.has(lastSeg)) map.set(lastSeg, `${cidr},${node}`);
  }
  return map;
}

function loadSrcIpRulesText(): string {
  try {
    return localStorage.getItem(SRC_IP_RULES_KEY) ?? "";
  } catch {
    return "";
  }
}

// 设备编号 = device_id 的数字部分（"005" -> 5），对应清单里 IP 末段为 n 的一行（任意网段）
function computeSrcIpRuleHint(
  account: { device_id?: string } | null,
): string | null {
  if (!account) return null;
  const n = parseInt((account.device_id ?? "").trim(), 10);
  if (!Number.isFinite(n) || n <= 0 || n > 255) return null;
  return parseSrcIpRules(loadSrcIpRulesText()).get(n) ?? null;
}

// ==================== 工具函数 ====================
function getPlatformLabel(platform: string): string {
  const remote = remotePlatformLabels[platform];
  if (remote !== undefined) return remote;
  return PLATFORM_LABELS[platform] || platform;
}

// 平台按显示名的拼音排序（Intl 中文排序即拼音序，WebView 原生支持）
const zhCollator = new Intl.Collator("zh-Hans-CN");

// 展开母账号的家族高亮色（2026-12-01）：母账号展开后其行与子账号行同色，
// 页内多个展开的母账号按展开顺序依次取色（互不重复，超过 8 个循环）。
// 浅色模式用 100 系淡底、深色模式用 400 系低透明度，保证两种主题都可读。
const FAMILY_EXPAND_COLORS = [
  "bg-sky-100/80 dark:bg-sky-400/15",
  "bg-rose-100/80 dark:bg-rose-400/15",
  "bg-violet-100/80 dark:bg-violet-400/15",
  "bg-teal-100/80 dark:bg-teal-400/15",
  "bg-orange-100/80 dark:bg-orange-400/15",
  "bg-lime-100/80 dark:bg-lime-400/15",
  "bg-fuchsia-100/80 dark:bg-fuchsia-400/15",
  "bg-cyan-100/80 dark:bg-cyan-400/15",
];

function _formatNumber(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}K`;
  return String(n);
}

function formatDateShort(dateStr: string): string {
  if (!dateStr) return "-";
  // 尝试解析 ISO 格式或其他常见格式
  const d = new Date(dateStr);
  if (isNaN(d.getTime())) return dateStr.slice(0, 10);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${y}-${m}-${day} ${hh}:${mm}`;
}

/** 不带年份的短格式（表格列内省宽度），完整年份用 title 悬停展示 */
function formatDateNoYear(dateStr: string): string {
  if (!dateStr) return "-";
  const d = new Date(dateStr);
  if (isNaN(d.getTime())) return dateStr.slice(0, 10);
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${m}-${day} ${hh}:${mm}`;
}

function getPlatformColor(platform: string): string {
  return (
    PLATFORM_COLORS[platform] || "bg-muted text-muted-foreground border-border"
  );
}

function _showDevToast() {
  showErrorToast("功能开发中", {
    description: "该功能即将上线，敬请期待",
  });
}

// ==================== 平台徽章 ====================

// 📥 可输入+可选历史值的组合输入框：手动输入照常，点右侧箭头从已设置过的值中选（AdSense 等字段复用）
function ComboWithHistoryInput({
  value,
  onChange,
  options,
  placeholder,
  type = "text",
}: {
  value: string;
  onChange: (v: string) => void;
  options: string[];
  placeholder?: string;
  type?: string;
}) {
  const [open, setOpen] = useState(false);
  const list = options.filter((o) => o !== value.trim());
  return (
    <div className="relative">
      <Input
        type={type}
        value={value}
        onChange={(e) => onChange(e.target.value)}
        placeholder={placeholder}
        className="pr-8"
      />
      {list.length > 0 && (
        <button
          type="button"
          className="absolute right-2 top-1/2 -translate-y-1/2 text-muted-foreground hover:text-foreground"
          onClick={() => setOpen((o) => !o)}
          title="选择已设置过的值"
        >
          <LuChevronDown className="h-4 w-4" />
        </button>
      )}
      {open && list.length > 0 && (
        <div className="absolute z-50 mt-1 max-h-40 w-full overflow-auto rounded-md border bg-popover text-popover-foreground shadow-md">
          <div className="border-b px-2 py-1 text-[10px] text-muted-foreground">
            已设置过的值（点击填入）
          </div>
          {list.map((v) => (
            <button
              key={v}
              type="button"
              className="block w-full truncate px-2 py-1.5 text-left text-xs hover:bg-accent hover:text-accent-foreground"
              onClick={() => {
                onChange(v);
                setOpen(false);
              }}
            >
              {v}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

function PlatformBadge({ platform }: { platform: string }) {
  return (
    <span
      className={cn(
        "inline-flex items-center rounded border px-1.5 py-0.5 text-[11px] font-medium",
        getPlatformColor(platform),
      )}
    >
      {getPlatformLabel(platform)}
    </span>
  );
}

// ==================== 状态徽章 ====================

function _StatusBadge({ status }: { status: number | undefined }) {
  if (status === 1) {
    return (
      <span className="inline-flex items-center gap-1 rounded-full bg-emerald-500/10 px-2 py-0.5 text-[11px] font-medium text-emerald-500">
        <span className="h-1.5 w-1.5 rounded-full bg-emerald-500 animate-pulse" />
        正常
      </span>
    );
  }
  return (
    <span className="inline-flex items-center gap-1 rounded-full bg-muted px-2 py-0.5 text-[11px] font-medium text-muted-foreground">
      <span className="h-1.5 w-1.5 rounded-full bg-muted-foreground" />
      停用
    </span>
  );
}

// ==================== 分页组件 ====================

function _PaginationBar({
  currentPage,
  totalPages,
  onPageChange,
}: {
  currentPage: number;
  totalPages: number;
  onPageChange: (page: number) => void;
}) {
  const getPageNumbers = () => {
    const pages: (number | "ellipsis")[] = [];
    const maxVisible = 7;

    if (totalPages <= maxVisible) {
      for (let i = 1; i <= totalPages; i++) {
        pages.push(i);
      }
    } else if (currentPage <= 3) {
      for (let i = 1; i <= 4; i++) pages.push(i);
      pages.push("ellipsis");
      pages.push(totalPages);
    } else if (currentPage >= totalPages - 2) {
      pages.push(1);
      pages.push("ellipsis");
      for (let i = totalPages - 3; i <= totalPages; i++) pages.push(i);
    } else {
      pages.push(1);
      pages.push("ellipsis");
      for (let i = currentPage - 1; i <= currentPage + 1; i++) pages.push(i);
      pages.push("ellipsis");
      pages.push(totalPages);
    }

    return pages;
  };

  return (
    <div className="flex items-center justify-between border-t border-border bg-background/10 px-4 py-2 backdrop-blur-2xl">
      <div className="whitespace-nowrap text-xs text-muted-foreground">
        第 {currentPage} / {totalPages} 页
      </div>
      {totalPages > 1 && (
        <div className="flex items-center gap-1">
          <button
            type="button"
            onClick={() => currentPage > 1 && onPageChange(currentPage - 1)}
            disabled={currentPage === 1}
            className={cn(
              "flex h-7 w-7 items-center justify-center rounded-md border border-border text-muted-foreground transition-colors",
              currentPage === 1
                ? "cursor-not-allowed opacity-50"
                : "hover:bg-accent hover:text-foreground",
            )}
            aria-label="上一页"
          >
            <LuChevronLeft className="h-4 w-4" />
          </button>
          {getPageNumbers().map((page, index) =>
            page === "ellipsis" ? (
              <span
                key={`ellipsis-${index}`}
                className="flex h-7 w-7 items-center justify-center text-xs text-muted-foreground"
              >
                ...
              </span>
            ) : (
              <button
                type="button"
                key={page}
                onClick={() => onPageChange(page)}
                className={cn(
                  "flex h-7 min-w-7 items-center justify-center rounded-md border text-xs font-medium transition-colors",
                  page === currentPage
                    ? "border-primary bg-primary text-primary-foreground"
                    : "border-border text-muted-foreground hover:bg-accent hover:text-foreground",
                )}
              >
                {page}
              </button>
            ),
          )}
          <button
            type="button"
            onClick={() =>
              currentPage < totalPages && onPageChange(currentPage + 1)
            }
            disabled={currentPage === totalPages}
            className={cn(
              "flex h-7 w-7 items-center justify-center rounded-md border border-border text-muted-foreground transition-colors",
              currentPage === totalPages
                ? "cursor-not-allowed opacity-50"
                : "hover:bg-accent hover:text-foreground",
            )}
            aria-label="下一页"
          >
            <LuChevronRight className="h-4 w-4" />
          </button>
        </div>
      )}
    </div>
  );
}

// ==================== 主组件 ====================

export function BwbrowserCloudAccountsDialog({
  isOpen,
  onClose,
  embedded = false,
  onNavigateToEnvManagement,
}: BwbrowserCloudAccountsDialogProps) {
  const { t } = useTranslation();
  const [sorting, setSorting] = useState<SortingState>([]);
  // 列显隐：表头「列设置」可勾选（平台/归属/环境/节点IP/时区/Cookie更新/备注标签编辑/操作）；
  // 选择通过云端用户设置 KV 存储（2026-11-29 前：本地 JSON 文件 ui_pref_cloud_columns.json，已迁移）。
  // 不用 webview localStorage——指纹浏览器缓存清理/重装/换 profile 会清掉 webview 数据，
  // 本地文件才是真正的"保存到本地"（用户反馈重新登录后设置丢失）。默认全部开启。
  // 2026-11-29 起存云端用户设置 KV（save_user_setting，登录用户级）：
  // 换机子登录同一账号即同步。localStorage 仅作离线缓存兜底（云端读失败时用上次同步值）。
  const CLOUD_COLUMNS_PREF_KEY = "ui_cloud_columns";
  const CLOUD_COLUMNS_CACHE_KEY = "bwbrowser_cloud_columns_cache";
  const [columnVisibility, setColumnVisibility] = useState<VisibilityState>({
    device_id: true,
    followers: true,
    views_increment: true,
    account_name: true,
    login_account: true,
    login_password: true,
    safe_link: true,
    bind_phone: true,
    pay_info: true,
    platform: true,
    owner_name: true,
    env_uuid: true,
    proxy_node: true,
    proxy_real_ip: true,
    timezone: true,
    cookie_updated_at: true,
    remark_tags: true,
    actions: true,
  });
  // 组件挂载后恢复上次的选择：云端优先 → 本地缓存 → 旧本地文件（ui_pref_cloud_columns 迁移上云）
  useEffect(() => {
    let cancelled = false;
    const apply = (raw: string) => {
      try {
        const saved = JSON.parse(raw) as VisibilityState;
        if (saved && typeof saved === "object") {
          setColumnVisibility((prev) => ({ ...prev, ...saved }));
        }
      } catch {
        // 内容损坏：保持默认
      }
    };
    void cloudPrefLoad(CLOUD_COLUMNS_PREF_KEY).then((remote) => {
      if (cancelled) return;
      if (remote) {
        apply(remote);
        try {
          localStorage.setItem(CLOUD_COLUMNS_CACHE_KEY, remote);
        } catch {
          /* 缓存写失败忽略 */
        }
        return;
      }
      // 云端无数据：本地缓存 → 旧本地文件（迁移源）
      try {
        const cached = localStorage.getItem(CLOUD_COLUMNS_CACHE_KEY);
        if (cached) {
          apply(cached);
          return;
        }
      } catch {
        /* localStorage 不可用忽略 */
      }
      void invoke<string | null>("ui_pref_load", { key: "cloud_columns" })
        .then((legacy) => {
          if (cancelled || !legacy) return;
          apply(legacy);
          void cloudPrefSave(
            CLOUD_COLUMNS_PREF_KEY,
            legacy,
            CLOUD_COLUMNS_CACHE_KEY,
          );
        })
        .catch(() => {});
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const handleColumnVisibilityChange = useCallback(
    (
      updater: VisibilityState | ((old: VisibilityState) => VisibilityState),
    ) => {
      setColumnVisibility((prev) => {
        const next = typeof updater === "function" ? updater(prev) : updater;
        // 持久化到云端（换机子同步）+ 本地缓存兜底；失败仅本次会话生效
        void cloudPrefSave(
          CLOUD_COLUMNS_PREF_KEY,
          JSON.stringify(next),
          CLOUD_COLUMNS_CACHE_KEY,
        );
        return next;
      });
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  // 播放量增量列（2026-12-03）：窗口模式 24/48/72 小时，模式存云端用户 KV（换机子同步）。
  // 数据源 bwbrowser_views_increment → 服务端 benchmark_history 快照做差
  // （最新快照 − N小时前最近快照），快照不足两个点的账号返回里没有，显示 "-"。
  const VIEWS_MODE_PREF_KEY = "ui_cloud_views_mode";
  const VIEWS_MODE_CACHE_KEY = "bwbrowser_cloud_views_mode";
  type ViewsMode = "24" | "48" | "72";
  const [viewsMode, setViewsMode] = useState<ViewsMode>("24");
  const [viewsData, setViewsData] = useState<
    Record<
      number,
      { views: number | null; reset?: boolean; from: string; to: string }
    >
  >({});
  const [viewsLoading, setViewsLoading] = useState(false);
  // 数据实际对应的窗口小时数（服务端回显）。与 viewsMode 可能短暂不一致
  // （切换后拉取失败保留空数据 / 请求在途），标题必须跟数据走，不能跟模式走，
  // 否则会 出现「标题72h、数据其实是24h」的误导显示（2026-12-03 实际踩坑）。
  const [viewsDataHours, setViewsDataHours] = useState<number | null>(null);
  const [viewsFailed, setViewsFailed] = useState(false);
  useEffect(() => {
    let cancelled = false;
    void cloudPrefLoad(VIEWS_MODE_PREF_KEY).then((remote) => {
      if (cancelled) return;
      if (remote === "24" || remote === "48" || remote === "72") {
        setViewsMode(remote);
        return;
      }
      try {
        const cached = localStorage.getItem(VIEWS_MODE_CACHE_KEY);
        if (cached === "24" || cached === "48" || cached === "72") {
          setViewsMode(cached);
        }
      } catch {
        /* localStorage 不可用忽略 */
      }
    });
    return () => {
      cancelled = true;
    };
  }, []);
  const changeViewsMode = useCallback((m: ViewsMode) => {
    setViewsMode(m);
    void cloudPrefSave(VIEWS_MODE_PREF_KEY, m, VIEWS_MODE_CACHE_KEY);
  }, []);
  const fetchViewsIncrement = useCallback(async (hours: ViewsMode) => {
    setViewsLoading(true);
    try {
      const res = await invoke<{
        success: boolean;
        hours?: number;
        increments?: Record<
          string,
          { views: number | null; reset?: number; from: string; to: string }
        >;
        message?: string;
      }>("bwbrowser_views_increment", { hours: Number(hours) });
      if (res.success && res.increments) {
        const map: Record<
          number,
          { views: number | null; reset?: boolean; from: string; to: string }
        > = {};
        for (const [id, v] of Object.entries(res.increments)) {
          map[Number(id)] = {
            views: v.views == null ? null : Number(v.views),
            reset: v.reset === 1,
            from: String(v.from || ""),
            to: String(v.to || ""),
          };
        }
        setViewsData(map);
        setViewsDataHours(Number(res.hours) || Number(hours));
        setViewsFailed(false);
      }
    } catch {
      // 拉取失败：清空数据，宁可显示 "-" 也不保留旧窗口的数字误导用户
      setViewsData({});
      setViewsDataHours(null);
      setViewsFailed(true);
    } finally {
      setViewsLoading(false);
    }
  }, []);
  // 列显示且窗口模式变化时（重新）拉取
  useEffect(() => {
    if (!columnVisibility.views_increment) return;
    void fetchViewsIncrement(viewsMode);
  }, [viewsMode, columnVisibility.views_increment, fetchViewsIncrement]);
  // 文字大小三档（小/中/大）：作用域 class 挂在弹窗根节点上，由 globals.css
  // 按档位覆盖表格里所有字号工具类；2026-11-29 起存云端用户 KV（换机子同步），
  // localStorage 仅作离线缓存兜底。
  const FONT_SIZE_PREF_KEY = "ui_cloud_font_size";
  const FONT_SIZE_CACHE_KEY = "bwbrowser_cloud_font_size";
  const [cloudFontSize, setCloudFontSize] = useState<
    "small" | "medium" | "large"
  >("medium");
  // 异步恢复：云端优先 → 本地缓存兜底；云端无数据但本地有 → 顺手迁移上云
  useEffect(() => {
    let cancelled = false;
    const apply = (raw: string | null) => {
      if (!cancelled && (raw === "small" || raw === "large")) {
        setCloudFontSize(raw);
      }
    };
    void cloudPrefLoad(FONT_SIZE_PREF_KEY).then((remote) => {
      if (cancelled) return;
      if (remote) {
        apply(remote);
        try {
          localStorage.setItem(FONT_SIZE_CACHE_KEY, remote);
        } catch {
          /* 忽略 */
        }
        return;
      }
      try {
        const cached = localStorage.getItem(FONT_SIZE_CACHE_KEY);
        if (cached) {
          apply(cached);
          void cloudPrefSave(FONT_SIZE_PREF_KEY, cached, FONT_SIZE_CACHE_KEY);
        }
      } catch {
        /* 忽略 */
      }
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const handleFontSizeChange = useCallback(
    (size: "small" | "medium" | "large") => {
      setCloudFontSize(size);
      void cloudPrefSave(FONT_SIZE_PREF_KEY, size, FONT_SIZE_CACHE_KEY);
      // eslint-disable-next-line react-hooks/exhaustive-deps
    },
    [],
  );
  // tanstack rowSelection 是 { rowId: true } 对象，不是 Set —— 用对象才能
  // 与 onRowSelectionChange 正确互搏（之前 Set 强转导致勾选永远无效）。
  const [selectedIds, setSelectedIds] = useState<Record<string, boolean>>({});

  // Cookie 健康检测：按账号 id 存最近一次判定结果
  const [healthStates, setHealthStates] = useState<
    Record<number, { status: string; message: string; checked_at: number }>
  >({});
  const [healthLoadingIds, setHealthLoadingIds] = useState<Set<number>>(
    new Set(),
  );
  const [sectorFilter, setSectorFilter] = useState<string | null>(null);
  // 筛选栏 tab 显示设置：各组被隐藏的项（赛道/人员/平台），2026-11-29 起存云端用户 KV。
  // 语义：设置面板里勾选 = 显示 tab，不勾选 = 隐藏该 tab；存"隐藏列表"，新增人员/赛道/平台默认显示。
  // localStorage 仅作离线缓存兜底（云端读失败时用上次同步值）。
  const FILTER_HIDDEN_PREF_KEY = "ui_filter_hidden";
  const FILTER_HIDDEN_CACHE_KEY = "bwbrowser_cloud_filter_hidden_v1";
  const [filterHidden, setFilterHidden] = useState<{
    sectors: string[];
    owners: number[];
    platforms: string[];
  }>({ sectors: [], owners: [], platforms: [] });
  // 异步恢复：云端优先 → 本地缓存兜底；云端无数据但本地有 → 顺手迁移上云
  useEffect(() => {
    let cancelled = false;
    const apply = (raw: string) => {
      try {
        const p = JSON.parse(raw) as {
          sectors?: unknown;
          owners?: unknown;
          platforms?: unknown;
        };
        const next = {
          sectors: Array.isArray(p.sectors) ? (p.sectors as string[]) : [],
          owners: Array.isArray(p.owners) ? (p.owners as number[]) : [],
          platforms: Array.isArray(p.platforms)
            ? (p.platforms as string[])
            : [],
        };
        if (!cancelled) setFilterHidden(next);
      } catch {
        /* 数据损坏时忽略，保持默认全显示 */
      }
    };
    void cloudPrefLoad(FILTER_HIDDEN_PREF_KEY).then((remote) => {
      if (cancelled) return;
      if (remote) {
        apply(remote);
        try {
          localStorage.setItem(FILTER_HIDDEN_CACHE_KEY, remote);
        } catch {
          /* 忽略 */
        }
        return;
      }
      // 云端无数据：本地缓存（同时也是迁移源）
      try {
        const cached = localStorage.getItem(FILTER_HIDDEN_CACHE_KEY);
        if (cached) {
          apply(cached);
          void cloudPrefSave(
            FILTER_HIDDEN_PREF_KEY,
            cached,
            FILTER_HIDDEN_CACHE_KEY,
          );
        }
      } catch {
        /* 忽略 */
      }
    });
    return () => {
      cancelled = true;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const updateFilterHidden = useCallback(
    (
      patch: Partial<{
        sectors: string[];
        owners: number[];
        platforms: string[];
      }>,
    ) => {
      setFilterHidden((prev) => {
        const next = { ...prev, ...patch };
        // 持久化到云端（换机子同步）+ 本地缓存兜底；失败仅本次会话生效
        void cloudPrefSave(
          FILTER_HIDDEN_PREF_KEY,
          JSON.stringify(next),
          FILTER_HIDDEN_CACHE_KEY,
        );
        return next;
      });
    },
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [],
  );
  const [autofillEnabled, setAutofillEnabled] = useState(true);

  useEffect(() => {
    void invoke<{ autofill_enabled: boolean }>("get_app_settings")
      .then((s) => setAutofillEnabled(s.autofill_enabled))
      .catch(() => {});
  }, []);

  // Persist the 自动输入 switch; revert the UI if the backend refuses.
  const handleAutofillToggle = useCallback(
    async (checked: boolean) => {
      setAutofillEnabled(checked);
      try {
        await invoke<boolean>("set_login_autofill_enabled", {
          enabled: checked,
        });
      } catch (err) {
        setAutofillEnabled((prev) => !prev);
        showErrorToast(`设置保存失败: ${translateBackendError(t, err)}`);
      }
    },
    [t],
  );

  const { isLoggedIn: isBwbrowserLoggedIn } = useBwbrowserAuth();
  const { isSuperAdmin: isSuperAdminPerm, permissionsReady } =
    useBwbrowserPermissions();
  const { companies, selectedCompanyId, setSelectedCompanyId } =
    useBwbrowserCompany(
      isSuperAdminPerm,
      isBwbrowserLoggedIn,
      permissionsReady,
    );

  const {
    accounts,
    total,
    totalPages,
    isLoading,
    error,
    summary,
    users,
    usersLoading,
    refresh,
    refreshSummary,
    patchAccountLocal,
    fetchPage,
    setPlatformFilter,
    setOwnerFilter,
    setKeyword,
    currentPage,
    pageSize,
    setPageSize,
    platformFilter,
    ownerFilter,
    keyword,
    serverSort,
    setServerSort,
    togglePin,
    isPinned,
    isManager,
    isSuperAdmin,
    canViewPassword,
    canView2FA,
    canViewSMS,
  } = useBwbrowserAccounts(selectedCompanyId);

  // 🌐 节点IP列实测落地 IP（2026-12-12）：账号 proxy_node 是入口串
  // （vless URI / 域名:端口），这里批量实测真实出口 IP 缓存展示。
  const [proxyExitMap, setProxyExitMap] =
    useState<Record<string, ProxyExitEntry>>(loadProxyExitCache);
  const proxyExitProbingRef = useRef(false);

  // 账号页数据变化后：找出缓存缺失/过期的节点，批量实测（每轮 6 个，
  // 余下等下轮 effect 触发）。失败节点回落原展示，不重试到 TTL 过期。
  useEffect(() => {
    if (!isBwbrowserLoggedIn || accounts.length === 0) return;
    // 「列设置 → 真实IP」关闭时不探测（省 xray worker 资源），缓存保留
    if (!columnVisibility.proxy_real_ip) return;
    const pending = new Set<string>();
    for (const a of accounts) {
      const key = proxyNodeKey(a.proxy_node || "");
      if (!key) continue;
      if (!proxyExitMap[key]) pending.add(String(a.proxy_node));
    }
    if (pending.size === 0 || proxyExitProbingRef.current) return;
    const nodes = Array.from(pending).slice(0, PROXY_EXIT_BATCH);
    proxyExitProbingRef.current = true;
    (async () => {
      try {
        const probes = await invoke<
          {
            node: string;
            key: string;
            ok: boolean;
            exit_ip?: string;
            country?: string;
            isp?: string;
            error?: string;
          }[]
        >("probe_cloud_proxy_exits", { proxyNodes: nodes });
        setProxyExitMap((prev) => {
          const next = { ...prev };
          const now = Math.floor(Date.now() / 1000);
          for (const p of probes ?? []) {
            // 成功：缓存 30 分钟；失败：也记条目（err 标记），TTL 内
            // 不再重试——否则死循环探测同一个坏节点。
            if (p.ok && p.exit_ip) {
              next[p.key] = {
                ip: p.exit_ip,
                country: p.country ?? undefined,
                isp: p.isp ?? undefined,
                ts: now,
              };
            } else {
              next[p.key] = {
                ip: "",
                ts: now,
                err: true,
                err_msg: p.error ?? "未知原因",
              };
            }
          }
          saveProxyExitCache(next);
          return next;
        });
      } catch (e) {
        console.warn("落地IP探测失败:", e);
      } finally {
        proxyExitProbingRef.current = false;
      }
    })();
  }, [
    accounts,
    isBwbrowserLoggedIn,
    proxyExitMap,
    columnVisibility.proxy_real_ip,
  ]);

  // 💳 AdSense 全量历史值（2026-12-08）：编辑弹窗打开时从服务端拉全公司去重值。
  // 列表分页凑不齐深页里的历史值，专用接口 bwbrowser_adsense_options 一次给全。
  const [adsenseAllOptions, setAdsenseAllOptions] = useState<{
    emails: string[];
    pub_ids: string[];
    pairs?: { email: string; pub_id: string }[];
  }>({ emails: [], pub_ids: [] });

  // 💳 AdSense 历史值（点击选择）：已加载账号页内去重 ∪ 服务端全公司去重值
  const adsenseEmailOptions = useMemo(() => {
    const s = new Set<string>(adsenseAllOptions.emails);
    for (const a of accounts) {
      const v = String(a.adsense_email ?? "").trim();
      if (v) s.add(v);
    }
    return Array.from(s).sort((x, y) => x.localeCompare(y));
  }, [accounts, adsenseAllOptions]);
  const adsensePubIdOptions = useMemo(() => {
    const s = new Set<string>(adsenseAllOptions.pub_ids);
    for (const a of accounts) {
      const v = String(a.adsense_pub_id ?? "").trim();
      if (v) s.add(v);
    }
    return Array.from(s).sort((x, y) => x.localeCompare(y));
  }, [accounts, adsenseAllOptions]);
  // 💳 邮箱→Publisher ID 历史配对：选中历史邮箱后自动推荐对应 pub_id
  const adsenseEmailPubMap = useMemo(() => {
    const m = new Map<string, string>();
    for (const pr of adsenseAllOptions.pairs ?? []) {
      if (pr.pub_id && !m.has(pr.email.toLowerCase()))
        m.set(pr.email.toLowerCase(), pr.pub_id);
    }
    for (const a of accounts) {
      const em = String(a.adsense_email ?? "")
        .trim()
        .toLowerCase();
      const pb = String(a.adsense_pub_id ?? "").trim();
      if (em && pb && !m.has(em)) m.set(em, pb);
    }
    return m;
  }, [accounts, adsenseAllOptions]);

  // 切换公司时重置会跨公司裸漏的筛选（2026-12-04）：
  // - sectorFilter 是本地 state，hook 不会重置——上个公司选过赛道，切到没该赛道账号的公司
  //   会过滤得一个不剩；叠加「无赛道隐藏赛道栏」后连重置入口都没了（棋星文化翻车根因）
  // - keyword 同样不持久化，切公司残留
  // 平台/归属人筛选由 hook 按公司 localStorage 持久化（有意设计），这里不动
  // biome-ignore lint/correctness/useExhaustiveDependencies: selectedCompanyId 变化是重置触发器（体内不引用），setSectorFilter 为稳定 setter
  useEffect(() => {
    setSectorFilter(null);
    setKeyword("");
  }, [selectedCompanyId, setSectorFilter, setKeyword]);

  // 从服务端 platform_config 拉全量平台中文名，用来替代散落的拼音 code 显示。
  const [, setPlatformNamesVersion] = useState(0);
  useEffect(() => {
    void invoke<Record<string, string>>("bwbrowser_platform_names")
      .then((names) => {
        remotePlatformLabels = names;
        setPlatformNamesVersion((v) => v + 1);
      })
      .catch(() => {});
  }, []);

  // 环境管理页删除环境后同步刷新账号列表：服务端 delete_env 已清空
  // tiktok_accounts.env_uuid，这里重拉让环境列「已绑定」及时变成「设置」
  useEffect(() => {
    const handler = () => {
      void refresh();
    };
    window.addEventListener(BWBROWSER_ENV_DELETED_EVENT, handler);
    return () =>
      window.removeEventListener(BWBROWSER_ENV_DELETED_EVENT, handler);
  }, [refresh]);

  // 权限判断：根据 users.php 的 allow_2fa 和 allow_sms_management 字段
  const canView2FACode = canView2FA || isManager || isSuperAdmin;
  const canViewSMSCode = canViewSMS || isManager || isSuperAdmin;

  // 按账号加载并展示 Cookie 健康状态（绿=通过，黄=未通过，灰=未检测）
  const loadHealthStates = useCallback(async () => {
    try {
      const states = await invoke<
        Array<{
          account_id: number;
          status: string;
          message: string;
          checked_at: number;
        }>
      >("bwbrowser_get_account_health_states");
      const next: Record<
        number,
        { status: string; message: string; checked_at: number }
      > = {};
      for (const s of states) {
        next[s.account_id] = {
          status: s.status,
          message: s.message,
          checked_at: s.checked_at,
        };
      }
      setHealthStates(next);
    } catch (err) {
      const msg = translateBackendError(t, err);
      if (msg && !msg.includes("PERMISSION")) {
        showErrorToast(`获取健康状态失败: ${msg}`);
      }
    }
  }, [t]);

  // 健康状态手动模式（2026-11-14）：页面打开不再自动拉取，首次手动检测时才加载历史缓存
  const healthLoadedRef = useRef(false);
  const ensureHealthLoaded = useCallback(() => {
    if (healthLoadedRef.current) return;
    healthLoadedRef.current = true;
    void loadHealthStates();
  }, [loadHealthStates]);

  const handleCheckHealth = useCallback(
    async (account: BwbrowserAccount) => {
      ensureHealthLoaded();
      setHealthLoadingIds((prev) => {
        const next = new Set(prev);
        next.add(account.id);
        return next;
      });
      try {
        const result = await invoke<{
          account_id: number;
          status: string;
          message: string;
          checked_at: number;
        }>("bwbrowser_check_account_cookie_health", {
          accountId: account.id,
          accountName: account.account_name,
        });
        setHealthStates((prev) => ({
          ...prev,
          [result.account_id]: {
            status: result.status,
            message: result.message,
            checked_at: result.checked_at,
          },
        }));
        if (result.status === "valid") {
          showSuccessToast(
            result.message || `账号 ${account.account_name} Cookie 健康`,
          );
        } else {
          showErrorToast(
            result.message || `账号 ${account.account_name} Cookie 需重新登录`,
          );
        }
      } catch (err) {
        showErrorToast(`健康检测失败: ${translateBackendError(t, err)}`);
      } finally {
        setHealthLoadingIds((prev) => {
          const next = new Set(prev);
          next.delete(account.id);
          return next;
        });
      }
    },
    [t, ensureHealthLoaded],
  );

  const [isRefreshing, setIsRefreshing] = useState(false);
  // 添加账号弹窗内的可搜索下拉开关
  const [addPlatformOpen, setAddPlatformOpen] = useState(false);
  const [addOwnerOpen, setAddOwnerOpen] = useState(false);
  const [showPasswordIds, setShowPasswordIds] = useState<Set<number>>(
    new Set(),
  );
  const [showEditPassword, setShowEditPassword] = useState(false);
  const [copiedPasswordId, setCopiedPasswordId] = useState<number | null>(null);
  const [proxyDialogOpen, setProxyDialogOpen] = useState(false);
  // 超管专用：代理弹窗浏览节点用的公司 ID（null=我的公司），默认跟随账号页公司切换
  const [proxyNodeCompanyId, setProxyNodeCompanyId] = useState<number | null>(
    null,
  );
  const [proxyDialogLoading, setProxyDialogLoading] = useState(false);
  // 代理弹窗的目标账号：单个（行内「设置代理」）或多选（批量操作栏）
  const [proxyDialogTargets, setProxyDialogTargets] = useState<
    BwbrowserAccount[]
  >([]);
  // 批量设置归属人弹窗
  const [ownerDialogOpen, setOwnerDialogOpen] = useState(false);
  const [ownerDialogTargets, setOwnerDialogTargets] = useState<
    BwbrowserAccount[]
  >([]);
  const [isSettingOwner, setIsSettingOwner] = useState(false);
  // 批量添加备注弹窗
  const [remarkDialogOpen, setRemarkDialogOpen] = useState(false);
  const [remarkDialogTargets, setRemarkDialogTargets] = useState<
    BwbrowserAccount[]
  >([]);
  const [remarkText, setRemarkText] = useState("");
  const [remarkAppend, setRemarkAppend] = useState(true);
  const [isSavingRemark, setIsSavingRemark] = useState(false);
  const [phoneIdDialogOpen, setPhoneIdDialogOpen] = useState(false);
  const [phoneIdDialogTargets, setPhoneIdDialogTargets] = useState<
    BwbrowserAccount[]
  >([]);
  const [batchPhoneId, setBatchPhoneId] = useState("");
  const [batchPhoneIds, setBatchPhoneIds] = useState<Record<number, string>>(
    {},
  );
  const [batchPhoneIdMode, setBatchPhoneIdMode] = useState<"same" | "each">(
    "same",
  );
  const [isSavingPhoneId, setIsSavingPhoneId] = useState(false);
  // 设备 IP 映射提示：单账号设置代理时显示 device_id 对应的 SRC-IP-CIDR 行
  const [srcIpRuleHint, setSrcIpRuleHint] = useState<string | null>(null);
  const [srcIpRulesOpen, setSrcIpRulesOpen] = useState(false);
  const [srcIpRulesText, setSrcIpRulesText] = useState("");
  const [selectedProxyId, setSelectedProxyId] = useState<string | null>(null);
  const [isSavingProxy, setIsSavingProxy] = useState(false);
  const [proxySearchQuery, setProxySearchQuery] = useState("");
  const [proxyPage, setProxyPage] = useState(0);
  const [cloudProxyOptions, setCloudProxyOptions] = useState<
    (StoredProxy & { country?: string | null; city?: string | null })[]
  >([]);
  // 节点使用明细：key = proxyNodeKey(账号 proxy_node)，value = 该节点下每账号一条明细
  const [proxyUsage, setProxyUsage] = useState<
    Map<string, CloudProxyUsageItem[]>
  >(new Map());
  // 代理健康测试结果缓存
  const [proxyCheckResults, setProxyCheckResults] = useState<
    Map<
      string,
      {
        checking: boolean;
        result: ProxyCheckResult | null;
        error: string | null;
      }
    >
  >(new Map());
  // 批量测试并发控制
  const BATCH_TEST_CONCURRENCY = 5;
  // 创建代理对话框
  const [createProxyDialogOpen, setCreateProxyDialogOpen] = useState(false);
  // 批量导入节点对话框
  const [batchProxyDialogOpen, setBatchProxyDialogOpen] = useState(false);
  const [batchProxyText, setBatchProxyText] = useState("");
  const [isBatchImporting, setIsBatchImporting] = useState(false);
  const PROXY_PAGE_SIZE = 10;

  // 环境编辑弹窗
  const [envDialogOpen, setEnvDialogOpen] = useState(false);
  const [envDialogAccount, setEnvDialogAccount] =
    useState<BwbrowserAccount | null>(null);
  const [cloudEnvs, setCloudEnvs] = useState<
    { env_uuid: string; name: string; browser_type: string }[]
  >([]);
  const [selectedEnvUuid, setSelectedEnvUuid] = useState<string | null>(null);
  const [envLoading, setEnvLoading] = useState(false);

  // 环境列下拉：直接编辑/删除该账号已绑定的环境
  const [boundEnvFormOpen, setBoundEnvFormOpen] = useState(false);
  const [boundEnvTarget, setBoundEnvTarget] =
    useState<BwbrowserEnvironment | null>(null);

  // 2FA/短信编辑弹窗
  const [codeEditOpen, setCodeEditOpen] = useState(false);
  const [codeEditAccount, setCodeEditAccount] =
    useState<BwbrowserAccount | null>(null);
  const [editSafeLink, setEditSafeLink] = useState("");
  const [editBindPhone, setEditBindPhone] = useState("");
  const [codeSaving, setCodeSaving] = useState(false);

  // 编辑账号弹窗
  const [editDialogOpen, setEditDialogOpen] = useState(false);
  const [editAccount, setEditAccount] = useState<BwbrowserAccount | null>(null);
  // 💳 编辑弹窗打开时拉取 AdSense 全量历史值（声明在上方，此处仅触发）
  useEffect(() => {
    if (!editAccount) return;
    let cancelled = false;
    invoke<{
      emails?: string[];
      pub_ids?: string[];
      pairs?: { email: string; pub_id: string }[];
    }>("bwbrowser_adsense_options", {
      companyId: editAccount.company_id ?? selectedCompanyId,
    })
      .then((r) => {
        if (cancelled) return;
        setAdsenseAllOptions({
          emails: (r.emails ?? []).filter(Boolean),
          pub_ids: (r.pub_ids ?? []).filter(Boolean),
          pairs: (r.pairs ?? []).filter((p) => p.email && p.pub_id) as {
            email: string;
            pub_id: string;
          }[],
        });
      })
      .catch((e) => {
        console.warn("拉取 AdSense 历史值失败:", e);
      });
    return () => {
      cancelled = true;
    };
  }, [editAccount, selectedCompanyId]);
  const [editDetail, setEditDetail] = useState<BwbrowserAccount | null>(null);
  const [editLoading, setEditLoading] = useState(false);
  const [editSaving, setEditSaving] = useState(false);
  const [editForm, setEditForm] = useState({
    account_name: "",
    login_account: "",
    login_password: "",
    platform: "",
    remark: "",
    tags: [] as string[],
    tagInput: "",
    category: "",
    pure_username: "",
    device_id: "",
    bind_phone: "",
    safe_link: "",
    backup_email: "",
    // 绑定邮箱/邮箱密码（2026-12-06，网页后台编辑详情同款）：列表不下发，
    // 初始空串由 get_account_detail 回填（与登录密码同模式）
    bind_email: "",
    email_password: "",
    // Google 备用验证码（2026-12-08）：textarea 原文（粘贴 Google 文本或每行一个码），
    // 保存时解析成逗号分隔 8 位码；已用序号单独存 editGoogleCodesUsed
    google_backup_codes: "",
    // Google 账号资料扩展字段（2026-12-08）：列表不下发，先空串占位，detail 回填
    aux_email: "",
    contact_email: "",
    aux_phone: "",
    twostep_phone: "",
    passkey_keys: "",
    realname_name: "",
    idcard_no: "",
    // 支付信息（2026-12-01，网页后台编辑详情同款）：管理员可改，空串 = 清空
    adsense_email: "",
    adsense_pub_id: "",
    paypal_email: "",
    // 账户余额（PayPal）：自动抓取入库，也可在此手动覆盖；空串 = 清零
    balance: "",
    channel_id: "",
    owner_id: 0 as number,
    gpu_acceleration: false,
    // 账号级视频嗅探开关（云端名单为准，默认关闭）
    video_sniffer: false,
    // 作为下载 Cookie 来源（云端清单为准，默认关闭）
    cookie_source: false,
    // 密码管理工具（云端清单为准，默认关闭）：启用原生保存密码+自动登录，并同步密码到云端
    password_manager: false,
    // 书签同步（云端清单为准，默认关闭）：关闭书签上传服务器，启动时从服务器同步到本地
    bookmark_sync: false,
    // 共享Cookie（云端清单为准，默认关闭）：登记进公司共享池，快照由退出自动回传保鲜
    shared_cookie: false,
    // 动态派生平台（2026-12-13）：勾选的派生平台 code 集合（如 gemini/adsense），
    // 与母平台共用登录态；仅母平台匹配 derive_from 时在编辑弹窗显示勾选区
    derived_platforms: [] as string[],
  });
  // 「Cookie 来源」开关的弹窗回填初值（2026-12-14）：保存时只在用户真的改动了
  // 该开关才提交 set_account_cookie_source，避免原样保存也走归属校验报错
  const cookieSourceInitRef = useRef(false);
  // Google 备用验证码已用序号（1 基）：detail 回填，chips 上点按切换，保存随 codes 一起上行
  const [editGoogleCodesUsed, setEditGoogleCodesUsed] = useState<number[]>([]);
  /** 切换某个备用验证码的已用标记 */
  const toggleGoogleCodeUsed = (idx: number) =>
    setEditGoogleCodesUsed((prev) =>
      prev.includes(idx) ? prev.filter((x) => x !== idx) : [...prev, idx],
    );
  // ===== 编辑账号：浏览器扩展勾选（账号维度绑定，保存时按账号对齐） =====
  // checked = 该账号生效（账号限定绑定 或 归属人全局分配）；
  // locked = 仅靠归属人全局分配生效，账号侧取消无效（需在扩展管理里解绑）。
  // 内置「视频嗅探下载」不在此列表——由上方「视频嗅探」开关单独控制。
  type EditAccountExtItem = {
    id: string;
    name: string;
    checked: boolean;
    locked: boolean;
    icon?: string;
  };
  const [editAccountExts, setEditAccountExts] = useState<EditAccountExtItem[]>(
    [],
  );
  const [editExtsLoading, setEditExtsLoading] = useState(false);
  // ===== 编辑账号：📥 数据迁移与备份（本机浏览器数据导入 + 全量 Cookie 云端上传/拉取） =====
  type ImportDirCandidate = {
    label: string;
    path: string;
    has_default: boolean;
    has_data: boolean;
  };
  const [editImportDirs, setEditImportDirs] = useState<ImportDirCandidate[]>(
    [],
  );
  const [editImportDirSel, setEditImportDirSel] = useState("");
  const [editImportCustom, setEditImportCustom] = useState(false);
  const [editImportBookmarks, setEditImportBookmarks] = useState(true);
  const [editImportPasswords, setEditImportPasswords] = useState(true);
  const [editImportCookies, setEditImportCookies] = useState(true);
  const [editImporting, setEditImporting] = useState(false);
  const [editImportMsg, setEditImportMsg] = useState("");
  // 全量 Cookie 云备份（手动上传服务器 / 从服务器拉取导入本地）
  const [fullCookieBusy, setFullCookieBusy] = useState<"" | "up" | "down">("");
  const [fullCookieMsg, setFullCookieMsg] = useState("");
  // 「📥 数据迁移与备份」折叠开关（默认收起，点标题展开）
  const [editImportFolded, setEditImportFolded] = useState(true);
  // 「👑 母账号」信息折叠开关（默认收起；子账号才显示此块，点标题展开）
  const [editParentFolded, setEditParentFolded] = useState(true);
  // ===== 编辑账号：📱 扫码到手机（登录账号/密码二维码内联展开 + 2FA/短信自动刷新） =====
  // 折叠开关（默认收起）
  const [editQrFolded, setEditQrFolded] = useState(true);
  // 2026-12-10 折叠改造（默认收起，点标题展开）：启动网址/功能开关/浏览器扩展/安全信息/📇Google资料
  const [editStartUrlsFolded, setEditStartUrlsFolded] = useState(true);
  const [editTogglesFolded, setEditTogglesFolded] = useState(true);
  const [editExtsFolded, setEditExtsFolded] = useState(true);
  const [editSecurityFolded, setEditSecurityFolded] = useState(true);
  // 二维码区展开开关（null = 收起；2026-11-29 改内联展示，不再用弹窗；
  // 账号+密码合并出码，URL 直接在 img src 里拼，无需单独 state）
  const [qrField, setQrField] = useState<{
    label: string;
    text: string;
  } | null>(null);
  // 2FA 验证码（编辑弹窗内自动刷新）
  const [qr2fa, setQr2fa] = useState<{ code: string; error: string }>({
    code: "",
    error: "",
  });
  // Google Authenticator 倒计时（30 秒 TOTP 周期内剩余秒数）
  const [totpCountdown, setTotpCountdown] = useState(0);
  // 短信验证码（展开扫码区时自动获取一次；time = 服务端短信接收时间）
  const [qrSms, setQrSms] = useState<{
    code: string;
    error: string;
    time: string;
  }>({ code: "", error: "", time: "" });
  const [qrSmsLoading, setQrSmsLoading] = useState(false);

  // 2FA 出码逻辑（提成回调：刷新倒计时 tick 在 10 秒周期边界时也会调用）
  const refresh2fa = useCallback(async () => {
    const safeLink = editDetail?.safe_link || editAccount?.safe_link || "";
    if (!safeLink) return;
    try {
      const secret = extractSecretFromUrl(safeLink);
      if (secret) {
        const code = await generateTOTP(secret);
        setQr2fa({ code, error: "" });
        return;
      }
      // 无 secret 的完整链接：直接 fetch 取 6 位数字
      const res = await fetch(safeLink);
      const text = await res.text();
      const match = text.match(/\b\d{6}\b/);
      setQr2fa(
        match
          ? { code: match[0], error: "" }
          : { code: "", error: "未取到验证码" },
      );
    } catch {
      setQr2fa({ code: "", error: "获取失败" });
    }
  }, [editAccount, editDetail]);

  // 拉短信验证码（bind_phone 兼容纯手机号与完整链接，normalize_sms_url 归一化）
  const fetchQrSms = useCallback(async () => {
    if (!editAccount) return;
    const rawSms = editDetail?.bind_phone || editAccount.bind_phone || "";
    if (!rawSms.trim()) {
      setQrSms({ code: "", error: "未配置短信链接", time: "" });
      return;
    }
    setQrSmsLoading(true);
    try {
      const res = await fetch(normalize_sms_url(rawSms));
      const text = await res.text();
      let code = "";
      let time = "";
      try {
        const json = JSON.parse(text);
        code = json.code || "";
        time = json.time || "";
      } catch {
        const match = text.match(/\b\d{4,8}\b/);
        if (match) code = match[0];
        // HTML 大字页兜底：meta 行「2026-11-29 15:48:03 · 边军政 · 来自 xxx」取时间
        const t = text.match(/(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})/);
        if (t) time = t[1];
      }
      // 服务端无码时 code 可能是「暂无」占位文本，不算验证码
      if (code && !/^\d{4,8}$/.test(code)) code = "";
      setQrSms(
        code
          ? { code, error: "", time }
          : { code: "", error: "未取到验证码", time: "" },
      );
    } catch {
      setQrSms({ code: "", error: "获取失败", time: "" });
    } finally {
      setQrSmsLoading(false);
    }
  }, [editAccount, editDetail]);

  // 展开扫码区：立即出 2FA 码 + 立即拉一次短信验证码
  useEffect(() => {
    if (editQrFolded || !editAccount) return;
    refresh2fa();
    void fetchQrSms();
  }, [editQrFolded, editAccount, refresh2fa, fetchQrSms]);

  // 刷新倒计时：10 秒周期剩余秒数，每秒跳一次。
  // 周期边界（剩余秒数从 1 → 10 跳变）同时刷新 2FA + 短信验证码。
  useEffect(() => {
    if (editQrFolded || !editAccount) return;
    let lastRemain = 0;
    const tick = () => {
      const remain = 10 - (Math.floor(Date.now() / 1000) % 10);
      setTotpCountdown(remain);
      // 从 1 → 10 的跳变即新周期开始，2FA 与短信一起刷新
      if (lastRemain === 1 && remain === 10) {
        void refresh2fa();
        void fetchQrSms();
      }
      lastRemain = remain;
    };
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [editQrFolded, editAccount, refresh2fa, fetchQrSms]);
  // 探测本机常见浏览器默认数据目录（打开编辑弹窗时触发）
  const loadImportDirs = useCallback(async () => {
    try {
      const dirs = await invoke<ImportDirCandidate[]>(
        "bwbrowser_detect_import_dirs",
      );
      const list = dirs ?? [];
      setEditImportDirs(list);
      setEditImportDirSel((prev) => {
        if (prev) return prev;
        return list.find((d) => d.has_data)?.path ?? "";
      });
    } catch {
      setEditImportDirs([]);
    }
  }, []);
  // 手动选择数据来源目录（User Data 或 Default 层均可，Rust 侧自动归一化）
  const handlePickImportDir = useCallback(async () => {
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "选择浏览器数据目录（通常是 User Data，选到 Default 也可以）",
      });
      if (typeof picked === "string" && picked) {
        setEditImportDirSel(picked);
        setEditImportCustom(true);
      }
    } catch {
      // 用户取消，忽略
    }
  }, []);
  // 执行导入（添加式：书签按 URL 去重、密码按 网址+账号 去重，均不覆盖现有数据）
  const handleImportLocalData = useCallback(async () => {
    if (!editAccount) return;
    if (!editImportBookmarks && !editImportPasswords && !editImportCookies) {
      setEditImportMsg("❌ 请至少勾选「书签」「密码」或「Cookie」");
      return;
    }
    if (!editImportDirSel) {
      setEditImportMsg("❌ 请先选择数据来源目录");
      return;
    }
    setEditImporting(true);
    setEditImportMsg("");
    try {
      const r = await invoke<{
        bookmarks?: {
          found: boolean;
          added: number;
          skipped: number;
          source?: string;
          source_urls?: number;
        };
        passwords?: { found: boolean; imported: number; skipped: number };
        cookies?: { found: boolean; imported: number; skipped: number };
      }>("bwbrowser_import_local_browser_data", {
        accountId: editAccount.id,
        accountName: editAccount.account_name ?? "",
        sourceDir: editImportDirSel,
        importBookmarks: editImportBookmarks,
        importPasswords: editImportPasswords,
        importCookies: editImportCookies,
      });
      const parts: string[] = [];
      if (r.bookmarks) {
        parts.push(
          r.bookmarks.found
            ? `书签：新增 ${r.bookmarks.added} 条（重复跳过 ${r.bookmarks.skipped} 条${
                r.bookmarks.source
                  ? `；源 ${r.bookmarks.source} 共 ${r.bookmarks.source_urls ?? 0} 条`
                  : ""
              }）`
            : "书签：来源目录未找到书签数据（Bookmarks / AccountBookmarks）",
        );
      }
      if (r.passwords) {
        parts.push(
          r.passwords.found
            ? `密码：导入 ${r.passwords.imported} 条（已存在跳过 ${r.passwords.skipped} 条）`
            : "密码：来源目录未找到 Login Data 数据",
        );
      }
      if (r.cookies) {
        parts.push(
          r.cookies.found
            ? `Cookie：导入 ${r.cookies.imported} 条（解密失败/空值跳过 ${r.cookies.skipped} 条）`
            : "Cookie：来源目录未找到 Cookies 数据库",
        );
      }
      setEditImportMsg(`✅ ${parts.join("；")}`);
    } catch (e) {
      setEditImportMsg(
        `❌ 导入失败: ${e instanceof Error ? e.message : String(e)}`,
      );
    } finally {
      setEditImporting(false);
    }
  }, [
    editAccount,
    editImportBookmarks,
    editImportPasswords,
    editImportCookies,
    editImportDirSel,
  ]);
  // 全量 Cookie：手动上传服务器（导出该账号本地全量 Cookie → 云端保存）
  const handleFullCookieUpload = useCallback(async () => {
    if (!editAccount) return;
    setFullCookieBusy("up");
    setFullCookieMsg("");
    try {
      const r = await invoke<{
        uploaded: boolean;
        count?: number;
        bytes?: number;
        message?: string;
      }>("bwbrowser_upload_full_cookies", {
        accountId: editAccount.id,
        accountName: editAccount.account_name ?? "",
      });
      if (r.uploaded) {
        setFullCookieMsg(
          `✅ 已上传 ${r.count ?? 0} 条 Cookie（${((r.bytes ?? 0) / 1024).toFixed(1)} KB）到服务器`,
        );
      } else {
        setFullCookieMsg(`ℹ️ ${r.message ?? "没有可上传的内容"}`);
      }
    } catch (e) {
      setFullCookieMsg(
        `❌ 上传失败: ${e instanceof Error ? e.message : String(e)}`,
      );
    } finally {
      setFullCookieBusy("");
    }
  }, [editAccount]);
  // 全量 Cookie：从服务器拉取并 Merge 注入本地该账号 Cookies 库
  const handleFullCookieDownload = useCallback(async () => {
    if (!editAccount) return;
    setFullCookieBusy("down");
    setFullCookieMsg("");
    try {
      const r = await invoke<{
        downloaded: boolean;
        imported?: number;
        added?: number;
        message?: string;
      }>("bwbrowser_download_full_cookies", {
        accountId: editAccount.id,
        accountName: editAccount.account_name ?? "",
      });
      if (r.downloaded) {
        setFullCookieMsg(
          `✅ 已从服务器拉取并注入 ${r.imported ?? 0} 条 Cookie（新增/更新 ${r.added ?? 0} 条）`,
        );
      } else {
        setFullCookieMsg(`ℹ️ ${r.message ?? "云端没有该账号的备份"}`);
      }
    } catch (e) {
      setFullCookieMsg(
        `❌ 拉取失败: ${e instanceof Error ? e.message : String(e)}`,
      );
    } finally {
      setFullCookieBusy("");
    }
  }, [editAccount]);
  // 拉扩展库 + 绑定关系，算出该账号当前生效的扩展勾选态。
  const loadEditAccountExts = useCallback(
    async (accountId: number, ownerId: number) => {
      setEditExtsLoading(true);
      try {
        const [exts, assignments] = await Promise.all([
          invoke<
            {
              id: string;
              name: string;
              file_name?: string | null;
            }[]
          >("list_extensions"),
          invoke<
            {
              extension_id: string;
              user_id: number;
              account_ids?: number[] | null;
              vps_login?: boolean | null;
            }[]
          >("list_extension_user_assignments"),
        ]);
        const acctBound = new Set<string>();
        const ownerGlobal = new Set<string>();
        for (const a of assignments ?? []) {
          if (Array.isArray(a.account_ids)) {
            if (a.account_ids.includes(accountId)) {
              acctBound.add(a.extension_id);
            }
          } else if (ownerId > 0 && a.user_id === ownerId) {
            ownerGlobal.add(a.extension_id);
          }
        }
        setEditAccountExts(
          await Promise.all(
            (exts ?? [])
              // 视频嗅探由上方开关单独控制（跟随 Cookie 来源清单自动绑定），
              // 不在扩展勾选区出现——按名字和 file_name 双保险过滤，防改名绕过
              .filter(
                (e) =>
                  e.name !== "视频嗅探下载" && e.file_name !== "video-sniffer",
              )
              .map(async (e) => {
                let icon: string | undefined;
                try {
                  icon =
                    (await invoke<string | null>("get_extension_icon", {
                      extensionId: e.id,
                    })) ?? undefined;
                } catch {
                  // 扩展可能没有图标，非致命
                }
                return {
                  id: e.id,
                  name: e.name,
                  checked: acctBound.has(e.id) || ownerGlobal.has(e.id),
                  locked: !acctBound.has(e.id) && ownerGlobal.has(e.id),
                  icon,
                };
              }),
          ),
        );
      } catch {
        setEditAccountExts([]);
      } finally {
        setEditExtsLoading(false);
      }
    },
    [],
  );
  // ===== 子账号设置弹窗（独立静态编辑框，服务端分页懒加载，仅管理员）=====
  const [childDialogOpen, setChildDialogOpen] = useState(false);
  const [childAccount, setChildAccount] = useState<BwbrowserAccount | null>(
    null,
  );
  // 勾选中的子账号 id（跨页保留）
  const [childChildIds, setChildChildIds] = useState<number[]>([]);
  // 当前页候选账号（服务端分页：child_parent_filter 过滤 + keyword + page）
  const [childPageAccounts, setChildPageAccounts] = useState<
    BwbrowserAccount[]
  >([]);
  const [childTotal, setChildTotal] = useState(0);
  // 已挂到当前主账号下的子账号（打开弹窗时一次拉取，顶部展示 + 勾选初始化）
  const [childExisting, setChildExisting] = useState<BwbrowserAccount[]>([]);
  const [childQuery, setChildQuery] = useState("");
  const [childLoading, setChildLoading] = useState(false);
  const [childSaving, setChildSaving] = useState(false);
  const [childPage, setChildPage] = useState(1);
  const CHILD_PAGE_SIZE = 10;
  // 启动网址（存 tiktok_accounts.start_urls，JSON {"include_platform":bool,"urls":[...]}）
  const [editStartUrls, setEditStartUrls] = useState<{
    includePlatform: boolean;
    urls: string[];
  }>({ includePlatform: true, urls: [] });
  const [editStartUrlInput, setEditStartUrlInput] = useState("");
  const [editPerms, setEditPerms] = useState<{
    canViewPassword: boolean;
    canView2FA: boolean;
    canViewSMS: boolean;
    canEditAll: boolean;
  }>({
    canViewPassword: false,
    canView2FA: false,
    canViewSMS: false,
    canEditAll: false,
  });
  // 可派生平台清单（2026-12-13）：platform_config 中带 derive_from 的条目，
  // { code: { name, derive_from, icon? } }；编辑弹窗按母平台过滤渲染勾选区。
  // 组件级缓存：首次打开弹窗拉取，之后复用（后台加新平台需重启客户端刷新）
  const [derivedPlatformMap, setDerivedPlatformMap] = useState<Record<
    string,
    { name: string; derive_from: string; icon?: string }
  > | null>(null);
  useEffect(() => {
    if (!editDialogOpen || derivedPlatformMap) return;
    let cancelled = false;
    invoke<
      Record<string, { name: string; derive_from: string; icon?: string }>
    >("bwbrowser_derived_platforms")
      .then((entries) => {
        if (!cancelled && entries && Object.keys(entries).length > 0) {
          setDerivedPlatformMap(entries);
        }
      })
      .catch((e) => {
        console.warn("拉取可派生平台清单失败:", e);
      });
    return () => {
      cancelled = true;
    };
  }, [editDialogOpen, derivedPlatformMap]);

  // Cookie 管理弹窗
  const [cookieViewOpen, setCookieViewOpen] = useState(false);
  const [cookieViewAccount, setCookieViewAccount] =
    useState<BwbrowserAccount | null>(null);
  const [cookieViewLoading, setCookieViewLoading] = useState(false);
  const [cookieViewData, setCookieViewData] = useState<any>(null);
  // 共享 Cookie 登记走「共享Cookie」开关（保存时随主保存提交），不再有独立上传按钮

  // 2FA / 短信验证码状态
  const [twoFACodes, setTwoFACodes] = useState<
    Record<number, { code: string; loading: boolean; time: number }>
  >({});
  const [smsCodes, setSmsCodes] = useState<
    Record<
      number,
      {
        code: string;
        loading: boolean;
        time: number;
        smsTime?: string;
      }
    >
  >({});

  // 订阅代理事件（hook 内部维持云端代理缓存与监听；VPS 菜单移除后不再取 storedProxies）
  useProxyEvents();

  const handleRefresh = useCallback(async () => {
    setIsRefreshing(true);
    try {
      // 播放量增量列随刷新同步更新（列隐藏时跳过）
      if (columnVisibility.views_increment) {
        void fetchViewsIncrement(viewsMode);
      }
      await Promise.all([refresh(), refreshSummary()]);
    } catch (e) {
      console.error(e);
    } finally {
      setIsRefreshing(false);
    }
  }, [
    refresh,
    refreshSummary,
    columnVisibility.views_increment,
    fetchViewsIncrement,
    viewsMode,
  ]);

  const [addDialogOpen, setAddDialogOpen] = useState(false);
  const [addSaving, setAddSaving] = useState(false);
  const [addForm, setAddForm] = useState({
    phone_id: "",
    account_name: "",
    platform: "youtube",
    login_account: "",
    login_password: "",
    bind_phone: "",
    safe_link: "",
    backup_email: "",
    owner_id: 0,
    remark: "",
    tags: [] as string[],
    tagInput: "",
  });

  const handleAddAccount = useCallback(() => {
    setAddForm({
      phone_id: "",
      account_name: "",
      platform: "youtube",
      login_account: "",
      login_password: "",
      bind_phone: "",
      safe_link: "",
      backup_email: "",
      owner_id: 0,
      remark: "",
      tags: [],
      tagInput: "",
    });
    setAddDialogOpen(true);
  }, []);

  const handleSaveNewAccount = useCallback(async () => {
    if (!addForm.account_name.trim()) {
      showErrorToast("账号名称不能为空");
      return;
    }
    setAddSaving(true);
    try {
      await invoke("bwbrowser_create_account", {
        phoneId: addForm.phone_id.trim() || null,
        accountName: addForm.account_name.trim(),
        platform: addForm.platform || null,
        loginAccount: addForm.login_account.trim() || null,
        loginPassword: addForm.login_password || null,
        bindPhone: addForm.bind_phone.trim() || null,
        safeLink: addForm.safe_link.trim() || null,
        backupEmail: addForm.backup_email.trim() || null,
        ownerId: addForm.owner_id || null,
        remark: addForm.remark || null,
        tags: addForm.tags.join(",") || null,
      });
      showSuccessToast("账号创建成功");
      setAddDialogOpen(false);
      void refresh();
    } catch (e) {
      showErrorToast(`创建失败: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setAddSaving(false);
    }
  }, [addForm, refresh]);

  const handlePageChange = useCallback(
    (page: number) => {
      void fetchPage(page, pageSize);
    },
    [fetchPage, pageSize],
  );

  const handleSearchChange = useCallback(
    (e: React.ChangeEvent<HTMLInputElement>) => {
      setKeyword(e.target.value);
    },
    [setKeyword],
  );

  const handlePlatformChange = useCallback(
    (platform: string) => {
      setPlatformFilter(platform === platformFilter ? "all" : platform);
    },
    [setPlatformFilter, platformFilter],
  );

  const handleOwnerChange = useCallback(
    (ownerId: number | null) => {
      setOwnerFilter(ownerFilter === ownerId ? null : ownerId);
    },
    [setOwnerFilter, ownerFilter],
  );

  // 筛选栏设置：切换某 tab 的显示/隐藏（写入本地）。隐藏当前正选中的项时，重置该组筛选。
  const toggleFilterHidden = useCallback(
    (group: "sectors" | "owners" | "platforms", value: string) => {
      if (group === "owners") {
        const id = Number(value);
        const has = filterHidden.owners.includes(id);
        updateFilterHidden({
          owners: has
            ? filterHidden.owners.filter((x) => x !== id)
            : [...filterHidden.owners, id],
        });
        if (!has && ownerFilter === id) setOwnerFilter(null);
        return;
      }
      const list =
        group === "sectors" ? filterHidden.sectors : filterHidden.platforms;
      const has = list.includes(value);
      const next = has ? list.filter((x) => x !== value) : [...list, value];
      updateFilterHidden({ [group]: next });
      if (!has) {
        if (group === "sectors" && sectorFilter === value)
          setSectorFilter(null);
        if (group === "platforms" && platformFilter === value)
          setPlatformFilter("all");
      }
    },
    [
      filterHidden,
      updateFilterHidden,
      ownerFilter,
      sectorFilter,
      platformFilter,
      setOwnerFilter,
      setPlatformFilter,
    ],
  );

  // 刷新 2FA 验证码
  const handleRefresh2FA = useCallback(
    async (accountId: number) => {
      const account = accounts.find((a) => a.id === accountId);
      if (!account?.safe_link) {
        showErrorToast("该账号未配置 2FA 链接");
        return;
      }
      setTwoFACodes((prev) => ({
        ...prev,
        [accountId]: { code: "", loading: true, time: Date.now() },
      }));
      try {
        // 优先检查 URL 是否包含 secret 参数（本地 TOTP 生成）
        const secret = extractSecretFromUrl(account.safe_link);
        if (secret) {
          const code = await generateTOTP(secret);
          setTwoFACodes((prev) => ({
            ...prev,
            [accountId]: { code, loading: false, time: Date.now() },
          }));
          return;
        }
        // 回退到远程 fetch
        const res = await fetch(account.safe_link, {
          method: "GET",
          headers: { "Content-Type": "application/json" },
        });
        const text = await res.text();
        let code = "";
        try {
          const json = JSON.parse(text);
          code =
            json.code ||
            json.data?.code ||
            json.data ||
            json.totp ||
            json.otp ||
            "";
        } catch {
          const match = text.match(/\b\d{6}\b/);
          if (match) code = match[0];
        }
        if (code) {
          setTwoFACodes((prev) => ({
            ...prev,
            [accountId]: { code, loading: false, time: Date.now() },
          }));
        } else {
          setTwoFACodes((prev) => ({
            ...prev,
            [accountId]: { code: "", loading: false, time: Date.now() },
          }));
          showErrorToast("未获取到 2FA 验证码");
        }
      } catch (e) {
        setTwoFACodes((prev) => ({
          ...prev,
          [accountId]: { code: "", loading: false, time: Date.now() },
        }));
        showErrorToast(
          `获取 2FA 失败: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
    },
    [accounts],
  );

  // 刷新短信验证码（bind_phone 兼容纯手机号与完整链接）
  const handleRefreshSms = useCallback(
    async (accountId: number) => {
      const account = accounts.find((a) => a.id === accountId);
      if (!account?.bind_phone?.trim()) {
        showErrorToast("该账号未配置短信验证链接");
        return;
      }
      setSmsCodes((prev) => ({
        ...prev,
        [accountId]: { code: "", loading: true, time: Date.now(), smsTime: "" },
      }));
      try {
        const res = await fetch(normalize_sms_url(account.bind_phone), {
          method: "GET",
          headers: { "Content-Type": "application/json" },
        });
        const text = await res.text();
        let code = "";
        let smsTime = "";
        try {
          const json = JSON.parse(text);
          code =
            json.code ||
            json.data?.code ||
            json.data ||
            json.sms_code ||
            json.msg_code ||
            "";
          smsTime = json.time || "";
        } catch {
          const match = text.match(/\b\d{4,8}\b/);
          if (match) code = match[0];
          // HTML 大字页兜底：meta 行取短信接收时间
          const t = text.match(/(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2})/);
          if (t) smsTime = t[1];
        }
        // 服务端无码时可能返回「暂无」占位文本，不算验证码
        if (code && !/^\d{4,8}$/.test(code)) code = "";
        if (code) {
          setSmsCodes((prev) => ({
            ...prev,
            [accountId]: {
              code,
              loading: false,
              time: Date.now(),
              smsTime,
            },
          }));
        } else {
          setSmsCodes((prev) => ({
            ...prev,
            [accountId]: {
              code: "",
              loading: false,
              time: Date.now(),
              smsTime: "",
            },
          }));
          showErrorToast("未获取到短信验证码");
        }
      } catch (e) {
        setSmsCodes((prev) => ({
          ...prev,
          [accountId]: {
            code: "",
            loading: false,
            time: Date.now(),
            smsTime: "",
          },
        }));
        showErrorToast(
          `获取短信验证码失败: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
    },
    [accounts],
  );

  // 打开环境编辑弹窗
  const handleOpenEnvDialog = useCallback(
    async (account: BwbrowserAccount) => {
      setEnvDialogAccount(account);
      setSelectedEnvUuid(account.env_uuid ?? null);
      setEnvDialogOpen(true);
      setEnvLoading(true);
      try {
        const envs = await invoke<
          { env_uuid: string; name: string; browser_type: string }[]
        >("bwbrowser_list_envs", {
          // 环境按账号自己的公司查，页面公司筛选为空（超管默认查自己公司）时不至于查错
          companyId: account.company_id ?? selectedCompanyId ?? null,
        });
        setCloudEnvs(envs || []);
      } catch (e) {
        showErrorToast(
          `加载环境列表失败: ${e instanceof Error ? e.message : String(e)}`,
        );
        setCloudEnvs([]);
      } finally {
        setEnvLoading(false);
      }
    },
    [selectedCompanyId],
  );

  // 保存环境绑定
  const handleSaveEnvBinding = useCallback(async () => {
    if (!envDialogAccount) return;
    setCodeSaving(true);
    try {
      await invoke("bwbrowser_update_account_env", {
        accountId: envDialogAccount.id,
        envUuid: selectedEnvUuid,
      });
      showSuccessToast("环境绑定已保存");
      setEnvDialogOpen(false);
      void refresh();
    } catch (e) {
      showErrorToast(`保存失败: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setCodeSaving(false);
    }
  }, [envDialogAccount, selectedEnvUuid, refresh]);

  // 环境列下拉：编辑该账号已绑定的环境
  const handleEditBoundEnv = useCallback(async (account: BwbrowserAccount) => {
    const envUuid = account.env_uuid;
    if (!envUuid) return;
    try {
      // 按 uuid 直查环境（服务端不按公司过滤）。拉列表遍历会因公司过滤偏差
      // 误报"未找到该环境"——绑定关系本身就是 uuid，不存在列表匹配问题。
      const env = await invoke<
        Omit<BwbrowserEnvironment, "id" | "is_cloud_managed">
      >("bwbrowser_get_env", { envUuid });
      const target: BwbrowserEnvironment = {
        ...env,
        id: `bwbrowser_env_${envUuid}`,
        is_cloud_managed: true,
      };
      setBoundEnvTarget(target);
      setBoundEnvFormOpen(true);
    } catch (e) {
      showErrorToast(
        `加载环境失败: ${e instanceof Error ? e.message : String(e)}`,
      );
    }
  }, []);

  // 环境列下拉：删除该账号已绑定的环境，并解绑该账号
  const handleDeleteBoundEnv = useCallback(
    async (account: BwbrowserAccount) => {
      const envUuid = account.env_uuid;
      if (!envUuid) return;
      if (
        !(await confirmDialog(
          `确定删除环境「${envUuid}」吗？绑定该环境的账号会被解绑。`,
          { kind: "danger" },
        ))
      ) {
        return;
      }
      try {
        await invoke("bwbrowser_delete_env", { envUuid });
      } catch (e) {
        showErrorToast(
          `删除环境失败: ${e instanceof Error ? e.message : String(e)}`,
        );
        return;
      }
      try {
        await invoke("bwbrowser_update_account_env", {
          accountId: account.id,
          envUuid: null,
        });
        showSuccessToast("环境已删除并解绑");
      } catch (e) {
        showErrorToast(
          `环境已删除，但解绑失败: ${e instanceof Error ? e.message : String(e)}`,
        );
      }
      void refresh();
    },
    [refresh],
  );

  // 打开 2FA/短信编辑弹窗
  const _handleOpenCodeEdit = useCallback((account: BwbrowserAccount) => {
    setCodeEditAccount(account);
    setEditSafeLink(account.safe_link ?? "");
    setEditBindPhone(account.bind_phone ?? "");
    setCodeEditOpen(true);
  }, []);

  // 打开编辑账号对话框
  const handleOpenEdit = useCallback(
    async (account: BwbrowserAccount) => {
      setEditAccount(account);
      setEditDetail(null);
      setEditLoading(true);
      setEditDialogOpen(true);
      // 重置扫码区状态：内联二维码收起、验证码清空（自动拉取由展开 effect 处理）
      setQrField(null);
      setQrSms({ code: "", error: "", time: "" });
      setQr2fa({ code: "", error: "" });
      // 重置导入状态并探测本机浏览器默认数据目录
      setEditImportMsg("");
      setEditImportCustom(false);
      void loadImportDirs();
      setShowEditPassword(false);
      setEditForm({
        account_name: account.account_name ?? "",
        login_account: account.login_account ?? "",
        login_password: "",
        platform: account.platform ?? "",
        remark: account.remark ?? "",
        tags:
          account.tags_list ??
          (account.tags
            ? account.tags
                .split(",")
                .map((t) => t.trim())
                .filter(Boolean)
            : []),
        tagInput: "",
        category: account.category ?? "",
        pure_username: account.pure_username ?? "",
        device_id: account.device_id ?? account.phone_id ?? "",
        bind_phone: account.bind_phone ?? "",
        balance:
          account.balance !== undefined && account.balance !== null
            ? String(account.balance)
            : "",
        safe_link: account.safe_link ?? "",
        backup_email: account.backup_email ?? "",
        // 绑定邮箱/邮箱密码：列表接口不下发，先空串占位，detail 回来后回填
        bind_email:
          (account as BwbrowserAccount & { bind_email?: string }).bind_email ??
          "",
        email_password: "",
        // Google 备用验证码：列表不下发，先空串占位，detail 回来后回填
        google_backup_codes: "",
        // Google 账号资料扩展字段：同上，detail 回填
        aux_email: "",
        contact_email: "",
        aux_phone: "",
        twostep_phone: "",
        passkey_keys: "",
        realname_name: "",
        idcard_no: "",
        adsense_email:
          (account as BwbrowserAccount & { adsense_email?: string })
            .adsense_email ?? "",
        adsense_pub_id:
          (account as BwbrowserAccount & { adsense_pub_id?: string })
            .adsense_pub_id ?? "",
        paypal_email: account.paypal_email ?? "",
        channel_id:
          (account as BwbrowserAccount & { channel_id?: string }).channel_id ??
          "",
        owner_id: account.owner_id ?? 0,
        gpu_acceleration: account.gpu_acceleration ?? false,
        // 派生平台：列表接口已下发（derived_platforms TEXT），拆数组回填
        derived_platforms: (account.derived_platforms ?? "")
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean),
        video_sniffer: false,
        cookie_source: false,
        password_manager: false,
        bookmark_sync: false,
        shared_cookie: false,
      });
      setEditGoogleCodesUsed([]);
      setEditStartUrls(parseAccountStartUrls(account.start_urls));
      setEditStartUrlInput("");

      // 获取权限
      try {
        const perms = await invoke<{
          allow_view_password: boolean;
          allow_2fa: boolean;
          allow_sms_management: boolean;
          is_manager: boolean;
          is_super_admin: boolean;
        }>("bwbrowser_get_permissions");
        const canEdit = perms.is_manager || perms.is_super_admin;
        setEditPerms({
          canViewPassword: perms.allow_view_password,
          canView2FA: perms.allow_2fa,
          canViewSMS: perms.allow_sms_management,
          canEditAll: canEdit,
        });
      } catch (e) {
        console.error("获取权限失败:", e);
        // 降级：使用 list 返回的权限
        setEditPerms({
          canViewPassword: canViewPassword,
          canView2FA: isManager || isSuperAdmin,
          canViewSMS: isManager || isSuperAdmin,
          canEditAll: isManager || isSuperAdmin,
        });
      }

      // 加载账号详情
      try {
        const detail = await invoke<BwbrowserAccount>(
          "bwbrowser_get_account_detail",
          {
            accountId: account.id,
          },
        );
        setEditDetail(detail);
        const tags =
          detail.tags_list ??
          (detail.tags
            ? detail.tags
                .split(",")
                .map((t) => t.trim())
                .filter(Boolean)
            : []);
        // Google 备用验证码（2026-12-08）：存储串解析 → textarea 每行「8086 8007」+ 已用序号回填
        const gCodes = parseGoogleBackupCodes(detail.google_backup_codes ?? "");
        setEditGoogleCodesUsed(
          parseGoogleBackupUsed(detail.google_backup_codes_used, gCodes.length),
        );
        setEditForm((prev) => ({
          ...prev,
          account_name: detail.account_name ?? prev.account_name,
          login_account: detail.login_account ?? prev.login_account,
          login_password: detail.login_password ?? "",
          remark: detail.remark ?? prev.remark,
          tags,
          category: detail.category ?? prev.category,
          pure_username: detail.pure_username ?? prev.pure_username,
          device_id: detail.device_id ?? detail.phone_id ?? prev.device_id,
          bind_phone: detail.bind_phone ?? prev.bind_phone,
          safe_link: detail.safe_link ?? prev.safe_link,
          backup_email: detail.backup_email ?? prev.backup_email,
          // 绑定邮箱/邮箱密码：detail 接口整行下发（SELECT a.*），此处回填
          bind_email: detail.bind_email ?? prev.bind_email,
          email_password: detail.email_password ?? prev.email_password,
          // Google 备用验证码（2026-12-08）：每行一个格式化码回填 textarea
          google_backup_codes: gCodes.map(formatGoogleBackupCode).join("\n"),
          // Google 账号资料扩展字段（2026-12-08）：detail 整行下发，此处回填
          aux_email: detail.aux_email ?? prev.aux_email,
          contact_email: detail.contact_email ?? prev.contact_email,
          aux_phone: detail.aux_phone ?? prev.aux_phone,
          twostep_phone: detail.twostep_phone ?? prev.twostep_phone,
          passkey_keys: detail.passkey_keys ?? prev.passkey_keys,
          realname_name: detail.realname_name ?? prev.realname_name,
          idcard_no: detail.idcard_no ?? prev.idcard_no,
          adsense_email: detail.adsense_email ?? prev.adsense_email,
          adsense_pub_id: detail.adsense_pub_id ?? prev.adsense_pub_id,
          paypal_email: detail.paypal_email ?? prev.paypal_email,
          balance:
            detail.balance !== undefined && detail.balance !== null
              ? String(detail.balance)
              : prev.balance,
          channel_id:
            (detail as BwbrowserAccount & { channel_id?: string }).channel_id ??
            prev.channel_id,
          owner_id: detail.owner_id ?? prev.owner_id,
          gpu_acceleration: detail.gpu_acceleration ?? prev.gpu_acceleration,
          // 派生平台：detail 整行下发（SELECT a.*），拆数组回填
          derived_platforms: (detail.derived_platforms ?? "")
            .split(",")
            .map((t) => t.trim())
            .filter(Boolean),
        }));
        setEditStartUrls(parseAccountStartUrls(detail.start_urls));
        // 账号级嗅探开关：云端名单里记的是「开启了嗅探的账号」，默认关闭
        try {
          const state = await invoke<{ accounts?: number[]; vps?: boolean }>(
            "get_video_sniffer_state",
          );
          const enabled = Array.isArray(state.accounts) ? state.accounts : [];
          setEditForm((prev) => ({
            ...prev,
            video_sniffer: enabled.includes(account.id),
          }));
        } catch {
          // 读取失败按默认（关闭）处理
        }
        // Cookie 来源账号开关：云端清单（作为下载 Cookie 来源）
        try {
          const cs = await invoke<{ accounts?: number[] }>(
            "get_cookie_source_accounts",
          );
          const list = Array.isArray(cs.accounts) ? cs.accounts : [];
          const csOn = list.includes(account.id);
          // 记录回填初值：保存时只在用户真的改动了开关才提交，避免「只编辑
          // 不改开关」也走归属校验报错（如管理员编辑他人账号原样保存）
          cookieSourceInitRef.current = csOn;
          setEditForm((prev) => ({
            ...prev,
            cookie_source: csOn,
          }));
        } catch {
          // 读取失败按默认（关闭）处理
        }
        // 密码管理工具（公司 KV 云端清单）
        try {
          const pm = await invoke<number[]>("get_password_manager_accounts");
          setEditForm((prev) => ({
            ...prev,
            password_manager: Array.isArray(pm) && pm.includes(account.id),
          }));
        } catch {
          // 读取失败按默认（关闭）处理
        }
        // 书签同步（公司 KV 云端清单）
        try {
          const bm = await invoke<number[]>("get_bookmark_sync_accounts");
          setEditForm((prev) => ({
            ...prev,
            bookmark_sync: Array.isArray(bm) && bm.includes(account.id),
          }));
        } catch {
          // 读取失败按默认（关闭）处理
        }
        // 共享Cookie（公司 KV 云端清单）
        try {
          const sc = await invoke<number[]>("get_shared_cookie_accounts");
          setEditForm((prev) => ({
            ...prev,
            shared_cookie: Array.isArray(sc) && sc.includes(account.id),
          }));
        } catch {
          // 读取失败按默认（关闭）处理
        }
        // 浏览器扩展勾选（账号维度绑定）：内置嗅探扩展不在此列（上方开关管）
        void loadEditAccountExts(
          account.id,
          detail.owner_id ?? account.owner_id ?? 0,
        );
      } catch (e) {
        console.error("获取账号详情失败:", e);
      } finally {
        setEditLoading(false);
      }
    },
    [
      isManager,
      isSuperAdmin,
      canViewPassword,
      loadEditAccountExts,
      loadImportDirs,
    ],
  );

  // 拉取子账号候选分页（服务端过滤：未挂主账号 OR 已挂到该主账号，排除主账号自身）
  const loadChildPage = useCallback(
    async (page: number, query: string, accountId: number) => {
      setChildLoading(true);
      try {
        const result = await invoke<{
          accounts: BwbrowserAccount[];
          total?: number;
        }>("bwbrowser_list_accounts", {
          page,
          pageSize: CHILD_PAGE_SIZE,
          platform: null,
          keyword: query.trim() || null,
          ownerId: null,
          companyId: selectedCompanyId ?? null,
          sortBy: null,
          sortOrder: null,
          childParentFilter: accountId,
          childParentOnly: null,
        });
        setChildPageAccounts(result.accounts ?? []);
        setChildTotal(result.total ?? 0);
      } catch {
        setChildPageAccounts([]);
        setChildTotal(0);
      } finally {
        setChildLoading(false);
      }
    },
    [selectedCompanyId],
  );

  // 打开子账号设置弹窗（懒加载 + 服务端分页：打开秒显第一页；已挂子账号单独并发拉取）
  const handleOpenChildDialog = useCallback(
    async (account: BwbrowserAccount) => {
      if (!(isManager || isSuperAdmin)) return;
      setChildAccount(account);
      setChildQuery("");
      setChildChildIds([]);
      setChildPageAccounts([]);
      setChildTotal(0);
      setChildExisting([]);
      setChildPage(1);
      setChildDialogOpen(true);
      // 并发：①候选第一页（秒显） ②已挂子账号全量（顶部展示 + 勾选初始化）
      void loadChildPage(1, "", account.id);
      try {
        const result = await invoke<{
          accounts: BwbrowserAccount[];
          total?: number;
        }>("bwbrowser_list_accounts", {
          page: 1,
          pageSize: 200,
          platform: null,
          keyword: null,
          ownerId: null,
          companyId: selectedCompanyId ?? null,
          sortBy: null,
          sortOrder: null,
          childParentFilter: null,
          childParentOnly: account.id,
        });
        const existing = result.accounts ?? [];
        // 多母：child_parent_only 由服务端精确返回「已挂到本主账号」的全部子账号（关系表，
        // 包含首母非本账号的跨母子账号）。注意子账号行可能 virtual_parent/首母 指向其他账号，
        // 因此不能再用 parent_id===account.id 过滤，直接采用服务端结果。
        setChildExisting(existing);
        setChildChildIds(existing.map((a) => a.id));
      } catch {
        setChildExisting([]);
        setChildChildIds([]);
      }
    },
    [isManager, isSuperAdmin, selectedCompanyId, loadChildPage],
  );

  // 搜索防抖（输入停顿 300ms 后按新关键词请求第一页）
  const childSearchTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const handleChildQueryChange = useCallback(
    (q: string) => {
      setChildQuery(q);
      if (!childAccount) return;
      if (childSearchTimer.current) clearTimeout(childSearchTimer.current);
      childSearchTimer.current = setTimeout(() => {
        setChildPage(1);
        void loadChildPage(1, q, childAccount.id);
      }, 300);
    },
    [childAccount, loadChildPage],
  );

  // 保存子账号关系（diff 基于打开时的服务端状态 childExisting：新增挂到本主账号、移除清空关系）
  const handleSaveChild = useCallback(async () => {
    if (!childAccount) return;
    setChildSaving(true);
    try {
      const prevChildIds = new Set(childExisting.map((a) => a.id));
      const nextChildIds = new Set(childChildIds);
      const toAdd = childChildIds.filter((id) => !prevChildIds.has(id));
      const toRemove = [...prevChildIds].filter((id) => !nextChildIds.has(id));
      let childErr: string | null = null;
      for (const childId of toAdd) {
        try {
          await invoke("bwbrowser_set_child_relation", {
            parentId: childAccount.id,
            childId,
            on: true,
          });
        } catch (e) {
          childErr = `账号 ${childId}: ${e instanceof Error ? e.message : String(e)}`;
        }
      }
      for (const childId of toRemove) {
        try {
          await invoke("bwbrowser_set_child_relation", {
            parentId: childAccount.id,
            childId,
            on: false,
          });
        } catch (e) {
          childErr = `账号 ${childId}: ${e instanceof Error ? e.message : String(e)}`;
        }
      }
      if (childErr) {
        showErrorToast(`部分子账号保存失败: ${childErr}`);
      } else {
        showSuccessToast("子账号已保存");
      }
      setChildDialogOpen(false);
      void refresh();
    } finally {
      setChildSaving(false);
    }
  }, [childAccount, childExisting, childChildIds, refresh]);

  // 启动浏览器时同时打开这些网址（对所有设备生效）
  const addEditStartUrl = useCallback(() => {
    const url = editStartUrlInput.trim();
    if (!url || editStartUrls.urls.includes(url)) {
      setEditStartUrlInput("");
      return;
    }
    setEditStartUrls((p) => ({ ...p, urls: [...p.urls, url] }));
    setEditStartUrlInput("");
  }, [editStartUrlInput, editStartUrls.urls]);

  // 保存 2FA/短信链接
  const handleSaveCodes = useCallback(async () => {
    if (!codeEditAccount) return;
    setCodeSaving(true);
    try {
      await invoke("bwbrowser_update_account_codes", {
        accountId: codeEditAccount.id,
        safeLink: editSafeLink.trim() || null,
        bindPhone: editBindPhone.trim() || null,
      });
      showSuccessToast("验证码链接已保存");
      setCodeEditOpen(false);
      void refresh();
    } catch (e) {
      showErrorToast(`保存失败: ${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setCodeSaving(false);
    }
  }, [codeEditAccount, editSafeLink, editBindPhone, refresh]);

  // 打开代理设置弹窗（单账号或批量多账号）
  const handleOpenProxyDialog = useCallback(
    async (targets: BwbrowserAccount[]) => {
      if (targets.length === 0) return;
      setProxyDialogTargets(targets);
      setProxySearchQuery("");
      setProxyPage(0);
      // 单账号时按 device_id 查映射表，弹窗里提示对应的 SRC-IP-CIDR 行
      setSrcIpRuleHint(
        targets.length === 1 ? computeSrcIpRuleHint(targets[0]) : null,
      );
      setSrcIpRulesOpen(false);
      // 先打开弹窗，再直接拉云端代理列表，避免弹窗被远程请求卡住
      setProxyDialogOpen(true);
      // 弹窗内节点浏览的公司初始跟随账号页当前公司（超管可在弹窗内再切换）
      setProxyNodeCompanyId(selectedCompanyId);
      setProxyDialogLoading(true);
      try {
        // 直接拉云端代理列表（数据以云端为准，不读本地缓存、不同步到本地）
        // 超级管理员切换公司时，使用当前选中的公司 ID 拉取对应公司的代理
        let proxies: StoredProxy[] = [];
        try {
          const cloud = await invoke<CloudProxyItem[]>(
            "bwbrowser_list_proxies",
            { companyId: selectedCompanyId ? selectedCompanyId : null },
          );
          proxies = (cloud ?? []).map((item) => ({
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
          setCloudProxyOptions(proxies);
        } catch (e) {
          console.warn("拉取云端代理列表失败:", e);
          setCloudProxyOptions([]);
        }

        // 并行拉节点使用统计（失败不影响弹窗，只是「使用」列显示为空）
        try {
          const usage = await invoke<CloudProxyUsageItem[]>(
            "bwbrowser_list_proxy_usage",
            { companyId: selectedCompanyId ? selectedCompanyId : null },
          );
          const map = new Map<string, CloudProxyUsageItem[]>();
          for (const u of usage ?? []) {
            const key = proxyNodeKey(u.proxy_node);
            if (!key) continue;
            const list = map.get(key);
            if (list) {
              list.push(u);
            } else {
              map.set(key, [u]);
            }
          }
          setProxyUsage(map);
        } catch (e) {
          console.warn("拉取节点使用统计失败:", e);
          setProxyUsage(new Map());
        }

        // 如果账号已有代理，自动选中（基于云端代理列表）；批量多账号时
        // 各自代理可能不同，不预选，由用户明确指定
        if (targets.length === 1 && targets[0].proxy_node) {
          const pn = targets[0].proxy_node;
          let existing: StoredProxy | undefined;
          // VLESS/Trojan: 按 URI 匹配
          if (pn.startsWith("vless://") || pn.startsWith("trojan://")) {
            existing = proxies.find((p) => p.proxy_settings.vless_uri === pn);
          } else {
            // HTTP/SOCKS5: 按 host:port 匹配（支持 type:host:port 和旧格式 host:port）
            const parts = pn.split(":");
            const hostIdx = ["http", "socks5"].includes(parts[0].toLowerCase())
              ? 1
              : 0;
            const host = parts[hostIdx];
            const port =
              parts.length >= hostIdx + 2
                ? parseInt(parts[hostIdx + 1], 10)
                : 0;
            existing = proxies.find(
              (p) =>
                p.proxy_settings.host === host &&
                p.proxy_settings.port === port,
            );
          }
          setSelectedProxyId(existing ? existing.id : null);
        } else {
          // 没有设置代理时，默认选中直连
          setSelectedProxyId("__direct__");
        }
      } finally {
        setProxyDialogLoading(false);
      }
    },
    [selectedCompanyId],
  );

  // 刷新云端代理列表（不重新打开弹窗）；companyIdOverride 供弹窗内切换节点公司时传新值
  const refreshCloudProxyList = useCallback(
    async (companyIdOverride?: number | null) => {
      const cid =
        companyIdOverride !== undefined
          ? companyIdOverride
          : proxyNodeCompanyId;
      setProxyDialogLoading(true);
      try {
        const cloud = await invoke<CloudProxyItem[]>("bwbrowser_list_proxies", {
          companyId: cid ? cid : null,
        });
        const proxies = (cloud ?? []).map((item) => ({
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
        setCloudProxyOptions(proxies);
        // 同步刷新「谁在用」统计（跟随节点公司，失败不影响列表）
        try {
          const usage = await invoke<CloudProxyUsageItem[]>(
            "bwbrowser_list_proxy_usage",
            { companyId: cid ? cid : null },
          );
          const map = new Map<string, CloudProxyUsageItem[]>();
          for (const u of usage ?? []) {
            const key = proxyNodeKey(u.proxy_node);
            if (!key) continue;
            const list = map.get(key);
            if (list) {
              list.push(u);
            } else {
              map.set(key, [u]);
            }
          }
          setProxyUsage(map);
        } catch (e) {
          console.warn("刷新节点使用统计失败:", e);
        }
      } catch (e) {
        console.warn("刷新云端代理列表失败:", e);
      } finally {
        setProxyDialogLoading(false);
      }
    },
    [proxyNodeCompanyId],
  );

  // 测试成功后把落地国家/城市/时区回传云端（云端节点列表的国家/城市列靠这个补全），
  // 并就地更新弹窗节点列表，国家徽标立即可见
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
        setCloudProxyOptions((prev) =>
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

  // 测试单个代理健康状态
  const testSingleProxy = useCallback(
    async (proxy: StoredProxy) => {
      setProxyCheckResults((prev) => {
        const next = new Map(prev);
        next.set(proxy.id, { checking: true, result: null, error: null });
        return next;
      });
      try {
        const result = await invoke<ProxyCheckResult>("check_proxy_validity", {
          proxyId: proxy.id,
          proxySettings: proxy.proxy_settings,
        });
        setProxyCheckResults((prev) => {
          const next = new Map(prev);
          next.set(proxy.id, { checking: false, result, error: null });
          return next;
        });
        // 探测到真实落地信息（IP/城市）后回传云端并就地更新列表
        if (result.is_valid) void syncProxyGeoToCloud(proxy, result);
        return result;
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setProxyCheckResults((prev) => {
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

  // 批量测试代理（并发控制）
  const batchTestProxies = useCallback(
    async (proxies: StoredProxy[]) => {
      if (proxies.length === 0) return;

      // 先全部标记为测试中
      setProxyCheckResults((prev) => {
        const next = new Map(prev);
        for (const p of proxies) {
          next.set(p.id, { checking: true, result: null, error: null });
        }
        return next;
      });

      // 并发控制：最多同时跑 BATCH_TEST_CONCURRENCY 个
      let index = 0;
      const results: Map<string, ProxyCheckResult | null> = new Map();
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
            results.set(proxy.id, result);
            // 探测到真实落地信息（IP/城市）后回传云端并就地更新列表
            if (result.is_valid) void syncProxyGeoToCloud(proxy, result);
            // 逐个更新 UI，显示进度
            setProxyCheckResults((prev) => {
              const next = new Map(prev);
              next.set(proxy.id, { checking: false, result, error: null });
              return next;
            });
          } catch (e) {
            const msg = e instanceof Error ? e.message : String(e);
            errors.set(proxy.id, msg);
            setProxyCheckResults((prev) => {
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
        companyId: proxyNodeCompanyId ?? null,
      });
      showSuccessToast("代理创建成功");
      // 创建成功后立即刷新列表
      await refreshCloudProxyList();
    },
    [refreshCloudProxyList, proxyNodeCompanyId],
  );

  // 批量导入节点：逐行解析并调用同一个 bwbrowser_sync_proxy 后端通道
  const handleBatchImportProxies = useCallback(async () => {
    const lines = batchProxyText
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
          companyId: proxyNodeCompanyId ?? null,
        });
        created++;
      } catch (e) {
        failed.push(`第${i + 1}行：${String(e)}`);
      }
    }
    setIsBatchImporting(false);
    await refreshCloudProxyList();
    if (failed.length === 0) {
      showSuccessToast(`批量导入完成，成功 ${created} 个节点`);
      setBatchProxyDialogOpen(false);
    } else {
      showErrorToast(`成功 ${created} 个，失败 ${failed.length} 个`, {
        description: failed.slice(0, 5).join("；"),
      });
      if (created > 0) setBatchProxyDialogOpen(false);
    }
  }, [batchProxyText, refreshCloudProxyList, proxyNodeCompanyId]);

  // 保存账号代理
  const handleSaveAccountProxy = useCallback(async () => {
    const targets = proxyDialogTargets;
    if (targets.length === 0) return;

    // 批量下发：逐个账号调用，统计成功/失败后汇总提示（服务端按账号解析
    // 时区/语言，无法合并为一次请求）
    let applyProxyNodeStr = "";
    const applyProxyNode = async (proxyNode: string) => {
      applyProxyNodeStr = proxyNode;
      setIsSavingProxy(true);
      let ok = 0;
      let geoPending = 0;
      let lastTimezone: string | undefined;
      let lastLanguage: string | undefined;
      const failed: string[] = [];
      try {
        for (const target of targets) {
          try {
            const result = (await invoke("bwbrowser_update_account_proxy", {
              accountId: target.id,
              accountName: target.account_name,
              proxyNode,
              // 账号所在公司（超管跨公司时服务端按此公司落库）
              companyId: selectedCompanyId ?? null,
            })) as BwbrowserUpdateProxyResult | null;
            ok += 1;
            // 就地更新当前列表行（2026-12-01）：设置代理后节点IP列立即生效，
            // 不依赖 refresh 重拉——筛选/时序可能让重拉数据与当前视图不一致
            patchAccountLocal(target.id, {
              proxy_node: proxyNode || undefined,
            });
            if (result?.geo_pending) {
              geoPending += 1;
              setGeoPendingIds((prev) => new Set(prev).add(target.id));
            }
            lastTimezone = result?.timezone;
            lastLanguage = result?.language;
          } catch (e) {
            failed.push(
              `${target.account_name || target.id}: ${
                e instanceof Error ? e.message : String(e)
              }`,
            );
          }
        }

        if (targets.length === 1) {
          // 单账号沿用原有的明细提示
          if (failed.length > 0) {
            showErrorToast(
              proxyNode
                ? `设置代理失败: ${failed[0]}`
                : `清除代理失败: ${failed[0]}`,
            );
          } else if (geoPending > 0) {
            showSuccessToast("代理设置成功（时区后台解析中，稍后自动更新）");
          } else if (lastTimezone) {
            showSuccessToast(
              `代理设置成功 | 时区: ${lastTimezone}${
                lastLanguage ? ` | 语言: ${lastLanguage}` : ""
              }`,
            );
          } else {
            showSuccessToast(
              proxyNode
                ? "代理设置成功（未获取到时区）"
                : "已清除代理，使用直连模式",
            );
          }
        } else {
          const action = proxyNode ? "设置代理" : "清除代理";
          if (failed.length === 0) {
            showSuccessToast(
              geoPending > 0
                ? `${action}完成：${ok} 个账号（${geoPending} 个时区后台解析中）`
                : `${action}完成：${ok} 个账号`,
            );
          } else {
            showErrorToast(
              `${action}：成功 ${ok} 个，失败 ${failed.length} 个 —— ${failed
                .slice(0, 3)
                .join("；")}${failed.length > 3 ? "…" : ""}`,
            );
          }
        }
        setProxyDialogOpen(false);
        void refresh();
        // 编辑账号弹窗开着时，同步其代理节点显示（单账号场景：直连=空串，其余=新节点串）
        if (proxyDialogTargets.length === 1) {
          const target = proxyDialogTargets[0];
          setEditDetail((prev) =>
            prev && prev.id === target.id
              ? {
                  ...prev,
                  proxy_node:
                    selectedProxyId === "__direct__" ? "" : applyProxyNodeStr,
                }
              : prev,
          );
        }
      } finally {
        setIsSavingProxy(false);
      }
    };

    // 直连模式：传空字符串清除代理
    if (selectedProxyId === "__direct__") {
      await applyProxyNode("");
      return;
    }

    if (!selectedProxyId) return;

    const proxy = cloudProxyOptions.find((p) => p.id === selectedProxyId);
    if (!proxy) return;

    const ps = proxy.proxy_settings;
    const proxyType = ps.proxy_type || "http";
    let proxyNode: string;
    if (proxyType === "vless" || proxyType === "trojan") {
      proxyNode = ps.vless_uri || "";
      if (!proxyNode) {
        showErrorToast("该代理缺少协议 URI，请在代理管理中重新编辑");
        return;
      }
    } else if (ps.username && ps.password) {
      proxyNode = `${proxyType}:${ps.host}:${ps.port}:${ps.username}:${ps.password}`;
    } else {
      proxyNode = `${proxyType}:${ps.host}:${ps.port}`;
    }

    await applyProxyNode(proxyNode);
  }, [
    proxyDialogTargets,
    selectedProxyId,
    cloudProxyOptions,
    selectedCompanyId,
    refresh,
    patchAccountLocal,
  ]);

  // 编辑云端节点：修改后把绑定旧节点的账号自动切换到新节点
  const [editCloudProxy, setEditCloudProxy] = useState<StoredProxy | null>(
    null,
  );
  const [isSavingEditProxy, setIsSavingEditProxy] = useState(false);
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
      const target = editCloudProxy;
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

        const oldNode = proxyNodeStringFromSettings(target.proxy_settings);
        const newNode = isUriType
          ? (payload.proxySettings.vless_uri ?? "")
          : proxyNodeStringFromSettings(payload.proxySettings);
        const oldKey = proxyNodeKey(oldNode);
        const newKey = proxyNodeKey(newNode);

        let switched = 0;
        const failed: string[] = [];
        if (oldKey && newKey && oldKey !== newKey) {
          // 翻页拉全量账号，找绑定旧节点的账号逐个切到新节点串
          const all: BwbrowserAccount[] = [];
          for (let pg = 1; ; pg++) {
            const result = await invoke<{
              accounts: BwbrowserAccount[];
              total?: number;
            }>("bwbrowser_list_accounts", {
              page: pg,
              pageSize: 200,
              platform: null,
              keyword: null,
              ownerId: null,
              companyId: selectedCompanyId ?? null,
              sortBy: null,
              sortOrder: null,
            });
            const rows = result.accounts ?? [];
            all.push(...rows);
            if (
              rows.length < 200 ||
              (result.total != null && all.length >= result.total)
            ) {
              break;
            }
          }
          const boundTargets = all.filter((a) => {
            const k = proxyNodeKey(a.proxy_node || "");
            return k !== "" && k === oldKey;
          });
          for (const t of boundTargets) {
            try {
              await invoke("bwbrowser_update_account_proxy", {
                accountId: t.id,
                accountName: t.account_name,
                proxyNode: newNode,
                companyId: selectedCompanyId ?? null,
              });
              switched += 1;
            } catch {
              failed.push(t.account_name || String(t.id));
            }
          }
        }

        if (failed.length === 0) {
          showSuccessToast(
            switched > 0
              ? `节点已更新，${switched} 个绑定账号已切换到新节点`
              : "节点已更新",
          );
        } else {
          showErrorToast(
            `节点已更新，但 ${failed.length} 个账号切换失败：${failed
              .slice(0, 3)
              .join("；")}${failed.length > 3 ? "…" : ""}`,
          );
        }
        setEditCloudProxy(null);
        void refreshCloudProxyList();
        void refresh();
      } catch (err) {
        showErrorToast(`节点保存失败: ${translateBackendError(t, err)}`);
      } finally {
        setIsSavingEditProxy(false);
      }
    },
    [editCloudProxy, selectedCompanyId, refresh, refreshCloudProxyList, t],
  );

  // 批量清除代理：不开弹窗，直接逐个账号置为直连
  const handleBatchClearProxy = useCallback(
    async (targets: BwbrowserAccount[]) => {
      if (targets.length === 0) return;
      setIsSavingProxy(true);
      let ok = 0;
      const failed: string[] = [];
      try {
        for (const target of targets) {
          try {
            await invoke("bwbrowser_update_account_proxy", {
              accountId: target.id,
              accountName: target.account_name,
              proxyNode: "",
              companyId: selectedCompanyId ?? null,
            });
            ok += 1;
          } catch (e) {
            failed.push(
              `${target.account_name || target.id}: ${
                e instanceof Error ? e.message : String(e)
              }`,
            );
          }
        }
        if (targets.length === 1) {
          if (failed.length > 0) {
            showErrorToast(`清除代理失败: ${failed[0]}`);
          } else {
            showSuccessToast("已清除代理，使用直连模式");
          }
        } else if (failed.length === 0) {
          showSuccessToast(`清除代理完成：${ok} 个账号`);
        } else {
          showErrorToast(
            `清除代理：成功 ${ok} 个，失败 ${failed.length} 个 —— ${failed
              .slice(0, 3)
              .join("；")}${failed.length > 3 ? "…" : ""}`,
          );
        }
        void refresh();
      } finally {
        setIsSavingProxy(false);
      }
    },
    [refresh, selectedCompanyId],
  );

  // 批量设置归属人：逐个账号调 update_account_info（只传 owner_id）
  const handleBatchSetOwner = useCallback(
    async (targets: BwbrowserAccount[], owner: CloudUser) => {
      if (targets.length === 0) return;
      setIsSettingOwner(true);
      let ok = 0;
      const failed: string[] = [];
      try {
        for (const target of targets) {
          try {
            await invoke("bwbrowser_update_account_info", {
              accountId: target.id,
              accountName: null,
              loginAccount: null,
              loginPassword: null,
              remark: null,
              tags: null,
              category: null,
              pureUsername: null,
              ownerId: owner.id,
              status: null,
              phoneId: null,
              bindPhone: null,
              safeLink: null,
              backupEmail: null,
            });
            ok += 1;
          } catch (e) {
            failed.push(
              `${target.account_name || target.id}: ${
                e instanceof Error ? e.message : String(e)
              }`,
            );
          }
        }
        const label = owner.real_name || owner.username || `成员#${owner.id}`;
        if (targets.length === 1) {
          if (failed.length > 0) {
            showErrorToast(`设置归属人失败: ${failed[0]}`);
          } else {
            showSuccessToast(`归属人已设置为 ${label}`);
          }
        } else if (failed.length === 0) {
          showSuccessToast(`归属人已设置为 ${label}（${ok} 个账号）`);
        } else {
          showErrorToast(
            `设置归属人：成功 ${ok} 个，失败 ${failed.length} 个 —— ${failed
              .slice(0, 3)
              .join("；")}${failed.length > 3 ? "…" : ""}`,
          );
        }
        setOwnerDialogOpen(false);
        void refresh();
      } finally {
        setIsSettingOwner(false);
      }
    },
    [refresh],
  );

  // 批量添加备注：逐个账号调 update_account_info（只传 remark）。
  // 追加模式 = 原备注 + 换行 + 新内容（前端拼好整体下发，避免服务端拼接逻辑）。
  const handleBatchSetRemark = useCallback(async () => {
    const targets = remarkDialogTargets;
    const text = remarkText.trim();
    if (targets.length === 0) return;
    if (!text) return;
    setIsSavingRemark(true);
    let ok = 0;
    const failed: string[] = [];
    try {
      for (const target of targets) {
        const base = (target.remark ?? "").trim();
        const finalRemark = remarkAppend
          ? base
            ? `${base}\n${text}`
            : text
          : text;
        try {
          await invoke("bwbrowser_update_account_info", {
            accountId: target.id,
            accountName: null,
            loginAccount: null,
            loginPassword: null,
            remark: finalRemark,
            tags: null,
            category: null,
            pureUsername: null,
            ownerId: null,
            status: null,
            phoneId: null,
            bindPhone: null,
            safeLink: null,
            backupEmail: null,
          });
          ok += 1;
        } catch (e) {
          failed.push(
            `${target.account_name || target.id}: ${
              e instanceof Error ? e.message : String(e)
            }`,
          );
        }
      }
      const action = text ? "添加备注" : "清空备注";
      if (targets.length === 1) {
        if (failed.length > 0) {
          showErrorToast(`${action}失败: ${failed[0]}`);
        } else {
          showSuccessToast("备注已保存");
        }
      } else if (failed.length === 0) {
        showSuccessToast(`${action}完成：${ok} 个账号`);
      } else {
        showErrorToast(
          `${action}：成功 ${ok} 个，失败 ${failed.length} 个 —— ${failed
            .slice(0, 3)
            .join("；")}${failed.length > 3 ? "…" : ""}`,
        );
      }
      setRemarkDialogOpen(false);
      setRemarkText("");
      void refresh();
    } finally {
      setIsSavingRemark(false);
    }
  }, [remarkDialogTargets, remarkText, remarkAppend, refresh]);

  const handleBatchSetPhoneId = useCallback(async () => {
    if (phoneIdDialogTargets.length === 0) return;
    setIsSavingPhoneId(true);
    let ok = 0;
    const failed: string[] = [];
    try {
      for (const target of phoneIdDialogTargets) {
        const phoneId = (
          batchPhoneIdMode === "same"
            ? batchPhoneId
            : (batchPhoneIds[target.id] ?? "")
        ).trim();
        try {
          await invoke("bwbrowser_update_account_info", {
            accountId: target.id,
            accountName: null,
            loginAccount: null,
            loginPassword: null,
            remark: null,
            tags: null,
            category: null,
            pureUsername: null,
            ownerId: null,
            status: null,
            phoneId,
            bindPhone: null,
            safeLink: null,
            backupEmail: null,
            channelId: null,
            startUrls: null,
          });
          ok += 1;
        } catch (e) {
          failed.push(
            `${target.account_name || target.id}: ${
              e instanceof Error ? e.message : String(e)
            }`,
          );
        }
      }
      if (failed.length === 0) {
        showSuccessToast(t("cloudAccountsPhoneId.success", { count: ok }));
      } else {
        showErrorToast(
          t("cloudAccountsPhoneId.failed", {
            ok,
            failed: failed.length,
            errors: `${failed.slice(0, 3).join("；")}${failed.length > 3 ? "…" : ""}`,
          }),
        );
      }
      if (ok > 0) {
        setPhoneIdDialogOpen(false);
        void refresh();
      }
    } finally {
      setIsSavingPhoneId(false);
    }
  }, [
    t,
    phoneIdDialogTargets,
    batchPhoneIdMode,
    batchPhoneId,
    batchPhoneIds,
    refresh,
  ]);

  // 后台代理时区解析完成后刷新数据（不阻塞 UI）
  useEffect(() => {
    let disposed = false;
    let unlisten: (() => void) | undefined;
    import("@tauri-apps/api/event").then(({ listen }) => {
      if (disposed) return;
      void listen("proxy-geo-updated", (event) => {
        const payload = event.payload as { account_id?: number } | undefined;
        if (payload && typeof payload.account_id === "number") {
          setGeoPendingIds((prev) => {
            const next = new Set(prev);
            next.delete(payload.account_id as number);
            return next;
          });
        }
        void refresh();
      }).then((fn) => {
        unlisten = fn;
      });
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refresh]);

  // 代理弹窗：搜索过滤 + 分页
  const filteredProxies = useMemo(() => {
    if (!proxySearchQuery.trim()) return cloudProxyOptions;
    const q = proxySearchQuery.toLowerCase();
    return cloudProxyOptions.filter(
      (p) =>
        p.name.toLowerCase().includes(q) ||
        p.proxy_settings.host.includes(q) ||
        p.proxy_settings.proxy_type.toLowerCase().includes(q),
    );
  }, [cloudProxyOptions, proxySearchQuery]);

  const proxyTotalPages = Math.max(
    1,
    Math.ceil(filteredProxies.length / PROXY_PAGE_SIZE),
  );
  const proxyCurrentPage = Math.min(proxyPage, proxyTotalPages - 1);
  const proxyPageData = filteredProxies.slice(
    proxyCurrentPage * PROXY_PAGE_SIZE,
    (proxyCurrentPage + 1) * PROXY_PAGE_SIZE,
  );
  const selectedProxy = selectedProxyId
    ? cloudProxyOptions.find((p) => p.id === selectedProxyId)
    : null;

  // 弹窗节点分页变化时：读本地缓存的最近探测结果预填（真实落地 IP/城市），
  // 已测过的节点无需重测即可看到落地信息；用户手动重测会覆盖缓存值
  useEffect(() => {
    const ids = proxyPageData.map((p) => p.id);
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
      setProxyCheckResults((prev) => {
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
  }, [proxyPageData]);

  // 启动浏览器：有环境用环境，没环境则创建 profile + 设置代理后启动
  const [launchingIds, setLaunchingIds] = useState<Set<number>>(new Set());
  const [launchProgress, setLaunchProgress] = useState<
    Record<number, { pct: number; label: string }>
  >({});

  // 正在进行后台时区解析的账号 id 集合（不阻塞 UI）
  const [geoPendingIds, setGeoPendingIds] = useState<Set<number>>(new Set());

  // 浏览器状态变化后清除「已启动」状态，并在右下角告知用户
  useEffect(() => {
    let disposed = false;
    let unlisteners: Array<() => void> = [];
    const clearLaunchProgress = (id: number) => {
      setLaunchProgress((prev) => {
        if (!(id in prev)) return prev;
        const next = { ...prev };
        delete next[id];
        return next;
      });
    };

    void import("@tauri-apps/api/event")
      .then(({ listen }) =>
        Promise.all([
          listen<{ account_id: number; account_name: string }>(
            "account-browser-closed",
            (event) => {
              const { account_id: id, account_name: accountName } =
                event.payload;
              clearLaunchProgress(id);
              showErrorToast(
                t("toasts.error.cloudAccountBrowserClosed", {
                  account: accountName || id,
                }),
                { id: `account-browser-closed-${id}` },
              );
            },
          ),
          listen<{ account_id: number; account_name: string }>(
            "account-browser-status-failed",
            (event) => {
              const { account_id: id, account_name: accountName } =
                event.payload;
              clearLaunchProgress(id);
              showErrorToast(
                t("toasts.error.cloudAccountStatusFailed", {
                  account: accountName || id,
                }),
                { id: `account-browser-status-failed-${id}` },
              );
            },
          ),
          listen<{ account_id: number; account_name: string }>(
            "account-launch-failed",
            (event) => {
              const { account_id: id, account_name: accountName } =
                event.payload;
              clearLaunchProgress(id);
              showErrorToast(
                t("toasts.error.cloudAccountLaunchFailed", {
                  account: accountName || id,
                }),
                { id: `account-launch-failed-${id}` },
              );
            },
          ),
        ]),
      )
      .then((fns) => {
        if (disposed) {
          fns.forEach((fn) => fn());
        } else {
          unlisteners = fns;
        }
      })
      .catch((e) => console.warn("failed to listen account browser events", e));
    return () => {
      disposed = true;
      unlisteners.forEach((fn) => fn());
    };
  }, [t]);

  const handleLaunchAccount = useCallback(
    async (account: BwbrowserAccount) => {
      // 套餐启动配额：超出配额的账号不允许启动浏览器
      if (account.launch_allowed === false) {
        showErrorToast("该账号超出当前套餐的启动配额，无法启动浏览器");
        return;
      }
      const accountId = account.id;
      setLaunchingIds((prev) => new Set(prev).add(accountId));
      setLaunchProgress((prev) => ({
        ...prev,
        [accountId]: { pct: 0, label: "正在启动..." },
      }));
      let unlistenProgress: (() => void) | undefined;

      // 监听后端真实启动进度，在按钮位置原位显示
      import("@tauri-apps/api/event")
        .then(({ listen }) =>
          listen<{ account_id: number; pct: number; label: string }>(
            "account-launch-progress",
            (event) => {
              if (event.payload.account_id !== accountId) return;
              const pct = Math.min(100, Math.max(0, event.payload.pct));
              setLaunchProgress((prev) => ({
                ...prev,
                [accountId]: {
                  pct,
                  label: event.payload.label || "正在启动...",
                },
              }));
            },
          ),
        )
        .then((fn) => {
          unlistenProgress = fn;
        })
        .catch((e) => {
          console.warn("failed to listen launch progress", e);
        });

      try {
        // 🧬 按筛选条开派生页（2026-12-13）：当前筛选在某个派生平台且账号勾选了它，
        // 启动后只开 YouTube + 这一个派生页面；筛选在全部/母平台时只开 YouTube。
        const derivedCodes = (account.derived_platforms ?? "")
          .split(",")
          .map((s) => s.trim());
        const targetPlatform =
          platformFilter !== "all" && derivedCodes.includes(platformFilter)
            ? platformFilter
            : null;
        await invoke("bwbrowser_launch_account", {
          accountId: account.id,
          accountName: account.account_name || String(account.id),
          envUuid: account.env_uuid ?? null,
          proxyNode: account.proxy_node ?? null,
          platform: account.platform ?? null,
          targetPlatform,
        });
        setLaunchProgress((prev) => ({
          ...prev,
          [accountId]: { pct: 100, label: "已启动" },
        }));
      } catch (err) {
        setLaunchProgress((prev) => {
          const next = { ...prev };
          delete next[accountId];
          return next;
        });
        const msg = err instanceof Error ? err.message : String(err);
        const translated = translateBackendError(t, msg);
        showErrorToast(translated, {
          id: `account-launch-failed-${accountId}`,
        });
      } finally {
        unlistenProgress?.();
        setLaunchingIds((prev) => {
          const next = new Set(prev);
          next.delete(accountId);
          return next;
        });
      }
    },
    [t, platformFilter],
  );

  // 派生平台匹配（2026-12-13）：账号勾选的 derived_platforms 含筛选 code 也算命中
  // （adsense/gemini 挂在 youtube 名下，账号母平台仍是 youtube）
  const matchesPlatformFilter = useCallback(
    (a: BwbrowserAccount) =>
      platformFilter === "all" ||
      (a.platform ?? "") === platformFilter ||
      (a.derived_platforms ?? "")
        .split(",")
        .map((s) => s.trim())
        .includes(platformFilter),
    [platformFilter],
  );

  // 平台级批量打开：本地启动浏览器打开当前筛选平台下的所有账号（复用账号级启动逻辑）
  const [batchLaunching, setBatchLaunching] = useState(false);
  const openAllForPlatform = () => {
    if (batchLaunching) return;
    const targets = accounts.filter((a) => matchesPlatformFilter(a));
    if (targets.length === 0) return;
    // 超出套餐启动配额的账号不能启动，直接跳过并提示
    const launchable = targets.filter((a) => a.launch_allowed !== false);
    const blocked = targets.length - launchable.length;
    if (launchable.length === 0) {
      showErrorToast("当前套餐启动配额已用完，无法批量打开");
      return;
    }
    setBatchLaunching(true);
    const run = async () => {
      try {
        if (blocked > 0) {
          showErrorToast(`已跳过 ${blocked} 个超出套餐配额的账号`);
        }
        for (const acc of launchable) {
          await handleLaunchAccount(acc);
          await new Promise((resolve) => setTimeout(resolve, 250));
        }
      } finally {
        setBatchLaunching(false);
      }
    };
    void run();
  };

  // 平台级批量健康检测：当前筛选平台下的全部账号，5 路并发
  const [healthBatchRunning, setHealthBatchRunning] = useState(false);
  const checkAllHealthForPlatform = () => {
    if (healthBatchRunning) return;
    const targets = accounts.filter((a) => matchesPlatformFilter(a));
    if (targets.length === 0) return;
    setHealthBatchRunning(true);
    const run = async () => {
      let valid = 0;
      let invalid = 0;
      let failed = 0;
      let idx = 0;
      const worker = async () => {
        while (idx < targets.length) {
          const acc = targets[idx++];
          setHealthLoadingIds((prev) => new Set(prev).add(acc.id));
          try {
            const result = await invoke<{
              account_id: number;
              status: string;
              message: string;
              checked_at: number;
            }>("bwbrowser_check_account_cookie_health", {
              accountId: acc.id,
              accountName: acc.account_name,
            });
            setHealthStates((prev) => ({
              ...prev,
              [result.account_id]: {
                status: result.status,
                message: result.message,
                checked_at: result.checked_at,
              },
            }));
            if (result.status === "valid") {
              valid++;
            } else {
              invalid++;
            }
          } catch {
            failed++;
          } finally {
            setHealthLoadingIds((prev) => {
              const next = new Set(prev);
              next.delete(acc.id);
              return next;
            });
          }
        }
      };
      await Promise.all(
        Array.from({ length: Math.min(5, targets.length) }, () => worker()),
      );
      setHealthBatchRunning(false);
      showSuccessToast(
        `健康检测完成：${valid} 正常 / ${invalid} 需重新登录${
          failed ? ` / ${failed} 失败` : ""
        }`,
      );
    };
    void run();
  };

  // 平台统计：始终用 summary 数据（来自 API 的全量统计，不依赖当前页）；
  // 按显示名拼音排序，「全部」固定在最前
  const platformStats = useMemo(() => {
    const list = (summary?.platforms ?? []).map((p) => ({
      platform: p.platform,
      count: p.count,
    }));
    list.sort((a, b) =>
      zhCollator.compare(
        getPlatformLabel(a.platform),
        getPlatformLabel(b.platform),
      ),
    );
    return [{ platform: "all", count: summary?.total ?? total }, ...list];
  }, [total, summary]);

  // 人员统计：以 users 列表为准（显示所有人），count 从 summary.owners 匹配
  const ownerStats = useMemo(() => {
    // 考勤状态颜色映射
    const statusMap: Record<
      string,
      { color: string; bg: string; title: string; border: string }
    > = {
      normal: {
        color: "text-green-700 dark:text-green-300",
        bg: "bg-green-100 dark:bg-green-900/30",
        title: "已打卡",
        border: "border-green-300 dark:border-green-700",
      },
      on_leave: {
        color: "text-red-700 dark:text-red-300",
        bg: "bg-red-100 dark:bg-red-900/30",
        title: "请假中",
        border: "border-red-300 dark:border-red-700",
      },
      pending: {
        color: "text-blue-700 dark:text-blue-300",
        bg: "bg-blue-100 dark:bg-blue-900/30",
        title: "审批中",
        border: "border-blue-300 dark:border-blue-700",
      },
      missed: {
        color: "text-yellow-700 dark:text-yellow-300",
        bg: "bg-yellow-100 dark:bg-yellow-900/30",
        title: "应打卡未打",
        border: "border-yellow-300 dark:border-yellow-700",
      },
      rest: {
        color: "text-muted-foreground",
        bg: "bg-background",
        title: "今日休息",
        border: "border-border",
      },
      unknown: {
        color: "text-muted-foreground",
        bg: "bg-background",
        title: "无数据",
        border: "border-border",
      },
    };

    // 如果还没有 users 数据，先用 summary.owners 兜底
    if (users.length === 0 && summary?.owners && summary.owners.length > 0) {
      return summary.owners
        .map((o) => {
          const s = statusMap.unknown;
          return {
            owner_id: o.owner_id,
            owner_name: o.owner_name,
            count: o.count,
            leave_status: "unknown",
            statusStyle: s,
            sectors: [],
          };
        })
        .sort((a, b) => zhCollator.compare(a.owner_name, b.owner_name));
    }

    // 构建 summary owner 的 count 映射
    const ownerCountMap = new Map<number, number>();
    if (summary?.owners) {
      for (const o of summary.owners) {
        ownerCountMap.set(o.owner_id, o.count);
      }
    }

    // 以 users 列表为基准，所有人都显示
    const result = users.map((u) => {
      const status = u.leave_status || "unknown";
      const s = statusMap[status] || statusMap.unknown;
      const displayName = u.company_name
        ? `${u.company_name} - ${u.real_name || u.username}`
        : u.real_name || u.username || String(u.id);
      const count = ownerCountMap.get(u.id) ?? 0;
      return {
        owner_id: u.id,
        owner_name: displayName,
        count,
        leave_status: status,
        statusStyle: s,
        sectors: (u.sector ?? "")
          .split(",")
          .map((s) => s.trim())
          .filter(Boolean),
      };
    });

    // 按显示名拼音排序
    return result.sort((a, b) =>
      zhCollator.compare(a.owner_name, b.owner_name),
    );
  }, [summary, users]);

  // 所有赛道（去重，用于赛道筛选栏），拼音排序
  const allSectors = useMemo(() => {
    const set = new Set<string>();
    for (const o of ownerStats) {
      for (const s of o.sectors) set.add(s);
    }
    return Array.from(set).sort((a, b) => zhCollator.compare(a, b));
  }, [ownerStats]);

  // 当前赛道筛选下可见的人员（含其账号数）
  const visibleOwners = useMemo(() => {
    if (!sectorFilter) return ownerStats;
    return ownerStats.filter((o) => o.sectors.includes(sectorFilter));
  }, [ownerStats, sectorFilter]);

  // 应用「筛选栏设置」：不勾选（被隐藏）的 tab 不渲染。全部 tab（"all"）固定显示。
  const shownSectors = useMemo(
    () => allSectors.filter((s) => !filterHidden.sectors.includes(s)),
    [allSectors, filterHidden.sectors],
  );
  const shownOwners = useMemo(
    () =>
      visibleOwners.filter((o) => !filterHidden.owners.includes(o.owner_id)),
    [visibleOwners, filterHidden.owners],
  );
  const shownPlatformStats = useMemo(
    () =>
      platformStats.filter(
        (st) =>
          st.platform === "all" ||
          !filterHidden.platforms.includes(st.platform),
      ),
    [platformStats, filterHidden.platforms],
  );

  // 筛选栏尾部「设置」按钮：列出该组全部选项，勾选 = 显示 tab，取消 = 隐藏（保存在本机）
  const filterSettingsBtn = (
    group: "sectors" | "owners" | "platforms",
    options: { value: string; label: string }[],
  ) => (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          className="ml-auto flex shrink-0 items-center gap-0.5 rounded-full border border-dashed border-border bg-background px-2 py-0.5 text-xs text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          title="设置筛选栏显示的选项：勾选 = 显示，不勾选 = 隐藏（保存在本机）"
        >
          <LuSettings2 className="h-3 w-3" />
          设置
        </button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-52 p-2">
        <div className="mb-1.5 text-xs font-medium text-muted-foreground">
          勾选 = 显示；取消勾选 = 隐藏
        </div>
        <div className="flex max-h-60 flex-col gap-0.5 overflow-y-auto">
          {options.length === 0 && (
            <div className="py-2 text-xs text-muted-foreground/60">
              暂无可选项
            </div>
          )}
          {options.map((op) => {
            const checked =
              group === "owners"
                ? !filterHidden.owners.includes(Number(op.value))
                : group === "sectors"
                  ? !filterHidden.sectors.includes(op.value)
                  : !filterHidden.platforms.includes(op.value);
            return (
              <label
                key={op.value}
                className="flex cursor-pointer items-center gap-2 rounded px-1.5 py-1 text-xs hover:bg-muted"
                title={op.label}
              >
                <input
                  type="checkbox"
                  checked={checked}
                  onChange={() => toggleFilterHidden(group, op.value)}
                  className="h-3.5 w-3.5 cursor-pointer accent-primary"
                />
                <span className="truncate">{op.label}</span>
              </label>
            );
          })}
        </div>
      </PopoverContent>
    </Popover>
  );

  // 一键修复：删除本地数据 + 服务器 Cookie（无法登录时使用）
  const handleRepairAccount = useCallback(async (account: BwbrowserAccount) => {
    // 全局确认对话框（与应用 UI 一致的 shadcn 风格）
    const ok = await confirmDialog(
      `确定一键修复账号「${account.account_name || account.id}」吗？\n\n` +
        `将执行以下操作：\n` +
        `1. 删除本机的浏览数据（Cookie、缓存、登录状态）\n` +
        `2. 删除服务器上保存的该账号 Cookie\n\n` +
        `适用于账号无法登录的情况。修复后请重新点击「启动浏览器」，会打开全新的登录页面，需要重新登录一次账号。`,
      {
        kind: "warning",
        title: "一键修复",
        okLabel: "确定修复",
        cancelLabel: "取消",
      },
    ).catch(() => false);
    if (!ok) return;
    try {
      await invoke("bwbrowser_delete_local_cookies", {
        accountName: account.account_name || String(account.id),
        accountId: account.id,
      });
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      showErrorToast(`删除本地数据失败: ${msg}`);
      return;
    }
    try {
      await invoke("bwbrowser_delete_cloud_cookies", { accountId: account.id });
      showSuccessToast("修复完成：本地数据与服务器 Cookie 已清除");
      setIsRefreshing(true);
      setTimeout(() => setIsRefreshing(false), 500);
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      showErrorToast(`本地数据已清除，但删除服务器 Cookie 失败: ${msg}`);
    }
  }, []);

  // ========== 主/子账号树 ==========
  // 子账号（parent_id 非空）折叠进主账号展开区，顶层只显示主账号；默认全收缩。
  // 服务端排序保证子账号紧随主账号，普通用户也只看得到授权给自己的（服务端过滤）。
  const [expandedAccountIds, setExpandedAccountIds] = useState<Set<number>>(
    new Set(),
  );
  // 子账号平铺显示开关：开启后子账号也单独出现在列表顶层（带「子」徽章），
  // 不再只折叠在母账号展开区里。纯显示层开关，不改动任何母子关系数据；
  // localStorage 记住选择，下次打开沿用。
  const SHOW_CHILDREN_FLAT_KEY = "bwbrowser_show_children_flat";
  const [showChildrenFlat, setShowChildrenFlat] = useState<boolean>(() => {
    try {
      return localStorage.getItem(SHOW_CHILDREN_FLAT_KEY) === "1";
    } catch {
      return false;
    }
  });
  const toggleShowChildrenFlat = useCallback(() => {
    setShowChildrenFlat((prev) => {
      const next = !prev;
      try {
        localStorage.setItem(SHOW_CHILDREN_FLAT_KEY, next ? "1" : "0");
      } catch {
        /* ignore */
      }
      return next;
    });
  }, []);

  // 母账号快速定位：待滚动定位的账号 id。列表数据包含该 id 时滚动到该行并高亮。
  const [locateTargetId, setLocateTargetId] = useState<number | null>(null);
  useEffect(() => {
    if (locateTargetId == null) return;
    // 母账号还没出现在列表里（等 keyword 家族搜索刷新），等下一轮数据
    if (!accounts.some((x) => x.id === locateTargetId)) return;
    const el = document.querySelector<HTMLElement>(
      `[data-acc-id="${locateTargetId}"]`,
    );
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      const prevBg = el.style.backgroundColor;
      el.style.transition = "background-color 0.4s";
      el.style.backgroundColor = "rgba(250, 204, 21, 0.4)";
      window.setTimeout(() => {
        el.style.backgroundColor = prevBg;
      }, 2500);
      setLocateTargetId(null);
    }
  }, [locateTargetId, accounts]);
  const childAccountsByParent = useMemo(() => {
    const map = new Map<number, BwbrowserAccount[]>();
    for (const a of accounts) {
      // 首母（parent_id）与多母附加行（virtual_parent）都算进对应母账号的子列表，
      // 这样 A/B 两个母账号都能正确显示自己名下的子账号个数与展开箭头
      const keys = new Set<number>();
      if (a.parent_id != null && a.parent_id > 0) keys.add(a.parent_id);
      if (a.virtual_parent != null && a.virtual_parent > 0)
        keys.add(a.virtual_parent);
      for (const pid of keys) {
        const list = map.get(pid);
        if (list) {
          list.push(a);
        } else {
          map.set(pid, [a]);
        }
      }
    }
    return map;
  }, [accounts]);
  const toggleAccountExpand = useCallback((accountId: number) => {
    setExpandedAccountIds((prev) => {
      const next = new Set(prev);
      if (next.has(accountId)) {
        next.delete(accountId);
      } else {
        next.add(accountId);
      }
      return next;
    });
  }, []);
  // 展开母账号 → 家族高亮色映射（2026-12-01）：按展开顺序取色保证页内
  // 不同展开母账号颜色互不重复；只给确有子账号的母账号分配颜色。
  // Set 迭代序 = 插入序，收起再展开会重新排队，视觉上直观。
  const familyColorById = useMemo(() => {
    const map = new Map<number, string>();
    let i = 0;
    for (const pid of expandedAccountIds) {
      if (childAccountsByParent.has(pid)) {
        map.set(pid, FAMILY_EXPAND_COLORS[i % FAMILY_EXPAND_COLORS.length]);
        i += 1;
      }
    }
    return map;
  }, [expandedAccountIds, childAccountsByParent]);
  // 当前结果集里存在的账号 id：折叠的前提是母账号可见。母账号被人员/平台
  // 筛选掉（如子账号归属人与母账号不同）或分页跨页切开时，子账号再折叠
  // 就会"总数有、列表空"——此时直接平铺显示。
  const accountIdsInPage = useMemo(() => {
    const ids = new Set<number>();
    for (const a of accounts) ids.add(a.id);
    return ids;
  }, [accounts]);

  // 节点IP列自适应宽度：按当前数据里最长节点展示串估算（font-mono text-xs
  // 约 7.2px/字符 + 国家徽章 50px + 间距/内边距 24px），下限 96 上限 320。
  // 表格本身已改为按列宽之和自适应（不铺满容器），该宽度即列的实际宽度，
  // 数据变化（换代理/筛选/翻页）后列宽自动跟着内容伸缩，不再有列内空白。
  const proxyColumnSize = useMemo(() => {
    let maxLen = 0;
    for (const a of accounts) {
      const d = proxyNodeDisplay(a.proxy_node);
      if (d.length > maxLen) maxLen = d.length;
    }
    return Math.min(320, Math.max(96, Math.round(maxLen * 7.2) + 74));
  }, [accounts]);

  // 表格列定义
  const columns = useMemo<ColumnDef<BwbrowserAccount>[]>(() => {
    const isAdmin = isManager || isSuperAdmin;
    const cols: ColumnDef<BwbrowserAccount>[] = [
      {
        id: "select",
        header: ({ table }) => (
          <Checkbox
            checked={
              table.getIsAllPageRowsSelected() ||
              (table.getIsSomePageRowsSelected() && "indeterminate")
            }
            onCheckedChange={(value) =>
              table.toggleAllPageRowsSelected(!!value)
            }
            aria-label="全选"
          />
        ),
        cell: ({ row }) => (
          <Checkbox
            checked={row.getIsSelected()}
            onCheckedChange={(value) => row.toggleSelected(!!value)}
            aria-label="选择行"
          />
        ),
        size: 40,
        enableSorting: false,
      },
      {
        accessorKey: "device_id",
        header: ({ column }) => (
          <button
            type="button"
            className="flex items-center gap-1 text-xs font-medium"
            onClick={() => column.toggleSorting(column.getIsSorted() === "asc")}
          >
            手机编号
            <LuChevronsUpDown className="h-3 w-3 opacity-50" />
          </button>
        ),
        cell: ({ row }) => (
          <div className="font-mono text-xs text-muted-foreground">
            {row.getValue("device_id") || "-"}
          </div>
        ),
        size: 70,
      },
      {
        accessorFn: (row) => row.followers ?? 0,
        id: "followers",
        enableSorting: false,
        header: () => {
          const active = serverSort?.by === "followers" ? serverSort : null;
          return (
            <button
              type="button"
              className="flex items-center gap-1 text-xs font-medium"
              title="全量数据排序（服务端）"
              onClick={() => {
                const next =
                  active && active.order === "desc"
                    ? { by: "followers", order: "asc" as const }
                    : { by: "followers", order: "desc" as const };
                setServerSort(next);
              }}
            >
              粉丝量
              {active ? (
                active.order === "desc" ? (
                  <LuArrowDown className="h-3 w-3" />
                ) : (
                  <LuArrowUp className="h-3 w-3" />
                )
              ) : (
                <LuChevronsUpDown className="h-3 w-3 opacity-50" />
              )}
            </button>
          );
        },
        cell: ({ row }) => {
          const followers = row.original.followers ?? 0;
          return (
            <div className="flex items-center gap-1 text-xs tabular-nums text-muted-foreground">
              <LuUsers className="h-3 w-3 shrink-0" />
              {followers.toLocaleString()}
            </div>
          );
        },
        size: 80,
      },
      {
        accessorFn: (row) => viewsData[row.id]?.views ?? null,
        id: "views_increment",
        enableSorting: false,
        header: () => {
          const loading = viewsLoading;
          // 标题跟「数据实际窗口」走（服务端回显），不跟当前选中模式——
          // 模式切换后若拉取在途/失败，旧数据仍会短暂显示，标题必须一致
          const shownHours = viewsDataHours ?? viewsMode;
          return (
            <div
              className="flex items-center gap-1 text-xs font-medium"
              title={
                viewsFailed
                  ? "上次拉取失败（网络/服务异常），已清空旧数据，请点击「刷新」重试"
                  : `过去${shownHours}小时新增播放量（快照做差），窗口模式可在「列设置」切换；悬停单元格可看实际统计区间`
              }
            >
              播放量({shownHours}h)
              {viewsFailed && !loading ? (
                <LuInfo className="h-3 w-3 text-amber-500" />
              ) : null}
              {loading ? (
                <LuLoaderCircle className="h-3 w-3 animate-spin text-muted-foreground" />
              ) : null}
            </div>
          );
        },
        cell: ({ row }) => {
          const inc = viewsData[row.original.id];
          if (!inc) {
            return (
              <div
                className="text-xs text-muted-foreground/50"
                title="快照数据不足两个点，暂无法计算该窗口增量"
              >
                -
              </div>
            );
          }
          if (inc.views == null) {
            // reset：窗口内频道切换/数据重置，增量无意义（服务端检测负差值标记）
            const fromShort = inc.from.slice(5, 16);
            const toShort = inc.to.slice(5, 16);
            return (
              <div
                className="text-xs text-muted-foreground/50"
                title={`期间检测到账号数据重置/频道切换（${fromShort} → ${toShort}），不计算增量`}
              >
                -
              </div>
            );
          }
          const v = inc.views;
          const fromShort = inc.from.slice(5, 16);
          const toShort = inc.to.slice(5, 16);
          const shownHours = viewsDataHours ?? viewsMode;
          return (
            <div
              className={cn(
                "flex items-center gap-1 text-xs tabular-nums",
                v < 0 ? "text-red-500" : "text-muted-foreground",
              )}
              title={`过去${shownHours}小时窗口：${fromShort} → ${toShort}`}
            >
              <LuPlay className="h-3 w-3 shrink-0" />
              {v.toLocaleString()}
            </div>
          );
        },
        size: 96,
      },
      {
        accessorKey: "account_name",
        header: ({ column }) => (
          <button
            type="button"
            className="flex items-center gap-1 text-xs font-medium"
            onClick={() => column.toggleSorting(column.getIsSorted() === "asc")}
          >
            账号名称
            <LuChevronsUpDown className="h-3 w-3 opacity-50" />
          </button>
        ),
        cell: ({ row }) => {
          const account = row.original;
          const avatarUrl = resolveAvatarUrl(account.avatar_url);
          const displayName = account.account_name;
          // 主/子账号：主账号（有子账号）显示展开箭头；子账号显示「子」徽章
          const childCount = childAccountsByParent.get(account.id)?.length ?? 0;
          const isChildAccount =
            (account.parent_id != null && account.parent_id > 0) ||
            (account.virtual_parent != null && account.virtual_parent > 0);
          const childBelongsTo = account.virtual_parent ?? account.parent_id;
          const expanded = expandedAccountIds.has(account.id);
          // 健康检测：图标颜色即结果（绿=健康，黄=需重新登录，灰=未检测）
          const h = healthStates[account.id];
          const hStatus = h?.status ?? "unknown";
          const hLoading = healthLoadingIds.has(account.id);
          // 点击昵称启动浏览器的进度（与操作列按钮同源）
          const lp = launchProgress[account.id];
          const launching = launchingIds.has(account.id);
          return (
            <div className="flex w-full min-w-0 flex-col gap-1">
              <div className="flex items-center gap-2">
                {/* 展开箭头：仅有子账号的账号显示；无子账号不留占位，内容直接左对齐 */}
                {childCount > 0 && (
                  <button
                    type="button"
                    onClick={() => toggleAccountExpand(account.id)}
                    className="shrink-0 rounded p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                    title={
                      expanded ? "收起子账号" : `展开 ${childCount} 个子账号`
                    }
                  >
                    {expanded ? (
                      <LuChevronDown className="h-3.5 w-3.5" />
                    ) : (
                      <LuChevronRight className="h-3.5 w-3.5" />
                    )}
                  </button>
                )}
                <button
                  type="button"
                  onClick={() => void handleCheckHealth(account)}
                  disabled={hLoading}
                  className={cn(
                    "shrink-0 rounded p-1 transition-colors hover:bg-muted disabled:opacity-50",
                    hStatus === "valid"
                      ? "text-success"
                      : hStatus === "unknown"
                        ? "text-muted-foreground/60"
                        : "text-warning",
                  )}
                  title={`Cookie健康${
                    hStatus === "valid"
                      ? "：正常"
                      : hStatus === "unknown"
                        ? "：未检测，点击检测"
                        : "：需重新登录，点击重新检测"
                  }${
                    h?.message ? `（${h.message}` : ""
                  }${h?.checked_at ? ` · ${formatDateShort(new Date(h.checked_at * 1000).toISOString())}）` : h?.message ? "）" : ""}`}
                >
                  {hLoading ? (
                    <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <LuHeartPulse className="h-3.5 w-3.5" />
                  )}
                </button>
                {avatarUrl ? (
                  <span
                    role="img"
                    aria-label={displayName}
                    className="size-6 shrink-0 rounded-full bg-cover bg-center border border-border"
                    style={{ backgroundImage: `url(${avatarUrl})` }}
                  />
                ) : (
                  <span className="grid size-6 shrink-0 place-items-center rounded-full bg-primary/10 text-[10px] font-bold text-primary">
                    {(displayName || "?").charAt(0).toUpperCase()}
                  </span>
                )}
                <button
                  type="button"
                  onClick={() => void handleLaunchAccount(account)}
                  disabled={account.launch_allowed === false}
                  title={
                    account.launch_allowed === false
                      ? "超出当前套餐的启动配额，无法启动"
                      : "点击启动浏览器"
                  }
                  className={cn(
                    "truncate text-left text-xs font-medium transition-colors",
                    account.launch_allowed === false
                      ? "cursor-not-allowed text-muted-foreground/40"
                      : "hover:text-primary hover:underline",
                  )}
                >
                  {displayName || "-"}
                </button>
                {/* 置顶开关：置顶后该行固定在列表最前，不受平台/人员筛选与分页影响（本地持久化） */}
                <button
                  type="button"
                  onClick={(e) => {
                    e.stopPropagation();
                    togglePin(account.id);
                  }}
                  className={cn(
                    "shrink-0 rounded p-0.5 transition-colors",
                    isPinned(account.id)
                      ? "text-amber-500 hover:text-amber-600"
                      : "text-muted-foreground/25 hover:bg-muted hover:text-amber-500",
                  )}
                  title={
                    isPinned(account.id)
                      ? "取消置顶"
                      : "置顶（固定在列表最前，不受筛选影响）"
                  }
                >
                  {isPinned(account.id) ? (
                    <LuPin className="h-3 w-3" />
                  ) : (
                    <LuPinOff className="h-3 w-3" />
                  )}
                </button>
                {isChildAccount && (
                  <span
                    className="shrink-0 cursor-help rounded bg-primary/10 px-1 py-0.5 text-[10px] leading-none text-primary"
                    title={
                      account.parent_accounts?.length
                        ? `母账号（${account.parent_accounts.length}个）：\n` +
                          account.parent_accounts
                            .map(
                              (p) =>
                                `👑 ${p.account_name || `#${p.id}`}` +
                                (p.device_id ? `  📱${p.device_id}` : "") +
                                (p.login_account
                                  ? `\n   登录: ${p.login_account}`
                                  : "") +
                                (p.owner_name ? `  归属: ${p.owner_name}` : ""),
                            )
                            .join("\n")
                        : account.parent_names
                          ? `母账号：${account.parent_names}`
                          : `「${childBelongsTo}」的子账号`
                    }
                  >
                    子
                  </span>
                )}
              </div>
              {lp && (launching || lp.pct >= 100) && (
                <div className="flex items-center gap-1 text-[10px] leading-none text-emerald-600">
                  <LuLoaderCircle
                    className={cn(
                      "h-3 w-3 shrink-0",
                      lp.pct < 100 && "animate-spin",
                    )}
                  />
                  <span className="truncate tabular-nums">
                    {lp.pct >= 100
                      ? "已启动"
                      : `${lp.label} ${Math.floor(lp.pct)}%`}
                  </span>
                </div>
              )}
            </div>
          );
        },
        size: 160,
      },
      {
        accessorKey: "login_account",
        header: "登录账号",
        cell: ({ row }) => {
          const val = row.getValue("login_account") as string | undefined;
          if (!val)
            return <span className="text-xs text-muted-foreground">-</span>;
          return (
            <button
              type="button"
              className="font-mono text-xs text-muted-foreground truncate max-w-[160px] cursor-pointer hover:text-foreground transition-colors"
              title={`点击复制: ${val}`}
              onClick={() => {
                navigator.clipboard.writeText(val);
                showSuccessToast("登录账号已复制");
              }}
            >
              {val}
            </button>
          );
        },
        size: 160,
      },
      {
        accessorKey: "login_password",
        header: "登录密码",
        cell: ({ row }) => {
          const pwd = row.getValue("login_password") as string | undefined;
          if (!pwd)
            return <span className="text-xs text-muted-foreground">-</span>;
          if (!canViewPassword) {
            return (
              <span className="font-mono text-xs text-muted-foreground">
                {"•".repeat(Math.min(pwd.length, 8))}
              </span>
            );
          }
          const account = row.original as BwbrowserAccount;
          const isShown = showPasswordIds.has(account.id);
          const isCopied = copiedPasswordId === account.id;
          return (
            <div className="inline-flex items-center gap-1">
              <span className="font-mono text-xs text-foreground/80">
                {isShown ? pwd : "•".repeat(Math.min(pwd.length, 8))}
              </span>
              <button
                type="button"
                onClick={() => {
                  setShowPasswordIds((prev) => {
                    const next = new Set(prev);
                    if (next.has(account.id)) {
                      next.delete(account.id);
                    } else {
                      next.add(account.id);
                    }
                    return next;
                  });
                }}
                className="rounded p-0.5 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                title={isShown ? "隐藏密码" : "查看密码"}
              >
                {isShown ? (
                  <LuEyeOff className="h-3 w-3" />
                ) : (
                  <LuEye className="h-3 w-3" />
                )}
              </button>
              <button
                type="button"
                onClick={() => {
                  navigator.clipboard.writeText(pwd);
                  setCopiedPasswordId(account.id);
                  showSuccessToast("密码已复制");
                  setTimeout(() => setCopiedPasswordId(null), 2000);
                }}
                className="rounded p-0.5 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                title="复制密码"
              >
                {isCopied ? (
                  <LuCheck className="h-3 w-3 text-success" />
                ) : (
                  <LuCopy className="h-3 w-3" />
                )}
              </button>
            </div>
          );
        },
        size: 80,
      },
      ...(canView2FACode
        ? [
            {
              accessorKey: "safe_link",
              header: "2FA",
              cell: ({ row }: { row: { original: BwbrowserAccount } }) => {
                const account = row.original;
                const safeLink = account.safe_link;
                const codeState = twoFACodes[account.id];
                return (
                  <div className="inline-flex items-center gap-1">
                    {safeLink ? (
                      codeState?.code ? (
                        <button
                          type="button"
                          className="inline-flex items-center rounded bg-emerald-500/10 px-1.5 py-0.5 font-mono text-xs font-bold text-emerald-600 cursor-pointer hover:bg-emerald-500/20 dark:text-emerald-400"
                          onClick={() => {
                            navigator.clipboard.writeText(codeState.code);
                            showSuccessToast("2FA 验证码已复制");
                          }}
                          title={`点击复制 · ${new Date(codeState.time).toLocaleTimeString("zh-CN")}`}
                        >
                          {codeState.code}
                        </button>
                      ) : (
                        <span className="inline-flex items-center rounded bg-emerald-500/10 px-1.5 py-0.5 text-[11px] font-medium text-emerald-600">
                          已绑定
                        </span>
                      )
                    ) : (
                      <span className="text-[11px] text-muted-foreground">
                        未设置
                      </span>
                    )}
                    {safeLink && (
                      <button
                        type="button"
                        onClick={() => void handleRefresh2FA(account.id)}
                        className={cn(
                          "rounded p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-primary",
                          codeState?.loading && "animate-spin",
                        )}
                        title="获取 2FA 验证码"
                        disabled={codeState?.loading}
                      >
                        <LuRefreshCw className="h-3 w-3" />
                      </button>
                    )}
                  </div>
                );
              },
              size: 110,
            },
          ]
        : []),
      ...(canViewSMSCode
        ? [
            {
              accessorKey: "bind_phone",
              header: "短信验证",
              cell: ({ row }: { row: { original: BwbrowserAccount } }) => {
                const account = row.original;
                const phone = account.bind_phone;
                // 多手机号兼容（2026-12-08）：bind_phone 支持 "号1_号2" / "号1,号2" 等
                // 分隔格式，只要能提取出任意合法号码即可取码
                const extractedPhones = phone
                  ? extract_phone_numbers(phone)
                  : [];
                const canFetchSms =
                  !!phone?.trim() &&
                  (phone.startsWith("http") || extractedPhones.length > 0);
                const smsState = smsCodes[account.id];
                return (
                  <div className="inline-flex items-center gap-1">
                    {smsState?.code ? (
                      // 已拉到验证码（纯手机号 / 链接通用）：显示为可点击复制的大字
                      <>
                        <button
                          type="button"
                          className={`inline-flex items-center rounded px-1.5 py-0.5 font-mono text-xs font-bold cursor-pointer ${
                            smsState.smsTime && isSmsTimeStale(smsState.smsTime)
                              ? "bg-orange-500/10 text-orange-600 hover:bg-orange-500/20 dark:text-orange-400"
                              : "bg-emerald-500/10 text-emerald-600 hover:bg-emerald-500/20 dark:text-emerald-400"
                          }`}
                          onClick={() => {
                            navigator.clipboard.writeText(smsState.code);
                            showSuccessToast("短信验证码已复制");
                          }}
                          title={
                            smsState.smsTime
                              ? `短信接收时间：${smsState.smsTime} · 点击复制`
                              : "点击复制"
                          }
                        >
                          {smsState.code}
                        </button>
                        {smsState.smsTime && (
                          <span
                            className={`text-[10px] ${
                              isSmsTimeStale(smsState.smsTime)
                                ? "text-orange-500"
                                : "text-muted-foreground"
                            }`}
                            title={`短信接收时间：${smsState.smsTime}`}
                          >
                            {smsTimeShort(smsState.smsTime)}
                          </span>
                        )}
                      </>
                    ) : phone ? (
                      phone.startsWith("http") ? (
                        <span className="inline-flex items-center rounded bg-blue-500/10 px-1.5 py-0.5 text-[11px] font-medium text-blue-600">
                          已绑定
                        </span>
                      ) : extractedPhones.length >= 2 ? (
                        // 多手机号（2026-12-09）：每个号码独立一行，各自可点复制
                        <div className="flex flex-col items-start gap-0.5">
                          {Array.from(new Set(extractedPhones)).map((p) => (
                            <button
                              key={p}
                              type="button"
                              className="inline-flex items-center rounded bg-blue-500/10 px-1.5 py-0.5 text-[11px] font-medium text-blue-600 cursor-pointer hover:bg-blue-500/20"
                              onClick={() => {
                                navigator.clipboard.writeText(p);
                                showSuccessToast("手机号已复制");
                              }}
                              title={p}
                            >
                              {p}
                            </button>
                          ))}
                        </div>
                      ) : (
                        <button
                          type="button"
                          className="inline-flex items-center rounded bg-blue-500/10 px-1.5 py-0.5 text-[11px] font-medium text-blue-600 cursor-pointer hover:bg-blue-500/20"
                          onClick={() => {
                            navigator.clipboard.writeText(phone);
                            showSuccessToast("手机号已复制");
                          }}
                          title={phone}
                        >
                          {phone}
                        </button>
                      )
                    ) : (
                      <span className="text-[11px] text-muted-foreground">
                        未设置
                      </span>
                    )}
                    {canFetchSms && (
                      <button
                        type="button"
                        onClick={() => void handleRefreshSms(account.id)}
                        className={cn(
                          "rounded p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-primary",
                          smsCodes[account.id]?.loading && "animate-spin",
                        )}
                        title="获取短信验证码"
                        disabled={smsCodes[account.id]?.loading}
                      >
                        <LuRefreshCw className="h-3 w-3" />
                      </button>
                    )}
                  </div>
                );
              },
              size: 120,
            },
          ]
        : []),
      {
        // 支付信息列（2026-12-01）：AdSense/贝宝/支付宝，位于平台列前；
        // 显隐走列设置（key=pay_info），选择随列设置一起存云端用户 KV
        accessorKey: "pay_info",
        header: "AdSense/贝宝/支付宝",
        cell: ({ row }: { row: { original: BwbrowserAccount } }) => {
          const a = row.original;
          // 收款信息通常只填一个：直接显示值本身，不带 AdSense/贝宝/支付宝 前缀
          const values = [
            a.adsense_email?.trim(),
            a.paypal_email?.trim(),
            a.alipay_id?.trim(),
          ].filter(Boolean) as string[];
          if (values.length === 0) {
            return <span className="text-[11px] text-muted-foreground">-</span>;
          }
          return (
            <div className="flex flex-col gap-0.5">
              {values.map((value) => (
                <span
                  key={value}
                  className="max-w-[150px] truncate text-[11px] text-muted-foreground"
                  title={value}
                >
                  {value}
                </span>
              ))}
            </div>
          );
        },
        size: 150,
      },
      {
        accessorKey: "platform",
        header: "平台",
        cell: ({ row }) => (
          <PlatformBadge platform={row.getValue("platform") || "unknown"} />
        ),
        size: 80,
      },
      // 归属 / 环境列仅管理员可见
      ...(isAdmin
        ? [
            {
              accessorKey: "owner_name",
              header: "归属",
              cell: ({ row }: { row: { original: BwbrowserAccount } }) => (
                <span className="text-xs text-muted-foreground">
                  {row.original.owner_name || "-"}
                </span>
              ),
              size: 70,
            },
            {
              accessorKey: "env_uuid",
              header: "环境",
              cell: ({ row }: { row: { original: BwbrowserAccount } }) => {
                const account = row.original;
                const envUuid = account.env_uuid;
                return (
                  <DropdownMenu>
                    <DropdownMenuTrigger asChild>
                      <button
                        type="button"
                        className={cn(
                          "inline-flex items-center gap-0.5 rounded-full px-1.5 py-0.5 text-[11px] font-medium transition-colors",
                          envUuid
                            ? "bg-emerald-500/10 text-emerald-600 hover:bg-emerald-500/20 dark:text-emerald-400"
                            : "bg-muted text-muted-foreground hover:bg-muted/80",
                        )}
                        title={envUuid ? `已绑定: ${envUuid}` : "点击绑定环境"}
                      >
                        {envUuid ? "已绑定" : "设置"}
                        <LuChevronDown className="h-3 w-3 opacity-60" />
                      </button>
                    </DropdownMenuTrigger>
                    <DropdownMenuContent align="start" className="w-40">
                      {envUuid ? (
                        <>
                          <DropdownMenuItem
                            onClick={() => void handleEditBoundEnv(account)}
                          >
                            <LuPencil className="h-4 w-4 mr-2" />
                            编辑本环境
                          </DropdownMenuItem>
                          {onNavigateToEnvManagement ? (
                            <DropdownMenuItem
                              onClick={() => onNavigateToEnvManagement(envUuid)}
                            >
                              <LuMonitor className="h-4 w-4 mr-2" />
                              在环境中心打开
                            </DropdownMenuItem>
                          ) : null}
                          <DropdownMenuItem
                            onClick={() => void handleOpenEnvDialog(account)}
                          >
                            <LuMonitor className="h-4 w-4 mr-2" />
                            重新绑定
                          </DropdownMenuItem>
                          <DropdownMenuSeparator />
                          <DropdownMenuItem
                            className="text-destructive focus:text-destructive"
                            onClick={() => void handleDeleteBoundEnv(account)}
                          >
                            <LuTrash2 className="h-4 w-4 mr-2" />
                            删除环境
                          </DropdownMenuItem>
                        </>
                      ) : (
                        <DropdownMenuItem
                          onClick={() => void handleOpenEnvDialog(account)}
                        >
                          <LuMonitor className="h-4 w-4 mr-2" />
                          绑定环境
                        </DropdownMenuItem>
                      )}
                    </DropdownMenuContent>
                  </DropdownMenu>
                );
              },
              size: 60,
            },
          ]
        : []),
      {
        accessorKey: "proxy_node",
        header: "节点IP",
        cell: ({ row }) => {
          const account = row.original;
          const proxy = account.proxy_node;
          const display = proxyNodeDisplay(proxy);
          // 实测落地 IP（2026-12-12 改版）：域名/入口串保持主行原样，实测
          // 成功在下方补一行小字落地 IP（IP 是实测出口，端口仍是入口端口
          // 不拼进落地行，避免误导）；失败回落且 hover 可看原因。
          // 「列设置 → 节点IP → 真实IP」开关关闭时完全不显示落地行。
          const exitEntry = columnVisibility.proxy_real_ip
            ? proxyExitMap[proxyNodeKey(proxy || "")]
            : undefined;
          const hasExit = !!exitEntry?.ip;
          const exitMeta = hasExit
            ? [
                exitEntry?.country,
                exitEntry?.isp,
                `实测于 ${formatDateShort(
                  new Date((exitEntry?.ts ?? 0) * 1000).toISOString(),
                )}`,
              ]
                .filter(Boolean)
                .join(" · ")
            : exitEntry?.err_msg
              ? `探测失败: ${exitEntry.err_msg}`
              : "";
          return (
            <button
              type="button"
              onClick={() => void handleOpenProxyDialog([account])}
              className="flex min-w-0 items-start gap-1 text-left"
              title={
                proxy
                  ? hasExit
                    ? `落地 ${exitMeta}\n入口: ${proxy}（点击更换）`
                    : exitMeta
                      ? `${exitMeta}\n入口: ${proxy}（点击更换）`
                      : `${proxy}（点击更换）`
                  : "点击设置代理"
              }
            >
              {account.proxy_country && (
                <span className="shrink-0 rounded bg-muted px-1 py-px text-[10px] font-medium text-muted-foreground truncate max-w-[70px]">
                  {account.proxy_country}
                </span>
              )}
              {display || proxy ? (
                <span className="min-w-0 flex-1">
                  <span className="block truncate font-mono text-xs text-blue-600 dark:text-blue-400 hover:underline">
                    {display || proxy}
                  </span>
                  {hasExit && (
                    <span className="block truncate font-mono text-[10px] text-emerald-600 dark:text-emerald-400">
                      ↳ {exitEntry?.ip}
                    </span>
                  )}
                </span>
              ) : (
                <span className="text-xs text-muted-foreground hover:text-foreground">
                  未设置
                </span>
              )}
            </button>
          );
        },
        size: proxyColumnSize,
      },
      {
        accessorKey: "timezone",
        header: "时区",
        cell: ({ row }) => {
          const account = row.original;
          const tz = account.timezone ?? account.proxy_timezone ?? "";
          return (
            <span
              className="text-xs text-muted-foreground truncate"
              title={tz || undefined}
            >
              {tz || "-"}
            </span>
          );
        },
        size: 140,
      },
      {
        accessorKey: "cookie_updated_at",
        header: ({ column }) => (
          <button
            type="button"
            className="flex items-center gap-1 text-xs font-medium"
            onClick={() => column.toggleSorting(column.getIsSorted() === "asc")}
          >
            Cookie更新
            <LuChevronsUpDown className="h-3 w-3 opacity-50" />
          </button>
        ),
        cell: ({ row }) => {
          const account = row.original;
          const val = row.getValue("cookie_updated_at") as string | undefined;
          return (
            <DropdownMenu>
              <DropdownMenuTrigger asChild>
                <button
                  type="button"
                  className="flex items-center gap-1 text-xs text-muted-foreground hover:text-foreground transition-colors"
                  title={val ? `更新于 ${formatDateShort(val)}` : undefined}
                >
                  <LuClock className="h-3 w-3" />
                  {val ? formatDateNoYear(val) : "-"}
                  <LuChevronDown className="h-3 w-3 opacity-50" />
                </button>
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" className="w-44">
                <DropdownMenuItem
                  onClick={async () => {
                    setCookieViewAccount(account);
                    setCookieViewLoading(true);
                    setCookieViewData(null);
                    setCookieViewOpen(true);
                    try {
                      const data = await invoke(
                        "bwbrowser_get_account_cookies",
                        {
                          accountId: account.id,
                        },
                      );
                      setCookieViewData(data);
                    } catch (err) {
                      const msg =
                        err instanceof Error ? err.message : String(err);
                      showErrorToast(`获取服务器 Cookie 失败: ${msg}`);
                    } finally {
                      setCookieViewLoading(false);
                    }
                  }}
                >
                  <LuClock className="h-4 w-4 mr-2" />
                  查看服务器Cookie
                </DropdownMenuItem>
                <DropdownMenuItem
                  onClick={async () => {
                    if (
                      !(await confirmDialog(
                        `确定删除账号「${account.account_name || account.id}」的本地 Cookie 和浏览数据？`,
                        { kind: "danger" },
                      ))
                    )
                      return;
                    try {
                      await invoke("bwbrowser_delete_local_cookies", {
                        accountName: account.account_name || String(account.id),
                        accountId: account.id,
                      });
                      showSuccessToast("本地 Cookie 已清除");
                    } catch (err) {
                      const msg =
                        err instanceof Error ? err.message : String(err);
                      showErrorToast(`删除失败: ${msg}`);
                    }
                  }}
                  className="text-amber-600 dark:text-amber-400"
                >
                  <LuTrash2 className="h-4 w-4 mr-2" />
                  删除本地Cookie和数据
                </DropdownMenuItem>
                <DropdownMenuItem
                  onClick={async () => {
                    if (
                      !(await confirmDialog(
                        `确定删除账号「${account.account_name || account.id}」的服务器 Cookie？`,
                        { kind: "danger" },
                      ))
                    )
                      return;
                    try {
                      await invoke("bwbrowser_delete_cloud_cookies", {
                        accountId: account.id,
                      });
                      showSuccessToast("服务器 Cookie 已删除");
                      // 刷新列表
                      setIsRefreshing(true);
                      setTimeout(() => setIsRefreshing(false), 500);
                    } catch (err) {
                      const msg =
                        err instanceof Error ? err.message : String(err);
                      showErrorToast(`删除失败: ${msg}`);
                    }
                  }}
                  className="text-destructive focus:text-destructive"
                >
                  <LuTrash2 className="h-4 w-4 mr-2" />
                  删除服务器Cookie
                </DropdownMenuItem>
              </DropdownMenuContent>
            </DropdownMenu>
          );
        },
        size: 130,
      },
      {
        id: "remark_tags",
        header: "备注/标签/编辑",
        cell: ({ row }) => {
          const account = row.original;
          const tagsArr = Array.isArray(account.tags)
            ? account.tags
            : account.tags
              ? account.tags.split(",").map((x: string) => x.trim())
              : [];
          const remark = account.remark ?? "";
          return (
            <div className="flex items-start gap-1.5">
              {/* 备注标签文字整体可点击，直接打开编辑弹窗（同节点IP列的点击编辑交互） */}
              <button
                type="button"
                onClick={() => void handleOpenEdit(row.original)}
                className="flex min-w-0 max-w-full flex-col gap-0.5 text-left"
                title="点击编辑标签/备注"
              >
                {tagsArr.length > 0 &&
                  tagsArr.map((tag) => (
                    <span
                      key={tag}
                      className="truncate text-[11px] text-purple-600 dark:text-purple-400 leading-tight hover:underline"
                      title={tag}
                    >
                      {tag}
                    </span>
                  ))}
                {remark && (
                  <span
                    className="truncate text-[11px] text-amber-600 dark:text-amber-500 leading-tight hover:underline"
                    title={remark}
                  >
                    {remark}
                  </span>
                )}
                {tagsArr.length === 0 && !remark && (
                  <span className="text-xs text-muted-foreground hover:text-foreground">
                    未设置
                  </span>
                )}
              </button>
            </div>
          );
        },
        size: 140,
        enableSorting: false,
      },
      {
        id: "actions",
        header: "操作",
        cell: ({ row }) => {
          const account = row.original;
          const isLaunching = launchingIds.has(account.id);
          const geoPending = geoPendingIds.has(account.id);
          const progress = launchProgress[account.id];
          const pct = progress ? Math.floor(progress.pct) : 0;
          return (
            <div className="flex items-center gap-1">
              <Button
                variant="ghost"
                size="sm"
                className={cn(
                  "h-6 max-w-full px-2",
                  account.launch_allowed === false &&
                    "opacity-40 cursor-not-allowed",
                )}
                onClick={() => void handleLaunchAccount(account)}
                disabled={
                  isLaunching || geoPending || account.launch_allowed === false
                }
                title={
                  account.launch_allowed === false
                    ? "超出当前套餐的启动配额，无法启动"
                    : geoPending
                      ? "正在获取时区信息"
                      : "启动浏览器"
                }
              >
                {geoPending ? (
                  <>
                    <LuLoaderCircle className="h-3.5 w-3.5 shrink-0 animate-spin text-amber-500" />
                    <span className="ml-1 truncate text-xs text-amber-600">
                      正在获取时区信息
                    </span>
                  </>
                ) : isLaunching ? (
                  progress && progress.pct >= 100 ? (
                    <LuCheck className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
                  ) : (
                    <LuLoaderCircle className="h-3.5 w-3.5 shrink-0 animate-spin text-emerald-500" />
                  )
                ) : (
                  <LuPlay className="h-3.5 w-3.5 shrink-0 text-emerald-500" />
                )}
                {!geoPending &&
                  (isLaunching && progress && progress.pct < 100 ? (
                    <span className="ml-1 truncate text-xs tabular-nums text-emerald-600">
                      {progress.label} {pct}%
                    </span>
                  ) : (
                    <span className="ml-1 text-xs">
                      {isLaunching
                        ? progress
                          ? "已启动"
                          : "启动中"
                        : "启动浏览器"}
                    </span>
                  ))}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                className="h-6 shrink-0 px-2"
                onClick={() => void handleRepairAccount(account)}
                title="删除本地数据和服务器 Cookie（无法登录时使用）"
              >
                <LuWrench className="h-3.5 w-3.5 shrink-0" />
                <span className="ml-1 text-xs">一键修复</span>
              </Button>
            </div>
          );
        },
        size: 260,
        enableSorting: false,
      },
    ];
    return cols;
  }, [
    proxyColumnSize,
    handleLaunchAccount,
    launchingIds,
    launchProgress,
    geoPendingIds,
    handleOpenProxyDialog,
    smsCodes,
    handleOpenEnvDialog,
    twoFACodes,
    handleRefreshSms,
    handleRefresh2FA,
    canView2FACode,
    canViewSMSCode,
    canViewPassword,
    showPasswordIds,
    copiedPasswordId,
    onNavigateToEnvManagement,
    handleOpenEdit,
    handleEditBoundEnv,
    handleDeleteBoundEnv,
    healthStates,
    healthLoadingIds,
    isManager,
    isSuperAdmin,
    handleCheckHealth,
    handleRepairAccount,
    serverSort,
    setServerSort,
    childAccountsByParent,
    expandedAccountIds,
    toggleAccountExpand,
    togglePin,
    isPinned,
    viewsData,
    viewsLoading,
    viewsMode,
    viewsDataHours,
    viewsFailed,
    proxyExitMap,
    columnVisibility.proxy_real_ip,
  ]);

  const table = useReactTable({
    data: accounts,
    columns,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    onSortingChange: setSorting,
    onColumnVisibilityChange: handleColumnVisibilityChange,
    onRowSelectionChange: setSelectedIds,
    state: {
      sorting,
      rowSelection: selectedIds,
      columnVisibility,
    },
    getRowId: (row) => String(row.id),
    manualPagination: true,
    pageCount: totalPages,
  });

  // 当前勾选的账号（勾选状态跨页保留，但批量操作只作用于当前列表里存在的行）
  const selectedAccounts = useMemo(
    () => accounts.filter((a) => selectedIds[String(a.id)]),
    [accounts, selectedIds],
  );
  const selectedCount = selectedAccounts.length;

  // 爆文库右侧内嵌面板（2026-11-21）：点击左上角按钮在弹窗右侧嵌入 yacm 网页，
  // 不影响原有 bwbrowser_open_vps_login 指纹浏览器启动接口
  const [baowenkuOpen, setBaowenkuOpen] = useState(false);
  const [baowenkuUrl, setBaowenkuUrl] = useState<string | null>(null);
  const [baowenkuLoading, setBaowenkuLoading] = useState(false);
  const openBaowenkuPanel = useCallback(() => {
    if (baowenkuOpen) {
      setBaowenkuOpen(false);
      return;
    }
    setBaowenkuLoading(true);
    setBaowenkuOpen(true);
    invoke<string>("bwbrowser_get_baowenku_url")
      .then((url) => {
        setBaowenkuUrl(url);
      })
      .catch((err: unknown) => {
        setBaowenkuOpen(false);
        const msg = err instanceof Error ? err.message : String(err);
        showErrorToast(`打开失败: ${msg}`);
      })
      .finally(() => {
        setBaowenkuLoading(false);
      });
  }, [baowenkuOpen]);

  const content = (
    <>
      {/* ========== Header 顶部栏 ========== */}
      <header className="flex items-center justify-between border-b border-border bg-background/10 px-4 py-2.5 backdrop-blur-2xl">
        <div className="flex items-center gap-3">
          <button
            type="button"
            className="flex items-center gap-2 rounded-md px-2 py-1 transition-colors hover:bg-accent/50"
            onClick={() => {
              // 爆文库右侧内嵌面板：首次打开拉取自动登录 URL，再次点击收起
              openBaowenkuPanel();
            }}
            onContextMenu={(e) => e.preventDefault()}
            title="打开爆文库"
          >
            <span className="flex h-7 w-7 items-center justify-center rounded-md bg-primary/10 text-primary">
              <LuUsers className="h-4 w-4" />
            </span>
            <span className="text-sm font-semibold">云端账号管理</span>
          </button>
          <span className="text-xs text-muted-foreground">
            · 共 {total} 个账号
          </span>
        </div>
        <div className="flex items-center gap-2">
          <Button
            variant="outline"
            size="sm"
            onClick={() => void handleRefresh()}
            className="h-8 gap-1.5 px-3 text-xs"
            disabled={isRefreshing || isLoading}
          >
            {isRefreshing ? (
              <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <LuRefreshCw className="h-3.5 w-3.5" />
            )}
            刷新
          </Button>
          <Button
            variant="default"
            size="sm"
            onClick={handleAddAccount}
            className="h-8 gap-1.5 px-3 text-xs"
          >
            <LuUserPlus className="h-3.5 w-3.5" />
            添加账号
          </Button>
          <div
            className="flex h-8 cursor-pointer select-none items-center gap-1.5 rounded-md border border-border bg-card px-2 text-xs text-muted-foreground"
            title="开启后自动填入登录账号和密码，关闭后不再自动输入"
          >
            自动输入
            <AnimatedSwitch
              data-slot="autofill-toggle"
              checked={autofillEnabled}
              onCheckedChange={(v) => void handleAutofillToggle(v)}
            />
          </div>
        </div>
      </header>

      {/* ========== 公司切换栏（仅超级管理员可见） ========== */}
      {isSuperAdmin && companies.length > 0 && (
        <div className="flex shrink-0 items-center gap-2 border-b border-border bg-muted/20 px-4 py-1.5">
          <span className="shrink-0 text-xs font-medium text-muted-foreground">
            切换公司
          </span>
          <Select
            value={
              selectedCompanyId !== null ? String(selectedCompanyId) : undefined
            }
            onValueChange={(val) => setSelectedCompanyId(Number(val))}
          >
            <SelectTrigger className="h-7 w-auto min-w-[140px] max-w-[260px] text-xs">
              <SelectValue placeholder="选择公司" />
            </SelectTrigger>
            <SelectContent>
              {companies.map((company) => (
                <SelectItem key={company.id} value={String(company.id)}>
                  {company.name}
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
        </div>
      )}

      {/* ========== 赛道筛选栏（仅管理及以上角色可见；无赛道数据时整栏隐藏） ========== */}
      {(isManager || isSuperAdmin) && allSectors.length > 0 && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-border bg-background/50 px-4 py-1.5">
          <button
            type="button"
            onClick={() => setSectorFilter(null)}
            className={cn(
              "shrink-0 rounded-full px-2.5 py-0.5 text-xs font-medium transition-colors border",
              sectorFilter === null
                ? "bg-primary text-primary-foreground border-primary"
                : "bg-background text-muted-foreground hover:bg-muted border-border",
            )}
          >
            全部赛道
          </button>
          {shownSectors.map((s) => (
            <button
              type="button"
              key={s}
              onClick={() => setSectorFilter(sectorFilter === s ? null : s)}
              className={cn(
                "shrink-0 rounded-full px-2.5 py-0.5 text-xs font-medium transition-colors border",
                sectorFilter === s
                  ? "bg-indigo-600 text-white border-indigo-600"
                  : "bg-background text-muted-foreground hover:bg-muted border-border",
              )}
            >
              {s}
            </button>
          ))}
          {filterSettingsBtn(
            "sectors",
            allSectors.map((s) => ({ value: s, label: s })),
          )}
        </div>
      )}

      {/* ========== 人员过滤栏（仅管理及以上角色可见） ========== */}
      {(isManager || isSuperAdmin) && (
        <div className="flex shrink-0 flex-wrap items-center gap-1.5 border-b border-border bg-background/50 px-4 py-1.5">
          <button
            type="button"
            onClick={() => handleOwnerChange(null)}
            className={cn(
              "shrink-0 rounded-full px-2.5 py-0.5 text-xs font-medium transition-colors border",
              ownerFilter === null
                ? "bg-primary text-primary-foreground border-primary"
                : "bg-background text-muted-foreground hover:bg-muted border-border",
            )}
          >
            全部人员
          </button>
          {shownOwners.map((owner) => (
            <button
              type="button"
              key={owner.owner_id}
              title={owner.statusStyle.title}
              onClick={() => handleOwnerChange(owner.owner_id)}
              className={cn(
                "shrink-0 rounded-full px-2.5 py-0.5 text-xs font-medium transition-colors border",
                ownerFilter === owner.owner_id
                  ? "bg-primary text-primary-foreground border-primary"
                  : `${owner.statusStyle.bg} ${owner.statusStyle.color} ${owner.statusStyle.border} hover:opacity-80`,
              )}
            >
              {owner.owner_name}
            </button>
          ))}
          {usersLoading && visibleOwners.length === 0 && (
            <span className="shrink-0 text-xs text-muted-foreground/60">
              加载中...
            </span>
          )}
          {filterSettingsBtn(
            "owners",
            ownerStats.map((o) => ({
              value: String(o.owner_id),
              label: o.owner_name,
            })),
          )}
        </div>
      )}

      {/* ========== 平台过滤栏 ========== */}
      <div className="flex shrink-0 flex-wrap items-center gap-1 border-b border-border bg-muted/30 px-4 py-1.5">
        {shownPlatformStats.map((stat) => (
          <button
            type="button"
            key={stat.platform}
            onClick={() => handlePlatformChange(stat.platform)}
            className={cn(
              "shrink-0 flex items-center gap-1 rounded-full px-2.5 py-0.5 text-xs transition-colors",
              platformFilter === stat.platform
                ? "bg-blue-500 text-white font-medium"
                : "bg-blue-500/10 text-blue-600 hover:bg-blue-500/20 dark:text-blue-400",
            )}
          >
            {stat.platform === "all" ? (
              <LuGlobe className="h-3 w-3" />
            ) : (
              <span className="w-1.5 h-1.5 rounded-full bg-current opacity-70" />
            )}
            <span>{getPlatformLabel(stat.platform)}</span>
            <span
              className={cn(
                "font-medium",
                platformFilter === stat.platform
                  ? "text-white/90"
                  : "opacity-70",
              )}
            >
              {stat.count}
            </span>
          </button>
        ))}
        {filterSettingsBtn(
          "platforms",
          platformStats
            .filter((st) => st.platform !== "all")
            .map((st) => ({
              value: st.platform,
              label: getPlatformLabel(st.platform),
            })),
        )}
      </div>

      {/* ========== 搜索栏 ========== */}
      <div className="flex shrink-0 items-center gap-2 border-b border-border bg-background/30 px-4 py-2">
        <div className="relative flex-1 max-w-md">
          <LuSearch className="absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" />
          <Input
            placeholder="搜索账号名称、登录账号、归属人、备注..."
            value={keyword}
            onChange={handleSearchChange}
            className="h-8 pl-8 text-xs"
          />
        </div>
        <div className="flex items-center gap-1 text-xs text-muted-foreground">
          <span>共 {total} 条</span>
        </div>
        <div className="flex items-center gap-1">
          <Button
            size="sm"
            variant="outline"
            className="h-7 gap-1 text-xs"
            onClick={() => openAllForPlatform()}
            disabled={batchLaunching}
            title={
              "本地启动浏览器打开当前平台（" +
              getPlatformLabel(platformFilter) +
              "）的全部账号"
            }
          >
            {batchLaunching ? (
              <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
            ) : null}
            {platformFilter === "all"
              ? "打开全部账号"
              : `打开全部 ${getPlatformLabel(platformFilter)}`}
          </Button>
          <Button
            size="sm"
            variant="outline"
            className="h-7 gap-1 text-xs"
            onClick={() => checkAllHealthForPlatform()}
            disabled={healthBatchRunning}
            title="检测当前平台全部账号的 Cookie 健康，结果由各账号行的心跳图标颜色显示"
          >
            {healthBatchRunning ? (
              <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <LuHeartPulse className="h-3.5 w-3.5" />
            )}
            一键检测健康
          </Button>
          <button
            type="button"
            className={cn(
              "flex h-7 items-center gap-1 rounded-md border px-3 text-xs transition-colors",
              showChildrenFlat
                ? "border-primary bg-primary text-primary-foreground"
                : "border-border bg-background hover:bg-accent",
            )}
            onClick={toggleShowChildrenFlat}
            title="开启后子账号也会单独显示在列表里（默认折叠在母账号展开区）。仅影响显示，不改变母子关系。"
          >
            <LuUsers className="h-3.5 w-3.5" />
            子账号平铺
          </button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button
                size="sm"
                variant="outline"
                className="h-7 gap-1 text-xs"
                title="显示/隐藏表格列"
              >
                <LuSettings2 className="h-3.5 w-3.5" />
                列设置
              </Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-48">
              {[
                ["device_id", "手机编号"],
                ["followers", "粉丝量"],
                ["views_increment", "播放量"],
                ["account_name", "账号名称"],
                ["login_account", "登录账号"],
                ["login_password", "登录密码"],
                ["safe_link", "2FA"],
                ["bind_phone", "短信验证"],
                ["pay_info", "支付信息"],
                ["platform", "平台"],
                ["owner_name", "归属"],
                ["env_uuid", "环境"],
                ["proxy_node", "节点IP"],
                ["proxy_real_ip", "　└ 真实IP"],
                ["timezone", "时区"],
                ["cookie_updated_at", "Cookie更新"],
                ["remark_tags", "备注/标签/编辑"],
                ["actions", "操作"],
              ].map(([key, label]) => (
                <DropdownMenuItem
                  key={key}
                  className="gap-2"
                  onSelect={(e) => e.preventDefault()}
                  onClick={() =>
                    handleColumnVisibilityChange((v) => ({
                      ...v,
                      [key]: !v[key],
                    }))
                  }
                >
                  <Checkbox
                    checked={!!columnVisibility[key]}
                    className="h-3.5 w-3.5"
                  />
                  {label}
                </DropdownMenuItem>
              ))}
              <DropdownMenuSeparator />
              <div className="px-2 py-1.5 text-xs font-medium text-muted-foreground">
                播放量窗口
              </div>
              <div className="flex gap-1 px-2 pb-2">
                {(["24", "48", "72"] as const).map((m) => (
                  <button
                    key={m}
                    type="button"
                    className={cn(
                      "flex-1 rounded-md border px-2 py-1 text-xs transition-colors",
                      viewsMode === m
                        ? "border-primary bg-primary text-primary-foreground"
                        : "border-border hover:bg-accent",
                    )}
                    title={`播放量列显示过去 ${m} 小时新增`}
                    onClick={() => changeViewsMode(m)}
                  >
                    {m}h
                  </button>
                ))}
              </div>
              <DropdownMenuSeparator />
              <div className="px-2 py-1.5 text-xs font-medium text-muted-foreground">
                文字大小
              </div>
              <div className="flex gap-1 px-2 pb-2">
                {(
                  [
                    ["small", "小"],
                    ["medium", "中"],
                    ["large", "大"],
                  ] as const
                ).map(([size, label]) => (
                  <button
                    key={size}
                    type="button"
                    className={cn(
                      "flex-1 rounded-md border px-2 py-1 text-xs transition-colors",
                      cloudFontSize === size
                        ? "border-primary bg-primary text-primary-foreground"
                        : "border-border hover:bg-accent",
                    )}
                    onClick={() => handleFontSizeChange(size)}
                  >
                    {label}
                  </button>
                ))}
              </div>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </div>

      {/* ========== 表格 ========== */}
      <div className="min-h-0 flex-1 overflow-auto">
        {error && (
          <div className="flex flex-col items-center justify-center py-12 text-center">
            <div className="text-sm text-red-500 mb-2">加载失败</div>
            <div className="text-xs text-muted-foreground mb-4">{error}</div>
            <Button
              size="sm"
              variant="outline"
              onClick={() => void handleRefresh()}
            >
              重新加载
            </Button>
          </div>
        )}
        {isLoading && accounts.length === 0 && !error && (
          <div className="flex flex-col items-center justify-center py-12 text-center">
            <LuLoaderCircle className="h-8 w-8 animate-spin text-muted-foreground mb-2" />
            <div className="text-sm text-muted-foreground">加载中...</div>
          </div>
        )}
        {!isLoading && !error && accounts.length === 0 && (
          <div className="flex flex-col items-center justify-center py-12 text-center">
            <LuUsers className="h-12 w-12 text-muted-foreground/30 mb-2" />
            <div className="text-sm text-muted-foreground">暂无账号</div>
            <div className="text-xs text-muted-foreground/70 mt-1">
              点击右上角「添加账号」创建第一个账号
            </div>
          </div>
        )}
        {accounts.length > 0 && (
          <Table className="table-fixed" style={{ width: "auto" }}>
            <TableHeader className="sticky top-0 bg-background/80 backdrop-blur">
              {table.getHeaderGroups().map((headerGroup) => (
                <TableRow key={headerGroup.id}>
                  {headerGroup.headers.map((header) => (
                    <TableHead
                      key={header.id}
                      style={{ width: header.getSize() }}
                      className="h-8 text-xs font-medium"
                    >
                      {header.isPlaceholder
                        ? null
                        : flexRender(
                            header.column.columnDef.header,
                            header.getContext(),
                          )}
                    </TableHead>
                  ))}
                </TableRow>
              ))}
            </TableHeader>
            <TableBody>
              {table.getRowModel().rows.flatMap((row) => {
                const acc = row.original;
                const isChildRow =
                  (acc.parent_id != null && acc.parent_id > 0) ||
                  (acc.virtual_parent != null && acc.virtual_parent > 0);
                // 多母列表：子账号可在多个母账号下各出现一行（首母=parent_id，其余=virtual_parent）。
                // 展开归属用 virtual_parent ?? parent_id 定位到对应母账号的展开区。
                const parentKey = acc.virtual_parent ?? acc.parent_id;
                // 子账号行：默认只在其母账号处于展开状态时渲染（缩进显示）；
                // 「单独显示子账号」开关开启后平铺展示（不再折叠）；
                // 母账号不在当前结果集（被人员/平台筛选掉、或分页跨页切开）
                // 时也平铺显示——否则子账号会凭空消失（总数有、列表空）；
                // 搜索时不过滤（keyword 命中家族任一成员会返回整个家族，直接平铺展示，方便搜到子账号）；
                // 置顶行始终显示（置顶本身就是为了无视筛选把它钉在顶部）
                if (
                  isChildRow &&
                  !(isPinned(acc.id) && acc.virtual_parent == null)
                ) {
                  // 置顶豁免只针对真实行（virtual_parent 为空）：VP 附加行是
                  // 挂在各母账号展开区的「重复行」，须跟随对应母账号的展开状态，
                  // 否则置顶子账号会在收起的母账号下凭空常驻一行
                  if (
                    !keyword.trim() &&
                    !showChildrenFlat &&
                    parentKey != null &&
                    accountIdsInPage.has(parentKey) &&
                    !expandedAccountIds.has(parentKey)
                  ) {
                    return [];
                  }
                  // 归属人筛选（2026-12-01 用户拍板）：跨归属子账号只在展开区内显示。
                  // 母账号不在当前视图（被归属人筛选掉）时，真实子行不再平铺到顶层，
                  // 否则筛选「路家慧」顶层会出现中转站/bjz 挂载子号。VP 行只为页内
                  // 母账号生成、跟随展开区，不受此规则影响；搜索与「子账号平铺」开关
                  // 仍按原逻辑 bypass（查找场景宁可多显示）。
                  if (
                    ownerFilter != null &&
                    !keyword.trim() &&
                    !showChildrenFlat &&
                    acc.virtual_parent == null &&
                    parentKey != null &&
                    !accountIdsInPage.has(parentKey) &&
                    acc.owner_id != null &&
                    acc.owner_id !== ownerFilter
                  ) {
                    return [];
                  }
                }
                // 展开家族高亮（2026-12-01）：子账号行随其母账号取色；
                // 已展开且确有子账号的母账号行自身也取同色，展开区一眼成组
                const famColor = isChildRow
                  ? parentKey != null
                    ? familyColorById.get(parentKey)
                    : undefined
                  : expandedAccountIds.has(acc.id)
                    ? familyColorById.get(acc.id)
                    : undefined;
                return [
                  <TableRow
                    key={`${row.id}-${acc.virtual_parent ?? "x"}`}
                    data-acc-id={acc.id}
                    data-state={row.getIsSelected() && "selected"}
                    className={cn(
                      "group",
                      row.original.status === 1 &&
                        "text-emerald-600 dark:text-emerald-400",
                      isChildRow && (famColor ?? "bg-muted/30"),
                      // 展开母账号家族高亮：母账号与子账号同色，不同母账号不同色
                      famColor,
                      // 置顶行：明显金色底色 + 左侧金色竖条（2026-11-20 用户要求加深对比）
                      isPinned(acc.id) &&
                        "border-l-4 border-amber-500 bg-amber-400/25 dark:bg-amber-400/15",
                    )}
                  >
                    {row.getVisibleCells().map((cell) => (
                      <TableCell
                        key={cell.id}
                        style={{ width: cell.column.getSize() }}
                        className="py-1.5"
                      >
                        {flexRender(
                          cell.column.columnDef.cell,
                          cell.getContext(),
                        )}
                      </TableCell>
                    ))}
                  </TableRow>,
                ];
              })}
            </TableBody>
          </Table>
        )}
      </div>

      {/* ========== 底部分页栏 ========== */}
      <div className="flex shrink-0 items-center justify-between border-t border-border bg-background/50 px-4 py-2">
        <div className="text-xs text-muted-foreground">
          已选择 {selectedCount} 项
        </div>
        {selectedCount > 0 && (
          <div className="flex items-center gap-1.5">
            <Button
              variant="default"
              size="sm"
              className="h-7 gap-1 px-3 text-xs"
              disabled={isSavingProxy}
              onClick={() => void handleOpenProxyDialog(selectedAccounts)}
            >
              <LuNetwork className="h-3.5 w-3.5" />
              设置代理
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-7 gap-1 px-3 text-xs"
              disabled={isSavingProxy}
              onClick={() => void handleBatchClearProxy(selectedAccounts)}
            >
              <LuX className="h-3.5 w-3.5" />
              清除代理
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-7 gap-1 px-3 text-xs"
              disabled={isSettingOwner}
              onClick={() => {
                setOwnerDialogTargets(selectedAccounts);
                setOwnerDialogOpen(true);
              }}
            >
              <LuUserCheck className="h-3.5 w-3.5" />
              设置归属人
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-7 gap-1 px-3 text-xs"
              disabled={isSavingPhoneId}
              onClick={() => {
                setPhoneIdDialogTargets(selectedAccounts);
                setBatchPhoneId("");
                setBatchPhoneIds(
                  Object.fromEntries(
                    selectedAccounts.map((account) => [
                      account.id,
                      account.device_id || account.phone_id || "",
                    ]),
                  ),
                );
                setBatchPhoneIdMode("same");
                setPhoneIdDialogOpen(true);
              }}
            >
              <LuMonitor className="h-3.5 w-3.5" />
              {t("cloudAccountsPhoneId.title")}
            </Button>
            <Button
              variant="outline"
              size="sm"
              className="h-7 gap-1 px-3 text-xs"
              disabled={isSavingRemark}
              onClick={() => {
                setRemarkDialogTargets(selectedAccounts);
                setRemarkText("");
                setRemarkDialogOpen(true);
              }}
            >
              <LuStickyNote className="h-3.5 w-3.5" />
              添加备注
            </Button>
            <Button
              variant="ghost"
              size="sm"
              className="h-7 px-2 text-xs"
              onClick={() => setSelectedIds({})}
            >
              取消选择
            </Button>
          </div>
        )}
        <div className="flex items-center gap-1">
          <Select
            value={String(pageSize)}
            onValueChange={(v) => setPageSize(Number(v))}
          >
            <SelectTrigger className="h-7 w-fit whitespace-nowrap text-xs">
              <SelectValue />
            </SelectTrigger>
            <SelectContent>
              {[20, 50, 100, 200, 500, 1000].map((n) => (
                <SelectItem key={n} value={String(n)}>
                  {n} 条/页
                </SelectItem>
              ))}
            </SelectContent>
          </Select>
          <Button
            variant="outline"
            size="sm"
            className="h-7 w-7 p-0"
            disabled={currentPage <= 1 || isLoading}
            onClick={() => handlePageChange(currentPage - 1)}
          >
            <LuChevronLeft className="h-3.5 w-3.5" />
          </Button>
          <span className="px-2 text-xs text-muted-foreground">
            {currentPage} / {totalPages || 1}
          </span>
          <Button
            variant="outline"
            size="sm"
            className="h-7 w-7 p-0"
            disabled={currentPage >= totalPages || isLoading}
            onClick={() => handlePageChange(currentPage + 1)}
          >
            <LuChevronRight className="h-3.5 w-3.5" />
          </Button>
        </div>
      </div>
    </>
  );

  const ownerDialog = (
    <Dialog
      open={ownerDialogOpen}
      onOpenChange={(open) => !open && setOwnerDialogOpen(false)}
    >
      {/* 自定义标题栏自带关闭按钮：hideClose 隐藏 DialogContent 内置的右上角 X，避免出现两个 */}
      <DialogContent
        hideClose
        className="flex max-h-[70vh] w-[420px] max-w-[95vw] flex-col overflow-hidden p-0"
      >
        <div className="flex shrink-0 items-center justify-between border-b px-4 py-3">
          <div className="flex items-center gap-2">
            <LuUserCheck className="h-4 w-4 text-primary" />
            <span className="text-sm font-semibold">
              设置归属人 -
              {ownerDialogTargets.length === 1
                ? ` ${ownerDialogTargets[0]?.account_name}`
                : ` ${ownerDialogTargets.length} 个账号`}
            </span>
          </div>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setOwnerDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto p-2">
          {users.length === 0 ? (
            <div className="px-3 py-6 text-center text-xs text-muted-foreground">
              {usersLoading ? "成员列表加载中..." : "当前公司暂无成员列表"}
            </div>
          ) : (
            users.map((u) => (
              <button
                type="button"
                key={u.id}
                disabled={isSettingOwner}
                className="flex w-full items-center justify-between rounded-md px-3 py-2 text-left text-xs hover:bg-muted disabled:opacity-50"
                onClick={() => void handleBatchSetOwner(ownerDialogTargets, u)}
              >
                <span className="font-medium">
                  {u.real_name || u.username || `成员#${u.id}`}
                </span>
                {u.username && u.real_name && (
                  <span className="text-muted-foreground">{u.username}</span>
                )}
              </button>
            ))
          )}
        </div>
      </DialogContent>
    </Dialog>
  );

  const remarkDialog = (
    <Dialog
      open={remarkDialogOpen}
      onOpenChange={(open) => !open && setRemarkDialogOpen(false)}
    >
      <DialogContent className="flex w-[420px] max-w-[95vw] flex-col overflow-hidden p-0">
        <div className="flex shrink-0 items-center justify-between border-b px-4 py-3">
          <div className="flex items-center gap-2">
            <LuStickyNote className="h-4 w-4 text-primary" />
            <span className="text-sm font-semibold">
              添加备注 -
              {remarkDialogTargets.length === 1
                ? ` ${remarkDialogTargets[0]?.account_name}`
                : ` ${remarkDialogTargets.length} 个账号`}
            </span>
          </div>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setRemarkDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="flex flex-col gap-3 p-4">
          <Textarea
            value={remarkText}
            onChange={(e) => setRemarkText(e.target.value)}
            placeholder="输入备注内容"
            rows={4}
            disabled={isSavingRemark}
          />
          <div className="flex items-center gap-2 text-xs text-muted-foreground">
            <Checkbox
              checked={remarkAppend}
              onCheckedChange={(checked) => setRemarkAppend(checked === true)}
              disabled={isSavingRemark}
            />
            <span>追加到原备注（不勾选则覆盖）</span>
          </div>
          <Button
            size="sm"
            disabled={isSavingRemark || !remarkText.trim()}
            onClick={() => void handleBatchSetRemark()}
          >
            {isSavingRemark ? (
              <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <LuCheck className="h-3.5 w-3.5" />
            )}
            保存备注
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );

  const phoneIdDialog = (
    <Dialog
      open={phoneIdDialogOpen}
      onOpenChange={(open) => !open && setPhoneIdDialogOpen(false)}
    >
      {/* 自定义标题栏自带关闭按钮：hideClose 隐藏 DialogContent 内置的右上角 X，避免出现两个 */}
      <DialogContent
        hideClose
        className="flex max-h-[70vh] w-[520px] max-w-[95vw] flex-col overflow-hidden p-0"
      >
        <div className="flex shrink-0 items-center justify-between border-b px-4 py-3">
          <div className="flex items-center gap-2">
            <LuMonitor className="h-4 w-4 text-primary" />
            <span className="text-sm font-semibold">
              {t("cloudAccountsPhoneId.title")} -{" "}
              {t("cloudAccountsPhoneId.selectedCount", {
                count: phoneIdDialogTargets.length,
              })}
            </span>
          </div>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            disabled={isSavingPhoneId}
            onClick={() => setPhoneIdDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="min-h-0 space-y-4 overflow-y-auto p-4">
          <div className="flex gap-2">
            <Button
              variant={batchPhoneIdMode === "same" ? "default" : "outline"}
              size="sm"
              onClick={() => setBatchPhoneIdMode("same")}
              disabled={isSavingPhoneId}
            >
              {t("cloudAccountsPhoneId.same")}
            </Button>
            <Button
              variant={batchPhoneIdMode === "each" ? "default" : "outline"}
              size="sm"
              onClick={() => setBatchPhoneIdMode("each")}
              disabled={isSavingPhoneId}
            >
              {t("cloudAccountsPhoneId.each")}
            </Button>
          </div>
          {batchPhoneIdMode === "same" ? (
            <div className="space-y-2">
              <Label htmlFor="batch-phone-id">
                {t("cloudAccountsPhoneId.phoneId")}
              </Label>
              <Input
                id="batch-phone-id"
                value={batchPhoneId}
                onChange={(e) => setBatchPhoneId(e.target.value)}
                placeholder={t("cloudAccountsPhoneId.samePlaceholder")}
                disabled={isSavingPhoneId}
              />
            </div>
          ) : (
            <div className="space-y-3">
              {phoneIdDialogTargets.map((account) => (
                <div
                  key={account.id}
                  className="grid grid-cols-[minmax(0,1fr)_180px] items-center gap-3"
                >
                  <div className="min-w-0">
                    <div className="truncate text-sm">
                      {account.account_name || `#${account.id}`}
                    </div>
                    <div className="text-xs text-muted-foreground">
                      {account.login_account || "-"}
                    </div>
                  </div>
                  <Input
                    aria-label={`${account.account_name || account.id} ${t("cloudAccountsPhoneId.phoneId")}`}
                    value={batchPhoneIds[account.id] ?? ""}
                    onChange={(e) =>
                      setBatchPhoneIds((prev) => ({
                        ...prev,
                        [account.id]: e.target.value,
                      }))
                    }
                    disabled={isSavingPhoneId}
                  />
                </div>
              ))}
            </div>
          )}
          <p className="text-xs text-muted-foreground">
            {t("cloudAccountsPhoneId.hint")}
          </p>
          <Button
            size="sm"
            disabled={isSavingPhoneId || phoneIdDialogTargets.length === 0}
            onClick={() => void handleBatchSetPhoneId()}
          >
            {isSavingPhoneId ? (
              <LuLoaderCircle className="h-3.5 w-3.5 animate-spin" />
            ) : (
              <LuCheck className="h-3.5 w-3.5" />
            )}
            {t("cloudAccountsPhoneId.save")}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );

  const proxyDialog = (
    <Dialog
      open={proxyDialogOpen}
      onOpenChange={(open) => !open && setProxyDialogOpen(false)}
    >
      {/* 自定义标题栏自带关闭按钮：hideClose 隐藏 DialogContent 内置的右上角 X，避免出现两个 */}
      <DialogContent
        hideClose
        className="flex max-h-[92vh] w-[880px] max-w-[95vw] flex-col overflow-hidden p-0"
      >
        {/* 标题栏 */}
        <div className="flex shrink-0 items-center justify-between border-b px-4 py-3">
          <div className="flex items-center gap-2">
            <LuNetwork className="h-4 w-4 text-primary" />
            <span className="text-sm font-semibold">
              设置代理 -
              {proxyDialogTargets.length === 1
                ? ` ${proxyDialogTargets[0]?.account_name}` +
                  (proxyDialogTargets[0]?.device_id?.trim()
                    ? `（设备编号 ${proxyDialogTargets[0]?.device_id?.trim()}）`
                    : "")
                : ` ${proxyDialogTargets.length} 个账号`}
            </span>
          </div>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setProxyDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>

        {/* 同步云端代理提示 */}
        {proxyDialogLoading && (
          <div className="flex items-center justify-center gap-2 border-b px-4 py-2 text-xs text-muted-foreground">
            <span className="inline-block h-3 w-3 animate-spin rounded-full border-2 border-muted-foreground/30 border-t-muted-foreground" />
            正在同步云端代理列表...
          </div>
        )}

        {/* 设备 IP 映射提示（来自本地 SRC-IP-CIDR 清单，仅展示，不写入账号数据） */}
        {proxyDialogTargets.length === 1 && (
          <div className="flex shrink-0 items-center gap-2 border-b bg-accent/40 px-4 py-2 text-xs">
            <span className="text-muted-foreground">设备IP映射:</span>
            {srcIpRuleHint ? (
              <button
                type="button"
                title="点击复制"
                className="flex items-center gap-1 font-mono text-foreground hover:text-primary"
                onClick={() => {
                  navigator.clipboard.writeText(srcIpRuleHint);
                  showSuccessToast("已复制");
                }}
              >
                {srcIpRuleHint}
                <LuCopy className="h-3 w-3" />
              </button>
            ) : (
              <span className="text-muted-foreground">
                未匹配 (设备编号:{" "}
                {proxyDialogTargets[0]?.device_id?.trim() || "-"})
              </span>
            )}
            <Button
              variant="ghost"
              size="sm"
              className="ml-auto h-6 px-2 text-xs text-muted-foreground"
              onClick={async () => {
                if (!srcIpRulesOpen) {
                  // 打开时始终以云端公司 KV 为准（全公司共享一份），避免
                  // 多台电脑各留旧数据互相漂移；旧的用户级设置作为迁移源
                  let text = "";
                  try {
                    const remote = await invoke<string | null>(
                      "bwbrowser_get_company_setting",
                      { settingKey: "src_ip_rules" },
                    );
                    if (remote?.trim()) {
                      text = remote;
                    } else {
                      // 迁移：公司 KV 还没有 → 继承旧的用户级设置
                      const legacy = await invoke<string | null>(
                        "bwbrowser_get_user_setting",
                        { settingKey: "src_ip_rules" },
                      );
                      if (legacy?.trim()) {
                        text = legacy;
                        await invoke("bwbrowser_save_company_setting", {
                          settingKey: "src_ip_rules",
                          data: legacy,
                        });
                      }
                    }
                  } catch {
                    // 未登录或网络失败 → 退回本机缓存，让用户手动粘贴
                    text = loadSrcIpRulesText();
                  }
                  localStorage.setItem(SRC_IP_RULES_KEY, text);
                  setSrcIpRulesText(text);
                }
                setSrcIpRulesOpen(!srcIpRulesOpen);
              }}
            >
              <LuWrench className="mr-1 h-3 w-3" />
              映射表
            </Button>
          </div>
        )}
        {srcIpRulesOpen && (
          <div className="shrink-0 border-b px-4 py-2">
            <textarea
              value={srcIpRulesText}
              onChange={(e) => setSrcIpRulesText(e.target.value)}
              placeholder="粘贴 SRC-IP-CIDR 清单，每行: SRC-IP-CIDR,192.168.168.5/32,us031-70.39.192.115"
              className="h-40 w-full resize-y rounded border bg-background p-2 font-mono text-xs"
            />
            <div className="mt-2 flex items-center gap-2">
              <Button
                size="sm"
                className="h-7 px-3 text-xs"
                onClick={async () => {
                  const text = srcIpRulesText;
                  localStorage.setItem(SRC_IP_RULES_KEY, text);
                  setSrcIpRuleHint(computeSrcIpRuleHint(proxyDialogTargets[0]));
                  setSrcIpRulesOpen(false);
                  try {
                    await invoke("bwbrowser_save_company_setting", {
                      settingKey: "src_ip_rules",
                      data: text,
                    });
                    showSuccessToast("映射表已保存（全公司共享）");
                  } catch {
                    showSuccessToast(
                      "映射表已保存本机，云端同步失败（仅管理员/经理可保存）",
                    );
                  }
                }}
              >
                保存
              </Button>
              <Button
                variant="ghost"
                size="sm"
                className="h-7 px-3 text-xs"
                onClick={() => setSrcIpRulesOpen(false)}
              >
                取消
              </Button>
              <span className="text-xs text-muted-foreground">
                保存后同步到云端账号，换电脑登录可用
              </span>
            </div>
          </div>
        )}

        {/* 搜索栏 */}
        <div className="flex shrink-0 items-center gap-2 border-b px-4 py-2">
          {/* 超管：切换节点浏览公司（可跨公司给账号选节点） */}
          {isSuperAdmin && companies.length > 0 && (
            <Select
              value={
                proxyNodeCompanyId !== null
                  ? String(proxyNodeCompanyId)
                  : undefined
              }
              onValueChange={(val) => {
                const cid = Number(val);
                setProxyNodeCompanyId(cid);
                // 切换公司后原选中节点不适用，回直连并重置搜索/翻页
                setSelectedProxyId("__direct__");
                setProxySearchQuery("");
                setProxyPage(0);
                void refreshCloudProxyList(cid);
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
              value={proxySearchQuery}
              onChange={(e) => {
                setProxySearchQuery(e.target.value);
                setProxyPage(0);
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
            onClick={() => void refreshCloudProxyList()}
          >
            <LuRefreshCw className="h-3 w-3" />
            刷新
          </Button>
          <Button
            size="sm"
            className="h-8 gap-1 text-xs"
            onClick={() => setCreateProxyDialogOpen(true)}
          >
            <LuPlus className="h-3 w-3" />
            创建节点
          </Button>
          <Button
            size="sm"
            variant="outline"
            className="h-8 gap-1 text-xs"
            onClick={() => {
              setBatchProxyText("");
              setBatchProxyDialogOpen(true);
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
                        proxyPageData.length > 0 &&
                        proxyPageData.every((p) => p.id === selectedProxyId)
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
                {/* 不使用代理（直连）选项 */}
                <tr
                  onClick={() => setSelectedProxyId("__direct__")}
                  className={cn(
                    "cursor-pointer border-b transition-colors",
                    selectedProxyId === "__direct__"
                      ? "bg-primary/5"
                      : "hover:bg-muted/30",
                  )}
                >
                  <td className="px-3 py-2">
                    <Checkbox
                      checked={selectedProxyId === "__direct__"}
                      onCheckedChange={() => setSelectedProxyId("__direct__")}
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
                    {selectedProxyId === "__direct__" && (
                      <LuCheck className="h-3.5 w-3.5 text-primary" />
                    )}
                  </td>
                </tr>
                {proxyPageData.map((proxy) => {
                  const isSelected = selectedProxyId === proxy.id;
                  return (
                    <tr
                      key={proxy.id}
                      onClick={() => setSelectedProxyId(proxy.id)}
                      className={cn(
                        "cursor-pointer border-b transition-colors",
                        isSelected ? "bg-primary/5" : "hover:bg-muted/30",
                      )}
                    >
                      <td className="px-3 py-2">
                        <Checkbox
                          checked={isSelected}
                          onCheckedChange={() => setSelectedProxyId(proxy.id)}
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
                          // 匹配 key 与 proxyUsage Map 同口径（proxyNodeKey）：
                          // 有凭据时带上用户名/密码，避免同 ip:port 不同凭据的节点互串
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
                          const usageList = key
                            ? proxyUsage.get(key)
                            : undefined;
                          if (!usageList || usageList.length === 0) {
                            return (
                              <span className="text-[11px] text-muted-foreground/60">
                                未使用
                              </span>
                            );
                          }
                          // 列内只显示平台+数量；悬停 title 显示明细：手机编号 归属人 账号名 平台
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
                                  <span className="font-medium">{ps}</span> {n}{" "}
                                  个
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
                          const check = proxyCheckResults.get(proxy.id);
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
                              setEditCloudProxy(proxy);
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
                                if (selectedProxyId === proxy.id) {
                                  setSelectedProxyId(null);
                                }
                                showSuccessToast("节点已删除");
                                void refreshCloudProxyList();
                              } catch (err) {
                                showErrorToast(
                                  `删除失败: ${translateBackendError(t, err)}`,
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
                disabled={proxyCurrentPage === 0}
                onClick={() => setProxyPage(proxyCurrentPage - 1)}
              >
                <LuChevronLeft className="h-3 w-3" />
              </Button>
              <span className="px-1 text-xs text-muted-foreground">
                {proxyCurrentPage + 1} / {proxyTotalPages}
              </span>
              <Button
                variant="outline"
                size="sm"
                className="h-6 w-6 p-0"
                disabled={proxyCurrentPage >= proxyTotalPages - 1}
                onClick={() => setProxyPage(proxyCurrentPage + 1)}
              >
                <LuChevronRight className="h-3 w-3" />
              </Button>
            </div>
          </div>
          <div className="flex items-center gap-3">
            {selectedProxyId === "__direct__" && (
              <span className="text-xs text-muted-foreground">
                已选择：不使用代理（直连）
              </span>
            )}
            {selectedProxy && selectedProxyId !== "__direct__" && (
              <span className="text-xs text-muted-foreground">
                已选择：{selectedProxy.name}~{selectedProxy.proxy_settings.host}
              </span>
            )}
            <div className="flex gap-2">
              <Button
                variant="outline"
                size="sm"
                className="h-7"
                onClick={() => setProxyDialogOpen(false)}
                disabled={isSavingProxy}
              >
                取消
              </Button>
              <Button
                size="sm"
                className="h-7"
                onClick={handleSaveAccountProxy}
                disabled={!selectedProxyId || isSavingProxy}
              >
                {isSavingProxy ? "保存中..." : "设置"}
              </Button>
            </div>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );

  const createProxyDialog = (
    <ProxyFormDialog
      isOpen={createProxyDialogOpen}
      onClose={() => setCreateProxyDialogOpen(false)}
      onSave={handleCreateCloudProxy}
      saveLabel="创建到云端"
    />
  );

  const batchProxyDialog = (
    <Dialog
      open={batchProxyDialogOpen}
      onOpenChange={(open) => {
        if (!isBatchImporting) setBatchProxyDialogOpen(open);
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
          value={batchProxyText}
          onChange={(e) => setBatchProxyText(e.target.value)}
          placeholder={
            "socks5://proxy-64577:b31c1468de408406@123.99.195.199:12472\nsocks5://user2:pass2@123.99.195.199:12472"
          }
          className="min-h-[220px] font-mono text-xs"
          disabled={isBatchImporting}
        />
        <DialogFooter>
          <Button
            variant="outline"
            onClick={() => setBatchProxyDialogOpen(false)}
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
  );

  const editCloudProxyDialog = (
    <ProxyFormDialog
      isOpen={editCloudProxy !== null}
      editingProxy={editCloudProxy}
      onClose={() => setEditCloudProxy(null)}
      onSave={handleEditCloudProxySave}
      saveLabel={isSavingEditProxy ? "保存并切换中..." : "保存并切换绑定账号"}
    />
  );

  const envDialog = (
    <Dialog
      open={envDialogOpen}
      onOpenChange={(open) => !open && setEnvDialogOpen(false)}
    >
      <DialogContent className="w-[600px] max-w-[90vw] p-0 overflow-hidden">
        <div className="flex items-center justify-between border-b px-4 py-3">
          <div className="flex items-center gap-2">
            <LuMonitor className="h-4 w-4 text-primary" />
            <span className="text-sm font-semibold">
              环境绑定 - {envDialogAccount?.account_name}
            </span>
          </div>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setEnvDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="max-h-[400px] overflow-y-auto p-3">
          {envLoading ? (
            <div className="flex items-center justify-center py-8">
              <LuLoaderCircle className="h-5 w-5 animate-spin text-muted-foreground" />
            </div>
          ) : cloudEnvs.length === 0 ? (
            <div className="p-6 text-center text-sm text-muted-foreground">
              暂无可用环境，请在环境中心创建
            </div>
          ) : (
            <table className="w-full">
              <thead className="sticky top-0 bg-muted/50">
                <tr className="border-b">
                  <th className="w-8 px-2 py-2"></th>
                  <th className="px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                    环境名称
                  </th>
                  <th className="px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                    浏览器
                  </th>
                  <th className="px-2 py-2 text-left text-xs font-medium text-muted-foreground">
                    UUID
                  </th>
                </tr>
              </thead>
              <tbody>
                {cloudEnvs.map((env) => (
                  <tr
                    key={env.env_uuid}
                    onClick={() => setSelectedEnvUuid(env.env_uuid)}
                    className={cn(
                      "cursor-pointer border-b transition-colors",
                      selectedEnvUuid === env.env_uuid
                        ? "bg-primary/5"
                        : "hover:bg-muted/30",
                    )}
                  >
                    <td className="px-2 py-2">
                      <Checkbox
                        checked={selectedEnvUuid === env.env_uuid}
                        onCheckedChange={() => setSelectedEnvUuid(env.env_uuid)}
                      />
                    </td>
                    <td className="px-2 py-2 text-xs font-medium">
                      {env.name}
                    </td>
                    <td className="px-2 py-2 text-[11px] text-muted-foreground">
                      {env.browser_type}
                    </td>
                    <td className="px-2 py-2 font-mono text-[11px] text-muted-foreground">
                      {env.env_uuid.slice(0, 8)}...
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
        <div className="flex items-center justify-between border-t px-4 py-2">
          <Button
            variant="ghost"
            size="sm"
            className="h-7"
            onClick={() => setSelectedEnvUuid(null)}
            disabled={!selectedEnvUuid || codeSaving}
          >
            清除绑定
          </Button>
          <div className="flex gap-2">
            <Button
              variant="outline"
              size="sm"
              className="h-7"
              onClick={() => setEnvDialogOpen(false)}
              disabled={codeSaving}
            >
              取消
            </Button>
            <Button
              size="sm"
              className="h-7"
              onClick={() => void handleSaveEnvBinding()}
              disabled={codeSaving}
            >
              {codeSaving ? "保存中..." : "保存"}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );

  // 环境列下拉：编辑该账号已绑定环境的表单弹窗
  const boundEnvDialog = (
    <EnvFormDialog
      isOpen={boundEnvFormOpen}
      onClose={() => setBoundEnvFormOpen(false)}
      editingEnv={boundEnvTarget}
      onSaved={() => {
        setBoundEnvFormOpen(false);
        void refresh();
      }}
    />
  );

  // 编辑账号对话框
  const editAccountDialog = (
    <Dialog
      open={editDialogOpen}
      onOpenChange={(open) => !open && setEditDialogOpen(false)}
      nonModal
    >
      <DialogContent className="w-[860px] max-w-[92vw] p-0 overflow-hidden max-h-[85vh] flex flex-col">
        <div className="flex items-center justify-between border-b px-4 py-3 flex-shrink-0">
          <span className="text-sm font-semibold">
            编辑账号 - {editAccount?.account_name}
          </span>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setEditDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="space-y-4 p-4 overflow-y-auto">
          {editLoading ? (
            <div className="flex items-center justify-center py-12">
              <div className="h-6 w-6 animate-spin rounded-full border-2 border-primary border-t-transparent" />
            </div>
          ) : (
            <>
              {/* 基本信息 */}
              <div className="space-y-2">
                <div className="text-xs font-semibold text-muted-foreground">
                  基本信息
                </div>
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-3">
                    <div className="space-y-1">
                      <div className="text-xs font-medium">手机编号</div>
                      <Input
                        value={editForm.device_id}
                        onChange={(e) =>
                          setEditForm((p) => ({
                            ...p,
                            device_id: e.target.value,
                          }))
                        }
                        disabled={!editPerms.canEditAll}
                        className={cn(
                          !editPerms.canEditAll && "bg-muted opacity-70",
                        )}
                      />
                    </div>
                    {(editForm.platform === "youtube" ||
                      editForm.platform === "YouTube") && (
                      <div className="space-y-1">
                        <div className="text-xs font-medium">
                          ▶ YouTube Channel ID
                        </div>
                        <Input
                          value={editForm.channel_id}
                          onChange={(e) =>
                            setEditForm((p) => ({
                              ...p,
                              channel_id: e.target.value,
                            }))
                          }
                          placeholder="UC 开头的频道 ID"
                        />
                      </div>
                    )}
                  </div>
                  <div className="space-y-3">
                    <div className="space-y-1">
                      <div className="text-xs font-medium">账号名称</div>
                      <Input
                        value={editForm.account_name}
                        onChange={(e) =>
                          setEditForm((p) => ({
                            ...p,
                            account_name: e.target.value,
                          }))
                        }
                        disabled={!editPerms.canEditAll}
                        className={cn(
                          !editPerms.canEditAll && "bg-muted opacity-70",
                        )}
                      />
                    </div>
                    <div className="space-y-1">
                      <div className="text-xs font-medium">平台用户名</div>
                      <Input
                        value={editForm.pure_username}
                        onChange={(e) =>
                          setEditForm((p) => ({
                            ...p,
                            pure_username: e.target.value,
                          }))
                        }
                        placeholder="平台用户名"
                        disabled={!editPerms.canEditAll}
                        className={cn(
                          !editPerms.canEditAll && "bg-muted opacity-70",
                        )}
                      />
                    </div>
                  </div>
                </div>
                {/* 子母账号（只读，默认折叠）：母=本账号挂在谁名下（琥珀），子=挂在谁名下的是本账号（蓝）。
                    关系是网状的——A 是 B 的母、B 也是 C 的母、C 甚至可以是 A 的母，两边各自展示完整链条 */}
                {(editAccount?.parent_accounts?.length ||
                  editAccount?.parent_names ||
                  (childAccountsByParent.get(editAccount?.id ?? -1)?.length ??
                    0) > 0) && (
                  <div className="space-y-2">
                    <button
                      type="button"
                      className="flex items-center gap-1.5 text-left"
                      onClick={() => setEditParentFolded((p) => !p)}
                    >
                      <LuChevronDown
                        className={cn(
                          "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
                          editParentFolded && "-rotate-90",
                        )}
                      />
                      <span className="text-xs font-medium">
                        🧬 子母账号
                        {(editAccount?.parent_accounts?.length ?? 0) > 0 &&
                        (childAccountsByParent.get(editAccount?.id ?? -1)
                          ?.length ?? 0) > 0
                          ? `（母 ${editAccount?.parent_accounts?.length ?? 0} · 子 ${childAccountsByParent.get(editAccount?.id ?? -1)?.length ?? 0}）`
                          : (editAccount?.parent_accounts?.length ?? 0) > 0
                            ? `（母 ${editAccount?.parent_accounts?.length ?? 0}）`
                            : `（子 ${childAccountsByParent.get(editAccount?.id ?? -1)?.length ?? 0}）`}
                      </span>
                    </button>
                    {!editParentFolded && (
                      <>
                        {/* 👑 母账号：本账号挂在谁名下 */}
                        {(editAccount?.parent_accounts?.length
                          ? editAccount.parent_accounts
                          : editAccount?.parent_names
                            ? [{ account_name: editAccount.parent_names }]
                            : []
                        ).map((p, pi) => (
                          <div
                            key={`p${pi}`}
                            className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded border border-amber-200 bg-amber-50 px-2.5 py-1.5 dark:border-amber-500/20 dark:bg-amber-500/10"
                          >
                            <span className="text-xs font-semibold text-amber-700 dark:text-amber-400">
                              👑 母账号
                              {editAccount?.parent_accounts &&
                              editAccount.parent_accounts.length > 1
                                ? ` ${pi + 1}`
                                : ""}
                            </span>
                            <span
                              className="text-xs font-medium text-amber-700 dark:text-amber-400"
                              title={p.account_name}
                            >
                              {p.account_name || "-"}
                              {p.id ? (
                                <span className="ml-1 text-[10px] text-muted-foreground">
                                  #{p.id}
                                </span>
                              ) : null}
                            </span>
                            {p.device_id ? (
                              <span className="text-xs text-muted-foreground">
                                📱{" "}
                                <button
                                  type="button"
                                  className="font-mono hover:text-foreground"
                                  title="点击复制手机编号"
                                  onClick={() =>
                                    void navigator.clipboard?.writeText(
                                      p.device_id || "",
                                    )
                                  }
                                >
                                  {p.device_id}
                                </button>
                              </span>
                            ) : null}
                            {p.login_account ? (
                              <span className="text-xs text-muted-foreground">
                                登录:{" "}
                                <button
                                  type="button"
                                  className="font-mono hover:text-foreground"
                                  title="点击复制登录账号"
                                  onClick={() =>
                                    void navigator.clipboard?.writeText(
                                      p.login_account || "",
                                    )
                                  }
                                >
                                  {p.login_account}
                                </button>
                              </span>
                            ) : null}
                            {p.owner_name ? (
                              <span className="text-xs text-muted-foreground">
                                归属: {p.owner_name}
                              </span>
                            ) : null}
                            {p.account_name ? (
                              <button
                                type="button"
                                className="ml-auto rounded px-1.5 py-0.5 text-[10px] text-primary transition-colors hover:bg-primary/10"
                                title={`快速定位母账号：${p.account_name}${p.id ? ` (#${p.id})` : ""}——滚动到该行并高亮`}
                                onClick={() => {
                                  // 快速定位到母账号行：不在当前列表时先按名搜出家族（服务端家族搜索
                                  // 会把母账号一起返回），列表数据刷新后自动滚动+高亮
                                  setEditDialogOpen(false);
                                  if (
                                    p.id != null &&
                                    !accounts.some((x) => x.id === p.id)
                                  ) {
                                    setKeyword(p.account_name || "");
                                  }
                                  setLocateTargetId(p.id ?? null);
                                }}
                              >
                                🔍 定位
                              </button>
                            ) : null}
                          </div>
                        ))}
                        {/* 🧩 子账号：挂在本账号名下的账号（蓝色系区分方向） */}
                        {(
                          childAccountsByParent.get(editAccount?.id ?? -1) ?? []
                        ).map((c) => (
                          <div
                            key={`c${c.id}`}
                            className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded border border-blue-200 bg-blue-50 px-2.5 py-1.5 dark:border-blue-500/20 dark:bg-blue-500/10"
                          >
                            <span className="text-xs font-semibold text-blue-700 dark:text-blue-400">
                              🧩 子账号
                            </span>
                            <span
                              className="text-xs font-medium text-blue-700 dark:text-blue-400"
                              title={c.account_name}
                            >
                              {c.account_name || "-"}
                              {c.id ? (
                                <span className="ml-1 text-[10px] text-muted-foreground">
                                  #{c.id}
                                </span>
                              ) : null}
                            </span>
                            {c.device_id ? (
                              <span className="text-xs text-muted-foreground">
                                📱{" "}
                                <button
                                  type="button"
                                  className="font-mono hover:text-foreground"
                                  title="点击复制手机编号"
                                  onClick={() =>
                                    void navigator.clipboard?.writeText(
                                      c.device_id || "",
                                    )
                                  }
                                >
                                  {c.device_id}
                                </button>
                              </span>
                            ) : null}
                            {c.login_account ? (
                              <span className="text-xs text-muted-foreground">
                                登录:{" "}
                                <button
                                  type="button"
                                  className="font-mono hover:text-foreground"
                                  title="点击复制登录账号"
                                  onClick={() =>
                                    void navigator.clipboard?.writeText(
                                      c.login_account || "",
                                    )
                                  }
                                >
                                  {c.login_account}
                                </button>
                              </span>
                            ) : null}
                            {c.owner_name ? (
                              <span className="text-xs text-muted-foreground">
                                归属: {c.owner_name}
                              </span>
                            ) : null}
                            <button
                              type="button"
                              className="ml-auto rounded px-1.5 py-0.5 text-[10px] text-primary transition-colors hover:bg-primary/10"
                              title={`快速定位子账号：${c.account_name}${c.id ? ` (#${c.id})` : ""}——滚动到该行并高亮`}
                              onClick={() => {
                                setEditDialogOpen(false);
                                if (!accounts.some((x) => x.id === c.id)) {
                                  setKeyword(c.account_name || "");
                                }
                                setLocateTargetId(c.id);
                              }}
                            >
                              🔍 定位
                            </button>
                          </div>
                        ))}
                      </>
                    )}
                  </div>
                )}
                <div className="space-y-2 rounded-md border border-dashed p-2.5">
                  <button
                    type="button"
                    className="flex w-full items-center gap-1.5 text-left"
                    onClick={() => setEditStartUrlsFolded((p) => !p)}
                  >
                    <LuChevronDown
                      className={cn(
                        "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
                        editStartUrlsFolded && "-rotate-90",
                      )}
                    />
                    <span className="text-xs font-medium">🚀 启动网址</span>
                  </button>
                  {!editStartUrlsFolded && (
                    <>
                      <button
                        type="button"
                        className="flex items-center gap-2"
                        onClick={() =>
                          setEditStartUrls((p) => ({
                            ...p,
                            includePlatform: !p.includePlatform,
                          }))
                        }
                      >
                        <Checkbox
                          checked={editStartUrls.includePlatform}
                          onCheckedChange={(v) =>
                            setEditStartUrls((p) => ({
                              ...p,
                              includePlatform: v === true,
                            }))
                          }
                        />
                        <span className="text-xs">打开默认平台网址</span>
                      </button>
                      {editStartUrls.urls.length > 0 && (
                        <div className="space-y-1.5">
                          {editStartUrls.urls.map((url) => (
                            <div
                              key={url}
                              className="flex items-center gap-2 rounded border px-2 py-1.5"
                            >
                              <span
                                className="min-w-0 flex-1 truncate text-xs"
                                title={url}
                              >
                                {url}
                              </span>
                              <button
                                type="button"
                                className="text-muted-foreground transition-colors hover:text-destructive"
                                onClick={() =>
                                  setEditStartUrls((p) => ({
                                    ...p,
                                    urls: p.urls.filter((u) => u !== url),
                                  }))
                                }
                                title="删除该网址"
                              >
                                <LuTrash2 className="h-3.5 w-3.5" />
                              </button>
                            </div>
                          ))}
                        </div>
                      )}
                      <div className="flex flex-wrap gap-1.5">
                        {COMMON_START_URLS.map((c) => {
                          const added = editStartUrls.urls.includes(c.url);
                          return (
                            <button
                              key={c.url}
                              type="button"
                              className={cn(
                                "rounded-full border px-2 py-0.5 text-[11px] transition-colors",
                                added
                                  ? "border-primary/40 bg-primary/10 text-primary"
                                  : "text-muted-foreground hover:border-primary/40 hover:text-foreground",
                              )}
                              onClick={() =>
                                setEditStartUrls((p) =>
                                  added
                                    ? p
                                    : { ...p, urls: [...p.urls, c.url] },
                                )
                              }
                              disabled={added}
                              title={c.url}
                            >
                              {added ? "已添加 · " : "+ "}
                              {c.label}
                            </button>
                          );
                        })}
                      </div>
                      <div className="flex items-center gap-2">
                        <Input
                          value={editStartUrlInput}
                          onChange={(e) => setEditStartUrlInput(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") {
                              e.preventDefault();
                              addEditStartUrl();
                            }
                          }}
                          placeholder="输入网址，如 https://www.example.com"
                          className="h-8 text-xs"
                        />
                        <Button
                          variant="outline"
                          size="sm"
                          className="h-8 shrink-0 text-xs"
                          onClick={addEditStartUrl}
                          disabled={!editStartUrlInput.trim()}
                        >
                          <LuPlus className="mr-1 h-3.5 w-3.5" />
                          添加
                        </Button>
                      </div>
                      <div className="text-[11px] text-muted-foreground">
                        启动浏览器时同时打开这些网址，保存后云端生效（对所有设备）
                      </div>
                    </>
                  )}
                </div>
                <div className="space-y-2 rounded-md border border-dashed p-2.5">
                  <button
                    type="button"
                    className="flex w-full items-center gap-1.5 text-left"
                    onClick={() => setEditTogglesFolded((p) => !p)}
                  >
                    <LuChevronDown
                      className={cn(
                        "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
                        editTogglesFolded && "-rotate-90",
                      )}
                    />
                    <span className="text-xs font-medium">
                      ⚙️ 功能开关（硬件加速 / 视频嗅探 / Cookie / 用户数据）
                    </span>
                  </button>
                  {!editTogglesFolded && (
                    <div className="grid grid-cols-3 gap-3">
                      <button
                        type="button"
                        className="flex items-center gap-2"
                        onClick={() =>
                          setEditForm((p) => ({
                            ...p,
                            gpu_acceleration: !p.gpu_acceleration,
                          }))
                        }
                      >
                        <Checkbox
                          checked={editForm.gpu_acceleration}
                          onCheckedChange={(v) =>
                            setEditForm((p) => ({
                              ...p,
                              gpu_acceleration: v === true,
                            }))
                          }
                        />
                        <span className="text-xs">硬件加速</span>
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <LuInfo className="h-3 w-3 shrink-0 text-muted-foreground" />
                          </TooltipTrigger>
                          <TooltipContent>
                            启动时开启合成/光栅化加速（滚动、视频更流畅）；WebGL
                            仍走指纹伪装的软件渲染，防关联不受影响；保存后云端生效（对所有设备）
                          </TooltipContent>
                        </Tooltip>
                      </button>
                      <button
                        type="button"
                        className="flex items-center gap-2"
                        onClick={() =>
                          setEditForm((p) => ({
                            ...p,
                            video_sniffer: !p.video_sniffer,
                          }))
                        }
                      >
                        <Checkbox
                          checked={editForm.video_sniffer}
                          onCheckedChange={(v) =>
                            setEditForm((p) => ({
                              ...p,
                              video_sniffer: v === true,
                            }))
                          }
                        />
                        <span className="text-xs">视频嗅探</span>
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <LuInfo className="h-3 w-3 shrink-0 text-muted-foreground" />
                          </TooltipTrigger>
                          <TooltipContent>
                            开启后该账号浏览器注入嗅探扩展，页面右下角出现视频下载按钮。默认关闭，云端保存、即时生效
                          </TooltipContent>
                        </Tooltip>
                      </button>
                      {/* Cookie 来源 + 提取Cookie到服务器（同一格：开关在左，提取在其右侧） */}
                      <div className="flex items-center gap-2">
                        <button
                          type="button"
                          className="flex items-center gap-2"
                          onClick={() =>
                            setEditForm((p) => ({
                              ...p,
                              cookie_source: !p.cookie_source,
                            }))
                          }
                        >
                          <Checkbox
                            checked={editForm.cookie_source}
                            onCheckedChange={(v) =>
                              setEditForm((p) => ({
                                ...p,
                                cookie_source: v === true,
                              }))
                            }
                          />
                          <span className="text-xs">Cookie 来源</span>
                          <Tooltip>
                            <TooltipTrigger asChild>
                              <LuInfo className="h-3 w-3 shrink-0 text-muted-foreground" />
                            </TooltipTrigger>
                            <TooltipContent>
                              作为视频下载的 Cookie
                              来源账号。可开启多个，按开启先后作为优先级，前面取不到
                              Cookie 自动回退到下一个。开启后该浏览器的所有网站
                              Cookie
                              会自动备份到云端，换电脑启动时自动恢复登录态
                              （本地有 Cookie
                              时以本地为准）。默认关闭，云端保存、即时生效
                            </TooltipContent>
                          </Tooltip>
                        </button>
                        <span className="h-3 w-3 shrink-0 bg-border" />
                        {/* 共享Cookie（登记式：开关=进公司共享池，快照由退出自动回传保鲜） */}
                        <button
                          type="button"
                          className="flex items-center gap-2"
                          onClick={() =>
                            setEditForm((p) => ({
                              ...p,
                              shared_cookie: !p.shared_cookie,
                            }))
                          }
                        >
                          <Checkbox
                            checked={editForm.shared_cookie}
                            onCheckedChange={(v) =>
                              setEditForm((p) => ({
                                ...p,
                                shared_cookie: v === true,
                              }))
                            }
                          />
                          <span className="text-xs">共享Cookie</span>
                          <Tooltip>
                            <TooltipTrigger asChild>
                              <LuInfo className="h-3 w-3 shrink-0 text-muted-foreground" />
                            </TooltipTrigger>
                            <TooltipContent>
                              开启后该账号登记进公司共享池（按公司×平台隔离）：
                              其他成员视频下载没有可用 Cookie
                              时自动借用该账号的云端登录态（走该账号的代理节点）。
                              Cookie
                              由浏览器退出自动回传持续保鲜，无需手动上传；
                              被借用失败时会标记该账号，下次打开浏览器自动强制回传修复。
                            </TooltipContent>
                          </Tooltip>
                        </button>
                      </div>
                      {/* 用户数据（密码管理工具 + 书签同步合并总开关，两者一并切换） */}
                      <button
                        type="button"
                        className="flex items-center gap-2"
                        onClick={() => {
                          const next = !(
                            editForm.password_manager || editForm.bookmark_sync
                          );
                          setEditForm((p) => ({
                            ...p,
                            password_manager: next,
                            bookmark_sync: next,
                          }));
                        }}
                      >
                        <Checkbox
                          checked={
                            editForm.password_manager || editForm.bookmark_sync
                          }
                          onCheckedChange={(v) =>
                            setEditForm((p) => ({
                              ...p,
                              password_manager: v === true,
                              bookmark_sync: v === true,
                            }))
                          }
                        />
                        <span className="text-xs">用户数据</span>
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <LuInfo className="h-3 w-3 shrink-0 text-muted-foreground" />
                          </TooltipTrigger>
                          <TooltipContent>
                            开启后启用该账号浏览器的保存密码与自动登录（密码同步云端跨设备），并从云端同步书签与浏览历史；开启后可在下方一键导入本机浏览器的书签与密码
                          </TooltipContent>
                        </Tooltip>
                      </button>
                    </div>
                  )}
                </div>
                {/* 浏览器扩展（按账号勾选，保存时与主保存一起提交） */}
                <div className="space-y-1.5 rounded-md border border-dashed p-2.5">
                  <button
                    type="button"
                    className="flex w-full items-center gap-1.5 text-left"
                    onClick={() => setEditExtsFolded((p) => !p)}
                  >
                    <LuChevronDown
                      className={cn(
                        "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
                        editExtsFolded && "-rotate-90",
                      )}
                    />
                    <span className="text-xs font-medium">🧩 浏览器扩展</span>
                  </button>
                  {!editExtsFolded && (
                    <>
                      <div className="flex items-center gap-1.5">
                        <span className="text-xs font-medium">浏览器扩展</span>
                        <Tooltip>
                          <TooltipTrigger asChild>
                            <LuInfo className="h-3 w-3 shrink-0 text-muted-foreground" />
                          </TooltipTrigger>
                          <TooltipContent>
                            勾选的扩展将注入该账号的浏览器（下次启动生效），保存并同步云端。视频嗅探由上方开关单独控制。
                          </TooltipContent>
                        </Tooltip>
                        {editExtsLoading && (
                          <span className="text-xs text-muted-foreground">
                            加载中…
                          </span>
                        )}
                      </div>
                      {editAccountExts.length === 0 && !editExtsLoading ? (
                        <div className="text-xs text-muted-foreground">
                          扩展库里还没有可分配的扩展，去「扩展管理」添加
                        </div>
                      ) : (
                        <div className="flex flex-wrap gap-x-4 gap-y-1.5">
                          {editAccountExts.map((e) => (
                            <button
                              key={e.id}
                              type="button"
                              className="flex items-center gap-1.5 text-xs"
                              onClick={() =>
                                setEditAccountExts((p) =>
                                  p.map((x) =>
                                    x.id === e.id
                                      ? { ...x, checked: !x.checked }
                                      : x,
                                  ),
                                )
                              }
                            >
                              {e.icon ? (
                                // biome-ignore lint/performance/noImgElement: base64 data URI 图标无法用 next/image
                                <img
                                  src={e.icon}
                                  alt=""
                                  className="h-4 w-4 shrink-0 rounded-sm object-contain"
                                />
                              ) : (
                                // 无图标时用扩展名首字符占位，保持对齐
                                <span className="flex h-4 w-4 shrink-0 items-center justify-center rounded-sm bg-muted text-[9px] font-medium text-muted-foreground">
                                  {e.name.charAt(0)}
                                </span>
                              )}
                              <Checkbox
                                checked={e.checked}
                                disabled={e.locked || editExtsLoading}
                                onCheckedChange={(v) =>
                                  setEditAccountExts((p) =>
                                    p.map((x) =>
                                      x.id === e.id
                                        ? { ...x, checked: v === true }
                                        : x,
                                    ),
                                  )
                                }
                              />
                              <span
                                className={cn(
                                  e.locked && "text-muted-foreground",
                                )}
                              >
                                {e.name}
                              </span>
                              {e.locked && (
                                <span className="text-[10px] text-muted-foreground">
                                  （归属人全局分配，取消请到扩展管理）
                                </span>
                              )}
                            </button>
                          ))}
                        </div>
                      )}
                    </>
                  )}
                </div>
                {/* 📥 数据迁移与备份（本机浏览器数据导入 + 全量 Cookie 云端上传/拉取；开启「用户数据」后才可见；默认折叠，点标题展开） */}
                {(editForm.password_manager || editForm.bookmark_sync) && (
                  <div className="space-y-2 rounded-md border border-dashed p-2.5">
                    <button
                      type="button"
                      className="flex w-full items-center gap-1.5 text-left"
                      onClick={() => setEditImportFolded((p) => !p)}
                    >
                      <LuChevronDown
                        className={cn(
                          "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
                          editImportFolded && "-rotate-90",
                        )}
                      />
                      <span className="text-xs font-medium">
                        📥 数据迁移与备份
                      </span>
                      <Tooltip>
                        <TooltipTrigger asChild>
                          <LuInfo
                            className="h-3 w-3 shrink-0 text-muted-foreground"
                            onClick={(e) => e.stopPropagation()}
                          />
                        </TooltipTrigger>
                        <TooltipContent>
                          导入本机 Chrome / Edge 等浏览器的书签、密码与 Cookie
                          （添加式：只新增，不覆盖不删除现有数据）；或将本账号
                          浏览器全量 Cookie 备份到服务器 / 从服务器拉取恢复
                        </TooltipContent>
                      </Tooltip>
                    </button>
                    {!editImportFolded && (
                      <>
                        {/* 全量 Cookie 云备份：手动上传/拉取 */}
                        <div className="space-y-1 rounded border border-dashed border-primary/30 bg-primary/5 p-2">
                          <div className="text-[11px] font-medium text-muted-foreground">
                            ☁️ 全量 Cookie 云备份（换机恢复登录态用，手动操作）
                          </div>
                          <div className="flex flex-wrap items-center gap-2">
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={fullCookieBusy !== ""}
                              onClick={() => void handleFullCookieUpload()}
                            >
                              {fullCookieBusy === "up"
                                ? "上传中…"
                                : "⤴️ 全量 Cookie 上传服务器"}
                            </Button>
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={fullCookieBusy !== ""}
                              onClick={() => void handleFullCookieDownload()}
                            >
                              {fullCookieBusy === "down"
                                ? "拉取中…"
                                : "⤵️ 从服务器拉取导入本地"}
                            </Button>
                            {fullCookieMsg && (
                              <span
                                className={cn(
                                  "text-[11px] break-all",
                                  fullCookieMsg.startsWith("❌")
                                    ? "text-red-500"
                                    : fullCookieMsg.startsWith("✅")
                                      ? "text-emerald-600 dark:text-emerald-400"
                                      : "text-muted-foreground",
                                )}
                              >
                                {fullCookieMsg}
                              </span>
                            )}
                          </div>
                        </div>
                        <div className="text-[11px] text-amber-600 dark:text-amber-400">
                          ⚠️ 导入前请先关闭该账号的浏览器窗口
                        </div>
                        <div className="flex flex-wrap gap-x-4 gap-y-1.5">
                          <button
                            type="button"
                            className="flex items-center gap-2"
                            onClick={() => setEditImportBookmarks((p) => !p)}
                          >
                            <Checkbox
                              checked={editImportBookmarks}
                              onCheckedChange={(v) =>
                                setEditImportBookmarks(v === true)
                              }
                            />
                            <span className="text-xs">书签</span>
                          </button>
                          <button
                            type="button"
                            className="flex items-center gap-2"
                            onClick={() => setEditImportPasswords((p) => !p)}
                          >
                            <Checkbox
                              checked={editImportPasswords}
                              onCheckedChange={(v) =>
                                setEditImportPasswords(v === true)
                              }
                            />
                            <span className="text-xs">密码</span>
                          </button>
                          <button
                            type="button"
                            className="flex items-center gap-2"
                            onClick={() => setEditImportCookies((p) => !p)}
                          >
                            <Checkbox
                              checked={editImportCookies}
                              onCheckedChange={(v) =>
                                setEditImportCookies(v === true)
                              }
                            />
                            <span className="text-xs">Cookie</span>
                          </button>
                        </div>
                        <div className="space-y-1">
                          <div className="text-[11px] text-muted-foreground">
                            数据来源目录（自动检测常用浏览器，也可手动选择）
                          </div>
                          {editImportDirs.some((d) => d.has_data) && (
                            <div className="space-y-1">
                              {editImportDirs
                                .filter((d) => d.has_data)
                                .map((d) => {
                                  const selected =
                                    editImportDirSel === d.path &&
                                    !editImportCustom;
                                  return (
                                    <button
                                      key={d.path}
                                      type="button"
                                      className={cn(
                                        "flex w-full items-center gap-2 rounded border px-2 py-1 text-left text-xs transition-colors",
                                        selected
                                          ? "border-primary bg-primary/5"
                                          : "border-border hover:bg-muted/50",
                                      )}
                                      onClick={() => {
                                        setEditImportDirSel(d.path);
                                        setEditImportCustom(false);
                                      }}
                                    >
                                      <span className="shrink-0 font-medium">
                                        {d.label}
                                      </span>
                                      <span className="truncate text-muted-foreground">
                                        {d.path}
                                      </span>
                                      {selected && (
                                        <LuCheck className="ml-auto h-3.5 w-3.5 shrink-0 text-primary" />
                                      )}
                                    </button>
                                  );
                                })}
                            </div>
                          )}
                          {editImportCustom && editImportDirSel && (
                            <div className="flex items-center gap-1.5 rounded border border-primary bg-primary/5 px-2 py-1 text-xs">
                              <span className="shrink-0 font-medium">
                                手动选择
                              </span>
                              <span className="truncate text-muted-foreground">
                                {editImportDirSel}
                              </span>
                              <button
                                type="button"
                                className="ml-auto shrink-0 text-[11px] text-muted-foreground hover:text-foreground"
                                onClick={() => {
                                  setEditImportCustom(false);
                                  setEditImportDirSel(
                                    editImportDirs.find((d) => d.has_data)
                                      ?.path ?? "",
                                  );
                                }}
                              >
                                清除
                              </button>
                            </div>
                          )}
                          <div className="flex items-center gap-2 pt-0.5">
                            <Button
                              size="sm"
                              variant="outline"
                              onClick={() => void handlePickImportDir()}
                            >
                              手动选择目录
                            </Button>
                            <Button
                              size="sm"
                              disabled={
                                editImporting ||
                                (!editImportBookmarks &&
                                  !editImportPasswords &&
                                  !editImportCookies) ||
                                !editImportDirSel
                              }
                              onClick={() => void handleImportLocalData()}
                            >
                              {editImporting ? "导入中…" : "开始导入"}
                            </Button>
                          </div>
                          {editImportMsg && (
                            <div
                              className={cn(
                                "text-[11px] break-all",
                                editImportMsg.startsWith("❌")
                                  ? "text-red-500"
                                  : "text-emerald-600 dark:text-emerald-400",
                              )}
                            >
                              {editImportMsg}
                            </div>
                          )}
                        </div>
                      </>
                    )}
                  </div>
                )}
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <div className="text-xs font-medium">平台</div>
                    <Input
                      value={editForm.platform}
                      disabled
                      className="bg-muted"
                    />
                  </div>
                  <div className="space-y-1">
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-medium">代理节点</span>
                      {(isManager || isSuperAdmin) && editAccount && (
                        <button
                          type="button"
                          onClick={() => handleOpenProxyDialog([editAccount])}
                          className="text-xs text-primary hover:underline"
                        >
                          设置代理
                        </button>
                      )}
                    </div>
                    <Input
                      value={editDetail?.proxy_node || "未设置"}
                      disabled
                      className="bg-muted"
                    />
                  </div>
                </div>
                {/* 动态派生平台（2026-12-13）：platform_config 带 derive_from 的条目，
                    按当前账号母平台过滤（如 youtube → gemini/adsense）。
                    勾选保存后服务端拆独立平台统计行；后台加新平台自动出现在这里。
                    仅管理员可见可改；清单拉取失败时整块隐藏 */}
                {editPerms.canEditAll &&
                  editForm.platform.trim() !== "" &&
                  derivedPlatformMap &&
                  Object.entries(derivedPlatformMap).filter(
                    ([, entry]) =>
                      entry.derive_from.trim().toLowerCase() ===
                      editForm.platform.trim().toLowerCase(),
                  ).length > 0 && (
                    <div className="space-y-2 rounded-md border border-dashed p-2.5">
                      <div className="text-xs font-medium">
                        🧬 平台家族（共用本账号登录态）
                      </div>
                      <div className="grid grid-cols-3 gap-3">
                        {Object.entries(derivedPlatformMap)
                          .filter(
                            ([, entry]) =>
                              entry.derive_from.trim().toLowerCase() ===
                              editForm.platform.trim().toLowerCase(),
                          )
                          .map(([code, entry]) => {
                            const checked =
                              editForm.derived_platforms.includes(code);
                            return (
                              <button
                                key={code}
                                type="button"
                                className="flex items-center gap-2"
                                onClick={() =>
                                  setEditForm((p) => ({
                                    ...p,
                                    derived_platforms: checked
                                      ? p.derived_platforms.filter(
                                          (c) => c !== code,
                                        )
                                      : [...p.derived_platforms, code],
                                  }))
                                }
                              >
                                <Checkbox
                                  checked={checked}
                                  onCheckedChange={(v) =>
                                    setEditForm((p) => ({
                                      ...p,
                                      derived_platforms:
                                        v === true
                                          ? p.derived_platforms.includes(code)
                                            ? p.derived_platforms
                                            : [...p.derived_platforms, code]
                                          : p.derived_platforms.filter(
                                              (c) => c !== code,
                                            ),
                                    }))
                                  }
                                />
                                <span className="text-xs">
                                  {entry.icon ? `${entry.icon} ` : ""}
                                  {entry.name}
                                </span>
                              </button>
                            );
                          })}
                      </div>
                      <div className="text-[11px] text-muted-foreground">
                        勾选后该账号同时归属对应平台（共用 Cookie
                        登录态），平台筛选条会多出对应行；取消勾选保存即移除
                      </div>
                    </div>
                  )}
                <div
                  className={cn(
                    "gap-3",
                    editPerms.canViewPassword
                      ? "grid grid-cols-2"
                      : "space-y-1",
                  )}
                >
                  <div className="space-y-1">
                    <div className="text-xs font-medium">登录账号</div>
                    <Input
                      value={editForm.login_account}
                      onChange={(e) =>
                        setEditForm((p) => ({
                          ...p,
                          login_account: e.target.value,
                        }))
                      }
                      disabled={!editPerms.canEditAll}
                      className={cn(
                        !editPerms.canEditAll && "bg-muted opacity-70",
                      )}
                    />
                  </div>
                  {editPerms.canViewPassword && (
                    <div className="space-y-1">
                      <div className="flex items-center justify-between">
                        <span className="text-xs font-medium">登录密码</span>
                        <div className="flex items-center gap-1">
                          {editForm.login_password && (
                            <button
                              type="button"
                              onClick={() => {
                                navigator.clipboard.writeText(
                                  editForm.login_password,
                                );
                                showSuccessToast("密码已复制");
                              }}
                              className="rounded p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                              title="复制密码"
                            >
                              <LuCopy className="h-3 w-3" />
                            </button>
                          )}
                          <button
                            type="button"
                            onClick={() => setShowEditPassword((v) => !v)}
                            className="rounded p-1 text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
                            title={showEditPassword ? "隐藏密码" : "查看密码"}
                          >
                            {showEditPassword ? (
                              <LuEyeOff className="h-3 w-3" />
                            ) : (
                              <LuEye className="h-3 w-3" />
                            )}
                          </button>
                        </div>
                      </div>
                      <Input
                        type={showEditPassword ? "text" : "password"}
                        value={editForm.login_password}
                        onChange={(e) =>
                          setEditForm((p) => ({
                            ...p,
                            login_password: e.target.value,
                          }))
                        }
                        placeholder="留空则不修改密码"
                        disabled={!editPerms.canEditAll}
                        className={cn(
                          !editPerms.canEditAll && "bg-muted opacity-70",
                        )}
                      />
                    </div>
                  )}
                </div>
                {/* 绑定邮箱/邮箱密码（2026-12-06）：放登录账号/登录密码正下方，管理员可改 */}
                {editPerms.canEditAll && (
                  <div className="grid grid-cols-2 gap-3">
                    <div className="space-y-1">
                      <div className="text-xs font-medium">绑定邮箱</div>
                      <Input
                        value={editForm.bind_email}
                        onChange={(e) =>
                          setEditForm((p) => ({
                            ...p,
                            bind_email: e.target.value,
                          }))
                        }
                        placeholder="邮箱地址"
                      />
                    </div>
                    <div className="space-y-1">
                      <div className="text-xs font-medium">邮箱密码</div>
                      <Input
                        value={editForm.email_password}
                        onChange={(e) =>
                          setEditForm((p) => ({
                            ...p,
                            email_password: e.target.value,
                          }))
                        }
                        placeholder="邮箱登录密码"
                      />
                    </div>
                  </div>
                )}
              </div>
              {/* 安全信息（单列；2026-12-10 默认折叠，归属人/账号数据留在折叠外） */}
              <div className="space-y-4 min-w-0">
                <div className="space-y-2 rounded-md border border-dashed p-2.5">
                  <button
                    type="button"
                    className="flex w-full items-center gap-1.5 text-left"
                    onClick={() => setEditSecurityFolded((p) => !p)}
                  >
                    <LuChevronDown
                      className={cn(
                        "h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform",
                        editSecurityFolded && "-rotate-90",
                      )}
                    />
                    <span className="text-xs font-semibold text-muted-foreground">
                      🔐 安全信息（2FA / 手机号 / 备用邮箱 / 备用码 / 谷歌资料 /
                      支付）
                    </span>
                  </button>
                  {!editSecurityFolded && (
                    <>
                      {editPerms.canEditAll && (
                        <div className="space-y-1">
                          <div className="text-xs font-medium">
                            安全连接 (2FA,身份验证器)
                          </div>
                          <Input
                            value={editForm.safe_link}
                            onChange={(e) =>
                              setEditForm((p) => ({
                                ...p,
                                safe_link: e.target.value,
                              }))
                            }
                            placeholder="2FA 验证链接或身份验证器密钥"
                            disabled={!editPerms.canEditAll}
                            className={cn(
                              !editPerms.canEditAll && "bg-muted opacity-70",
                            )}
                          />
                          <div className="text-[10px] text-muted-foreground">
                            💡 粘贴完整 2FA
                            链接，或直接填写身份验证器密钥也可以（保存后弹窗里自动算出动态验证码）
                          </div>
                        </div>
                      )}
                      {editPerms.canEditAll && (
                        <div className="grid grid-cols-2 gap-3">
                          <div className="space-y-1">
                            <div className="text-xs font-medium">
                              绑定手机号
                            </div>
                            <Input
                              value={editForm.bind_phone}
                              onChange={(e) =>
                                setEditForm((p) => ({
                                  ...p,
                                  bind_phone: e.target.value,
                                }))
                              }
                              placeholder="手机号（13800000000）或短信链接"
                              className={cn(
                                !editPerms.canEditAll && "bg-muted opacity-70",
                              )}
                            />
                          </div>
                          <div className="space-y-1">
                            <div className="text-xs font-medium">备用邮箱</div>
                            <Input
                              type="email"
                              value={editForm.backup_email}
                              onChange={(e) =>
                                setEditForm((p) => ({
                                  ...p,
                                  backup_email: e.target.value,
                                }))
                              }
                              placeholder="备用邮箱地址"
                            />
                          </div>
                        </div>
                      )}
                      {/* 🔑 Google 备用验证码（2026-12-08）：粘贴原文自动提取 8 位码，
                    点码复制、点「已用」标记消耗；每个码只能用一次 */}
                      {editPerms.canEditAll && (
                        <div className="space-y-2">
                          <div className="flex items-center justify-between">
                            <div className="text-xs font-medium">
                              🔑 Google 备用验证码
                            </div>
                            {parseGoogleBackupCodes(
                              editForm.google_backup_codes,
                            ).length > 0 && (
                              <span className="text-[10px] text-muted-foreground">
                                已用 {editGoogleCodesUsed.length}/
                                {
                                  parseGoogleBackupCodes(
                                    editForm.google_backup_codes,
                                  ).length
                                }{" "}
                                · 点码复制 · 点「已用」标记
                              </span>
                            )}
                          </div>
                          <Textarea
                            value={editForm.google_backup_codes}
                            onChange={(e) => {
                              // 手动改粘贴内容 = 换新码组，已用标记全部重置
                              setEditGoogleCodesUsed([]);
                              setEditForm((p) => ({
                                ...p,
                                google_backup_codes: e.target.value,
                              }));
                            }}
                            rows={4}
                            placeholder={
                              "粘贴 Google 下发的完整备用验证码文本（自动提取 8 位码），每行一个也可\n例：\n1. 8086 8007    6. 4216 0716\n2. 3400 2648    7. 5642 9149"
                            }
                            className="font-mono text-xs"
                          />
                          {parseGoogleBackupCodes(editForm.google_backup_codes)
                            .length > 0 && (
                            <div className="flex flex-wrap gap-1.5">
                              {parseGoogleBackupCodes(
                                editForm.google_backup_codes,
                              ).map((code, i) => {
                                const used = editGoogleCodesUsed.includes(
                                  i + 1,
                                );
                                return (
                                  <span
                                    key={`${code}-${i}`}
                                    className="inline-flex items-center gap-1.5 rounded border bg-muted/40 px-1.5 py-0.5 font-mono text-xs"
                                  >
                                    <button
                                      type="button"
                                      className={cn(
                                        "cursor-pointer",
                                        used
                                          ? "text-muted-foreground line-through"
                                          : "hover:text-primary",
                                      )}
                                      onClick={() => {
                                        navigator.clipboard.writeText(code);
                                        showSuccessToast(
                                          `已复制 ${formatGoogleBackupCode(code)}`,
                                        );
                                      }}
                                      title="点击复制"
                                    >
                                      {formatGoogleBackupCode(code)}
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() =>
                                        toggleGoogleCodeUsed(i + 1)
                                      }
                                      className={cn(
                                        "cursor-pointer text-[10px]",
                                        used
                                          ? "text-orange-500"
                                          : "text-muted-foreground hover:text-orange-500",
                                      )}
                                      title={
                                        used
                                          ? "标记为未使用"
                                          : "标记为已使用（消耗）"
                                      }
                                    >
                                      {used ? "已用" : "未用"}
                                    </button>
                                  </span>
                                );
                              })}
                            </div>
                          )}
                        </div>
                      )}
                      {/* 📇 Google 账号资料扩展字段（2026-12-12 并入安全折叠，不再子折叠）：
                    辅助/联系邮箱、辅助/两步验证电话、通行密钥、实名人/身份证；备用邮箱已在上方网格，不重复 */}
                      {editPerms.canEditAll && (
                        <div className="space-y-2">
                          <div className="text-xs font-medium">
                            📇 Google 账号资料
                          </div>
                          <div className="grid grid-cols-2 gap-3">
                            {GOOGLE_PROFILE_FIELDS.map((f) => (
                              <div
                                key={f.key}
                                className={
                                  f.key === "passkey_keys"
                                    ? "col-span-2"
                                    : "space-y-1"
                                }
                              >
                                <div className="text-xs font-medium">
                                  {f.label}
                                </div>
                                <Input
                                  type={f.type ?? "text"}
                                  value={editForm[f.key]}
                                  onChange={(e) =>
                                    setEditForm(
                                      (p) =>
                                        ({
                                          ...p,
                                          [f.key]: e.target.value,
                                        }) as typeof p,
                                    )
                                  }
                                  placeholder={f.placeholder}
                                />
                              </div>
                            ))}
                          </div>
                        </div>
                      )}
                      {/* 💳 支付信息（2026-12-01，网页后台编辑详情同款）：管理员可改，清空保存 = 删除 */}
                      {editPerms.canEditAll && (
                        <div className="grid grid-cols-2 gap-3">
                          <div className="space-y-1">
                            <div className="text-xs font-medium">
                              💳 支付宝/AdSense 邮箱
                            </div>
                            <ComboWithHistoryInput
                              type="email"
                              value={editForm.adsense_email}
                              onChange={(v) =>
                                setEditForm((p) => {
                                  // 💳 选中历史邮箱后自动推荐配对的 Publisher ID（pub_id 为空才回填，不覆盖已填值）
                                  const paired = adsenseEmailPubMap.get(
                                    v.trim().toLowerCase(),
                                  );
                                  const next: typeof p = {
                                    ...p,
                                    adsense_email: v,
                                  };
                                  if (paired && !p.adsense_pub_id.trim()) {
                                    next.adsense_pub_id = paired;
                                  }
                                  return next;
                                })
                              }
                              options={adsenseEmailOptions}
                              placeholder="用于结算的 AdSense 邮箱（清空 = 删除）"
                            />
                          </div>
                          <div className="space-y-1">
                            <div className="text-xs font-medium">
                              💳 AdSense Publisher ID
                            </div>
                            <ComboWithHistoryInput
                              value={editForm.adsense_pub_id}
                              onChange={(v) =>
                                setEditForm((p) => ({
                                  ...p,
                                  adsense_pub_id: v,
                                }))
                              }
                              options={adsensePubIdOptions}
                              placeholder="格式: pub-0000000000000000（清空 = 删除）"
                            />
                          </div>
                          <div className="space-y-1">
                            <div className="text-xs font-medium">
                              💳 绑定的贝宝
                            </div>
                            <Input
                              type="email"
                              value={editForm.paypal_email}
                              onChange={(e) =>
                                setEditForm((p) => ({
                                  ...p,
                                  paypal_email: e.target.value,
                                }))
                              }
                              placeholder="PayPal 邮箱（清空 = 删除）"
                            />
                          </div>
                          <div />
                        </div>
                      )}
                      {editPerms.canEditAll &&
                        editForm.platform === "paypal" && (
                          <div className="grid grid-cols-2 gap-3">
                            <div className="space-y-1">
                              <div className="text-xs font-medium">
                                余额（US$，PayPal 自动抓取）
                              </div>
                              <Input
                                inputMode="decimal"
                                value={editForm.balance}
                                onChange={(e) =>
                                  setEditForm((p) => ({
                                    ...p,
                                    balance: e.target.value,
                                  }))
                                }
                                placeholder="如 1118.50（留空则不修改余额）"
                              />
                              <div className="text-[10px] text-muted-foreground">
                                {editDetail?.balance_scraped_at
                                  ? `最近自动抓取：${editDetail.balance_scraped_at}`
                                  : "启动该账号浏览器后自动抓取（受收益抓取开关控制）"}
                              </div>
                            </div>
                            <div />
                          </div>
                        )}
                    </>
                  )}
                  {editDetail && (
                    <div className="grid grid-cols-2 gap-3">
                      <div className="space-y-1">
                        <div className="text-xs font-medium">归属人</div>
                        {editPerms.canEditAll ? (
                          <select
                            value={editForm.owner_id || 0}
                            onChange={(e) =>
                              setEditForm((p) => ({
                                ...p,
                                owner_id: Number(e.target.value),
                              }))
                            }
                            className="w-full rounded-md border bg-transparent px-3 py-2 text-sm focus:outline-none focus:ring-1 focus:ring-ring"
                          >
                            <option value={0}>未指定</option>
                            {users.map((u) => (
                              <option key={u.id} value={u.id}>
                                {u.real_name || u.username || `用户${u.id}`}
                              </option>
                            ))}
                          </select>
                        ) : (
                          <Input
                            value={editDetail.owner_name || "-"}
                            disabled
                            className="bg-muted"
                          />
                        )}
                      </div>
                    </div>
                  )}
                </div>
              </div>

              {/* 标签 */}
              <div className="space-y-2 pt-2 border-t">
                <div className="text-xs font-medium">标签</div>
                <div className="flex flex-wrap gap-1.5 min-h-[32px] p-2 rounded-md border bg-background">
                  {editForm.tags.map((tag, idx) => (
                    <span
                      key={idx}
                      className="inline-flex items-center gap-1 rounded-md bg-accent px-2 py-0.5 text-xs"
                    >
                      {tag}
                      <button
                        type="button"
                        onClick={() => {
                          setEditForm((p) => ({
                            ...p,
                            tags: p.tags.filter((_, i) => i !== idx),
                          }));
                        }}
                        className="text-muted-foreground hover:text-foreground"
                      >
                        <LuX className="h-3 w-3" />
                      </button>
                    </span>
                  ))}
                  <input
                    type="text"
                    value={editForm.tagInput}
                    onChange={(e) =>
                      setEditForm((p) => ({ ...p, tagInput: e.target.value }))
                    }
                    onKeyDown={(e) => {
                      if (e.key === "Enter" || e.key === ",") {
                        e.preventDefault();
                        const val = editForm.tagInput.trim();
                        if (val && !editForm.tags.includes(val)) {
                          setEditForm((p) => ({
                            ...p,
                            tags: [...p.tags, val],
                            tagInput: "",
                          }));
                        } else {
                          setEditForm((p) => ({ ...p, tagInput: "" }));
                        }
                      }
                      if (
                        e.key === "Backspace" &&
                        !editForm.tagInput &&
                        editForm.tags.length > 0
                      ) {
                        setEditForm((p) => ({
                          ...p,
                          tags: p.tags.slice(0, -1),
                        }));
                      }
                    }}
                    placeholder="输入标签后回车添加"
                    className="flex-1 min-w-[100px] bg-transparent text-xs focus:outline-none"
                  />
                </div>
              </div>

              {/* 备注 */}
              <div className="space-y-2 pt-2 border-t">
                <div className="text-xs font-medium">备注</div>
                <textarea
                  value={editForm.remark}
                  onChange={(e) =>
                    setEditForm((p) => ({ ...p, remark: e.target.value }))
                  }
                  placeholder="备注信息"
                  rows={3}
                  className="w-full rounded-md border bg-transparent px-3 py-2 text-sm focus:outline-none focus:ring-1 focus:ring-ring resize-none"
                />
              </div>

              {/* 📱 扫码到手机：文本转二维码 + 验证码自动刷新（默认折叠） */}
              <div className="space-y-2 pt-2 border-t">
                <button
                  type="button"
                  onClick={() => {
                    qrDebug(
                      "点击折叠标题 folded=",
                      editQrFolded,
                      "→ 展开",
                      !editQrFolded,
                    );
                    setEditQrFolded((v) => !v);
                  }}
                  className="flex w-full items-center gap-1 text-xs font-semibold text-muted-foreground hover:text-foreground"
                >
                  {editQrFolded ? (
                    <LuChevronRight className="h-3.5 w-3.5" />
                  ) : (
                    <LuChevronDown className="h-3.5 w-3.5" />
                  )}
                  📱 扫码到手机（登录账号 / 密码）
                </button>
                {editQrFolded ? null : (
                  <div className="space-y-2 rounded-md border bg-muted/30 p-2">
                    {/* 2FA（全英文名）+ 短信验证码：同一行，短信靠右 */}
                    {(editDetail?.safe_link ||
                      editAccount?.safe_link ||
                      editDetail?.bind_phone ||
                      editAccount?.bind_phone) && (
                      <div className="flex items-center gap-2 text-xs">
                        {(editDetail?.safe_link || editAccount?.safe_link) && (
                          <>
                            <span
                              className="shrink-0 text-muted-foreground"
                              title="30 秒周期自动刷新"
                            >
                              Google Authenticator
                            </span>
                            {qr2fa.code ? (
                              <>
                                <span className="font-mono text-lg font-bold tracking-widest text-primary">
                                  {qr2fa.code}
                                </span>
                                {/* 刷新倒计时：10 秒周期剩余秒数，最后 3 秒变红提醒 */}
                                <span
                                  className={`inline-flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[10px] font-semibold ${
                                    totpCountdown <= 3
                                      ? "bg-destructive/15 text-destructive"
                                      : "bg-muted text-muted-foreground"
                                  }`}
                                  title={`${totpCountdown} 秒后刷新`}
                                >
                                  {totpCountdown}
                                </span>
                              </>
                            ) : (
                              <span className="text-xs text-destructive">
                                {qr2fa.error || "获取中..."}
                              </span>
                            )}
                          </>
                        )}
                        {(editDetail?.bind_phone ||
                          editAccount?.bind_phone) && (
                          <div className="ml-auto flex items-center gap-2">
                            {qrSms.code ? (
                              <>
                                <span className="text-muted-foreground">
                                  短信
                                </span>
                                <span className="font-mono text-lg font-bold tracking-widest text-primary">
                                  {qrSms.code}
                                </span>
                                {/* 短信接收时间：悬停显示完整时间，超 5 分钟变橙提醒可能已过期 */}
                                {qrSms.time && (
                                  <span
                                    className={`text-[10px] ${
                                      isSmsTimeStale(qrSms.time)
                                        ? "text-orange-500"
                                        : "text-muted-foreground"
                                    }`}
                                    title={`短信接收时间：${qrSms.time}`}
                                  >
                                    {smsTimeShort(qrSms.time)}
                                  </span>
                                )}
                                {/* 2026-12-08 多手机号：取到码也保留手动刷新入口 */}
                                <button
                                  type="button"
                                  onClick={fetchQrSms}
                                  disabled={qrSmsLoading}
                                  className="rounded border px-2 py-0.5 text-[11px] hover:bg-muted disabled:opacity-50"
                                >
                                  {qrSmsLoading ? "刷新中..." : "刷新"}
                                </button>
                              </>
                            ) : (
                              <button
                                type="button"
                                onClick={fetchQrSms}
                                disabled={qrSmsLoading}
                                className="rounded border px-2 py-0.5 text-[11px] hover:bg-muted disabled:opacity-50"
                              >
                                {qrSmsLoading ? "获取中..." : "获取验证码"}
                              </button>
                            )}
                            {qrSms.error && !qrSms.code && (
                              <span className="text-xs text-destructive">
                                {qrSms.error}
                              </span>
                            )}
                          </div>
                        )}
                      </div>
                    )}
                    {/* 生成二维码按钮：登录账号 + 登录密码合并出码，左右并排 */}
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      className="w-full"
                      disabled={
                        !(editForm.login_account || editForm.login_password)
                      }
                      onClick={() => {
                        if (qrField) {
                          setQrField(null); // 已展开 → 收起
                          return;
                        }
                        qrDebug("点击生成二维码按钮");
                        setQrField({
                          label: "登录账号/密码",
                          text: "",
                        });
                      }}
                    >
                      {qrField ? "收起二维码" : "生成二维码（账号 + 密码）"}
                    </Button>
                    {/* 二维码内联展示区：登录账号 / 登录密码 左右并排 */}
                    {qrField && (
                      <div className="space-y-2 rounded-md border border-primary/40 bg-background p-3">
                        <div className="flex justify-center gap-6">
                          {[
                            {
                              label: "登录账号",
                              value: editForm.login_account || "",
                            },
                            {
                              label: "登录密码",
                              value: editForm.login_password || "",
                            },
                          ].map((f) => (
                            <div
                              key={f.label}
                              className="flex w-1/2 max-w-[220px] flex-col items-center gap-1"
                            >
                              <div className="text-xs font-medium">
                                {f.label}
                              </div>
                              {f.value ? (
                                // biome-ignore lint/performance/noImgElement: 服务器直出 PNG URL，无需 next/image 优化
                                <img
                                  src={textToQrDataUrl(f.value)}
                                  alt={`${f.label}二维码`}
                                  className="h-40 w-40"
                                  onLoad={() =>
                                    qrDebug(f.label, "图片 onLoad 成功")
                                  }
                                  onError={(ev) => {
                                    qrDebug(
                                      f.label,
                                      "图片 onError naturalWidth=",
                                      (ev.target as HTMLImageElement)
                                        ?.naturalWidth,
                                    );
                                  }}
                                />
                              ) : (
                                <div className="flex h-40 w-40 items-center justify-center rounded border border-dashed text-[11px] text-muted-foreground">
                                  （无{f.label}）
                                </div>
                              )}
                              <button
                                type="button"
                                className="text-[10px] text-muted-foreground hover:text-foreground"
                                onClick={() => {
                                  navigator.clipboard.writeText(f.value);
                                  showSuccessToast(`已复制${f.label}`);
                                }}
                              >
                                复制
                              </button>
                            </div>
                          ))}
                        </div>
                        <div className="text-center text-[10px] text-muted-foreground">
                          手机分别扫码即得账号 / 密码原文
                        </div>
                      </div>
                    )}
                    <div className="text-[10px] text-muted-foreground">
                      点「生成二维码」在下方并排展开账号 /
                      密码二维码；短信展开时自动获取；2FA 每 10 秒自动刷新
                    </div>
                  </div>
                )}
              </div>

              {/* 账号数据/更多信息区已移除（2026-12-10 用户要求，纯展示无编辑功能） */}
            </>
          )}
        </div>
        <div className="flex items-center justify-between gap-2 border-t px-4 py-3 flex-shrink-0">
          {/* 设置子账号：管理员可用；子账号同样显示（子账号也可挂载自己的子账号） */}
          {(isManager || isSuperAdmin) && editAccount ? (
            <Button
              variant="outline"
              size="sm"
              onClick={() => {
                void handleOpenChildDialog(editAccount);
              }}
              title={`子账号：${
                childAccountsByParent.get(editAccount.id)?.length ?? 0
              } 个`}
            >
              设置子账号
            </Button>
          ) : (
            <span />
          )}
          <div className="flex items-center gap-2">
            <Button
              variant="ghost"
              size="sm"
              onClick={() => setEditDialogOpen(false)}
            >
              取消
            </Button>
            <Button
              size="sm"
              disabled={editLoading || editSaving}
              onClick={async () => {
                if (!editAccount) return;
                setEditSaving(true);
                try {
                  const tagsStr = editForm.tags.join(",");
                  await invoke("bwbrowser_update_account_info", {
                    accountId: editAccount.id,
                    accountName: editForm.account_name.trim() || null,
                    // 登录账号：唯一不可添空的字段（服务端身份键推导链）
                    loginAccount: editForm.login_account.trim() || null,
                    // 2026-12-01 添空支持：除登录账号外，其余字段空串也要发送
                    // （清空=覆盖服务器），|| null 会把空值吞成 null 导致不更新。
                    // 服务端 sync.php update_account_info 已是 isset 语义：
                    // 显式传参（含空串）就落库，未传参（null→不 POST）才保持原值。
                    loginPassword: editForm.login_password.trim(),
                    // 备注/标签：空串也要发送（清空=覆盖服务器）
                    remark: editForm.remark ?? "",
                    tags: tagsStr,
                    category: editForm.category.trim(),
                    // 平台用户名是唯一键，不支持清空：空值仍转 null（不动）
                    pureUsername: editForm.pure_username.trim() || null,
                    phoneId: editPerms.canEditAll
                      ? editForm.device_id.trim()
                      : null,
                    bindPhone: editPerms.canEditAll
                      ? editForm.bind_phone.trim()
                      : null,
                    safeLink: editPerms.canEditAll
                      ? editForm.safe_link.trim()
                      : null,
                    backupEmail: editPerms.canEditAll
                      ? editForm.backup_email.trim()
                      : null,
                    // Google 备用验证码（2026-12-08）：解析成逗号 8 位码保存（空 = 清空）；
                    // 已用序号一起上行
                    googleBackupCodes: editPerms.canEditAll
                      ? joinGoogleBackupCodes(
                          parseGoogleBackupCodes(editForm.google_backup_codes),
                        )
                      : null,
                    googleBackupCodesUsed: editPerms.canEditAll
                      ? joinGoogleBackupUsed(editGoogleCodesUsed)
                      : null,
                    // Google 账号资料扩展字段（2026-12-08）：显式发送（含空串清空）；
                    // 注意 Tauri 参数须 camelCase（snake 会被当作未传 → None 丢数据）
                    auxEmail: editPerms.canEditAll
                      ? editForm.aux_email.trim()
                      : null,
                    contactEmail: editPerms.canEditAll
                      ? editForm.contact_email.trim()
                      : null,
                    auxPhone: editPerms.canEditAll
                      ? editForm.aux_phone.trim()
                      : null,
                    twostepPhone: editPerms.canEditAll
                      ? editForm.twostep_phone.trim()
                      : null,
                    passkeyKeys: editPerms.canEditAll
                      ? editForm.passkey_keys.trim()
                      : null,
                    realnameName: editPerms.canEditAll
                      ? editForm.realname_name.trim()
                      : null,
                    idcardNo: editPerms.canEditAll
                      ? editForm.idcard_no.trim()
                      : null,
                    // 绑定邮箱/邮箱密码（2026-12-06）：管理员可改；空串也发送 = 清空
                    bindEmail: editPerms.canEditAll
                      ? editForm.bind_email.trim()
                      : null,
                    emailPassword: editPerms.canEditAll
                      ? editForm.email_password.trim()
                      : null,
                    // 支付信息（2026-12-01）：管理员可改；空串也发送 = 清空删除
                    adsenseEmail: editPerms.canEditAll
                      ? editForm.adsense_email.trim()
                      : null,
                    adsensePubId: editPerms.canEditAll
                      ? editForm.adsense_pub_id.trim()
                      : null,
                    paypalEmail: editPerms.canEditAll
                      ? editForm.paypal_email.trim()
                      : null,
                    ownerId: editPerms.canEditAll
                      ? editForm.owner_id || null
                      : null,
                    channelId: editForm.channel_id.trim(),
                    // 启动网址：始终发送（JSON，编辑账号维护），空 urls 数组 = 清除
                    startUrls: JSON.stringify({
                      include_platform: editStartUrls.includePlatform,
                      urls: editStartUrls.urls,
                    }),
                    // 硬件加速：始终发送（0/1 明确覆盖，编辑账号维护）
                    gpuAcceleration: editForm.gpu_acceleration,
                    // 动态派生平台（2026-12-13）：仅管理员可改；空数组发送空串 = 清空。
                    // 服务端校验每个 code 在 platform_config 存在且 derive_from=母平台
                    derivedPlatforms: editPerms.canEditAll
                      ? editForm.derived_platforms.join(",")
                      : null,
                    // 余额：仅 PayPal 平台且输入框有值时发送（数字直接覆盖）；
                    // 空串不发（=null 不动），防止详情加载失败时误清已有余额
                    balance:
                      editForm.platform === "paypal" &&
                      editForm.balance.trim() !== ""
                        ? editForm.balance.trim()
                        : null,
                  });
                  // 视频嗅探开关（本地 + 公司 KV 跨机同步）；失败只提示，不回滚主保存
                  try {
                    await invoke("set_account_video_sniffer", {
                      accountId: editAccount.id,
                      enabled: editForm.video_sniffer,
                      ownerId: editPerms.canEditAll
                        ? editForm.owner_id || null
                        : null,
                    });
                  } catch (e) {
                    showErrorToast(
                      `视频嗅探开关保存失败: ${e instanceof Error ? e.message : String(e)}`,
                    );
                  }
                  // 浏览器扩展勾选（账号维度绑定，公司 KV 云端同步）；失败只提示
                  try {
                    const desired = editAccountExts
                      .filter((e) => e.checked)
                      .map((e) => e.id);
                    await invoke("set_account_extensions", {
                      accountId: editAccount.id,
                      ownerId: editPerms.canEditAll
                        ? editForm.owner_id || editAccount.owner_id || 0
                        : editAccount.owner_id || 0,
                      enabledExtensionIds: desired,
                    });
                  } catch (e) {
                    showErrorToast(
                      `浏览器扩展保存失败: ${e instanceof Error ? e.message : String(e)}`,
                    );
                  }
                  // Cookie 来源账号开关（公司 KV 云端同步）；失败只提示，不回滚主保存。
                  // 只在用户真的改动了开关才提交（2026-12-14）：原样保存不走归属
                  // 校验，避免「只是编辑账号点保存」也报「该账号不属于你」
                  if (editForm.cookie_source !== cookieSourceInitRef.current) {
                    try {
                      await invoke("set_account_cookie_source", {
                        accountId: editAccount.id,
                        enabled: editForm.cookie_source,
                      });
                    } catch (e) {
                      showErrorToast(
                        `Cookie 来源开关保存失败: ${e instanceof Error ? e.message : String(e)}`,
                      );
                    }
                  }
                  // 密码管理工具开关（公司 KV 云端同步）；失败只提示，不回滚主保存
                  try {
                    await invoke("set_account_password_manager", {
                      accountId: editAccount.id,
                      enabled: editForm.password_manager,
                    });
                  } catch (e) {
                    showErrorToast(
                      `密码管理工具开关保存失败: ${e instanceof Error ? e.message : String(e)}`,
                    );
                  }
                  // 书签同步开关（公司 KV 云端同步）；失败只提示，不回滚主保存
                  try {
                    await invoke("set_account_bookmark_sync", {
                      accountId: editAccount.id,
                      enabled: editForm.bookmark_sync,
                    });
                  } catch (e) {
                    showErrorToast(
                      `书签同步开关保存失败: ${e instanceof Error ? e.message : String(e)}`,
                    );
                  }
                  // 共享Cookie 开关：KV 清单 + 服务端池登记/移除（需平台支持）
                  {
                    const scPlatform =
                      (editForm.platform || "").toLowerCase() || "";
                    const scSupported = [
                      "youtube",
                      "bilibili",
                      "douyin",
                      "tiktok",
                    ];
                    if (scSupported.includes(scPlatform)) {
                      try {
                        await invoke("set_account_shared_cookie", {
                          accountId: editAccount.id,
                          enabled: editForm.shared_cookie,
                        });
                      } catch (e) {
                        showErrorToast(
                          `共享Cookie开关保存失败: ${e instanceof Error ? e.message : String(e)}`,
                        );
                      }
                      try {
                        const msg = await invoke<string>(
                          "shared_cookie_register",
                          {
                            accountId: editAccount.id,
                            platform: scPlatform,
                            share: editForm.shared_cookie,
                          },
                        );
                        if (editForm.shared_cookie) {
                          showSuccessToast(msg || "已登记共享");
                        }
                      } catch (e) {
                        showErrorToast(
                          `共享Cookie登记失败: ${e instanceof Error ? e.message : String(e)}`,
                        );
                      }
                    } else if (editForm.shared_cookie) {
                      showErrorToast(
                        `该账号平台是 ${scPlatform || "未知"}，共享 Cookie 暂只支持 ${scSupported.join(" / ")}`,
                      );
                    }
                  }
                  showSuccessToast("保存成功");
                  setEditDialogOpen(false);
                  void refresh();
                } catch (e) {
                  showErrorToast(
                    `保存失败: ${e instanceof Error ? e.message : String(e)}`,
                  );
                } finally {
                  setEditSaving(false);
                }
              }}
            >
              {editSaving ? "保存中..." : "保存"}
            </Button>
          </div>
        </div>
      </DialogContent>
    </Dialog>
  );

  // ===== 🔍 QR 诊断日志（2026-11-29 临时，定位「点二维码没反应」用，查完删） =====
  // tauri_plugin_log 是 Off 级别，console.log 全被吞——改用 UI 浮层直接显示。
  const [qrDebugLog, setQrDebugLog] = useState<string[]>([]);
  const qrDebug = useCallback((...parts: unknown[]) => {
    const line = `[${new Date().toLocaleTimeString("zh-CN", { hour12: false })}] ${parts
      .map((p) => (typeof p === "object" ? JSON.stringify(p) : String(p)))
      .join(" ")}`;
    console.log("[QR-DEBUG]", line); // 双保险：万一有控制台出口也能看到
    setQrDebugLog((prev) => [...prev.slice(-19), line]); // 最多留 20 条
  }, []);

  // 2026-11-29：二维码改为**内联展开**（点卡片 → 二维码显示在卡片下方）。
  // 之前用 Dialog 弹窗在此环境不显示（原因待查，诊断浮层也无输出），
  // 内联渲染不依赖 portal，所见即所得。qrField 复用为「当前展开的字段」。
  // 弹窗版 qrModal 已删除，内联展示区直接写在折叠区 JSX 里。
  // qrDataUrl/qrError 声明已移到 qrField 旁（1177 行附近，内联 JSX 在其前使用）。

  // 🔍 诊断浮层：固定右下角，直接在界面上显示日志（临时，查完删）
  const qrDebugOverlay =
    qrDebugLog.length > 0 ? (
      <div
        style={{
          position: "fixed",
          right: 8,
          bottom: 8,
          zIndex: 99999,
          maxWidth: 420,
          maxHeight: 220,
          overflowY: "auto",
          background: "rgba(0,0,0,0.85)",
          color: "#7fff7f",
          fontSize: 11,
          lineHeight: 1.5,
          padding: "6px 10px",
          borderRadius: 6,
          fontFamily: "monospace",
          pointerEvents: "none",
        }}
      >
        {qrDebugLog.map((l, i) => (
          <div key={i}>{l}</div>
        ))}
      </div>
    ) : null;

  // 🔍 组件版本探针：挂载即记录，用于确认热更新真的到了这版代码
  const [qrDebugMounted, setQrDebugMounted] = useState(false);
  useEffect(() => {
    if (qrDebugMounted) return;
    setQrDebugMounted(true);
    qrDebug("✅ QR 诊断版组件已加载（14:25 版）");
  }, [qrDebugMounted, qrDebug]);

  // 已勾选子账号的对象映射（顶部「已设置的子账号」展示用）：初始已挂 + 本轮新勾选
  const childSelectedAccounts = useMemo(() => {
    const byId = new Map<number, BwbrowserAccount>();
    for (const a of childExisting) byId.set(a.id, a);
    for (const a of childPageAccounts) {
      if (childChildIds.includes(a.id)) byId.set(a.id, a);
    }
    return childChildIds
      .map((id) => byId.get(id))
      .filter((a): a is BwbrowserAccount => !!a);
  }, [childExisting, childPageAccounts, childChildIds]);
  const childFilteredPages = Math.max(
    1,
    Math.ceil(childTotal / CHILD_PAGE_SIZE),
  );
  const childPageClamped = Math.min(childPage, childFilteredPages);
  const childGoPage = useCallback(
    (page: number) => {
      if (!childAccount) return;
      const p = Math.min(Math.max(1, page), childFilteredPages);
      setChildPage(p);
      void loadChildPage(p, childQuery, childAccount.id);
    },
    [childAccount, childFilteredPages, childQuery, loadChildPage],
  );

  // 子账号设置弹窗（独立静态编辑框：点击主账号行「设置子账号」触发，账号列表懒加载）
  const childAccountDialog = (
    <Dialog
      open={childDialogOpen}
      onOpenChange={(open) => {
        if (!open && !childSaving) setChildDialogOpen(false);
      }}
    >
      <DialogContent className="w-[760px] max-w-[95vw] p-0 overflow-hidden flex flex-col">
        <div className="flex items-center justify-between border-b px-4 py-3 flex-shrink-0">
          <span className="text-sm font-semibold">
            设置子账号
            {childAccount && (
              <span className="ml-1 text-xs font-normal text-muted-foreground">
                - {childAccount.account_name || `#${childAccount.id}`}（主账号）
              </span>
            )}
          </span>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setChildDialogOpen(false)}
            disabled={childSaving}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="space-y-3 p-4 overflow-y-auto flex-1">
          {/* 已设置的子账号（每个账号一行）：打开弹窗即展示服务端已挂的子账号 + 本轮新勾选 */}
          <div className="space-y-1.5">
            <div className="text-xs font-medium">
              已设置的子账号
              <span className="ml-1 font-normal text-muted-foreground">
                （{childSelectedAccounts.length} 个）
              </span>
            </div>
            <div className="max-h-32 overflow-y-auto rounded-md border border-border">
              {childSelectedAccounts.length === 0 ? (
                <div className="p-2.5 text-center text-xs text-muted-foreground">
                  暂无子账号
                </div>
              ) : (
                childSelectedAccounts.map((a) => (
                  <div
                    key={a.id}
                    className="flex items-center gap-2 border-b border-border px-2 py-1.5 text-xs last:border-b-0"
                  >
                    <span
                      className={cn(
                        "inline-block shrink-0 rounded px-1.5 py-0.5 text-[10px] border",
                        getPlatformColor(a.platform || ""),
                      )}
                    >
                      {getPlatformLabel(a.platform || "") || "-"}
                    </span>
                    <span className="truncate font-medium">
                      {a.account_name || `#${a.id}`}
                    </span>
                    <span className="truncate text-muted-foreground">
                      {a.login_account || ""}
                    </span>
                    <button
                      type="button"
                      className="ml-auto shrink-0 rounded px-1.5 py-0.5 text-[11px] text-red-500 transition-colors hover:bg-red-500/10"
                      onClick={() =>
                        setChildChildIds((prev) =>
                          prev.filter((x) => x !== a.id),
                        )
                      }
                    >
                      移除
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
          <Input
            value={childQuery}
            onChange={(e) => handleChildQueryChange(e.target.value)}
            placeholder="搜索：账号名称 / 登录账号 / 手机编号 / 备注"
            className="h-8 text-xs"
          />
          <div className="rounded-md border border-border">
            {childLoading ? (
              <div className="p-6 text-center text-xs text-muted-foreground">
                加载中...
              </div>
            ) : childPageAccounts.length === 0 ? (
              <div className="p-3 text-center text-xs text-muted-foreground">
                无可选账号
              </div>
            ) : (
              <>
                <Table>
                  <TableHeader>
                    <TableRow className="hover:bg-transparent">
                      <TableHead className="w-8" />
                      <TableHead className="text-xs">手机编号</TableHead>
                      <TableHead className="text-xs">账号名称</TableHead>
                      <TableHead className="text-xs">登录账号</TableHead>
                      <TableHead className="text-xs">平台</TableHead>
                      <TableHead className="text-xs">归属人</TableHead>
                      <TableHead className="text-xs">备注/标签</TableHead>
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {childPageAccounts.map((a) => (
                      <TableRow
                        key={a.id}
                        className="cursor-pointer"
                        onClick={() =>
                          setChildChildIds((prev) =>
                            prev.includes(a.id)
                              ? prev.filter((x) => x !== a.id)
                              : [...prev, a.id],
                          )
                        }
                      >
                        <TableCell className="py-1.5">
                          <Checkbox
                            aria-label={`设为 ${a.account_name || `#${a.id}`} 子账号`}
                            checked={childChildIds.includes(a.id)}
                            onCheckedChange={(v) =>
                              setChildChildIds((prev) =>
                                v
                                  ? [...prev, a.id]
                                  : prev.filter((x) => x !== a.id),
                              )
                            }
                          />
                        </TableCell>
                        <TableCell className="py-1.5 font-mono text-xs text-muted-foreground">
                          {a.phone_id || a.device_id || "-"}
                        </TableCell>
                        <TableCell className="py-1.5 text-xs font-medium">
                          {a.account_name || `#${a.id}`}
                        </TableCell>
                        <TableCell className="py-1.5 text-xs text-muted-foreground">
                          {a.login_account || "-"}
                        </TableCell>
                        <TableCell className="py-1.5">
                          <span
                            className={cn(
                              "inline-block rounded px-1.5 py-0.5 text-[10px] border",
                              getPlatformColor(a.platform || ""),
                            )}
                          >
                            {getPlatformLabel(a.platform || "") || "-"}
                          </span>
                        </TableCell>
                        <TableCell className="py-1.5 text-xs text-muted-foreground">
                          {a.owner_name || "-"}
                        </TableCell>
                        <TableCell className="max-w-[160px] py-1.5">
                          <div className="flex flex-wrap items-center gap-1">
                            {(a.tags_list ?? []).slice(0, 2).map((t, i) => (
                              <span
                                key={i}
                                className="rounded bg-purple-500/10 px-1 text-[10px] leading-4 text-purple-600 dark:text-purple-400"
                              >
                                {t}
                              </span>
                            ))}
                            {a.remark && (
                              <span
                                className="truncate text-[11px] text-amber-600 dark:text-amber-500"
                                title={a.remark}
                              >
                                {a.remark}
                              </span>
                            )}
                            {!a.remark && (a.tags_list ?? []).length === 0 && (
                              <span className="text-[11px] text-muted-foreground">
                                -
                              </span>
                            )}
                          </div>
                        </TableCell>
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
                <div className="flex items-center justify-between border-t border-border px-2 py-1.5">
                  <span className="text-[11px] text-muted-foreground">
                    共 {childTotal} 个账号 · 第 {childPageClamped}/
                    {childFilteredPages} 页
                  </span>
                  <div className="flex items-center gap-1">
                    <Button
                      variant="ghost"
                      size="sm"
                      className="h-6 px-2 text-[11px]"
                      disabled={childPageClamped <= 1}
                      onClick={() => childGoPage(childPageClamped - 1)}
                    >
                      上一页
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      className="h-6 px-2 text-[11px]"
                      disabled={childPageClamped >= childFilteredPages}
                      onClick={() => childGoPage(childPageClamped + 1)}
                    >
                      下一页
                    </Button>
                  </div>
                </div>
              </>
            )}
          </div>
        </div>
        <div className="flex items-center justify-end gap-2 border-t px-4 py-3 flex-shrink-0">
          <Button
            variant="ghost"
            size="sm"
            onClick={() => setChildDialogOpen(false)}
            disabled={childSaving}
          >
            取消
          </Button>
          <Button
            size="sm"
            onClick={() => void handleSaveChild()}
            disabled={childLoading || childSaving}
          >
            {childSaving ? "保存中..." : "保存"}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );

  // 添加账号对话框
  const addAccountDialog = (
    <Dialog
      open={addDialogOpen}
      onOpenChange={(open) => !open && setAddDialogOpen(false)}
    >
      <DialogContent className="w-[700px] max-w-[90vw] p-0 overflow-hidden max-h-[85vh] flex flex-col">
        <div className="flex items-center justify-between border-b px-4 py-3 flex-shrink-0">
          <span className="text-sm font-semibold">添加账号</span>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setAddDialogOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="space-y-4 p-4 overflow-y-auto">
          {/* 基本信息 */}
          <div className="space-y-2">
            <div className="text-xs font-semibold text-muted-foreground">
              基本信息
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <div className="text-xs font-medium">手机编号</div>
                <Input
                  value={addForm.phone_id}
                  onChange={(e) =>
                    setAddForm((p) => ({ ...p, phone_id: e.target.value }))
                  }
                  placeholder="手机编号（选填）"
                  className="h-8 text-xs"
                />
              </div>
              <div className="space-y-1">
                <div className="text-xs font-medium">
                  账号名称 <span className="text-destructive">*</span>
                </div>
                <Input
                  value={addForm.account_name}
                  onChange={(e) =>
                    setAddForm((p) => ({
                      ...p,
                      account_name: e.target.value,
                    }))
                  }
                  placeholder="账号名称"
                  className="h-8 text-xs"
                />
              </div>
            </div>
            <div className="space-y-1">
              <div className="text-xs font-medium">选择平台</div>
              <Popover open={addPlatformOpen} onOpenChange={setAddPlatformOpen}>
                <PopoverTrigger asChild>
                  <Button
                    variant="outline"
                    role="combobox"
                    aria-expanded={addPlatformOpen}
                    className="h-8 w-full justify-between px-3 text-xs font-normal"
                  >
                    <span className="truncate">
                      {remotePlatformLabels[addForm.platform] ??
                        PLATFORM_LABELS[addForm.platform] ??
                        addForm.platform ??
                        "选择平台"}
                    </span>
                    <LuChevronsUpDown className="ml-2 h-3 w-3 shrink-0 opacity-50" />
                  </Button>
                </PopoverTrigger>
                <PopoverContent className="w-[280px] p-0" align="start">
                  <Command>
                    <CommandInput
                      placeholder="搜索平台..."
                      className="h-8 text-xs"
                    />
                    <CommandList>
                      <CommandEmpty>未找到平台</CommandEmpty>
                      <CommandGroup>
                        {Object.entries(
                          // 平台列表以服务端 platform_config.json 动态映射为准（2026-12-10，
                          // 与网页后台账号管理一致）；服务端拉取失败时退回本地写死表兜底
                          Object.keys(remotePlatformLabels).length > 0
                            ? remotePlatformLabels
                            : PLATFORM_LABELS,
                        )
                          .sort((a, b) =>
                            zhCollator.compare(String(a[1]), String(b[1])),
                          )
                          .map(([key, label]) => (
                            <CommandItem
                              key={key}
                              value={`${label} ${key}`}
                              onSelect={() => {
                                setAddForm((p) => ({ ...p, platform: key }));
                                setAddPlatformOpen(false);
                              }}
                              className="text-xs"
                            >
                              <LuCheck
                                className={cn(
                                  "mr-2 h-3 w-3",
                                  addForm.platform === key
                                    ? "opacity-100"
                                    : "opacity-0",
                                )}
                              />
                              {label}
                            </CommandItem>
                          ))}
                      </CommandGroup>
                    </CommandList>
                  </Command>
                </PopoverContent>
              </Popover>
            </div>
          </div>

          {/* 登录信息 */}
          <div className="space-y-2 pt-2 border-t">
            <div className="text-xs font-semibold text-muted-foreground">
              登录信息
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <div className="text-xs font-medium">登录账号</div>
                <Input
                  value={addForm.login_account}
                  onChange={(e) =>
                    setAddForm((p) => ({
                      ...p,
                      login_account: e.target.value,
                    }))
                  }
                  placeholder="登录账号"
                  className="h-8 text-xs"
                />
              </div>
              <div className="space-y-1">
                <div className="text-xs font-medium">登录密码</div>
                <Input
                  type="password"
                  value={addForm.login_password}
                  onChange={(e) =>
                    setAddForm((p) => ({
                      ...p,
                      login_password: e.target.value,
                    }))
                  }
                  placeholder="登录密码"
                  className="h-8 text-xs"
                />
              </div>
            </div>
          </div>

          {/* 安全信息 */}
          <div className="space-y-2 pt-2 border-t">
            <div className="text-xs font-semibold text-muted-foreground">
              安全信息
            </div>
            <div className="grid grid-cols-2 gap-3">
              <div className="space-y-1">
                <div className="text-xs font-medium">绑定手机号</div>
                <Input
                  value={addForm.bind_phone}
                  onChange={(e) =>
                    setAddForm((p) => ({ ...p, bind_phone: e.target.value }))
                  }
                  placeholder="手机号（13800000000）或短信链接"
                  className="h-8 text-xs"
                />
              </div>
              <div className="space-y-1">
                <div className="text-xs font-medium">
                  安全连接 (2FA,身份验证器)
                </div>
                <Input
                  value={addForm.safe_link}
                  onChange={(e) =>
                    setAddForm((p) => ({ ...p, safe_link: e.target.value }))
                  }
                  placeholder="2FA 验证链接或身份验证器密钥"
                  className="h-8 text-xs"
                />
                <div className="text-[10px] text-muted-foreground">
                  💡 粘贴完整 2FA 链接，或直接填写身份验证器密钥也可以
                </div>
              </div>
            </div>
            <div className="space-y-1">
              <div className="text-xs font-medium">备用邮箱</div>
              <Input
                type="email"
                value={addForm.backup_email}
                onChange={(e) =>
                  setAddForm((p) => ({
                    ...p,
                    backup_email: e.target.value,
                  }))
                }
                placeholder="备用邮箱地址"
                className="h-8 text-xs"
              />
            </div>
            <div className="space-y-1">
              <div className="text-xs font-medium">归属人</div>
              <Popover open={addOwnerOpen} onOpenChange={setAddOwnerOpen}>
                <PopoverTrigger asChild>
                  <Button
                    variant="outline"
                    role="combobox"
                    aria-expanded={addOwnerOpen}
                    className="h-8 w-full justify-between px-3 text-xs font-normal"
                  >
                    <span className="truncate">
                      {(() => {
                        const u = users.find((x) => x.id === addForm.owner_id);
                        return u
                          ? u.real_name || u.username || `用户${u.id}`
                          : "未指定";
                      })()}
                    </span>
                    <LuChevronsUpDown className="ml-2 h-3 w-3 shrink-0 opacity-50" />
                  </Button>
                </PopoverTrigger>
                <PopoverContent className="w-[280px] p-0" align="start">
                  <Command>
                    <CommandInput
                      placeholder="搜索归属人..."
                      className="h-8 text-xs"
                    />
                    <CommandList>
                      <CommandEmpty>未找到用户</CommandEmpty>
                      <CommandGroup>
                        <CommandItem
                          value="__none__ 未指定"
                          onSelect={() => {
                            setAddForm((p) => ({ ...p, owner_id: 0 }));
                            setAddOwnerOpen(false);
                          }}
                          className="text-xs"
                        >
                          <LuCheck
                            className={cn(
                              "mr-2 h-3 w-3",
                              addForm.owner_id === 0
                                ? "opacity-100"
                                : "opacity-0",
                            )}
                          />
                          未指定
                        </CommandItem>
                        {users.map((u) => {
                          const name =
                            u.real_name || u.username || `用户${u.id}`;
                          return (
                            <CommandItem
                              key={u.id}
                              value={`${name} ${u.username ?? ""}`}
                              onSelect={() => {
                                setAddForm((p) => ({ ...p, owner_id: u.id }));
                                setAddOwnerOpen(false);
                              }}
                              className="text-xs"
                            >
                              <LuCheck
                                className={cn(
                                  "mr-2 h-3 w-3",
                                  addForm.owner_id === u.id
                                    ? "opacity-100"
                                    : "opacity-0",
                                )}
                              />
                              {name}
                            </CommandItem>
                          );
                        })}
                      </CommandGroup>
                    </CommandList>
                  </Command>
                </PopoverContent>
              </Popover>
            </div>
          </div>

          {/* 备注 */}
          <div className="space-y-2 pt-2 border-t">
            <div className="text-xs font-medium">备注</div>
            <textarea
              value={addForm.remark}
              onChange={(e) =>
                setAddForm((p) => ({ ...p, remark: e.target.value }))
              }
              placeholder="备注信息"
              rows={3}
              className="w-full rounded-md border bg-transparent px-3 py-2 text-sm focus:outline-none focus:ring-1 focus:ring-ring resize-none"
            />
          </div>

          {/* 标签 */}
          <div className="space-y-2 pt-2 border-t">
            <div className="text-xs font-medium">标签</div>
            <div className="flex flex-wrap gap-1.5 min-h-[32px] p-2 rounded-md border bg-background">
              {addForm.tags.map((tag, idx) => (
                <span
                  key={idx}
                  className="inline-flex items-center gap-1 rounded-md bg-accent px-2 py-0.5 text-xs"
                >
                  {tag}
                  <button
                    type="button"
                    onClick={() => {
                      setAddForm((p) => ({
                        ...p,
                        tags: p.tags.filter((_, i) => i !== idx),
                      }));
                    }}
                    className="text-muted-foreground hover:text-foreground"
                  >
                    <LuX className="h-3 w-3" />
                  </button>
                </span>
              ))}
              <input
                type="text"
                value={addForm.tagInput}
                onChange={(e) =>
                  setAddForm((p) => ({ ...p, tagInput: e.target.value }))
                }
                onKeyDown={(e) => {
                  if (e.key === "Enter" || e.key === ",") {
                    e.preventDefault();
                    const val = addForm.tagInput.trim();
                    if (val && !addForm.tags.includes(val)) {
                      setAddForm((p) => ({
                        ...p,
                        tags: [...p.tags, val],
                        tagInput: "",
                      }));
                    }
                  }
                }}
                placeholder="输入标签后回车"
                className="flex-1 min-w-[80px] bg-transparent text-xs outline-none"
              />
            </div>
          </div>
        </div>
        <div className="flex items-center justify-end gap-2 border-t px-4 py-3 flex-shrink-0">
          <Button
            variant="ghost"
            size="sm"
            onClick={() => setAddDialogOpen(false)}
            disabled={addSaving}
          >
            取消
          </Button>
          <Button
            size="sm"
            onClick={() => void handleSaveNewAccount()}
            disabled={addSaving}
          >
            {addSaving ? "创建中..." : "创建"}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );

  // 查看服务器 Cookie 对话框
  const cookieViewDialog = (
    <Dialog
      open={cookieViewOpen}
      onOpenChange={(o) => !o && setCookieViewOpen(false)}
    >
      <DialogContent className="w-[600px] max-w-[90vw] max-h-[80vh] p-0 overflow-hidden flex flex-col">
        <div className="px-4 py-3 border-b flex items-center justify-between flex-shrink-0">
          <div className="font-medium text-sm">
            服务器 Cookie -{" "}
            {cookieViewAccount?.account_name || cookieViewAccount?.id}
          </div>
          <button
            type="button"
            className="text-muted-foreground hover:text-foreground"
            onClick={() => setCookieViewOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </button>
        </div>
        <div className="flex-1 overflow-auto p-4">
          {cookieViewLoading ? (
            <div className="flex items-center justify-center py-12">
              <LuLoaderCircle className="h-6 w-6 animate-spin text-muted-foreground" />
              <span className="ml-2 text-sm text-muted-foreground">
                加载中...
              </span>
            </div>
          ) : cookieViewData?.cookie ? (
            <div className="space-y-3">
              <div className="flex items-center justify-between text-xs text-muted-foreground">
                <span>平台: {cookieViewData.platform || "-"}</span>
                <span>
                  更新时间:{" "}
                  {cookieViewData.cookie_updated_at
                    ? new Date(
                        cookieViewData.cookie_updated_at,
                      ).toLocaleString()
                    : "-"}
                </span>
              </div>
              <div className="border rounded-md p-3 bg-muted/30 font-mono text-xs max-h-[400px] overflow-auto whitespace-pre-wrap break-all">
                {typeof cookieViewData.cookie === "string"
                  ? cookieViewData.cookie
                  : JSON.stringify(cookieViewData.cookie, null, 2)}
              </div>
              <div className="flex justify-end gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  onClick={() => {
                    const text =
                      typeof cookieViewData.cookie === "string"
                        ? cookieViewData.cookie
                        : JSON.stringify(cookieViewData.cookie, null, 2);
                    navigator.clipboard.writeText(text);
                    showSuccessToast("已复制到剪贴板");
                  }}
                >
                  复制
                </Button>
              </div>
            </div>
          ) : (
            <div className="text-center py-12 text-sm text-muted-foreground">
              服务器暂无 Cookie 数据
            </div>
          )}
        </div>
      </DialogContent>
    </Dialog>
  );

  const codeEditDialog = (
    <Dialog
      open={codeEditOpen}
      onOpenChange={(open) => !open && setCodeEditOpen(false)}
    >
      <DialogContent className="w-[500px] max-w-[90vw] p-0 overflow-hidden">
        <div className="flex items-center justify-between border-b px-4 py-3">
          <span className="text-sm font-semibold">
            编辑验证码链接 - {codeEditAccount?.account_name}
          </span>
          <Button
            variant="ghost"
            size="sm"
            className="h-7 w-7 p-0"
            onClick={() => setCodeEditOpen(false)}
          >
            <LuX className="h-4 w-4" />
          </Button>
        </div>
        <div className="space-y-3 p-4">
          <div className="space-y-1">
            <div className="text-xs font-medium">2FA 链接</div>
            <Input
              value={editSafeLink}
              onChange={(e) => setEditSafeLink(e.target.value)}
              placeholder={`${CLOUD_ROOT}/tk/2fa.php?secret=...`}
              className="h-8 text-xs"
            />
            <p className="text-[11px] text-muted-foreground">
              支持 ?secret=XXX 格式的 URL（本地 TOTP 生成）或返回验证码的 API
            </p>
          </div>
          <div className="space-y-1">
            <div className="text-xs font-medium">短信验证链接</div>
            <Input
              value={editBindPhone}
              onChange={(e) => setEditBindPhone(e.target.value)}
              placeholder="https://third-api.tkib.org/...?secret=..."
              className="h-8 text-xs"
            />
            <p className="text-[11px] text-muted-foreground">
              返回验证码的 API URL 或手机号
            </p>
          </div>
        </div>
        <div className="flex justify-end gap-2 border-t px-4 py-2">
          <Button
            variant="outline"
            size="sm"
            className="h-7"
            onClick={() => setCodeEditOpen(false)}
            disabled={codeSaving}
          >
            取消
          </Button>
          <Button
            size="sm"
            className="h-7"
            onClick={() => void handleSaveCodes()}
            disabled={codeSaving}
          >
            {codeSaving ? "保存中..." : "保存"}
          </Button>
        </div>
      </DialogContent>
    </Dialog>
  );

  if (embedded) {
    return (
      <div
        className={`bwbrowser-cloud-page cloud-font-${cloudFontSize} flex h-full min-h-0 w-full flex-col gap-0 overflow-hidden`}
      >
        {content}
        {proxyDialog}
        {ownerDialog}
        {remarkDialog}
        {phoneIdDialog}
        {createProxyDialog}
        {batchProxyDialog}
        {editCloudProxyDialog}
        {editCloudProxyDialog}
        {envDialog}
        {boundEnvDialog}
        {codeEditDialog}
        {editAccountDialog}
        {childAccountDialog}
        {addAccountDialog}
        {cookieViewDialog}
      </div>
    );
  }

  return (
    <>
      <Dialog open={isOpen} onOpenChange={(open) => !open && onClose()}>
        <DialogContent
          className={`bwbrowser-cloud-page cloud-font-${cloudFontSize} flex h-[92vh] w-[96vw] max-w-[96vw] flex-row gap-0 overflow-hidden p-0`}
        >
          <div className="flex min-h-0 min-w-0 flex-1 flex-col">{content}</div>
          {/* 爆文库右侧内嵌面板 */}
          {baowenkuOpen && (
            <div className="flex w-[45%] min-w-[420px] shrink-0 flex-col border-l border-border bg-background">
              <div className="flex shrink-0 items-center justify-between border-b border-border px-3 py-2">
                <span className="flex items-center gap-1.5 text-sm font-semibold">
                  <LuUsers className="h-4 w-4" />
                  爆文库
                </span>
                <div className="flex items-center gap-1">
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs"
                    disabled={baowenkuLoading}
                    onClick={() => {
                      // 重新拉取自动登录 URL：iframe 整页重载并刷新登录态
                      setBaowenkuLoading(true);
                      invoke<string>("bwbrowser_get_baowenku_url")
                        .then((url) => {
                          setBaowenkuUrl(url);
                        })
                        .catch((err: unknown) => {
                          const msg =
                            err instanceof Error ? err.message : String(err);
                          showErrorToast(`刷新失败: ${msg}`);
                        })
                        .finally(() => {
                          setBaowenkuLoading(false);
                        });
                    }}
                  >
                    <LuRefreshCw
                      className={cn(
                        "mr-1 h-3 w-3",
                        baowenkuLoading && "animate-spin",
                      )}
                    />
                    刷新
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="h-7 px-2 text-xs"
                    onClick={() => setBaowenkuOpen(false)}
                  >
                    收起
                  </Button>
                </div>
              </div>
              <div className="min-h-0 flex-1">
                {baowenkuUrl ? (
                  <iframe
                    key={baowenkuUrl}
                    src={baowenkuUrl}
                    title="爆文库"
                    className="h-full w-full border-0"
                  />
                ) : (
                  <div className="flex h-full items-center justify-center text-sm text-muted-foreground">
                    正在打开爆文库...
                  </div>
                )}
              </div>
            </div>
          )}
        </DialogContent>
      </Dialog>
      {proxyDialog}
      {ownerDialog}
      {remarkDialog}
      {phoneIdDialog}
      {createProxyDialog}
      {batchProxyDialog}
      {envDialog}
      {boundEnvDialog}
      {codeEditDialog}
      {editAccountDialog}
      {qrDebugOverlay}
      {childAccountDialog}
      {addAccountDialog}
      {cookieViewDialog}
    </>
  );
}

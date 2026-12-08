//! 短信验证链接归一化（2026-11-29）。
//!
//! 云端账号 bind_phone 字段兼容两种写法：
//! 1. 纯手机号（13800000000 / 8613800000000）——推荐，最简单
//! 2. 旧完整链接（https://yacm.xin/tk/phone_code.php?k=...&phone=13800000000）
//!    ——历史数据，域名可能是 yacm.xin
//!
//! 统一归一化为 baowenku.com 的 phone_code.php 接口：
//! - 手机号模式：GET phone_code.php?k=yacm-sms-2026&phone=<号码>（HTML 大字页，
//!   文本里第一个 4-8 位数字即验证码；服务端自动扫全部公司日志定位号码）
//! - 完整链接模式：保留原 query，仅把域名换成 baowenku.com（密钥/company_id
//!   等参数不动）
//! - 完整链接但无法解析出 phone：原样返回（向后兼容任意第三方短信接口）
//!
//! Rust 侧自动填表（login_autofill.rs）用 extract_phone_number 取纯号码
//! 传 api_phone_sms.php；两侧行为对齐。

import { CLOUD_DOMAIN } from "@/lib/cloud-config";

/** SMS 速查页访问密钥（与服务器 tk/phone_code.php 的 $ACCESS_KEY 一致） */
const PHONE_CODE_ACCESS_KEY = "yacm-sms-2026";

/** 判断字符串是不是纯手机号（可带 86 前缀）：7-15 位数字 */
export function isBarePhoneNumber(s: string): boolean {
  return /^\d{7,15}$/.test(s.trim());
}

/** 去掉 86 国家码前缀（13 位且 86 开头） */
function strip86(p: string): string {
  return p.length === 13 && p.startsWith("86") ? p.slice(2) : p;
}

/**
 * 从任意 bind_phone 值提取纯手机号：
 * - 纯数字串 → 直接去 86 前缀
 * - URL → 取 phone 参数（或 URL 路径/query 里第一个 11 位手机号）
 * - 提取不到 → 空串
 */
export function extract_phone_number(raw: string): string {
  return extract_phone_numbers(raw)[0] || "";
}

/**
 * 2026-12-08 多手机号支持：从 bind_phone 提取全部纯手机号。
 * 分隔符：下划线 / 半角逗号 / 全角逗号 / 分号 / 竖线 / 空白；
 * 每个分段按 extract_phone_number 的规则归一化（纯数字去 86 / URL 取 phone 参数），
 * 去重保序；与 Rust 侧 extract_phone_numbers_from_bind_phone 行为对齐。
 */
export function extract_phone_numbers(raw: string): string[] {
  const s = (raw || "").trim();
  if (!s) return [];
  const parts = s
    .split(/[_，,;；|\s]+/)
    .map((p) => p.trim())
    .filter(Boolean);
  const out: string[] = [];
  for (const p of parts) {
    const v = extract_phone_number_single(p);
    if (v && !out.includes(v)) out.push(v);
  }
  return out;
}

/** 单段提取（extract_phone_number 的原始单值逻辑） */
function extract_phone_number_single(s: string): string {
  if (isBarePhoneNumber(s)) return strip86(s);
  if (/^https?:\/\//i.test(s)) {
    try {
      const u = new URL(s);
      const q = u.searchParams.get("phone");
      if (q) return strip86(q.replace(/\D+/g, ""));
      // 兜底：整个 URL 里第一个 11 位手机号
      const m = s.match(/(?<!\d)1[3-9]\d{9}(?!\d)/);
      return m ? m[0] : "";
    } catch {
      return "";
    }
  }
  return "";
}

/**
 * bind_phone → 实际请求 URL（前端 fetch 用）：
 * - 纯手机号 → https://baowenku.com/tk/phone_code.php?k=...&phone=<号码>
 * - 完整链接 → 域名强制换成 baowenku.com，其余 query 原样
 * - 其他/解析失败 → 原样返回
 */
export function normalize_sms_url(raw: string): string {
  const s = (raw || "").trim();
  if (!s) return "";
  // 2026-12-08 多手机号：全部分段都是裸号码时（_ 或 , 分隔），把整组号码
  // 逗号串传给 phone_code.php（服务端任一 SIM 匹配取最新码）
  const parts = s
    .split(/[_，,;；|\s]+/)
    .map((p) => p.trim())
    .filter(Boolean);
  if (parts.length > 1 && parts.every((p) => isBarePhoneNumber(p))) {
    const list = [...new Set(parts.map(strip86))];
    return `https://${CLOUD_DOMAIN}/tk/phone_code.php?k=${PHONE_CODE_ACCESS_KEY}&phone=${list.join(",")}`;
  }
  if (isBarePhoneNumber(s)) {
    return `https://${CLOUD_DOMAIN}/tk/phone_code.php?k=${PHONE_CODE_ACCESS_KEY}&phone=${strip86(s)}`;
  }
  if (/^https?:\/\//i.test(s)) {
    try {
      const u = new URL(s);
      u.protocol = "https:";
      u.host = CLOUD_DOMAIN;
      // 路径不是 phone_code.php 的（第三方接口）原样返回域名归一结果
      return u.toString();
    } catch {
      return s;
    }
  }
  return s;
}

/** 服务端短信时间「2026-11-29 15:48:03」→ 短显示：当天只显示「15:48」，跨天带「11-29 15:48」 */
export function smsTimeShort(time: string): string {
  const m = time.match(/(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2})/);
  if (!m) return time;
  const [, y, mo, d, h, mi] = m;
  const now = new Date();
  const sameDay =
    Number(y) === now.getFullYear() &&
    Number(mo) === now.getMonth() + 1 &&
    Number(d) === now.getDate();
  return sameDay ? `${h}:${mi}` : `${mo}-${d} ${h}:${mi}`;
}

/** 短信接收时间距今是否超过 5 分钟（超过则验证码大概率已过期，UI 变橙提醒） */
export function isSmsTimeStale(time: string): boolean {
  const m = time.match(/^(\d{4})-(\d{2})-(\d{2}) (\d{2}):(\d{2}):(\d{2})$/);
  if (!m) return false;
  const [, y, mo, d, h, mi, se] = m.map(Number) as unknown as number[];
  const t = new Date(y, mo - 1, d, h, mi, se).getTime();
  if (Number.isNaN(t)) return false;
  return Date.now() - t > 5 * 60 * 1000;
}

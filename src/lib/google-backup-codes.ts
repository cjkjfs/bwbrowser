//! Google 备用验证码（2026-12-08）解析与格式化。
//!
//! Google 一次下发 10 个 8 位备用验证码（每个只能用一次），原始文本形如：
//!   1. 8086 8007		 6. 4216 0716
//!   2. 3400 2648		 7. 5642 9149
//!   ...
//!   (kurtenbachdelger827@gmail.com)
//!   * 每个备用验证码只能使用一次。
//!   * 这些验证码的生成时间：2026年12月7日。
//!
//! 存储格式（tiktok_accounts.google_backup_codes）：逗号分隔的 8 位纯数字码，
//! 已用序号存 google_backup_codes_used（1 基，逗号分隔如 "1,3"）。

/** 8 位码（允许中间夹 0-2 个空白）；前后不能紧贴数字，防止从手机号/长数字串里误切 */
const CODE_PAIR_RE = /(?<!\d)(\d{4})[\s\u00a0\u3000]{0,2}(\d{4})(?!\d)/g;

/**
 * 从任意粘贴文本提取全部 8 位备用验证码（去重保序）。
 * 兼容：Google 原始复制文本（4+4 带空格/全角空格）、纯 8 位码、
 * 已归一化的逗号分隔串。邮箱/日期/序号等噪音天然不含 8 连位数字，不会被误提。
 */
export function parseGoogleBackupCodes(raw: string): string[] {
  const s = (raw || "").trim();
  if (!s) return [];
  const out: string[] = [];
  for (const m of s.matchAll(CODE_PAIR_RE)) {
    const code = (m[1] + m[2]).slice(0, 8);
    if (!out.includes(code)) out.push(code);
  }
  return out;
}

/** 8 位码 → 显示格式「8086 8007」 */
export function formatGoogleBackupCode(code: string): string {
  return code.length === 8 ? `${code.slice(0, 4)} ${code.slice(4)}` : code;
}

/**
 * codes 数组 → 存储串（逗号分隔 8 位纯数字）。空数组返回空串（= 服务端清空）。
 */
export function joinGoogleBackupCodes(codes: string[]): string {
  return codes.join(",");
}

/** 存储串（逗号分隔）→ 已用序号数组（1 基，过滤非法/越界） */
export function parseGoogleBackupUsed(
  raw: string | null | undefined,
  total?: number,
): number[] {
  const s = (raw || "").trim();
  if (!s) return [];
  const out: number[] = [];
  for (const part of s.split(",")) {
    const n = Number(part.trim());
    if (
      Number.isInteger(n) &&
      n >= 1 &&
      (total === undefined || n <= total) &&
      !out.includes(n)
    ) {
      out.push(n);
    }
  }
  return out;
}

/** 已用序号数组 → 存储串 */
export function joinGoogleBackupUsed(used: number[]): string {
  return [...used].sort((a, b) => a - b).join(",");
}

//! 云端用户偏好 KV（2026-11-29）。
//!
//! 页面级 UI 设置（列显隐、筛选栏 tab 显隐、文字大小等）存云端
//! bwbrowser_sync.php save_user_setting / get_user_setting（用户级，登录认证），
//! 换机子登录同一账号即同步。本地 localStorage 作缓存兜底：
//! - 读：云端优先；未登录/网络失败/云端无数据 → 用本地缓存（上次同步的值）
//! - 写：写云端 + 立即写本地缓存（下次离线打开也有值）

import { invoke } from "@tauri-apps/api/core";

/**
 * 从云端读一个用户偏好；失败/无数据时返回 null（调用方回退本地缓存或默认值）。
 * 返回原始字符串（JSON 文本由调用方自行 parse）。
 */
export async function cloudPrefLoad(key: string): Promise<string | null> {
  try {
    return await invoke<string | null>("bwbrowser_get_user_setting", {
      settingKey: key,
    });
  } catch {
    return null;
  }
}

/**
 * 保存一个用户偏好到云端；成功后同步写一份到本地缓存 key。
 * 云端失败时本地缓存仍写入（本次会话生效，下次打开有网再同步）。
 */
export async function cloudPrefSave(
  key: string,
  value: string,
  cacheKey?: string,
): Promise<void> {
  try {
    await invoke("bwbrowser_save_user_setting", {
      settingKey: key,
      data: value,
    });
  } catch {
    // 未登录/网络失败：本地缓存仍写，本次会话生效
  }
  if (cacheKey) {
    try {
      localStorage.setItem(cacheKey, value);
      return;
    } catch {
      /* localStorage 不可用（如 webview 数据被清理后首次写入失败）忽略 */
    }
  }
}

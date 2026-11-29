//! 二维码生成（文本 → PNG），供「编辑账号 → 扫码到手机」用。
//!
//! 2026-11-29：改为服务器 PHP 直出 PNG（qr_api.php，phpqrcode 库，
//! 与 quick_copy.php 同源算法）。客户端 <img src> 直接引用 URL：
//! img 加载不受 CORS 限制，且彻底绕开本地 canvas 渲染的兼容问题。

import { CLOUD_DOMAIN } from "@/lib/cloud-config";

/** 文本转二维码 PNG URL。scale 控制清晰度（1-12），margin 为留白模块数。 */
export function textToQrDataUrl(text: string, scale = 6, margin = 2): string {
  return `https://${CLOUD_DOMAIN}/tk/qr_api.php?text=${encodeURIComponent(text)}&s=${scale}&m=${margin}`;
}

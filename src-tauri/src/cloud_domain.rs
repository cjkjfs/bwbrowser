//! 云端域名的唯一来源。
//!
//! 整个后端所有云端地址都由本文件派生：只改 `cloud_host!()` 里的域名，
//! API、同步、远程中继、PHP 接口、下载、更新、内核清单等全部 URL 跟着变，
//! 不需要再动其他任何文件。
//!
//! 前端对应文件是 `src/lib/cloud-config.ts` 的 `CLOUD_DOMAIN`，两处需保持一致。

/// 云端主域名（唯一需要修改的地方）
macro_rules! cloud_host {
  () => {
    "baowenku.com"
  };
}

/// 裸域，例如 `baowenku.com`
///
/// 生产 URL 均由 `cloud_host!()` 直接展开（见下方各常量），此处单独定义仅供
/// 文档与测试断言使用，因此允许 dead_code 以避免误报。
#[allow(dead_code)]
pub const CLOUD_DOMAIN: &str = cloud_host!();

/// 站点根（HTTPS），例如 `https://baowenku.com`
pub const CLOUD_ROOT: &str = concat!("https://", cloud_host!());

/// 后端 REST API + 远程 MCP，与站点同域，例如 `https://baowenku.com`
pub const CLOUD_API_URL: &str = CLOUD_ROOT;

/// 云端同步服务，与站点同域，例如 `https://baowenku.com`
pub const CLOUD_SYNC_URL: &str = CLOUD_ROOT;

/// 远程桌面中继 WebSocket，例如 `wss://baowenku.com/relay`
pub const RELAY_URL: &str = concat!("wss://", cloud_host!(), "/relay");

/// 远程管理 / VPS 登录接口（remote_api.php）
pub const REMOTE_API_URL: &str = concat!("https://", cloud_host!(), "/tk/remote_api.php");

/// 中继控制页，局域网不可达时的回退入口（remote_app.php）
pub const RELAY_CONTROL_URL: &str = concat!("https://", cloud_host!(), "/tk/remote_app.php");

/// Bwbrowser 云端 API（登录/同步）
pub const BWBROWSER_API_URL: &str = concat!("https://", cloud_host!(), "/tk/bwbrowser_sync.php");

/// AI 洗稿本地程序网关（密钥下发 / 查重 / 上报计费）
pub const AI_REWRITE_API_URL: &str = concat!("https://", cloud_host!(), "/tk/ai_rewrite_api.php");

/// AI 助手 cron 网关（平台数据更新触发/查询，同 ai_client_tokens 鉴权，按次计费）
pub const AI_AGENT_CRON_API_URL: &str =
  concat!("https://", cloud_host!(), "/tk/ai_agent_cron_api.php");

/// 平台配置 API（平台 creator_url / login_check）
pub const PLATFORM_CONFIG_API_URL: &str =
  concat!("https://", cloud_host!(), "/tk/api_get_platform_config.php");

/// 视频下载工具镜像（yt-dlp / ffmpeg 归档 / quickjs，nginx 静态托管在
/// dl/tools/）。GitHub releases 从国内直连极慢，初次装工具/缺组件时优先走
/// 这里（自家服务器直连秒级），失败再回退官方源。
pub const SERVER_TOOLS_BASE_URL: &str = concat!("https://", cloud_host!(), "/dl/tools/");

/// 短信验证码 API（按手机号取最新短信验证码，自动填表 phone/sms 步骤用）
pub const SMS_CODE_API_URL: &str = concat!("https://", cloud_host!(), "/tk/api_phone_sms.php");

/// Wayfern Token 接口
pub const WAYFERN_TOKEN_API_URL: &str =
  concat!("https://", cloud_host!(), "/tk/api_auth_wayfern_start.php");

/// Simprint 云端账号 API
pub const SIMPRINT_ACCOUNTS_URL: &str =
  concat!("https://", cloud_host!(), "/tk/bwbrowser_accounts.php");

/// 用户管理 API
pub const BWBROWSER_USERS_API_URL: &str = concat!("https://", cloud_host!(), "/tk/users.php");

/// 门禁开门 API（魔点远程开门，BW Browser 客户端走 auth_username+auth_token 通道）
pub const DOOR_API_URL: &str = concat!("https://", cloud_host!(), "/tk/door.php");

/// VPS 自动登录页
pub const LOGIN_URL: &str = concat!("https://", cloud_host!(), "/tk/login.php");

/// 浏览器二进制下载目录
pub const BROWSER_DOWNLOAD_URL: &str = concat!("https://", cloud_host!(), "/download");

/// 应用更新检查接口
pub const UPDATE_CHECK_URL: &str = concat!("https://", cloud_host!(), "/tk/bwbrowser_updates.php");

/// Wayfern 内核版本清单
pub const WAYFERN_JSON_URL: &str = concat!(
  "https://",
  cloud_host!(),
  "/tk/download/kernel/wayfern.json"
);

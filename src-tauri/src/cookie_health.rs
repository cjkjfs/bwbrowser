//! Platform cookie validity checker.
//!
//! Probes each configured platform by navigating to its main URL with the
//! profile's cookies attached. A response that is a normal page (not a
//! redirect to a login screen) means the cookie is still valid.
//!
//! The check is fire-and-forget: launched as a detached async task so it
//! never blocks the browser launch itself.

use crate::cookie_manager::CookieManager;
use log::{debug, info};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

/// How long one platform probe may take before giving up.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

const PROBE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// How long between two consecutive runs for the same profile.
const COOLDOWN_SECS: u64 = 60;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
  /// All indicators point to a live session — the cookie is good.
  Valid,
  /// The response was reachable but something in it said "you need to log in".
  Expired,
  /// The cookie is missing for this domain entirely.
  Missing,
  /// We couldn't tell because the network was unavailable or the request failed.
  Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CookieHealthResult {
  pub profile_id: String,
  pub profile_name: String,
  pub domain: String,
  pub url: String,
  pub status: HealthStatus,
  pub message: String,
}

/// Last cookie-health verdict for a local profile, persisted so the accounts
/// table can show a stable green/yellow dot between launches.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ProfileHealthRecord {
  pub status: HealthStatus,
  pub message: String,
  pub checked_at: u64,
}

/// Where the per-profile health verdicts live (a small JSON keyed by
/// `profile_id`). Local-only: this is about this machine's browser sessions,
/// so a server column would be the wrong home for it.
fn account_health_file() -> std::path::PathBuf {
  crate::app_dirs::data_dir().join("account_health.json")
}

/// Load every stored per-profile health verdict.
pub fn profile_health_map() -> HashMap<String, ProfileHealthRecord> {
  match std::fs::read_to_string(account_health_file()) {
    Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
    Err(_) => HashMap::new(),
  }
}

/// The stored verdict for one platform of one profile (the aggregate under the
/// bare profile id is "valid if any platform is valid", which a single-site
/// pool must not read as its own answer).
pub fn platform_health(profile_id: &str, platform: &str) -> Option<ProfileHealthRecord> {
  profile_health_map().remove(&format!("{profile_id}#{platform}"))
}

fn save_profile_health(map: &HashMap<String, ProfileHealthRecord>) {
  let dir = crate::app_dirs::data_dir();
  let _ = std::fs::create_dir_all(&dir);
  if let Ok(s) = serde_json::to_string_pretty(map) {
    let _ = std::fs::write(account_health_file(), s);
  }
}

fn store_profile_health(profile_id: &str, record: ProfileHealthRecord) {
  let mut map = profile_health_map();
  map.insert(profile_id.to_string(), record);
  save_profile_health(&map);
}

/// Publicly persist a fresh health verdict for a profile. Used by the cookie-
/// injection path to mark a session Valid immediately after a successful cloud
/// restore, so competing mechanisms (e.g. the autofill watcher) stop treating
/// the still-open page as "needs a manual login".
pub fn set_profile_health(profile_id: &str, status: HealthStatus, message: &str) {
  let record = ProfileHealthRecord {
    status,
    message: message.to_string(),
    checked_at: crate::proxy_manager::now_secs(),
  };
  let mut map = profile_health_map();
  map.insert(profile_id.to_string(), record);
  save_profile_health(&map);
}

/// Reduce a set of per-platform probe results to one verdict: green only when
/// at least one probe is `Valid`; otherwise the first probe's status. Returns
/// None when there was nothing to judge (no cookies / cooldown fired).
pub fn best_health(results: &[CookieHealthResult], now_secs: u64) -> Option<ProfileHealthRecord> {
  if results.is_empty() {
    return None;
  }
  Some(ProfileHealthRecord {
    status: if results.iter().any(|r| r.status == HealthStatus::Valid) {
      HealthStatus::Valid
    } else {
      results[0].status.clone()
    },
    message: results[0].message.clone(),
    checked_at: now_secs,
  })
}

/// Stable string key used by the frontend's status dot.
pub fn health_status_str(status: &HealthStatus) -> &'static str {
  match status {
    HealthStatus::Valid => "valid",
    HealthStatus::Expired => "expired",
    HealthStatus::Missing => "missing",
    HealthStatus::Unknown => "unknown",
  }
}

/// One platform to probe.
#[derive(Debug, Clone)]
pub struct PlatformRule {
  /// Stable key used to look the rule up from a platform name (e.g. "douyin").
  pub key: &'static str,
  /// The URL the probe navigates to.
  pub url: &'static str,
  /// Cookie domains that belong to this platform. A stored cookie whose domain
  /// equals one of these, or is a subdomain of one, is attached to the probe.
  pub domains: &'static [&'static str],
  /// Login-session cookie names (aligned with `cookie_sync::has_login_cookies`).
  /// At least two, present and unexpired, mean the session is valid. This is
  /// the primary verdict — SPA platforms (douyin, tiktok, …) render the same
  /// HTML shell to logged-in and logged-out visitors, so response-body probing
  /// cannot distinguish them and would misreport valid sessions as expired.
  pub session_cookies: &'static [&'static str],
  /// Whether to additionally confirm with a live HTTP probe. Only enabled for
  /// platforms whose server-rendered HTML reliably separates login states
  /// (YouTube is verified; the rest of the catalog keeps this off).
  pub network_probe: bool,
  /// Loose mode: judge by domain cookie presence instead of named session
  /// cookies. Used when a platform's real login cookie names vary (e.g. pdd
  /// covers both the PC mall and the live-creator site with different names).
  pub loose: bool,
  /// Response body substrings that mean "you are logged in".
  pub session_indicators: &'static [&'static str],
  /// Response body substrings that mean "you are NOT logged in".
  pub login_indicators: &'static [&'static str],
  /// HTTP status codes that are considered a successful page load.
  pub ok_status_range: (u16, u16),
}

/// Look up a platform rule by its key. Case-insensitive, with a few aliases
/// ("twitter" -> "x"). Returns None when the platform has no probe rule, so
/// callers can silently fall back to their existing logic.
pub fn rule_for_platform(platform: &str) -> Option<&'static PlatformRule> {
  let key = platform.trim().to_lowercase();
  // 云端下发的规则优先（新平台不发版即可生效）；本地表兜底。
  if let Some(r) = CLOUD_RULES.read().unwrap().get(key.as_str()) {
    return Some(r);
  }
  let canonical = match key.as_str() {
    "twitter" | "tw" => "x",
    "youtube" | "yt" => "youtube",
    "douyincn" | "douyin" | "抖音" | "dy" | "douyin_hao" | "抖音号" => "douyin",
    "tiktok" | "tk" | "tiktok us" => "tiktok",
    "tiktok_drama" | "tiktok短剧" => "tiktok_drama",
    "toutiao" | "头条" | "今日头条" | "tt" => "toutiao",
    "netease" | "网易" | "网易邮箱" | "mail_163" => "netease",
    "bilibili" | "b站" | "哔哩哔哩" => "bilibili",
    "weibo" | "微博" | "wb" | "wb_zt" => "weibo",
    "xiaohongshu" | "小红书" | "xhs" | "little_red_book" => "xiaohongshu",
    "kuaishou" | "快手" => "kuaishou",
    "facebook" | "fb" => "facebook",
    "instagram" | "ig" => "instagram",
    "github" | "gh" => "github",
    "baijiahao" | "百度号" | "百家号" | "baidu" | "百度" => "baijiahao",
    "tieba" | "百度贴吧" => "tieba",
    "taobao" | "淘宝" => "taobao",
    "youku" | "优酷" => "youku",
    "jingdong" | "京东" | "jd" => "jingdong",
    "tengxun_video" | "腾讯视频" | "qq" | "qq视频" => "tengxun_video",
    "zhihu" | "知乎" | "zhihu_zhuanlan" | "知乎专栏" => "zhihu",
    "xueqiu" | "雪球" => "xueqiu",
    "pdd" | "拼多多" => "pdd",
    "csdn" => "csdn",
    "juejin" | "掘金" => "juejin",
    "wechat_mp" | "微信公众号" => "wechat_mp",
    "xigua" | "西瓜视频" => "xigua",
    "douyin_xingtu" | "巨量星图" => "douyin_xingtu",
    "dian" | "大众点评" | "点评" => "dian",
    "wechat_video" | "微信视频号" | "视频号" => "wechat_video",
    "iqiyi" | "爱奇艺" => "iqiyi",
    "sohu_video" | "sohu" | "搜狐" | "搜狐视频" => "sohu_video",
    "meituan" | "美团" => "meituan",
    "eleme" | "饿了么" => "eleme",
    "vipshop" | "vip" | "唯品会" => "vipshop",
    "suning" | "苏宁" => "suning",
    "dingtalk" | "钉钉" => "dingtalk",
    "mango_tv" | "芒果tv" | "芒果" | "芒果TV" => "mango_tv",
    "mogu_v" | "蘑菇街" => "mogu_v",
    "dangdang" | "当当" => "dangdang",
    "kaola" | "考拉" | "网易考拉" => "kaola",
    "yhd" | "一号店" => "yhd",
    "flyme" | "meizu" | "魅族" => "flyme",
    "oppo" => "oppo",
    "vivo" => "vivo",
    "huawei" | "华为" => "huawei",
    "xiaomi" | "小米" => "xiaomi",
    "360" => "360",
    "sina" | "新浪" => "sina",
    "eastmoney" | "东方财富" => "eastmoney",
    "wallstreetcn" | "华尔街见闻" => "wallstreetcn",
    "cls" | "财联社" => "cls",
    "yicai" | "第一财经" => "yicai",
    "ifeng" | "凤凰网" => "ifeng",
    "people" | "人民网" => "people",
    "cctv" | "央视网" => "cctv",
    "china" | "中国网" => "china",
    "gmw" | "光明网" => "gmw",
    "huanqiu" | "环球网" => "huanqiu",
    "eastday" | "东方网" => "eastday",
    "redstar" | "红星新闻" => "redstar",
    other => other,
  };
  PLATFORM_RULES.iter().find(|r| r.key == canonical)
}

/// 云端下发的登录探测规则（platform_config.json 平台条目的 `cookie_probe` 字段）。
///
/// 本地表（PLATFORM_RULES）覆盖已知平台；云端规则让新平台不发版就能回传
/// cookie——服务端给平台条目加一段 `cookie_probe`，客户端启动时拉取注册。
static CLOUD_RULES: LazyLock<std::sync::RwLock<HashMap<String, &'static PlatformRule>>> =
  LazyLock::new(|| std::sync::RwLock::new(HashMap::new()));

/// A platform's `cookie_probe` object from the cloud platform config, in owned
/// form (the fetch layer parses JSON into this; `register_cloud_rule` seals it).
#[derive(Debug, Clone, Deserialize)]
pub struct CloudCookieProbe {
  pub url: String,
  pub domains: Vec<String>,
  #[serde(default)]
  pub session_cookies: Vec<String>,
  #[serde(default)]
  pub network_probe: bool,
  #[serde(default)]
  pub loose: bool,
}

/// Register a cloud-delivered probe rule for `platform` (no-op if already
/// registered — the config is fetched per launch, the rule set is sealed once).
///
/// Strings are leaked into `&'static` so the rule can flow through the
/// `&'static PlatformRule` pipeline unchanged; a rule set is a few hundred
/// bytes per platform and registered at most once per platform per session.
pub fn register_cloud_rule(platform: &str, probe: CloudCookieProbe) {
  let key = platform.trim().to_lowercase();
  if key.is_empty() || probe.url.is_empty() || probe.domains.is_empty() {
    return;
  }
  if CLOUD_RULES.read().unwrap().contains_key(&key) {
    return;
  }
  let leak_str = |s: String| Box::leak(s.into_boxed_str()) as &'static str;
  let leak_list = |v: Vec<String>| -> &'static [&'static str] {
    Box::leak(
      v.into_iter()
        .map(&leak_str)
        .collect::<Vec<_>>()
        .into_boxed_slice(),
    )
  };
  let rule = Box::leak(Box::new(PlatformRule {
    key: leak_str(key.clone()),
    url: leak_str(probe.url),
    domains: leak_list(probe.domains),
    session_cookies: leak_list(probe.session_cookies),
    network_probe: probe.network_probe,
    loose: probe.loose,
    session_indicators: leak_list(Vec::new()),
    login_indicators: leak_list(Vec::new()),
    ok_status_range: (200, 299),
  }));
  CLOUD_RULES.write().unwrap().insert(key, rule);
}

/// True when a cloud-delivered rule is already registered for `platform`.
pub fn has_cloud_rule(platform: &str) -> bool {
  CLOUD_RULES
    .read()
    .unwrap()
    .contains_key(platform.trim().to_lowercase().as_str())
}

static PLATFORM_RULES: LazyLock<Vec<PlatformRule>> = LazyLock::new(platform_rules);

fn platform_rules() -> Vec<PlatformRule> {
  vec![
    // YouTube — session cookies (SID family) plus a verified body probe.
    PlatformRule {
      key: "youtube",
      url: "https://www.youtube.com",
      domains: &["youtube.com", "google.com", "youtu.be"],
      session_cookies: &[
        "LOGIN_INFO",
        "SID",
        "__Secure-1PSID",
        "__Secure-3PSID",
        "SIDCC",
      ],
      network_probe: true,
      loose: false,
      session_indicators: &["INNERTUBE_API_KEY", "clientScript"],
      login_indicators: &["signin", "login", "/accounts/signin"],
      ok_status_range: (200, 299),
    },
    // Douyin (Chinese TikTok) — session cookies are the only reliable signal;
    // the creator center serves an identical SPA shell to guests.
    PlatformRule {
      key: "douyin",
      url: "https://creator.douyin.com/",
      domains: &["douyin.com", "douyincdn.com", "amemv.com"],
      session_cookies: &["sessionid", "sessionid_ss", "sid_tt", "uid_tt"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // TikTok (international) — same session-cookie family as douyin.
    PlatformRule {
      key: "tiktok",
      url: "https://www.tiktok.com",
      domains: &["tiktok.com", "tiktokcdn.com", "tiktokv.com"],
      session_cookies: &["sessionid", "sessionid_ss", "sid_tt", "uid_tt"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // TikTok 短剧中心（tiktokdramacenter.com）— 登录 cookie 名未知，
    // 走 loose：任意两个未过期的站点域 cookie 视为有会话。
    // session_cookies 填 TikTok SSO 家族仅作备案，判定由 loose 分支负责。
    PlatformRule {
      key: "tiktok_drama",
      url: "https://www.tiktokdramacenter.com/",
      domains: &["tiktokdramacenter.com"],
      session_cookies: &["sessionid", "sessionid_ss"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Instagram — sessionid family.
    PlatformRule {
      key: "instagram",
      url: "https://www.instagram.com",
      domains: &["instagram.com", "cdninstagram.com"],
      session_cookies: &["sessionid", "ds_user_id", "csrftoken"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Twitter / X — auth_token + twid are set on login only.
    PlatformRule {
      key: "x",
      url: "https://x.com",
      domains: &["x.com", "twitter.com", "twimg.com"],
      session_cookies: &["auth_token", "twid"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Facebook — c_user + xs are the classic logged-in pair.
    PlatformRule {
      key: "facebook",
      url: "https://www.facebook.com",
      domains: &["facebook.com", "fbcdn.net"],
      session_cookies: &["c_user", "xs", "fr", "sb"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // LinkedIn — li_at is the session bearer.
    PlatformRule {
      key: "linkedin",
      url: "https://www.linkedin.com",
      domains: &["linkedin.com", "licdn.com"],
      session_cookies: &["li_at", "li_rm"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Reddit — reddit_session plus the API token.
    PlatformRule {
      key: "reddit",
      url: "https://www.reddit.com",
      domains: &["reddit.com", "redd.it"],
      session_cookies: &["reddit_session", "token_v2"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Toutiao / Jinri Toutiao — sessionid family (mp.toutiao.com is the
    // creator console, SPA like douyin so no network probe).
    PlatformRule {
      key: "toutiao",
      url: "https://mp.toutiao.com/",
      domains: &["toutiao.com", "bytedance.com", "byteimg.com", "douyin.com"],
      session_cookies: &[
        "sessionid",
        "sessionid_ss",
        "sid_tt",
        "passport_csrf_token",
        "uid_tt_ss",
        "sid_guard",
      ],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Netease mail — NTES session cookies.
    PlatformRule {
      key: "netease",
      url: "https://mail.163.com/",
      domains: &["163.com", "126.com", "netease.com"],
      session_cookies: &[
        "P_INFO",
        "S_INFO",
        "NTES_SESS",
        "NTES_PASS",
        "MAIL_SINFO",
        "MAIL163_SINFO",
      ],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Outlook / Microsoft account — MS auth cookies.
    PlatformRule {
      key: "outlook",
      url: "https://outlook.live.com/mail/",
      domains: &[
        "outlook.com",
        "live.com",
        "office.com",
        "microsoft.com",
        "msn.com",
      ],
      session_cookies: &["MSCC", "MSPAuth", "MSAuth1", "RPSSecAuth"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Bilibili — SESSDATA is the session bearer.
    PlatformRule {
      key: "bilibili",
      url: "https://www.bilibili.com/",
      domains: &["bilibili.com", "bilivideo.com", "bilivideo.cn", "hdslb.com"],
      session_cookies: &["SESSDATA", "bili_jct", "DedeUserID", "DedeUserID__ckMd5"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Weibo — SUB family.
    PlatformRule {
      key: "weibo",
      url: "https://weibo.com/",
      domains: &["weibo.com", "weibo.cn", "sina.com.cn", "sinaimg.cn"],
      session_cookies: &["SUB", "SUBP", "SSOLockpin"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Xiaohongshu — web_session is the session bearer.
    PlatformRule {
      key: "xiaohongshu",
      url: "https://www.xiaohongshu.com/",
      domains: &["xiaohongshu.com", "xhscdn.com"],
      session_cookies: &["web_session", "xsecappid"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Kuaishou — userId/passToken session pair.
    PlatformRule {
      key: "kuaishou",
      url: "https://www.kuaishou.com/",
      domains: &[
        "kuaishou.com",
        "gifshow.com",
        "kwaicdn.com",
        "yxixy.com",
        "chenzhongtech.com",
      ],
      session_cookies: &["userId", "passToken", "kuaishou.server.web_st"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // GitHub — logged_in/dotcom_user/user_session are set on login only.
    PlatformRule {
      key: "github",
      url: "https://github.com/",
      domains: &["github.com", "githubusercontent.com"],
      session_cookies: &["logged_in", "dotcom_user", "user_session"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Baidu / 百家号 — BDUSS family is set on passport login only.
    PlatformRule {
      key: "baijiahao",
      url: "https://baijiahao.baidu.com/",
      domains: &["baidu.com", "bdstatic.com", "bdimg.com"],
      session_cookies: &["BDUSS", "BDUSS_BFESS", "STOKEN"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Tieba — shares the Baidu passport SSO, so the same cookie family applies.
    PlatformRule {
      key: "tieba",
      url: "https://tieba.baidu.com/",
      domains: &["tieba.baidu.com", "baidu.com", "bdstatic.com"],
      session_cookies: &["BDUSS", "BDUSS_BFESS", "STOKEN"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Taobao — cookie2 + unb are the Alibaba login pair (guests never hold them).
    PlatformRule {
      key: "taobao",
      url: "https://www.taobao.com/",
      domains: &["taobao.com", "taobaoimg.com", "tmall.com"],
      session_cookies: &["cookie2", "unb"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Youku — Alibaba passport, same cookie2/unb login pair.
    PlatformRule {
      key: "youku",
      url: "https://www.youku.com/",
      domains: &["youku.com", "ykimg.com", "youkutv.com"],
      session_cookies: &["cookie2", "unb"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // JD — pt_key/pt_pin are the classic login pair.
    PlatformRule {
      key: "jingdong",
      url: "https://www.jd.com/",
      domains: &["jd.com", "jdstatic.com", "360buyimg.com", "paipai.com"],
      session_cookies: &["pt_key", "pt_pin", "wlfstk_smdl"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Tencent Video / QQ — uin + skey are set on QQ login.
    PlatformRule {
      key: "tengxun_video",
      url: "https://v.qq.com/",
      domains: &["qq.com", "tencent.com", "qpic.cn", "gtimg.com"],
      session_cookies: &["uin", "skey", "p_skey"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Zhihu — z_c0 is the login bearer; d_c0 is the always-present device cookie,
    // so a guest (z_c0 absent) can never reach the two-cookie threshold.
    PlatformRule {
      key: "zhihu",
      url: "https://www.zhihu.com/",
      domains: &["zhihu.com", "zhimg.cn"],
      session_cookies: &["z_c0", "d_c0"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Xueqiu — xq_a_token/xq_r_token are set on login.
    PlatformRule {
      key: "xueqiu",
      url: "https://xueqiu.com/",
      domains: &["xueqiu.com", "xueqiu.net"],
      session_cookies: &["xq_a_token", "xq_r_token"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Pinduoduo — pdd_user_id/pdd_user_uin are set on login.
    PlatformRule {
      key: "pdd",
      url: "https://www.pinduoduo.com/",
      domains: &["pinduoduo.com", "yangkeduo.com", "pddpic.com"],
      session_cookies: &["pdd_user_id", "pdd_user_uin"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // CSDN — UserName/UserInfo are the login pair.
    PlatformRule {
      key: "csdn",
      url: "https://www.csdn.net/",
      domains: &["csdn.net", "csdn.com"],
      session_cookies: &["UserName", "UserInfo"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Juejin — sessionid/sessionid.sig are the login pair.
    PlatformRule {
      key: "juejin",
      url: "https://juejin.cn/",
      domains: &["juejin.cn", "juejin.com"],
      session_cookies: &["sessionid", "sessionid.sig"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // WeChat MP (公众号平台) — slave_sid/slave_user are the session pair.
    PlatformRule {
      key: "wechat_mp",
      url: "https://mp.weixin.qq.com/",
      domains: &["mp.weixin.qq.com", "weixin.qq.com", "wx.qq.com"],
      session_cookies: &["slave_sid", "slave_user", "token"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Xigua Video — Bytedance passport session family.
    PlatformRule {
      key: "xigua",
      url: "https://www.ixigua.com/",
      domains: &["ixigua.com", "toutiao.com", "bytedance.com", "douyin.com"],
      session_cookies: &["sessionid", "sessionid_ss", "sid_tt", "uid_tt"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Doubao — Bytedance passport session family (sessionid[_ss] +
    // passport_auth_status[_ss], mirroring doubao_login's detector).
    PlatformRule {
      key: "doubao",
      url: "https://www.doubao.com/",
      domains: &["doubao.com"],
      session_cookies: &[
        "sessionid",
        "sessionid_ss",
        "passport_auth_status",
        "passport_auth_status_ss",
      ],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 巨量星图 — same Bytedance passport session family.
    PlatformRule {
      key: "douyin_xingtu",
      url: "https://www.xingtu.cn/",
      domains: &[
        "douyin.com",
        "bytedance.com",
        "oceanengine.com",
        "xingtu.cn",
      ],
      session_cookies: &["sessionid", "sessionid_ss", "sid_tt", "uid_tt"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Dianping — dper/ua are the login pair (Meituan unified account).
    PlatformRule {
      key: "dian",
      url: "https://www.dianping.com/",
      domains: &["dianping.com", "51ping.com", "meituan.com"],
      session_cookies: &["dper", "ua"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 微信视频号 — shares the WeChat web SSO with 公众平台, same cookie family.
    PlatformRule {
      key: "wechat_video",
      url: "https://channels.weixin.qq.com/",
      domains: &["weixin.qq.com", "wx.qq.com", "tenpay.com"],
      session_cookies: &["slave_sid", "slave_user", "token"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // iQiyi — P00003 (访问票据) + QC006 (用户标识) are set on login, but a
    // creator.iqiyi.com session often carries QC006 + QC008 without P00003.
    // QC006 is the definitive user-ID cookie (guests never have it), so counting
    // QC008 as the pairing cookie fixes that false "logged out" while a
    // device-only guest still stays below the two required.
    PlatformRule {
      key: "iqiyi",
      url: "https://www.iqiyi.com/",
      domains: &["iqiyi.com", "iqiyipic.com", "qiyi.com"],
      session_cookies: &["P00003", "QC006", "QC008"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 搜狐视频 — 搜狐通行证 session pair.
    PlatformRule {
      key: "sohu_video",
      url: "https://tv.sohu.com/",
      domains: &["sohu.com", "sohucs.com"],
      session_cookies: &["sessionid", "userid"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Meituan — CK (auth token) + acctId (account id) are set on login.
    PlatformRule {
      key: "meituan",
      url: "https://www.meituan.com/",
      domains: &["meituan.com", "meituan.net", "dianping.com", "51ping.com"],
      session_cookies: &["CK", "acctId"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // Ele.me — SID is the local session, cookie2 the Alibaba SSO pair (as taobao).
    PlatformRule {
      key: "eleme",
      url: "https://www.ele.me/",
      domains: &["ele.me", "eleme.com"],
      session_cookies: &["SID", "cookie2"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 唯品会 — 保守占位：登录 Cookie 名无公开文档，宁偏"未登录"。
    PlatformRule {
      key: "vipshop",
      url: "https://www.vip.com/",
      domains: &["vip.com", "vipstatic.com"],
      session_cookies: &["vip_sess", "vip_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 苏宁 — 保守占位。
    PlatformRule {
      key: "suning",
      url: "https://www.suning.com/",
      domains: &["suning.com", "suncdn.com"],
      session_cookies: &["suning_sess", "suning_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 钉钉网页版 — 保守占位。
    PlatformRule {
      key: "dingtalk",
      url: "https://www.dingtalk.com/",
      domains: &["dingtalk.com", "aliyun.com"],
      session_cookies: &["dingtalk_sess", "dingtalk_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 芒果TV — 保守占位。
    PlatformRule {
      key: "mango_tv",
      url: "https://www.mgtv.com/",
      domains: &["mgtv.com", "hunantv.com"],
      session_cookies: &["mgtv_sess", "mgtv_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 蘑菇街 — 保守占位。
    PlatformRule {
      key: "mogu_v",
      url: "https://www.mogujie.com/",
      domains: &["mogujie.com", "mogu.com", "mogucdn.com"],
      session_cookies: &["mogujie_sess", "mogujie_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 当当 — 保守占位。
    PlatformRule {
      key: "dangdang",
      url: "https://www.dangdang.com/",
      domains: &["dangdang.com"],
      session_cookies: &["dangdang_sess", "dangdang_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 网易考拉 — NetEase passport SSO (same family as netease mail).
    PlatformRule {
      key: "kaola",
      url: "https://www.kaola.com/",
      domains: &["kaola.com", "kaolacdn.com"],
      session_cookies: &["NTES_SESS", "P_INFO", "S_INFO"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 一号店 — JD SSO (YHD merged into JD, shares pt_key/pt_pin).
    PlatformRule {
      key: "yhd",
      url: "https://www.yhd.com/",
      domains: &["yhd.com", "yihaodian.com"],
      session_cookies: &["pt_key", "pt_pin"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 魅族账号 — 保守占位。
    PlatformRule {
      key: "flyme",
      url: "https://www.flyme.cn/",
      domains: &["flyme.cn", "meizu.com"],
      session_cookies: &["flyme_sess", "flyme_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // OPPO 账号 — 保守占位。
    PlatformRule {
      key: "oppo",
      url: "https://www.oppo.com/",
      domains: &["oppo.com", "nearme.com.cn", "coloros.com"],
      session_cookies: &["oppo_sess", "oppo_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // vivo 账号 — 保守占位。
    PlatformRule {
      key: "vivo",
      url: "https://www.vivo.com/",
      domains: &["vivo.com", "vivvo.com"],
      session_cookies: &["vivo_sess", "vivo_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 华为账号 — 保守占位。
    PlatformRule {
      key: "huawei",
      url: "https://consumer.huawei.com/",
      domains: &["huawei.com", "vmall.com", "hicloud.com"],
      session_cookies: &["huawei_sess", "huawei_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 小米账号 — passToken/userId are the account session pair.
    PlatformRule {
      key: "xiaomi",
      url: "https://www.mi.com/",
      domains: &["mi.com", "xiaomi.com", "miui.com"],
      session_cookies: &["passToken", "userId"],
      network_probe: false,
      loose: false,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 360 通行证 — 保守占位。
    PlatformRule {
      key: "360",
      url: "https://www.360.cn/",
      domains: &["360.cn", "haosou.com", "qihoo.com", "360.com"],
      session_cookies: &["QI_USERNAME", "SM_ID"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 新浪通行证 — 保守占位（微博已有独立规则）。
    PlatformRule {
      key: "sina",
      url: "https://www.sina.com.cn/",
      domains: &["sina.com.cn", "sina.cn", "sina.com"],
      session_cookies: &["login_sid_t", "SINA_ID"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 东方财富 — 保守占位。
    PlatformRule {
      key: "eastmoney",
      url: "https://www.eastmoney.com/",
      domains: &["eastmoney.com", "eastmoney.cn"],
      session_cookies: &["eastmoney_sess", "eastmoney_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 华尔街见闻 — 保守占位。
    PlatformRule {
      key: "wallstreetcn",
      url: "https://www.wallstreetcn.com/",
      domains: &["wallstreetcn.com", "wallstreetcn.cn"],
      session_cookies: &["wallstreetcn_sess", "wallstreetcn_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 财联社 — 保守占位。
    PlatformRule {
      key: "cls",
      url: "https://www.cls.cn/",
      domains: &["cls.cn", "cailianpress.com"],
      session_cookies: &["cls_sess", "cls_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 第一财经 — 保守占位。
    PlatformRule {
      key: "yicai",
      url: "https://www.yicai.com/",
      domains: &["yicai.com", "yicai.tv"],
      session_cookies: &["yicai_sess", "yicai_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 凤凰网 — 保守占位。
    PlatformRule {
      key: "ifeng",
      url: "https://www.ifeng.com/",
      domains: &["ifeng.com", "ifengimg.com"],
      session_cookies: &["ifeng_sess", "ifeng_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 人民网 — 保守占位。
    PlatformRule {
      key: "people",
      url: "https://www.people.com.cn/",
      domains: &["people.com.cn", "people.cn"],
      session_cookies: &["people_sess", "people_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 央视网 — 保守占位。
    PlatformRule {
      key: "cctv",
      url: "https://www.cctv.com/",
      domains: &["cctv.com", "cntv.cn", "cctv.cn"],
      session_cookies: &["cctv_sess", "cctv_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 中国网 — 保守占位。
    PlatformRule {
      key: "china",
      url: "https://www.china.com.cn/",
      domains: &["china.com.cn", "china.com"],
      session_cookies: &["china_sess", "china_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 光明网 — 保守占位。
    PlatformRule {
      key: "gmw",
      url: "https://www.gmw.cn/",
      domains: &["gmw.cn", "gmw.com.cn"],
      session_cookies: &["gmw_sess", "gmw_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 环球网 — 保守占位。
    PlatformRule {
      key: "huanqiu",
      url: "https://www.huanqiu.com/",
      domains: &["huanqiu.com", "huanqiu.net"],
      session_cookies: &["huanqiu_sess", "huanqiu_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 东方网 — 保守占位。
    PlatformRule {
      key: "eastday",
      url: "https://www.eastday.com/",
      domains: &["eastday.com", "eastday.cn"],
      session_cookies: &["eastday_sess", "eastday_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 红星新闻 — 保守占位。
    PlatformRule {
      key: "redstar",
      url: "https://www.redstar.cn/",
      domains: &["redstar.cn", "redstar.com"],
      session_cookies: &["redstar_sess", "redstar_uid"],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
    // 珊瑚跨境（coralglobal.cn）— 登录 cookie 名未固定，按域名 loose 判定：
    // ≥2 条未过期域名 cookie 视为已登录；访客状态通常只有 1 条，不会误报。
    PlatformRule {
      key: "coral",
      url: "https://www.coralglobal.cn/",
      domains: &["coralglobal.cn"],
      session_cookies: &[],
      network_probe: false,
      loose: true,
      session_indicators: &[],
      login_indicators: &[],
      ok_status_range: (200, 299),
    },
  ]
}

/// True when `cookie_domain` belongs to a platform whose domains list contains
/// `platform_domain` as a suffix match (mirrors `cookie_sync::cookie_domain_matches`).
fn domain_matches(cookie_domain: &str, platform_domains: &[&str]) -> bool {
  let cd = cookie_domain.trim_start_matches('.');
  platform_domains.iter().any(|pd| {
    let pd = pd.trim_start_matches('.');
    cd == pd || cd.ends_with(&format!(".{pd}"))
  })
}

/// Resolve the proxy bound to a profile so health probes exit through the
/// account's own node instead of the machine's IP — a shared exit IP would
/// let the platform correlate every account back to this device.
pub fn proxy_for_profile(
  profile: &crate::profile::BrowserProfile,
) -> Option<crate::browser::ProxySettings> {
  let proxy_id = profile.proxy_id.as_deref()?;
  if let Some(node) = proxy_id.strip_prefix(crate::cloud_proxy_manager::NODE_PREFIX) {
    crate::cloud_proxy_manager::parse_proxy_node(node)
  } else {
    crate::proxy_manager::PROXY_MANAGER.get_proxy_settings_by_id(proxy_id)
  }
}

/// Tracks the last time we ran a health check per profile.
static LAST_CHECK: LazyLock<Mutex<HashMap<String, u64>>> =
  LazyLock::new(|| Mutex::new(HashMap::new()));

/// Probe a single platform with the given cookies attached.
///
/// Verdict order:
/// 1. No cookie matches the platform's domains → Missing.
/// 2. Session cookies (≥2, unexpired) are the primary signal. Missing or
///    expired here means the session is gone → Expired. This catches the
///    "cookie file still there but the session was revoked" case that the
///    score-only check misses, without relying on page HTML (SPA shells are
///    identical for guests and members).
/// 3. When the rule opts into a network probe, confirm with a live request.
async fn probe_platform(
  rule: &PlatformRule,
  cookies: &[crate::cookie_manager::UnifiedCookie],
  proxy: Option<&crate::browser::ProxySettings>,
) -> (HealthStatus, String) {
  let matching: Vec<&crate::cookie_manager::UnifiedCookie> = cookies
    .iter()
    .filter(|c| domain_matches(&c.domain, rule.domains))
    .collect();

  if matching.is_empty() {
    return (
      HealthStatus::Missing,
      "No cookies found for this domain".to_string(),
    );
  }

  // Loose mode: the platform's real login cookie names vary across its sites
  // (pdd covers the PC mall and the live-creator site with different cookie
  // sets), so judge by domain presence: any two unexpired domain cookies mean
  // a live session. Named session-cookie rules below would misreport these as
  // "logged out" even when the user is signed in.
  if rule.loose {
    let now_secs = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .unwrap_or_default()
      .as_secs() as i64;
    let unexpired = matching
      .iter()
      .filter(|c| c.expires <= 0 || c.expires > now_secs)
      .count();
    if unexpired < 2 {
      return (
        HealthStatus::Expired,
        format!("Only {unexpired} unexpired domain cookie(s) — logged out"),
      );
    }
    return (
      HealthStatus::Valid,
      "Domain cookies present and unexpired".to_string(),
    );
  }

  // Primary verdict: session cookies present and unexpired.
  let now_secs = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_secs() as i64;
  let mut found = 0;
  for c in &matching {
    if rule.session_cookies.contains(&c.name.as_str()) {
      if c.expires > 0 && c.expires < now_secs {
        continue;
      }
      found += 1;
      if found >= 2 {
        break;
      }
    }
  }
  if found < 2 {
    if found == 0 {
      return (
        HealthStatus::Expired,
        "Session cookies missing — logged out".to_string(),
      );
    }
    return (
      HealthStatus::Expired,
      format!("Only {found} session cookie(s) present — logged out"),
    );
  }

  if !rule.network_probe {
    return (
      HealthStatus::Valid,
      "Session cookies present and unexpired".to_string(),
    );
  }

  // Secondary verdict: live HTTP probe (only for rules that opt in).
  let cookie_header: String = matching
    .iter()
    .map(|c| format!("{}={}", c.name, c.value))
    .collect::<Vec<_>>()
    .join("; ");

  // Route the probe through the account's own node: every account's health
  // check exits from its proxy IP instead of the machine's, so the platform
  // cannot correlate accounts by a shared exit. VLESS/Trojan get a throwaway
  // Xray worker for the probe (reqwest cannot speak those protocols itself);
  // it is always stopped before returning, even on early verdicts.
  let probe_client = build_probe_client(proxy, false).await;
  let mut verdict = run_network_probe(rule, &cookie_header, probe_client.client).await;
  if let Some(ref note) = probe_client.proxy_fallback {
    // Make a silent direct fallback visible in the log: an account whose
    // node could not be enabled must not look like it was node-routed.
    verdict.1 = format!("{} ({}; probed from this machine's IP)", verdict.1, note);
    log::warn!("Cookie health: {note}");
  }
  if let Some(worker_id) = probe_client.xray_worker_id {
    let _ = crate::xray_worker_runner::stop_xray_worker(&worker_id).await;
  }
  verdict
}

/// Client for a live probe plus bookkeeping about how it was built.
struct ProbeClient {
  client: Option<reqwest::Client>,
  xray_worker_id: Option<String>,
  /// Some(reason) when the account's proxy could not be enabled and the probe
  /// will exit from the machine's own IP instead of the account's node.
  proxy_fallback: Option<String>,
}

/// Build the client for a live probe. `follow_redirects` lets callers that
/// need the final page body (e.g. the channel-id extraction) follow the
/// platform's redirect chain; verdict probes keep `none` to inspect the
/// redirect target themselves.
async fn build_probe_client(
  proxy: Option<&crate::browser::ProxySettings>,
  follow_redirects: bool,
) -> ProbeClient {
  let redirect_policy = if follow_redirects {
    reqwest::redirect::Policy::default()
  } else {
    reqwest::redirect::Policy::none()
  };
  let mut builder = reqwest::Client::builder()
    .timeout(PROBE_TIMEOUT)
    .redirect(redirect_policy);

  let mut xray_worker_id = None;
  let mut proxy_fallback = None;
  let proxy_url = match proxy {
    Some(p)
      if p.proxy_type.eq_ignore_ascii_case("vless")
        || p.proxy_type.eq_ignore_ascii_case("trojan") =>
    {
      let uri = p.vless_uri.as_deref().unwrap_or("").to_string();
      match crate::xray_worker_runner::start_xray_worker(None, &uri).await {
        Ok(worker) => {
          xray_worker_id = Some(worker.id.clone());
          crate::proxy_manager::ProxyManager::build_probe_proxy_url(&worker.local_proxy_settings())
        }
        Err(e) => {
          proxy_fallback = Some(format!("Xray worker unavailable ({e})"));
          String::new()
        }
      }
    }
    Some(p) => crate::proxy_manager::ProxyManager::build_probe_proxy_url(p),
    None => String::new(),
  };

  if !proxy_url.is_empty() && crate::proxy_storage::reqwest_can_proxy(&proxy_url) {
    if let Ok(p) = reqwest::Proxy::all(&proxy_url) {
      builder = builder.proxy(p);
    } else {
      proxy_fallback = Some("unusable proxy URL".to_string());
    }
  }

  let client = builder.build().ok();
  ProbeClient {
    client,
    xray_worker_id,
    proxy_fallback,
  }
}

/// Execute the live probe once the client is ready. A missing client (build
/// failure) or a failed request keeps the session-cookie verdict: a network
/// hiccup must not mark a valid session as logged out.
async fn run_network_probe(
  rule: &PlatformRule,
  cookie_header: &str,
  client: Option<reqwest::Client>,
) -> (HealthStatus, String) {
  let Some(client) = client else {
    return (
      HealthStatus::Valid,
      "Session cookies valid; network probe unavailable".to_string(),
    );
  };

  let resp = match client
    .get(rule.url)
    .header("User-Agent", PROBE_USER_AGENT)
    .header("Accept", "text/html,application/xhtml+xml")
    .header("Cookie", cookie_header)
    .send()
    .await
  {
    Ok(r) => r,
    Err(e) => {
      return (
        HealthStatus::Valid,
        format!("Session cookies valid; probe failed: {e}"),
      );
    }
  };

  let status = resp.status().as_u16();
  let location = resp
    .headers()
    .get("location")
    .map(|v| v.to_str().unwrap_or(""))
    .unwrap_or("");

  // Check for redirect to login.
  if (300..399).contains(&status) {
    let loc_lower = location.to_lowercase();
    // Google shows /CookieMismatch when the stored session cookies are
    // rejected outright — the session cannot be established (stale/revoked
    // cookies; cookie_sync.rs documents the same: injecting stale Google
    // auth cookies causes accounts.google.com/CookieMismatch). The old
    // "treat as valid" branch here kept dead cloud cookies looping forever:
    // inject → page lands on signin → Expired → re-inject (barlup
    // Provence_1784, 2026-12-09; same root cause as the 2026-12-01 loop).
    // Judge it Expired so the cloud-injection path skips and the autofill
    // login flow takes over instead of refreshing endlessly.
    if loc_lower.contains("cookiemismatch") {
      return (
        HealthStatus::Expired,
        "Cookie mismatch page detected (session cookies rejected)".to_string(),
      );
    }
    if rule
      .login_indicators
      .iter()
      .any(|ind| loc_lower.contains(ind))
    {
      return (
        HealthStatus::Expired,
        format!("Redirected to login ({status})"),
      );
    }
    return (
      HealthStatus::Expired,
      format!("Redirect ({status}) to: {location}"),
    );
  }

  if !(rule.ok_status_range.0..=rule.ok_status_range.1).contains(&status) {
    return (
      HealthStatus::Expired,
      format!("Unexpected status: {status}"),
    );
  }

  let body = match resp.text().await {
    Ok(b) => b,
    Err(e) => {
      return (
        HealthStatus::Valid,
        format!("Session cookies valid; body read failed: {e}"),
      )
    }
  };

  // Check session indicators first (positive signal).
  if rule.session_indicators.iter().any(|ind| body.contains(ind)) {
    return (HealthStatus::Valid, "Session detected".to_string());
  }

  // Check login indicators (negative signal).
  let body_lower = body.to_lowercase();
  if rule
    .login_indicators
    .iter()
    .any(|ind| body_lower.contains(ind.to_lowercase().as_str()))
  {
    return (
      HealthStatus::Expired,
      "Page indicates logged out state".to_string(),
    );
  }

  // Default: session cookies are valid, so trust them over the page.
  (
    HealthStatus::Valid,
    format!("Session cookies valid (page loaded, status {status})"),
  )
}

/// Probe one platform with cookies in the CDP export format
/// (`Network.getAllCookies` / `Network.setCookies` objects). Used to verify a
/// cookie set that lives in the browser right now — e.g. cloud cookies fetched
/// at launch time — without requiring the cookies to be persisted on disk.
///
/// `proxy` routes the live probe through the account's own node (None probes
/// from the machine's network). Returns `None` when the platform has no probe
/// rule (caller falls back to its existing logic). `Missing` means none of the
/// cookies matched the platform's domains.
pub async fn probe_cdp_cookies(
  platform: &str,
  cdp_cookies: &[serde_json::Value],
  proxy: Option<&crate::browser::ProxySettings>,
) -> Option<(HealthStatus, String)> {
  let rule = rule_for_platform(platform)?;

  let cookies: Vec<crate::cookie_manager::UnifiedCookie> =
    cdp_cookies.iter().map(unified_from_cdp).collect();

  let (status, message) = probe_platform(rule, &cookies, proxy).await;
  debug!(
    "Cookie health [{rule_key}]: {status:?} — {message}",
    rule_key = rule.key
  );
  Some((status, message))
}

/// Dump the stored cookies of one profile whose domain contains `suffix`,
/// as a `name=value; …` header string. Used by the diagnostic binary to
/// reproduce a live probe outside the app.
pub fn dump_platform_cookies(profile_id: &str, suffix: &str) -> String {
  let Ok(read) = CookieManager::read_cookies(profile_id) else {
    return String::new();
  };
  let mut out: Vec<String> = Vec::new();
  for d in &read.domains {
    for c in &d.cookies {
      if c.domain.contains(suffix) {
        out.push(format!("{}={}", c.name, c.value));
      }
    }
  }
  out.join("; ")
}

/// A YouTube channel's identity as resolved from the profile's live session.
pub struct YoutubeChannelInfo {
  pub id: String,
  /// Channel display name (YouTube「名称」), e.g. "ClipNChop".
  pub name: Option<String>,
  /// Channel handle (YouTube「标识名」), e.g. "@ClipNChop-b7c".
  pub handle: Option<String>,
}

/// Resolve the signed-in YouTube channel's id, name and handle using the
/// profile's stored session cookies, routed through the profile's own proxy.
/// The homepage identifies the channel id; the channel page then carries the
/// display name (og:title) and the handle (canonical /@ URL). When
/// `known_channel_id` is given the homepage lookup is skipped entirely.
/// Returns None when there are no YouTube cookies (only required to discover
/// the id), a request fails, or the pages don't identify a channel.
pub async fn extract_youtube_channel(
  profile_id: &str,
  known_channel_id: Option<&str>,
) -> Option<YoutubeChannelInfo> {
  let rule = rule_for_platform("youtube")?;

  let proxy = crate::profile::manager::ProfileManager::instance()
    .list_profiles()
    .ok()
    .and_then(|profiles| {
      profiles
        .into_iter()
        .find(|p| p.id == uuid::Uuid::parse_str(profile_id).unwrap_or_default())
        .and_then(|p| proxy_for_profile(&p))
    });

  // Cookies are only needed to find out WHICH channel this profile belongs
  // to; the channel page itself is public.
  let cookie_header: Option<String> = if known_channel_id.is_some() {
    None
  } else {
    let read = match CookieManager::read_cookies(profile_id) {
      Ok(r) => r,
      Err(e) => {
        debug!("YouTube channel: read_cookies failed for {profile_id}: {e}");
        crate::bwbrowser_cloud::log_bwbrowser(
          "launch_account",
          &format!("  YouTube 频道解析: 读取本机 cookie 文件失败（可能被运行中的浏览器占用）: {e}"),
        );
        return None;
      }
    };
    let matching: Vec<&crate::cookie_manager::UnifiedCookie> = read
      .domains
      .iter()
      .flat_map(|d| d.cookies.iter())
      .filter(|c| domain_matches(&c.domain, rule.domains))
      .collect();
    if matching.is_empty() {
      debug!("YouTube channel: no youtube.com cookies for profile {profile_id}");
      crate::bwbrowser_cloud::log_bwbrowser(
        "launch_account",
        &format!(
          "  YouTube 频道解析: 本机无 youtube.com cookie（账号未登录或 cookie 未同步）profile={profile_id}"
        ),
      );
      return None;
    }
    Some(
      matching
        .iter()
        .map(|c| format!("{}={}", c.name, c.value))
        .collect::<Vec<_>>()
        .join("; "),
    )
  };

  let probe_client = build_probe_client(proxy.as_ref(), true).await;
  let result = fetch_youtube_channel_meta(
    probe_client.client.as_ref(),
    cookie_header.as_deref(),
    known_channel_id,
  )
  .await;
  if let Some(worker_id) = probe_client.xray_worker_id {
    let _ = crate::xray_worker_runner::stop_xray_worker(&worker_id).await;
  }
  result
}

/// CDP fallback: read the YouTube page straight out of the running browser.
///
/// Used when the HTTP cookie probe cannot run (cookie file locked by the live
/// browser, proxy probe failing, …). The page HTML is taken via
/// `Runtime.evaluate` first — which the automation gate refuses on free plans —
/// and through `DOM.getDocument` + `DOM.getOuterHTML` when it is (the gate
/// leaves the DOM domain open; cookie sync's login check relies on the same).
/// The channel id is what matters: once it reaches the server the public
/// channel page fills in name/handle without any cookie on a later attempt.
pub async fn extract_youtube_channel_via_cdp(profile_id: &str) -> Option<YoutubeChannelInfo> {
  let pm = crate::profile::manager::ProfileManager::instance();
  let profile = pm
    .list_profiles()
    .ok()?
    .into_iter()
    .find(|p| p.id.to_string() == profile_id)?;
  let profiles_dir = pm.get_profiles_dir();
  let profile_path = profile.get_profile_data_path(&profiles_dir);
  let port = crate::wayfern_manager::WayfernManager::instance()
    .get_cdp_port(&profile_path.to_string_lossy())
    .await?;

  let client = reqwest::Client::builder()
    .timeout(Duration::from_secs(3))
    .no_proxy()
    .build()
    .ok()?;
  let targets: Vec<serde_json::Value> = client
    .get(format!("http://127.0.0.1:{port}/json"))
    .send()
    .await
    .ok()?
    .json()
    .await
    .ok()?;

  for target in &targets {
    if target.get("type").and_then(serde_json::Value::as_str) != Some("page") {
      continue;
    }
    let url = target
      .get("url")
      .and_then(serde_json::Value::as_str)
      .unwrap_or_default();
    let lower = url.to_lowercase();
    // 只认 YouTube 主站页面。Studio / 账号设置 / 帮助页等后台页面的 og:title
    // 是「YouTube Studio」之类的页面标题而非频道名，会把 account_name 污染
    // （曾经把开着 Studio 频道自定义页的账号名解析成页面标题）。
    let is_youtube_main_site = lower.contains("youtube.com")
      && !lower.contains("accounts.google.com")
      && !lower.contains("studio.youtube.com")
      && !lower.contains("myaccount.google.com")
      && !lower.contains("support.google.com");
    if !is_youtube_main_site {
      continue;
    }
    let Some(ws_url) = target
      .get("webSocketDebuggerUrl")
      .and_then(serde_json::Value::as_str)
    else {
      continue;
    };
    let cdp = crate::cdp_target::CdpTarget::Local {
      ws_url: ws_url.to_string(),
    };
    let Some(html) = read_page_html_via_cdp(&cdp).await else {
      continue;
    };
    let Some(id) = parse_youtube_channel_id(&html) else {
      debug!("YouTube channel via CDP: page has no channel id: {url}");
      crate::bwbrowser_cloud::log_bwbrowser(
        "launch_account",
        "  YouTube 频道解析: CDP 页面里未识别频道 ID（页面可能未登录或仍在加载）",
      );
      continue;
    };
    // og:title 只有频道页（/@handle、/channel/UC…、/c/、/user/）上才是频道名；
    // 主页是「YouTube」、视频页是视频标题、搜索页是搜索词。非频道页一律不填
    // name/handle —— 频道 id 回传服务器后，服务端/下次启动会用公开频道页自动
    // 补全正确的名称，绝不拿其他页面的标题冒充账号名。
    let is_channel_page = lower.contains("youtube.com/@")
      || (lower.contains("/channel/") && !lower.contains("studio."))
      || lower.contains("youtube.com/c/")
      || lower.contains("youtube.com/user/");
    let info = YoutubeChannelInfo {
      id,
      name: if is_channel_page {
        parse_youtube_channel_name(&html)
      } else {
        None
      },
      handle: if is_channel_page {
        parse_youtube_channel_handle(&html)
      } else {
        None
      },
    };
    crate::bwbrowser_cloud::log_bwbrowser(
      "launch_account",
      &format!(
        "  ✓ CDP 兜底命中: 从运行中页面解析到频道 ID {}（页面{}频道页，name/handle {}）",
        info.id,
        if is_channel_page { "是" } else { "不是" },
        if is_channel_page {
          "一并解析"
        } else {
          "留空待服务端补全"
        }
      ),
    );
    return Some(info);
  }
  None
}

/// One page's outer HTML: Runtime.evaluate first, DOM domain when gated.
async fn read_page_html_via_cdp(cdp: &crate::cdp_target::CdpTarget) -> Option<String> {
  // 页面未完成加载（readyState != complete）时返回空串而非骨架 HTML：
  // 启动早期页面还在重定向/渲染，ytcfg 未内联，据此判「未登录」会误杀
  // 本地有效会话（2026-12-01 3873 实测：启动后 2 秒亲证 false → 本地
  // 351 分有效会话被「先删后 set」清掉，每次都要登录）。空串 → 短等待
  // 重试最多 6 次（~2.4 秒）；仍拿不到则返回 None（调用方维持原判定）。
  let expression = "(document.readyState === 'complete') ? document.documentElement.outerHTML : ''";
  let mut dom_fallback = false;
  for _ in 0..6 {
    match crate::cdp_target::run_command(
      cdp,
      "Runtime.evaluate",
      json!({
        "expression": expression,
        "returnByValue": true
      }),
    )
    .await
    {
      Ok(result) => {
        let html = result
          .get("result")
          .and_then(|r| r.get("value"))
          .and_then(serde_json::Value::as_str);
        match html {
          Some(v) if !v.is_empty() => return Some(v.to_string()),
          _ => {
            // 页面未就绪或取值为空：等一下再试
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
          }
        }
      }
      Err(e) => {
        let err_str = e.to_string();
        let gated = err_str.contains("paid")
          || err_str.contains("requires")
          || err_str.contains("wasn't found")
          || err_str.contains("-32000");
        if gated {
          // 自动化授权闸门暂不可用：改走下方 DOM 域读取
          dom_fallback = true;
          break;
        }
        crate::bwbrowser_cloud::log_bwbrowser(
          "launch_account",
          &format!("  YouTube 频道解析: CDP Runtime 读取失败: {err_str}"),
        );
        return None;
      }
    }
  }

  if dom_fallback {
    // -32000 授权闸门 → 降级用 DOM 域读取（与 -32000 前行为一致）
    crate::bwbrowser_cloud::log_bwbrowser(
      "launch_account",
      "  Runtime.evaluate 受限（自动化闸门），改用 DOM 域读取页面",
    );
    let mut conn = cdp.connect().await.ok()?;
    let doc = conn
      .call(1u64, "DOM.getDocument", json!({ "depth": 1 }))
      .await
      .ok()?;
    let node_id = doc
      .get("root")
      .and_then(|r| r.get("nodeId"))
      .and_then(serde_json::Value::as_u64)?;
    let outer = conn
      .call(2u64, "DOM.getOuterHTML", json!({ "nodeId": node_id }))
      .await
      .ok()?;
    conn.close().await;
    return outer
      .get("outerHTML")
      .and_then(serde_json::Value::as_str)
      .map(str::to_string);
  }

  // 页面持续未就绪（6 次采样均空）：按不可读处理，调用方维持原判定
  None
}

/// Parse the `LOGGED_IN` flag from a YouTube page's inlined ytcfg JSON.
/// The flag is written by Google's server while rendering the page — it is
/// the server's own verdict on the session at load time, so leftover cookies
/// from a revoked session cannot fake it (unlike cookie-name checks or HTTP
/// body probes). `false` wins over `true` when several occurrences disagree:
/// a dead session must never be uploaded.
fn parse_logged_in_from_html(html: &str) -> Option<bool> {
  const NEEDLE: &str = "\"LOGGED_IN\":";
  let mut found_true = false;
  let mut cursor = 0usize;
  while let Some(off) = html[cursor..].find(NEEDLE) {
    let after = cursor + off + NEEDLE.len();
    let rest = html[after..].trim_start();
    if rest.starts_with("false") {
      return Some(false);
    }
    if rest.starts_with("true") {
      found_true = true;
    }
    cursor = after;
    if cursor >= html.len() {
      break;
    }
  }
  if found_true {
    Some(true)
  } else {
    None
  }
}

/// Extract the DevTools HTTP port from a `ws://127.0.0.1:PORT/devtools/...` URL.
fn cdp_port_from_ws_url(ws_url: &str) -> Option<u16> {
  let rest = ws_url.strip_prefix("ws://")?;
  let host_part = rest.split('/').next()?;
  host_part.rsplit(':').next()?.parse().ok()
}

/// Final word on YouTube login state: read the `LOGGED_IN` flag from the
/// running browser's pages via CDP.
///
/// Reads the page the launch flow currently drives first; when that page
/// carries no YouTube ytcfg (login wall, user navigated elsewhere) it looks
/// for any YouTube-domain tab. If nothing readable exists (browser not up,
/// CDP gated, no YouTube tab carries the flag) it returns `None` — the caller
/// keeps its original HTTP-probe verdict unchanged. Deliberately does NOT
/// open a throwaway tab on www.youtube.com anymore: the launch-time gate ran
/// this on every cloud login and the extra navigation tab was disruptive
/// (2.7.2 的健康检查完全不碰浏览器页面，回归这一行为)。
pub async fn youtube_logged_in_via_cdp(profile: &crate::profile::BrowserProfile) -> Option<bool> {
  // 1) The page the launch flow drives (studio.youtube.com after navigation).
  if let Ok(cdp) = crate::cdp_target::resolve(profile).await {
    if let Some(html) = read_page_html_via_cdp(&cdp).await {
      if let Some(v) = parse_logged_in_from_html(&html) {
        return Some(v);
      }
    }
    // 2) Local browsers only: enumerate tabs for a YouTube-domain page.
    //    同时收集「Google 登录页」证据：会话失效时启动导航会被重定向到
    //    accounts.google.com/v3/signin——这是页面亲证的未登录铁证（HTTP
    //    probe 只看 cookie 特征，判不出会话已死，曾把失效 cookie 标记为
    //    「确认登录」回传云端）。
    if let crate::cdp_target::CdpTarget::Local { ws_url } = &cdp {
      let port = cdp_port_from_ws_url(ws_url)?;
      let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .no_proxy()
        .build()
        .ok()?;
      let targets: serde_json::Value = client
        .get(format!("http://127.0.0.1:{port}/json"))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()?;
      let mut signin_page_seen = false;
      if let Some(arr) = targets.as_array() {
        for t in arr {
          if t.get("type").and_then(serde_json::Value::as_str) != Some("page") {
            continue;
          }
          let url = t
            .get("url")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
          if url.contains("accounts.google.com/v3/signin")
            || url.contains("accounts.google.com/ServiceLogin")
          {
            signin_page_seen = true;
          }
          if !url.contains("youtube.com") || url.contains("accounts.google.com") {
            continue;
          }
          let Some(ws) = t
            .get("webSocketDebuggerUrl")
            .and_then(serde_json::Value::as_str)
          else {
            continue;
          };
          let cdp_t = crate::cdp_target::CdpTarget::Local {
            ws_url: ws.to_string(),
          };
          if let Some(html) = read_page_html_via_cdp(&cdp_t).await {
            if let Some(v) = parse_logged_in_from_html(&html) {
              return Some(v);
            }
          }
        }
      }
      if signin_page_seen {
        // 页面停在 Google 登录流程页：会话亲证未登录（ gate 会据此推翻
        // HTTP probe 的 Valid，不再把失效会话标记为「确认登录」回传）。
        return Some(false);
      }
      // No existing YouTube tab carries the flag and no signin page either:
      // give up silently and keep the HTTP-probe verdict.
      return None;
    }
  }
  None
}

/// URL 重定向探针的三种结论。
#[derive(Debug, Clone)]
pub enum YoutubeRedirectProbe {
  /// studio.youtube.com 被 302 到 /channel/UCxxx —— 登录铁证（顺带拿到频道 id）
  LoggedIn(String),
  /// 被 302 到 Google 登录流程页 —— 未登录铁证
  NotLoggedIn,
  /// 超时/导航未完成/CDP 受限 —— 不可判定
  Unknown,
}

/// YouTube 登录 URL 重定向探针：轮询现有标签页的 URL 落点，**不开任何新标签页**。
///
/// 启动/恢复流程本身已把页面导航到 studio.youtube.com：已登录会话会被服务端
/// 302 到 https://studio.youtube.com/channel/UCxxx（URL 带频道 id）；未登录会话
/// 则被重定向到 accounts.google.com 登录流程页。两者都是 URL 级铁证，不受页面
/// 渲染进度影响（HTML 亲证在启动早期可能读到登录墙骨架而误判 false，2026-12-01
/// 3873 实测；也不像 HTTP cookie 探测那样判不出会话已死）。
///
/// 曾用后台 tab 主动导航探测（2026-12-02），但 background:true 只是不抢焦点，
/// 标签栏仍会闪现一个 studio 标签页（用户反馈），故改为只观察现有 tab。
///
/// 判定规则（每轮扫描全部 page）：
/// - 命中 studio 域 URL 带 /channel/UCxxx → LoggedIn（即时返回）；
/// - 命中 accounts.google.com 登录流程页 → 连续 2 轮都见到才 NotLoggedIn
///   （防短暂中转误判；误判会触发「先删后 set」删本地会话，代价高）；
/// - 都没有 → 继续轮询至超时 Unknown（调用方维持原判定）。
pub async fn probe_youtube_login_via_page_urls(
  profile: &crate::profile::BrowserProfile,
) -> YoutubeRedirectProbe {
  const POLL_TOTAL: Duration = Duration::from_secs(20);
  // 700ms 足够区分「正在重定向」与「最终落点」，连续 2 轮 = 1.4s 才判未登录，
  // 比原来的 1500ms（2 轮 3s）更快确认恢复登录，又不放宽防误判门槛。
  const POLL_INTERVAL: Duration = Duration::from_millis(700);

  let ws_url = match crate::cdp_target::resolve(profile).await {
    Ok(crate::cdp_target::CdpTarget::Local { ws_url }) => ws_url,
    _ => return YoutubeRedirectProbe::Unknown,
  };
  let Some(port) = cdp_port_from_ws_url(&ws_url) else {
    return YoutubeRedirectProbe::Unknown;
  };
  let client = match reqwest::Client::builder()
    .timeout(Duration::from_secs(5))
    .no_proxy()
    .build()
  {
    Ok(c) => c,
    Err(_) => return YoutubeRedirectProbe::Unknown,
  };
  let deadline = tokio::time::Instant::now() + POLL_TOTAL;
  let mut signin_rounds = 0u32;
  while tokio::time::Instant::now() < deadline {
    tokio::time::sleep(POLL_INTERVAL).await;
    let targets: Option<serde_json::Value> = match client
      .get(format!("http://127.0.0.1:{port}/json"))
      .send()
      .await
    {
      Ok(resp) => resp.json().await.ok(),
      Err(_) => None,
    };
    let Some(arr) = targets.and_then(|v| v.as_array().cloned()) else {
      continue;
    };
    let mut signin_seen = false;
    for t in &arr {
      if t.get("type").and_then(serde_json::Value::as_str) != Some("page") {
        continue;
      }
      let url = t
        .get("url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
      // 登录流程页（死会话导航的最终落点）优先级高于旧 channel 标签页：
      // 活会话导航 studio 不会经过 accounts.google.com。
      if url.contains("accounts.google.com")
        && (url.contains("signin") || url.contains("ServiceLogin"))
      {
        signin_seen = true;
        continue;
      }
      // 登录铁证：studio 域 URL 重定向带上了频道 id。
      if url.starts_with("https://studio.youtube.com/") {
        if let Some(cid) = crate::revenue_scrape::extract_channel_id(url) {
          return YoutubeRedirectProbe::LoggedIn(cid);
        }
      }
    }
    if signin_seen {
      signin_rounds += 1;
      if signin_rounds >= 2 {
        return YoutubeRedirectProbe::NotLoggedIn;
      }
    } else {
      signin_rounds = 0;
    }
  }
  YoutubeRedirectProbe::Unknown
}

/// YouTube-specific gate wrapped around the HTTP probe verdict. The bare
/// HTTP probe cannot tell Google sessions apart (logged-out visitors' HTML
/// also matches `session_indicators`, and the CookieMismatch branch is
/// deliberately lenient), so a `Valid` verdict is double-checked against the
/// running pages:
/// - a page reports `LOGGED_IN=true` → verdict stands,
/// - otherwise (page reports `LOGGED_IN=false`, or nothing conclusive) →
///   URL 重定向探针裁决：后台 tab 访问 studio，302 落 /channel/UCxxx = 登录
///   铁证（维持 Valid），落 Google 登录页 = 未登录铁证（翻 Expired），
///   超时不可判定 = 维持原判定（不给「先删后 set」机会）。
pub async fn gate_youtube_probe_with_cdp(
  profile: &crate::profile::BrowserProfile,
  platform: &str,
  verdict: Option<(HealthStatus, String)>,
) -> Option<(HealthStatus, String)> {
  let key = platform.trim().to_lowercase();
  if key != "youtube" && key != "yt" {
    return verdict;
  }
  let (status, msg) = verdict?;
  if status != HealthStatus::Valid {
    // CookieMismatch 专项 URL 复核（2026-12-10 用户定案：铁证=网址+频道ID）：
    // 手动登录刚完成时 Google 新会话仍在服务间建立，HTTP 探针会短暂撞上
    // /CookieMismatch 被判 Expired（BallerArchive_313 / Mobile Dtac_1292：
    // 评分 371 铁证在手、页面亲证 LOGGED_IN=true，却因探针 mismatch 12 秒内
    // 被放弃回传）。此时跑 URL 重定向探针——302 落 /channel/UCxxx 命中频道
    // ID 即登录铁证，推翻 Expired 判 Valid，等待循环落穿到回传段直接回传；
    // 落到 Google 登录页或不可判定则维持原 Expired（死会话防线不变）。
    if msg.contains("Cookie mismatch") {
      return match probe_youtube_login_via_page_urls(profile).await {
        YoutubeRedirectProbe::LoggedIn(cid) => {
          crate::bwbrowser_cloud::log_bwbrowser(
            "inject_cookies",
            &format!(
              "URL 重定向探针命中频道 {cid}（登录铁证），推翻 CookieMismatch 的 Expired，回传放行: {msg}"
            ),
          );
          Some((
            HealthStatus::Valid,
            format!("{msg}；URL探针命中频道 {cid}，CookieMismatch 被铁证推翻"),
          ))
        }
        YoutubeRedirectProbe::NotLoggedIn => Some((status, msg)),
        YoutubeRedirectProbe::Unknown => Some((status, msg)),
      };
    }
    return Some((status, msg));
  }
  match youtube_logged_in_via_cdp(profile).await {
    Some(true) => Some((
      HealthStatus::Valid,
      format!("{msg}；CDP页面 LOGGED_IN=true 复核通过"),
    )),
    // 页面亲证 false 或不可读：不再用「1.5 秒后二次亲证」（启动早期页面仍在
    // 重定向/渲染，读到的 false 可能是登录墙骨架的误判，2026-12-01 3873 实测），
    // 改用 URL 重定向探针——落点是 URL 级铁证，与页面渲染进度无关。
    _ => match probe_youtube_login_via_page_urls(profile).await {
      YoutubeRedirectProbe::LoggedIn(cid) => {
        crate::bwbrowser_cloud::log_bwbrowser(
          "inject_cookies",
          &format!("URL 重定向探针命中频道 {cid}（登录铁证），复核通过: {msg}"),
        );
        Some((
          HealthStatus::Valid,
          format!("{msg}；URL探针命中频道 {cid}，复核通过"),
        ))
      }
      YoutubeRedirectProbe::NotLoggedIn => {
        crate::bwbrowser_cloud::log_bwbrowser(
          "inject_cookies",
          &format!(
            "⚠ URL 重定向探针落到 Google 登录页（未登录铁证），推翻 HTTP 探测的 Valid: {msg}"
          ),
        );
        Some((
          HealthStatus::Expired,
          format!("URL probe redirected to signin (page disagrees with HTTP probe: {msg})"),
        ))
      }
      YoutubeRedirectProbe::Unknown => {
        crate::bwbrowser_cloud::log_bwbrowser(
          "inject_cookies",
          &format!("URL 重定向探针超时不可判定，维持 HTTP 探测原判定: {msg}"),
        );
        Some((status, msg))
      }
    },
  }
}

async fn fetch_youtube_channel_meta(
  client: Option<&reqwest::Client>,
  cookie_header: Option<&str>,
  known_channel_id: Option<&str>,
) -> Option<YoutubeChannelInfo> {
  let client = client.or_else(|| {
    crate::bwbrowser_cloud::log_bwbrowser(
      "launch_account",
      "  YouTube 频道解析: 探测客户端构建失败（代理不可用或启动超时）",
    );
    None
  })?;
  let channel_id = match known_channel_id.map(str::trim).filter(|s| !s.is_empty()) {
    Some(id) => id.to_string(),
    None => {
      let cookie = cookie_header?;
      let body = fetch_page(
        client,
        rule_url_for_probe("youtube"),
        Some(cookie),
        "homepage",
      )
      .await?;
      match parse_youtube_channel_id(&body) {
        Some(id) => id,
        None => {
          crate::bwbrowser_cloud::log_bwbrowser(
            "launch_account",
            "  YouTube 频道解析: 首页未识别频道 ID（可能未登录 YouTube 或落在同意页）",
          );
          return None;
        }
      }
    }
  };

  let body = fetch_page(
    client,
    &format!("https://www.youtube.com/channel/{channel_id}"),
    cookie_header,
    "channel page",
  )
  .await?;
  Some(YoutubeChannelInfo {
    name: parse_youtube_channel_name(&body),
    handle: parse_youtube_channel_handle(&body),
    id: channel_id,
  })
}

async fn fetch_page(
  client: &reqwest::Client,
  url: &str,
  cookie_header: Option<&str>,
  what: &str,
) -> Option<String> {
  let mut req = client
    .get(url)
    .header("User-Agent", PROBE_USER_AGENT)
    .header("Accept", "text/html,application/xhtml+xml")
    .header("Accept-Language", "en-US,en;q=0.9");
  if let Some(cookie) = cookie_header {
    req = req.header("Cookie", cookie);
  }
  let resp = match req.send().await {
    Ok(r) => r,
    Err(e) => {
      debug!("YouTube channel ({what}): request failed: {e}");
      crate::bwbrowser_cloud::log_bwbrowser(
        "launch_account",
        &format!("  YouTube 频道解析: {what} 请求失败: {e}"),
      );
      return None;
    }
  };
  if !resp.status().is_success() {
    debug!("YouTube channel ({what}): status {}", resp.status());
    crate::bwbrowser_cloud::log_bwbrowser(
      "launch_account",
      &format!("  YouTube 频道解析: {what} 返回 HTTP {}", resp.status()),
    );
    return None;
  }
  match resp.text().await {
    Ok(body) => Some(body),
    Err(e) => {
      debug!("YouTube channel ({what}): body read failed: {e}");
      crate::bwbrowser_cloud::log_bwbrowser(
        "launch_account",
        &format!("  YouTube 频道解析: {what} 响应体读取失败: {e}"),
      );
      None
    }
  }
}

fn rule_url_for_probe(platform: &str) -> &'static str {
  rule_for_platform(platform).map(|r| r.url).unwrap_or("")
}

/// YouTube embeds the signed-in user's channel id in the page bootstrap JSON
/// as `"externalId":"UC…"`. Some surfaces only carry `"channelId":"UC…"`, so
/// fall back to that; both are bounded to the 24-char `UC[0-9A-Za-z_-]` shape
/// so a stray value in page content cannot be mistaken for the account's id.
fn parse_youtube_channel_id(html: &str) -> Option<String> {
  static EXTERNAL_ID: LazyLock<regex_lite::Regex> =
    LazyLock::new(|| regex_lite::Regex::new(r#""externalId":"(UC[0-9A-Za-z_-]{22})""#).unwrap());
  static CHANNEL_ID: LazyLock<regex_lite::Regex> =
    LazyLock::new(|| regex_lite::Regex::new(r#""channelId":"(UC[0-9A-Za-z_-]{22})""#).unwrap());
  let capture = |re: &regex_lite::Regex| {
    re.captures(html)
      .and_then(|c| c.get(1))
      .map(|m| m.as_str().to_string())
  };
  capture(&EXTERNAL_ID).or_else(|| capture(&CHANNEL_ID))
}

/// The channel display name comes from the channel page's og:title meta tag;
/// attribute order varies, so try both arrangements plus the itemprop=name
/// variant before giving up. HTML entities in the title are decoded.
fn parse_youtube_channel_name(html: &str) -> Option<String> {
  static OG_TITLE: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r#"<meta[^>]*property="og:title"[^>]*content="([^"]*)""#).unwrap()
  });
  static OG_TITLE_REV: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r#"<meta[^>]*content="([^"]*)"[^>]*property="og:title""#).unwrap()
  });
  static ITEMPROP_NAME: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r#"<meta[^>]*itemprop="name"[^>]*content="([^"]*)""#).unwrap()
  });
  let capture = |re: &regex_lite::Regex| {
    re.captures(html)
      .and_then(|c| c.get(1))
      .map(|m| m.as_str().to_string())
  };
  let raw = capture(&OG_TITLE)
    .or_else(|| capture(&OG_TITLE_REV))
    .or_else(|| capture(&ITEMPROP_NAME))?;
  let decoded = decode_html_entities(&raw);
  let trimmed = decoded.trim();
  (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// The handle comes from the channel page's canonical URL
/// (`https://www.youtube.com/@handle`), or from the bootstrap JSON's
/// `"canonicalBaseUrl":"/@handle"` when the link tag is ordered differently.
/// Legacy channels without a handle canonicalize to /channel/UC… and yield None.
fn parse_youtube_channel_handle(html: &str) -> Option<String> {
  static CANONICAL: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r#"<link[^>]*rel="canonical"[^>]*href="([^"]*)""#).unwrap()
  });
  static CANONICAL_REV: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r#"<link[^>]*href="([^"]*)"[^>]*rel="canonical""#).unwrap()
  });
  static BASE_URL: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r#""canonicalBaseUrl":"/(@[A-Za-z0-9._-]+)""#).unwrap()
  });
  static HANDLE_IN_URL: LazyLock<regex_lite::Regex> =
    LazyLock::new(|| regex_lite::Regex::new(r#"youtube\.com/(@[A-Za-z0-9._-]+)"#).unwrap());
  let capture = |re: &regex_lite::Regex| {
    re.captures(html)
      .and_then(|c| c.get(1))
      .map(|m| m.as_str().to_string())
  };
  let href = capture(&CANONICAL).or_else(|| capture(&CANONICAL_REV));
  href
    .as_deref()
    .and_then(|h| HANDLE_IN_URL.captures(h))
    .and_then(|c| c.get(1))
    .map(|m| m.as_str().to_string())
    .or_else(|| capture(&BASE_URL))
}

/// Decode the handful of entities YouTube HTML-escapes titles with. `&amp;`
/// decodes last so doubled escapes do not chain into other entities.
fn decode_html_entities(text: &str) -> String {
  text
    .replace("&lt;", "<")
    .replace("&gt;", ">")
    .replace("&quot;", "\"")
    .replace("&#39;", "'")
    .replace("&nbsp;", " ")
    .replace("&amp;", "&")
}

/// Convert a CDP `Network.Cookie` JSON object to our unified cookie type.
fn unified_from_cdp(c: &serde_json::Value) -> crate::cookie_manager::UnifiedCookie {
  crate::cookie_manager::UnifiedCookie {
    name: c
      .get("name")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
    value: c
      .get("value")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
    domain: c
      .get("domain")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string(),
    path: c
      .get("path")
      .and_then(|v| v.as_str())
      .unwrap_or("/")
      .to_string(),
    expires: c
      .get("expires")
      .and_then(|v| v.as_f64())
      .map(|f| f as i64)
      .unwrap_or(0),
    is_secure: c.get("secure").and_then(|v| v.as_bool()).unwrap_or(false),
    is_http_only: c.get("httpOnly").and_then(|v| v.as_bool()).unwrap_or(false),
    same_site: match c.get("sameSite").and_then(|v| v.as_str()) {
      Some("Strict") => 0,
      Some("Lax") => 1,
      _ => 2,
    },
    creation_time: 0,
    last_accessed: 0,
  }
}

/// Run health checks for all configured platforms against a single profile's cookies.
/// When `force` is true the 60s per-profile cooldown is bypassed (used by the
/// manual 检测 button); either way a fresh non-empty verdict is persisted for
/// the accounts table's status dot.
pub async fn check_profile_health(profile_id: &str, force: bool) -> Vec<CookieHealthResult> {
  let now_secs = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_secs();

  // Respect cooldown unless forced.
  {
    let mut last = LAST_CHECK.lock().await;
    if !force {
      if let Some(&last_check) = last.get(profile_id) {
        if now_secs - last_check < COOLDOWN_SECS {
          debug!("Cookie health: profile {profile_id} checked {COOLDOWN_SECS}s ago, skipping");
          return vec![];
        }
      }
    }
    last.insert(profile_id.to_string(), now_secs);
    drop(last);
  }

  // Route probes through the profile's own proxy so the health check exits
  // from the account's node rather than the machine's IP.
  let proxy = crate::profile::manager::ProfileManager::instance()
    .list_profiles()
    .ok()
    .and_then(|profiles| {
      profiles
        .into_iter()
        .find(|p| p.id == uuid::Uuid::parse_str(profile_id).unwrap_or_default())
        .and_then(|p| proxy_for_profile(&p))
    });

  // Read cookies synchronously from the existing manager.
  let read_result = match CookieManager::read_cookies(profile_id) {
    Ok(r) => r,
    Err(e) => {
      debug!("Cookie health: failed to read cookies for {profile_id}: {e}");
      return vec![];
    }
  };

  // Flatten all cookies across domains.
  let cookies: Vec<crate::cookie_manager::UnifiedCookie> = read_result
    .domains
    .iter()
    .flat_map(|d| d.cookies.clone())
    .collect();

  if cookies.is_empty() {
    debug!("Cookie health: no cookies found for profile {profile_id}");
    return vec![];
  }

  debug!(
    "Cookie health: probing {} platforms for profile {} ({} cookies) domains={:?}",
    PLATFORM_RULES.len(),
    profile_id,
    cookies.len(),
    cookies.iter().map(|c| &c.domain).collect::<Vec<_>>()
  );

  let rules = &*PLATFORM_RULES;
  let mut results = Vec::with_capacity(rules.len());

  for rule in rules {
    let domain = rule
      .url
      .strip_prefix("https://")
      .or_else(|| rule.url.strip_prefix("http://"))
      .unwrap_or(rule.url)
      .split('/')
      .next()
      .unwrap_or("")
      .to_string();

    let (status, message) = probe_platform(rule, &cookies, proxy.as_ref()).await;
    debug!("Cookie health [{domain}]: {status:?} — {message}");
    // Per-platform verdict as well: the aggregate (`best_health`) says "valid"
    // when ANY platform is valid, which is the wrong question for a pool that
    // cares about one site — e.g. the doubao account pool needs doubao itself.
    store_profile_health(
      &format!("{profile_id}#{}", rule.key),
      ProfileHealthRecord {
        status: status.clone(),
        message: message.clone(),
        checked_at: now_secs,
      },
    );
    results.push(CookieHealthResult {
      profile_id: profile_id.to_string(),
      profile_name: profile_id.to_string(),
      domain,
      url: rule.url.to_string(),
      status,
      message,
    });
  }

  let valid_count = results
    .iter()
    .filter(|r| r.status == HealthStatus::Valid)
    .count();
  info!(
    "Cookie health: profile {profile_id} — {valid_count}/{}/{} valid",
    results.len(),
    rules.len(),
  );

  // Persist a stable verdict so the accounts table can show green/yellow even
  // after the probe returns. Skipped when there was nothing to judge (empty
  // results from cooldown or an empty cookie jar) so a stale good verdict is
  // not clobbered by a "no data" pass.
  if let Some(record) = best_health(&results, now_secs) {
    store_profile_health(profile_id, record);
  }

  results
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::collections::HashSet;

  #[test]
  fn every_rule_has_session_cookies_and_domains() {
    let rules = platform_rules();
    let mut keys = HashSet::new();
    for rule in &rules {
      // Loose 规则按域名判定、不依赖固定 cookie 名，session_cookies 允许为空。
      assert!(
        !rule.session_cookies.is_empty() || rule.loose,
        "{} has no session cookies",
        rule.key
      );
      assert!(!rule.domains.is_empty(), "{} has no domains", rule.key);
      assert!(
        rule.url.starts_with("https://"),
        "{} url must be https",
        rule.key
      );
      assert!(keys.insert(rule.key), "duplicate platform key {}", rule.key);
    }
  }

  #[test]
  fn rule_for_platform_resolves_aliases() {
    for (alias, expect) in [
      ("toutiao", "toutiao"),
      ("头条", "toutiao"),
      ("今日头条", "toutiao"),
      ("tt", "toutiao"),
      ("douyin", "douyin"),
      ("抖音", "douyin"),
      ("dy", "douyin"),
      ("tiktok", "tiktok"),
      ("tk", "tiktok"),
      ("netease", "netease"),
      ("网易", "netease"),
      ("mail_163", "netease"),
      ("bilibili", "bilibili"),
      ("哔哩哔哩", "bilibili"),
      ("weibo", "weibo"),
      ("微博", "weibo"),
      ("xiaohongshu", "xiaohongshu"),
      ("小红书", "xiaohongshu"),
      ("kuaishou", "kuaishou"),
      ("快手", "kuaishou"),
      ("facebook", "facebook"),
      ("fb", "facebook"),
      ("instagram", "instagram"),
      ("ig", "instagram"),
      ("github", "github"),
      ("gh", "github"),
      ("twitter", "x"),
      ("tw", "x"),
      ("x", "x"),
      ("youtube", "youtube"),
      ("yt", "youtube"),
      ("baijiahao", "baijiahao"),
      ("baidu", "baijiahao"),
      ("百度", "baijiahao"),
      ("百家号", "baijiahao"),
      ("tieba", "tieba"),
      ("百度贴吧", "tieba"),
      ("taobao", "taobao"),
      ("淘宝", "taobao"),
      ("youku", "youku"),
      ("优酷", "youku"),
      ("jingdong", "jingdong"),
      ("jd", "jingdong"),
      ("京东", "jingdong"),
      ("tengxun_video", "tengxun_video"),
      ("qq", "tengxun_video"),
      ("腾讯视频", "tengxun_video"),
      ("zhihu", "zhihu"),
      ("知乎", "zhihu"),
      ("xueqiu", "xueqiu"),
      ("雪球", "xueqiu"),
      ("pdd", "pdd"),
      ("拼多多", "pdd"),
      ("csdn", "csdn"),
      ("juejin", "juejin"),
      ("掘金", "juejin"),
      ("wechat_mp", "wechat_mp"),
      ("微信公众号", "wechat_mp"),
      ("xigua", "xigua"),
      ("西瓜视频", "xigua"),
      ("douyin_xingtu", "douyin_xingtu"),
      ("巨量星图", "douyin_xingtu"),
      ("dian", "dian"),
      ("大众点评", "dian"),
      ("wechat_video", "wechat_video"),
      ("微信视频号", "wechat_video"),
      ("视频号", "wechat_video"),
      ("iqiyi", "iqiyi"),
      ("爱奇艺", "iqiyi"),
      ("sohu_video", "sohu_video"),
      ("sohu", "sohu_video"),
      ("搜狐", "sohu_video"),
      ("搜狐视频", "sohu_video"),
      ("meituan", "meituan"),
      ("美团", "meituan"),
      ("eleme", "eleme"),
      ("饿了么", "eleme"),
      ("vipshop", "vipshop"),
      ("vip", "vipshop"),
      ("唯品会", "vipshop"),
      ("suning", "suning"),
      ("苏宁", "suning"),
      ("dingtalk", "dingtalk"),
      ("钉钉", "dingtalk"),
      ("mango_tv", "mango_tv"),
      ("芒果tv", "mango_tv"),
      ("芒果", "mango_tv"),
      ("芒果TV", "mango_tv"),
      ("mogu_v", "mogu_v"),
      ("蘑菇街", "mogu_v"),
      ("dangdang", "dangdang"),
      ("当当", "dangdang"),
      ("kaola", "kaola"),
      ("考拉", "kaola"),
      ("yhd", "yhd"),
      ("一号店", "yhd"),
      ("flyme", "flyme"),
      ("meizu", "flyme"),
      ("魅族", "flyme"),
      ("oppo", "oppo"),
      ("vivo", "vivo"),
      ("huawei", "huawei"),
      ("华为", "huawei"),
      ("xiaomi", "xiaomi"),
      ("小米", "xiaomi"),
      ("360", "360"),
      ("sina", "sina"),
      ("新浪", "sina"),
      ("eastmoney", "eastmoney"),
      ("东方财富", "eastmoney"),
      ("wallstreetcn", "wallstreetcn"),
      ("华尔街见闻", "wallstreetcn"),
      ("cls", "cls"),
      ("财联社", "cls"),
      ("yicai", "yicai"),
      ("第一财经", "yicai"),
      ("ifeng", "ifeng"),
      ("凤凰网", "ifeng"),
      ("people", "people"),
      ("人民网", "people"),
      ("cctv", "cctv"),
      ("央视网", "cctv"),
      ("china", "china"),
      ("中国网", "china"),
      ("gmw", "gmw"),
      ("光明网", "gmw"),
      ("huanqiu", "huanqiu"),
      ("环球网", "huanqiu"),
      ("eastday", "eastday"),
      ("东方网", "eastday"),
      ("redstar", "redstar"),
      ("红星新闻", "redstar"),
      ("douyin_hao", "douyin"),
      ("抖音号", "douyin"),
      ("little_red_book", "xiaohongshu"),
      ("wb_zt", "weibo"),
    ] {
      assert_eq!(
        rule_for_platform(alias).map(|r| r.key),
        Some(expect),
        "alias {alias}"
      );
    }
    assert!(rule_for_platform("no_such_platform").is_none());
  }

  #[test]
  fn domain_matches_suffix() {
    assert!(domain_matches(
      ".douyin.com",
      &["douyin.com", "toutiao.com"]
    ));
    assert!(domain_matches("www.douyin.com", &["douyin.com"]));
    assert!(domain_matches("creator.douyin.com", &["douyin.com"]));
    assert!(!domain_matches("douyin.com.cn", &["douyin.com"]));
    assert!(!domain_matches("evil-douyin.com", &["douyin.com"]));
  }

  #[test]
  fn parses_youtube_channel_id_from_page_bootstrap() {
    let html = r#"var ytcfg={"externalId":"UC1234567890abcdefghijkl","channelId":"UCzzzzzzzzzzzzzzzzzzzz"};"#;
    assert_eq!(
      parse_youtube_channel_id(html).as_deref(),
      Some("UC1234567890abcdefghijkl")
    );
    assert_eq!(
      parse_youtube_channel_id(r#"{"channelId":"UCabcdefghijklmnopqrstuv"}"#).as_deref(),
      Some("UCabcdefghijklmnopqrstuv")
    );
    assert_eq!(parse_youtube_channel_id("signed out homepage"), None);
    // Wrong length / charset must not match.
    assert_eq!(parse_youtube_channel_id(r#""externalId":"UCshort""#), None);
    assert_eq!(
      parse_youtube_channel_id(r#""externalId":"UC++++??????????????????""#),
      None
    );
  }

  #[test]
  fn parses_youtube_channel_name_from_og_title() {
    assert_eq!(
      parse_youtube_channel_name(r#"<head><meta property="og:title" content="ClipNChop"></head>"#)
        .as_deref(),
      Some("ClipNChop")
    );
    assert_eq!(
      parse_youtube_channel_name(r#"<meta content="Clip &amp; Chop" property="og:title">"#)
        .as_deref(),
      Some("Clip & Chop")
    );
    assert_eq!(
      parse_youtube_channel_name(r#"<meta itemprop="name" content="Name Channel">"#).as_deref(),
      Some("Name Channel")
    );
    assert_eq!(parse_youtube_channel_name("<html>no meta</html>"), None);
    assert_eq!(
      parse_youtube_channel_name(r#"<meta property="og:title" content=" "">"#),
      None
    );
  }

  #[test]
  fn parses_youtube_channel_handle_from_canonical() {
    assert_eq!(
      parse_youtube_channel_handle(
        r#"<link rel="canonical" href="https://www.youtube.com/@ClipNChop-b7c">"#
      )
      .as_deref(),
      Some("@ClipNChop-b7c")
    );
    assert_eq!(
      parse_youtube_channel_handle(
        r#"<link href="https://www.youtube.com/@Handle.X_y" rel="canonical">"#
      )
      .as_deref(),
      Some("@Handle.X_y")
    );
    assert_eq!(
      parse_youtube_channel_handle(r#""canonicalBaseUrl":"/@FromJson-b1""#).as_deref(),
      Some("@FromJson-b1")
    );
    // Legacy channel without a handle canonicalizes to /channel/UC…
    assert_eq!(
      parse_youtube_channel_handle(
        r#"<link rel="canonical" href="https://www.youtube.com/channel/UC1234567890abcdefghijkl">"#
      ),
      None
    );
    assert_eq!(parse_youtube_channel_handle("<html></html>"), None);
  }

  #[test]
  fn cloud_rule_registers_and_wins_lookup() {
    // 本地表没有 demo_platform：注册前查不到，注册后命中云端规则。
    assert!(rule_for_platform("demo_platform").is_none());
    register_cloud_rule(
      "demo_platform",
      CloudCookieProbe {
        url: "https://www.demo-platform.example/".into(),
        domains: vec!["demo-platform.example".into()],
        session_cookies: Vec::new(),
        network_probe: false,
        loose: true,
      },
    );
    let rule = rule_for_platform("Demo_Platform").expect("cloud rule should resolve");
    assert_eq!(rule.key, "demo_platform");
    assert_eq!(rule.url, "https://www.demo-platform.example/");
    assert!(rule.loose);
    assert!(has_cloud_rule("demo_platform"));
    // 重复注册是 no-op（规则集每平台仅封存一次）。
    register_cloud_rule(
      "demo_platform",
      CloudCookieProbe {
        url: "https://changed.example/".into(),
        domains: vec!["changed.example".into()],
        session_cookies: Vec::new(),
        network_probe: false,
        loose: true,
      },
    );
    assert_eq!(
      rule_for_platform("demo_platform").unwrap().url,
      "https://www.demo-platform.example/"
    );
    // 空数据不注册。
    register_cloud_rule(
      "",
      CloudCookieProbe {
        url: "https://x.example/".into(),
        domains: vec!["x.example".into()],
        session_cookies: Vec::new(),
        network_probe: false,
        loose: true,
      },
    );
    assert!(has_cloud_rule("demo_platform"));
  }
}

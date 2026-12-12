// 视频嗅探下载 - background service worker
// 职责：
//   1. chrome.webRequest 观察所有 tab 的媒体类请求（video/*.m3u8/mpd 等），
//      按 tabId 缓存（存 chrome.storage.session，SW 休眠不丢）
//   2. 响应 content script 的 SNAPSHOT（取本 tab 嗅探结果）与 DOWNLOAD
//      （POST 到 BwBrowser 本地 REST 免 token 窄端点，直接入队视频下载）

const VIDEO_EXT =
  /\.(mp4|m3u8|mpd|flv|webm|mov|m4v|avi|mkv|ts|3gp|ogv)(\?|#|$)/i;
// 分片/片段不是完整视频（.ts=HLS 段 / .m4s=DASH 段），只保留 .m3u8 交给 yt-dlp
const SEGMENT_RE = /\.(ts|m4s)(\?|#|$)/i;
const VIDEO_MIME =
  /^(video\/|application\/(vnd\.apple\.mpegurl|x-mpegurl|dash\+xml)|audio\/mpegurl)/i;

// 常驻「视频入队」mini server 端口（主程序启动即监听，不依赖 API 开关）；
// 10108 起为旧的完整 API server 端口（api_enabled 开启时）作为兜底
const API_PORTS = [10118, 10119, 10120, 10108, 10000, 10001, 10002];

// 窗口身份：主程序按 profile 复制本扩展到独立目录并落 bwbrowser_profile.json
// （共享目录注入的旧版没有此文件，身份为 null，主程序走前台窗口猜测兜底）。
// SW 休眠后变量会丢，chrome.storage.session 缓存一次。
let profileIdentity = null;

async function loadProfileIdentity() {
  if (profileIdentity !== null) return profileIdentity;
  try {
    const cached = (await chrome.storage.session.get("bwbrowser_profile"))
      .bwbrowser_profile;
    if (cached) {
      profileIdentity = cached;
      return profileIdentity;
    }
  } catch {
    /* storage 不可用时每次现读 */
  }
  try {
    const res = await fetch(chrome.runtime.getURL("bwbrowser_profile.json"));
    if (res.ok) {
      const data = await res.json();
      if (data?.profile_id) {
        profileIdentity = {
          profileId: String(data.profile_id),
          profileName: String(data.profile_name || ""),
        };
        try {
          await chrome.storage.session.set({
            bwbrowser_profile: profileIdentity,
          });
        } catch (_e) {
          /* ignore */
        }
      }
    }
  } catch (_e) {
    // 无身份文件（共享目录注入）→ null，主程序走前台窗口兜底
  }
  return profileIdentity;
}

function tabKey(tabId) {
  return `sniff_${tabId}`;
}

function isVideoRequest(url, contentType) {
  if (SEGMENT_RE.test(url)) return false;
  if (VIDEO_EXT.test(url)) return true;
  if (contentType && VIDEO_MIME.test(contentType)) return true;
  return false;
}

async function rememberVideo(tabId, url) {
  try {
    const key = tabKey(tabId);
    const existing = (await chrome.storage.session.get(key))[key] || {};
    // url -> { url, ts }，幂等去重
    existing[url] = { url, ts: Date.now() };
    // 每个 tab 最多记 80 条，防极端页面撑爆 session storage
    const entries = Object.values(existing)
      .sort((a, b) => b.ts - a.ts)
      .slice(0, 80);
    await chrome.storage.session.set({
      [key]: Object.fromEntries(entries.map((e) => [e.url, e])),
    });
  } catch (e) {
    // storage 满或不可用：静默放弃本条
  }
}

chrome.webRequest.onCompleted.addListener(
  (details) => {
    if (details.tabId < 0) return; // 非标签页请求（SW 自身等）
    const contentType =
      details.responseHeaders?.find(
        (h) => h.name.toLowerCase() === "content-type",
      )?.value || "";
    if (!isVideoRequest(details.url, contentType)) return;
    rememberVideo(details.tabId, details.url);
  },
  { urls: ["<all_urls>"], types: ["media", "xmlhttprequest"] },
  ["responseHeaders"],
);

// tab 关闭 / 新导航时清理缓存
chrome.tabs.onRemoved.addListener((tabId) => {
  chrome.storage.session.remove(tabKey(tabId));
});
chrome.tabs.onUpdated.addListener((tabId, info) => {
  if (info.status === "loading") {
    chrome.storage.session.remove(tabKey(tabId));
  }
});

async function enqueueUrl(url) {
  const identity = await loadProfileIdentity();
  const body = { url };
  // 带上来源窗口身份：主程序据此直接锁定该窗口提取 Cookie，
  // 多窗口并开时不再依赖前台焦点猜测（旧版主程序会忽略此字段）
  if (identity) {
    body.profileId = identity.profileId;
    body.profileName = identity.profileName;
  }
  for (const port of API_PORTS) {
    try {
      const res = await fetch(
        `http://127.0.0.1:${port}/v1/video-download/enqueue`,
        {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body),
        },
      );
      if (res.ok) {
        const data = await res.json().catch(() => ({}));
        return { ok: true, taskId: data.taskId || null, port };
      }
    } catch (e) {
      // 端口不通，试下一个
    }
  }
  return {
    ok: false,
    error: "无法连接 BwBrowser 主程序（请确认主程序已启动）",
  };
}

// 轮询一次任务进度（常驻 mini server 的免 token 只读端点）
async function pollTask(taskId, port) {
  for (const p of port
    ? [port, ...API_PORTS.filter((x) => x !== port)]
    : API_PORTS) {
    try {
      const res = await fetch(
        `http://127.0.0.1:${p}/v1/video-download/task/${encodeURIComponent(taskId)}`,
      );
      if (res.ok) {
        const data = await res.json().catch(() => ({}));
        if (data.found) return { ok: true, ...data };
        return { ok: false, error: "任务不存在" };
      }
    } catch (e) {
      // 试下一个端口
    }
  }
  return { ok: false, error: "无法查询进度" };
}

// 候选可用性探测：很多视频站把片源列表整包发给前端，里面混着已删的死链
// （播放器自己挑活的播，嗅探却可能绑到死链）。这里用 GET + Range 头轻量探测，
// 只把明确的 404/410 判为死链；403/网络错误/超时一律保守返回 ok（可能是
// 防盗链或临时抖动，误杀活链比多绑一条死链更糟）。
const PROBE_TIMEOUT_MS = 6000;

async function probeUrl(url) {
  const ctrl = new AbortController();
  const timer = setTimeout(() => ctrl.abort(), PROBE_TIMEOUT_MS);
  try {
    const res = await fetch(url, {
      method: "GET",
      headers: { Range: "bytes=0-1" },
      signal: ctrl.signal,
      credentials: "omit",
      redirect: "follow",
    });
    // 尽早断开 body：mp4 之类大文件不能真的拖全量
    try {
      await res.body?.cancel();
    } catch (e) {
      /* ignore */
    }
    if (res.status === 404 || res.status === 410) {
      return { ok: false, status: res.status };
    }
    return { ok: true, status: res.status };
  } catch (e) {
    // 超时/网络错误/CORS 异常：不判死，保守保留
    return { ok: true, status: 0 };
  } finally {
    clearTimeout(timer);
  }
}

chrome.runtime.onMessage.addListener((msg, sender, sendResponse) => {
  if (msg?.type === "RESET") {
    // content script SPA 路由切换时重置：清本 tab 嗅探缓存（pushState 不会
    // 触发 tabs.onUpdated 的 loading，必须由 content script 显式通知）
    const tabId = sender.tab?.id ?? msg.tabId;
    if (tabId !== undefined) {
      chrome.storage.session.remove(tabKey(tabId));
    }
    sendResponse({ ok: true });
    return false;
  }
  if (msg?.type === "SNAPSHOT") {
    // content script 无 sender.tab（扩展页调用时才可能），正常页面一定有
    const tabId = sender.tab?.id ?? msg.tabId;
    if (tabId === undefined) {
      sendResponse({ videos: [] });
      return;
    }
    chrome.storage.session
      .get(tabKey(tabId))
      .then((data) => {
        const entry = data[tabKey(tabId)] || {};
        const list = Object.values(entry)
          .sort((a, b) => b.ts - a.ts)
          .slice(0, 50);
        sendResponse({ videos: list });
      })
      .catch(() => sendResponse({ videos: [] }));
    return true; // async sendResponse
  }
  if (msg?.type === "DOWNLOAD") {
    enqueueUrl(String(msg.url || "")).then(sendResponse);
    return true; // async sendResponse
  }
  if (msg?.type === "POLL") {
    pollTask(String(msg.taskId || ""), msg.port).then(sendResponse);
    return true; // async sendResponse
  }
  if (msg?.type === "PROBE") {
    probeUrl(String(msg.url || "")).then(sendResponse);
    return true; // async sendResponse
  }
});

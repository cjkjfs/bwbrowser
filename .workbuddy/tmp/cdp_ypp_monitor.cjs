// YPP 第三步审核监测器
// 用法: node cdp_ypp_monitor.js
// 自动发现运行中的目标浏览器(CDP端口) -> 读 monetization 页第3步状态 -> 对比状态文件 -> 输出 JSON
// 状态文件: D:/bian/bwbrowser-main/.workbuddy/tmp/ypp_monitor_state.json
const { execSync } = require("child_process");
const fs = require("fs");

const STATE_FILE = "D:/bian/bwbrowser-main/.workbuddy/tmp/ypp_monitor_state.json";
// 监测目标: profile 目录关键字 -> 显示名（浏览器重启端口会变，按 user-data-dir 匹配）
const TARGETS = [
  { key: "d072ce1e-5289-4b1e-b471-142c2e04ea46", label: "Hardwood", expectChannel: "UClme08534rcpj0raPO5IK1A" },
  { key: "74c5c163-70e3-47c5-9f10-59b934457e43", label: "fengf2522@gmail.com_047", expectChannel: "UCSS8uvVa9kqhEOJAQzh0qaA" },
];

function discoverPorts() {
  // 注意：连续两次 -match 会互相覆盖 $Matches，必须各自立即取值存独立变量
  const ps = `Get-CimInstance Win32_Process -Filter "Name='chrome.exe'" | Where-Object { $_.CommandLine -match 'remote-debugging-port' } | ForEach-Object { $c = $_.CommandLine; $port = if ($c -match '--remote-debugging-port=(\\d+)') { $Matches[1] } else { '' }; $dir = if ($c -match '--user-data-dir=([^\\s]+)') { $Matches[1] } else { '' }; if ($port -and $dir) { Write-Output ($port + '|' + $dir) } }`;
  const b64 = Buffer.from(ps, "utf16le").toString("base64");
  const out = execSync(`powershell -NoProfile -EncodedCommand ${b64}`, { encoding: "utf8", timeout: 20000 });
  const seen = new Set();
  return out.split(/\r?\n/).filter(Boolean).map((l) => {
    const [port, profile] = l.split("|");
    return { port, profile: (profile || "").replace(/^"|"$/g, "") };
  }).filter((p) => {
    const k = p.port + "|" + p.profile;
    if (seen.has(k)) return false;
    seen.add(k);
    return true;
  });
}

async function readMonetization(port) {
  const res = await fetch(`http://127.0.0.1:${port}/json`, { signal: AbortSignal.timeout(8000) });
  const tabs = await res.json();
  const page = tabs.find((t) => t.type === "page" && /studio\.youtube\.com.*\/monetization/.test(t.url || ""));
  if (!page) return { error: "no_monetization_tab" };
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  const text = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("ws timeout")), 45000);
    let evaluated = false;
    const finish = (value) => {
      if (evaluated) return;
      evaluated = true;
      clearTimeout(timer);
      resolve(String(value || ""));
      try { ws.close(); } catch (_e) {}
    };
    ws.onopen = () => {
      // 先刷新再读：monetization 页 DOM 常驻旧状态，不刷新拿不到新审核结果
      ws.send(JSON.stringify({ id: 1, method: "Page.enable", params: {} }));
      ws.send(JSON.stringify({ id: 2, method: "Page.reload", params: { ignoreCache: false } }));
    };
    ws.onmessage = (ev) => {
      const m = JSON.parse(ev.data);
      if (m.method === "Page.loadEventFired") {
        // 加载完成后等 2 秒让 React 渲染完再取文本
        setTimeout(() => {
          ws.send(JSON.stringify({ id: 3, method: "Runtime.evaluate", params: { expression: "document.body ? document.body.innerText : ''", returnByValue: true } }));
        }, 2000);
      }
      // 超时兜底：loadEventFired 一直不来（网络慢/被占用）也在 25 秒后直接读
      if (m.id === 2) {
        setTimeout(() => {
          if (!evaluated) ws.send(JSON.stringify({ id: 3, method: "Runtime.evaluate", params: { expression: "document.body ? document.body.innerText : ''", returnByValue: true } }));
        }, 25000);
      }
      if (m.id === 3) finish(m.result?.result?.value);
    };
    ws.onerror = () => { clearTimeout(timer); reject(new Error("ws error")); };
  });
  const lines = text.split("\n").map((s) => s.trim()).filter(Boolean);
  // 第3步状态标签：紧跟在 "第 3 步" 后的一行（正在进行/完成/...）
  let status = null;
  const i3 = lines.findIndex((l) => l === "第 3 步" || l.startsWith("第 3 步"));
  if (i3 >= 0 && lines[i3 + 1]) status = lines[i3 + 1];
  // 终态信号：剔除静态脚注句后再扫（"在你获准加入...我们会帮助你..."是常驻文案）
  const cleaned = lines.filter((l) => !l.includes("在你获准加入 YouTube 合作伙伴计划后")).join("\n");
  let final = null;
  if (/(恭喜|已获准|获准加入 YouTube 合作伙伴计划|申请已获批准|审核已通过|已通过审核)/.test(cleaned)) final = "approved";
  if (/(不符合|未获准|未通过|重新申请|出了问题|无法加入|不再符合)/.test(cleaned)) final = "rejected";
  const channel = (/channel\/(UC[a-zA-Z0-9_-]+)/.exec(page.url || "") || [])[1] || null;
  return { status, final, channel, url: page.url };
}

async function main() {
  const now = new Date().toISOString();
  let state = { channels: {} };
  try { state = JSON.parse(fs.readFileSync(STATE_FILE, "utf8")); } catch (_e) { /* 首次运行 */ }

  let ports;
  try { ports = discoverPorts(); } catch (e) {
    console.log(JSON.stringify({ checkedAt: now, results: [], errors: [{ label: "discovery", error: String(e.message || e) }] }));
    return;
  }

  const results = [], errors = [];
  for (const t of TARGETS) {
    const found = ports.find((p) => p.profile && p.profile.includes(t.key));
    if (!found) {
      errors.push({ label: t.label, error: "browser_not_running" });
      continue;
    }
    try {
      const r = await readMonetization(found.port);
      if (r.error) { errors.push({ label: t.label, error: r.error, port: found.port }); continue; }
      if (t.expectChannel && r.channel && r.channel !== t.expectChannel) {
        errors.push({ label: t.label, error: `channel_changed: expect ${t.expectChannel} got ${r.channel}` });
        continue;
      }
      const prev = state.channels[r.channel] || null;
      const key = r.final ? `${r.status}|${r.final}` : (r.status || "unknown");
      const prevKey = prev ? (prev.final ? `${prev.status}|${prev.final}` : prev.status) : null;
      const changed = prevKey !== null && prevKey !== key;
      // 首次运行只建基线不算变化
      state.channels[r.channel] = { label: t.label, status: r.status, final: r.final, port: found.port, updatedAt: now };
      results.push({ label: t.label, channel: r.channel, port: found.port, status: r.status, final: r.final, changed, prev: prevKey, key });
    } catch (e) {
      errors.push({ label: t.label, error: String(e.message || e), port: found.port });
    }
  }

  fs.writeFileSync(STATE_FILE, JSON.stringify(state, null, 1), "utf8");
  console.log(JSON.stringify({ checkedAt: now, results, errors }, null, 1));
}
main();

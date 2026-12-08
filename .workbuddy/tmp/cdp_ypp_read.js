// CDP 读取 YouTube Studio monetization 页面文本
// 用法: node cdp_ypp_read.js <port>
// 输出: 页面 innerText 中与 YPP 审核相关的行
const port = process.argv[2];
if (!port) {
  console.error("用法: node cdp_ypp_read.js <cdp端口>");
  process.exit(2);
}

const KEYWORDS =
  /审核|步骤|第三步|第二步|第一步|进展|批准|批准了|不符合|创收|获利|申请|资格|monetization|审核中|处理中|YPP/i;

async function main() {
  const res = await fetch(`http://127.0.0.1:${port}/json`);
  const tabs = await res.json();
  const page = tabs.find(
    (t) =>
      t.type === "page" &&
      /studio\.youtube\.com.*\/monetization/.test(t.url || ""),
  );
  if (!page) {
    console.log(
      JSON.stringify({
        ok: false,
        reason: "no_monetization_tab",
        tabs: tabs.filter((t) => t.type === "page").map((t) => t.url),
      }),
    );
    return;
  }
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  const result = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("ws timeout 15s")), 15000);
    ws.onopen = () => {
      ws.send(
        JSON.stringify({
          id: 1,
          method: "Runtime.evaluate",
          params: {
            expression: "document.body ? document.body.innerText : ''",
            returnByValue: true,
          },
        }),
      );
    };
    ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      if (msg.id === 1) {
        clearTimeout(timer);
        resolve(msg.result?.result?.value || "");
        ws.close();
      }
    };
    ws.onerror = (e) => {
      clearTimeout(timer);
      reject(new Error("ws error"));
    };
  });
  const lines = String(result)
    .split("\n")
    .map((s) => s.trim())
    .filter(Boolean);
  const hits = lines.filter((l) => KEYWORDS.test(l));
  console.log(
    JSON.stringify(
      { ok: true, url: page.url, totalLines: lines.length, hits },
      null,
      1,
    ),
  );
}
main().catch((e) =>
  console.log(JSON.stringify({ ok: false, reason: String(e.message || e) })),
);

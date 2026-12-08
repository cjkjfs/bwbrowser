// 连远控 relay，auth 后读 auth_ok 里的 displays 列表
const path = require('path');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));

const MACS = [
  ['macdeMacBook-Pro.local', '7a57ff86-27f9-4c03-b636-1f65db47eb87'],
  ['YMacBook-Pro.local', 'c8cb1475-8340-4555-b764-17ebf8113ea2'],
  ['appledeMacBook-Pro-3.local', 'ade65819-83c0-4dfd-9dfc-eb57b4ec1fe0'],
  ['MacBook-Pro.local', 'c3164ad8-acfd-44c8-b354-49ab39aae4e6'],
  ['appledeMacBook-Pro.local', '403ea461-de9d-46dd-81b5-30ab51bbe113'],
];

function probe([hostname, uuid]) {
  return new Promise((resolve) => {
    const url = `wss://baowenku.com/relay?role=viewer&target_uuid=${uuid}`;
    let ws;
    let done = false;
    const finish = (result) => { if (!done) { done = true; try { ws && ws.close(); } catch {} resolve(result); } };
    const timer = setTimeout(() => finish({ hostname, result: 'TIMEOUT' }), 12000);
    try { ws = new WebSocket(url, { handshakeTimeout: 10000 }); } catch (e) { clearTimeout(timer); return finish({ hostname, result: 'CONNECT_ERR: ' + e.message }); }
    ws.on('open', () => ws.send(JSON.stringify({ type: 'auth', password: 'remote123' })));
    ws.on('error', (e) => { clearTimeout(timer); finish({ hostname, result: 'WS_ERR: ' + e.message }); });
    ws.on('message', (data, isBinary) => {
      if (isBinary) return; // 忽略画面帧
      try {
        const msg = JSON.parse(data.toString());
        if (msg.type === 'auth_ok') {
          clearTimeout(timer);
          finish({ hostname, uuid, displays: msg.displays, screen: msg.screen || null, raw_keys: Object.keys(msg) });
        } else if (msg.type === 'auth_fail') {
          clearTimeout(timer); finish({ hostname, result: 'AUTH_FAIL' });
        } else if (msg.type === 'error') {
          clearTimeout(timer); finish({ hostname, result: 'ERROR: ' + (msg.message || JSON.stringify(msg)) });
        }
      } catch {}
    });
    ws.on('close', (code) => { clearTimeout(timer); finish({ hostname, result: 'CLOSED code=' + code }); });
  });
}

(async () => {
  for (const m of MACS) {
    const r = await probe(m);
    console.log(JSON.stringify(r));
  }
  process.exit(0);
})();

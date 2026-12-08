// 再次批量探测: 3 台目标 Mac
const path = require('path');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const MACS = [
  ['macdeMacBook-Pro.local', '7a57ff86-27f9-4c03-b636-1f65db47eb87'],
  ['MacBook-Pro.local(空屏嫌疑)', 'c3164ad8-acfd-44c8-b354-49ab39aae4e6'],
];
function probe([hostname, uuid]) {
  return new Promise((resolve) => {
    const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${uuid}`, { handshakeTimeout: 10000 });
    let done = false;
    const finish = (r) => { if (!done) { done = true; try { ws.close(); } catch {}; resolve(r); } };
    const timer = setTimeout(() => finish({ hostname, result: 'TIMEOUT' }), 15000);
    ws.on('open', () => ws.send(JSON.stringify({ type: 'auth', password: 'remote123' })));
    ws.on('error', (e) => { clearTimeout(timer); finish({ hostname, result: 'WS_ERR: ' + e.message }); });
    ws.on('message', (data, isBinary) => {
      if (isBinary) return;
      let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
      if (msg.type === 'auth_ok') { clearTimeout(timer); finish({ hostname, full: msg }); }
      else if (msg.type === 'auth_fail') { clearTimeout(timer); finish({ hostname, result: 'AUTH_FAIL' }); }
      else if (msg.type === 'error') { clearTimeout(timer); finish({ hostname, result: 'ERROR: ' + (msg.message || '') }); }
    });
    ws.on('close', () => { clearTimeout(timer); finish({ hostname, result: 'CLOSED' }); });
  });
}
(async () => {
  for (let round = 0; round < 6; round++) {
    for (const m of MACS) console.log(JSON.stringify(await probe(m)));
    console.log(`--- round ${round + 1} done ---`);
    await new Promise(r => setTimeout(r, 20000));
  }
  process.exit(0);
})();

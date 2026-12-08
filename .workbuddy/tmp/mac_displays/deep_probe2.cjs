// 带重试的深挖: MacBook-Pro.local (c3164ad8)
const path = require('path');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'c3164ad8-acfd-44c8-b354-49ab39aae4e6';

function attempt() {
  return new Promise((resolve) => {
    const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`, { handshakeTimeout: 10000 });
    let authed = false;
    const stages = ['/Users']; // 动态: 先列 /Users 找 home, 再往下钻
    let stageIdx = 0;
    const seen = {};
    const finish = (r) => { try { ws.close(); } catch {}; resolve(r); };
    const timer = setTimeout(() => finish('TIMEOUT'), 30000);
    ws.on('open', () => ws.send(JSON.stringify({ type: 'auth', password: 'remote123' })));
    ws.on('error', (e) => { clearTimeout(timer); finish('WS_ERR: ' + e.message); });
    ws.on('message', (data, isBinary) => {
      if (isBinary) return;
      let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
      if (msg.type === 'auth_ok') {
        authed = true;
        console.log('== AUTH_OK ==');
        console.log(JSON.stringify(msg));
        ws.send(JSON.stringify({ type: 'file_list', path: '/Users' }));
      } else if (msg.type === 'auth_fail') { clearTimeout(timer); finish('AUTH_FAIL');
      } else if (msg.type === 'error') { console.log('srv error:', msg.message); }
      else if (authed && (msg.entries || msg.files || msg.items)) {
        const entries = (msg.entries || msg.files || msg.items).map(e => ({ n: e.name, d: e.is_dir ?? e.dir ?? e.isDir }));
        console.log('== LIST[' + stageIdx + '] ==');
        console.log(JSON.stringify(entries.slice(0, 50)));
        stageIdx++;
        if (stageIdx === 1) {
          // 找 home (非 Shared 的目录), 列它的 Library/Application Support
          const home = entries.find(e => e.d && e.n !== 'Shared');
          if (home) ws.send(JSON.stringify({ type: 'file_list', path: `/Users/${home.n}/Library/Application Support` }));
          else finish('NO_HOME');
        } else if (stageIdx === 2) {
          const app = entries.find(e => e.d && /bwbrowser|donut|wayfern/i.test(e.n));
          if (app) ws.send(JSON.stringify({ type: 'file_list', path: `/Users/??` }));
          finish('APP_SUPPORT_DIR=' + (app ? app.n : 'none-found-in-support'));
        } else finish('DONE');
      }
    });
    ws.on('close', (c) => { clearTimeout(timer); finish('CLOSED ' + c); });
  });
}

(async () => {
  for (let i = 1; i <= 8; i++) {
    console.log(`--- attempt ${i} ---`);
    const r = await attempt();
    console.log('result:', r);
    if (r === 'DONE' || r.startsWith('APP_SUPPORT_DIR') || r === 'NO_HOME' || r === 'AUTH_FAIL') break;
    await new Promise(res => setTimeout(res, 15000)); // 等 15s 再试
  }
  process.exit(0);
})();

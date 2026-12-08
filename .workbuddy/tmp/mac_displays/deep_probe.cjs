// 深挖 MacBook-Pro.local (c3164ad8): 完整 auth_ok + 文件浏览
const path = require('path');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'c3164ad8-acfd-44c8-b354-49ab39aae4e6';
const URL_ = `wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`;

const ws = new WebSocket(URL_, { handshakeTimeout: 10000 });
const queue = []; // 待发 file_list
let authed = false;

const targets = ['/Users', '/Users/', '/var/log'];

ws.on('open', () => ws.send(JSON.stringify({ type: 'auth', password: 'remote123' })));
ws.on('error', (e) => console.log('WS_ERR:', e.message));
ws.on('message', (data, isBinary) => {
  if (isBinary) return;
  let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
  if (msg.type === 'auth_ok') {
    authed = true;
    console.log('== auth_ok full ==');
    console.log(JSON.stringify(msg, null, 1));
    // 找 home 目录
    ws.send(JSON.stringify({ type: 'file_list', path: '/Users' }));
  } else if (msg.type === 'file_list_result' || msg.type === 'file_list' || msg.type === 'files') {
    console.log('== file_list result ==');
    const entries = msg.entries || msg.files || msg.items || [];
    console.log(JSON.stringify(entries.slice(0, 40).map(e => ({ n: e.name || e.n, d: e.is_dir ?? e.isDir ?? e.dir })), null, 0));
  } else if (msg.type === 'error') {
    console.log('ERROR:', msg.message || JSON.stringify(msg));
  }
});
ws.on('close', (c) => { console.log('CLOSED', c); process.exit(0); });
setTimeout(() => { console.log('DONE-TIMEOUT'); process.exit(0); }, 25000);

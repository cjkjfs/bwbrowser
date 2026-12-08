// 拉取 appledeMacBook-Pro-3 的 remote_agent.log + bwbrowser_debug.log
const path = require('path');
const fs = require('fs');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'ade65819-83c0-4dfd-9dfc-eb57b4ec1fe0';
const BASE = '/Users/apple/Library/Application Support/BwBrowser';
const FILES = ['remote_agent.log', 'bwbrowser_debug.log'];
const SAVE_DIR = path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'mac_displays', 'dl');
fs.mkdirSync(SAVE_DIR, { recursive: true });

let queue = FILES.map(f => `${BASE}/${f}`);
let current = null;

const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`, { handshakeTimeout: 10000 });
function send(o) { ws.send(JSON.stringify(o)); }

ws.on('open', () => send({ type: 'auth', password: 'remote123' }));
ws.on('error', (e) => { console.log('WS_ERR:', e.message); process.exit(1); });
ws.on('message', (data, isBinary) => {
  if (isBinary) return;
  let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
  const t = msg.type;
  if (t === 'auth_ok') { console.log('AUTH_OK displays=' + JSON.stringify(msg.displays)); next(); }
  else if (t === 'auth_fail') { console.log('AUTH_FAIL'); process.exit(1); }
  else if (t === 'error') console.log('SRV_ERR:', msg.message);
  else if (t === 'file_download_start') { current.file = fs.createWriteStream(path.join(SAVE_DIR, msg.name)); current.size = msg.size; current.got = 0; }
  else if (t === 'file_download_chunk' && current) { const b = Buffer.from(msg.data, 'base64'); current.got += b.length; current.file.write(b); }
  else if (t === 'file_download_end' && current) {
    current.file.end(() => { console.log(`OK ${current.name} ${current.got}B`); next(); });
  } else if (t === 'file_download_error') { console.log('DL_ERR:', current && current.path, msg.message); next(); }
});
ws.on('close', (c) => { console.log('CLOSED', c); process.exit(0); });
function next() {
  const p = queue.shift();
  if (!p) { console.log('ALL_DONE'); return setTimeout(() => process.exit(0), 500); }
  const name = p.split('/').pop();
  current = { path: p, name, file: null, got: 0, size: 0 };
  console.log('REQ', p);
  send({ type: 'file_download', path: p });
}
setTimeout(() => { console.log('TIMEOUT'); process.exit(1); }, 120000);

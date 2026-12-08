// 尝试拉取 TCC 权限库和显示器配置
const path = require('path');
const fs = require('fs');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'ade65819-83c0-4dfd-9dfc-eb57b4ec1fe0';
const SAVE = path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'mac_displays', 'dl');
const TARGETS = [
  '/Library/Application Support/com.apple.TCC/TCC.db',
  '/Users/apple/Library/Application Support/com.apple.TCC/TCC.db',
  '/Library/Preferences/com.apple.windowserver.displays.plist',
];
let queue = TARGETS.slice();
let current = null;
const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`, { handshakeTimeout: 10000 });
const send = (o) => ws.send(JSON.stringify(o));
ws.on('open', () => send({ type: 'auth', password: 'remote123' }));
ws.on('error', (e) => { console.log('WS_ERR:', e.message); process.exit(1); });
ws.on('message', (data, isBinary) => {
  if (isBinary) return;
  let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
  const t = msg.type;
  if (t === 'auth_ok') next();
  else if (t === 'auth_fail') { console.log('AUTH_FAIL'); process.exit(1); }
  else if (t === 'error') console.log('SRV_ERR:', msg.message);
  else if (t === 'file_download_start') { current.file = fs.createWriteStream(path.join(SAVE, msg.name + '_' + Date.now() % 1000)); current.got = 0; }
  else if (t === 'file_download_chunk' && current) { const b = Buffer.from(msg.data, 'base64'); current.got += b.length; current.file.write(b); }
  else if (t === 'file_download_end' && current) current.file.end(() => { console.log(`OK ${current.path} -> ${current.got}B`); next(); });
  else if (t === 'file_download_error') { console.log(`DENIED ${current.path}: ${msg.message}`); next(); }
});
ws.on('close', () => process.exit(0));
function next() {
  const p = queue.shift();
  if (!p) { console.log('DONE'); return setTimeout(() => process.exit(0), 300); }
  current = { path: p, file: null, got: 0 };
  console.log('REQ', p);
  send({ type: 'file_download', path: p });
}
setTimeout(() => process.exit(0), 40000);

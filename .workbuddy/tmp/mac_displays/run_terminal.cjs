// GUI 自动化: 开终端跑 system_profiler，截屏读结果
const path = require('path');
const fs = require('fs');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'ade65819-83c0-4dfd-9dfc-eb57b4ec1fe0';
const OUT = path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'mac_displays', 'screen_result.jpg');

const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`, { handshakeTimeout: 10000 });
let latestJpeg = null;
let latestMeta = null;
let frameCount = 0;
const sleep = (ms) => new Promise(r => setTimeout(r, ms));
const send = (o) => ws.send(JSON.stringify(o));
const key = (k) => send({ type: 'key_down', key: k });
const keyUp = (k) => send({ type: 'key_up', key: k });
const tap = async (k) => { key(k); await sleep(40); keyUp(k); };
const combo = async (mods, k) => { for (const m of mods) key(m); await sleep(60); key(k); await sleep(60); for (const m of mods) keyUp(m); };

ws.on('open', () => send({ type: 'auth', password: 'remote123' }));
ws.on('error', (e) => { console.log('WS_ERR:', e.message); process.exit(1); });
ws.on('message', (data, isBinary) => {
  if (isBinary) {
    const buf = Buffer.from(data);
    if (buf.length < 12) return;
    if (buf.length >= 16 && buf.readUInt32BE(12) === 0x48323634) return;
    if (buf.length >= 20 && buf.readUInt32BE(12) === 0x41554449) return;
    const len = buf.readUInt32BE(8);
    latestJpeg = buf.slice(12, 12 + len);
    latestMeta = { w: buf.readUInt32BE(0), h: buf.readUInt32BE(4) };
    frameCount++;
    return;
  }
  let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
  if (msg.type === 'auth_ok') { console.log('AUTH_OK'); run(); }
  else if (msg.type === 'auth_fail') { console.log('AUTH_FAIL'); process.exit(1); }
  else if (msg.type === 'error') console.log('SRV_ERR:', msg.message);
});
ws.on('close', (c) => { console.log('CLOSED', c); process.exit(0); });

async function run() {
  send({ type: 'disable_h264' });
  send({ type: 'set_quality', quality: 70 });
  send({ type: 'set_mode', mode: 'full' });
  send({ type: 'start_stream' });
  await sleep(2500);
  console.log('frames so far:', frameCount, latestMeta);

  // 1. Spotlight
  await combo(['cmd'], 'space');
  await sleep(1200);
  send({ type: 'type_text', text: '终端' });
  await sleep(1500);
  await tap('enter');
  await sleep(2500);
  if (latestJpeg) fs.writeFileSync(OUT.replace('.jpg', '_terminal.jpg'), latestJpeg);
  console.log('terminal opened, frame:', frameCount);

  // 2. 跑命令
  send({ type: 'type_text', text: 'system_profiler SPDisplaysDataType' });
  await sleep(600);
  await tap('enter');
  await sleep(9000); // 等输出
  if (latestJpeg) {
    fs.writeFileSync(OUT, latestJpeg);
    console.log('RESULT SAVED', latestMeta, 'total frames:', frameCount);
  } else console.log('NO FRAME');
  process.exit(0);
}
setTimeout(() => { console.log('TIMEOUT'); process.exit(1); }, 60000);

// 截取被控端当前屏幕画面 (JPEG)
const path = require('path');
const fs = require('fs');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'ade65819-83c0-4dfd-9dfc-eb57b4ec1fe0';
const OUT = path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'mac_displays', 'screen0.jpg');

const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`, { handshakeTimeout: 10000 });
let saved = false;
let frameCount = 0;
function send(o) { ws.send(JSON.stringify(o)); }

ws.on('open', () => send({ type: 'auth', password: 'remote123' }));
ws.on('error', (e) => { console.log('WS_ERR:', e.message); process.exit(1); });
ws.on('message', (data, isBinary) => {
  if (isBinary) {
    const buf = Buffer.from(data);
    if (buf.length < 12) return;
    // 检查 H264/AUDI tag（大端序）
    if (buf.length >= 16 && buf.readUInt32BE(12) === 0x48323634) return; // H264 帧，跳过
    if (buf.length >= 20 && buf.readUInt32BE(12) === 0x41554449) return; // 音频，跳过
    frameCount++;
    if (!saved) {
      const len = buf.readUInt32BE(8);
      const jpeg = buf.slice(12, 12 + len);
      fs.writeFileSync(OUT, jpeg);
      saved = true;
      console.log(`FRAME ${frameCount}: ${buf.readUInt32BE(0)}x${buf.readUInt32BE(4)} jpeg ${jpeg.length}B -> saved`);
      // 抓到一张就停推流退出
      send({ type: 'stop_stream' });
      setTimeout(() => process.exit(0), 800);
    }
    return;
  }
  let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
  if (msg.type === 'auth_ok') {
    console.log('AUTH_OK displays=' + JSON.stringify(msg.displays));
    send({ type: 'disable_h264' });       // 强制 JPEG 回退
    send({ type: 'set_quality', quality: 60 });
    send({ type: 'set_mode', mode: 'full' });
    send({ type: 'start_stream' });
  } else if (msg.type === 'auth_fail') { console.log('AUTH_FAIL'); process.exit(1); }
  else if (msg.type === 'error') console.log('SRV_ERR:', msg.message);
});
ws.on('close', (c) => { console.log('CLOSED', c); if (!saved) process.exit(1); });
setTimeout(() => { console.log(saved ? 'OK' : 'TIMEOUT_NO_FRAME'); process.exit(saved ? 0 : 1); }, 30000);

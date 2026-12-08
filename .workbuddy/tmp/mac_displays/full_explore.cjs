// 完整探查 appledeMacBook-Pro-3.local: displays + 应用数据目录定位 + 拉日志
const path = require('path');
const fs = require('fs');
const WebSocket = require(path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'p3783', 'node_modules', 'ws'));
const UUID = 'ade65819-83c0-4dfd-9dfc-eb57b4ec1fe0';
const HOST = 'appledeMacBook-Pro-3.local';
const SAVE_DIR = path.join('D:', 'bian', 'bwbrowser-main', '.workbuddy', 'tmp', 'mac_displays', 'dl');
fs.mkdirSync(SAVE_DIR, { recursive: true });

const ws = new WebSocket(`wss://baowenku.com/relay?role=viewer&target_uuid=${UUID}`, { handshakeTimeout: 10000 });
let home = null;
let dl = null; // {file, size}

function send(o) { ws.send(JSON.stringify(o)); }
function finish(reason) { console.log('FINISH:', reason); setTimeout(() => process.exit(0), 500); }

ws.on('open', () => send({ type: 'auth', password: 'remote123' }));
ws.on('error', (e) => { console.log('WS_ERR:', e.message); process.exit(1); });

ws.on('message', (data, isBinary) => {
  if (isBinary) return; // 忽略画面帧
  let msg; try { msg = JSON.parse(data.toString()); } catch { return; }
  const t = msg.type;

  if (t === 'auth_ok') {
    console.log('== AUTH_OK ==');
    console.log(JSON.stringify(msg));
    send({ type: 'file_list', path: '/Users' });
  } else if (t === 'auth_fail') { finish('AUTH_FAIL'); }
  else if (t === 'error') { console.log('SRV_ERROR:', msg.message); }

  else if (t === 'file_list_result') {
    if (!msg.success) { console.log('LIST_ERR', msg.path, msg.message); return finish('LIST_FAIL'); }
    const ents = msg.entries.map(e => ({ n: e.name, d: e.is_dir }));
    console.log(`== LIST ${msg.path} ==`);
    console.log(JSON.stringify(ents));
    const p = msg.path;

    if (p === '/Users') {
      home = ents.find(e => e.d && e.n !== 'Shared' && !e.n.startsWith('.'));
      if (!home) return finish('NO_HOME');
      send({ type: 'file_list', path: `/Users/${home.n}/Library/Application Support` });
    } else if (p.endsWith('/Library/Application Support')) {
      const app = ents.find(e => e.d && /bwbrowser|donut|wayfern/i.test(e.n));
      if (!app) return finish('NO_APP_DIR: ' + JSON.stringify(ents.map(e => e.n)));
      send({ type: 'file_list', path: `${p}/${app.n}` });
      global._appPath = `${p}/${app.n}`;
    } else if (p === global._appPath) {
      console.log('== APP DATA DIR ==');
      // 有 data-root.json 就下载
      if (ents.some(e => e.n === 'data-root.json')) {
        dl = null; send({ type: 'file_download', path: `${p}/data-root.json` });
        global._nextStep = 'READ_DATAROOT';
      } else if (ents.some(e => e.n === 'logs' && e.d)) {
        send({ type: 'file_list', path: `${p}/logs` });
        global._nextStep = 'LOGS_DIR';
        global._logsDir = `${p}/logs`;
      } else finish('NEITHER_DATAROOT_NOR_LOGS: ' + JSON.stringify(ents.map(e => e.n)));
    } else if (global._nextStep === 'LOGS_DIR' && p === global._logsDir) {
      console.log('== LOGS DIR ==');
      finish('LOGS_LISTED');
    }
  }

  else if (t === 'file_download_start') {
    dl = { file: fs.createWriteStream(path.join(SAVE_DIR, msg.name)), size: msg.size, got: 0 };
    console.log(`DL_START ${msg.name} (${msg.size}B)`);
  } else if (t === 'file_download_chunk' && dl) {
    const buf = Buffer.from(msg.data, 'base64'); dl.got += buf.length; dl.file.write(buf);
  } else if (t === 'file_download_end' && dl) {
    dl.file.end(() => {
      console.log(`DL_END ${dl.got}B saved`);
      const content = fs.readFileSync(path.join(SAVE_DIR, 'data-root.json'), 'utf8').trim();
      console.log('DATA_ROOT:', content);
      try {
        const root = JSON.parse(content).path;
        console.log('== listing custom root logs ==');
        // 继续探查自定义根
        global._customRoot = root;
        send({ type: 'file_list', path: root.replace(/\\/g, '/').replace(/\/$/, '') + '/logs' });
        global._nextStep = 'LOGS_DIR'; global._logsDir = root.replace(/\\/g, '/').replace(/\/$/, '') + '/logs';
        // 覆盖 LOGS_DIR 分支处理
      } catch (e) { finish('DATAROOT_PARSE_ERR: ' + e.message); }
    });
  } else if (t === 'file_download_error') { console.log('DL_ERR:', msg.message); }
});

ws.on('close', (c) => { console.log('CLOSED', c); process.exit(0); });
setTimeout(() => finish('TIMEOUT'), 60000);

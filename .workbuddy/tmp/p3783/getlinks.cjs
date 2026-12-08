const WebSocket = require('ws');
const http = require('http');

function getPageWs() {
  return new Promise((resolve, reject) => {
    http.get('http://127.0.0.1:61029/json/list', res => {
      let s = '';
      res.on('data', c => s += c);
      res.on('end', () => {
        const targets = JSON.parse(s).filter(t => t.type === 'page' && t.url.includes('youtube.com/results'));
        if (!targets.length) return reject(new Error('no youtube results page'));
        resolve(targets[0].webSocketDebuggerUrl);
      });
    }).on('error', reject);
  });
}

(async () => {
  const wsUrl = await getPageWs();
  const ws = new WebSocket(wsUrl);
  let id = 0;
  const pending = {};
  function send(method, params) {
    return new Promise((resolve, reject) => {
      const i = ++id;
      pending[i] = { resolve, reject };
      ws.send(JSON.stringify({ id: i, method, params }));
    });
  }
  ws.on('message', m => {
    const d = JSON.parse(m);
    if (d.id && pending[d.id]) {
      if (d.error) pending[d.id].reject(new Error(JSON.stringify(d.error)));
      else pending[d.id].resolve(d.result);
      delete pending[d.id];
    }
  });
  ws.on('open', async () => {
    try {
      const expr = `(() => {
        const rows = [...document.querySelectorAll('ytd-video-renderer')];
        return rows.map(r => {
          const a = r.querySelector('a#video-title');
          const meta = [...r.querySelectorAll('#metadata-line span')].map(e => e.textContent.trim());
          const ch = r.querySelector('#channel-info a, ytd-channel-name a');
          return {
            title: a ? a.textContent.trim() : '',
            url: a ? a.href : '',
            views: meta[0] || '',
            age: meta[1] || '',
            channel: ch ? ch.textContent.trim() : ''
          };
        });
      })()`;
      const r = await send('Runtime.evaluate', { expression: expr, returnByValue: true });
      const rows = r.result.value;
      console.log('rows:', rows.length);
      rows.forEach((v, i) => console.log(`${i + 1}. [${v.views}|${v.age}] ${v.title.slice(0, 70)} | ${v.channel} | ${v.url}`));
      require('fs').writeFileSync('D:/bian/bwbrowser-main/.workbuddy/tmp/p3783/videos.json', JSON.stringify(rows, null, 1));
    } catch (e) {
      console.error('ERR:', e.message);
    }
    ws.close();
    process.exit(0);
  });
  ws.on('error', e => { console.error('WS ERR:', e.message); process.exit(1); });
})();

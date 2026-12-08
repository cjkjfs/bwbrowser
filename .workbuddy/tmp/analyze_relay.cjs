const fs = require('fs');
const lines = fs.readFileSync('D:/bian/bwbrowser-main/.workbuddy/tmp/relay_clients.log', 'utf8').split('\n').filter(Boolean);
const onl = {};
const buckets = { s60: 0, s300: 0, s1800: 0, selse: 0 };
let n = 0;
const life = [];
const re = /(\d\d:\d\d:\d\d).*\[INFO\] Client (online|offline): (.*) \(([0-9a-z\-]{12})/;
for (const L of lines) {
  const m = L.match(re);
  if (!m) continue;
  const [, ts, ev, host, uuid] = m;
  const p = ts.split(':').map(Number);
  const sec = p[0] * 3600 + p[1] * 60 + p[2];
  if (ev === 'online') { onl[uuid] = { sec, host }; }
  else {
    if (onl[uuid] !== undefined) {
      const d = sec - onl[uuid].sec;
      n++;
      life.push({ d, host: onl[uuid].host });
      if (d < 60) buckets.s60++; else if (d < 300) buckets.s300++; else if (d < 1800) buckets.s1800++; else buckets.selse++;
      delete onl[uuid];
    }
  }
}
console.log('配对数:', n, '| <1min:', buckets.s60, '| 1-5min:', buckets.s300, '| 5-30min:', buckets.s1800, '| >30min:', buckets.selse);
life.sort((a, b) => a.d - b.d);
if (life.length) {
  console.log('中位数(秒):', life[Math.floor(life.length / 2)].d, '平均(秒):', Math.round(life.reduce((s, x) => s + x.d, 0) / life.length));
  console.log('最短10次:', life.slice(0, 10).map(x => x.host + ':' + x.d + 's').join(', '));
  console.log('最长10次:', life.slice(-10).map(x => x.host + ':' + x.d + 's').join(', '));
  const byHost = {};
  for (const x of life) byHost[x.host] = (byHost[x.host] || 0) + 1;
  const sorted = Object.entries(byHost).sort((a, b) => b[1] - a[1]).slice(0, 12);
  console.log('断开次数Top12(12-05以来):', sorted.map(([h, c]) => h + ':' + c).join(', '));
}

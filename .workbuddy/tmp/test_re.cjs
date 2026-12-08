const fs = require('fs');
const lines = fs.readFileSync('D:/bian/bwbrowser-main/.workbuddy/tmp/relay_clients.log', 'utf8').split('\n').filter(Boolean);
console.log('总行数:', lines.length);
const re = /(\d\d:\d\d:\d\d).*\[Client (online|offline)\]: (.*) \(([0-9a-z\-]{12})/;
let ok = 0, bad = [];
for (const L of lines) {
  const m = L.match(re);
  if (m) ok++;
  else if (bad.length < 3) bad.push(L);
}
console.log('匹配:', ok);
bad.forEach(b => console.log('不匹配样例:', b));

const fs = require('fs');
const d = JSON.parse(fs.readFileSync('D:/bian/bwbrowser-main/.workbuddy/tmp/p3783/perceive.json', 'utf8'));
// 视频结果一般是 heading/link 节点带名称，播放时长等在 text 里
const nodes = d.nodes || [];
// 找 heading 节点（YouTube 视频标题是 h3）
const headings = nodes.filter(n => n.role === 'heading' && n.name);
console.log('=== headings ===');
headings.forEach(h => console.log(h.id, '|', h.name.slice(0, 120)));
// 找带 href 的 link，名称较长的是视频链接
console.log('=== long links ===');
nodes.filter(n => n.role === 'link' && n.name && n.name.length > 15).slice(0, 40).forEach(l => console.log(l.id, '|', l.name.slice(0, 120)));
console.log('=== text tail ===');
console.log((d.text || '').slice(0, 4000));

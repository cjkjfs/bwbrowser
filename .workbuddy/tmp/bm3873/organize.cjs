// 整理账号 #3873 书签：VPS/节点相关 → 新建「服务」文件夹
// 用法: node organize.js slot_2.json slot_32.json
const fs = require('fs');

// ===== VPS 节点相关 URL 匹配规则（子串匹配，URL decode 前后都试） =====
const RULES = [
  // VPS 服务商 / 云主机
  'vps77.com', 'rackdog.com', 'virtua.cloud', 'allsitecontrol.com', 'colocrossing.com',
  'racknerd.com', 'lisahost.com', 'uuuvps.hk', 'api-flowercloud.com', 'bagevm.com',
  'cloudcone.com', 'ipraft.com', 'yxcloudy.com', 'novixlink.com', 'gwvpsceping.com',
  'caq98i.top', 'hostinger.com', 'idsduf.com', '66jc.top', 'xiaoliyu.me',
  'yuanbaojc.site', 'xn--9kqz23b19z.com', 'dog8.hosbbq.com', 'ssrchat.com',
  'www.bt.cn/new/download', 'site.istoreos.com',
  // 节点面板端口特征（x-ui / 宝塔）
  ':54321/', ':38888/', ':23212/', ':27584/',
  // 节点搭建教程 / 工具 / 客户端
  'xeefei.github.io', 'xeefei.blogspot.com', 'KEJIXIAOLU/XUI', 'xeefei/X-Panel',
  'kejixiaolu.com', 'hiddify', 'clashdownload', '2dust/v2rayNG', 'suburl.v1.mk',
  'dh.kejilion.pro', 'metacubex', 'clash-youtube-rules', 'openclash',
  'github.com/Qliangw/openwrt', 'openwrt.ai', 'immortalwrt.org',
  'banzhuti.com/aliyun-install-ikuai',
  // 节点相关视频教程（按视频 ID 精确）
  'watch?v=bVPp9HaxDLU', 'watch?v=Qd3mnsSA_5I', 'watch?v=20JJyWdBv2Y',
  'watch?v=9TixWYE8QEw', 'watch?v=GjhetHGIKLg', 'watch?v=oRyjX44Bxw4',
  'BV1se4y1t7nt',
  // 测速
  'speed.cloudflare.com', 'fiber.google.com/speedtest', 'speedtest.net',
  // 代理 / 组网服务
  'canghaiip.com', 'wuyouip.com', 'wanflow.com',
];
// 整体并入后删除的文件夹（书签栏直属）
const WHOLE_FOLDERS = ['v', 'jc'];
const NEW_NAME = '服务';

function matchUrl(url) {
  if (!url) return false;
  const u = url.toLowerCase();
  const dec = (() => { try { return decodeURIComponent(u); } catch { return u; } })();
  return RULES.some(r => u.includes(r.toLowerCase()) || dec.includes(r.toLowerCase()));
}

function nowWebEpoch() {
  return String((Date.now() + 11644473600000) * 1000);
}
function uuidv4() {
  return 'xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx'.replace(/[xy]/g, c => {
    const r = Math.random() * 16 | 0;
    return (c === 'x' ? r : (r & 0x3 | 0x8)).toString(16);
  });
}

function process(json, label) {
  const bar = json.roots.bookmark_bar;
  const moves = [];
  const wholeMove = [];

  // 1) 整体并入 v/jc 文件夹
  for (const fname of WHOLE_FOLDERS) {
    const idx = bar.children.findIndex(c => c.type === 'folder' && c.name === fname);
    if (idx >= 0) {
      const folder = bar.children[idx];
      for (const c of (folder.children || [])) wholeMove.push(c);
      bar.children.splice(idx, 1);
    }
  }

  // 2) 递归收集并移除匹配的 url 节点
  const collect = (children, path) => {
    const keep = [];
    for (const c of children) {
      if (c.type === 'url') {
        if (matchUrl(c.url)) { moves.push({ path, name: (c.name || '').slice(0, 40), url: (c.url || '').slice(0, 80) }); }
        else keep.push(c);
      } else if (c.type === 'folder') {
        c.children = collect(c.children || [], path + '/' + (c.name || ''));
        keep.push(c);
      } else keep.push(c);
    }
    return keep;
  };
  bar.children = collect(bar.children, '');

  // 3) 收集所有已用 id，新 folder id = max+1
  let maxId = 0;
  const walkId = n => { if (!n) return; const v = parseInt(n.id); if (!isNaN(v) && v > maxId) maxId = v; for (const c of (n.children || [])) walkId(c); };
  for (const v of Object.values(json.roots)) walkId(v);

  const now = nowWebEpoch();
  const svc = {
    children: [...wholeMove, ...moves.length ? [] : []],
    date_added: now, date_modified: now,
    guid: uuidv4(), id: String(maxId + 1),
    name: NEW_NAME, type: 'folder',
  };
  // 移动的节点追加进「服务」（整体并入的在前）
  // wholeMove 已在 svc.children；matched urls 补充：
  // 注意 collect 只记录了明细，节点本体需重新收集 —— 改为在 collect 中保留本体
  return { json, svc, moves, wholeMove, maxId };
}

// 重新实现：collect 时保留本体（上面 process 里 moves 只存了明细，重写为干净版本）
function organize(json, label) {
  const bar = json.roots.bookmark_bar;
  const movedNodes = [];
  const moves = [];
  const wholeMove = [];

  for (const fname of WHOLE_FOLDERS) {
    const idx = bar.children.findIndex(c => c.type === 'folder' && c.name === fname);
    if (idx >= 0) {
      for (const c of (bar.children[idx].children || [])) wholeMove.push(c);
      bar.children.splice(idx, 1);
    }
  }

  const collect = (children, path) => {
    const keep = [];
    for (const c of children) {
      if (c.type === 'url') {
        if (matchUrl(c.url)) { movedNodes.push(c); moves.push({ path, name: (c.name || '').slice(0, 40), url: (c.url || '').slice(0, 80) }); }
        else keep.push(c);
      } else if (c.type === 'folder') {
        c.children = collect(c.children || [], path + '/' + (c.name || ''));
        keep.push(c);
      } else keep.push(c);
    }
    return keep;
  };
  bar.children = collect(bar.children, '');

  let maxId = 0;
  const walkId = n => { if (!n) return; const v = parseInt(n.id); if (!isNaN(v) && v > maxId) maxId = v; for (const c of (n.children || [])) walkId(c); };
  for (const v of Object.values(json.roots)) walkId(v);

  const now = nowWebEpoch();
  const svc = {
    children: [...wholeMove, ...movedNodes],
    date_added: now, date_modified: now,
    guid: uuidv4(), id: String(maxId + 1),
    name: NEW_NAME, type: 'folder',
  };
  bar.children.unshift(svc);
  return { moves, wholeCount: wholeMove.length, svcId: svc.id };
}

for (const f of ['slot_2.json', 'slot_32.json']) {
  const json = JSON.parse(fs.readFileSync(f, 'utf8').trim());
  const before = JSON.stringify(json).length;
  const r = organize(json, f);
  const out = JSON.stringify(json);
  JSON.parse(out); // validate
  fs.writeFileSync(f + '.new', out);
  console.log(`=== ${f} → ${f}.new (${before} → ${out.length} bytes)`);
  console.log(`  「服务」folder id=${r.svcId}，整夹并入 ${r.wholeCount} 项，匹配移动 ${r.moves.length} 项`);
  for (const m of r.moves) console.log(`   - [${m.path}] ${m.name} | ${m.url}`);
}

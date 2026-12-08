<?php
/**
 * phone_code.php - 最新短信验证码速查页（纯链接访问，数据库版 2026-12-03）
 *
 * 用法：https://yacm.xin/tk/phone_code.php?k=yacm-sms-2026[&company_id=1][&fmt=txt][&phone=13803972002]
 * - 页面每 3 秒自动刷新，验证码一到就显示最新值
 * - fmt=txt 只输出纯文本验证码（方便脚本/地址栏直读）
 * - phone=13803972002：按 SIM 卡号码过滤，只返回该号码的最新验证码
 *   （不传 company_id 时自动跨公司定位号码所属公司；传了只搜该公司）
 * - 不传 phone：直接显示本公司最新一条验证码
 *
 * 数据源：sms_records 表（status=1 正常、code 非空；验证码提取在 sms_api.php 写入时完成）
 */

require_once __DIR__ . '/config.php';

// 访问密钥：防止验证码被外人扫到。改这里即可换 key。
$ACCESS_KEY = 'yacm-sms-2026';

// ===== CORS（客户端「刷新短信验证码」在 Tauri 网页里 fetch 本页，
// 且请求带 Content-Type: application/json 会触发预检；必须放行跨域，否则 Failed to fetch）=====
header('Access-Control-Allow-Origin: *');
header('Access-Control-Allow-Methods: GET, POST, OPTIONS');
header('Access-Control-Allow-Headers: Content-Type, Authorization, X-Requested-With');
header('Access-Control-Max-Age: 86400');
if (($_SERVER['REQUEST_METHOD'] ?? '') === 'OPTIONS') {
    http_response_code(200);
    exit;
}

$k = trim($_GET['k'] ?? $_POST['k'] ?? '');
header('Content-Type: application/json; charset=utf-8');

// 已登录会话（yacm.xin 网页）也算合法访问，方便在浏览器里直接点
$session_ok = false;
try {
    if (function_exists('get_logged_user')) {
        $u = get_logged_user($pdo);
        $session_ok = is_array($u) && !empty($u['id']);
    }
} catch (Exception $e) {}

if ($k !== $ACCESS_KEY && !$session_ok) {
    echo json_encode(['success' => false, 'message' => '密钥错误']);
    exit;
}

// 公司：默认 1；登录会话访问时用会话公司；key 访问时可用 company_id 参数指定
$company_id = isset($_GET['company_id']) && is_numeric($_GET['company_id'])
    ? intval($_GET['company_id'])
    : 1;
if ($session_ok && !isset($_GET['company_id'])) {
    try {
        $cid = get_current_company_id($pdo);
        if ($cid > 0) $company_id = intval($cid);
    } catch (Exception $e) {}
}

// ===== 公司级验证码有效期（2026-11-29，按公司隔离）=====
// site_settings key：sms_code_max_age_c{cid}（分钟，0=不限）。设置入口：sms.php。
$sms_code_max_age = 0;
try {
    $ageRaw = site_setting_get($pdo, 'sms_code_max_age_c' . $company_id, null);
    if ($ageRaw === null) $ageRaw = site_setting_get($pdo, 'sms_code_max_age_minutes', '0');
    $sms_code_max_age = max(0, intval($ageRaw));
} catch (Exception $e) {
    $sms_code_max_age = 0;
}

// ===== 按手机号过滤（phone 参数，2026-12-08 支持多号）=====
// phone 可传多个号码（, ， ; ； _ | 空白 分隔，最多10个），取任一 SIM 的最新验证码；
// 纯单号行为与旧版完全一致。$phone_req 归一后为逗号串（显示与刷新链接用）。
$phone_raw_req = trim($_GET['phone'] ?? $_POST['phone'] ?? '');
$phone_list = array_values(array_unique(array_filter(array_map(function ($v) {
    // 号码归一化：>11 位且 86 开头 → 去掉 86 前缀（与写入侧 sim_info 归一化一致）
    $d = preg_replace('/\D+/', '', (string)$v);
    if (strlen($d) > 11 && substr($d, 0, 2) === '86') $d = substr($d, 2);
    return $d;
}, preg_split('/[,,;；_|\\s]+/u', $phone_raw_req) ?: []))));
$phone_list = array_slice($phone_list, 0, 10);
$phone_req = implode(',', $phone_list);
$phone_explicit_cid = isset($_GET['company_id']) && is_numeric($_GET['company_id']);
$matched_company = 0;

$code = '';
$time = '';
$user = '';
$from = '';

if ($phone_req !== '') {
    $where = "status = 1 AND code <> '' AND sim_info IN (" . implode(',', array_fill(0, count($phone_list), '?')) . ")";
    $params = $phone_list;
    if ($phone_explicit_cid) {
        $where .= " AND company_id = ?";
        $params[] = $company_id;
    }
    try {
        $st = $pdo->prepare("SELECT code, user_name, sender, receive_time, company_id
            FROM sms_records WHERE $where ORDER BY receive_time DESC, id DESC LIMIT 1");
        $st->execute($params);
        $row = $st->fetch();
        if ($row) {
            $code = $row['code'];
            $time = $row['receive_time'];
            $user = $row['user_name'];
            $from = $row['sender'];
            $matched_company = (int)$row['company_id'];
        }
    } catch (Exception $e) {}
    if ($matched_company > 0) $company_id = $matched_company;
} else {
    // 本公司最新一条验证码
    try {
        $st = $pdo->prepare("SELECT code, user_name, sender, receive_time
            FROM sms_records WHERE company_id = ? AND status = 1 AND code <> ''
            ORDER BY receive_time DESC, id DESC LIMIT 1");
        $st->execute([$company_id]);
        $row = $st->fetch();
        if ($row) {
            $code = $row['code'];
            $time = $row['receive_time'];
            $user = $row['user_name'];
            $from = $row['sender'];
        }
    } catch (Exception $e) {}
}

// ===== 验证码有效期过滤：只返回 N 分钟内收到的验证码；过期 → 清空（视为暂无）=====
if ($code !== '' && $sms_code_max_age > 0 && $time !== '') {
    $ts = strtotime($time);
    if ($ts !== false && (time() - $ts) > $sms_code_max_age * 60) {
        $code = '';
        $time = '';
        $user = '';
        $from = '';
    }
}

$fmt = trim($_GET['fmt'] ?? '');

// 智能格式：客户端「刷新短信验证码」的 fetch 固定带 Content-Type: application/json
// → 自动回 JSON（json.code 字段正好是客户端解析的第一个键）；浏览器/人打开没这个头 → HTML 大字页。
// fmt 参数仍可显式覆盖。
if ($fmt === '') {
    $req_ct = $_SERVER['HTTP_CONTENT_TYPE'] ?? $_SERVER['CONTENT_TYPE'] ?? '';
    $fmt = (stripos($req_ct, 'application/json') !== false) ? 'json' : 'html';
}

// 纯文本模式：只输出验证码本身
if ($fmt === 'txt') {
    header('Content-Type: text/plain; charset=utf-8');
    echo $code !== '' ? $code : '暂无';
    exit;
}

// JSON 模式
if ($fmt === 'json') {
    echo json_encode([
        'success' => true,
        'code' => $code !== '' ? $code : '暂无',
        'time' => $time,
        'user' => $user,
        'from' => $from,
        'phone' => $phone_req,
        'company_id' => $company_id,
    ], JSON_UNESCAPED_UNICODE);
    exit;
}

// AJAX 模式：sms.php 页面自动刷新专用——只刷验证码卡片，
// 不整页 reload（避免打断黑名单编辑/翻页等页面操作）。
if ($fmt === 'ajax') {
    echo json_encode([
        'success' => true,
        'code' => $code !== '' ? $code : '',
        'time' => $time,
        'user' => $user,
        'from' => $from,
    ], JSON_UNESCAPED_UNICODE);
    exit;
}

// 默认：极简 HTML，3 秒自动刷新
header('Content-Type: text/html; charset=utf-8');
$code_disp = $code !== '' ? htmlspecialchars($code) : '暂无';
if ($phone_req !== '' && $code === '') {
    $time_disp = '号码 ' . htmlspecialchars($phone_req) . ' 暂无验证码（3 秒自动重查）';
} else {
    $time_disp = $time !== '' ? htmlspecialchars($time . ($user !== '' ? " · {$user}" : '') . ($from !== '' ? " · 来自 {$from}" : '')) : '还没有收到过验证码';
}
$label_disp = $phone_req !== ''
    ? '验证码 · ' . htmlspecialchars($phone_req) . '（3 秒自动刷新）'
    : '最新短信验证码（3 秒自动刷新）';
echo <<<HTML
<!doctype html>
<html lang="zh"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="refresh" content="3">
<title>最新验证码</title>
<style>
  body{margin:0;min-height:100vh;display:flex;flex-direction:column;align-items:center;justify-content:center;
       background:#f5f5f5;color:#222;font-family:system-ui,-apple-system,"Segoe UI","Microsoft YaHei",sans-serif;}
  .card{background:#fff;border-radius:16px;padding:40px 60px;box-shadow:0 4px 24px rgba(0,0,0,.08);text-align:center;}
  .label{font-size:14px;color:#888;margin-bottom:12px;}
  .code{font-size:56px;font-weight:700;letter-spacing:8px;color:#1a1a1a;font-variant-numeric:tabular-nums;}
  .meta{margin-top:16px;font-size:13px;color:#999;}
  .dot{display:inline-block;width:8px;height:8px;border-radius:50%;background:#22c55e;margin-right:6px;
       animation:blink 1.2s infinite;}
  @keyframes blink{50%{opacity:.2;}}
</style>
</head><body>
<div class="card">
  <div class="label"><span class="dot"></span>{$label_disp}</div>
  <div class="code">{$code_disp}</div>
  <div class="meta">{$time_disp}</div>
</div>
</body></html>
HTML;

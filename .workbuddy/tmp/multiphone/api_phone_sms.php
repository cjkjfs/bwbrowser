<?php
/**
 * api_phone_sms.php - 按手机号取最新短信验证码（BwBrowser 客户端专用接口，数据库版 2026-12-03）
 *
 * 用途：云端账号「编辑账号」弹窗的绑定手机号旁「取验证码」按钮 + 登录自动填表。
 * 客户端 POST：action=latest&username=..&password=..(或40位token)&phone=手机号
 *   2026-12-08 多号：phone 可传多个号码（, ， ; ； _ | 空白 分隔，最多10个），
 *   匹配任一 SIM 号的最新短信（bind_phone 多手机号场景）。
 * 返回：{success, code, time, from, content, found}
 *
 * 数据源：sms_records 表（sim_info = 归一化接收手机号，验证码在 sms_api.php 写入时提取）。
 *
 * 鉴权：username + password（与 bwbrowser_accounts.php 同款 get_user：
 * 40位hex token 快速通道 + bcrypt 回落），限定本公司用户。
 */

header('Content-Type: application/json; charset=utf-8');
header('Access-Control-Allow-Origin: *');
require_once __DIR__ . '/config.php';
require_once __DIR__ . '/company_config.php';

function sms_api_json_response($data) {
    // 统一 200，避免 Nginx 拦 4xx/5xx 把 JSON 换成 HTML（同 bwbrowser_accounts.php）
    echo json_encode($data, JSON_UNESCAPED_UNICODE);
    exit;
}

function sms_api_get_user($pdo, $username, $password) {
    // Token 快速通道（与 bwbrowser_accounts.php 一致）：40 位 hex token 查 token 表，
    // 命中直接返回（免 bcrypt）；未命中回落原密码校验
    if (strlen($password) === 40 && preg_match('/^[0-9a-f]{40}$/', $password)) {
        try {
            $tStmt = $pdo->prepare("
                SELECT u.*
                FROM bwbrowser_auth_tokens t
                JOIN users u ON u.id = t.user_id AND u.username = ? AND u.status = 'active'
                WHERE t.token = ? AND t.expires_at > NOW()
                LIMIT 1
            ");
            $tStmt->execute([$username, $password]);
            $tUser = $tStmt->fetch(PDO::FETCH_ASSOC);
            if ($tUser) {
                if (strtotime($tUser['expires_at'] ?? '') - time() < 7 * 86400) {
                    $pdo->prepare("UPDATE bwbrowser_auth_tokens SET expires_at = DATE_ADD(NOW(), INTERVAL 30 DAY) WHERE token = ?")->execute([$password]);
                }
                unset($tUser['password']);
                unset($tUser['plain_password']);
                return $tUser;
            }
        } catch (Exception $e) {}
    }

    $stmt = $pdo->prepare("
        SELECT u.*
        FROM users u
        WHERE u.username = ? AND u.status = 'active'
    ");
    $stmt->execute([$username]);
    $user = $stmt->fetch(PDO::FETCH_ASSOC);
    if (!$user || !password_verify($password, $user['password'])) {
        return null;
    }
    unset($user['password']);
    unset($user['plain_password']);
    return $user;
}

/** 归一化手机号：仅留数字，去 86 国家码前缀 */
function sms_api_norm_phone($s) {
    $d = preg_replace('/\D+/', '', (string)$s);
    if (strlen($d) > 11 && substr($d, 0, 2) === '86') $d = substr($d, 2);
    return $d;
}

$username = trim($_POST['username'] ?? $_GET['username'] ?? '');
$password = $_POST['password'] ?? $_GET['password'] ?? '';
$phone = trim($_POST['phone'] ?? $_GET['phone'] ?? '');

$user = sms_api_get_user($pdo, $username, $password);
if (!$user) {
    sms_api_json_response(['success' => false, 'message' => '账号未登录或凭据已失效']);
}
$company_id = (int)($user['company_id'] ?? 0);
if ($company_id <= 0) {
    sms_api_json_response(['success' => false, 'message' => '用户未归属任何公司']);
}

// 2026-12-08 多手机号支持：bind_phone 可绑多个号码（客户端 _ 或 , 分隔），
// phone 参数兼容单号 / 分隔符多号（, ， ; ； _ | 空白），任一 SIM 收到的码都算
$want_list = array_values(array_unique(array_filter(array_map(
    'sms_api_norm_phone',
    preg_split('/[,,;；_|\\s]+/u', $phone) ?: []
))));
$want_list = array_slice($want_list, 0, 10);
if ($want_list === []) {
    sms_api_json_response(['success' => false, 'message' => '请先填写绑定手机号']);
}

// 公司级验证码有效期（site_settings，按公司隔离）
$sms_code_max_age = 0;
try {
    $ageRaw = site_setting_get($pdo, 'sms_code_max_age_c' . $company_id, null);
    if ($ageRaw === null) $ageRaw = site_setting_get($pdo, 'sms_code_max_age_minutes', '0');
    $sms_code_max_age = max(0, intval($ageRaw));
} catch (Exception $e) {
    $sms_code_max_age = 0;
}

// 查最新一条该组 SIM 号的正常短信（验证码写入时已提取；IN 多号取全局最新）
$best = null;
try {
    $placeholders = implode(',', array_fill(0, count($want_list), '?'));
    $st = $pdo->prepare("SELECT code, sender, content, receive_time
        FROM sms_records
        WHERE company_id = ? AND sim_info IN ($placeholders) AND status = 1
        ORDER BY receive_time DESC, id DESC LIMIT 1");
    $st->execute(array_merge([$company_id], $want_list));
    $row = $st->fetch();
    if ($row) {
        $best = [
            'code' => $row['code'],
            'time' => $row['receive_time'],
            'from' => $row['sender'],
            'content' => mb_substr($row['content'], 0, 160),
            'found' => $row['code'] !== '',
        ];
    }
} catch (Exception $e) {
    sms_api_json_response(['success' => false, 'message' => '查询失败']);
}

// 验证码有效期过滤：超期的码视为没有
if ($best !== null && $best['code'] !== '' && $sms_code_max_age > 0 && $best['time'] !== '') {
    $ts = strtotime($best['time']);
    if ($ts !== false && (time() - $ts) > $sms_code_max_age * 60) {
        $best = null;
    }
}

if ($best === null) {
    sms_api_json_response(['success' => false, 'message' => "手机号 {$phone} 最近没有收到短信"]);
}
sms_api_json_response(['success' => true] + $best);

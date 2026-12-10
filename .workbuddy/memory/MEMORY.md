# 项目长期记忆 — bwbrowser-main

## ⚠️ 用户硬性偏好（2026-11-09）
- **绝不跑 cargo 编译类命令**（check/clippy/fmt/build）——用户自己编译，跑了会抢构建锁（os error 5）。改完 Rust 只改代码，告知"需重编译"即可
- 前端 tsc/biome 秒级检查可跑但别反复
- 金额显示：不四舍五入不缩写，两位小数+千分位（report.php formatMoneyCompact 已改）
- **本地绝不保留 PHP 工作稿（2026-12-01 硬性规则）**：改 PHP 一律直接改远程（scp 拉取临时副本→改→上传），改前先备份远程到 /root 隔离区，禁止在本地建 tk_work 之类镜像稿，防止旧稿误覆盖远程。历史本地稿已归档：/root/local_php_archive_20261201.tar.gz（466个.php）+ /root/local_php_variants_archive_20261201.tar.gz（23个.php.*变体），需要时从包内取

## VPS 连接（47.93.197.114）
- SSH：端口 **220**、root、私钥 `D:\bian\vps\47.93.197.114_id_ed25519`；密码备选 cQJGJceNfD2CHZnZ
- 宝塔 bjz / Aa850120@；webroot `/www/wwwroot/www.yacm.xin/tk/`
- 部署：先备份 `.bak_日期`（放 /root/ 隔离区，别留 webroot），`php -l` 校验，chown www:www chmod 644
- Magpie 面板 :3426/?k=UAPti8ayai3Ek9e7oHb74kZX（密钥在 magpie_admin.php）；网关 3425；group/group=213模型随机池
- **nginx 坑**：PHP 发 4xx/5xx 会被 nginx 换成 HTML→客户端 JSON 解析挂，新接口一律 HTTP 200 + success=false；`_`开头拦截规则须在 enable-php-74.conf 之前
- **宝塔 open_basedir 坑**（2026-12-05）：.user.ini（chattr +i 锁定）限 open_basedir=webroot+/tmp，webroot 外目录读写/移动全部静默失败；CLI 测试无此限制——web 接口必须真实 HTTP 验证。改法：chattr -i → 改 → chattr +i → reload php-fpm-74。伪造会话测 web：/tmp/sess_xxx 写 `user_id|i:15;` 后 chown www:www
- binlog：/www/server/data/mysql-bin.*，mysqlbinlog 在 /www/server/mysql/bin/，解码 `--base64-output=decode-rows -v`
- MySQL 5.7 REGEXP 不支持 `(?:)`；唯一索引不约束 NULL（channel_id=NULL 时 ON DUPLICATE 失效）
- PHP `if(!function_exists)` 是运行时求值，条件函数定义必须放调用者之前
- 反代跳转写死公网 IP（SERVER_ADDR 是内网 172.24.44.175）

## VLESS 节点体系（2026-11-07 建成）
- 本地代理 socks5h://127.0.0.1:10810（xray-vless.service，配置 tk/vless-proxy/config.json）
- 节点库存 site_settings：vless_nodes_json/vless_active_id/vless_socks_port；启停走 vless-agent.service 队列（PHP-FPM 禁 exec）
- 管理：api_stats.php「🛰️节点设置」tab（超管）：节点增删改/启停/测试/多节点切换/轮询勾选（rotate 字段+看门狗 vless_failover_watchdog 每5分钟轮换）
- `vless_curl_apply_proxy` 仅 googleapis/google/youtube 域走代理；代理中心节点导入（simprint_proxies 表，id 前缀 c）
- 本地稿：D:\bian\vps\{api_stats.php,vless_proxy_lib.php,vless_failover_watchdog.php,_vless_proxy\}

## AI 洗稿链路（tk/ai_rewrite_*.php + src-tauri/src/ai_rewrite.rs）
- 双执行路径须同步改：客户端 Rust 自拼 prompt + 服务端 lib/cron
- **专用模型**：ai_rewrite_config 表 rewrite_llm_* 五字段（爆点分析/洗稿/打分独立接口，空则跟随主 LLM）；company_id=1 已配 Doubao-Seed-2.1-Pro @ yacm.xin/magpie-panel/v1
- **2026-11-30 三层修复**（备份 .bak_20261130_{reasonfix,validate}）：
  1. hook 念两遍：compose 去重三形态（完全相同/hook是首段前缀/首段是hook前缀）；PHP ai_rw_compose_script_text + 前端 composeScriptText + Rust cues_from_rewrite 三处同规则；存量任务51已修复文本
  2. 推理模型 content=null（答案在 reasoning_content）：双端 llm_chat 加 reasoning_content 提取 JSON 兜底
  3. 假成功 `[0]`：双端结构校验（必须对象+hook/body非空）；任务62已重置待重试
- format_api_error 文案带指导（换非推理模型/调大 max_tokens）
- 本地稿 D:\bian\vps\_work_rw\
- **进行中**：评论纳入爆点参考（评论数已在 live_stats，评论文本待拉取注入 prompt）

## 洗稿配套表/接口
- viral_points 爆点库；ai_rewrite_tasks 任务表
- cron 网关 ai_agent_cron_api.php：video_single/video_data 返回 play_count/digg_count/comment_count
- **账号详情编辑补字段**（2026-12-08 完结）：account_detail_admin.php 编辑详情已含 Google 备用码/已用序号+7 资料字段全链路（SELECT/输出/POST 解析/UPDATE/审计/表单/JS 回填）；⚠️ google_backup_codes_used 列 NOT NULL，空值落 '' 别落 NULL；detail 接口带 company_id 隔离，127.0.0.1 测试须 Host 头

## 客户端机制（多数待重编译）
- **爆文库入口**：左上角按钮=启动归属人绑定账号（tiktok_accounts.vps_bind，每 owner 唯一）；服务端 bwbrowser_accounts.php（.bak_20261120_vpsbind）
- **密码同步**：password_sync.rs；密钥=便携 os_crypt_key（Wayfern）/Local State DPAPI；表 bwbrowser_passwords 按账号分槽+history10份+骤减保护；退出上传、启动本地0条才注入
- **书签同步重做**：云端 bwbrowser_bookmarks 按 user_id+account_id 分槽；bookmark_merge.rs GUID 三路合并（base=Bookmarks.bwb_base）；云端骤减腰斩→忽略云端删除；users.php（.bak_20261126_bmmerge）
- **共享 Cookie 池**：bwbrowser_sync.php 5 action；表 browser_shared_cookies 按公司+平台分池；下载 cookie 全败自动领池重跑，连续2败禁用，报 ok=1 复活（自愈）；api_stats「🍪共享Cookie」tab；客户端 shared_cookie.rs
- **登录公告**：users.login_prompt_enabled/text；login-prompt-dialog.tsx
- **视频嗅探扩展**：加载目录 target/debug/extensions/video-sniffer/（改源码须 cp 同步+重开浏览器）；⚠️ canonicalize 的 `\\?\` verbatim 前缀致 Chromium 错误缓存，extension_manager.rs strip_verbatim_prefix 已修，新扩展路径必须无 `\\?\`
- **CDP 授权**：Wayfern CDP 授权=VPS tk/api_auth_wayfern_start.php（非 Donut 官方）；-32000「authorization service temporarily unavailable」=VPS 授权接口问题，先查它
- **Google 会话死循环坑**（2026-12-01）：cookie_health.rs 探测遇 CookieMismatch 曾判 Valid→死会话注入→导出→回传死循环、云端永远存死 Cookie、一键修复救不回；已改判 Expired（需重编译）。sync.php delete_account_cookies 已补删 bwbrowser_full_cookies+history（.bak_20261201_fullckdel）。会话作废诱因=多 IP 出口跳变触发 Google 风控；多 IP 账号掉登录先想到这个。诊断手法：VPS 走 socks5h://127.0.0.1:10810 用快照 Cookie curl youtube.com 看 302 落点

## 网页后台（tk/*.php）
- **附加运营人**（2026-11-14）：tiktok_accounts.co_owner_ids 逗号分隔；member 可见=owner_id=我 OR FIND_IN_SET；account_detail_admin.php detailModal checkbox 多选
- **账号编辑去重规则**（2026-11-30 拍板已部署）：编辑不去重、添加才去重；sync.php update_account_info 预检移除、accounts.php update_account 双查重移除（备份 .bak_20261130_editdup）；#1302/#1416 带@脏值与在用号真冲突，等用户编辑时改
- **report.php 收益**（2026-11-30）：daily_income 唯一键不含 NULL，quick_save 改显式 SELECT+UPDATE/INSERT（备份 .bak_20261130_quickfix）；本地稿 _work_report\
- **Webshell 加固**（2026-11-30 完结）：381 个 .bak/调试脚本隔离 /root/webroot_bak_quarantine_20261130/；nginx 拦 .bak 与 _*.php；遗留 FH/admin.php 硬编码弱口令
- **短信系统全量切库**（2026-12-03 完结）：存储从 sms_data/ 文件日志切到 MySQL——sms_records（status 1正常0屏蔽2软删、sim_info/device/code 写入时提取）+ sms_keyword_rules（黑白名单，公司隔离，白优先→黑→放行，scope_user_id 可指定成员）；sms_api.php 重写（毫秒时间戳修复、SIM行锚点拆元数据、通话/未知用户不入库）；sms.php 规则管理卡片（manager+super）+被屏蔽列表（恢复/彻底删）；phone_code/api_phone_sms/phone_management/sms_delete 全改查库，对外接口格式不变；旧表 sms_records_bak_20261203、sms_data 打包 /root/sms_data_archive_20261203.tar.gz；本地稿 _work_sms\
- **黑白名单单卡化**（2026-12-03）：旧「验证码提取关键字黑名单」卡片已废除，关键词迁入 sms_keyword_rules（黑+仅标记=照常显示但不提取码），site_settings 旧键已清空，有效期控件并入黑白名单卡片；sms_api 提取条件=status=1 且 hit 不以「标:」开头
- **PHP 元数据解析坑**：SmsForwarder 内容尾部元数据（SIM→SubId→时间→设备）要用 SIM 行做锚点一次截断，尾部逐行状态机剥离会因设备行在最尾而失效
- **员工简历+OCR**（2026-12-05 完结）：users.php 每用户「📄 简历」弹窗（JS 注入 ops-dd，uid 从 ?edit= 链接解析）；user_resume.php get/file/upload/ocr/del_file，存 /www/resume_storage（webroot 外）；OCR 走 magpie 网关视觉模型（ai_rewrite_config rewrite_llm_* + ai_key_decrypt），GD 压图1600px，输出 {fields,fulltext} JSON；PDF 仅存档不 OCR（无 Imagick）；user_resumes 表 uk_user
- **弱密码强制改密**（2026-12-07 完结）：config.php is_weak_password()（<6位/纯数字/黑名单35项/重复字符结尾）+ check_auth() 全局拦截（session 标记→GET 跳 profile.php?force_pwd=1，放行 profile/logout/AJAX/POST）+ login.php completeLogin() 检测（plain_password 优先，空则 bcrypt 字典兜底）+ profile.php 警告条/弱新密码拒绝/成功清标记；备份 .bak_20261206_weakpwd
- **远程本地API开关**（2026-12-07 服务端完结，2026-12-09 token 链路修复完结；客户端待重编译）：users.remote_api_enabled 列+me 下发+toggle 白名单+用户列表徽章「远程API」点按切换（备份 /root/tk_bak_20261207/）；客户端 me 5分钟轮询对账（lib.rs）→ apply_remote_api_directive（api_server.rs）起停本地 API；⚠️ 绕开 save_app_settings（它关闭时删 token，重开会换 token）；远程指令赢本地设置页；供 WorkBuddy 定时任务操控指纹浏览器（REST 10108+api_token，agent perceive/type/click 全套，extract 需浏览器152）
- **远程下发 token 修复**（2026-12-09 完结）：user15(company_id=0) 走 ensure_company_api_token(0) 每次下发不落库随机 token → 修法：组57「超管」开 remote_api_enabled=1+专属组 token 9a321f91bda09289d6a255d7ee540951186d927c9b2bbb32；ensure_company_api_token 加 company_id<=0 return null 防御（users.php 备份 /root/tk_bak_20261208_users_remote_token/）；本地 api_token.dat 是 vault 密封格式（DBAPI magic+AES-256-GCM+Argon2id(vault.key,salt) 19456/2/1），Python 复刻 seal 直接对齐 token 免重编译（工具 D:\bian\Temp\vault_seal_test.py，备份 .bak_20261209）；⚠️ **这台客户端登录组2经理账号，轮询对齐回组2 token 03f433（稳定），WorkBuddy 配置保持 03f433**；轮询对账已实测生效（app 设置页点关本地 API 会被 5 分钟内自动拉起，远程指令赢本地设置页，真想关走服务器端「远程API」徽章）；users.php API 鉴权走 username+password/40位hex持久 token（bwbrowser_auth_tokens），伪造会话无效

## 遗留待办
- 客户端 Rust 重编译（用户自行）：ai_rewrite 三层修复 + 密码/书签/Cookie 同步 + 爆文库绑定 + 前端弹窗 + 绑定邮箱字段 + 远程本地API开关轮询（2026-12-07）+ adsense 历史值下拉（2026-12-08）
- 前端待清理诊断代码：qrDebug/浮层/版本探针
- 账号 #1302/#1416 脏值清洗

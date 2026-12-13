# 25 多用户网页端部署与运维手册

本手册面向把 OshiCal 的网页端（`/api/web/v1` + `dist-web/`）部署到公网的操作者。
设计来源：`docs/23-multiuser-web-platform-plan.md`；施工契约：`docs/24-web-implementation-contract.md`。

> 一句话原则：**数据库 + 主密钥（`OSHICAL_SECRETS_KEY`）是一对**。换掉主密钥，所有会话立即失效、审计链校验全部失败；换掉数据库，所有人重新注册。

---

## 1. 构建

网页端是**独立入口**，与桌面端产物互不影响：

```bash
npm ci
npx tsc -b --pretty false          # 类型检查（桌面端 + 网页端一起）
npm run build:webapp               # 输出 dist-web/（入口 web.html）
cargo build --release -p oshical-server
```

- `npm run build:web` 仍然只构建桌面端的 `dist/`；
- 网页端产物目录是 `dist-web/`，由 `OSHICAL_WEB_DIR=./dist-web` 指向；
- CI 里两条构建都已接上（`.github/workflows/ci.yml` 的 *Web app production build*）。

---

## 2. 最小可用配置

```bash
# ---- 监听与数据 ----
OSHICAL_BIND=0.0.0.0:8787
OSHICAL_DB_PATH=/var/lib/oshical/oshical.db
OSHICAL_WEB_DIR=/srv/oshical/dist-web

# ---- 站点身份（决定 Cookie 属性）----
# 生产必须是 https，且浏览器访问的域名与它完全一致（同源策略 + __Host- Cookie）
OSHICAL_PUBLIC_ORIGIN=https://oshi.example.com

# ---- 密钥（一次性生成，写进 secret 管理）----
OSHICAL_SECRETS_KEY=<64 位以上随机串：密钥派生与加密的主密钥>
OSHICAL_AUTH_PEPPER=<可留空，默认由主密钥派生>

# ---- 账号体系 ----
OSHICAL_REGISTRATION_ENABLED=true
OSHICAL_SESSION_TTL_HOURS=720          # 30 天
OSHICAL_EMAIL_DAILY_LIMIT=40

# ---- 首个管理员（创建成功后立刻从环境里删掉）----
OSHICAL_ADMIN_SETUP_TOKEN=<次性随机串>

# ---- 旧桌面端 API ----
OSHICAL_LEGACY_API_ENABLED=false        # 默认 false：旧 /api/* 全部 404

# ---- 人机校验（Cloudflare Turnstile）----
OSHICAL_CAPTCHA_PROVIDER=turnstile
OSHICAL_CAPTCHA_SITE_KEY=<公开 site key，会下发给前端>
OSHICAL_CAPTCHA_SECRET=<服务端 secret，绝不下发>

# ---- 事务邮件（Resend）----
OSHICAL_EMAIL_PROVIDER=resend
OSHICAL_RESEND_API_KEY=re_xxx
OSHICAL_EMAIL_FROM_NAME=OshiCal
OSHICAL_EMAIL_FROM_ADDRESS=no-reply@oshi.example.com
```

生成随机串：

```bash
openssl rand -base64 48 | tr -d '\n'; echo
```

**非回环启动会做硬校验**：`OSHICAL_PUBLIC_ORIGIN` 不是 `https://` 直接拒绝启动；启用验证码但没有 secret、启用邮件但没有 API key 同样拒绝启动。校验失败不会「静默降级」。

---

## 3. 反向代理

Cookie 走 `__Host-oshical_sid`，要求 HTTPS、`Path=/`、无 `Domain`；因此**必须**由前置 HTTPS 终止。

Caddy（自动证书）：

```caddyfile
oshi.example.com {
    encode zstd gzip
    reverse_proxy 127.0.0.1:8787 {
        header_up X-Forwarded-For {remote_host}
        header_up X-Forwarded-Proto {scheme}
    }
}
```

Nginx：

```nginx
server {
    listen 443 ssl http2;
    server_name oshi.example.com;

    client_max_body_size 16m;

    location / {
        proxy_pass http://127.0.0.1:8787;
        proxy_http_version 1.1;
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
        # WebSocket（/api/web/v1/ws）需要升级头
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection $connection_upgrade;
        proxy_read_timeout 3600s;
    }
}

map $http_upgrade $connection_upgrade {
    default upgrade;
    ''      close;
}
```

> 反代若改写了 `Host` 或去掉了 `X-Forwarded-Proto`，同源校验（Origin/Referer 对比）会开始拒绝写请求 —— 这是**预期**行为，不要靠放宽校验来「修好」它。

---

## 4. 首次启动与首个管理员

1. 启动服务，`GET /api/web/v1/setup/status` 应返回 `{"setupOpen":true,"adminExists":false}`；
2. 浏览器打开 `https://oshi.example.com/`（`dist-web` 的 `index.html`），进入「初始化管理员」页；
3. 填入 `OSHICAL_ADMIN_SETUP_TOKEN` 的值、邮箱、显示名、口令（12–128 字符，Argon2id 加盐）；
4. 成功后：
   - 该用户 `role=admin`、`status=active`；
   - `setup_closed=1` 写入 `web_settings`，`/setup` **永久关闭**（重启也不会重新打开）；
   - 审计写入 `admin.setup`；
5. **立刻从环境变量里删除 `OSHICAL_ADMIN_SETUP_TOKEN` 并重启**。

全部管理员都不可用时，唯一恢复路径是本机 CLI（见 §8），不做网页后门。

---

## 5. 账号与权限模型速查

| 概念 | 落地 | 说明 |
| --- | --- | --- |
| 全局角色 | `web_users.role` = `user` / `admin` | 只有两种；没有「维护员角色」 |
| 主播维护权 | `streamer_managers(user_id, streamer_id, active=1)` | 单主播授权；管理员天然可维护全部 |
| 订阅 | `user_streamers(user_id, streamer_id)` | 只影响目录可见性与偏好，不影响日程归属 |
| 主播目录状态 | `streamer_catalog.catalog_status` | `draft` 仅管理员可见；`listed` 可订阅；`unlisted` 可见但停止新订阅、停止采集；`archived` 对普通用户隐藏 |
| 申请 | `streamer_applications.status` | `pending` / `need_info` / `approved` / `rejected` / `cancelled` |

审核通过是**一个事务**：上架目录 → 授予申请人该主播维护权 → 写入默认订阅 → 更新申请状态 → 站内通知 → 变更日志 → 审计 → 提升 `permission_version`。任何一步失败整体回滚。

---

## 6. 审计链

- 每条审计事件写入时计算 `event_hash = HMAC-SHA256(key, prev_hash ‖ "\n" ‖ canonical)`，`chain_seq` 单调递增；
- `audit_events` 上有触发器，**UPDATE / DELETE 一律 ABORT**；
- 管理端「校验审计链」按钮 → `GET /api/web/v1/admin/audit/verify?fromSeq=1`；
- 每日检查点：`POST /api/web/v1/admin/audit/checkpoints`，把 `(chain_seq, event_hash, 签名)` 落到 `audit_checkpoints`；建议用 cron 每天跑一次并把结果**导出到只写存储**（对象存储的 WORM 桶 / 另一台机器），因为本机的库最终会被攻击者控制；
- 留存：热库 180 天；更早的数据用 `VACUUM INTO` 导出归档后删除（**只能离线做**，不要在服务运行时 `DELETE`）。

密钥轮换：`OSHICAL_AUDIT_KEY_ID` 是给外部看的标识，轮换时必须保留旧密钥以校验历史区间，否则旧链全部校验失败。v1 只支持「单密钥 + 标识」，多密钥校验留待后续版本。

---

## 7. 备份与恢复

```bash
# 在线一致性备份（SQLite 推荐用法，不会拿到半写状态）
sqlite3 /var/lib/oshical/oshical.db "VACUUM INTO '/backup/oshical-$(date +%F).db'"

# 恢复
systemctl stop oshical
cp /backup/oshical-2026-01-01.db /var/lib/oshical/oshical.db
systemctl start oshical
```

必须一起备份的还有：`OSHICAL_SECRETS_KEY`（否则备份里的加密 AI 凭据解不开）、`.env` 文件本身。

会话表（`user_sessions`）、验证码表（`auth_codes`）、幂等回执（`web_mutation_receipts`）、变更流（`web_changes`）都是可重建/可过期的数据，恢复时可以接受丢失一天的窗口。

---

## 8. 本机管理员恢复（全部管理员失效时）

计划中的 CLI 形态（见 `docs/23` §10.4）：在**服务器本机**执行，签发一次性短效令牌，写审计 `admin.recover`，并撤销该管理员的所有旧会话。

```bash
# 仅本机可执行：通过 unix socket / 本机回环 + 进程内校验
oshical-server admin recover --email admin@example.com --ttl 15m
```

安全约束（实现时必须逐条满足）：

1. 只接受本机回环连接，或直接作为 CLI 子命令（不经过 HTTP 端口）；
2. 令牌一次性、短效（≤15 分钟）、库里只存哈希；
3. 恢复动作写审计，包含操作者标识（本机用户名）与目标账号；
4. 恢复后强制撤销该账号全部会话，并要求下次登录立即改口令。

---

## 9. 迁移自旧单用户版本

旧版本是「一个 `OSHICAL_API_TOKEN` 管全部数据」。迁移顺序：

1. 备份旧库；
2. 用新版二进制启动一次（会自动建 `web_*` 表，旧表不动）；
3. 走 §4 创建首个管理员；
4. 管理端「主播目录」把旧 `streamers` 里需要公开的主播逐个上架（`draft → listed`）；
5. 需要保留访问能力的旧客户端：临时把 `OSHICAL_LEGACY_API_ENABLED=true`，并保留 `OSHICAL_API_TOKEN`；
6. 所有真实用户迁移到网页端后，把 `OSHICAL_LEGACY_API_ENABLED` 改回 `false` 并删除 `OSHICAL_API_TOKEN`，旧 `/api/*` 从此返回 404。

> 旧 `/api/*` 关闭后，桌面端（Tauri）连接同一台服务器会失效 —— 这是设计要求：网页端部署的意义就是**不再存在一把能读全库的全局令牌**。

---

## 10. 排障清单

| 现象 | 原因 | 处理 |
| --- | --- | --- |
| 登录成功但下一次请求 401 | Cookie 没被浏览器接受 | 检查是否 HTTPS、`OSHICAL_PUBLIC_ORIGIN` 与访问域名是否**完全一致**、反代是否改写 `Host` |
| 写请求 403 `CSRF_INVALID` | 前端没带 `X-CSRF-Token`，或刷新后令牌丢失 | 前端在 `GET /auth/me` 的响应头 `X-CSRF-Token` 里刷新令牌 |
| 写请求 403 `ORIGIN_INVALID` | Origin/Referer 与站点不同源 | 检查反代与前端域名；不要放宽校验 |
| 启动即失败 | `validate()` 拒绝 | 读错误信息：多半是 https 或 CAPTCHA/RESEND 配置缺失 |
| 验证码 503 `CAPTCHA_UNAVAILABLE` | Turnstile 不可达 | 检查出网；**不会**静默放行 |
| 邮件发不出 | Resend key/域名未验证 | 先在 Resend 验证发信域名，配好 SPF/DKIM/DMARC |
| 审计校验失败 | 密钥换了 / 被人改过库 | 先确认 `OSHICAL_SECRETS_KEY` 没变；变了就说明历史区间不可校验，这本身就是事故信号 |
| WebSocket 5 秒内被 4401 断开 | 会话被撤销或账号被禁用 | 预期行为；前端应跳登录页 |

---

## 11. 上线前检查表

- [ ] `OSHICAL_PUBLIC_ORIGIN` 是 https 且与访问域名一致
- [ ] `OSHICAL_SECRETS_KEY` 已写入 secret 管理，且**与备份一同保管**
- [ ] 首个管理员已创建，`OSHICAL_ADMIN_SETUP_TOKEN` 已从环境移除
- [ ] Turnstile 的 site key / secret 分别落在前端与服务端
- [ ] Resend 发信域名已验证，SPF/DKIM/DMARC 通过
- [ ] `OSHICAL_LEGACY_API_ENABLED=false` 且 `OSHICAL_API_TOKEN` 已删除
- [ ] 审计检查点 cron 已配置，导出目标在另一台机器/只写存储
- [ ] 备份任务已跑通一次恢复演练
- [ ] `GET /api/web/v1/auth-config` 返回的 `captchaProvider` 与预期一致

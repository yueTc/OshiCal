# 推历 OshiCal 服务端 0.4.4 正式版

## 相比 0.4.3

- 新增多用户网页端平台：服务端提供 `/api/web/v1` 接口并托管 `dist-web/` 网页端，覆盖账号注册 / 登录 / 找回密码、管理员与普通用户权限、主播目录与按用户隔离的订阅、申请不在目录中的主播并由管理员审核授权、日程维护授权与审计、AI 密钥管理、公告板与意见反馈、站内通知。
- 旧版单用户接口（`/api/*`）默认关闭，网页端与新的部署使用 `/api/web/v1`；需要兼容旧客户端时可临时开启旧接口。
- 修复同一条 B 站动态被重复解析、重复生成日程卡片的问题：按动态正文、预约卡与图片内容计算内容指纹并缓存解析结果，内容未变化不再重复请求模型；失败按退避节奏重试。该机制与桌面端一致。
- 已启用全局和对应主播数据采集的 B 站房间，下播后继续监听付费礼物、醒目留言和大航海推送；离线流水按事件时间计入日、周、月、年汇总，直播场次收入仍按开播时间归入对应周期。
- 开播状态轮询默认每 20 秒一次；开播、下播共用一条弹幕连接，每 30 秒发送心跳；离线时仅在有待保存流水时写库。
- 保留 `0.4.3` 已修复的预约实际开播时间处理，以及收入统计、排行榜与更新代理能力。

## 兼容性与升级要求

- 本次为较大版本：服务启动时自动迁移多用户网页端所需数据表，并自动添加离线收入明细表，现有数据沿用。升级前请备份 SQLite 数据库、主密钥（`OSHICAL_SECRETS_KEY` 及其文件）、`.env` 与更新代理配置；直接复制数据库文件前应先正常停服。
- 网页端新增环境变量（见 `.env.example`）：`OSHICAL_PUBLIC_ORIGIN`、`OSHICAL_EXTRA_ORIGINS`、`OSHICAL_REGISTRATION_ENABLED`、`OSHICAL_SESSION_TTL_HOURS`、`OSHICAL_EMAIL_DAILY_LIMIT`、`OSHICAL_LEGACY_API_ENABLED`、`OSHICAL_ADMIN_SETUP_TOKEN`、`OSHICAL_AUDIT_KEY_ID`、`OSHICAL_AUDIT_CHECKPOINT_PATH`、`OSHICAL_CAPTCHA_*`、`OSHICAL_EMAIL_*` / `OSHICAL_RESEND_*`，以及静态资源目录 `OSHICAL_WEB_DIR`。
- 重要：数据库与主密钥是一对，更换主密钥会让所有网页会话立即失效、审计校验全部失败；换数据库则所有人需重新注册。
- 首次部署网页端需设置 `OSHICAL_PUBLIC_ORIGIN` 与一次性 `OSHICAL_ADMIN_SETUP_TOKEN` 完成管理员初始化；首个管理员创建成功后 `/setup` 永久关闭。
- 离线流水取决于 B 站实时推送，历史流水和断线期间的消息无法补录。

## 下载、升级与回退

- 正式版标签为 `server-v0.4.4`。容器镜像发布到 `ghcr.io/yuetc/oshical-server:0.4.4` 与 `latest`，并更新正式版 `server-latest` 签名清单。
- 独立部署可下载 Linux x86_64 `oshical-server-0.4.4-linux-x86_64.tar.gz` 或 Windows x86_64 `oshical-server-0.4.4-windows-x86_64.zip`，并使用随附的 SHA-256 文件校验。
- 如需回退，请先备份升级后的数据与主密钥，再固定回 `0.4.3` 镜像或运行包。

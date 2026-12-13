# OshiCal 多用户网页端设计与实施方案

> 状态：v1 设计基线已确认，可进入 Wave 1；生产配置与构建验证待外部环境提供  
> 更新日期：2026-12-06  
> 适用范围：OshiCal 网页端多用户平台  
> 实施约束：当前工作区只做源码编辑、静态分析和文档修改，禁止在本机执行构建、测试或产生构建产物

---

## 1. 文档目的

本文把“管理员与普通用户网页端”的需求整理为可实施方案，覆盖：

- 用户账号、注册、登录、找回密码
- 管理员与普通用户的权限边界
- 主播目录、用户订阅和数据隔离
- 用户申请不在目录中的主播，管理员审核通过后授予该主播日程维护权
- 管理员对日程的修改、主播维护授权和审计
- AI 密钥管理
- 公告板与意见反馈
- 数据库迁移、接口、前端页面、安全、验证和发布计划

本文是实施前基线。若后续需求变化，应更新本文并记录决策。

---

## 2. 背景与现状

当前 OshiCal 是面向单用户的服务端架构，与多用户网页端存在结构性差异。

### 2.1 现有代码事实

- 服务端使用全局 `OSHICAL_API_TOKEN` 作为 Bearer 鉴权：
  - `D:\work\guanrenchi\server\src\api.rs:46`
  - `D:\work\guanrenchi\server\src\api.rs:161`
  - `D:\work\guanrenchi\server\src\api.rs:281`
- `streamers` 是全局表：
  - `D:\work\guanrenchi\crates\core\src\store.rs:60`
- `schedules` 是全局表，没有用户归属：
  - `D:\work\guanrenchi\crates\core\src\store.rs:211`
- 前端已有 Token 登录门：
  - `D:\work\guanrenchi\src\App.tsx:3121`
- 当前产品定位是单用户服务器，不开放多用户注册。

### 2.2 结论

多用户网页端不能只增加前端登录页，必须增加：

- 服务端身份认证
- 服务端 RBAC（基于角色的权限控制）
- 面向资源对象的权限检查
- 用户订阅与偏好隔离
- 主播目录与上架状态
- 单主播维授权
- 追加式审计日志
- WebSocket 事件按用户权限过滤

否则用户可以通过修改 `streamerId`、`scheduleId`、`applicationId` 等请求参数越权访问或修改其他用户的数据。

---

## 3. 项目启动信息

- **项目名称**：OshiCal 多用户网页端
- **项目类型**：自托管 Web 应用、后台管理、账号与权限系统
- **业务目标**：让管理员统一维护主播目录和 AI 能力，让普通用户拥有隔离的订阅体验，并允许用户提名主播、经管理员审核后维护指定主播日程。
- **技术栈**：Rust、Axum、SQLite、React、TypeScript、Vite；继续复用现有 OshiCal core 业务能力。
- **默认循环轮次**：3
- **安全最大轮次**：6
- **每轮最大改动点数**：3
- **角色配置**：主控 + 架构师 + 程序员 + 测试员

### 3.1 终极功能定义

管理员可以建立主播目录并授予或撤销单主播日程维护权；普通用户通过邮箱验证注册后只能看到自己订阅的主播日程；被授权用户只能维护指定主播；每一次日程变更都能追溯到具体维护者。

### 3.2 In scope

- 管理员和普通用户账号体系
- 邮箱验证码注册
- 人机验证
- 密码登录、找回密码、修改密码
- 管理员用户管理
- 管理员主播目录管理
- 用户订阅管理员上架的主播
- 用户申请不在目录中的主播
- 管理员审核申请
- 审核通过后创建/启用主播、授予申请人日程维护权
- 管理员授予和撤销任意用户的主播日程维护权
- 普通用户按订阅查看日程
- 被授权用户修改指定主播的日程和周规则
- 管理员修改所有日程
- 日程维护审计和管理员维护工作台
- AI 密钥管理
- 公告板
- 意见反馈与管理端回复
- WebSocket 事件按用户权限过滤
- 数据库迁移、备份和回滚方案

### 3.3 Out of scope

- 桌面端多用户账号迁移；网页端 v1 优先
- 付费订阅、结算、发票
- 即时聊天
- 用户上传附件或图片证明；v1 只提交文本理由和 B 站链接
- 每个用户各自维护一份独立的主播日程副本
- 多实例部署和分布式任务队列
- 对 AI 调用进行计费或按用户扣费
- 原生 Android/iOS 账号体系

---

## 4. 默认产品口径

### 4.1 主播日程共享，用户数据隔离

采用以下模型：

- 同一主播在系统中只有一份主播资料和一份日程内容。
- 管理员或被授权的主播维护员修改共享日程。
- 普通用户只隔离：订阅关系、通知偏好、个人信息、反馈、会话和个人设置。
- 用户只能查看自己订阅的主播日程。
- 被授权维护员可以查看和维护其被授权的主播，即使没有订阅该主播。
- 后台抓取和 AI 解析按主播全局执行一次，不按用户重复执行。
- Bilibili 登录账号是平台级系统集成：管理员统一使用一个小号登录，所有抓取任务共享该账号；普通用户不绑定自己的 B 站账号。

### 4.2 维护员不是独立账号角色

“主播维护员”是普通用户加上：

```text
streamer_managers(user_id, streamer_id, active=true)
```

该授权只作用于指定主播，不是全局管理员角色。

### 4.3 用户申请主播后自动授权

默认流程为：

```text
用户提交申请
  -> 管理员审核
  -> 审核通过
  -> 主播进入/启用目录
  -> 自动授予申请人该主播的日程维护权
  -> 默认自动订阅该主播
  -> 写入审计日志
```

上述动作必须在同一个数据库事务中完成。

### 4.4 账号级设备与同步隔离

Web 端不能沿用当前“一个浏览器一个全局设备 ID、一个全局同步游标”的模型。必须采用账号作用域：

```text
用户 + 服务端地址 + 浏览器安装
  -> 独立设备身份
  -> 独立同步游标
  -> 独立本地缓存命名空间
```

强制规则：

- 设备记录由服务端绑定用户，唯一键至少为 `(user_id, device_id)`；不能仅凭客户端提交的 `deviceId` 查找或更新设备。
- 浏览器本地缓存键必须包含服务端地址、用户 ID 和同步流 ID；不得让不同账号共享同一游标、公告已读状态、反馈草稿或个人设置。
- 用户退出、会话失效或切换账号时，前端必须断开 WebSocket、清空内存中的用户数据，并清理或隔离当前账号的本地缓存。
- 用户 B 首次在该浏览器登录时，必须从 B 自己的订阅和维护范围执行 bootstrap，不能继承用户 A 的设备 ID、ACK 或游标。
- 用户新增/取消订阅、被授予/撤销主播维护权、主播上架/下架或同步流身份变化时，必须使相关同步上下文失效并重新 bootstrap，不能跳过权限变化期间的数据。
- 服务端设备列表、同步接口和 WebSocket 必须从 HttpOnly 会话解析当前用户，再按用户和设备作用域过滤；不接受前端自行声明用户身份。
- 管理员共享的 Bilibili Cookie 不属于用户设备身份，不得下发到浏览器，也不得写入用户级缓存。

### 4.5 PWA 与离线缓存边界

v1 推荐保留 PWA 安装能力，但不承诺“登录后的业务数据可离线使用”。离线能力只覆盖应用壳和静态资源，受保护数据仍以在线会话和服务端授权为准。

强制规则：

- Service Worker 不得缓存 `/api/*` 响应、WebSocket 帧、登录跳转或包含用户数据的动态 HTML。
- IndexedDB 只能作为性能缓存，不能成为权限判断依据。缓存键必须包含服务端地址、用户 ID 和同步流 ID。
- 可缓存的业务字段限定为日程展示字段、已订阅主播摘要和已发布公告；邮箱、会话、CSRF、反馈正文、维护审计详情、AI/Bilibili 凭证等敏感数据不得进入持久缓存。
- 页面启动时，只有当前会话有效且服务端刚确认过用户状态和权限版本，才允许展示缓存；离线时显示“需要联网验证”，不得回退展示过期的受保护内容。
- 用户退出或切换账号时，必须清理当前账号作用域的 IndexedDB、localStorage 和 CacheStorage，并中止同步与 WebSocket。
- 账号被禁用、会话被撤销、主播下架或维护授权被撤销后，服务端通过权限版本或同步流身份使缓存失效；客户端下次联网时必须强制 bootstrap。
- 若后续确实需要离线查看，作为独立功能重新评审，默认只允许用户主动开启、设置短 TTL，并明确“设备丢失或账号撤销后无法远程清除浏览器本地副本”的风险。

### 4.6 v1 强制同源部署

v1 生产环境必须把网页、API 和 WebSocket 放在同一个源下：

```text
https://cal.example.com/          -> 前端静态资源
https://cal.example.com/api/      -> Axum Web API
https://cal.example.com/ws/       -> Axum WebSocket
```

强制规则：

- 生产环境的网页、`/api/web/v1` 和 WebSocket 必须使用相同的协议、域名和端口。
- 前端只使用相对 API 地址，不在 v1 暴露可配置的跨域 API 基础地址。
- 开发环境可以通过 Vite 代理连接本机 Axum，但生产构建不得依赖跨域代理。
- 会话 Cookie 使用 `HttpOnly`、`Secure`、`SameSite=Lax`；所有修改类请求校验 CSRF，并检查可信 `Origin` 或 `Sec-Fetch-Site`。
- 不启用带凭据的通配 CORS；反向代理必须正确传递 `Host`、`X-Forwarded-Proto` 和 WebSocket Upgrade。
- 后续若需要前后端分离域名，必须单独做安全评审和 ADR，不得在 v1 中期临时放宽 CORS 或 `SameSite`。

### 4.7 离线写入的幂等键与审计身份

所有由用户或维护员发起的日程写入，必须同时具备幂等和可追溯能力：

- `mutationId` 由客户端在提交前生成并持久化，格式为 UUIDv7、ULID 或等价的不可预测唯一值，长度 26 到 128 个字符。
- 服务端从 HttpOnly 会话解析 `user_id`，不信任客户端提交的用户 ID；设备 ID 必须属于当前用户。
- 幂等唯一键使用 `(user_id, mutation_id)`。收到重复请求时，只有同一用户、同一设备且请求内容指纹一致才返回原结果；不同用户、不同设备或不同内容复用同一 `mutationId` 时返回冲突。
- 权限检查、日程 revision 检查、幂等回执查询、写入、审计事件和同步事件必须在同一个 `BEGIN IMMEDIATE` 事务中完成，避免 TOCTOU。
- 每次用户发起的日程变更至少记录 `actor_user_id`、`actor_device_id`、`mutation_id`、变更前后内容、request_id、时间和服务端解析出的角色。
- 系统抓取或管理员后台任务可以使用系统 actor，但只要是人工操作，审计必须能落到具体用户；不能只记录一个可被客户端伪造的 device ID。
- 幂等回执只允许当前用户读取；不能用它探测其他用户是否提交过某个 mutation。

### 4.8 首次管理员与灾难恢复

首个管理员和全部管理员失效时，必须区分“正常初始化”和“灾难恢复”：

- 首次启动不设置默认密码。
- 只有在系统中没有任何有效管理员、且一次性 setup 令牌有效时，才开放 `/setup`。
- 首次管理员创建成功后，setup 路由永久关闭；即使环境变量仍然存在，也不能再次创建管理员。
- 不允许公网提供“无验证恢复管理员”接口。全部管理员失效、忘记密码或数据库恢复后，只能通过服务器本机 CLI 生成一次性恢复令牌或重置管理员。
- 恢复令牌必须短有效期、单次使用、只存哈希，不进入日志；恢复操作需要写入追加式审计。
- 恢复后强制撤销目标管理员的旧会话，要求重新登录并修改密码。
- 管理员不能删除或禁用自己，也不能通过任何管理接口把有效管理员数量降为 0。
- `/setup`、`/auth/*`、恢复 CLI 和健康检查必须分别可用；系统无有效管理员时，健康检查返回明确告警，而不是静默开放公网恢复入口。

### 4.9 旧 API 与 Web 权限边界

v1 Web 生产环境只接受新的会话认证和 `/api/web/v1/*` 资源授权：

- `OSHICAL_LEGACY_API_ENABLED` 默认必须为 `false`；关闭时旧 `/api/*` 路由返回 404，而不是回退到其他鉴权方式。
- 旧 `OSHICAL_API_TOKEN` 只用于明确的桌面端兼容场景，不能创建 Web 会话、不能映射为管理员，也不能绕过主播订阅和维护授权。
- 需要保留桌面端兼容时，应使用单独的监听端口或独立部署配置，并限制在本机回环地址；不得把旧 API 暴露到公网。
- Web API 不从 `Authorization: Bearer` 回退到全局 Token；用户身份只从 HttpOnly 会话解析，修改请求再校验 CSRF。
- 旧 API 的 CORS 白名单不得被 Web 生产入口复用。
- 启动时如果检测到旧 API 开启，必须写高等级告警；如果绑定非回环地址且允许旧 API，应拒绝启动或要求显式危险开关。

### 4.10 同一主播允许多个维护员

v1 允许一个主播同时有多个有效维护员，但所有人维护的是同一份共享日程：

- `streamer_managers` 对 `(streamer_id, user_id, active=1)` 建唯一约束；撤销后保留历史记录，可以重新授权。
- 审核多个申请人时，管理员可以只批准一个，也可以批准多个；每个被批准用户都获得独立授权。
- 同一主播的并发修改必须携带 `baseRevision` 或 `baseUpdatedAt`，服务端使用乐观锁；冲突返回 409，不采用最后写入覆盖。
- 维护员的权限在每次写入事务内重新检查，不能依赖登录时的权限快照。
- 撤销某个维护员后，其离线队列中的写入必须在提交时被拒绝，不能因为本地已排队就获得权限。
- 管理员可以查看某主播的全部有效/历史维护员、最近维护记录和具体变更内容；普通用户不默认看到其他维护员个人信息。
- 重复批准同一申请、重复授权同一用户必须幂等，不产生重复有效授权或重复审计事件。

### 4.11 主播下架与归档边界

主播目录至少区分 `listed`、`unlisted`、`archived` 三种状态：

- `listed`：普通用户可订阅，允许刷新和直播数据采集。
- `unlisted`：禁止新订阅，停止自动刷新和直播数据采集；已有订阅用户保留只读历史日程，页面明确标记“主播已下架/不可刷新”，用户可以自行取消订阅。
- `archived`：从普通用户目录和日程入口隐藏，仅管理员和审计保留期任务可访问；不自动物理删除日程，管理员必须通过单独的归档/清除操作处理数据。
- 下架或归档后，普通维护员的写权限立即暂停；管理员仍可查看和维护，或将主播重新上架。
- 重新上架不会自动恢复已经撤销的维护授权；只保留仍然有效的授权。
- 主播状态变化必须写入审计，并使相关用户同步上下文失效。
- 下架不是删除，不能用它作为物理删除或绕过审计的手段。

### 4.12 审核通过后的默认订阅

审核通过时，应保证申请人与该主播之间存在订阅关系：

- 若尚无 `user_streamers` 记录，创建一条默认订阅，默认开启日程展示。
- 若已有订阅记录，保留用户自己的通知和展示偏好，不覆盖为默认值。
- 订阅创建/确认与主播上架、维护授权、申请状态更新、审计写入必须在同一事务中完成。
- 自动订阅是用户体验行为，不授予维护权；维护权仍只由 `streamer_managers` 决定。
- 用户可以之后自行取消订阅，取消订阅不影响其维护权。
- 重复审核或请求重试必须幂等，不能产生重复订阅或重复审计事件。

### 4.13 海外用户优先的验证码与邮件

主要用户为海外或全球用户时，v1 默认使用 Cloudflare Turnstile 和国际邮件服务：

- Turnstile 的 site key 可以出现在前端；secret 必须只保存在服务端，由服务端验证 token，并校验 action、hostname 和一次性使用。
- 人机验证必须在服务端执行；不能只依赖前端显示验证码组件。
- 验证码服务不可用时返回明确的 503，不允许静默跳过验证；注册、找回密码和登录仍要叠加 IP、邮箱、账号维度限流。
- 邮件发送通过 `EmailSender` 抽象，默认 Resend HTTP API；SMTP 和 SES 作为可替换实现，业务代码不直接依赖厂商 SDK。
- 发信必须使用自定义域名并配置 SPF、DKIM、DMARC；生产环境监控退信、投诉和发送失败率。
- 验证码、密码重置和敏感通知只发送短效一次性链接或令牌；令牌只存哈希，不把密码、会话或密钥放进邮件。
- 邮件模板至少支持 zh-CN 和 en；v1 只为账号安全类消息发送邮件，公告、反馈回复、审核进度和主播动态默认只做站内通知。
- 厂商密钥、SMTP 密码和邮件正文敏感字段不得进入日志、前端包或错误消息。

### 4.14 用户禁用、注销与数据保留

账号状态必须区分 `active`、`disabled`、`deleted`，并明确生命周期：

- 禁用：立即撤销全部未过期会话并拒绝新登录，但保留订阅、维护授权、反馈和审计数据，管理员可恢复。
- 注销：采用软删除。先撤销会话，再将所有有效维护授权置为无效、移除有效订阅、取消未完成申请；保留必要反馈和审计关联，并将个人资料匿名化。
- 删除流程不得物理删除审计记录；审计记录只允许按保留期归档。
- 用户表保留 tombstone 用户 ID，以便历史审计、反馈和操作记录仍可外键关联。
- 邮箱和个人资料在保留期届满后清除原始值；保留不可逆的风险控制摘要，不允许通过已删除账号重新登录。
- 管理员不能删除或禁用最后一个有效管理员，也不能删除或禁用自己。
- 反馈正文、反馈回复和审计详情仅管理员可见；匿名化不能破坏管理员处理历史工单所需的关联。
- 账号恢复必须由管理员执行，并重新验证邮箱或发送一次性恢复链接。

### 4.15 维护员的可见范围

单主播维护权只授予日程维护能力，不等于主播级管理员：

- 维护员可以查看被授权主播的公开资料、共享日程、自己的授权状态和自己的维护记录。
- 维护员不能查看该主播的订阅用户名单、用户通知偏好、其他用户个人信息或其他用户反馈。
- 维护员不能查看其他维护员的个人资料；可以看到必要的协作提示，但不得获得账号信息。
- 订阅者统计只能以不可反查个人的聚合形式展示给维护员，是否开放由管理员配置。
- 管理员可以查看订阅关系和用户偏好，但敏感读取应记录管理员访问审计。
- API、同步事件和 WebSocket 都必须执行同样的可见范围过滤，不能只隐藏前端入口。

### 4.16 Bilibili 凭证轮换与登出

Bilibili 凭证是平台级敏感配置，必须按不可变版本管理，不能让管理员登录、轮换或登出与运行中的采集任务产生竞态。

- 只有管理员可以发起 Bilibili 登录、凭证轮换和登出；普通用户与主播维护员无权访问凭证接口或查看凭证状态详情。
- 登录采用服务端生成二维码的流程；浏览器只获得一次性登录会话 ID 和二维码 URL，`qrcode_key` 只保存在服务端内存，成功后 Cookie 不得返回浏览器。
- 每次成功登录或更换 Bilibili 小号都生成单调递增的 `credential_revision`。平台只把当前版本视为有效，立即停止接受旧版本用于新请求、续期或重连。
- 凭证密文使用独立加密上下文保存；Cookie、二维码登录密钥、直播 token 不得出现在日志、审计详情、WebSocket、前端缓存或 API 响应中。
- 运行中的直播或弹幕采集任务必须绑定启动时的 `credential_revision`。检测到版本变化后，不得继续使用旧 token、续期心跳或提交旧版本抓取结果，应主动断开并使用当前有效版本重新鉴权、重连。
- 管理员执行“登出 Bilibili”时，立即将状态置为 `logged_out` 并递增版本，同时停止创建新的采集任务。现有采集器最多获得 30 秒优雅退出窗口，超时后必须强制取消；登出 30 秒后仍有活动采集器视为缺陷。
- 已成功写入的日程和直播统计保留。被中断的任务记录 `interrupted` 状态、原因、操作人、账户、设备、请求 ID 和凭证版本，但审计详情不得包含敏感凭证。
- 再次登录后只刷新失败或中断的任务，并检查最后成功抓取时间；必要时补抓缺失窗口。不得覆盖人工锁定内容，也不得覆盖 revision 更高的日程。
- Bilibili 登录、轮换、登出、认证失败和强制取消都必须写管理员审计。审计至少记录 `actor_user_id`、`credential_revision`、结果和时间，不记录 Cookie 内容。

### 4.17 会话撤销、禁用与权限变化时的实时连接

WebSocket 不能只在建连时鉴权一次。每个连接必须绑定当前会话、用户和权限版本，并持续遵守资源范围。

- 连接元数据至少绑定 `session_id`、`user_id`、设备 ID、权限版本和当前可访问的主播流；客户端不能自行延长或伪造这些范围。
- 会话撤销、账号禁用、密码重置或管理员强制下线后，服务端必须在事务提交后 5 秒内关闭该账号全部 WebSocket，使用应用关闭码 `4401`，并阻止自动重连。
- 撤销订阅或主播维护权时，立即递增相关权限版本并停止推送受影响主播。依赖该权限的连接使用关闭码 `4403` 断开，或先发送不可丢失的 `auth_context_changed` 事件再关闭；关闭前已排队但未发送的事件必须丢弃。
- 普通日程、直播状态和公告事件在每次推送前仍要重新检查当前订阅、维护授权和目录状态，不能因为连接建立时有权就持续推送。
- 客户端收到 `4401` 后必须清理内存用户数据、终止自动重连并跳转登录；收到 `4403` 后必须重新读取权限并执行 bootstrap，不能沿用旧游标继续消费。
- 服务端重连接口必须重新验证会话和权限，不能信任客户端携带的旧权限版本、旧游标或旧订阅集合。
- 会话撤销、强制下线、权限版本变化、WebSocket 强制关闭和拒绝重连都要写入安全日志；日志不记录会话令牌或完整 Authorization 内容。

### 4.18 通知渠道与邮件边界

v1 把账号安全邮件和业务通知严格分开，避免把公告、反馈回复等可忽略消息变成事务性邮件。

- 允许发送邮件的范围仅包括：注册验证码、密码找回、邮箱变更确认、账号安全告警、账号禁用/恢复/注销确认、管理员恢复通知和必要的一次性安全链接。
- 公告、主播动态、开播提醒、申请审核进度、反馈回复、维护授权变化和系统公告只做站内通知，不发送邮件、短信或推送。
- 站内通知中心提供未读数、标记已读和全部已读；公告采用每用户已读表，不为每次发布向所有用户复制公告正文。
- 反馈回复和审核结果在业务事务内生成用户级通知；通知使用稳定 `dedupe_key`，业务重放不能产生重复角标或重复消息。
- v1 不提供业务邮件订阅或退订开关。未来增加业务邮件必须单独取得用户同意，提供退订入口，并与账号安全邮件分开管理。
- 账号安全邮件不用于营销；邮件正文不得包含密码、会话令牌、AI 密钥或 Bilibili Cookie。
- 通知正文按不可信输入处理，不能把反馈正文、公告内容或用户显示名直接拼接到 HTML；前端渲染必须经过转义。

### 4.19 审计日志防篡改与归档

审计日志必须能证明“发生过什么”，不能只依赖数据库权限和后台页面不提供编辑按钮。

- `audit_events` 只允许追加。每条事件包含递增的 `chain_seq`、`prev_hash`、`event_hash` 和 `audit_key_id`，规范化字段后使用独立审计 HMAC 密钥计算 `event_hash`。
- 审计 HMAC 密钥不得与数据库、应用备份或 Bilibili/AI 密钥放在同一位置；密钥轮换时必须保留旧密钥标识和验证材料，不能破坏历史链。
- 数据库触发器拒绝普通连接执行审计记录的 `UPDATE` 和 `DELETE`。后台管理员只能查询，不能修改、删除或伪造审计字段。
- 每天生成签名检查点，至少包含检查点时间、最后 `chain_seq`、最后 `event_hash`、记录总数、`audit_key_id` 和前一检查点摘要；检查点复制到独立且尽量不可变的外部存储。
- 检查点上传或复制失败不阻塞普通业务写入，但必须触发高优先级告警；连续失败或无法验证链时进入只读安全模式，暂停管理员敏感写操作直到人工复核。
- 审计日志在 SQLite 热库保留 180 天，之后由受控归档任务导出为签名归档包并验证，再清理热库记录；冷归档最多保留 365 天。
- 归档必须在维护模式下执行，先完成导出、摘要验证和可恢复性验证，再允许删除源记录。归档包、检查点和恢复过程都要记录新审计事件。
- 管理员读取审计详情、导出审计数据和执行校验同样写访问审计，防止内部人员静默查看或篡改证据。

---

## 5. 角色与权限矩阵

| 能力 | 游客 | 普通用户 | 被授权维护员 | 管理员 |
|---|---:|---:|---:|---:|
| 注册、登录、找回密码 | 允许 | 允许 | 允许 | 允许 |
| 查看公告 | 不开放，默认登录后可见 | 允许 | 允许 | 允许 |
| 查看主播目录 | 不开放 | 允许 | 允许 | 允许 |
| 订阅已上架主播 | 不允许 | 允许 | 允许 | 允许 |
| 查看自己订阅主播的日程 | 不允许 | 允许 | 允许 | 允许 |
| 查看全部主播日程 | 不允许 | 不允许 | 仅被授权主播 | 允许 |
| 查看主播订阅用户和通知偏好 | 不允许 | 不允许 | 不允许 | 允许，读取需审计 |
| 查看其他用户反馈 | 不允许 | 不允许 | 不允许 | 允许 |
| 申请不在目录中的主播 | 不允许 | 允许 | 允许 | 允许 |
| 查看自己的主播申请 | 不允许 | 允许 | 允许 | 允许 |
| 审核主播申请 | 不允许 | 不允许 | 不允许 | 允许 |
| 新增/修改/删除日程 | 不允许 | 不允许 | 仅被授权主播 | 允许 |
| 维护周规则、取消日程 | 不允许 | 不允许 | 仅被授权主播 | 允许 |
| 管理主播目录 | 不允许 | 不允许 | 不允许 | 允许 |
| 授予/撤销主播维护权 | 不允许 | 不允许 | 不允许 | 允许 |
| 管理用户账号 | 不允许 | 不允许 | 不允许 | 允许 |
| 管理 AI 密钥 | 不允许 | 不允许 | 不允许 | 允许 |
| 管理 Bilibili 平台登录凭证 | 不允许 | 不允许 | 不允许 | 允许 |
| 发布公告 | 不允许 | 不允许 | 不允许 | 允许 |
| 处理反馈 | 不允许 | 不允许 | 不允许 | 允许 |
| 查看自己的维护记录 | 不允许 | 不允许 | 允许 | 允许 |
| 查看全部维护记录 | 不允许 | 不允许 | 不允许 | 允许 |

安全规则：

- 前端隐藏入口不等于授权。
- 每个写接口都必须在服务端重新检查资源归属。
- 管理员不能删除自己。
- 系统必须始终保留至少一个有效管理员。
- 被撤销维护权后，下一次请求立即失效，不能依赖前端刷新。
- 维护权不包含查看订阅用户、通知偏好或其他用户反馈的能力。
- 同一主播允许多个有效维护员，所有并发写使用 revision 乐观锁并记录具体操作人。

---

## 6. 核心业务流

### 6.1 注册

1. 用户输入邮箱。
2. 前端获取人机验证 token。
3. 服务端验证人机验证 token。
4. 服务端生成 6 位邮箱验证码。
5. 验证码只存哈希，不存明文。
6. 邮件发送验证码，有效期 10 分钟。
7. 用户提交邮箱、验证码、显示名和密码。
8. 服务端校验验证码、尝试次数和有效期。
9. 验证码成功后，密码使用 Argon2id 哈希。
10. 创建用户，标记邮箱已验证。
11. 验证码立即标记为已使用。
12. 注册成功，跳转登录。

限制：

- 同一邮箱 60 秒内只能重发一次。
- 同一邮箱每天最多 10 次验证码。
- 同一 IP 每天最多 30 次验证码。
- 验证码最多尝试 5 次。
- 验证码过期或被使用后不可复用。
- 不返回“邮箱已注册/未注册”等可枚举信息。
- 密码长度 12–128 字符。
- 使用 Argon2id 哈希，不保存明文密码。

### 6.2 登录与会话

Web 端默认使用服务端会话 Cookie：

- `HttpOnly`
- `Secure`
- `SameSite=Lax`
- `Path=/`
- 生产环境使用 `__Host-` 前缀
- 登录成功后轮换会话
- 会话空闲过期和绝对过期双重限制
- 修改类请求必须携带 `X-CSRF-Token`
- 会话令牌只存哈希，不存明文
- 禁用账号后立即拒绝新请求并撤销未过期会话

前端不得把长期令牌写入 `localStorage`。

### 6.3 找回密码

1. 用户输入邮箱并完成人机验证。
2. 无论邮箱是否存在，都返回相同提示。
3. 发送重置验证码或一次性重置令牌。
4. 用户提交验证码和新密码。
5. 新密码使用 Argon2id 重新哈希。
6. 重置成功后撤销该用户全部会话。
7. 强制用户重新登录。

限制：

- 重置验证码有效期 15 分钟。
- 最多尝试 5 次。
- 单次使用。
- 重置接口需要登录失败和邮箱维度的限流。
- 不在日志中记录验证码或密码。

### 6.4 用户申请主播

#### 提交入口

用户可以从以下方式提交：

- B 站 MID
- B 站主页 URL
- B 站昵称搜索后选择标准结果

服务端必须通过 B 站接口解析标准主播信息，不信任前端直接提交的头像、昵称或房间号。

#### 申请状态

```text
pending      待审核
need_info    需要补充材料
approved     已通过
rejected     已拒绝
cancelled    用户取消
```

#### 提交规则

- 同一用户对同一个 MID 同时只能有一个 `pending` 或 `need_info` 申请。
- 同一用户每天最多提交 5 个申请。
- 同一用户最多保留 20 个未完成申请。
- 多个用户可以申请同一主播，管理员后台按 MID 聚合。
- 申请理由限制 10–2000 字。
- 只接受 B 站官方域名的链接。
- v1 不做文件上传，避免引入上传漏洞和存储清理问题。

#### 管理员审核通过

审核通过时，在一个事务中完成：

1. 校验申请仍为 `pending` 或 `need_info`。
2. 校验审核人是管理员。
3. 通过 B 站接口再次确认主播存在。
4. 按 MID 查找已有主播。
5. 不存在则创建主播记录。
6. 将主播写入/启用目录。
7. 创建或启用 `streamer_managers` 授权。
8. 确保申请人的订阅关系存在；若已有订阅则保留其个人偏好。
9. 更新申请状态为 `approved`。
10. 写入主播、申请、授权的审计事件。
11. 提交事务。

任一步失败则回滚，不允许出现“主播已上架但申请人没有维护权”的中间状态。

#### 管理员拒绝

- 必须填写拒绝原因。
- 拒绝原因对申请人可见。
- 申请人可以在冷却期后重新提交。
- 默认冷却期 24 小时。

#### 多个申请人

- 管理员可以选择批准其中一个或多个。
- 被批准的用户获得维护权。
- 未被批准的用户保留独立审核结果，不能自动获得权限。
- 管理员可以合并重复申请并留下合并原因。

### 6.5 订阅

- 用户只能订阅管理员已上架的主播。
- 订阅关系保存在 `user_streamers`。
- 每个用户独立保存日程订阅、开播通知、直播数据开关。
- 取消订阅不删除全局主播或全局日程。
- 被授权维护员取消订阅后仍可在“我维护的主播”中管理该主播。
- 审核通过后默认订阅主播，但用户仍可自行取消；取消订阅不撤销维护授权。
- 管理员下架主播后，新订阅停止，自动刷新和直播采集停止；已有订阅用户保留只读历史日程并标记主播不可订阅。
- 只有管理员可以执行归档或物理清除；普通维护员不能通过下架绕过审计。

### 6.6 日程维护

写权限判断顺序：

1. 是否管理员。
2. 是否存在该主播的有效维护授权。
3. 是否对目标日程所属主播有权限。
4. 是否通过 CSRF 和会话校验。

规则：

- 普通用户只能读。
- 维护员只能写被授权主播的日程。
- 管理员可以写全部主播的日程。
- 撤销授权后立即拒绝后续写请求，包括离线队列中的重放请求。
- 同一主播的多个维护员共享日程 revision；并发修改使用乐观锁，冲突时不覆盖。
- 每次新增、修改、删除、取消、周规则变更都写审计事件。
- 自动抓取和人工修改要区分来源。
- 人工修改继续沿用 `manual_locked` 等现有规则，防止自动刷新覆盖。

### 6.7 AI 密钥管理

- 仅管理员可访问。
- 支持多个凭据、默认凭据和轮换。
- 密钥写入后不再返回明文。
- 前端只显示已配置状态和末 4 位掩码。
- 数据库使用 AES-GCM 加密。
- 测试连接在服务端执行。
- 普通用户不能触发全局 AI 刷新。
- 维护员是否允许触发指定主播刷新由管理员配置，默认不允许。
- 日志、错误正文、WebSocket 事件中禁止出现密钥。
- 删除凭据前先检查是否为默认凭据。

### 6.8 公告板

- 管理员可创建草稿、发布、撤回、置顶。
- 普通用户只能查看已发布公告。
- v1 使用纯文本或受限 Markdown，不直接渲染原始 HTML。
- 公告正文按不可信输入处理。
- 不把公告内容拼接到 `dangerouslySetInnerHTML`。
- 公告发布后只更新已发布内容，不向所有用户复制通知；用户未读数通过 `announcement_reads` 计算。
- 用户可按公告标记已读或全部已读，已读状态严格按用户隔离。

### 6.9 意见反馈

- 登录用户可以提交反馈。
- 用户只能看到自己的反馈和回复。
- 管理员可以查看全部反馈、回复和改变状态。
- 状态：`new`、`in_progress`、`resolved`、`rejected`。
- 用户不能修改别人反馈。
- 反馈正文按不可信输入处理。
- 管理员回复写入审计日志，并在同一事务内为反馈提交者生成站内通知。
- 反馈回复通知只发送给反馈所有者，不能泄露给维护员或其他用户。
- 默认不开游客反馈，避免垃圾投递和匿名滥用。

### 6.10 管理员查看维护工作

管理员后台提供：

- 按维护员筛选
- 按主播筛选
- 按时间筛选
- 按操作类型筛选
- 最近 7 天 / 30 天维护次数
- 最近修改记录和前后差异
- 申请审核记录
- 授权和撤销记录
- 手动刷新和 AI 测试记录

审计记录只允许追加，不允许后台普通编辑或删除。删除只通过保留期归档任务执行。

---

## 7. 架构设计

### 7.1 总体结构

```text
Web 浏览器
  -> HTTPS / HttpOnly Session Cookie / CSRF
  -> Axum /api/web/v1
  -> Web 认证模块
  -> RBAC 和资源授权模块
  -> OshiCal core service
  -> SQLite

桌面端
  -> 兼容旧 /api 或后续设备登录
  -> OshiCal core service
```

### 7.2 新增 Web API 命名空间

建议新增：

```text
/api/web/v1/*
```

原因：

- 不直接改变现有桌面端 `/api/*` 的行为。
- 新权限模型可以独立验证。
- 旧接口可以在 Web 生产部署中关闭。
- 后续可逐步将桌面端迁移到新认证体系。

禁止在 Web 生产环境同时开放未受控的旧 Bearer Token 接口；否则旧 Token 可能绕过用户隔离。

### 7.3 模块边界

建议新增或拆分：

```text
server/src/web_auth.rs        认证、会话、CSRF
server/src/web_api.rs         用户端和管理端 HTTP 接口
server/src/web_access.rs      角色和资源授权
server/src/web_events.rs      WebSocket 用户过滤
crates/core/src/store/web_auth.rs
crates/core/src/store/web_catalog.rs
crates/core/src/store/web_applications.rs
crates/core/src/store/web_audit.rs
src/web/                      新 Web 前端入口
```

依赖方向仍保持：

```text
React / Axum -> oshical-core
oshical-core 不依赖 Tauri 或 Axum
```

### 7.4 前端组织

不让新页面继续堆入当前 11 万字节以上的 `src/App.tsx`。

建议使用 Vite 多入口：

```text
index.html        现有桌面端入口
web.html          新网页端入口
src/web/main.tsx  新 Web 入口
src/web/pages/    Web 页面
src/web/components/ Web 组件
```

共享：

- `src/types.ts` 中已有类型
- API envelope 约定
- 设计 token 和基础组件
- 认证状态工具

新增依赖在引入前执行必要性、许可证、漏洞和维护状态审查，并锁定版本。

### 7.5 事件与 WebSocket

当前服务端存在全局事件广播。新 Web API 必须：

- 建立连接时绑定当前用户
- 对日程、直播状态和维护事件检查主播订阅或维护授权
- 公告事件可发送给所有已登录用户
- 管理事件只发送给管理员
- 连接绑定会话和权限版本；会话撤销、账号禁用或权限撤销时强制断开受影响连接
- 断线补拉事件也重新做权限过滤
- 不能把用户无权查看的主播 ID 或日程内容放进推送

---

## 8. 数据模型

数据库继续使用 SQLite。所有新表通过版本化迁移创建，不直接覆盖现有数据库。

### 8.1 users

```text
id                  INTEGER PK
email               TEXT NOT NULL
email_normalized    TEXT NOT NULL UNIQUE
display_name        TEXT NOT NULL
password_hash       TEXT NOT NULL
role                TEXT NOT NULL  -- user / admin
status              TEXT NOT NULL  -- active / disabled / deleted
email_verified_at   TEXT
last_login_at       TEXT
failed_login_count  INTEGER NOT NULL DEFAULT 0
locked_until        TEXT
disabled_at        TEXT
deleted_at         TEXT
anonymized_at      TEXT
created_at          TEXT NOT NULL
updated_at          TEXT NOT NULL
```

约束：

- 邮箱统一 `trim + lowercase` 后保存。
- `role` 和 `status` 只允许白名单值。
- 禁用、软删除用户不能登录。
- 保存账号操作审计。

### 8.2 user_sessions

```text
id              INTEGER PK
user_id         INTEGER NOT NULL REFERENCES users(id)
token_hash      TEXT NOT NULL UNIQUE
csrf_hash       TEXT NOT NULL
created_at      TEXT NOT NULL
last_seen_at    TEXT
expires_at      TEXT NOT NULL
revoked_at      TEXT
ip_hash         TEXT
user_agent_hash TEXT
```

### 8.3 auth_codes

```text
id              INTEGER PK
email           TEXT NOT NULL
purpose         TEXT NOT NULL  -- register / reset_password
code_hash       TEXT NOT NULL
expires_at      TEXT NOT NULL
attempt_count   INTEGER NOT NULL DEFAULT 0
consumed_at     TEXT
request_ip_hash TEXT
created_at      TEXT NOT NULL
```

验证码使用带服务端 pepper 的哈希；不保存明文。

### 8.4 user_streamers

```text
id                  INTEGER PK
user_id             INTEGER NOT NULL REFERENCES users(id)
streamer_id         INTEGER NOT NULL REFERENCES streamers(id)
schedule_enabled    INTEGER NOT NULL DEFAULT 1
live_notify_enabled INTEGER NOT NULL DEFAULT 1
live_stats_enabled  INTEGER NOT NULL DEFAULT 0
created_at          TEXT NOT NULL
updated_at          TEXT NOT NULL
UNIQUE(user_id, streamer_id)
```

### 8.5 streamer_catalog

```text
id              INTEGER PK
streamer_id     INTEGER NOT NULL UNIQUE REFERENCES streamers(id)
catalog_status  TEXT NOT NULL DEFAULT 'draft' -- draft / listed / unlisted / archived
sort_order      INTEGER NOT NULL DEFAULT 0
created_by      INTEGER REFERENCES users(id)
archived_by     INTEGER REFERENCES users(id)
archived_at     TEXT
created_at      TEXT NOT NULL
updated_at      TEXT NOT NULL
```

用途：

- 决定哪些主播可被普通用户订阅。
- 管理员下架主播不删除已有日程。
- 现有全局 `streamers` 继续保存主播内容。

### 8.6 streamer_managers

```text
id              INTEGER PK
user_id         INTEGER NOT NULL REFERENCES users(id)
streamer_id     INTEGER NOT NULL REFERENCES streamers(id)
active           INTEGER NOT NULL DEFAULT 1
source           TEXT NOT NULL  -- manual / application_approval
application_id   INTEGER REFERENCES streamer_applications(id)
granted_by       INTEGER NOT NULL REFERENCES users(id)
granted_at       TEXT NOT NULL
revoked_by       INTEGER REFERENCES users(id)
revoked_at       TEXT
created_at       TEXT NOT NULL
updated_at       TEXT NOT NULL
```

约束：

- 同一用户对同一主播只能存在一个有效授权；建议使用只约束 `active=1` 的部分唯一索引。
- 一个主播可以存在多个有效维护员，授权范围固定为“维护该主播日程”。
- 撤销只设置 `active=0` 和 `revoked_at`，不删除历史。
- 申请通过后自动创建授权。
- 管理员手动授权也走同一表。

### 8.7 streamer_applications

```text
id                    INTEGER PK
applicant_user_id     INTEGER NOT NULL REFERENCES users(id)
requested_mid         TEXT NOT NULL
requested_name        TEXT NOT NULL
requested_avatar_url  TEXT
source_url            TEXT
reason                TEXT NOT NULL
status                TEXT NOT NULL
canonical_streamer_id INTEGER REFERENCES streamers(id)
reviewed_by           INTEGER REFERENCES users(id)
reviewed_at           TEXT
review_message        TEXT
created_at            TEXT NOT NULL
updated_at            TEXT NOT NULL
```

约束：

- `status` 只允许 `pending`、`need_info`、`approved`、`rejected`、`cancelled`。
- 同一用户对同一 MID 同时只能存在一个未完成申请。
- 不允许用户直接写 `canonical_streamer_id`、审核人或审核结果。
- 管理员审核使用单独接口。
- 审核通过和授权使用同一个事务。

### 8.8 ai_credentials

```text
id                  INTEGER PK
name                TEXT NOT NULL
provider            TEXT NOT NULL
base_url            TEXT NOT NULL
model               TEXT NOT NULL
encrypted_api_key   BLOB NOT NULL
key_nonce           BLOB NOT NULL
key_version         INTEGER NOT NULL DEFAULT 1
enabled             INTEGER NOT NULL DEFAULT 1
is_default          INTEGER NOT NULL DEFAULT 0
last_test_at        TEXT
last_test_status    TEXT
last_error          TEXT
created_by          INTEGER NOT NULL REFERENCES users(id)
created_at          TEXT NOT NULL
updated_at          TEXT NOT NULL
```

注意：

- 密钥只允许服务端解密。
- 不返回完整密钥。
- 不把密钥写入日志。
- 同一时间最多一个默认凭据。
- 删除或停用默认凭据前必须存在替代凭据。

### 8.9 announcements

```text
id          INTEGER PK
title       TEXT NOT NULL
body        TEXT NOT NULL
status      TEXT NOT NULL  -- draft / published / archived
pinned      INTEGER NOT NULL DEFAULT 0
created_by  INTEGER NOT NULL REFERENCES users(id)
updated_by  INTEGER REFERENCES users(id)
published_at TEXT
created_at  TEXT NOT NULL
updated_at  TEXT NOT NULL
```

### 8.10 feedback_tickets / feedback_replies

```text
feedback_tickets
id          INTEGER PK
user_id     INTEGER NOT NULL REFERENCES users(id)
category    TEXT NOT NULL
subject     TEXT NOT NULL
body        TEXT NOT NULL
status      TEXT NOT NULL  -- new / in_progress / resolved / rejected
priority    INTEGER NOT NULL DEFAULT 0
created_at  TEXT NOT NULL
updated_at  TEXT NOT NULL

feedback_replies
id          INTEGER PK
ticket_id   INTEGER NOT NULL REFERENCES feedback_tickets(id)
author_id   INTEGER NOT NULL REFERENCES users(id)
body        TEXT NOT NULL
is_admin    INTEGER NOT NULL DEFAULT 0
created_at  TEXT NOT NULL
```

### 8.11 audit_events

```text
id              INTEGER PK
chain_seq       INTEGER NOT NULL UNIQUE
prev_hash       TEXT NOT NULL
event_hash      TEXT NOT NULL UNIQUE
audit_key_id    TEXT NOT NULL
actor_user_id   INTEGER REFERENCES users(id)
actor_device_id TEXT
actor_role      TEXT NOT NULL
action          TEXT NOT NULL
entity_type     TEXT NOT NULL
entity_id       TEXT
streamer_id     INTEGER
schedule_id     INTEGER
application_id  INTEGER
before_json     TEXT
after_json      TEXT
request_id      TEXT
ip_hash         TEXT
created_at      TEXT NOT NULL
```

审计动作至少包括：

- `auth.register`
- `auth.login`
- `auth.password_reset`
- `admin.setup`
- `admin.recover`
- `user.disable`
- `user.restore`
- `user.delete`
- `user.anonymize`
- `streamer_application.create`
- `streamer_application.approve`
- `streamer_application.reject`
- `streamer_catalog.create`
- `streamer_catalog.update`
- `schedule.create`
- `schedule.update`
- `schedule.delete`
- `schedule.cancel`
- `weekly_rule.create`
- `weekly_rule.update`
- `weekly_rule.delete`
- `streamer_manager.grant`
- `streamer_manager.revoke`
- `ai_credential.create`
- `ai_credential.update`
- `ai_credential.test`
- `announcement.publish`
- `feedback.reply`
- `feedback.status`
- `announcement.withdraw`
- `auth.logout`
- `auth.session_revoke`
- `auth.force_logout`
- `bilibili.login`
- `bilibili.rotate`
- `bilibili.logout`
- `bilibili.collector_interrupt`
- `audit.access`
- `audit.export`
- `audit.verify`

### 8.12 web_devices

```text
id              INTEGER PK
user_id         INTEGER NOT NULL REFERENCES users(id)
device_id       TEXT NOT NULL
name            TEXT NOT NULL
platform        TEXT NOT NULL
app_version     TEXT NOT NULL
last_seen_at    TEXT NOT NULL
last_ack_seq    INTEGER NOT NULL DEFAULT 0
created_at      TEXT NOT NULL
revoked_at      TEXT
UNIQUE(user_id, device_id)
```

约束：

- 所有查询必须带当前 `user_id` 条件。
- 删除设备日志只能删除当前用户自己的设备。
- 撤销会话不自动删除设备记录，但必须使该设备无法继续 ACK 或接收事件。
- 设备 ID 可由浏览器生成，但服务端必须校验长度、字符集和唯一性。

### 8.13 web_mutation_receipts

```text
id                INTEGER PK
user_id           INTEGER NOT NULL REFERENCES users(id)
device_id         TEXT NOT NULL
mutation_id       TEXT NOT NULL
entity_type       TEXT NOT NULL
operation         TEXT NOT NULL
request_hash      TEXT NOT NULL
result_json       TEXT NOT NULL
applied_at        TEXT NOT NULL
created_at        TEXT NOT NULL
UNIQUE(user_id, mutation_id)
```

约束：

- `request_hash` 是规范化请求内容的 SHA-256，不保存原始敏感正文。
- 同一 `(user_id, mutation_id)` 的重放必须校验设备和 `request_hash`；任何不一致都拒绝。
- `result_json` 只能在当前用户的已认证请求中返回。
- 旧版 `mutation_receipts` 不得直接用于 Web 多用户请求；Web 使用独立的账号作用域表或带 `user_id` 的迁移后表。

### 8.14 announcement_reads

```text
user_id          INTEGER NOT NULL REFERENCES users(id)
announcement_id  INTEGER NOT NULL REFERENCES announcements(id)
read_at          TEXT NOT NULL
PRIMARY KEY(user_id, announcement_id)
```

用途：

- 保存每个用户对公告的已读状态。
- 公告发布时不向所有用户扇出通知记录。
- 未读数和已读状态只对当前登录用户可见。

### 8.15 user_notifications

```text
id            INTEGER PK
user_id       INTEGER NOT NULL REFERENCES users(id)
kind          TEXT NOT NULL  -- feedback_reply / application_update / manager_assignment / account_security / system
title         TEXT NOT NULL
body          TEXT NOT NULL
related_type  TEXT
related_id    INTEGER
dedupe_key    TEXT NOT NULL
read_at       TEXT
created_at    TEXT NOT NULL
expires_at    TEXT
UNIQUE(user_id, dedupe_key)
```

约束：

- `kind` 只允许白名单值。
- 反馈回复、审核结果和授权变化的通知与业务写入放在同一事务。
- `dedupe_key` 保证幂等；相同业务事件不能生成重复通知。
- 通知正文只保存展示所需摘要，不复制完整反馈或审计详情。
- 已删除用户的历史通知不再展示，但按保留策略处理，不能破坏业务审计关联。

### 8.16 schema_migrations

```text
version     INTEGER PRIMARY KEY
name        TEXT NOT NULL
checksum    TEXT NOT NULL
applied_at  TEXT NOT NULL
```

用途：

- 替代长期只依赖 `CREATE TABLE IF NOT EXISTS` 的隐式升级。
- 每次迁移前检查当前版本。
- 迁移失败必须回滚或停止启动。
- 发布前备份数据库文件。

---

## 9. API 设计

### 9.1 通用约定

- 继续使用现有 envelope：

```json
{
  "ok": false,
  "error": {
    "code": "PERMISSION_DENIED",
    "message": "无权执行此操作"
  }
}
```

成功响应：

```json
{
  "ok": true,
  "data": {}
}
```

- JSON 字段使用 camelCase。
- 数据库字段使用 snake_case。
- 列表默认 20 条，最大 100 条。
- 删除操作使用 POST/特殊操作或 DELETE，但破坏性操作必须二次确认。
- 错误码必须稳定、可机器判断。
- 不把敏感值放进错误消息。

### 9.2 公共认证接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/web/v1/public/auth-config` | 返回人机验证站点 key、注册开关等公开配置 |
| POST | `/api/web/v1/auth/register/request-code` | 请求注册邮箱验证码 |
| POST | `/api/web/v1/auth/register/complete` | 完成注册 |
| POST | `/api/web/v1/auth/login` | 登录 |
| POST | `/api/web/v1/auth/logout` | 退出 |
| POST | `/api/web/v1/auth/password/forgot` | 请求密码重置 |
| POST | `/api/web/v1/auth/password/reset` | 提交新密码 |
| GET | `/api/web/v1/auth/me` | 获取当前用户 |
| GET | `/api/web/v1/setup/status` | 查询首次管理员设置是否开放 |
| POST | `/api/web/v1/setup/admin` | 使用一次性 setup 令牌创建首个管理员 |

### 9.3 用户端接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/web/v1/catalog` | 查看已上架主播 |
| GET | `/api/web/v1/subscriptions` | 获取自己的订阅 |
| POST | `/api/web/v1/subscriptions` | 订阅主播 |
| PATCH | `/api/web/v1/subscriptions/{streamerId}` | 修改个人订阅设置 |
| DELETE | `/api/web/v1/subscriptions/{streamerId}` | 取消订阅 |
| GET | `/api/web/v1/schedules` | 查看自己可读日程 |
| POST | `/api/web/v1/streamer-applications` | 提交主播申请 |
| GET | `/api/web/v1/streamer-applications` | 查看自己的申请 |
| GET | `/api/web/v1/streamer-applications/{id}` | 查看自己申请详情 |
| POST | `/api/web/v1/streamer-applications/{id}/supplement` | 补充材料 |
| POST | `/api/web/v1/streamer-applications/{id}/cancel` | 取消自己的申请 |
| GET | `/api/web/v1/announcements` | 查看已发布公告和未读状态 |
| POST | `/api/web/v1/announcements/{id}/read` | 标记公告已读 |
| POST | `/api/web/v1/announcements/read-all` | 标记全部公告已读 |
| GET | `/api/web/v1/me/notifications` | 查看自己的站内通知 |
| POST | `/api/web/v1/me/notifications/{id}/read` | 标记通知已读 |
| POST | `/api/web/v1/me/notifications/read-all` | 标记全部通知已读 |
| GET | `/api/web/v1/feedback` | 查看自己的反馈 |
| POST | `/api/web/v1/feedback` | 提交反馈 |
| GET | `/api/web/v1/feedback/{id}` | 查看自己的反馈详情 |
| GET | `/api/web/v1/me/activity` | 查看自己的维护记录 |
| GET | `/api/web/v1/me/managed-streamers` | 查看自己维护的主播 |
| GET | `/api/web/v1/sync/bootstrap` | 获取当前账号的同步快照 |
| GET | `/api/web/v1/sync/changes?after={seq}` | 拉取当前账号的增量变更 |
| POST | `/api/web/v1/sync/mutations` | 提交带 `mutationId` 的离线写入并返回幂等结果 |
| POST | `/api/web/v1/sync/ack` | 确认当前账号设备的同步游标 |

### 9.4 管理员接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/web/v1/admin/users` | 用户列表和筛选 |
| GET | `/api/web/v1/admin/users/{id}` | 用户详情 |
| PATCH | `/api/web/v1/admin/users/{id}` | 修改角色、状态、显示名 |
| POST | `/api/web/v1/admin/users/{id}/password-reset` | 发送密码重置 |
| POST | `/api/web/v1/admin/users/{id}/revoke-sessions` | 撤销全部会话 |
| GET | `/api/web/v1/admin/catalog` | 管理员主播目录 |
| POST | `/api/web/v1/admin/catalog` | 新建或启用主播 |
| PATCH | `/api/web/v1/admin/catalog/{streamerId}` | 更新目录状态 |
| DELETE | `/api/web/v1/admin/catalog/{streamerId}` | 下架主播 |
| GET | `/api/web/v1/admin/streamers/{streamerId}/managers` | 查看维护授权 |
| PUT | `/api/web/v1/admin/streamers/{streamerId}/managers/{userId}` | 授予维护权 |
| DELETE | `/api/web/v1/admin/streamers/{streamerId}/managers/{userId}` | 撤销维护权 |
| GET | `/api/web/v1/admin/streamer-applications` | 查看全部申请 |
| GET | `/api/web/v1/admin/streamer-applications/{id}` | 查看申请详情 |
| POST | `/api/web/v1/admin/streamer-applications/{id}/approve` | 通过并授权 |
| POST | `/api/web/v1/admin/streamer-applications/{id}/reject` | 拒绝 |
| POST | `/api/web/v1/admin/streamer-applications/{id}/request-info` | 要求补充 |
| GET | `/api/web/v1/admin/ai-credentials` | AI 凭据列表，只返回掩码 |
| POST | `/api/web/v1/admin/ai-credentials` | 新增凭据 |
| PATCH | `/api/web/v1/admin/ai-credentials/{id}` | 修改凭据 |
| POST | `/api/web/v1/admin/ai-credentials/{id}/test` | 测试连接 |
| DELETE | `/api/web/v1/admin/ai-credentials/{id}` | 删除凭据 |
| GET | `/api/web/v1/admin/integrations/bilibili` | Bilibili 登录状态和当前凭证版本 |
| POST | `/api/web/v1/admin/integrations/bilibili/login/qr` | 创建服务端扫码登录会话 |
| GET | `/api/web/v1/admin/integrations/bilibili/login/qr/{sessionId}` | 轮询扫码登录结果 |
| POST | `/api/web/v1/admin/integrations/bilibili/logout` | 登出并停止运行中的采集任务 |
| GET | `/api/web/v1/admin/announcements` | 公告列表 |
| POST | `/api/web/v1/admin/announcements` | 创建公告 |
| PATCH | `/api/web/v1/admin/announcements/{id}` | 修改/发布/撤回 |
| DELETE | `/api/web/v1/admin/announcements/{id}` | 删除草稿 |
| GET | `/api/web/v1/admin/feedback` | 反馈列表 |
| GET | `/api/web/v1/admin/feedback/{id}` | 反馈详情 |
| PATCH | `/api/web/v1/admin/feedback/{id}` | 修改状态 |
| POST | `/api/web/v1/admin/feedback/{id}/replies` | 管理员回复 |
| GET | `/api/web/v1/admin/audit` | 审计记录和筛选 |

### 9.5 状态码与错误码

| HTTP | 场景 |
|---:|---|
| 400 | 参数错误、验证码格式错误、无效申请状态 |
| 401 | 未登录、会话过期 |
| 403 | 无角色权限或资源权限 |
| 404 | 资源不存在；对无权对象也可返回 404 防枚举 |
| 409 | 重复申请、重复订阅、状态冲突 |
| 429 | 登录、验证码、申请或反馈限流 |
| 503 | 邮件服务或人机验证服务暂时不可用 |

错误码示例：

```text
AUTH_INVALID_CREDENTIALS
AUTH_SESSION_EXPIRED
AUTH_CODE_INVALID
AUTH_CODE_EXPIRED
AUTH_RATE_LIMITED
CAPTCHA_INVALID
PERMISSION_DENIED
STREAMER_NOT_AVAILABLE
STREAMER_APPLICATION_DUPLICATE
STREAMER_APPLICATION_INVALID_STATE
STREAMER_ALREADY_CATALOGED
AI_CREDENTIAL_NOT_CONFIGURED
AI_CREDENTIAL_TEST_FAILED
FEEDBACK_RATE_LIMITED
```

---

## 10. 安全与隐私

### 10.1 威胁清单

| 编号 | 威胁 | 位置 | 影响 | 缓解 |
|---|---|---|---|---|
| T1 | 越权读取其他用户订阅/反馈 | Web API | 高 | 每个查询绑定当前用户 |
| T2 | 通过修改 ID 修改别人主播日程 | 日程写接口 | 高 | 资源级维护授权检查 |
| T3 | 旧 API Token 绕过新权限 | 兼容 API | 高 | Web 生产关闭旧 API |
| T4 | WebSocket 广播泄露未订阅主播事件 | 事件推送 | 高 | 按用户订阅和维护授权过滤 |
| T5 | AI 密钥泄露 | 管理端/日志 | 高 | 加密、掩码、日志脱敏、最小权限 |
| T6 | 验证码被暴力尝试 | 注册/找回 | 中高 | 5 次上限、过期、单次使用、限流 |
| T7 | 注册和邮件轰炸 | 注册接口 | 中 | 邮箱/IP/用户配额、验证码冷却 |
| T8 | 公告/反馈 XSS | 内容展示 | 中 | 纯文本或受限 Markdown、React 转义、CSP |
| T9 | 申请伪造主播 | 申请接口 | 中 | 服务端 B 站解析、管理员人工审核 |
| T10 | AI 接口 SSRF | 管理端配置 | 中高 | 地址白名单、HTTPS、阻断私网地址（可配置例外） |

### 10.2 认证安全

- 密码使用 Argon2id。
- 会话 Cookie 使用 `HttpOnly`、`Secure`、`SameSite`。
- 修改类请求校验 CSRF。
- 登录失败使用指数退避。
- 会话轮换、撤销和过期。
- 管理员账号后续可增加 TOTP，但 v1 不强制。
- 禁止在 URL 中传递会话令牌或密码。

### 10.3 权限安全

- 所有管理接口先检查管理员角色。
- 所有资源接口先检查对象归属。
- 不信任前端传入用户 ID、角色、审核人、授权人。
- Web 接口不接受旧全局 Bearer Token 作为身份回退。
- 审计由服务端生成，前端不能提交审计字段。
- 撤销授权后不读取缓存中的旧权限。
- 同一用户每次请求从数据库或短期缓存重新确认权限。

### 10.4 数据安全

数据分级：

| 数据 | 级别 | 措施 |
|---|---|---|
| 邮箱、显示名 | L3 敏感 | 传输加密、最小权限、日志脱敏 |
| 密码哈希 | L4 高敏 | Argon2id、永不回显 |
| 会话令牌 | L4 高敏 | 仅存哈希、HttpOnly |
| AI 密钥 | L4 高敏 | AES-GCM、写后不可读、单独密钥域 |
| 反馈正文 | L3 敏感 | 用户隔离、管理员权限、审计 |
| 审计日志 | L3 敏感 | 追加式 HMAC 哈希链、每日检查点、访问控制、签名归档 |
| 公告内容 | L1/L2 | 发布权限、输入校验 |

建议保留期：

- 验证码：24 小时
- 会话：30 天
- 审计日志：SQLite 热库 180 天；签名冷归档最多 365 天
- 反馈：用户删除或账号注销后 90 天，除非有合规保留要求
- 用户删除：优先软删除和匿名化，保留 tombstone 用户 ID 和必要审计关联；保留期届满后清除原始邮箱和个人资料
- 用户禁用：立即撤会话但保留数据，管理员可恢复
- 反馈和审计的访问只授予管理员，并记录访问审计

### 10.5 供应链

新增依赖前必须检查：

- 必要性和现有依赖是否可复用
- 来源、维护状态、许可证
- 已知漏洞
- 传递依赖和安装脚本
- 精确版本锁定

候选依赖：

- Rust：`argon2`（密码哈希）、`lettre`（SMTP 邮件）、`rand`/`getrandom`（安全随机）、`reqwest`（已有，人机验证校验）
- 前端：`react-router-dom`（路由）
- 不引入不必要的富文本编辑器；公告 v1 使用纯文本或受限 Markdown

CI 中增加依赖审计和锁文件校验。

---

## 11. 前端信息架构

### 11.1 公共页面

```text
/login
/register
/forgot-password
/reset-password
/setup            仅在无有效管理员且 setup 令牌有效时开放，完成后永久关闭
```

### 11.2 普通用户页面

```text
/schedule         日程表
/streamers        主播目录和订阅
/applications     我的主播申请
/announcements    公告板
/feedback         意见反馈
/me               个人信息与安全
/me/managed       我维护的主播
/notifications    站内通知中心
/me/activity      我的维护记录
```

### 11.3 管理员页面

```text
/admin
/admin/users
/admin/catalog
/admin/managers
/admin/applications
/admin/ai-credentials
/admin/bilibili
/admin/announcements
/admin/feedback
/admin/audit
```

### 11.4 交互要求

- 登录、注册、找回密码都需要明确的加载、成功、失败和重试状态。
- 表单错误显示在字段附近，并使用 `aria-live`。
- 申请状态必须清楚显示“待审核/需补充/已通过/已拒绝/已取消”。
- 审核通过页展示“已上架主播”和“已授予维护权”两个结果。
- 管理员操作敏感变更时显示二次确认。
- 普通用户无权页面返回 403 页面，不静默重定向到首页。
- 站内通知提供未读角标，公告和反馈回复的已读操作必须有明确反馈。
- 业务通知页面不得显示任何“已发送邮件”状态，因为 v1 不发送业务邮件。
- 移动端至少支持登录、查看日程、查看公告、查看通知和提交反馈。
- 继续沿用 OshiCal 现有视觉语言，但管理台使用信息密度更高的布局。

---

## 12. 迁移与兼容

### 12.1 迁移策略

1. 发布前备份 SQLite 数据库。
2. 引入 `schema_migrations`。
3. 以新增表为主，不删除现有表。
4. 不修改已有 `streamers`、`schedules` 的历史字段语义。
5. 新增 `user_streamers`、`streamer_catalog`、`streamer_managers`、`streamer_applications` 等表。
6. Web API 只通过新授权层访问数据。
7. 旧数据默认归入管理员可见范围，由管理员决定何时上架给普通用户。
8. 旧 Bearer Token 仅用于兼容桌面端；Web 生产环境必须关闭或限制到回环地址。
9. 旧 API 关闭时返回 404；旧 Token 不能映射 Web 管理员或绕过资源权限。
9. 迁移失败停止启动并保留备份。
10. 回滚使用数据库备份和上一版本服务端镜像/二进制。

### 12.2 首次管理员

不设置默认密码。

推荐：

- 设置 `OSHICAL_ADMIN_SETUP_TOKEN`。
- 只有系统中没有管理员时开放 `/setup`。
- 首次创建管理员需要 setup token。
- 创建成功后 setup token 和 setup 路由失效；不能通过重放或保留环境变量重新创建管理员。
- 管理员邮箱必须已验证，或由部署者显式确认。
- 全部管理员失效时不得重新开放公网 `/setup`；只能由本机 CLI 执行恢复。
- CLI 恢复必须使用一次性短效令牌或本机交互确认，记录审计，并撤销恢复对象的旧会话。
- 恢复后强制管理员修改密码。

### 12.3 环境变量建议

```text
OSHICAL_BIND
OSHICAL_DB_PATH
OSHICAL_PUBLIC_ORIGIN
OSHICAL_TRUSTED_PROXY
OSHICAL_SESSION_COOKIE_SECURE
OSHICAL_AUTH_PEPPER
OSHICAL_SECRETS_KEY
OSHICAL_AUDIT_HMAC_KEY
OSHICAL_AUDIT_KEY_ID
OSHICAL_AUDIT_CHECKPOINT_PATH
OSHICAL_AUDIT_ARCHIVE_PATH
OSHICAL_ADMIN_SETUP_TOKEN
OSHICAL_LEGACY_API_ENABLED
OSHICAL_CAPTCHA_PROVIDER=turnstile
OSHICAL_CAPTCHA_SITE_KEY
OSHICAL_CAPTCHA_SECRET
OSHICAL_EMAIL_PROVIDER=resend
OSHICAL_RESEND_API_KEY
OSHICAL_EMAIL_FROM_NAME
OSHICAL_SMTP_HOST
OSHICAL_SMTP_PORT
OSHICAL_SMTP_USERNAME
OSHICAL_SMTP_PASSWORD
OSHICAL_SMTP_FROM
OSHICAL_EMAIL_DAILY_LIMIT
```

生产要求：

- 使用 HTTPS。
- SMTP 配置 SPF、DKIM、DMARC。
- `OSHICAL_SECRETS_KEY` 不得与 API Token 复用。
- `OSHICAL_SECRETS_KEY` 变更前必须完成密钥轮换和重新加密。
- `OSHICAL_AUDIT_HMAC_KEY` 不得与 `OSHICAL_SECRETS_KEY`、API Token 或邮件密钥复用；轮换时保留旧 `audit_key_id` 的验证材料。
- `OSHICAL_AUDIT_CHECKPOINT_PATH` 和 `OSHICAL_AUDIT_ARCHIVE_PATH` 在生产环境应指向独立备份介质或挂载；本地临时目录不能作为唯一检查点存储。
- `OSHICAL_LEGACY_API_ENABLED=false`，除非明确只用于本机桌面端兼容；开启时必须限制在回环地址并写启动告警。

---

## 13. 可观测性与运维

### 13.1 日志

记录：

- 请求 ID
- 用户 ID（脱敏显示）
- 路由
- HTTP 状态
- 错误码
- 延迟
- 邮件发送状态
- 人机验证失败类型
- 邮件服务商、发送结果和退信摘要
- AI 凭据测试结果摘要

禁止记录：

- 密码
- 验证码
- 会话令牌
- AI API Key
- B 站 Cookie
- 完整反馈正文

### 13.2 指标

建议：

- 注册验证码请求数、发送成功数、失败数
- 登录成功/失败数
- 会话过期和撤销数
- 主播申请提交数、通过数、拒绝数
- 授权和撤销数
- 日程修改次数（按维护员）
- WebSocket 连接数、推送失败数、会话撤销断开数和权限变化断开数
- WebSocket 强制关闭耗时及重连失败数
- AI 调用成功/失败/耗时
- Bilibili 登录状态、当前凭证版本和运行中采集器数量
- Bilibili 凭证轮换后的重连次数、失败数和登出停采耗时
- 审计事件追加数、链验证失败数、检查点上传成功率和归档耗时
- 反馈积压数
- 站内通知创建数、未读数和已读操作失败数
- 业务通知误发邮件次数必须为 0

### 13.3 告警

- 邮件发送连续失败
- 人机验证服务连续失败
- 登录失败率异常
- 审计写入失败
- 审计哈希链或每日检查点验证失败
- 审计检查点连续上传失败
- AI 密钥解密失败
- Bilibili 凭证解密或登录连续失败
- Bilibili 登出 30 秒后仍有活动采集器
- 会话撤销后 5 秒内仍有活动 WebSocket
- 未授权主播事件被推送或权限版本倒退
- 业务通知误发邮件或通知重复生成
- SQLite 写入失败或磁盘空间不足
- 管理员角色数量为 0

---

## 14. Wave 执行计划

### Wave 1：认证与迁移基础

任务：

- 新增 `schema_migrations`
- 新增 `users`、`user_sessions`、`auth_codes`
- 管理员 setup 流程
- 注册验证码、登录、退出、找回密码
- Argon2id 密码哈希
- HttpOnly 会话和 CSRF
- 迁移前备份

验收：

- 注册成功/失败用例
- 验证码过期、错误、重放用例
- 人机验证 token 伪造、过期、重用和服务端校验用例
- 邮件发送失败、退信和重试用例
- 登录、退出、会话过期、会话撤销用例
- 首次管理员 setup 成功、重放失败、已有管理员后关闭 setup
- 全部管理员失效后仅 CLI 恢复成功，公网恢复入口不可用
- 密码找回和旧会话撤销用例
- 旧数据库迁移 fixture 测试
- CI 中跑通 Rust 测试和前端类型检查

### Wave 2：主播目录、订阅与申请

任务：

- `streamer_catalog`
- `user_streamers`
- `streamer_applications`
- 管理员上架/下架主播
- 用户订阅和取消订阅
- 用户提交、补充、取消申请
- 服务端 B 站标准信息解析
- 申请去重和限流

验收：

- 用户 A 不能读取用户 B 的订阅
- 未上架主播不能订阅
- 下架后已有订阅用户只能读取历史日程，不能继续刷新或写日程
- 归档后普通用户无法通过目录、日程或 WebSocket 获取内容
- 重复申请返回 409
- 服务端拒绝伪造主播信息
- 申请状态流转测试

### Wave 3：审核、授权、日程权限、审计

任务：

- 管理员申请列表和审核
- 审核通过事务：上架、授权、订阅、审计
- `streamer_managers`
- 管理员手动授予/撤销
- 日程写接口资源授权
- Web 离线写入幂等回执和账号级审计
- 审计 HMAC 哈希链、每日检查点和只读安全模式
- `audit_events`
- 管理员维护工作台

验收：

- 审核通过后申请人获得指定主播维护权
- 审核通过后申请人自动获得默认订阅，重复审核不会产生重复订阅
- 审核失败时全部回滚
- 撤销后立即失去写权限
- 维护员不能修改其他主播
- 维护员读取订阅用户、通知偏好或其他用户反馈时返回 403
- 同一 `mutationId` 重放只产生一次写入，跨用户或跨设备复用被拒绝
- 管理员能看到用户、设备、主播、变更前后内容和时间
- 普通用户只能看自己订阅的日程

### Wave 4：AI、公告、反馈

任务：

- `ai_credentials`
- 密钥加密、掩码、测试、轮换
- 公告草稿/发布/撤回/置顶
- 反馈提交、管理员回复、状态流转
- 内容输入校验和限流

验收：

- API 永不返回完整密钥
- 普通用户不能访问 AI 管理接口
- 公告 XSS 输入被安全处理
- 用户不能读取他人反馈
- 管理员能处理反馈并留审计记录

### Wave 5：Web 前端

任务：

- Vite 新 Web 入口
- 登录、注册、找回密码页面
- 用户端：目录、订阅、日程、申请、公告、反馈、个人中心
- 管理端：用户、目录、授权、申请审核、AI、公告、反馈、审计
- 路由守卫和 403 页面
- 响应式和可访问性

验收：

- Playwright 真实浏览器完整流程
- 普通用户和管理员看到正确导航
- 无权限操作由服务端返回 403
- 表单错误、加载和空状态可见

### Wave 6：事件、安全、部署

任务：

- WebSocket 用户过滤
- 安全响应头、CSP、Origin 检查
- 同源反向代理配置、Cookie 和 WebSocket 转发验收
- 登录/验证码/申请/反馈限流
- 依赖审计和 SBOM
- Bilibili 凭证版本化、轮换重连和登出停采
- WebSocket 会话与权限版本绑定、强制断开和重连测试
- 部署文档、备份和回滚文档
- CI 全量测试

验收：

- 未订阅主播事件不会推送给用户
- CSRF、越权、暴力破解、文件外链测试通过
- 生产同源访问、Cookie 写入和 WebSocket 转发测试通过
- 旧 API 在 Web 生产中不可绕过权限，关闭时返回 404
- Bilibili 凭证轮换后旧版本任务退出，新版本可重新鉴权并重连
- Bilibili 登出后 30 秒内停止所有采集器，旧 Cookie 和 token 不再被平台使用
- 会话撤销或账号禁用后 5 秒内关闭全部 WebSocket，客户端不能自动重连
- 权限撤销后受影响事件立即停止，客户端重新 bootstrap 后才能继续同步
- 健康检查、数据库完整性检查通过
- 迁移回滚演练通过

---

## 15. 验证计划

当前工作区禁止本机构建，因此所有构建和测试必须在 GitHub Actions 或用户指定的外部构建机执行。

### 15.1 单元测试

- 密码哈希和校验
- 验证码生成、过期、尝试次数、单次使用
- 会话创建、过期、撤销
- 角色判断
- 资源权限判断
- 申请状态机
- 审计事件规范化、HMAC 哈希链和检查点摘要
- 审计密钥轮换后旧记录仍可验证

### 15.2 集成测试

- 注册 -> 登录 -> 退出
- 忘记密码 -> 重置 -> 旧会话失效
- 管理员 setup -> 普通用户注册
- 用户申请 -> 管理员通过 -> 授权生效
- 管理员撤销 -> 维护权限失效
- 用户禁用后立即无法登录，恢复后旧会话不能复活
- 用户注销后有效维护授权和订阅失效，历史审计和反馈关联仍可查询
- 最后一个有效管理员不能被禁用或删除
- 普通连接无法更新或删除审计记录
- 哈希链断裂、检查点不一致和归档包损坏能被检测
- 审计归档导出、验证和清理流程可恢复
- 同一主播多个维护员并发修改，只有一个 revision 成功，另一个收到 409
- 撤销维护员后，其离线队列中的 mutation 被拒绝
- 用户 A / 用户 B 数据隔离
- 同一浏览器 A 退出后 B 登录，B 不继承 A 的设备、ACK 或同步游标
- 账号切换后 WebSocket 断开并按新账号权限重新建立
- 会话撤销或账号禁用后，现有 WebSocket 在 5 秒内以 `4401` 关闭且不能自动重连
- 撤销维护权后，受影响连接以 `4403` 关闭或收到 `auth_context_changed`，旧游标不能继续消费
- 退出或切换账号后，当前账号的 IndexedDB 和 CacheStorage 不可被下一账号读取
- 离线启动且无有效会话时，不展示受保护的缓存数据
- 未上架主播订阅失败
- Bilibili Cookie 轮换后运行中采集器断开并使用新版本重连
- Bilibili 登出后停止新任务，现有采集器在 30 秒内退出且不能提交旧版本结果
- AI 密钥写入后不回显
- 公告发布和撤回
- 公告已读状态按用户隔离
- 反馈回复和状态变化
- 反馈回复只生成站内通知且只对反馈所有者可见
- 公告、反馈回复和审核进度不调用邮件发送器

### 15.3 E2E

至少覆盖：

1. 普通用户注册、登录、订阅、查看日程。
2. 普通用户申请不在列表的主播。
3. 管理员审核申请，主播上架并授予维护权。
4. 维护员修改指定主播日程。
5. 管理员在审计工作台看到变更。
6. 普通用户提交反馈，管理员回复。
7. 无权限用户访问管理端被拒绝。
8. 越权访问其他用户反馈被拒绝。

### 15.4 安全测试

- 用户 A 读取/修改用户 B 资源
- 修改 `userId`、`streamerId`、`scheduleId` 的 IDOR 测试
- Service Worker 不缓存 API、反馈正文和审计详情
- 浏览器缓存跨账号读取测试
- mutation 重放、跨用户复用和请求指纹不一致测试
- CSRF 缺失/错误 token
- 伪造管理员角色
- 直接修改、删除审计记录或替换哈希链
- 伪造、重放或删除每日审计检查点
- 旧 Token 绕过
- 验证码暴力尝试
- 人机验证 token 重用、伪造和服务端验证失败
- 登录暴力尝试
- 邮件轰炸、验证码重放和重置令牌重用
- 邮件服务商故障时不绕过验证
- 申请伪造 B 站主播
- 公告和反馈 XSS
- AI 密钥日志泄露扫描
- Bilibili Cookie、二维码登录密钥和直播 token 日志泄露扫描
- Bilibili 凭证版本变化后旧连接不能续期、重连或写入
- WebSocket 未订阅主播事件过滤
- 跨用户读取、修改通知和公告已读状态
- 公告、反馈回复和审核进度误触发邮件
- 会话撤销后旧 WebSocket 不能继续接收事件或绕过重连校验
- 权限撤销后旧连接不能继续接收被授权主播事件

### 15.5 数据库迁移

- 使用旧版数据库 fixture 执行迁移
- 迁移前后订阅、日程、事件数量对比
- 外键和唯一索引检查
- SQLite `integrity_check`
- 迁移失败回滚
- 备份文件恢复演练

---

## 16. 风险与缓解

| 风险 | 影响 | 缓解 |
|---|---|---|
| 修改现有单用户 API 导致桌面端回归 | 高 | 新增 `/api/web/v1`，旧 API 先兼容；Web 生产关闭旧 Token |
| 只在前端隐藏管理入口 | 高 | 所有权限在 Axum 服务端强制检查 |
| 用户订阅数据被越权读取 | 高 | 查询一律绑定当前用户；增加 IDOR 测试 |
| WebSocket 广播泄露数据 | 高 | 事件按用户订阅和维护授权过滤 |
| AI 密钥泄露 | 高 | AES-GCM、掩码、日志脱敏、最小权限 |
| 验证码和登录接口被刷 | 中高 | 验证码、IP、邮箱、账号多维限流 |
| SMTP 邮件进入垃圾箱 | 中 | SPF、DKIM、DMARC、发信域名监控 |
| 用户申请伪造主播 | 中 | 服务端 B 站解析，管理员人工审核 |
| 多用户增长后 SQLite 写入竞争 | 中 | 单实例控制；规模扩大后迁移 PostgreSQL/Redis |
| 现有分支未提交改动被覆盖 | 高 | 不触碰当前改动；确认后在新分支增量修改 |
| 本机构建违反仓库约束 | 高 | 所有验证在 CI 或外部构建机执行 |

---

## 17. 默认决定与实施前配置

### 默认决定

1. 主播日程按主播共享，用户只隔离订阅和个人数据。
2. 在被管理员通过后，主播进入目录并自动授予申请人维护权。
3. 审核通过时默认自动订阅该主播。
4. Web 端使用 HttpOnly 会话 Cookie 和 CSRF，不使用 localStorage 长期令牌。
5. 面向海外或全球用户时，人机验证默认使用 Cloudflare Turnstile；服务端验证失败或服务不可用时不允许绕过。
6. 邮件通过可替换抽象发送，默认 Resend HTTP API，SMTP/SES 作为兼容实现；发信域名必须配置 SPF、DKIM、DMARC。
7. v1 继续使用 SQLite，单实例部署；多实例和 PostgreSQL 作为后续演进。
8. 桌面端多用户账号迁移不在 v1 范围内，保留兼容路径。
9. Bilibili 登录凭证为平台级共享集成，仅管理员可登录、轮换或登出；普通用户不绑定自己的 B 站账号。
10. Web 设备身份、同步游标和本地缓存均按账号隔离；切换账号必须重建同步上下文。
11. v1 的 PWA 离线能力只覆盖应用壳和静态资源，不提供受保护业务数据的离线查看；API 响应不进入 Service Worker 缓存。
12. v1 生产环境强制同源部署；跨域前后端分离不属于 v1 支持范围。
13. Web 离线写入的幂等唯一键为 `(user_id, mutation_id)`，审计记录同时保存用户 ID 和设备 ID。
14. 首个管理员使用一次性 setup 令牌创建，成功后永久关闭；全部管理员失效时只允许本机 CLI 恢复，公网不提供恢复管理员接口。
15. Web 生产默认关闭旧 `/api/*` 和全局 `OSHICAL_API_TOKEN`；旧 Token 不得映射管理员或绕过 Web 资源权限。
16. 同一主播允许存在多个有效维护员；并发写入使用 revision 乐观锁，冲突不覆盖。
17. 主播下架后保留已有订阅者的只读历史，停止刷新和采集；归档是单独的隐藏/清理操作。
18. 申请审核通过后默认订阅该主播；已有订阅时保留用户偏好，取消订阅不影响维护授权。
19. 主要用户为海外或全球用户，默认 Turnstile + Resend；厂商仅通过适配层接入，可在不修改业务逻辑的情况下替换。
20. 用户禁用保留数据但撤销会话；用户注销采用软删除、匿名化和授权/订阅失效；审计记录按保留期归档。
21. 主播维护员只能维护共享日程和查看自己的记录，不能查看订阅用户、通知偏好或其他用户反馈；这些数据仅管理员可访问。
22. Bilibili 凭证按版本管理；轮换后运行中采集器主动重连，登出时停止新任务并在 30 秒内安全停采，旧凭证和旧 token 不再被平台使用。
23. WebSocket 绑定会话和权限版本；会话撤销或账号禁用后 5 秒内强制断开，权限撤销后停止受影响事件并要求重新 bootstrap。
24. v1 仅账号安全类消息发送邮件；公告、主播动态、审核进度和反馈回复只做站内通知，公告已读状态按用户隔离。
25. 审计日志采用追加式 HMAC 哈希链和每日签名检查点；SQLite 热库保留 180 天，签名冷归档最多保留 365 天。

### 部署前需提供

以下外部配置不阻塞设计定稿，但必须在生产发布前提供并完成验收：

- Cloudflare Turnstile 的 site key 和 secret key。
- Resend 或 SES 账号、发信域名及发件人地址。
- SPF、DKIM、DMARC 的 DNS 记录配置权限。
- 如使用 SMTP 兼容服务，提供 host、port、用户名、密码和 TLS 配置。
- 管理端通知只做站内状态；未来如启用业务邮件，需要单独取得用户同意并配置退订机制。
- 生产环境必须提供独立审计 HMAC 密钥和每日检查点存储；未配置时不得宣称满足审计防篡改要求。

---

## 18. 完成定义

满足以下条件才可宣称多用户网页端 v1 完成：

- 普通用户可注册、登录、找回密码，且注册流程包含服务端 Turnstile 校验和邮件验证码。
- 管理员可管理用户、主播目录、AI 密钥、公告和反馈。
- 禁用、注销和恢复操作符合数据保留规则，且不会删除必要审计记录。
- 维护员无法通过 API、同步事件或 WebSocket 获取订阅者名单、通知偏好或其他用户反馈。
- 用户可订阅已上架主播。
- 用户可申请不在目录中的主播。
- 管理员审核通过后，申请人和主播之间的维护授权真实生效。
- 普通用户不能读取其他用户数据。
- 同一浏览器的不同账号不能互相继承设备身份、同步游标或本地缓存。
- 未通过在线会话和权限校验时不能展示受保护的离线缓存。
- 生产环境网页、API 和 WebSocket 同源，Cookie 和 CSRF 校验正常。
- 首个管理员 setup 只能成功一次，全部管理员失效时可通过本机 CLI 恢复且公网无恢复入口。
- Web 生产关闭旧 API，旧 Token 不能绕过新权限系统。
- 同一主播支持多个维护员，且并发修改不会互相覆盖。
- 主播下架后已有订阅者只能读取历史，不能继续刷新或写入。
- 审核通过后申请人默认订阅该主播，取消订阅不影响维护授权。
- 归档内容不会通过目录、日程或 WebSocket 泄露给普通用户。
- 维护员不能修改未授权主播。
- 撤销授权后立即生效。
- 每次日程变更可追溯到具体维护人、用户 ID 和设备 ID。
- 同一 mutation 重放不会产生重复写入或重复通知。
- WebSocket 不泄露未授权主播事件。
- AI 密钥不回显、不进入日志。
- Bilibili 凭证轮换时运行中采集器使用新版本重连；登出后 30 秒内停采，旧凭证和旧 token 不再被平台使用。
- 会话撤销或账号禁用后 5 秒内关闭全部 WebSocket；权限撤销后受影响事件立即停止，客户端重新 bootstrap。
- 公告、审核进度和反馈回复只生成站内通知，不发送业务邮件；公告已读状态按账号隔离。
- 审计记录只能追加，哈希链和每日签名检查点可验证，热库与冷归档按保留期执行。
- 数据库迁移可回退。
- CI 中的单元、集成、E2E、安全和迁移测试全部通过。
- 外部构建机或 CI 产出部署包，并有备份、回滚和监控说明。

---

## 19. 当前执行状态

- 本文已完成方案整理并形成 v1 设计基线。
- 已确认 Bilibili 小号由管理员统一登录，作为平台级共享集成。
- 已确认 Bilibili 凭证版本化：轮换时运行中采集器主动重连，登出时停止新任务并在 30 秒内安全停采。
- 已确认 WebSocket 绑定会话和权限版本：撤销会话或禁用账号后 5 秒内强制断开，撤销权限后停止相关事件并要求重新 bootstrap。
- 已确认 v1 只有账号安全类消息发送邮件，公告、审核进度和反馈回复只做站内通知。
- 已确认审计日志使用追加式 HMAC 哈希链和每日签名检查点，热库保留 180 天、冷归档最多 365 天。
- 已确认 Web 设备身份、同步游标和本地缓存按账号隔离，切换账号强制重建同步上下文。
- 已确认 v1 不提供受保护业务数据的离线查看，PWA 仅离线应用壳和静态资源。
- 已确认 v1 生产环境强制同源部署，跨域前后端分离不在 v1 支持范围。
- 已确认 Web 离线写入使用账号级幂等键，并同时记录用户与设备审计身份。
- 已确认首个管理员使用一次性 setup 令牌，全部管理员失效时只通过本机 CLI 恢复。
- 已确认 Web 生产关闭旧 API 和全局 Bearer Token，旧 Token 不得绕过新权限系统。
- 已确认同一主播允许多个维护员，共享日程使用 revision 乐观锁避免覆盖。
- 已确认主播下架后已有订阅者保留只读历史，归档使用独立操作。
- 已确认申请审核通过后默认订阅主播，且取消订阅不影响维护授权。
- 已确认主要用户为海外/全球，默认 Turnstile + Resend，并保留可替换适配层。
- 已确认用户禁用保留数据但撤销会话；注销采用软删除、匿名化和授权/订阅失效。
- 已确认主播维护员不能查看订阅用户、通知偏好或其他用户反馈，这些数据仅管理员可访问。
- 25 项默认设计决定已确认，当前没有未决的产品或安全设计问题。
- 剩余事项均为生产外部配置、数据备份和 CI/外部构建机验证，不构成 Wave 1 的设计阻塞。
- 本轮只修改设计文档，未修改源代码，未执行本机构建、测试或运行服务。
- 下一步可从 Wave 1 开始；所有构建、测试和产物验证必须交由 CI 或用户指定的外部构建机执行。

---

## 20. 实现落地记录（v1 代码完成）

Wave 1–6 的代码已全部落地，实现约定见 `docs/24-web-implementation-contract.md`，部署与运维见
`docs/25-web-deployment.md`。本节只记录「做到哪、到哪里验、还差什么」。

### 20.1 新增模块

| 层 | 文件 | 内容 |
|---|---|---|
| core | `crates/core/src/web/mod.rs` | 共享记录、DTO、常量、审计规范化与 HMAC 哈希链、口令/邮箱校验 |
| core | `crates/core/src/web/schema.rs` | `web_multiuser_v1` 全部 DDL、审计触发器、设置种子、`initialize_web` |
| core | `crates/core/src/web/password.rs` | Argon2id 口令、HMAC 令牌指纹、OTP、常量时间比较 |
| core | `crates/core/src/store/web_tx.rs` | `BEGIN IMMEDIATE`、权限版本、变更流、通知、审计追加 |
| core | `crates/core/src/store/web_auth.rs` | 用户、会话、验证码、设备、幂等回执 |
| core | `crates/core/src/store/web_catalog.rs` | 目录、维护授权、订阅、变更读取、权限快照 |
| core | `crates/core/src/store/web_applications.rs` | 申请状态机与「审核通过」单事务 |
| core | `crates/core/src/store/web_audit.rs` | 审计追加/查询/链验证/检查点 |
| core | `crates/core/src/store/web_content.rs` | 公告、通知、反馈、AI 凭据、活动流 |
| core | `crates/core/src/store/web_schedule.rs` / `web_notify.rs` | 带审计的日程写路径、批量通知落库 |
| server | `server/src/web/{mod,error,config,cookies,session,access}.rs` | 路由装配、错误码映射、同源与 Cookie、会话中间件 |
| server | `server/src/web/{auth,captcha,email}.rs` | 认证 16 个接口、Turnstile 校验、Resend 发信 |
| server | `server/src/web/{api_user,ws}.rs` | 用户端 30 个接口、WebSocket 推送与权限复核 |
| server | `server/src/web/api_admin.rs` | 管理端 39 个接口 |
| frontend | `web.html` + `src/web/**` | 独立 Web 入口：22 个页面、hash 路由、会话与同步上下文 |
| 工具 | `scripts/web_schema_lint.py` | 静态建库并校验所有 SQL 的表列引用（CI 步骤） |

### 20.2 与设计文档的偏差（均按「更安全 / 更可用」方向落地）

1. **主播起行**：`POST /admin/catalog` 与 `.../approve` 接受 `streamerId` 或 `mid` 二选一；只给
   `mid` 时服务端先确保 `streamers` 行存在再落目录，否则全新部署无法上架首个主播（见 §9.4）。
2. **日程写路径审计**：旧 `service.create_schedule` 系列不带审计，Web 端改走
   `store.create_web_schedule/update_web_schedule/delete_web_schedule`，在同一事务内写变更流与
   `schedule.create|update|delete` 审计。
3. **WebSocket Origin**：升级请求是 GET，绕过会话中间件的不安全方法校验，因此 `ws` 在
   `on_upgrade` 前自行调用 `session::origin_allowed`。
4. **旧单用户方法改名**：`store.add_subscription` / `update_subscription` 让位给带 `user_id` 的
   Web 版本，旧方法改名为 `add_streamer_subscription` / `update_streamer_subscription`。
5. **重置验证码有效期**：实现取设计文档的 15 分钟（契约草稿曾写 10 分钟）。

### 20.3 已验证 / 待验证

本地在禁止构建的约束下只做了静态验证：

- `rustfmt --check`：改动文件全部通过；
- `tsc --noEmit -p tsconfig.app.json`：0 error（`strict` + `noUnusedLocals` 全开）；
- `node scripts/web_schema_lint.py`：46 张表、618 处列引用全部命中；
- 手写脚本比对 1084 处 `store.<method>(` / `self.<method>(` 调用与定义，参数个数 0 异常；
- 73 条服务端路由与 73 条客户端路径一一对应，86 个 handler 引用全部可解析。

**仍需 CI 完成**：`cargo fmt --check`、`cargo clippy -D warnings`、`cargo test --workspace`、
`npm run test:web`、`npm run build:web`、`npm run build:webapp`，以及 §15 列出的集成/安全/E2E 用例。
本工作区按 `AGENTS.md` 不得本机构建，因此编译通过与否以 CI 结果为准。

### 20.4 上线前仍需人工提供

Turnstile site/secret、Resend 账号与发信域名（SPF/DKIM/DMARC）、独立 `OSHICAL_AUDIT_HMAC_KEY`、
检查点与冷归档存储路径、生产 `OSHICAL_SECRETS_KEY` 与 `OSHICAL_PUBLIC_ORIGIN`。未配置上述项时，
验证码/邮件类接口按设计返回 `503`，审计检查点不写入 —— 这是预期行为，不是缺陷。
### 20.5 本机构建与冒烟验证记录（用户授权后补做）

用户在当次会话授权本机构建（`AGENTS.md` 例外条款），产物输出到工作区内的 `target/`、`dist-web/`。
结果如下（首次真实编译暴露并修掉了 4 类问题，见 20.6）：

| 项目 | 结果 |
| --- | --- |
| `cargo check --workspace --all-targets` | 通过（首跑 43 error → 48 error → 4 error → 0） |
| `cargo fmt --all -- --check` | 通过 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 通过（含 `clippy --fix` 处理的 6 类 lint） |
| `cargo test --workspace --no-fail-fast` | 通过：core 208 + 集成 23、server 63 + 集成 11 + sync 14，0 failed |
| `npx tsc -b` | 通过 |
| `node --experimental-strip-types --test scripts/*.test.ts` | 39 passed（修正了一条与 `quickFilter` 语义不符的旧断言） |
| `python scripts/web_schema_lint.py` | 46 表 / 618 列引用通过 |
| `npm run build:webapp` | `dist-web/` 产出（44 modules，JS 331.88 kB / gzip 95.7 kB） |

端到端冒烟（真实 HTTP，全新库，`OSHICAL_LEGACY_API_ENABLED=false`）分三轮覆盖：

1. **初始化与认证**：`/auth-config`、`/setup/status` → `POST /setup/admin` 建首管理员 → `/auth/me` → 改名（无 CSRF 403、带 CSRF 200）→ 再次 setup 409 `SETUP_CLOSED`；注册验证码请求 200、错码 400 `AUTH_CODE_INVALID`。
2. **目录、订阅、申请、审核、同步**：`/catalog` → 订阅（同 `mutationId` 重放返回同一结果，幂等回执生效）→ 过期 `revision` 写被 409 `REVISION_CONFLICT` 拒绝 → 日程创建/查询 → 提交主播申请 → 重复申请 409 → 管理员 `approve` 后同一事务内完成「主播建档 + 授权 + 默认订阅 + 申请状态 + 通知 + 变更 + 审计」（`canonicalStreamerId` 返回、`/me/managed-streamers` 出现授权）→ `/sync/changes`、`/sync/ack`、`/me/devices` → `/admin/audit/verify` 返回 `{ok:true, checked:18}`。
3. **普通用户 + RBAC + 通知 + WebSocket**：注册新用户 → 普通用户访问 `/admin/*` 全部 403 `PERMISSION_DENIED` → 申请 `request-info` / 补充 / 取消 全链路 200 → 反馈工单创建、管理员回复、用户收到 `feedback_reply` 与 `application_update` 两条站内通知 → WebSocket `hello` 握手、公告发布实时推送 `changes` 帧 → 登出后 `/auth/me` 401。

### 20.6 首轮真实编译与冒烟修掉的问题

1. **缺失导入**：`api_admin.rs` 缺 `use axum::Json;`、`auth.rs` 缺 `web_ok`（43 error）。
2. **handler 提取器类型私有**：`api_user.rs` / `api_admin.rs` 的 34 个 `*Query` / `*Body` 结构体需要 `pub`，否则 axum 路由注册报 `private type`（48 error）。
3. **旧接口同名冲突残留**：`server/tests/api.rs`、`server/tests/sync_api.rs` 仍在调用改名前的 `add_subscription(&AddSubscription{..})`，需要改成 `add_streamer_subscription`（4 error）。
4. **CSRF 轮换未落到客户端（真实功能缺陷）**：`GET /auth/me` 每次都会轮换 CSRF 并把新明文放在 `X-CSRF-Token` 响应头（明文不落库，刷新页面只能靠它补齐），但 `src/web/lib/api.ts` 只从会话状态取令牌 → 页面刷新后所有写请求 403 `CSRF_INVALID`。已改为「会话态优先、响应头轮换值兜底」，并在登出/会话失效时清空兜底值。

另修：`approve` 只给 `mid` 时用申请自带的昵称/头像/MID 作缺省值（原先 400）；`resolve_streamer_id` 建档时昵称缺省用 MID；`Mailer::Disabled` 只在 debug 构建记录邮件正文（release 不再把验证码写进日志）。
### 20.7 登录落地页与外观主题（2026-12-06）

需求：日程作为登录后的第一屏；网页端配色允许用户自选。

- 落地页：`src/web/App.tsx` 的 `HOME_PATH` 由 `"/catalog"` 改为 `"/schedules"`；`LoginPage.tsx:50`、`RegisterPage.tsx:90` 成功后跳 `#/schedules`；`NotFound` 按钮文案改为「返回日程」；侧边栏「使用」分组顺序调整为 日程 → 目录 → 我的订阅 → …。根路径、未知路径、非管理员进 `#/admin/*` 的回落目标均为 `HOME_PATH`。
- 主题：新增 `src/web/lib/theme.tsx`（`ThemeProvider` / `useTheme()` / `ACCENT_PRESETS` / `THEME_MODES` / `applyTheme` / `readStoredTheme`）。
  - `mode`: `system | light | dark`，`system` 用 `matchMedia` 实时解析并在切换时解绑监听；
  - `accent`: `sakura | ocean | violet | forest | amber | custom`，`custom` 通过内联 `--custom-accent` + `color-mix(in oklab, …)` 派生强/弱两档；
  - 持久化：`localStorage["oshical.web.theme"]`，**不落库、不走接口**（纯展示偏好，避免为它加表与审计）。
- `src/web/web.css`：新增 `1b. 主题` 段——`:root[data-theme="dark"]` 与媒体查询块内容一致（后者改为 `:root:not([data-theme])` 仅作首帧兜底）；5 组主色预设各给浅/深两套 `--primary`/`--primary-strong`/`--primary-soft`/`--shadow-rgb`；新增 `.web-segmented`、`.web-swatch`、`.web-color`、`.web-theme-row` 控件样式。
- `src/web/pages/ProfilePage.tsx`：账号信息卡之后新增「外观」卡（深浅三态 + 5 色块 + 自定义取色器 + 恢复默认）。
- 验收（headless Edge + CDP，真实登录）：`#/` 落地到 `#/schedules`；`theme=dark & accent=ocean` 下 `--primary=#6ea8ff`、按钮/激活态/徽标全部跟随；`accent=custom & #7a5cff` 下 `--primary=#7a5cff`、`--primary-strong/soft` 由 `color-mix` 解析正确、取色器回显一致；`npx tsc -b` 0 error，`npm run build:webapp` 45 modules → `assets/index-DWeMthrl.js`。
### 20.8 日程页两种视图款式（2026-12-06）

需求：日程页要有和桌面客户端一样的两种款式。

- `src/web/pages/SchedulesPage.tsx` 重写渲染层，保留原有表单/写权限/幂等逻辑，新增 `viewMode: "timeline" | "grid"`：
  - 时间线：`HOUR_HEIGHT = 54px` 的小时刻度 + 每天一列；`layoutTimeline()` 把日程换算成当天分钟数，
    贪心分道（`laneEnds`），最多 3 道，重叠日程并排而不是互相压住；缺 `endAt` 按 60 分钟；
    首屏自动定位到当前时刻上方 90 分钟。
  - 网格：每天一列卡片堆叠，卡片三段式（时间 / 标题 + 主播 / 链接 + 操作），跨天标「次日」。
- 两套视图共用 7 天窗口与翻页（`dayOffset`，步长 7 天），视图偏好存 `localStorage["oshical.web.scheduleView"]`。
- 修复顺带的两个既有问题：日程卡片操作按钮此前没有容器约束（读权限/写权限卡片宽度不一致），
  改为「链接靠左 + 操作靠右」双容器；`<Field>` 并排的时间输入补 `.web-form__row`（两列 → 560px 以下单列）。
- 验收：`npx tsc -b` 0 error；`npm run build:webapp` 45 modules → `assets/index-CJSJc17Z.js`；
  headless Edge 实拍两种视图的浅色/深色共 4 张（`target/live/app_sched_{timeline,grid}{,_dark}.png`）。
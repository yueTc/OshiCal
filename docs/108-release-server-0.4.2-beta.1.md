# 推历 OshiCal 服务端 0.4.2-beta.1

## 本次更新

- 新增 `GET /api/live-revenue-summaries`，按北京时间窗口汇总主播库全部主播的日入、周入、月入和年收入。
- 接口接受 `dayFrom`、`weekFrom`、`monthFrom`、`yearFrom`，可选 `streamerId`；没有直播数据的主播返回四个周期零值。
- 汇总金额与直播场次详情使用相同的大航海通知对账口径，避免收入入口与场次详情金额不一致。
- 本次不包含数据库结构变更；服务器模式下需与桌面端 `0.4.2-beta.1` 同步升级。

## 下载、升级与回退

- 这是测试版，标签为 `server-v0.4.2-beta.1`。容器镜像发布到 `ghcr.io/yuetc/oshical-server:0.4.2-beta.1` 和 `beta`，同时发布 `server-beta` 更新清单；不会覆盖正式版 `latest` 或 `server-latest`。
- 独立部署可下载 Linux x86_64 `oshical-server-0.4.2-beta.1-linux-x86_64.tar.gz` 或 Windows x86_64 `oshical-server-0.4.2-beta.1-windows-x86_64.zip`，并使用随附 SHA-256 文件校验。
- 升级前建议备份 SQLite 数据库、主密钥、`.env` 和更新代理配置。如需回退，可固定回 `0.4.1` 镜像或运行包；本次无 schema 变更。
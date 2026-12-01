# 推历 OshiCal 服务端 0.4.1-beta.4 测试版

B 站直播采集新增大航海对账明细，保留 `GUARD_BUY` 和两种 Toast 消息的上报金额、UID、等级、时间和支付流水号等可用字段。舰长营收继续按 `GUARD_BUY` 计入。`docs/guard-reconciliation.sql` 可按场次对照不同消息的金额，并标注无法唯一配对的记录。核实实付或红包来源需要相应凭据。

容器可使用 `ghcr.io/yuetc/oshical-server:0.4.1-beta.4`，或使用 `server-beta` 更新清单。独立部署可下载 Linux 和 Windows x86_64 运行包及 SHA-256 校验文件。升级前请备份数据库与主密钥。启动时自动迁移，新增字段从升级后开始采集。

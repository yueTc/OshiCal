# 推历 OshiCal 桌面端 0.4.1-beta.4 测试版

本地采集 B 站直播数据时，按场次保存 `GUARD_BUY`、`USER_TOAST_MSG` 和 `USER_TOAST_MSG_V2`，记录平台上报的价格、数量、UID、时间和支付流水号等可用字段。舰长营收继续按 `GUARD_BUY` 计入，Toast 消息供对账查询使用。服务器模式请同步升级负责采集的服务端。

在「设置 → 软件更新」选择测试版，或下载 Windows x64 安装包 `OshiCal_0.4.1-beta.4_x64-setup.exe`。启动时自动更新数据库结构，新增字段从升级后开始采集。可用 `docs/guard-reconciliation.sql` 按场次对照平台上报值，核实实付仍需订单凭据。

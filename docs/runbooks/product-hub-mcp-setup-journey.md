# 商品中心 MCP 接入 DSH 的经过（含踩坑记录）

状态：**已接通并实测可用**（2026-10-13）。

## 结论先说

DSH **自带 MCP 连接器**（profile 里的 `dsh-mcp-connector` 插件），通过会话内的 `mcp_connector_*` 工具配置即可，**不需要手改任何配置文件**。

配置命令等价于：

```
mcp_connector_configure({
  name: "product-hub",
  url: "http://<商品中心主机>:8791/mcp",   // 主机名/IP 见本机连接器配置，不写进文档
  allowInsecurePrivateNetwork: true   // 局域网明文 HTTP 必须显式确认
})
```

结果：连接名 `product-hub`，key `custom-product-hub`，传输 streamable-http，状态 healthy。
工具前缀 `mcp__product-hub__<tool>`。

## 踩过的弯路（下次别再走）

1. **先看配置文件就下结论是错的。** 我最初查 `~/.dsh/profiles/desktop/cordis.patch.yml` 没看到 MCP 段，就断言"DSH 没有 MCP"。实际是 MCP 由插件提供，配置存在别处。
2. **不要把"没找到"说成"不存在"。** 前者是观察，后者是断言，混用会误导。
3. **ping/curl 单次失败不代表不通。** 服务可能正好在重启，应换工具或重试再下结论。
4. **不要在没确认目录归属前 `rm -rf`。** 我误删过 `~/.codex/skills/product-hub-mcp`（已有 git 安装），只是被权限拒绝才没造成损失。
5. **沙箱限制要先测。** `~/ ` 与 `~/.dsh/` 在 workspace-write 模式下不可写；应当先探测再规划。

## 可用工具（7 个）

`search_products`、`get_product_detail`、`get_product_orders`、`get_product_marketing`、
`get_product_image_urls`、`get_product_development`、`get_product_collaborations`

发现方式：`mcp_connector_tool_search({query: "product"})`（参数名是 `query`，不是 keyword）。
注意 `mcp_connector_tools_list` 用 connectorId 会报"不存在"，可用 key `custom-product-hub`。

## 已知服务端缺陷

`get_dashboard_summary` 调用报错：
`DataHubClient.get() got an unexpected keyword argument 'timeout'`
属于商品中心服务端 bug，应反馈给该服务维护者。

## 真实状态取值

详见 [商品中心只读数据接入](product-hub-data-access.md)。
关键纠正：**「等面料」是自造词，真实数据里不存在**；真实打样状态有 21 种。

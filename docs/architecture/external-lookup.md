# 外部只读查询

页面用 `external_lookup` 声明查询块，`params.source` 填运维登记的来源名称，`params.sections` 按顺序填写 1–6 个已登记分区，`params.label` 可指定输入框标签。页面作者无权指定连接地址、工具、固定参数或展示字段。

已获授权的 AI 可通过通用工具 `oams_execute_declared_query` 执行已启用页面上的该模块。调用只提供页面编号、模块键和关键词；服务端重新验证页面查看权、部门访问范围、页面状态、运维登记来源、页面绑定及分区白名单，再复用同一查询与字段投影。应用票需另获 `queries:execute`；该范围不替代页面查看权，也不授予内部填报条目读取权。调用方不能指定上游地址、工具、参数或返回字段。

运维通过 `OAMS_EXTERNAL_SOURCES` 配置 JSON 对象。每个来源指定 Streamable HTTP MCP 地址和已确认只读的工具，并把来源限于明确的「部门编码/页面标识」。工具返回的记录数组由 `items_key` 指定，展示字段由 `sections` 逐列列出。例如：

```json
{
  "catalog": {
    "endpoint": "https://catalog.example.invalid/mcp",
    "tool": "search_catalog",
    "pages": ["SALES/catalog-search"],
    "query_arg": "q",
    "arguments": {"page_size": 12},
    "items_key": "items",
    "title_key": "name",
    "identifier_key": "code",
    "sections": {
      "stock": {"label": "库存信息", "columns": [
        {"key": "available", "label": "可用库存", "kind": "number"}
      ]}
    }
  }
}
```

只在已启用页面接受查询，调用者须同时有页面查看权和所属部门访问范围。单次最多展示 12 条，关键词最多 100 字。上游超时或失败会提示稍后重试，正常返回空数组会提示未找到匹配结果。数字零显示为 `0`，缺失数值显示「暂无数据」。结果响应禁止缓存，不写业务记录。

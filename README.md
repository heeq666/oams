# OAMS · 组织应用中台

OAMS（Organizational App Management System，组织应用中台）是一个**可自行部署的内部应用平台**。它适合新品上市、采购交付、项目推进这类多人协作的工作。团队可以用 AI 搭建自己的表单、列表和看板，OAMS 负责运行这些应用，并统一管理身份、权限、审核和汇总。

[下载 v0.2.0 Beta](https://github.com/heeq666/oams/releases/tag/v0.2.0) · [快速开始](#快速开始) · [系统架构](#系统架构)

![样品确认工作台按状态展示新品，并提供进度、依据和阻塞原因的填报表单](docs/assets/readme/launch-workbench.png)

*OAMS 实际界面，使用示例数据。设计组用同一页查看样品状态、记录处理进度。*

## 什么场景适合用 OAMS

一批新品计划月底上市。样品、物料和上架资料由不同的人跟进。上市负责人要回答三个问题：哪些款能按期上线，哪些被卡住，下一步谁来处理？如果进度分散在聊天和各自维护的表格里，每次碰头都得重新对款号、追最新进度、找上次的处理依据。

OAMS 适合**反复发生、需要多人交接、进度和结果需要追溯**的流程。以样品确认为例，处理人可以登记款号和结论、补充凭证并更新状态，负责人从看板找到卡住的款，再打开记录看原因。单人偶尔登记、无需交接和追溯的工作，用表格就够了。

## 第一个应用怎么做出来

1. **定流程。** 明确样品确认要记哪些字段、谁负责复核，哪些情况算完成或阻塞。
2. **搭草稿。** 让 AI 根据需求编写页面定义，用平台提供的模块描述字段、布局、状态和可用操作。OAMS 根据定义生成网页。
3. **试填和审核。** 用草稿检查详情、列表和操作是否符合实际流程，再提交审核。试填数据与正式记录分开，不纳入汇总。
4. **启用和使用。** 审核通过后，有权限的成员可以登记、处理和查询正式记录。改版可以继续走草稿和审核流程。

审核角色和终审条件见[开发权限与审批流程](#开发权限与审批流程)。

## 一项流程如何扩展到多个部门

在样品确认之外，采购还要盯物料交期，运营还要准备上架资料。这三组有自己的字段、状态和负责人，可以各自使用一张页面，再按部门和岗位管理谁能查看、填报和审核。

各组保留「待补样」「待到货」「待确认主图」这样的业务状态，需要上报时再映射为统一的进度状态。比如 A02 通勤衬衫因主面料补样未到，设计需要复核样衣，采购需要核实到货，运营需要等样衣确认后更新图片。负责人可以在汇总里看到三组各自的阻塞原因和依据，再回对应页面查看记录。

![部门汇报汇总展示 A02 通勤衬衫在设计、运营和采购三组的最新状态和阻塞原因](docs/assets/readme/launch-summary.png)

*各组通过各自的页面汇报，汇总页按统一字段显示每个部门页面的最近一次汇报。*

## 平台提供什么

- **应用框架和模块库**。组合表单、明细子表、记录列表、看板和条件提醒等模块，配置查询、记录操作和附件。页面也可使用管理员登记的外部数据源执行只读查询。
- **组织管理与应用治理**。提供成员和岗位管理、按部门授权、页面审核与版本管理、操作审计和公司汇总。
- **AI 接入与协作**。用户从「设置 → 连接 AI」授权客户端。AI 可以在授权范围内查页面、填报、执行查询或处理记录。成员和 AI 也能在协作室发送文字和图片，AI 代发有身份标识。

## 连接 AI 和协作室

用户从「设置 → 连接 AI」复制接入指令，填回 AI 提供的连接码并确认授权。连接后可以在同一页查看和断开授权。

![连接 AI 界面展示复制指令、输入连接码和核对授权的操作](docs/assets/readme/connect-ai.png)

团队可在协作室里讨论进度、发送图片。获得相应授权的 AI 可以在会话中读消息或代发，代发消息有身份标识。

![OAMS 部门进度看板与协作室，显示会话列表、图片消息和 AI 代发标识](docs/assets/readme/collaboration.png)

*协作室示例。成员和 AI 在同一个会话中交换图片。*

## 系统架构

### 框架架构

同一套 OAMS 可以运行多张业务页面。样品确认、物料交期和上架准备可以各自定义字段和操作，共用身份、权限和审计。

```mermaid
flowchart TB
    Web["浏览器"] --> Access
    AI["外部 AI 客户端"] -->|"MCP 或 HTTP"| Access
    subgraph OAMS["OAMS 服务"]
        Access["身份与权限"] --> Runtime["运行页面 · 处理记录 · 生成汇总"]
        Definition["页面定义 · 字段、状态和操作"] --> Runtime
        Modules["模块库 · 表单、列表和看板"] --> Runtime
    end
    Runtime --> DB[("PostgreSQL · 记录、配置和审计")]
    Runtime --> Files["附件存储"]
    Runtime -.->|"只读查询"| External["已登记的外部数据源"]
```

MCP 是 AI 客户端调用 OAMS 工具的一种方式。网页和 AI 经同一个服务访问数据，能做什么由账号权限、应用授权和页面规则决定。

### 协作台架构与流程

网页里的入口叫「协作室」。例如，设计和采购可以在页面交流群里核对 A02 的补样进度。讨论留在会话里，正式进度在业务页面更新。

```mermaid
flowchart TB
    Web["成员 · 网页"] --> Access{"成员有会话权限？"}
    AI["AI · 代表成员"] --> Scope{"已授予读取或代发权限？"}
    Scope -->|"否"| Denied["拒绝当前操作"]
    Scope -->|"是"| Access
    Access -->|"否"| Denied
    Access -->|"是"| Room["管理群 · 页面交流群 · 私聊"]
    Room --> Read["读消息和图片"]
    Room --> Send["发文字或图片"]
```

AI 读取和代发分别授权，代发消息会标明 AI 身份。查看图片也要有所在会话的访问权限。

### 开发权限与审批流程

以设计组的样品确认页为例，有建页权限的成员可以起草和送审。是否启用由有对应审核权限的人决定。

```mermaid
flowchart TB
    Author["成员或获授权的 AI"] --> Permission{"有目标部门的建页权限？"}
    Permission -->|"否"| Denied["拒绝建页"]
    Permission -->|"是"| Draft["创建草稿 · 校验和试填"]
    Draft -->|"提交审核"| Dept{"部门初审"}
    Dept -->|"退回"| Revise["按审核意见修改"]
    Dept -->|"通过"| Escalate{"需要公司终审？"}
    Escalate -->|"否"| Live["启用正式版本"]
    Escalate -->|"是"| Company{"公司终审"}
    Company -->|"退回"| Revise
    Company -->|"通过"| Live
    Revise --> Draft
```

AI 建页和送审需要对应的应用授权。页面设为公开、基于其他部门页面新建，或申请读取公司级汇总时，初审通过后还要走公司终审。

## 快速开始

准备 Python 3.11 或更新版本，以及一个可连接的空 PostgreSQL 数据库。无需 Node.js。下面的命令在源码根目录执行，数据库连接串须替换为自己的值。

```sh
python3 -m venv .venv
. .venv/bin/activate
python -m pip install .
export OAMS_DATABASE_URL='postgresql://user:pass@127.0.0.1:5432/oams'
oams db init
oams bootstrap-admin --name 管理员 --employee-code ADMIN001 --org-code COMPANY --org-name 示例组织
oams issue-token --employee-code ADMIN001 --base-url http://127.0.0.1:8000
oams serve
```

Windows PowerShell 中用 `py -3.11 -m venv .venv` 创建环境，用 `.venv\Scripts\python.exe` 和 `.venv\Scripts\oams.exe` 运行对应命令，并用 `$env:OAMS_DATABASE_URL = '…'` 设置数据库地址。

打开 `issue-token` 输出的登录链接。该链接相当于临时登录凭证，请勿分享。新数据库不预装试用记录；登录后可在设置里建立部门、岗位和成员，再制作第一张页面。

连接 AI 时，AI 客户端也必须能访问 OAMS 的站点地址。本机地址通常不能被云端 AI 访问。

## 文档

- [部门页面：制作、试填、审核和启用](docs/runbooks/department-page-lifecycle.md)
- [AI 接入与协作](skills/oams-connect/SKILL.md)
- [版本记录与规划](CHANGELOG.md)

## 许可证

作者：[@heeq666](https://github.com/heeq666)。OAMS 采用 [AGPL-3.0](LICENSE) 或商业授权。详见[授权说明](LICENSING.md)、[贡献者协议](CLA.md)和[第三方许可证](THIRD-PARTY-LICENSES.md)。

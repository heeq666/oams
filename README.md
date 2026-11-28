# OAMS · 组织应用中台

OAMS（Organizational App Management System）是一个可自行部署的**组织内部应用平台**。各部门可以用 AI 把自己的工作流程做成业务应用，比如报修工单、采购台账和项目进度看板。部门决定表单收什么、记录怎么处理、看板怎么展示。OAMS 负责运行这些应用，统一管理成员身份、部门和岗位权限、上线审核和操作审计。

一套 OAMS 可以运行多个部门的应用。各部门保留自己的字段和流程，组织按统一口径汇总需要上报的数据。AI 可以帮忙制作应用，也能在用户授权后查记录、填报或协作。

[下载 OAMS v0.2.0 Beta](https://github.com/heeq666/oams/releases/tag/v0.2.0)

## 一张报修工单怎么从想法变成应用

1. **部门定流程。** 运维部门告诉 AI 要收集设备、故障和现场照片，并希望用看板跟踪「待接单」「处理中」「已修复」。
2. **AI 搭页面。** AI 用 OAMS 的表单、记录列表、详情和看板模块写出页面定义。页面定义描述字段、布局、可执行的操作和汇总规则，由 OAMS 读取并生成网页。
3. **审核后启用。** 部门先用草稿试填，再提交审核。页面启用后，有权限的成员可以提交工单、查记录或更新处理状态。试填记录与正式记录分开，不计入汇总。
4. **组织统一管理。** 管理员按部门和岗位管理谁能看、谁能填、谁能审核。各部门可以保留自己的状态叫法，把需要汇总的字段和状态映射到统一口径，管理者便能在权限范围内看进展和追溯来源。

## 平台提供什么

- **应用框架和模块库**。组合表单、明细子表、记录列表、看板和条件提醒等模块，配置查询、记录操作和附件。页面也可使用管理员登记的外部数据源执行只读查询。
- **组织管理与应用治理**。提供成员和岗位管理、按部门授权、页面审核与版本管理、操作审计和公司汇总。
- **AI 接入与协作**。用户从「设置 → 连接 AI」授权客户端。AI 可以在授权范围内查页面、填报、执行查询或处理记录。成员和 AI 也能在协作室发送文字和图片，AI 代发有身份标识。

## 本机试用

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

# OAMS · 组织应用中台

OAMS 是一个可自行部署的部门应用平台。部门可以用 AI 制作业务页面，经过审核后投入使用；组织统一管理成员权限、数据范围和汇总口径。

**当前版本：v0.2.0，面向小范围试用。**

- **部门应用**：制作页面、试填、送审，启用后录入和查询记录。
- **组织管理**：按部门和岗位授予权限，查看工作进度与汇总。
- **AI 协作**：从「设置 → 连接 AI」发起接入，在 OAMS 确认授权；协作室支持文字和图片。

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

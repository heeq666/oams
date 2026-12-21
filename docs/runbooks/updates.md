# 站内更新与更新公告

OAMS 的版本更新分三层：**版本检查**、**受管部署执行更新**、**更新公告**。默认只在页面提示新版本；只有受管布局（有发布目录、由 `oams-run` 守护）才能在浏览器里点「更新」。

## 1. 版本号

版本号在构建时写入二进制：

```sh
OAMS_RELEASE_VERSION=0.2.1 OAMS_BUILD_ID=$(git rev-parse --short HEAD) cargo build --release
```

两个变量都通过 `option_env!` 编译进去；不设时版本是 `0.2.0`、构建标记是 `dev`。当前版本和构建标记在「版本与更新」页、`GET /api/version` 都能看到。

## 2. 更新源

`OAMS_UPDATE_FEED` 指向一个 JSON，本机路径或 `http(s)` 都行：

```json
{
  "version": "0.2.1",
  "released_at": "2026-12-08",
  "notes": "第一段说明。\n\n第二段说明。",
  "url": "oams-server-0.2.1",
  "sha256": "64 位十六进制摘要"
}
```

| 字段 | 说明 |
| --- | --- |
| `version` | 新版本号；必须大于正在运行的版本才会显示「发现新版本」 |
| `released_at` | 发布日期，只用于展示 |
| `notes` | 变更说明；更新成功后原样写成一条系统公告，空行分段 |
| `url` | 安装包位置：http(s)、绝对路径，或相对路径。更新源是 http(s) 时，相对路径按 `index.json` 的地址解析（例如清单在 `https://host/releases/latest/download/index.json`、`url` 写 `oams-server-0.2.39.exe`，实际下载 `https://host/releases/latest/download/oams-server-0.2.39.exe`）；本地文件更新源按清单所在目录解析 |
| `sha256` | **必填**。没有摘要或摘要不符一律拒绝安装，这是整条更新链的信任根 |

结果缓存 30 秒；手动点更新时强制重新拉取。

## 3. 受管布局

```
$OAMS_HOME/
├── env                      # 600，数据库、密钥、更新源
├── current -> releases/0.2.0
├── releases/
│   ├── 0.2.0/oams-server
│   └── 0.2.1/oams-server
└── feed/index.json
```

`env` 例：

```sh
export OAMS_DATABASE_URL='postgresql://oams:***@127.0.0.1:55433/oams'
export OAMS_SECRET_KEY='<32 字节以上随机串>'
export OAMS_RUST_BIND='127.0.0.1:19080'
export OAMS_HOME="$HOME/.oams"
export OAMS_UPDATE_FEED="$OAMS_HOME/feed/index.json"
```

启动：

```sh
OAMS_HOME="$HOME/.oams" ./rust/scripts/oams-run.sh
```

`oams-run.sh` 在二进制退出后 0.5 秒重新拉起；退出码 0 表示正常停机，不再拉起；站内更新用退出码 3 让守护脚本换到新版本。没有 `OAMS_HOME` 的部署照常提示新版本，但不显示更新按钮。

开机自启（macOS launchd）把下面这份放到 `~/Library/LaunchAgents/com.oams.server.plist`，再 `launchctl load`：

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>com.oams.server</string>
  <key>ProgramArguments</key>
  <array><string>/bin/sh</string><string>-lc</string>
    <string>exec "$HOME/.oams/run.sh"</string></array>
  <key>EnvironmentVariables</key>
  <dict><key>OAMS_HOME</key><string>/Users/<你>/.oams</string></dict>
  <key>KeepAlive</key><true/>
  <key>RunAtLoad</key><true/>
  <key>StandardOutPath</key><string>/Users/<你>/.oams/logs/out.log</string>
  <key>StandardErrorPath</key><string>/Users/<你>/.oams/logs/err.log</string>
</dict></plist>
```

Linux 用 systemd 的 `Restart=always` 包一层同样的脚本即可。

### 3.1 Windows 受管布局（NSSM）

Windows 上 `current` 是**真实目录**，不是符号链接（服务账户通常没有创建符号链接的权限），也不需要额外的 `oams-run.ps1` 守护脚本：

```
D:\oams\                         # OAMS_HOME
├── current\
│   └── oams-server.exe           # NSSM 的 AppPath 固定指向这里
├── releases\
│   ├── 0.2.39\oams-server.exe    # 每个版本校验后归档一份，回滚用
│   └── 0.2.40\oams-server.exe
├── app\                          # 迁移前旧单 exe 部署，保留作备份
├── backups\  data\  uploads\
└── feed\index.json               # 可选：仅当使用本地文件更新源
```

**更新并重启的配合方式**

1. 公司管理员点「更新到 x.y.z 并重启」。
2. 进程下载安装包并核对 `sha256`，先写入 `D:\oams\releases\<新版本>\oams-server.exe`。
3. 把新 exe 复制到 `current\.oams-server.next`；把正在运行的 `current\oams-server.exe` 改名为 `current\oams-server.previous.exe`（Windows 允许改名正在运行的 exe），再把 `.next` 改名为 `current\oams-server.exe`。任何一步失败都会保留旧进程/恢复旧文件，并把失败原因写进更新记录。
4. 进程记审计与系统公告后，以退出码 `3` 退出；NSSM 的 `AppExit Default Restart` 重新拉起同一个固定路径 `current\oams-server.exe`，新版启动后把更新记录收尾为 `done`，浏览器轮询看到新版本后自动刷新。

**NSSM 配置**（管理员 PowerShell / cmd；保留原有数据库、密钥等环境变量和日志轮转配置）：

```powershell
nssm set OAMSRust AppPath D:\oams\current\oams-server.exe
nssm set OAMSRust AppDirectory D:\oams
nssm set OAMSRust AppExit Default Restart
nssm set OAMSRust AppRestartDelay 1000
```

环境变量在原有 `AppEnvironmentExtra` 基础上**追加**两行，不要清空原来的 `OAMS_DATABASE_URL`、`OAMS_SECRET_KEY`、`OAMS_RUST_BIND`、`OAMS_BASE_URL` 等：

```
OAMS_HOME=D:\oams
OAMS_UPDATE_FEED=https://github.com/heeq666/oams/releases/latest/download/index.json
```

`nssm edit OAMSRust` 的 Environment 页可逐行编辑；命令行设置时先 `nssm get OAMSRust AppEnvironmentExtra` 确认现有内容，再把原有每行和这两行一起传给 `nssm set OAMSRust AppEnvironmentExtra ...`。服务账户需要对 `D:\oams`（至少 `current`、`releases`、日志目录）有修改权限，并需要能访问 HTTPS 更新源。

**从旧的单 exe 部署迁移（一次性）**

旧版 `0.2.37` 的 Windows 自更新分支使用的是符号链接布局，且当时没有受管目录；它不能自己迁移成新布局。升级到 `0.2.39` 或更新版本时按下面步骤手工落一次受管目录，之后的新版本就能自动发现并点「更新并重启」：

1. 备份数据库、`uploads` 和现有 `D:\oams\app\oams-server.exe`（旧文件保留原位，不要删除）。
2. 停止服务：`nssm stop OAMSRust`。
3. 从发布产物下载 `oams-server-<版本>.exe`，创建并放入两处归档（版本号换成实际值，例如 `0.2.39`）：

   ```powershell
   New-Item -ItemType Directory -Force D:\oams\current, D:\oams\releases\0.2.39
   Copy-Item .\oams-server-0.2.39.exe D:\oams\current\oams-server.exe
   Copy-Item .\oams-server-0.2.39.exe D:\oams\releases\0.2.39\oams-server.exe
   ```

4. 按上一节配置 NSSM 的 `AppPath` / `AppDirectory` / `AppExit` 和环境变量，然后 `nssm start OAMSRust`。
5. 核对 `GET https://omas.nicebad.cc.cd/api/version` 返回 `version` 为新版本、`managed: true`、`feed: true`、`latest.version` 与当前一致（`can_update: false`）；之后发布更高版本并放入 GitHub Releases 后，页面会出现「发现新版本」和管理员可见的「更新到 x.y.z 并重启」。
6. 在服务器上确认能访问清单地址：`Invoke-WebRequest -UseBasicParsing https://github.com/heeq666/oams/releases/latest/download/index.json`。仓库是公开的，不需要令牌；如果客户网络不能访问 GitHub，把同一个 `index.json` 和对应 exe 放到内网 HTTPS 静态目录，清单里的 `url` 写相对文件名或绝对 HTTPS 地址，`OAMS_UPDATE_FEED` 指向内网清单地址，`sha256` 保持不变即可（下载仍会校验摘要）。

**回滚**

- 回滚到上一版：`nssm stop OAMSRust`，把 `D:\oams\releases\<旧版本>\oams-server.exe` 复制覆盖 `D:\oams\current\oams-server.exe`，再 `nssm start OAMSRust`。停止状态下列出的文件可以覆盖；若 `0.2.39` 之后有数据库迁移，先确认旧版本能读当前库（`0.2.37` 与 `0.2.39` 的数据库迁移向后兼容，旧程序不读取新增表与函数）。
- 退回旧的单 exe 启动方式：`nssm stop OAMSRust`，把 `AppPath` 指回 `D:\oams\app\oams-server.exe`，移除新增的两个环境变量（或只移除 `OAMS_HOME` 让它不再显示更新按钮），`nssm start OAMSRust`。

## 4. 一次更新发生了什么

1. 公司管理员在「版本与更新」点「更新到 x.y.z 并重启」。
2. 后台下载安装包，核对 `sha256`；不符就写失败状态，进程不动。
3. 写进 `releases/<版本>/oams-server`，再用一次 `rename` 把 `current` 指过去。
4. 把更新源里的 `notes` 写成一条系统公告（同版本只写一次），并记一条审计。
5. 进程以退出码 3 退出，守护脚本拉起新版本；新进程启动时把中断的更新记录收尾为 `done`。

登录会话存在数据库里，浏览器 Cookie 是 7 天持久 Cookie（`Max-Age`）；更新重启、浏览器重开都不会把已登录的人踢下线。

**回退**：把 `current` 指回上一个版本目录，重启即可；`releases/` 里的旧版本不会被删。

## 5. 更新公告

- **系统更新公告**：跟着版本走，由更新流程写入；手动部署的库在启动时补一条当前版本的公告（正文取 `OAMS_RELEASE_NOTES`）。
- **公司更新公告**：公司管理员在「公告」页发布，标题 120 字、正文 4000 字以内，写一条审计。
- 底栏「公告」上的圆点表示有未读；打开公告页就算读过。

## 6. 对公开部署的说明

站内更新是可选的：不配 `OAMS_UPDATE_FEED` 时「版本与更新」页只说明没有更新源；不配 `OAMS_HOME` 时不提供更新按钮。两种情况下版本号与公告照常工作。

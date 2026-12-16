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
| `url` | 安装包位置：http(s)、绝对路径，或相对更新源目录的路径 |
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

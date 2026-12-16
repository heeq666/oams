# 系统托管：在 OAMS 里部署、运行、嵌入一个系统

状态：**方向已定，分片实现中**（2026-12-10）。
定位一句话：**开发者交付一个能跑的系统，OAMS 交付它运行的地方、进去的门、看见的人、留下的数据和事后能查的记录。**

## 1. 范围

第一版（v1）只做这三件事：

- 团队服务器是 **Windows**，开发者是**内部可信同事**；
- 运行时优先 **Windows 服务托管**：独立本地账户、独立目录、独立端口、反向代理、备份与审计；
- 呈现**嵌入优先**：OAMS 顶栏、侧栏、底栏、协作台保留，系统只占内容区，用一次性启动令牌拿到身份。

明确不做：

- 容器与 WSL2（等开发者或技术栈逼过来再换，运行时接口要可替换）；
- 外部不可信开发者与系统市场；
- 在 OAMS 进程里执行第三方代码。

## 2. 概念模型

| 名词 | 是什么 | 谁拥有 |
|---|---|---|
| **系统（system）** | 一个可安装的单元，有稳定 `system_key`、显示名、厂商、归属部门 | 开发者提交，公司管理员安装 |
| **系统版本（system version）** | 一次不可变的清单快照，semver | 开发者 |
| **安装（installation）** | 系统在某个部门下一次安装，一个系统可装到多个部门 | 公司管理员 |
| **部署（deployment）** | 一次真实运行：账户、目录、端口、服务名、程序版本、数据目录 | OAMS Runner |
| **页面（page）** | 沿用现有 interface descriptor 与审核状态机 | 部门 |
| **记录（entry）** | 部门填报的数据，归部门，不随系统卸载而删除 | 部门 |

关键边界：**系统是安装单元，页面是审核单元，记录是部门的数据。** 不要用一个“系统版本”盖住三者的生命周期。

## 3. 系统清单 `oams-system.json`（schema 0.1）

清单是纯数据，OAMS 不执行其中任何逻辑。未知键一律拒绝，避免旧版本静默忽略新配置。

```json
{
  "schema_version": "0.1",
  "system": {
    "key": "sampling-tracker",
    "name": "打样追踪",
    "vendor": "设计部",
    "description": "打样进度与核价",
    "version": "1.0.0"
  },
  "owner_departments": ["DESIGN"],
  "departments": [
    { "code": "DESIGN", "name": "设计部", "parent_code": "COMPANY" }
  ],
  "presentation": { "entry": "embedded", "path": "/", "height": 720 },
  "runtime": {
    "kind": "windows_service",
    "command": "app\\server.exe",
    "args": ["--port", "{port}"],
    "port": 18081,
    "health_path": "/health",
    "env": { "APP_ENV": "production" },
    "memory_mb": 512,
    "cpu_percent": 50
  },
  "pages": [
    { "interface_id": "sampling-home", "name": "打样看板", "descriptor": "pages/home.json" }
  ],
  "capabilities": ["entries:read:dept", "entries:write"]
}
```

| 键 | 必填 | 规则 |
|---|---|---|
| `schema_version` | 是 | 目前只认 `0.1` |
| `system.key` | 是 | 小写字母开头，字母数字连字符，2 到 40 位，安装后不可改 |
| `system.name` | 是 | 1 到 60 字，显示名可改 |
| `system.version` | 是 | semver，如 `1.0.0` |
| `system.vendor` / `description` | 否 | 厂商与一句话说明 |
| `owner_departments` | 是 | 至少一个部门代码，去重 |
| `departments` | 否 | 需要登记或复用的部门；只允许部门类型，不允许公司级 |
| `presentation.entry` | 否 | `embedded` / `standalone` / `both`，默认 `embedded` |
| `presentation.path` | 否 | 系统内入口路径，以 `/` 开头 |
| `presentation.height` | 否 | 嵌入高度 320 到 4000，省略则铺满 |
| `runtime.kind` | 否 | `windows_service` / `process` / `container` |
| `runtime.command` | 运行时必填 | 包内相对路径，不许绝对路径或 `..` |
| `runtime.port` | 否 | 1 到 65535；0 表示由 OAMS 分配 |
| `runtime.health_path` | 否 | 以 `/` 开头 |
| `runtime.env` | 否 | 键名大写环境变量风格，值不许换行 |
| `runtime.memory_mb` | 否 | Job Object 内存上限（MB），16 到 262144；只用于 `windows_service` |
| `runtime.cpu_percent` | 否 | Job Object CPU 硬上限（1 到 100 的百分比）；只用于 `windows_service` |
| `pages[]` | 否 | `interface_id` 唯一，描述文件是包内相对 `.json` |
| `capabilities[]` | 否 | 去重的能力名，语义由运行时能力目录核对 |

摘要：清单按规范化 JSON 序列化后取 SHA-256，写进 `system_versions.manifest_sha256`。同版本不同摘要一律拒绝。

## 4. 部门登记规则

安装器可以登记部门，但这是整件事里最危险的权限，规则写死在代码里：

- `org_code` 是稳定标识，名字只是显示；
- 已存在且类型、上级一致就复用；
- 名字或上级不同就**拒绝安装并列出差异**，绝不自动改名或搬动；
- 不存在才创建；
- **不许创建公司级单位**；
- 岗位同理，且**不自动授予任何权限**；
- 卸载只停用系统、归档页面，不删部门、不删记录、不删附件。

## 5. 嵌入契约

目标：系统在独立源上运行，但用户感觉它就是 OAMS 的一页。

- **源**：OAMS 在 `team.example.com`，系统在 `xxx.systems.example.com`，必须跨源；
- **响应头**：系统路由不设 `X-Frame-Options: SAMEORIGIN`，改用 `Content-Security-Policy: frame-ancestors https://team.example.com`；
- **Cookie 不共享**：外层会话 host-only，系统的会话只在它自己的子域；
- **启动令牌**：OAMS 签发短期、一次性、绑定系统与用户的一次性令牌，通过 `postMessage` 交给 iframe，系统验证签名后换成自己的会话；
- **消息协议**：双方校验 `event.origin`，不用 `*`；消息包含 `ready`、`context`、`title`、`dirty`、`notify`、`navigate`；
- **沙箱**：沿用现有 iframe sandbox，不给顶层导航与模态框；
- **兜底**：“单独打开”永远可用。

不配合的系统不硬掰，按清单声明降级为 `standalone`，功能不丢，只是没有框架感。

## 6. 运行时（v1：Windows 服务）

清单声明 `runtime.kind: windows_service` 时，Windows 上由服务适配器托管；其他平台按进程运行时执行并明确提示。适配器在 `rust/src/server/service.rs`：

- 服务名 `oams-<key>`，运行账户是虚拟账户 `NT SERVICE\oams-<key>`：Windows 自动提供，不需要密码，也不需要新建本地用户；
- 用 NSSM 包装任意程序（OAMS 自己在 Windows 上也是 NSSM 服务）：`OAMS_NSSM` 指定路径，否则用 PATH 里的 `nssm.exe`；
- 数据与日志目录给服务账户修改权限，程序目录只读执行，环境文件只读；ACL 用 `icacls`；
- 开机自启、崩溃自动重启、日志轮转（10 MB），标准输出与错误都写 `<key>/logs/server.log`；
- 起停和状态用 `sc.exe`，服务状态解析不依赖系统语言；停止请求 12 秒不响应就结束服务进程树，避免一个卡住的系统挂住整个停止流程；
- **建服务需要管理员权限**，所以 Windows 上的 `system deploy` 必须从管理员终端运行；
- 每个系统一个端口，只监听 `127.0.0.1`；
- 目录式发布：`D:\oams\systems\<key>\releases\<version>` 加一个版本指针，回滚就是切指针；
- Runner 负责装服务、起停、探健康、收日志，接口只有这几件事；
- **Runner 必须独立于 OAMS 进程**，否则 OAMS 每次更新会把所有托管系统一起重启；
- 反向代理统一入口，先过 OAMS 登录与部门判断，再转发。

`system uninstall` 停止并删除运行时（Windows 上删服务），保留数据目录、发布目录和部署记录，记录标为停止；升级时原地更新服务配置，不重建服务。

### 6.1 内存与 CPU 限额（Job Objects）

Windows 的 Job 限额只在有进程一直持有 Job 句柄时有效，命令设完就退出等于没设。所以清单写了 `memory_mb` 或 `cpu_percent` 时，服务启动的不是系统本身，而是 OAMS 自带的**监督进程**（`oams-server supervise`）：

- 部署时把当前 OAMS 程序复制成 `<发布目录>/oams-supervisor.exe`，服务账户对发布目录本来就有只读执行权限；
- 监督进程先建 Job、设内存上限（整个 Job 合计）和 CPU 硬上限，再启动系统进程并把它放进 Job；
- Job 带 `KILL_ON_JOB_CLOSE`：停止服务、崩溃重启或强杀监督进程时，系统进程树一起结束，不留孤儿；
- 监督进程一直等到系统进程结束，并转交退出码，NSSM 的崩溃重启规则照常生效；
- 非 Windows 平台按普通进程运行并提示限额不生效；限额字段也只允许出现在 `windows_service` 清单里。

在团队服务器（Windows 11）上实测过：200 MB 限额下，500 MB 的分配直接失败；1% CPU 硬上限把同一段循环从 4.6 秒拖到 39 秒；NSSM 服务停止后，监督进程和它拉起的子进程都不在了。

## 7. 数据、密钥与备份

- 默认每个系统一个数据目录，权限只给它的服务账户；OAMS 备份时一起打包；
- 不把 OAMS 自己的 PostgreSQL 运行时角色发给托管系统；需要数据库的系统单独申请独立库与独立角色；
- 密钥走 OAMS 密钥存储或 600 权限的环境文件，不进清单、不进聊天、不进日志；
- 卸载不删数据，只停服务和归档页面。

## 8. 权限与审核

- 安装、升级、停用：公司管理员；
- 页面内容与部门范围：部门管理员；
- 托管系统在服务器上落地属于公司级资源，不能由开发者自批；
- 每一步写审计：谁部署、谁升级、谁打开过、谁改过密钥。

## 9. 分期与验收

| 阶段 | 内容 | 验收 |
|---|---|---|
| **S1 地基** | 清单格式、校验、系统注册表、CLI 检查与登记 | 清单错误能指到字段；重复注册幂等 |
| **S2 安装** | 部门登记、页面草稿、安装事务与回滚 | 一个系统装进临时库，部门与页面都对 |
| **S3 运行** | Runner、Windows 服务、端口、目录、健康、日志 | 真实起一个内部小系统 |
| **S4 入口** | 反向代理、子域、启动令牌、嵌入 SDK | 从 OAMS 打开，不用二次登录 |
| **S5 运维** | 升级、回滚、备份、配额、审计页 | 升级不断档，坏了能退回去 |
| **S6 自举** | 把 OAMS 部署进 OAMS 做验收 | 内层独立库、独立目录、独立升级 |

> 进度（2026-12-11）：S1 到 S6 的可移植进程运行时已实现并验收，其中 S6 把一整个 OAMS 作为系统部署进 OAMS，独立数据库、独立数据目录、升级后端口与数据不变。Windows 服务适配器已在团队服务器（Windows 11）上完成真实验收：源码在 Windows 上编译通过，44 项测试全过，服务往返（安装、启动、查询、停止、卸载）通过；带独立数据库的完整 `system deploy` 也跑通，包括健康检查、升级 1.0.0 到 1.0.1、回滚、停止与再启动，端口和数据目录全程不变。部署记录不变，换适配器只换“怎么把进程交给操作系统”。
>
> 两条实测经验：托管系统必须拿到**干净环境**，不能继承 OAMS 自己的数据库地址与密钥；Cookie 不按端口隔离，同一主机上的两个 OAMS 必须用不同主机名（例如外层 `127.0.0.1`、内层 `localhost`），否则会话互相覆盖。

## 10. 命令行

```bash
oams-server system check    <oams-system.json>
oams-server system register <oams-system.json> [--dry-run]
oams-server system install  <oams-system.json> --as <账号> [--dry-run]
oams-server system deploy   <oams-system.json> --as <账号>
oams-server system status   <系统 key>
oams-server system logs     <系统 key> [--lines N]
oams-server system stop     <系统 key> [--as <账号>]
oams-server system uninstall <系统 key> [--as <账号>]
oams-server system start    <系统 key> [--as <账号>]
oams-server system rollback <系统 key> [--as <账号>]
oams-server system backup   <系统 key> [--out <文件>]
```

站内还有 `/systems` 管理页（设置 → 系统托管，仅公司管理员）：列出已登记系统，并在每一行直接切换版本（任选已登记版本，端口和数据目录保留）、切换归属部门（撤掉原部门安装并启用目标部门，不改版本清单快照）、查看运行时间和端口；「更多」菜单和详情页提供安装或升级、启动、停止、回滚、备份、下载备份、卸载运行时的按钮，详情页还显示日志尾部、备份与最近审计。核对页确认部署、详情页和列表启动系统时会显示过渡动画与当前步骤提示。窄屏下列表在卡片内横向滚动，「更多」菜单按按钮位置固定展示，不被裁剪。系统托管各子页的「返回系统列表」统一是主标题左侧的圆形左箭头按钮（悬停提示文字，直径与标题字号一致）。详情页运行信息里的长路径会自动折行，其他宽表格在卡片内横向滚动，手机宽度下不撑破页面。安装和升级在「安装或升级系统」页（`/systems/install`）完成，分两步：

1. **上传并解析校验**：把 `.zip`、`.tar.gz` 或 `.tgz` 系统包拖进上传区或点击选择，点「上传并解析」。服务端用 `tar` 命令解压到 `$OAMS_SYSTEMS_HOME/staging/<32 位十六进制 id>/` 暂存目录，重新解析并静态校验清单与页面描述，再用一次整体回滚的安装事务试跑，提前报出部门冲突、同版本清单不同、页面冲突等问题；这一步不写数据库、不启动程序。
2. **核对并确认部署**：跳到 `核对系统包` 页，顶部概要展示系统名称、版本、标识、厂商、说明和本次动作（首次安装/升级/降级/重新部署/重新登记）及一句客观说明；下方「变更内容」列出归属部门、新建或安装的部门（带部门名称）、页面草稿与能力，「运行时」列出运行时类型、启动命令、健康检查、端口（升级保留现有端口）、环境变量键名和资源限额。点「确认部署并启动」才真正写入并启动，走与命令行相同的安装、部署逻辑；点「取消」会删除暂存包。暂存包 24 小时未确认会自动清理；已有部署的系统不允许在网页上升级时去掉 `runtime`。

同一系统上传更高的版本号就是升级，端口和数据目录保留；清单没有 `runtime` 时只登记部门与页面草稿、不启动。上传大小上限 256 MB。命令行仍然可用，效果相同。

另有一条内部命令 `oams-server supervise [--memory-mb N] [--cpu-percent P] -- <程序> [参数...]`，由 Runner 生成服务参数时使用，不面向人。

`check` 不碰数据库。`register` 只登记系统、版本和部门安装。`install` 在此基础上把清单页面建成草稿，写审计；任何一步失败整体回滚，`--dry-run` 在事务末尾回滚。`deploy` 等于 `install` 加启动，端口和数据目录在升级时保持不变。`rollback` 换回上一个已登记的版本，`backup` 用 `tar` 打包数据目录。

运行目录由 `OAMS_SYSTEMS_HOME` 指定（默认 `$OAMS_HOME/systems`）；系统公开地址模板由 `OAMS_SYSTEMS_PUBLIC_URL` 指定（默认 `http://127.0.0.1:{port}`，可用 `{key}` 和 `{port}`）；磁盘配额用 `OAMS_SYSTEMS_DISK_QUOTA_MB`；Windows 服务用 `OAMS_NSSM` 指定 NSSM 路径（默认 PATH 里的 `nssm.exe`）。

## 11. 已定口径

1. 框架感优先：外壳由 OAMS 给，系统只占内容区。
2. 运行时是手段，契约才是产品；容器与 Windows 服务可替换。
3. Windows 团队服务器加内部可信开发者，v1 先服务托管。
4. 部门登记只增不改不删，能力不自动授权。
5. 数据归部门，卸载不删数据。
6. 不配合嵌入的系统降级为单独打开，不硬掰。

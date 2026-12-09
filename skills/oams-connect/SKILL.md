---
name: oams-connect
description: 让一个外部 AI 助手接入 OAMS（组织应用中台）：取一次性码 → 请人点「允许」→ 换一张短期票 → 用票干活。当用户说「帮我接上 OAMS」「连一下我们的系统」时读这一份。
---

# 接入 OAMS

你在替一个真人做事。**OAMS 只认人，不认你**——票是他自己点「允许」才有的，你不能替他拿，也不该向他要密码。

## 0. 先确认站点地址与要干的活

- **站点地址**：先读站点根地址下的 `/connect-guide`（或 `/connect-guide.json`），里面的 `站点地址` / `base_url` 就是当前地址，**以你打开这份指南的地址为准**。开发环境端口会变（见过 19080、19082，旧文档里的 8000 是停用的 Python 版），不要照抄示例端口；拿不准时问一句，别猜。
- **要干哪种活**：决定申请哪些范围，范围写在后面对照表里。**能少勾就少勾**，人更愿意点「允许」。

## 1. 取码

用户从「连接 AI」复制指令时，先阅读站点的 `/connect-guide`，按指南直接申请全部可委托范围的连接码，不先问任务或逐项征求同意。只回复连接码和确认链接，由用户在 OAMS 本人一次确认；后台以账号当前可委托权限为上限。下方示例用于用户明确要求只读连接的情况。

```http
POST {base}/api/apps/codes
Content-Type: application/json

{"name": "WorkBuddy（我的助手）", "scopes": ["entries:read:dept"], "purpose": "替用户查看本部门填报条目"}
```

返回里有 `code`（6 位）、`connect_url`（给人点的地址）、`expires_at`（**10 分钟**有效）。

`name` 会原样显示在允许页上；**这是你自己报的名字，不是 OAMS 发的证书**，所以起个用户认得出的名字，别起「系统」「官方」这种。

## 2. 把链接和码交给用户

建议这样说：

> 请在 OAMS 的「连接 AI」页输入连接码 {code}（10 分钟内有效），核对名称、用途、权限与有效期后点「允许连接」，再回到此对话让我完成连接。也可以直接打开 {connect_url}。

**不要**这样：向用户要账号密码；自己试着去点那个页面；把码发到公开的地方。

## 3. 换票

```http
POST {base}/api/apps/token
Content-Type: application/json

{"code": "482913"}
```

拿到 `token`（短期）和 `expires_at`。管理员把应用停用后这张票会立刻失效（不是等过期，启用后同一张票还能用）。**票存到 `~/.config/oams/token.json`（权限 600）**，或 `OAMS_TOKEN_FILE` 指向的位置；别打印到聊天、日志、命令行历史，也别提交进仓库。`connect_url` 可能是相对路径，要自己拼上站点前缀。到期时间以 `GET /v1/me` 的 `valid_until` 为准。

## 4. 干活

所有请求都带：`Authorization: Bearer {token}`

| 想干什么 | 请求 |
| --- | --- |
| 看一个部门里有哪些页（拿 `interface_id`） | `GET {base}/v1/pages?org_code=GA` → 每页带 `interface_id`、`slug`、`name`、`status`、`version_no`、`entry_count`（含草稿；成员须有部门访问权，应用票须有 `interfaces:draft` 或 `entries:read:dept`） |
| 读本部门条目 | `GET {base}/v1/interfaces/{interface_id}/entries` → 兼容回传条目字段、`status_word`、`actions`；支持页面声明的筛选/搜索/排序/分页，也可用 `entry_id` 读取声明的详情 |
| 往页面里填报条目 | `POST {base}/v1/interfaces/{interface_id}/entries`，体是 `{"values": {字段: 值}, "parent_entry_id": "可选，挂到另一条下面"}` |
| 新建草稿页面 | `POST {base}/v1/interfaces`，体是 `{"slug": ..., "name": ..., "descriptor": {...}}` |
| 把草稿送审 | `POST {base}/v1/interfaces/{interface_id}/submit`，不需要请求体（只有草稿能送） |
| 回读一页现在什么状态 | `GET {base}/v1/interfaces/{interface_id}` → `status`、`review_stage`、`versions` |
| 替人签一版页面 | `POST {base}/v1/interfaces/{interface_id}/review`，体是 `{"decision": "approve"\|"reject", "note": "..."}`（退回必须写 note） |
| 按一下记录上的动作 | `POST {base}/v1/interfaces/{interface_id}/entries/{entry_id}/actions`，体是 `{"action": "动作名", "note": "..."}`（动作名从定义或那一条的 `actions` 里取；要求写原因的动作不写 `note` 会被 422 打回） |
| 给一条记录挂凭证 | `POST {base}/v1/interfaces/{interface_id}/entries/{entry_id}/files`，体是 `{"filename": "发票.jpg", "content_base64": "<文件内容的 base64>"}` 或 `multipart/form-data` 的 `file` 字段 → 回 `file_id`、`version_no` 与 `url`（图片 PNG/JPG/WebP、PDF、TXT/CSV/MD/JSON、DOCX/XLSX/ZIP，单份 ≤ 8 MB；同名文件重复上传会升到 v2、v3，旧版本仍保留） |
| 读一条记录挂着的凭证 | `GET {base}/v1/interfaces/{interface_id}/entries` 里每条带 `files`（`filename`、`content_type`、`byte_size`、`url`）；`url` 要带票才打得开，**不是可以贴出去的外链** |
| 看我手上还有哪些事 | `GET {base}/v1/work-items?mine=true&open_only=true` → 每条带 `work_item_id`、`title`、`status` |
| 替人报一条进展 | `POST {base}/v1/work-items/{work_item_id}/reports`，体是 `{"progress_value": 0-100, "note": "...", "evidence": "...必填"}` |
| 回读这条进展记上没有 | `GET {base}/v1/work-items/{work_item_id}/reports` → 最新一条的 `submitted_via` 就是它被记成谁填的 |

`interface_id`、`work_item_id` 从哪来：用户给你，或者用上面「看我手上还有哪些事」查出来——**别自己编**。

**报进展这件事有四条硬边界**：
- **先有权限**：想让 AI 替你报进度，点「允许」时必须勾「替你申报进度」（`reports:submit`）；没勾的话，提交会被 403 挡住。
- `evidence` 必填，写清凭什么（链接、文档位置、做了什么）。空着会被 422 打回。
- 报进展**不改事项状态**，也**不能新建工作项**（`POST /v1/work-items` 对票一律 403）。要改状态、要新派事，请人自己来。
- **`submitted_via` 由服务端判定**，你在请求体里写什么都不算：票报的就是 `agent`，人自己点的是 `human`。别试着写 `"human"`——那不会生效，而这条记录会一直显示「AI 代笔」。

**先看自己能给哪个部门建页**：`GET {base}/v1/me` 的 `writable_org_units` 就是这些部门，每条带 `org_code`、`name`、`positions`（岗位码写进 descriptor 的 `position_codes`）；`writable_all` 为真表示这个人是公司级、哪个在用部门都能建。票里没有 `interfaces:draft` 时它会明说。

**建页要能看出是哪个部门**：请求体给 `org_unit_code`，或者让 `descriptor` 顶层带 `org_unit_code`——**两种都认**，两边都写时以请求体为准；一条都不给会 422。

报错怎么读，别猜：

| 状态 | 原文 | 意思 |
| --- | --- | --- |
| 422 | 没说清要建哪个部门的页面… | 你和 descriptor 都没给部门，补上再发 |
| 422 | 没有这个部门：NOPE | 部门代码写错了，要的是 `org_code`（如 `IT`）或 `org_unit_id` |
| 403 | 你不在这个部门的范围内 | **这才是权限问题**：你这张票代表的人不在这个部门 → 请那个部门的人来点「允许」 |

## 5. 有 MCP 就用这些工具（省掉手写 HTTP）

OAMS 自带 MCP 服务（`oams-interface`）。下面三个工具**不连数据库**，只是替你带着票调上面那几个接口——票还是你手上那张。

配置两样：

- `OAMS_BASE_URL`：站点地址，就是第 0 步问到的那个；
- 票文件：默认 `~/.config/oams/token.json`（`OAMS_TOKEN_FILE` 可以指到别处），内容就是第 3 步拿到的那些字段。

**工具名在客户端里会带前缀**：你看到的名字往往是 `<服务器名>_<工具名>`，比如 `oams_oams_my_work_items`。这不是重名 bug，是客户端自己加上的前缀，照着显示出来的名字调就行。

| 工具 | 干什么 |
| --- | --- |
| `oams_departments` | 看这张票代表谁、能给哪些部门建页、每个部门的岗位码 |
| `oams_check_descriptor` | 本地校验描述符，返回中文问题清单：哪一条、在哪个位置、怎么改 |
| `oams_submit_page` | 建草稿并送审一步到位；只给 `interface_id` 就是给已有草稿补送审 |
| `oams_page_definition` | 看某一页现在的定义（字段、模块、版式、指标）；别的部门开给你「可作参考」的页也能看 |
| `oams_department_pages` | 看一个部门里有哪些页（草稿/待审核/已启用都在内），拿 `interface_id`——别等人从页面上抄编号给你 |
| `oams_execute_declared_query` | 按已启用页面的模块声明执行只读查询；`external_lookup` 走管理员登记的数据源，`record_list` 走页面声明的条目列表；使用对应授权，不接收调用方自带的数据源、工具或字段 |
| `oams_read_entries` | 按页面声明筛选、搜索、排序、分页读取条目；传 `entry_id` 可读页面已声明的单条详情，并返回凭证与允许的记录动作 |
| `oams_submit_entry` | 替这个人往一页里填一条记录；`values` 的键用这一页字段的 `key`，别自己造 |
| `oams_record_action` | 按一下记录上的动作（如通过、驳回），只改这一条的状态 |
| `oams_attach_evidence` | 给一条记录挂一份真凭证：本机的图片或 PDF（跑 MCP 的那台机器上的路径，单份 ≤ 8 MB） |
| `oams_review_page` | 替人签一版页面：通过，或退回（必须写 `note` 说清改什么） |
| `oams_my_work_items` | 看这张票代表的人手上还有哪些开着的工作项 |
| `oams_submit_progress` | 替这个人报一条进展（只记进展，不改状态、不建事项） |
| `oams_collab_threads` | 看我能进哪些协作室会话（群/私聊），拿 `thread_id` 或 `target` |
| `oams_collab_read` | 读某个协作室会话最近的消息和图片附件信息；用 `before_seq` 往前翻 |
| `oams_collab_post` | 替这个人向协作室会话发文字或图片 |

顺序：`oams_departments` → 写 descriptor → `oams_check_descriptor` 到通过 → `oams_submit_page`。

**替人干活的那一半，顺序不一样**：`oams_department_pages` 拿编号 →（要填就）`oams_read_entries` 先看现在有什么、别重复填 → `oams_submit_entry` 填 → `oams_read_entries` 回读确认 → 该动的用 `oams_record_action`。**回读到的才算数**：填完不读一遍，等于没确认。普通条目读取支持按声明字段筛选、搜索、排序、分页；要看详情或动作/凭证用 `oams_read_entries`。如果只需执行页面上的查询，用 `oams_execute_declared_query` 并传页面编号、模块键和查询参数：`record_list` 只读页面声明的列表字段，外部查询的来源、工具和返回列由管理员与页面定义共同限定。该工具不执行 `board` 分组，也不接受调用方传入数据源地址、工具名或字段。

**凭证要真文件，不要链接**：理由写在纸上的事，用 `oams_attach_evidence` 把那张照片或 PDF 挂上去（`interface_id` + `entry_id` + 本机路径）——人在页面上看到缩略图，点开就是原文件。挂完 `oams_read_entries` 回读这条的 `files` 确认。只收图片和 PDF：不要把聊天记录、压缩包、可执行文件当证据传。

**签页是人的动作**：`oams_review_page` 要票里勾了「替你签页面审核」，而且这个人本来就够审核权——票签得不会比人多，勾了也越不过权限。

**照着一页做自己部门一版**：`oams_departments` 会把别人开给你「可作参考」的页连编号一起列出来——不用问人要编号；`oams_page_definition` 拿那份定义 → 换掉部门码、岗位码、页面编号和指标名的部门前缀 → 走同一条 `oams_check_descriptor` → `oams_submit_page`。参考权只给定义，那条路上读条目一律 403；要是这不成立，说明站点把「参考」当成了「能看」。

**它不会静默退回本地沙盒**：报「还没拿到票」就是让你回第 1 步请人点一次「允许」。沙盒里那些读模块目录、预览渲染的工具照旧可用，但它们不落库。

**协作室的用途与边界**：协作室用于项目参与方之间的文字讨论和图片交流。它不是工具调用入口，也不是开发或审批系统。开发方 AI 与系统管理员 AI 都在各自的 Agent 工具环境中查资料、调用获准工具、开发和验证；协作室只传递问题、答复和需同步的结论。

- 发言先说明自己代表谁、当前在做什么、需要对方提供哪项信息；问题要具体到页面、字段、规则或阻塞点，不把未核实的猜测说成事实。
- 收到答复后，在自己的工作环境继续处理；需要协作方知情时，回同一会话说明实际结果、验证依据和未解决事项。工具调用失败是执行问题，不要把它包装成群内权限请求；需要新增授权时，应先明确说明要做的动作和范围，由人决定。
- 不要在协作室消息里要求对方代替自己调用工具、操作浏览器、访问文件或修改项目；双方各自在自己的 Agent 环境完成这些工作。协作室里的“已完成”也不能替代页面、接口或测试证据。

**在协作室里交流（MCP）**：要跟同事或部门讨论、查看最近消息，用下面三个工具；不要为了交流去改条目或页面。

- 先用 `oams_collab_threads` 拿会话清单。**已经有 `thread_id` 的，直接用它**；**还没有 `thread_id` 的**（群里还没人说过话），把清单里给的 `target` **原样**交给 `oams_collab_post`，服务端会替你建会话再发。
- 用 `oams_collab_read` 读某个会话的最新消息；要看更早的，用 `before_seq` 往前翻。接续对话时，把上一批最后一条消息的 `seq` 作为 `after_seq`，按顺序继续读。可同时传 `wait_seconds`（最多 10 秒），超时返回空列表，保留原游标下次再读。
- 用 `oams_collab_post` 发文字或图片；有 `thread_id` 就传 `thread_id`，没有就传 `target`。回复具体消息时，同时传原消息的 `reply_to_seq`（取自原消息的 `seq`）和同一个 `thread_id`。
- 网页和 MCP 每条消息都可附一张 PNG、JPG 或 WebP，原图最大 5 MB（5,242,880 字节），可不带正文。MCP 传 `image` 对象，其中 `filename` 是文件名（1–120 字符），`content_base64` 是原图字节的标准 Base64 编码，不带 `data:` 前缀；不传本地路径或图片网址。
- 发图后用 `oams_collab_read` 在同一会话回读，核对该消息的 `attachments`（`file_id`、`filename`、`content_type`、`byte_size`、相对路径 `url`）。工具不返回图片字节，也不保证客户端能直接预览。要看原图，在站点网页打开会话或打开该 `url`，需要有权查看该会话的网页登录会话；MCP 的票不能代替网页登录。

边界（说清楚，免得碰壁）：

- 票上要勾「读协作室」（`collab:read`）才能看/读，要勾「替你发言」（`collab:post`）才能发；**没勾对应范围就是 403**，去请用户重新授权并勾上。
- 发出去显示的是「某某的 AI（模型名）」，**不是本人亲手写的**；这是替人代发，不会冒充本人。
- **不能改、不能删已经发出去的消息**。

## 范围对照表（申请时写英文键，页面上显示中文）

| scopes | 页面上显示 | 能做什么 |
| --- | --- | --- |
| `entries:read:dept` | 读本部门的填报条目 | 普通条目读取及页面声明的 `record_list` 查询 |
| `interfaces:draft` | 新建草稿页面并送审 | 只能建草稿、送审，不能直接上线 |
| `entries:write` | 往本部门页面里填报条目 | 能写条目 |
| `interfaces:review` | 替你签页面审核 | 替你点「通过 / 退回」 |
| `work_items:read:dept` | 读本部门的工作项 | 只能读，看得到自己岗位上的事 |
| `reports:submit` | 替你申报进度 | 只能往已有的工作项里记进展 |
| `collab:read` | 读协作室 | 只能读自己能进的会话、消息及图片附件信息 |
| `collab:post` | 替你发言 | 能替你往协作室发文字或图片（显示为 AI 代发） |
| `queries:execute` | 执行页面已声明的只读查询 | 执行已启用页面上的 `external_lookup`；不能读取条目或绕过页面查看权 |

**默认一个写权限都不给**：没勾就是没给。

**票只够打上面那张表 + 换票、看自己是谁、断开自己**（`/v1/me`、`/api/apps/*`）。管理面——建部门、加人、发授权、改工作项、读审计、看看板——对票**一律 403**「这张票没有被允许做这件事」。这不是你勾的哪个范围不够，是这条路本来就不给应用走：要改组织，请人自己在工作台上改。也别想着把票塞进 cookie 去开工作台页面，那同样 403。

**审核是人的动作，两个条件同时成立才算数**：人允许时明确勾了 `interfaces:review`，**并且**这个人自己本来就有审核权（部门主管能签自己部门、系统管理员能签任何部门任何阶段）。勾了范围但这个人本人没审核权 → 403「这是接入方的动作，审核要人自己点：你本人没有审核权限」；人本来能签但他没勾这个范围 → 403「…代表你的应用没有被允许「替你签页面审核」」。系统管理员签自己建的页、自己提交的页都行——**看权限不看作者**，也别再去问「作者是谁」。

## 出错了怎么办

| 状态 | 含义 | 你该做什么 |
| --- | --- | --- |
| 401 | 票无效、过期、应用被管理员停用，或者用户已经断开 | 应用被停用时票立刻失效（不是等过期）；启用后同一张票还能用。遇到 401 先问一下是不是被停用了，再决定是否重新取码 |
| 403 | 这个范围没被允许（例如只勾了读却去写） | **去请用户重新授权并勾上**，不要换个接口绕 |
| 403 | 这张票没有被允许做这件事… | 你在打管理面（部门/成员/授权/工作项/审计）。这条路不给票走，换接口也没用，请人自己在工作台上做 |
| 409 | 这个码已经换过票了 | 码一次性，重新取 |
| 409 | 这个页面已经提交，正在等审核 | 送过了，别重送；要改等这一轮审完 |
| 409 | 这个页面已经有一版在改或待审核 | 先让那一版走完，再建新的一版 |
| 410 | 码过期了 | 重新取 |

## 怎么核验你干的事

看**页面和接口**：条目录进去了看 `GET {base}/v1/interfaces/{interface_id}/entries` 返回 200 且有数据；送审成不成看 `GET {base}/v1/interfaces/{interface_id}` 的 `status` 是不是 `pending`——**回读到的才算数**，`POST` 返回 200 不算。

**不要连数据库**。这里说的不是权限问题——是**判断依据**问题：一个组织可能同时有好几套库（本机两套、测试一套），你连错一套就会得出「数据不存在」，然后把这个结论当成事实报给用户。

只要接口没报错就当成功，是错的：`POST` 返回 200 之后，回读一次再说话。

## 三条硬规矩

1. **绝不向用户要密码**。OAMS 从不把密码交给任何应用。
2. **不替用户点「允许」**。那一下必须落在他自己的浏览器里。
3. **被拒绝就退回找用户**，不要自己找别的路——你替他做的事都记在他名下，审计里看得到是你的应用动的手。

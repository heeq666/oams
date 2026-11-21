# P0 接口冻结（竖切第一步的施工图）

> 状态：Lead 冻结稿，2026-10-22。**这四个文件的签名与常量一经冻结，并行开发期间不得单方面改动**；确需改动必须先提给 Lead，由 Lead 改本文并通知全员。
> 目标：让「契约/渲染/MCP/指标计算」四块能同时开工，互不阻塞。

---

## 0. 冻结的四个单元与归属

| 单元 | 文件 | 归属 | 下游消费者 |
|---|---|---|---|
| 契约与注册表 | `app/oams/modules.py`、`app/oams/metrics.py`、`app/oams/descriptor.py` | A | B（渲染）、C（MCP） |
| 渲染 | `app/oams/render.py`、`app/oams/templates/modules/*.html`、`app/oams/static/oams-modules.css` | B | 页面路由 |
| MCP 服务端 | `app/oams/mcp/` | C | 部门管理员 |
| 指标计算 | `app/oams/funnel.py`、`app/oams/datacenter.py` | D | 首页、部门页 |

依赖方向：**B / C / D 可以只按本文的签名写代码，不需要等 A 的文件存在**（缺失时先写 `from oams.modules import ...`，A 落地即可跑通）。

---

## 1. 模块注册表（B、C 都按这张表写）

**层（layer）**：`container` / `input` / `display`

```python
# app/oams/modules.py
from dataclasses import dataclass

@dataclass(frozen=True)
class ModuleSpec:
    key: str                  # "progress_row"
    name: str                 # "进度行"
    layer: str                # "container" | "input" | "display"
    version: str              # "1.0"
    description: str
    params: dict              # 参数声明，见下
    consumes: tuple[str, ...] # 接受的 source_fields（标准字段名）；() = 不接受
    produces: tuple[str, ...] # 产出的标准字段；() = 不产出
    aggregatable: bool | None # True/False；None = 不适用（容器与只读展示）
    can_nest: bool            # 只有 container 为 True

MODULE_REGISTRY: dict[str, ModuleSpec]
CONTAINER_DEPTH_LIMIT = 2

def get_module(key: str) -> ModuleSpec | None
def list_modules(layer: str | None = None) -> list[dict]          # MCP list_modules 直接消费
def module_depth(modules: list[dict]) -> int                      # 返回布局嵌套层数
def validate_module_tree(modules: list[dict]) -> list[str]        # 全部结构问题，不止第一条
```

### 首批模块（key 冻结，不得改名）

| key | 层 | 参数 params | consumes | produces | 可汇总 |
|---|---|---|---|---|---|
| `columns` | container | `columns: int = 2`、`gap: str = "md"` | — | — | — |
| `rows` | container | `gap: str = "md"` | — | — | — |
| `grid` | container | `columns: int = 3`、`gap: str = "md"` | — | — | — |
| `card` | container | `title: str` | — | — | — |
| `tabs` | container | `labels: list[str]`、`keys: list[str] = []` | — | — | — |
| `divider` | container | `label: str = ""` | — | — | — |
| `spacer` | container | `size: str = "md"` | — | — | — |
| `page_nav` | container | — | — | — | — |
| `progress_row` | input | `title: str = ""` | title, status, progress_value, note, evidence | status, progress_value, note, evidence | True |
| `table` | input | `columns: list[{key,label}]`、`rows: int = 1`（1–5）、`title: str = ""` | title, status, note | status, note | True |
| `timeline` | input | `title: str = ""` | title, due_at, status | due_at, status | True |
| `blocker_list` | input | `title: str = ""` | title, blocked_reason, needs_decision, status | blocked_reason, needs_decision | True |
| `metric_input` | input | `unit: str`、`title: str = ""` | title, metric_value | metric_value | True |
| `evidence_gallery` | input | `title: str = ""` | title, evidence_url, note | evidence_url | False |
| `image_block` | input | `src: str = ""`、`caption: str = ""`、`fit: str = "cover"`（`cover` / `contain`） | image_url | — | False |
| `metric_card` | display | `metric_key: str`、`span: int = 1` | — | — | None |
| `metric_grid` | display | `metric_keys: list[str]`、`columns: int = 3` | — | — | None |
| `flow_strip` | display | `metrics: list[str] = []`、`labels: list[str] = []`、`title: str = ""` | — | — | None |
| `status_chart` | display | `dimension: str = "status"`、`title: str = ""` | — | — | None |
| `rank_list` | display | `metric_key: str`、`limit: int = 5`、`title: str = ""` | — | — | None |
| `activity_feed` | display | `limit: int = 10`、`title: str = ""` | — | — | None |
| `note_block` | display | `text: str` | — | — | None |
| `lookup_box` | display | `key_field: str = "order_no"`、`label: str = ""`、`title: str = ""` | — | — | False |
| `record_list` | display | `fields: list[str] = []`、`sort: str = "reported_at_desc"`（`reported_at_desc` / `reported_at_asc` / `title_asc`）、`page_size: int = 10`（5–50）、`show_mine: bool = false`、`filter: list[str] = []`（允许筛选的字段 key，空＝不显示筛选条）、`search: bool = false`、`action: bool = false`、`title: str = ""` | — | — | None |
| `record_detail` | display | `fields: list[str] = []`、`title: str = ""` | — | — | None |
| `steps` | display | `steps: list[str]`（2–6 项）、`current: int = 1` | — | — | None |
| `embed_frame` | display | `url: str`、`title: str = ""`、`height: int = 0`、`probe: bool = true`、`tint: str = "light"` | — | — | None |
| `board` | display | `group_by: str`（必填）、`fields: list[str] = []` | — | — | None |
| `notice_rule` | display | `field: str = ""`、`age_hours: int = 0`、`op: str`（`gt` / `lt` / `eq` / `ne`）、`value: number`、`status_in: list[str] = []`、`text: str`（必填，要含 `{count}`）、`tone: str = "warn"`（`warn` / `info`）、`limit: int = 3`（1–10） | — | — | None |
| `sub_list` | input | `store_key: str`（必填）、`fields: list[{key,label,type}]`（1–6；type 为 text/number/money/date/enum）、`max_rows: int = 20`（1–50）、`columns: int`（省略时按 fields 数夹至 2–6；显式 2–6 且不超过 fields 数） | — | — | None |

> **每块积木可以给自己起名字（2026-11-12 加）**：`progress_row`、`table`、`timeline`、`blocker_list`、`metric_input`、`evidence_gallery`、`flow_strip`、`status_chart`、`rank_list`、`activity_feed`、`lookup_box` 都接受可选的 `title`，写了就画在块头（`.wh-module-title`），不写就与从前一样不画。名字是给读的人看的，不改变任何取值、不参与汇总。`rank_list` 写了 `title` 就不再拼「〈指标名〉排行」。同一个理由让 `flow_strip` 的 `metrics`、`labels` 都变成可选：阶段已经定了、数字还没接的页面也要能存下来（只写 `labels` 时值显示「—」）。

> **`page_nav`（页内导航，2026-11-18 加，注册表第 22 个键）**：左侧一条竖栏，右侧是页面上全部段落，点栏里的名字跳到那一段——**不是切换器，所有段落都在页面上**。导航项和内容都由作者给：`children` 只能是 `card`，卡片标题就是项名、卡片内容就是那一段（框架不猜哪些段落该进导航）。整页只能有一条、只能放在页面最外层、项数 2–8。它**不占嵌套层级**（`page_nav > card > rows` 仍是两层），否则「卡片里放一行」一上来就顶到三层上限。窄屏（≤1024）收掉竖栏，段落本来就在页面上，内容照样读得完。
>
> **`tabs`（标签页／多页容器）只能放在页面最外层，且同样不占嵌套层级**（2026-11-20 定）：它是页面级的壳，一个子页一屏，跟页面根同性质。所以 `tabs > columns > card > 行` 是两层、合法——子页里要能直接放完整布局，否则最常见的「一页两列卡片」一上来就顶到三层上限。壳不占层不等于放开闸门：`columns > columns > columns` 照旧报 `LAYOUT_TOO_DEEP`。

> **`lookup_box` 是唯一一个 `aggregatable=False` 的 display 模块**（2026-11-01 加，注册表第 21 个键）：它按 `key_field` 查**这一页整页口径**的条目（与列表、数字、状态统计同一口径 `PAGE_ENTRY_SCOPE_SQL`：记在更早那一版的条目，仍然是这一页的条目），只看本页、不跨页跨部门、不参与公司汇总；命中落在更早版本上时，结果卡注明「这条记在更早的那一版上」。只读视角整块剔除它。形态与三态文案见 `docs/design/lookup-box.md`。

> **`record_list` / `record_detail`（记录列表 / 记录详情，2026-11-19 加，注册表第 24、25 个键）**：把这一页**生效版**已经提交的记录列出来——选哪几列、怎么排序、一页几条、首屏是不是只看本人；点一行，详情块里显示那一条的全部字段。两块都是 display，`aggregatable` 是默认的 `None`：既不进公司汇总，也不因为「不进汇总」被只读视角整块剔除（看这一页的人本来就该看见这些记录）。数据由 `web.py` 算好再交给模板，模板不查库、不拼地址，见 §6.5。

> **`image_block`（图片块，2026-11-19 加，注册表第 23 个键）**：一张图配一句说明——地址用 http/https 外链，或本页字段里那张图（`image_url`）。`fit` 取 `cover`（默认，裁切填满）/ `contain`（整图不出框）。只认 http/https（`javascript:` / `data:` 不出图）；取不到时降级成「图片暂时取不到」的占位，不印地址，框架不代理不缓存外链。与 `evidence_gallery` 一样 `aggregatable=False`，但只读视角照旧渲染。形态与硬规矩见 `docs/architecture/media-modules.md`。

> **`steps`（步骤条，2026-11-20 加，注册表第 26 个键）**：把这一页的流程画成一行——「提交 → 初审 → 发布」，2–6 步，`current` 指出走到第几步（1 起算，不写就是第 1 步）。已过的是实心点，当前这一步描边且名字加粗，未到的浅色；窄屏折行，不横滚。它是 **display 层、`aggregatable` 默认的 `None`**：既不进公司汇总，也不因为「不进汇总」被只读视角整块剔除。**纯声明，不读记录数据**——第一版不跟某条记录的状态自动走（那要渲染层去查「哪条记录走到哪一步」，口径另有归属）。步数不在 2–6 之间、某一步是空字符串，发布期报 `DATA_RULE_VIOLATION`；`current` 不是整数按参数声明报错。为了让页面作者写 JSON 就能用，它被注册成模块而不是只留组件层的 Jinja 宏——宏只有改框架模板的人 import 得到。

> **`embed_frame`（嵌入系统，2026-11-20 加，注册表第 27 个键）**：部门已经有自己的系统（工单、报表、看板），不想搬家，就把那套整块挂进这一页——外壳照旧（顶栏、左栏、底栏都在），内容区让给对方，页头一行写名字（`title`，不写就用页面名）+ 一个「单独打开」的出口（新标签、`rel="noopener noreferrer"`）。`url` 必填、只收完整的 `https://` 网址：`http://`、`javascript:`、`data:`、`//host` 这类协议相对地址、没写协议的、地址里带空格或换行的，发布期报 `DATA_RULE_VIOLATION`（「嵌入地址要以 https:// 开头」等）。`title` 最多 40 字，超了在发布期拒（页头一行，再长就挤掉「单独打开」）。`height` 是内容区的像素高，最小 320——写得更小在渲染时夹到 320，不写（或写 0）就撑满内容区（CSS 用一屏减外壳算）。它是 **display 层、`aggregatable` 默认的 `None`**：不产生任何字段值、不进录入块、不进公司汇总、不被只读视角剔除。
> **探活（2026-11-21 加，参数 `probe`）**：渲染这一页时，服务端会先对地址发一次 `HEAD`（对方回 405/501 才退 `GET`），**硬超时 3 秒**；不带 cookie、不带 referer、不读响应体。连不上、DNS 解析不了、握手/读超时、5xx 一律当「打不开」——那时不画 iframe、也不画骨架，只画一句「这个地址打不开，可以单独打开查看」和一颗「单独打开」的图标按钮，别让人对着空白框等 8 秒。2xx/3xx/4xx 算能打开（要登录的站常回 401/403，框里仍能显示它自己的登录页）。同一页多块嵌入**并行**探，同一地址一次请求里只探一次。作者确认那个地址只在浏览器里可用（要登录、走内网代理）时可写 `probe: false` 跳过探活，直接画 iframe。
> **底色 `tint`（2026-11-21 加，顶栏与内容区同色）**：铺满页里我们的顶栏和内容区涂成同一个颜色，上下连成一整块。跨域读不到对方系统的颜色，所以只能由作者在这一页写一次：`light`（白，缺省）/ `subtle`（浅灰）/ `dark`（深色），或一个 `#` 加六位十六进制色值（如 `#1f2933`）。别的写法（`rgb()`、`var()`、三位、八位、带分号或花括号的）发布期报 `DATA_RULE_VIOLATION`——它要写进 CSS，不能开后门。外壳拿到的上下文是两个**已经解析好的色值**：`page_tint`（背景）与 `page_tint_ink`（配这个背景的字色，按背景相对亮度算：浅底深字、深底白字）。两个变量只在铺满页出现该色，非铺满页永远是缺省（`#ffffff`）；三档解析到的实际色值取外壳令牌那一档（白 `#ffffff`、浅灰 `#f5f5f5`、深色 `#0a0a0a`），界面不要自己再映射。
> **铺满页（2026-11-21 加，嵌入系统的形态）**：当前子页的模块**正好一块、且是 `embed_frame`**（也没有录入块）时，这一页是「铺满页」：外壳（顶栏、左栏、底栏）照旧，但内容区不画白卡、不圆角、不留白，对方系统从顶栏下沿一直铺到底栏上沿；顶上那行「页名 + 单独打开」不再出现，「单独打开」是右上角一颗浮动按钮。多摆一块（说明、清单、表格）就还是普通页面——白卡的边与内距正是把两块分开的东西。判定只有一处：`render.bare_page(descriptor, tab)`，外壳拿到的上下文变量 `bare_page` 就是它的结果（默认 `False`）；模板不要自己数模块。

> **`board`（看板，2026-11-20 加，注册表第 28 个键）**：把这一页的记录按一个字段分成几列——「待接单 / 处理中 / 已完成」一眼看全，卡片按上报时间倒序排。`group_by` 只能是状态字段（`map_to: "status"`，列＝`status_map` 的词、按声明顺序）或选项字段（`type: "enum"`，列＝`options` 顺序）；`fields` 点卡片上要显示哪些字段（标题永远显示）。没记录的列也出（空列），值不在列里或没填的落进尾部「其他 / 未填写」两个桶（有记录才出）。它是 **display 层、`aggregatable` 默认的 `None`**：不进录入块、不进公司汇总、不被只读视角剔除。取数与`record_list` 同一处、权限同一套，最多排最近 200 条（超了页尾说明），见 §6.8。

> **`notice_rule`（条件提醒，2026-11-21 加，注册表第 29 个键）**：**条件满足才出现**的一条提醒——「3 张单超过 24 小时没接」，点开就是那 3 条。条件两种写法，**只能选一种**：`field` 按本页某个**数字 / 金额 / 日期**字段跟 `value` 比（`op` 写 `gt` / `lt` / `eq` / `ne`），或 `age_hours` 按**上报时间**距今超过多少小时算（按「还没处理」的单算）。可再收窄 `status_in`（只在某几个状态词里算）。`text` 必填、要含 `{count}`（框架把条数填进去），`tone` 只有 `warn`（默认，提醒色）/ `info`（普通色），`limit` 是点开后最多列几条（默认 3）。条数为 0 时**返回 `None`、整块不画**——这是它的正常状态，不是没配好。取数与 `record_list` 完全同一处（本页生效版、同一条行级策略、同一当前子页、「只看本人」也跟着当前视图走），所以不会出现「提示说有 3 条、点进去只看到 1 条」。**它不定时、不推送、不做表达式**：你打开这一页时算一次。见 §6.9。

> **嵌入的安全面（三条一起做，缺一条就有洞）**：① **本站自己的页面不许这样嵌**——同源 iframe 加上 `allow-same-origin` + `allow-scripts` 能爬到外层页面改 DOM、读会话。渲染期判 `scheme+host+port` 是否与本服务一致，判中就不画 iframe，只给一句「本站页面不能这样嵌入，请直接打开」（「单独打开」链接留着，人自己在新标签里打开是安全的）；发布期不判（那时没有请求上下文，不知道本站是哪个域）。② iframe 的 `sandbox` 只给 `allow-scripts allow-forms allow-same-origin allow-popups allow-downloads`，**不给** `allow-top-navigation`（能把整页导航走）、`allow-modals`、`allow-pointer-lock`；另带 `referrerpolicy="no-referrer"`。③ 反过来我们也禁止被外面嵌：所有响应带 `X-Frame-Options: SAMEORIGIN`（`api.py` 那条中间件，注册得最晚所以在最外层，403/404 也带得上）。**不做域名白名单**（2026-11-20 定）：地址随页面走审核——谁审这页谁看得到地址，改地址就是新版本、要重审。

> **嵌入的加载兜底**：先画骨架（与内容区同高、一道扫光），iframe 的 `load` 到了就撤掉；**8 秒没有 `load`** 就换成一句「这个地址没能加载，可以单独打开查看」+ 一颗「单独打开」。跨域拿不到真实失败原因，所以文案写「没能加载」而不是「加载失败」；也**不写「试试」这类口语**（`docs/design/ui-copy.md` 的规矩，`tests/test_ui_copy.py` 会判红）。**注意浏览器自己画错误页也算 `load`**：DNS 解析不了、证书不对、目标站点回错时，浏览器会在框里画它自己的错误页并触发 `load`，于是骨架照常撤掉、我们那句兜底不出现——框里「无法访问此网站」是浏览器给的，不是这一块没做对；只有 `load` 迟迟不来（连得上但不应答，或解析被代理挂住）才落到 8 秒兜底。所以**兜底出不出现取决于浏览器与网络环境，别按「一定有兜底」写用例，也别把它当 bug 修**（2026-11-20 定，直连 DNS 失败实测不出现、挂住的地址实测出现）。

**参数写法（2026-10-30 补）**：声明过的参数可以写在 `params` 里，也可以平铺在节点上（`rows: 3` 与 `params: {rows: 3}` 等价；两处都写时以 `params` 为准）。两种写法都按声明校验：`table` 的 `rows` 只能是 1–5 的整数，越界或写错类型**明确报错**（`DATA_RULE_VIOLATION`），不再静默忽略。节点上出现既不是声明参数、也不在节点固定键（`key`/`type`/`order`/`params`/`module_version`/`children`/`source_fields`/`aggregatable`）里的键，同样报错。

**但平铺只对叶子模块成立（2026-10-30 补）**：容器节点只能写在 `params` 里，不许平铺。容器的键白名单是 `CONTAINER_ALLOWED_KEYS`（`key`/`type`/`order`/`children`/`params`/`module_version`），比叶子的窄——`source_fields`、`aggregatable` 一律不许带；在容器上写 `title: "xx"` 会被 `DATA_RULE_VIOLATION` 拒掉，那不是 bug。这个不对称是有意的：容器已经带 `children`，参数再平铺上来，读者分不清哪个键是结构、哪个是参数。锚：`app/oams/modules.py:73`（白名单）、`:597`（校验）、`app/oams/descriptor.py:391-397`（为什么不在容器上再查一遍）。

**铁律（校验器必须拦）**：容器节点不允许出现 `source_fields`；容器不允许有 `params.text`；任何文字/数字只能来自 `note_block`、`metric_card` 等预设模块。容器只能有 `children`。

**深度语义（重要，别把叶子算成一层）**：`CONTAINER_DEPTH_LIMIT = 2` 指的是**最多两层嵌套容器**。即下面的结构是**合法**的：

```yaml
- type: columns        # 第 1 层容器
  children:
    - type: card       # 第 2 层容器
      children:
        - type: progress_row   # 叶子，不是容器，不计入层数
```

```yaml
- type: columns        # 1
  children:
    - type: card       # 2
      children:
        - type: grid   # 3 ← 超限，报 LAYOUT_TOO_DEEP
```

判定规则：对每个节点算「从根到它的**容器**层数」（根为 0，进入一个 container 子节点 +1）。任何 container 节点其容器层数 > 2 即报 `LAYOUT_TOO_DEEP`；非容器叶子节点不参与层数判定。

---

## 2. 指标目录（C、D 都按这张表写）

```python
# app/oams/metrics.py
@dataclass(frozen=True)
class MetricSpec:
    key: str            # "funnel.sample_done"
    name: str           # "已出样"
    unit: str           # "款" | "件" | "元" | "倍" | "%" | ""
    origin: str         # "platform"（数据中心算） | "interface"（部门条目算）
    formula: str        # 人读口径说明
    source: str         # "datacenter:styles" 等
    wave_scoped: bool
    group: str          # "design" | "sample" | "order" | "money"
    on_home: bool
    home_order: int | None

METRIC_CATALOG: dict[str, MetricSpec]   # 商品数据中心下线后为空表
ORIGINS: tuple[str, ...] = ("interface",)   # 只剩部门条目算的这一种
GROUPS: tuple[str, ...] = ()                # 平台分组（design/sample/order/money）随之下线

def get_metric(key: str) -> MetricSpec | None
def list_metrics(group: str | None = None, home_only: bool = False,
                 origin: str | None = None) -> list[dict]   # 目前恒返回 []
def validate_metric_binding(binding: dict, org_unit_code: str,
                            fields: dict[str, dict],
                            own_metrics: set[str] | None = None) -> list[str]
    # own_metrics = 本页 metrics[] 里 mode=emit 的键集合；display 绑定可引它（自产自用）
```

### display 能引什么（2026-11-02 定，取代「display 只能引 platform」）

`metric_card` / `metric_grid` / `rank_list` / `flow_strip` 的指标参数可以引两类：

1. **platform 指标**——目录里 `origin="platform"` 的键（商品数据中心下线后目录为空，
   规则保留，平台将来回来还能这么写）；
2. **本页自己 emit 的指标**——须同时满足 ①键以 `dept.<本单位 org_unit_code>.` 开头、
   ②该键在**同一个 descriptor 的 `metrics[]` 里以 `mode=emit` 声明过**（自产自用）。

三条一律拒（`METRIC_UNDEFINED`，文案点名是哪一条没满足）：**别的部门**的 `dept.<别人CODE>.*`、
**凭空编的键**、以及**引了但本页没有 emit 它**。别放宽成「只要键存在就通过」——那等于把
跨部门读数塞进一个显示参数里。

### platform 指标（origin=platform，部门只能引用不能改口径）

| key | name | unit | on_home | 口径 |
|---|---|---|---|---|
| `funnel.designed` | 有设计图 | 款 | | `has_design_image = true` |
| `funnel.sample_done` | 已出样 | 款 | ✅ 1 | 至少一个颜色已出样（款级派生） |
| `funnel.sample_wip` | 打样在制 | 款 | | 无色出样且有色在制 |
| `funnel.sample_pending` | 打样未开始 | 款 | | 无色出样、无色在制 |
| `funnel.sample_open` | 打样未完成 | 款 | ✅ 2 | wip + pending |
| `funnel.priced` | 核价完成 | 款 | | 款级最新核价状态=核价完成 |
| `funnel.ordered` | 已下单 | 款 | ✅ 3 | `is_ordered = true` |
| `funnel.not_ordered` | 未下单 | 款 | ✅ 4 | `is_ordered = false` |
| `funnel.qty` | 下单件数 | 件 | | `sum(quantity)` |
| `funnel.gmv` | 下单金额 | 元 | ✅ 5 | `sum(paid_amount)` |
| `funnel.roi` | 推广 ROI | 倍 | ✅ 6 | `sum(marketing_sales)/sum(spend)` |

### interface 指标（origin=interface，部门声明，命名强制 `dept.<org_unit_code>.<slug>`）

binding 形状（descriptor `metrics[]` 的一项）：

```yaml
- metric_key: dept.PRODUCTION.finished_count   # emit 必须带 dept.<CODE>. 前缀
  mode: emit                                   # emit | display
  agg: count                                   # count | sum | avg | count_distinct
  from_field: status_word                      # 必须是本插件已声明的 field.key
  where_status: done                           # 可选，四态之一
  label: 本周完成                              # 可选，人话名（≤24 字）
  unit: 项                                     # 可选，计量单位（≤8 字）
- metric_key: funnel.sample_done                # display：platform 指标（目录里有才行）
  mode: display
- metric_key: dept.PRODUCTION.finished_count   # display：本页自己 emit 的那条（同为 ①②）
  mode: display
```

### 名字与单位属声明方（2026-11-02 定）

页面上那个指标叫什么、带什么单位，由**声明这条指标的 emit 绑定**说了算，不是渲染层猜的：

- `label`（可选，非空字符串，≤24 字）——人话名，如「本周完成」「待取件」「本部门支出」；
  不写就回落键的末段（`dept.OPS.weekly_done` → `weekly_done`），那是机器名，能看但不是给
  人看的，所以正式页面一律写上。
- `unit`（可选，非空字符串，≤8 字）——计量单位，如「项」「元」「件」「%」；不写就**不带
  单位**渲染，空串是合法的显示结果，`render`/`api` 都不替它编一个。`format_number` 里
  `元` / `%` 有形状兜底（写成 `¥1,280.00` / `59%`），那两条是格式规则，不替代 `unit`。
- 两个字段是**新增的可选字段**，不写不会报错，写了形状不对一律 `METRIC_UNDEFINED`
  （空串、null、超长、非字符串各报一条点名文案）；写 `label`/`unit` 而键不是
  `dept.<本单位CODE>.` 的，仍按 §2 的命名规则拒。
- **display 绑定不得自带 `label`/`unit`**（`[DATA_RULE_VIOLATION]`）：display 是引用方，
  名字与单位跟着被引用的那条指标走；渲染时 `render.metric_meta()` 通过
  `render._emit_binding_meta()` 从本页 `metrics[]` 的 emit 绑定里读，`api` 侧用
  `_binding_label()` / `_binding_unit()` 读同一条绑定——两个出口同一份来源。


---

## 3. descriptor v0.2 形状（A 实现，B/C 解析用）

在 v0.1 的 9 个顶层键基础上：

| 变化 | 说明 |
|---|---|
| `schema_version` 新增 `"0.2"` | 仍接受 `"0.1"`，但 0.1 不允许出现 0.2 字段 |
| 新增顶层 `capabilities: list[str]` | 从冻结集合里选，见 §4 |
| 新增顶层 `metrics: list[binding]` | 见 §2 |
| `modules[]` 支持 `children` | 容器嵌套，`module_depth() <= 2` |
| `modules[]` 支持 `module_version: str` | 形如 `"^1.0"`，缺省视为 `"^<注册表版本>"` |
| `modules[].type` 必须来自 `MODULE_REGISTRY` | 旧的 11 个 type 作废，`custom` 废弃（改为容器组合） |
| `fields[].map_to` 必须属于标准字段词汇表或 `display_only` | 词汇表见 §5 |
| 保留检查：title/status/evidence 必须可产出 | 报错文案不变 |

`validate_descriptor()` 签名不变，**返回值仍是 list[str]，仍然收集全部问题**。新增关键字参数均可选：

```python
def validate_descriptor(descriptor, known_org_unit_codes=None,
                        known_position_codes=None, *, strict_v02: bool = True,
                        require_recorded_approval: bool = False) -> list[str]
```

`require_recorded_approval`（默认 `False`）：为 `True` 时要求文档已带**系统写入的**批准记录（见 §4.1）。**只在两条没有审核过程的路上用**——「管理员直接建上线页」（`/setup/interfaces`）和 CLI 自检（`oams plugin check`）：这两处没有任何人签过字，文件必须自带批准，否则等于用导入绕开审核。部门新建、提交审核、升级自检（`upgrade.py`）**都不传**，走默认口径：校验判断的是「这份文档合不合规」，不是「它被没被批过」——后者是流程状态，不该藏在文档校验里。

新增错误码（拒绝原因分类，写进 `meta.reject_codes` 文档用）：
`FIELD_UNMAPPED` / `STATUS_UNMAPPED` / `METRIC_UNDEFINED` / `CAPABILITY_ESCALATION` / `CAPABILITY_NOT_IMPLEMENTED` / `MODULE_NOT_WHITELISTED` / `LAYOUT_TOO_DEEP` / `DATA_RULE_VIOLATION`。
每条问题消息前缀必须带错误码，格式：`"[LAYOUT_TOO_DEEP] modules[root]: ..."`。

---

## 4. 能力声明集合（冻结）

```
entries:write            entries:read:dept       entries:read:self
aggregate:read:dept      aggregate:read:company  entries:link:work_item
export:dept
```

**`export:dept` 已实现**（`GET /departments/{org}/pages/{slug}/export`，59a6965），声明了才开放导出入口。仅部门管理员或公司级可导，按 `readable_org_unit_ids` 收范围、只导在册条目；页面声明了敏感字段则整页拒绝导出（不脱敏）。每次导出写一条 `interface.entries_exported` 审计记录。该能力已从 `app/oams/descriptor.py` 的 `UNIMPLEMENTED_CAPABILITIES` 移除（当前为空），不再以 `CAPABILITY_NOT_IMPLEMENTED` 拒绝。

公司终审只看**三条判据**（`app/oams/review.py:207` `needs_company_review()`），满足任一条就不能由部门自己签完：

| # | 路径 | 作者怎么写 | 代码怎么判 |
|---|---|---|---|
| ① | 要对外公开 | `meta.visibility: public` | 读 `visibility`（`meta` 优先，兼容顶层老写法） |
| ② | 要进公司汇总 | `capabilities` 里含 `aggregate:read:company` | 与 `REVIEWED_CAPABILITIES` 取交集（今天只这一项） |
| ③ | 跨部门沿用别部门的页 | `based_on` 指向对方已上线的页 | 查 `based_on` 那行的 `org_unit_id` 与本页是否不同（`web.py` 的 `_cross_department`） |

**什么时候判**：三条都在**部门初审点「通过」那一刻**统一判（`app/oams/web.py:1424` 调 `needs_company_review`）——不升级就直接启用；升级就把行上的 `review_stage` 翻成 `company`，等公司层再审一次才启用。**提交动作本身不判**，草稿阶段随便改，不占审批资源。

§4 原句里「与『**首次上架**』触发二级审批」这半句**已定：不实现**（2026-11-01 老大拍板），见 §4.2。

**送审只有作者本人能做**（2026-11-04 定，两条出口同一口径）：工作台表单与 `POST /v1/interfaces/{id}/submit` 都校验「送审人就是这一版的作者」，否则分别回 303 `?error=…` 与 403。理由不是防谁作弊，而是**送审会把草稿冻住**（`pending` 期间不能再改）——同部门同事替你按下这一下，等于把你正在写的东西锁了。需要别人接手时走「退回」把页面还给作者，而不是替他送。作者已离职（`created_by` 为空）的历史版本放行，否则那些页面永远送不出去。

**谁能签：先把两件事分开——身份类型（人 / AI 接入方）与角色（系统管理员 / 部门管理员 / 普通用户）**（2026-11-04 按老大的模型重写，`b2a3495`）。上面那条「送审只有作者本人」只约束**送审**，不约束**签**。

- **系统管理员**：最高权限，**不受审核限制**。任何部门、任何阶段（部门初审与公司终审）、**自己建或自己提交的页**都能签。`_review_refusal`（`app/oams/web.py:1527`）在 `powers["system_admin"]` 为真时直接放行。
- **部门管理员**：只能签本部门（`workforce.interfaces/review` + `page.org_unit_id in powers["units"]`），**包括自己提交的那一版**——他本来就是部门的一员，现实里主管也是签字人。别的部门要走公司层（`review_company`）。
- **普通用户**：签不了，初审要 `workforce.interfaces/review`，终审要 `review_company`。
- **AI 默认不能签**：接入方会话（`auth_provider` 以 `connected-app:` 开头）要**两个条件同时成立**才放行——身份里带了 `interfaces:review`（允许页上是「替你签页面审核」那一行），且它代表的那个人本人本来就够权限。缺一条回中文 403：「这是接入方的动作，审核要人自己点：…」。应用签得永远不会比这个人宽。
- **旧判据已删**：①「作者回避」（自己提交的页不能自己签）②「部门没人签就平台兜底」（`_department_reviewers` / `_stands_in`）。前者把系统管理员挡在自己那页外面（2026-11-04 老大点不动审核页的直接原因），后者会让平台在自己没资格时替人盖章。
- **两个出口、同一套判据**：工作台 `POST /reviews/{id}/approve|reject` 与 `POST /v1/interfaces/{id}/review`（`decision` ∈ `approve|reject`，`note` 可选），共用 `_approve_page` / `_reject_page` 与同一套审计（`interface.review_stage_passed` / `interface.rejected`），不会有「页面显示能签、点下去被拒」。


### 4.1 可见性与能力：文档只声明意图，批准由启用节点记录

**文档里写的都是意向，不是批准。** 作者在 `meta.visibility` 声明想公开、在 `capabilities` 里声明要 `aggregate:read:company`，都只是「我要这个」；批准是**别人的动作**，不能由作者在提交前自证。

- **作者写什么**：`"meta": {"visibility": "public"}`，`"capabilities": [..., "aggregate:read:company"]`。**不写 `meta.review`**（写了也不作数，见下）。
- **批准记录在哪**：权威记录是行上的 `interfaces.status` / `reviewed_by` / `reviewed_at` / `review_stage` 加审计表。文档里的 `meta.review` 只是**导出用的副本**。
- **谁来写副本**：系统在页面**启用时**（`_activate_page` 那一票）写进 `meta.review`，字段固定五个：`status`（`approved`）/ `reviewed_by`（批准人的工号，不是角色）/ `reviewed_at`（ISO8601 UTC）/ `stage`（`department` 或 `company`）/ `version_no`。
- **为什么这样**：能写 `meta.review` 的只有作者，能批准它的只有别人。把「已被批准」做成文档校验的前置条件，等于要作者在提交前自证已被批准，逻辑上无解——这正是 2026-10-31 那两次「公开页 / 能力页卡死」的唯一成因。改成「一个关口、且这个关口是盖戳而不是查验」，也顺带堵死「手写 `approved` 混过校验」。
- **起草、提交、部门初审、公司终审都不要求文档带批准**；只有 §3 里那两条无审核路径（`/setup/interfaces` 直建上线页、CLI 自检）传 `require_recorded_approval=True`。
- **草稿期间的可见性**：行上 `visibility` 一直是 `department`，公开只在启用时提升；所以草稿与待审期间，公众看不到它。

### 4.2 「首次上架也走二级审批」：已定，不实现（2026-11-01 老大拍板）

**状态：已定，不实现。** 不是「还没定」，也不是「已实现」——这条要求被明确否决，代码维持上面三条判据，别照它做。

- **它要求什么**：「一个部门第一次上线时，哪怕只是内部自用页，也要走公司终审」。
- **为什么不实现**：① 这条与上面三条判据（公开 / 公司汇总能力 / 跨部门）**无关**，是独立的第四条；真做了会把**所有新页**都推到平台终审——每个部门的第一页都要等公司点头，属**流程变更**，收益不值。② 现在这三条判据已经在部门初审点「通过」那一刻判，行为本来就对；之前是文档写超了，不是代码缺了一块。
- **代码现状（维持不动）**：`app/oams/review.py:207` `needs_company_review()` 只认那三条，没有「首次上架」这一条，也没有任何按 slug 首次上线做的判断；调用点在 `app/oams/web.py:1424`。
- **同一句话的其它落点**：`plugin-host-concept.md` §4.5 也提到过这句，已一并改成「已定，不实现」。

---

## 5. 标准字段词汇表（冻结，来自商品数据中心）

```
# A 对象引用
style_code skc_code color sku_code wave category brand designer style_position
supplier_code material_code order_no
# B 度量
count quantity amount percent ratio duration metric_value
# C 时间
planned_at due_at completed_at reported_at status_since
# D 状态
status sample_status approval_status
# E 文本证据
title note evidence evidence_url file
# F 关系
work_item_id parent_ref
# G 汇报过程字段（概念稿 line 80 明确要求，不能漏）
blocked_reason needs_decision progress_value
```

`display_only` 不是字段。`map_to` 只能取上面这些或 `display_only`。

**但有两个是例外，只能平台写、不能部门填**：`sample_status` 与 `approval_status`（`descriptor.PLATFORM_DERIVED_FIELDS`）。它们是**颜色级**记录派生的款级结论，部门把字段映射到它们会分叉事实，校验器报 `[DATA_RULE_VIOLATION]`。词汇表成员身份与 `map_to` 使用权是两件事：留在词汇表里（平台派生数据要用这个名字），但不许 `fields[].map_to` 指向。要表达状态请用 `status`。

> 修订记录（Lead，本轮）：G 组三个字段是第一版冻结时漏掉的。概念稿第 80 行写明「标准字段 = 数据中心词汇表 + 汇报必需的过程字段（status / progress / note / evidence / needs_decision）」，而 `blocked_reason` / `progress_value` 是 `progress_row` 与 `blocker_list` 两个录入模块的实际产出列。已加入冻结集。

### 5.1 字段类型（`fields[].type`，2026-11-20 第一批扩到 13 种）

`fields[].type` 决定这一格怎么填、怎么念；**值一律存字符串**，落在 `extra`（JSONB）里，
不改表结构。发布期（`descriptor.validate_descriptor`）只查「这类字段能不能这么声明」，
提交期（`web.py:_read_one_record`）才查「这次交上来的值对不对」，展示期（`render.py`）负责念成
人话。

| type | 值是什么 | 录入长什么样 | 只读念成什么 | 发布期/提交期各查什么 |
|---|---|---|---|---|
| `text` | 任意文本 | 文本框 | 原文 | — |
| `number` | 数字串 | 数字框（`min=0`） | 原文 | — |
| `percent` | 0–100 的整数串 | 数字框（`min=0 max=100`） | 原文 | 映射到 `progress_value` 时查 0–100 |
| `date` | `YYYY-MM-DD` | 日期框 | 原文 | — |
| `enum` | 选项之一 | 下拉 | 原文 | — |
| `link` | http/https/mailto 地址 | 地址框 | 原文 | 出图/出链接时另判 scheme |
| `file` | 文件描述 | 文本框 | 原文 | — |
| `member` | **`member_id`** | 下拉：在岗成员，显示「名字（编号）」 | 成员名；名单里查不到就画 `—`，**绝不印 UUID** | 提交期：必须是在岗成员（查 `workforce_members`） |
| `multi_enum` | **逗号分隔的选项串**（`红,蓝`） | 一组复选框 | 每个值一枚标签 | 发布期：必须给 `options`、每项非空且不许带逗号、不许重复；提交期：每一项都得在 `options` 里 |
| `money` | 非负数字串，最多两位小数；币种在 `field.params.currency`（缺省 `CNY`） | 数字框（`min=0 step=0.01`） | `¥1,200.00`（按币种配符号，不认识的币种印代码） | 发布期：币种是三位大写代码（`CNY/USD/EUR/JPY/HKD/GBP`）；提交期：可解析、非负、最多两位小数 |
| `bool` | `"true"` / `"false"` | 开关 | 「是」/「否」 | 提交期：只能是这两个值（渲染层会先摆一个隐藏的 `false`，未勾选也存得下「否」） |
| `email` | 邮箱地址 | 邮箱框 | 原文 | 提交期：一个 `@`、域名里有圆点 |
| `phone` | 电话 | 电话框 | 原文 | 提交期：可选 `+`、数字开头，允许空格/横线/括号，总长 6–20 |
| `auto_no` | **前缀 + 本页递增序号**（`IT-0001`），服务端生成，人填什么都会被忽略 | 不画输入框，只印一句「提交后自动生成编号」 | 原文 | 发布期：`params.prefix` 必填（非空，最长 20 字）、`params.seq_width` 是 1–10 的整数（默认 4）；提交期：人填的值不算，按本页同前缀最大值 +1 生成 |
| `relation` | **目标记录的 `entry_id`** | 下拉：目标页当前记录，按上报时间倒序最多 200 条，显示标题 | 目标记录的标题；查不到画 `—` | 发布期：`params.target` 必填，且必须是本部门**已经上线**的页面 slug；提交期：这个 id 得是目标页现存的记录 |

三条口径：

1. **成员、多选、金额这些类型的选项与校验都不写在模板里**：模板只拿 `page_records()` 与字段值，
   名单与选项一面由服务端给、值一面由服务端判。渲染层不认识数据库。
2. **错值一律给中文原因**，别把 Python 的异常或字段 key 丢到页面上，例如
   「「负责人」要选一位在岗成员：名单里没有这个编号」「「金额」要写成金额：不能是负数，最多两位小数」。
3. **新类型要进 `descriptor.FIELD_TYPES` 与本表**，`FIELD_TYPES` 是公开常量，使用方按它列清单。
4. **`auto_no` 只在本页内递增**：序号取这一页同前缀的最大值 +1，换一页就重新从 1 开始；
   页面上了量以后再谈跨页共号，别现在就假设它是全局唯一编号。
5. **`relation` 的目标页必须是同一部门**：跨部门关联这轮不做（权限口径还没定），
   发布期就按「本部门已上线页面」的 slug 列表校验，写错名字页面直接存不下来。

---

## 6. 渲染器契约（B 实现）

```python
# app/oams/render.py
class RenderError(Exception): ...

def render_interface(descriptor: dict, values: dict | None = None,
                     aggregates: dict[str, float] | None = None) -> str
    # 部门视角：录入模块出输入控件，展示模块出真实数字（读 aggregates）

def render_read_only(descriptor: dict, values: dict | None = None,
                     aggregates: dict[str, float] | None = None) -> str
    # 管理层视角：一个字段控件都不出现（input / select / textarea 全无），只出静态值

def render_preview(descriptor: dict, sample: bool = True) -> str
    # 审核视角：假数据 + 真实控件，但控件一律 disabled 且 tabindex="-1"（看得见、点不动）
    # 不再标注「进汇总 / 不进汇总」；汇总口径的出口是 preview_descriptor 返回的
    # aggregates_preview（app/oams/mcp/tools.py:474）
```

模块 → 片段：每个 key 对应 `templates/modules/<key>.html`，由 `render.py` 用 `jinja2.Environment` 载入并渲染，**上下文固定为** `{module, spec, values, aggregates, mode}`（`mode` ∈ `edit`/`readonly`/`preview`）。

### 6.1 空值语义（行为级约定，不只是样式）

- 空值统一渲染 **`—`（U+2014）**，`0` 只表示零，两者不许混。`render.py:226` 的 `EMPTY = "\u2014"` 是唯一写法。
- `aggregate()` / `format_number()` 遇到 `None` / `""` 返回 `EMPTY`，**不返回 `0`，也不返回 `--`**。
- `progress_percent()` 对未填返回 **`None`**（不是 `0`）；模板据此渲染 `—` + 空轨道，不能显示成 `0%`（`render.py:394-402`，`progress_row.html:16`）。
- 这条是契约不是样式：谁把未填渲染成 `0`，汇总数字就会凭空多出一个零，属于必须拦下的错。

### 6.2 只读视角剔除「不进公司汇总」的模块

只读是**公司层看数**的视角，不是审核视角。规则：`aggregatable=False` 的模块在 `readonly` 下**整块不渲染**——不是「渲染出来但不给控件」；但证据类与图片块有豁免，见下。

- **为什么**：只读的产物要进公司汇总，进不了汇总的模块留着只占地方；`lookup_box` 是查询工具、不是这部门的数据，公司视图里留着没有意义。
- **两个 `False` 不剔除**：`evidence_gallery` 与 `image_block` 都是 `aggregatable=False`，但两者**不**按本规则剔除——只读视角照旧渲染（`app/oams/render.py:1035` 的豁免，2026-11-10 定：看别的部门那一页时，一张图、一份凭证正是「这页做了什么」的证据）。
- **真正被剔除的是 `lookup_box`**：`aggregatable=False` 且无豁免，只读下整块不渲染。
- **审核要看证据，走 `preview`**：真实控件 `disabled`、证据区照常渲染。两个视角分工清楚，不冲突。
- 代码：`render.py:18-20` 的 docstring 写明 "skipped entirely"、`render.py:1002` 的 `state.mode == "readonly" and _hidden_in_readonly(...)`、`render.py:1025` 的 `_hidden_in_readonly`；测试 `tests/test_render_modules.py` 的 `test_readonly_renders_static_fields_only` 按 `INPUT_KEYS` 逐个断言只读没有字段控件，`test_the_lookup_box_is_the_one_display_module_that_takes_typing` 钉 `lookup_box` 只读整块不出现。

### 6.3 一条条目算不算数：部门一面、公司一面（2026-11-02 定）

**同一个条目，在部门页算数、在公司汇总不算数。** 这不是 bug，是两套谓词各答各的问题，
代码里写成两条常量，任何读数字的地方必须挑对那一条：

| 常量 | 谓词 | 谁用 |
|---|---|---|
| `api.DEPARTMENT_ROLLUP_PREDICATE` | `status_entry = 'active' AND entry_mode = 'live'` | 部门页自己的指标（`dept.*` 的 emit）、页面上的展示模块 |
| `api.ROLLUP_PREDICATE` | 上面两条 **且** `work_item_id IS NOT NULL` | 公司汇总（公司层看数、进公司数字的那条路） |

- **部门一面为什么要松**：部门看自己那一面问的是「我们记了什么」。一条报销、一件快递代收，
  本来就不必先挂在某个工作项上；拿公司口径去卡部门页，结果就是演示页永远 0，部门做了的事
  一个数都显示不出来。
- **公司一面为什么不能松**：公司数字回答的是「有计划的活干到哪了」。没有工作项的填报如果都
  能进公司数字，谁都能把公司数字抬起来，这条谨慎必须留着。
- **状态标签也要各说各话**：部门面用 `api.DEPARTMENT_ROLLUP_STATE_SQL`（`counted` 已计入本部门
  且进公司 / `counted_unlinked` 已计入本部门但未进公司 / `draft` / `retracted`），公司面用
  `api.ROLLUP_STATE_SQL`（`rolled` / `unlinked` / `draft` / `retracted`）。**`unlinked` 只表示
  「进不了公司数字」，绝不表示「不算数」**——把部门里已经算进去的条目标成「未关联，不算」，
  是这一节要防的那类误读。
- 代码：`api.py:967-980`（两条谓词与两套 CASE）、`_binding_entries(..., company=False)`、
  `page_entries()` 每行额外带 `feeds_company` 布尔值（这一条挂不挂工作项、能不能进公司数字）。

### 6.4 数字按页面算，不按版本算（2026-11-02 定）

**页面的身份是 `(org_unit_id, slug)`，`interface_id` 只是它某一版的行号。** 所以凡是要读「这个
页面记了多少」，一律按页面取条目，不按调用方手里那个版本行取：

- 聚合（部门指标、页面展示模块、公司汇总的同一条路）、状态计数、工作台条目列表，三处共用一个
  口径 `api.PAGE_ENTRY_SCOPE_SQL`：由手里的 `interface_id` 反查页面身份，再取**这一页所有版本**
  的条目；同一条条目只算一次（按 `entry_id` 去重，`_distinct_entries()`）。
- 为什么写成硬规则：页面每次重新发布都会新插一行版本，而 `interface_entries.interface_id` 指向的
  是版本行。按版本读，重新发布一次就把此前记的账从数字里抹掉——dev 库上真实发生过：7 条填报落在
  归档版本，财务页 `expense_total` 只显示 1280，这页实际记了 2560；同一条目在工作台上也点不到，
  既不能关联也不能撤回。
- 重发的代价写在这里，别到线上才发现：跨版本读旧条目一律用**当前版本**的 binding 解释（字段到列
  的映射按现在这版）。标准列（`title`/`status`/`evidence`…）本身没变，旧值照旧参与；但若把某个
  落 `extra` 的字段**改名**，旧版本里以旧字段名存下的值不会再算进新字段——改名前先想清楚，或另立
  一列。
- 版本行仍然有用：审核、启用、归档、`based_on` 都按版本走；只有「读条目」这一件事按页面。

### 6.5 记录列表与详情：数据由框架算好，模板只画（2026-11-19 定）

两块记录模块的数据源只有一处：**本页生效版**（`status_entry='active'` 且 `entry_mode='live'` 的
条目）。草稿版页面列的是公司现在看得到的那一版；这一页还没上线过（没有生效版）时给 `None`，
模板画「还没有上线版本」的兜底，不抛异常。权限不在这一层另判——能走到这里的请求，路由已经判过
这一页能不能看。

**已经拍平的数据，模板不许自己再查库。** 行、列头、标题、链接全都随数据给到：模板不写 SQL、
不碰 request、不拼 `?page=` 这类 query，也不依赖 htmx。

`page_records()` 返回的字典（没有这两块模块的页面是 `None`）：

| 键 | 类型 | 含义 |
|---|---|---|
| `rows` | list | 本页的行：`{entry_id: str, mine: bool, reported_at: 原时间戳, reporter: str, values: {字段 key: str}}`；`values` 里是**给人看的展示串**、一律字符串，空值给 `""`：成员出名字（名单里查不到这个人画 `—`，**绝不印 UUID**）、金额带币种符号（`¥1,200.50`）、开关「是」／「否」、多选按顿号连成一串（`红、蓝`）。清单与详情都只读，不拿它回填表单——回填那条路走原值。`reported_at` 是库里那枚 UTC 时间戳，**模板用 `display_time()`（或过滤器 `| dt`）排成时辰，别自己截字符串**——`[:16]` 截出来是 UTC，上海差 8 小时 |
| `total` | int | 符合条件的总条数（不是本页条数） |
| `page` | int | 当前页，已收敛到 `1..pages` |
| `pages` | int | 总页数，至少 1 |
| `page_size` | int | 每页条数（5–50，默认 10） |
| `sort` | str | 实际生效的排序（**生效值**：网址没说时按模块参数的声明） |
| `sort_default` | str | 这一页声明的首屏排序：省掉 `sort` 等于什么，由模块参数 `sort` 决定；模板不读这个键，链接由 `record_href()` / `records_page_href()` 算 |
| `show_mine` | bool | 这一屏是不是只看本人（**生效值**：网址没说时按模块参数的声明） |
| `show_mine_default` | bool | 这一页声明的首屏口径：省掉 `show_mine` 等于什么，由模块参数 `show_mine` 决定；模板不读这个键，链接由 `records_mine_href()` 算 |
| `detail` | dict 或 None | 详情那一条，形状同 `rows` 的一行 |
| `columns` | list | **列表用哪几列**：`[{key, label}]`，作者点名的顺序；没点名就是本页字段顺序。`label` 取字段的 `label`，没写就用 `key` |
| `detail_columns` | list | **详情用哪几列**，形状同上 |
| `titles` | dict | `{list: str, detail: str}`：两块各自的标题（模块的 `title` 参数），空串表示不画 |
| `q` | str | 当前生效的搜索词（`?q=`）；这一页没写 `search: true` 时永远是空串 |
| `filters` | dict | 当前生效的筛选：`{字段 key: 值}`；只有模块 `filter` 里点名的字段会进来 |
| `filter_fields` | list | 筛选条要画哪几栏：`[{key, label, value, options: [{value, label, selected}]}]`；`options` 是库里这个字段真出现过的值（最多 20 个、按值排序），`value` 是当前选中的那一个 |
| `action_base` | str | 行上动作的地址前缀（`/departments/<部门>/<页面>`）；模板不自己拼，用 `record_action_href()` |
| `action_csrf` | str | 行上动作表单要的令牌：绑在会话上，模板自己造不出来，画 `<input type="hidden" name="csrf" value="{{ records.action_csrf }}">`；预览/只读视角是空串 |

`rows` 的每一行另外带 `actions`：`[{key, label}]`，**只列这条记录按它现在的状态真能执行的动作**
（页面 `actions` 里 `from` 与它当前状态词相符的那几个）；页面没写 `action: true` 时是空列表。

**省掉 `sort` 同理**：省掉等于「按这一页模块参数里的 `sort`」，默认 `reported_at_desc`（最新在前）。
想「这页默认按标题排」就写 `sort: title_asc`；临时换一种就在地址上显式写 `?sort=`。参数写了三个
值以外的名字，在 descriptor 校验阶段就报错（`sort` 的声明带 `choices`），不会静默回落。

**省掉 `show_mine` 是什么意思，必须让作者知道**：省掉等于「按这一页模块参数里的 `show_mine`」，
默认 `false`（看全部）。所以想「这页默认只看我提交的」就写 `show_mine: true`；想临时看全部就在地址上
显式写 `show_mine=0`——什么都不写不会被读成看全部。

整页地址参数（普通 GET，没有脚本也能用）：`?page=<n>`（1 起，越界收敛到最后一页）、
`?sort=`（三个值之一，不认识的回这一页声明的默认排序）、`?show_mine=1`（`1/true/on/yes` 为真，其余为假；
**网址显式给了就以网址为准**，没给才用模块参数的声明）、`?q=<搜索词>`（只搜标题；这一页没写
`search: true` 时忽略）、`?f_<字段 key>=<值>`（按该字段筛选，精确匹配；字段只认这一页声明过、
且模块 `filter` 里点名的那几个，别的当没写）、`?record=<entry_id>`（打开那一行的详情；
不是 UUID 或不属于本页生效版时详情为空，不报错）。搜索与筛选都从第 1 页算起，并且会跟着
`record_href()` / `records_page_href()` 的链接走——翻页、点详情时条件不丢。

**模板可用的 helper（jinja globals，和 `static_for` 同一路）**

| helper | 返回 | 说明 |
|---|---|---|
| `page_records()` | dict 或 None | 上面那张表的整份数据 |
| `record_href(entry_id)` | str | 点一行看详情的整页地址，带着当前页码、排序与「只看本人」 |
| `records_page_href(page)` | str | 翻页地址：页码换掉，排序与「只看本人」照旧；第 1 页会把 `page` 去掉 |
| `records_mine_href()` | str | 「只看我提交的」开关的地址：同页把开关取反、页码回第 1 页。声明默认只看本人的页面上，这条链接会显式写 `show_mine=0` |
| `records_form_action()` | str | 搜索框与筛选条**提交到哪**：当前地址的 path + `?tab=`（没有 tab 就裸 path）。表单只带 `q` 与 `f_<字段>`；页码与排序由服务端回到第 1 页 |
| `record_action_href(entry_id)` | str | 行上动作按钮提交到哪：`/departments/<部门>/<页面>/entries/<id>/transition?next=<当前整页地址>`（含子页、页码、搜索词与筛选）。动作做完**成功失败都回原地** |

带地址的 helper（`record_href` / `records_page_href` / `records_mine_href` / `records_form_action` /
`record_action_href`）都有一条兜底：没有整页请求（预览、只读视角）或参数不合法时返回空串，模板画成
纯文字即可。

**`next` 只回本站这一段**：动作页回来的地址是请求给的，所以只接受以 `/departments/` 开头的相对
路径；绝对地址、`//host/…`、反斜杠、换行/制表、以及别的站内路径（如 `/board`）一律忽略，回到这一页
的裸地址——否则这颗按钮就成了一个开放跳转。成功补 `saved=transitioned`、被拒补 `error=<原因>`，
两个参数都盖在原地址的参数上（`tab`、`page`、`q`、`f_*` 照旧留着）。另外两个排版助手：`display_time(value, fmt="%m-%d %H:%M")` 与模板过滤器 `| dt`，UTC 转
上海时区，`None` 给 `—`。

### 6.6 多页容器：地址记着当前在第几页（2026-11-20 定）

`tabs` 是一个页面里的几个子页（比如「清单」「登记」）：**一个标签一页，一页装自己的块**，
切换是整页 GET，刷新、收藏、前进后退都还在那一页上。

- **哪个子页**由整页地址的 `?tab=<key>` 决定。`keys` 是每页在地址里的名字（`list`、`fill`…），
  与 `labels` 一一对应；作者不写 `keys` 就用序号 `1`、`2`…（旧描述符一行都不用改）。
- **没写或写错**都回第 1 页；序号与 key 都认（`?tab=2` 与 `?tab=fill` 等价）。
- **只渲染当前那一页**：别的子页的模块不出现在 HTML 里——它们的输入框不会被算成本页画到的
  字段，也不会被只会看这一页的人看到。
- **`labels` 必须与子页一一对应**：多写一个标签等于多一个点进去是空的按钮，保存时就报错。
- **只能放在页面最外层**（`modules` 的第一层）：`?tab=` 与「按当前子页算表单」都只认
  顶层那一个，套在 `columns` / `card` 里就会出现「切了页、表单却没跟着变」。嵌进去
  校验直接报错（`DATA_RULE_VIOLATION`，消息里说明只能放最外层）。
- **不占嵌套层级**：`tabs` 是页面级的壳，子页里可以直接放 `columns > card`（两层），
  深度闸门照旧盯别的容器。
- **外壳按当前子页算**：这一页有没有录入型模块（`has_entry_modules`）只看当前子页那一棵子树。
  所以「清单」页顶上不画录入表单，「登记」页才有；补位输入框同理。

模板可用的两条 helper（走 jinja globals，模板上下文仍是 §6 那五个键）：

| helper | 返回 | 说明 |
|---|---|---|
| `tabs_state()` | `{tabs: [{key, title, href, active}], current}` | 切换条的数据；`current` 是当前子页的 key。模板不用把 `module` 传进来 |
| `tab_panes()` | `[{index, key, label, active, html}]` | 每页一条，**只有当前那页的 `html` 非空**；模板画 `selectattr('html')` 那一条即可 |

`tabs_state()` 给的 `href` **只带 `?tab=<key>`**（第 1 页给**裸地址**：`?tab=` 省掉就是第 1 页，
默认值不写进地址，跟记录列表翻页同一条口径）：换子页就回到那一页的干净开头，不带上一个
子页的页码、筛选与详情。反过来，记录列表的 `record_href()` / `records_page_href()` /
`records_mine_href()` 会把当前的 `tab` 原样带上——清单在第 2 个子页里翻页，翻完仍停在第 2 个。
没有整页请求时（预览、只读视角）两条 helper 给空地址，模板画成纯文字即可。一个子页都没挂的
`tabs` 连切换条都不画（B1：一排点进去是空的按钮比什么都没有更糟）。

### 6.7 页内组件：抽屉、轻提示、文件上传区、空状态、步骤条（2026-11-20）

渲染器这边已经有五件**模板层**的宏，在 `app/oams/templates/modules/partials/components.html`，写模块模板时 `{% import "partials/components.html" as ui %}` 之后调：

| 宏 | 什么时候用 | 签名 |
|---|---|---|
| `drawer_button` + `drawer` | 一条详情不跳页，从右侧滑出 | `drawer_button(id, label, variant="wh-btn-sm")` 开；`{% call ui.drawer(id, title) %}…{% endcall %}` 装内容 |
| `toast` | 保存/提交后说一句结果，到点自己消失 | `toast(text, tone="ok")`，失败传 `tone="bad"` |
| `file_upload` | 让人挑文件（只做「选文件」，不做上传交互） | `file_upload(label="选择文件", hint="", files=None, accept="", multiple=False, name="file")` |
| `empty_state` | 这一屏没有内容：一句话 + 一颗可选按钮 | `empty_state(text, action_label="", action_href="")` |
| `steps` | 一条流程走到哪一步 | `steps(items)`，`items` 是 `[{label, state}]`，`state` ∈ `done` / `current` / `todo` |

照抄（与 `partials/components.html` 里的用法逐字一致）：

```jinja
{% import "partials/components.html" as ui %}
{{ ui.drawer_button("leave", "看这条请假") }}
{% call ui.drawer("leave", "请假详情") %}
  <p>这里放内容，随便什么块。</p>
{% endcall %}
{{ ui.toast("已经保存。") }}
{{ ui.toast("没保存上：这一页停用了。", tone="bad") }}
```

上传区、空状态、步骤条三段照抄见 `skills/oams-design-system/SKILL.md` 的「页内组件」一节（同一份原文）。

- **`descriptor` 里没有 HTML 通道**：`custom` 类型在 schema 0.2 已废弃（见 §3 那张表；`modules.py` 遇到 `custom` 直接报 `MODULE_NOT_WHITELISTED`）。所以这五件只对写模板的人生效——**页面作者要用新视觉件，只能走注册表加模块**（`steps` 步骤条就是按这个路子注册成模块的，2026-11-20）；往 `partials/components.html` 里补宏只解决模板层，不是给页面作者开能力，也别指望在页面 JSON 里贴 HTML。
- **不写行内样式、不写字面颜色**：类名以 `components.html` 为准（`wh-drawer` / `wh-toast` / `wh-upload` / `wh-empty-block` / `wh-steps` 这一套），颜色、圆角、间距走 `--oams-*` 令牌。
- **脚本由宏自带**（`components_script()`，重复引入只跑一次）；无脚本时抽屉内容仍在页面里、轻提示退化成普通文字——渲染器不用另写降级。

### 6.8 看板：一页记录按状态分列（2026-11-20 定）

`board`（中文名「看板」，注册表第 28 个键）把这一页的记录按**一个字段**分成几列，一列一种
状态或一个选项，卡片按上报时间倒序。它是 `display` 层、不产生字段值、不进录入块，
`aggregatable` 默认 `None`（它是「同一批记录换一种看法」，不是一项指标）。

| 参数 | 类型 | 说明 |
|---|---|---|
| `group_by` | str，必填 | 按哪个字段分列。**只接受状态字段**（`map_to: "status"`，列＝`status_map` 里的词、按声明顺序）**或选项字段**（`type: "enum"`，列＝`options` 的顺序）。写别的类型、写错字段 key、选项字段还没写 `options`，都在发布期报错——页面上它只会表现为「卡片全挤进一列」，作者看不出自己抄错了 |
| `fields` | list[str]，默认 `[]` | 卡片上要显示哪些字段（标题永远显示，不用写）。不写就只显示标题 |

数据走 jinja global `board_state()`（没有 `board` 模块的页面是 `None`）：

```text
{columns: [{key, label, count, cards: [{entry_id, href, title, reported_at, values: {字段 key: 展示串}}]}],
 fields: [{key, label}], shown: int, total: int, limit: 200, truncated: bool}
```

- **列顺序＝声明顺序，没有记录的列也要出**（`count: 0`、`cards` 空）：不出空列，读的人会
  以为那个状态不存在。值不在声明的列里、或根本没填的记录，落在最后两个桶「其他」「未填写」
  ——**这两个桶有记录才出**，空页面上多两列只是噪声。
- **取数与权限跟 `record_list` 完全同一处**：本页生效版（`status_entry='active'` 且
  `entry_mode='live'`）、同一条行级策略，两边用的是同一个查询构造（`web.py` 的
  `_record_where` / `_record_entries`）。不许另写一条查询——两处各写一套，同一条记录会在清单
  里看得到、在看板上消失。
- 最多排最近 **200 条**（上报时间倒序）；超过时 `truncated: true`、`total` 是全量条数，
  模板在页尾写一句「共 N 条，仅列出最近这些」，别静默截断（不截断时 `total` 就是 `shown`）。
- `card.href` 是点开详情那条整页地址（`?record=<entry_id>`，当前 `?tab=` 一起带上），由
  `board_state()` 用 `record_href()` 补好；`reported_at` 已经是排好的字符串（北京时间），
  模板不要再排一次。
- **只读**：这一轮不做拖动、不做列内排序、不做列内筛选。卡片上的 `values` 是展示串
  （成员出名字、金额带符号、开关是／否），与 `page_records().rows[].values` 同一份规则。

### 6.9 条件提醒：条件满足才出现的一条（2026-11-21 定）

`notice_rule`（中文名「条件提醒」，注册表第 29 个键）是「**先告诉人有几条要处理，再让人点进去**」
的那一块：条数为 0 时整块不出现，所以它只在真有积压的时候占地方。`display` 层、不产生字段值、
不进录入块，`aggregatable` 默认 `None`。

| 参数 | 类型 | 说明 |
|---|---|---|
| `field` | str，默认 `""` | 按哪个字段算。只接受 `number` / `money` / `date` 三种字段——文本、选项、附件比不出大小，发布期就报错 |
| `age_hours` | int，默认 `0` | 按上报时间距今超过多少小时算（正整数）。与 `field` **二选一**，两个都写或都不写都在发布期报错 |
| `op` | str | 用 `field` 时必填：`gt`（大于）、`lt`（小于）、`eq`（等于）、`ne`（不等于） |
| `value` | number | 用 `field` 时必填，跟哪个数比。日期字段按**距今天数**比（`lt 0` ＝已经过期） |
| `status_in` | list[str]，默认 `[]` | 只在某几个状态里算；每一项必须是这一页的状态词（`status_map` 的词或标准态），写错发布期报错 |
| `text` | str，必填 | 提醒的那句话，**必须含 `{count}`**——框架把条数填进去。发布期检查，缺了报错 |
| `tone` | str，默认 `"warn"` | `warn`（提醒色）/ `info`（普通色），别的值发布期报错 |
| `limit` | int，默认 `3` | 点开后最多列几条（1–10）。**条数是全量、名单只列这么多**——「共 5 条」但只点开 3 条，别把计数也截了 |

数据走 jinja global `notice_state(module=None)`（这一页没有条件提醒、或条件没命中时是 `None`）：

```text
{count: int, text: str, items: [{title: str, href: str}]}
```

- **条数为 0 → `None`，整块不画**。模板只在非 `None` 时画（`{% if state %}…{% endif %}` 就够）。
- **取数与 `record_list` 完全同一处**：同一个 `_records_context`、同一条行级策略、同一个当前
  子页过滤，连「只看本人提交的」也跟着记录列表当前视图走（`?show_mine=1` 时提醒只算自己的）。
  不许另写一条查询——两处各算一套，就会出现「提示说有 3 条、点进去只看到 1 条」。
- 一个页面里有几块提醒时，模板把 `module` 传进去（`notice_state(module)`），按 `key` 取自己
  那一块；只有一块时可以不传。
- `text` 里的 `{count}` 已经替换成条数；`items[].href` 是点开那条详情的整页地址
  （`?record=<entry_id>`，当前 `?tab=` 一起带上），由后端用 `record_href()` 补好。
- **编辑 / 预览 / 只读视角**没有整页记录数据，条件算不出来：这时画一条形状、条数写「若干」，
  让作者看得见这块在哪、文字长什么样。真实页面上条数为 0 时整块不画。
- 比较口径：`number` / `money` 读成数字（`¥`、千分位逗号、空格都去掉），`date` 读成「距今天的
  天数」（负数＝已经过去）。**空值不算命中**——没填的单子不该被算进「超时」。
- **不做**：不定时、不推送、不做表达式求值。它是页面的一部分，打开这一页时算一次。

---

> **`sub_list`（子表，2026-11-21 加，注册表第 30 个键）**：一条主记录内多行明细；必须存入本页 `map_to: "display_only"` 的字段，字段为每行必填的 `text`、`number`、`money`、`date` 或 `enum`。`enum` 必须声明非空 `options`。提交时控件名为 `store_key.<子行号>.<字段key>@<主行号>`；单条填写页可省略 `@<主行号>`，外层多记录表单必须带。所有明细行先一起校验，再写入该主记录 `extra[store_key]`；任一行不合格，整次提交不落库。`number`/`money` 必须可由 `float()` 转换。它不进入汇总与条件提醒。只读 helper 为 `sub_list_state(module)`，固定返回 `{store_key, fields, rows, max_rows, columns}`，模板上下文五键不变。

## 7. 指标计算契约

**商品数据中心（`datacenter.py`）与平台漏斗推导（`funnel.py`）已于 2026-11-02 整体下线**
（`96d6a6f`）：`DataCenter` Protocol、`FixtureDataCenter`、`DataCenterHTTP`、
`build_datacenter`、`derive_style_sample_state`、`compute_funnel` 全部删除，11 个
`funnel.*` 平台指标随之从目录里消失。现在指标只有两种来路：

- **部门 emit 指标**（`dept.<CODE>.<slug>`）：由本页字段在渲染时算出来，见 §2；
- **四态分布**（`status.*`）：由条目的标准状态聚合。

```python
# app/oams/metric_format.py —— 这是唯一剩下的指标格式化入口
def format_metric(metric_key: str, value: float | int | None, unit: str = "") -> str
    # 63,289 件 / ¥1,745.87 万 / 5.18 / 59 款（unit 为空时只写数字）
```

**单位从哪来**：`unit` 一律由调用方传入，不在格式化函数里查表——`render.aggregate` 取
`metric_meta()`（内部走 `render._emit_binding_meta()`，读本页 emit 绑定的 `unit`），
`api._format_metric` 取 `_binding_unit(binding)`。部门 emit 绑定的 `unit` 是 §2 里的可选字段
（2026-11-02 加），没有写就传空串、按「无单位」渲染，**空串是合法的显示结果，不猜**。
display 绑定不得自带 `unit`（引用方的名字与单位跟着被引用的那条走，见 §2「名字与单位属
声明方」）。同理，页面上那个指标的名字来自 `label`，没有才回落键末段；这条也只在 §2 定义，
渲染层不得硬编码。

展示类模块（`metric_card`/`metric_grid`/`rank_list`/`flow_strip`）能引哪些键、为什么
不许引别部门的，见 §2「display 能引什么」——一句话：**platform 指标，或本页自己 emit 的
指标；跨部门的一律拒**。

### 7.1 没有自己列的字段（金额）怎么参与汇总（2026-11-02 定）

条目表只有 `title`/`status`/`blocked_reason`/`progress_value`/`note`/`evidence` 六列，
其余标准字段（`amount`、`completed_at`、`planned_at`、`style_code`…）落在 `interface_entries.
extra`（jsonb）里。两条规矩：

- **填了不能丢**：`web._read_entry_form` 遇到「有标准含义、表里没有列」的字段，一律写进
  `extra`。以前这些字段被静默丢弃——页面上显示填过、库里查不到，部门指标自然永远算不出来。
- **金额可以求和**：`api.EXTRA_AGGREGATE_COLUMNS = ("amount",)` 允许 `amount` 作为 `from_field`
  参与 `sum`/`avg`/`count_distinct`；`api._column_value()` 先读列、再读 `extra`，两条读取路径
  （`aggregate_entries` 的多页合并、`build_department_aggregates` 的逐页取值）都走它。非数字
  值被跳过，不会被当成 0。
- 这一条只放开**金额**，没有放开所有 extra 字段：任意自定义字段进汇总会把「部门私有字段」
  变成公司可算的数字，那是另一个决定，要做先改本节。

---

## 8. 并行工作纪律

1. 只改自己表格里的文件；需要别人文件里的东西，按本文学名调用。
2. 任何公共签名变更 → 先报 Lead，Lead 改本文并通知全员。
3. 每个单元交付时必须带 **pytest 可跑的测试**（`.venv/bin/python -m pytest tests/<你的测试> -q` 全绿）。本机没有 PostgreSQL，**不要写需要数据库的测试**。
4. 测试留档一律用真断言（`assert`），不要再写 `print("PASS")` 那套手工脚本。

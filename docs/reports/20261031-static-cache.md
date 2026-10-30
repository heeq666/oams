# 静态资源加版本串 + 缓存头

- 谁要的：负责人（界面报「改版后用户可能短暂看到旧样式」，第一遍截图就被浏览器缓存骗过）
- 对应提交：`app/workhub/web.py`、`app/workhub/api.py`、`tests/test_static_cache.py`、本报告
- 结论：模板里的静态地址现在带**文件内容哈希**，服务端按「版本串对不对得上」给缓存头；改一个字节换一个地址，改版后第一跳就是新样式。

## 一、做法

**版本串**（`app/workhub/web.py`）

- `STATIC_DIR` 与 `static_url(relative)` / `static_version(relative)` 放在一起，`api.py` 挂载静态目录用的也是 `web.STATIC_DIR` 的同一个位置——两处看同一份文件，否则 URL 上算的是另一份。
- 哈希取 `sha256(文件字节)[:8]`，按 `(绝对路径, mtime_ns, size)` 缓存（`lru_cache`）：文件被替换而大小不变时 mtime 会变，不会读错。
- 文件不在时返回空串，`static_url` 退化成不带参数的地址（`/static/x.css`），**不编假版本**——编了就会被长缓存，那才真的回不来。
- 注册成模板全局：`TEMPLATES.env.globals["static_url"] = static_url`，模板里 `{{ static_url('workhub-modules.css') }}`。

**缓存头**（`app/workhub/api.py`）

`StaticFiles` 换成 `_VersionedStaticFiles`，只做一件事：

| 请求 | `Cache-Control` | 理由 |
|---|---|---|
| `?v=` 与当前文件哈希一致 | `public, max-age=31536000, immutable` | 这个地址指向的内容永远不会变 |
| 不带 `v=` | `no-cache` | 有人手打的地址、旧缓存残页，每次回源问一句 |
| `?v=` 对不上（内容已改） | `no-cache` | 同上，不能让它长缓存 |

`no-cache` 不是「不缓存」，是「可以存，但每次用之前先问」。`StaticFiles` 本来就发 `ETag` 与 `Last-Modified`，对上了照样 304，代价只是一次条件请求。

## 二、界面写区的 7 处引用

模板归界面，我只报了位置，改由她自己做（对应 `app/workhub/templates/base.html` 第 7、9、10、13、14、821 行与 `login.html:11`）：

```diff
-<script src="/static/vendor/htmx.min.js" defer></script>
+<script src="{{ static_url('vendor/htmx.min.js') }}" defer></script>
-<link rel="stylesheet" href="/static/workhub-modules.css">
+<link rel="stylesheet" href="{{ static_url('workhub-modules.css') }}">
```

（`templates/` 始终没碰，是她改的。写成函数调用之后这条链路才真正生效。）

**连带的红**：`tests/test_popover_contract.py::test_the_carrier_loads_before_its_clients` 按字面量在 `base.html` 里找 `/static/wh-popover.js`，引用换成函数调用后那串字没有了，`ValueError`。这条属于浮层载体的契约用例，已经报给界面——改成按文件名找（`head.index("wh-popover.js") < head.index("wh-select.js")`）意图不变。

## 三、验收

**1. 页面上的 CSS 地址带版本串**（临时实例 8021，测试库，验完已关）

```
$ curl -s http://127.0.0.1:8021/login | grep -o 'workhub-modules.css?v=[0-9a-f]*'
workhub-modules.css?v=c3821f1a
```

**2. 改一行 CSS，地址跟着变**（用一份临时拷贝，因为 `app/workhub/static/` 是界面写区，不在别人的文件上做实验）

```
改前: /static/workhub-modules.css?v=c3821f1a
改后: /static/workhub-modules.css?v=c34e2574
```

**3. 缓存头**（同一临时实例）

```
$ curl -sI 'http://127.0.0.1:8021/static/workhub-modules.css?v=c3821f1a'
HTTP/1.1 200 OK
etag: "573eece62d6d7f2db0b997a40000c1b7"
cache-control: public, max-age=31536000, immutable

$ curl -sI 'http://127.0.0.1:8021/static/workhub-modules.css'
cache-control: no-cache

$ curl -sI 'http://127.0.0.1:8021/static/workhub-modules.css?v=00000000'
cache-control: no-cache
```

带正确 `If-None-Match` 再请求 → `304`，响应头里仍是 `immutable`（304 也给对了头，不然浏览器拿到一个没有策略的 304 会退回自己猜）。

**4. 新增用例**（`tests/test_static_cache.py`，6 条，不用数据库）

| 用例 | 钉住什么 |
|---|---|
| `test_a_static_url_carries_the_hash_of_the_file_contents` | 地址形如 `/static/x.css?v=<8位十六进制>`，两个文件不同版本 |
| `test_one_edited_byte_changes_the_url` | 改内容 → 地址变 |
| `test_a_missing_file_gets_no_invented_version` | 不存在的文件不编版本串 |
| `test_a_versioned_url_may_be_cached_forever` | 对的版本串 → `immutable` |
| `test_a_bare_url_must_be_rechecked_every_time` | 裸地址 → `no-cache` |
| `test_a_stale_version_string_falls_back_to_rechecking` | 旧版本串 → `no-cache` |
| ~~`test_the_page_links_what_the_helper_returns`~~ | 暂时没写：模板那 7 行归界面，等她把引用换成 `{{ static_url(...) }}` 再加回来，否则这条红在本文件之外的原因上 |

变异（该红 / 实际红）：

| 变异 | 该红 / 实际红 | 红的哪几条 |
|---|---|---|
| `static_url` 不拼 `?v=`（照旧返回裸地址） | 3 / 3 | `test_a_static_url_carries_the_hash_of_the_file_contents`、`test_one_edited_byte_changes_the_url`、`test_a_versioned_url_may_be_cached_forever`（地址不带版本串 → 服务端当然按裸地址给 `no-cache`，这条也跟着红） |
| `_static_digest` 改成返回常量 `"00000000"`（等于手写常量） | 2 / 2 | `test_one_edited_byte_changes_the_url`、`test_a_stale_version_string_falls_back_to_rechecking`（版本串恒等于 `00000000`，于是「旧版本串」那个请求被认成了当前版本，进了长缓存） |
| 缓存头分支写死 `no-cache`（对的一律不认） | 1 / 1 | `test_a_versioned_url_may_be_cached_forever` |
| 缓存头分支写死 `immutable`（不对的也长缓存） | 2 / 2 | `test_a_bare_url_must_be_rechecked_every_time`、`test_a_stale_version_string_falls_back_to_rechecking` |

四次变异都在同一棵工作区里做、做完立刻 `cp` 还原，`git diff` 与备份一致。

## 四、没动的

- `templates/`、`static/` 一行没碰（7 处引用由界面自己改）。
- 服务器重启方式、日志、别的路由都没动；没有迁移。
- 演示站 8000 仍是负责人起的进程，我没有碰它（临时实例用的是测试库，已在 8021 关掉）。

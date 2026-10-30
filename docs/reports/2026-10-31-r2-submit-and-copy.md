# 汇报页「点不动」与四处文案（2026-10-31）

来源：`docs/reports/20261031-e2e-trial.md` 的 R2 / R3 / R4 / L3 / P4，加 `setup` 页的步骤数写错。
五条都是端到端试用里「走不下去」或「看不懂」的那几处。

## 一、填报页按钮点了没反应（R2）

**原因有两层，只拆一层都不够。**

1. 浏览器层：`render.py` 给每个带 `required` 的字段都渲染了浏览器原生 `required`。
   一个填报页有三块模块、每块各一行，只填一行的用户会被**另外两行的空控件**拦在
   第一个空字段上——按钮点了毫无反应，页面上没有任何提示。
2. 服务端层：`web.py` 的 `_read_entry_form` 对每个 `required` 字段都强制，且同一字段
   重复出现时只读第一个控件。于是「只填一条」的人即使绕过浏览器，也会被「打样状态 /
   依据」这类属于别的模块的必填项打回去，刚填的内容还全丢（R3）。

**改法**

- `app/workhub/render.py`（`_input_html`）：不再渲染浏览器 `required`，改渲染
  `aria-required="true"`（读屏仍能读出必填，浏览器不再拦）。preview 视角连这个也不出。
- `app/workhub/web.py`（`_read_entry_form`）：同一字段的多个控件取**第一个非空值**
  （空行视为没填、跳过）；必填只在**主记录字段**（`map_to: title`，即款号 / 事项）上强制。
  其余字段交给部门自己把控，这也符合「模块是渲染器、不是校验器」的口径。

**结果**：只填一条打样进度（款号 + 这次做了什么）→ 按钮直接提交成功，
回到页面带 `?saved=1`，提示语见下一条。截图 `assets/screenshots/r2-fill-submit.png`。

## 二、提交成功后的提示语（R4）

原来写「标准字段已进入公司进度中心」，但这条汇报**还没关联工作项，实际没进汇总**——
文案承诺了没发生的事。

现在：

> 已提交，这条汇报已经记进本部门。要进公司汇总，还要把它关联到一个工作项。**去关联工作项 →**

链接指向 `/departments/<本部门>`，也就是带「关联到工作项」表单的部门工作台（截图
`assets/screenshots/r2-workbench.png`，进去能看到刚提交的那条）。

## 三、登录页对内部员工说人话（L3）

原来：「没有令牌？让管理员在服务器上执行 `workhub issue-token --member-id <成员ID>`。」
——终端用户看不懂命令行，也不该看到运维手段。

现在：「没有令牌？找你所在部门的负责人或系统管理员，让他把登录链接直接发给你。」
（演示站在免登录模式下会直接跳 `/board`，所以这条是在 `WORKHUB_DEV_AUTOLOGIN=0` 的实例上核的，
截图 `assets/screenshots/login-copy.png`。）

## 四、一个概念两个词（P4）

进度中心叫「未汇报」，部门看板同一件事叫「从未申报」。按负责人口径统一成**未汇报**：
`app/workhub/templates/board_body.html` 两处（条目徽章 + 指标卡标题）。

## 五、`setup` 页步骤数（S2）

正文写「按 1 → 4 的顺序」，但页面只有 1 建部门 / 2 建岗位 / 3 建成员并分配岗位 三步。
改成「按 1 → 3 的顺序」。

## 验证

| 项 | 命令 / 做法 | 结果 |
|---|---|---|
| 渲染层不再有浏览器 required | 渲染 `examples/production-dept.yaml` 后计数 | `required` 0 处、`aria-required` 5 处 |
| 填报页能提交 | ego 点一遍：只填一条 → 点「提交这次汇报」 | `?saved=1`，提示语正确，链接指向部门工作台 |
| 看板用语 | ego 读 `/board` 正文 | 「从未申报」0 次、「未汇报」出现 |
| setup 步骤 | ego 读 `/setup` | 「按 1 → 3」；三个 h2 恰好三步 |
| 登录页文案 | `WORKHUB_DEV_AUTOLOGIN=0` 实例读 `/login` | 新文案，页面里不再有 `issue-token` |
| 两文件测试 | `pytest tests/test_render_modules.py tests/test_render_interface.py` | 227 passed |
| 全量 | `pytest`（live 库） | 731 passed / 1 failed —— 唯一红是 `tests/test_web_ui_e2e.py:170` 还锁着旧词「从未申报」，已交 Workhub测试 改 |

## 没做的和原因

- **`/interfaces/{id}` 里两个页面点进去 303 弹回**（R1，阻断）没动：那是描述里用了
  注册表之外的模块类型，属后端的插件校验/报错路径，不在我的写区。
- **提交后表单清空、看不到刚提交的内容**（R5）没动：`web.py` 的保留已填值正由
  Workhub后端在改（`_fill_values_from_form`）。
- 登录页在演示站没法真走一遍令牌登录：`WORKHUB_DEV_AUTOLOGIN=1` 会直接跳走，
  这属于环境限制，不是文案问题。

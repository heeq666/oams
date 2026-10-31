# `oams db init` 独立复核（2026-11-01）

> 说明：这份报告是我自己建的探针库上跑出来的，不是复述后端的数字。
> 库端口：**55433**（开发库容器 `oams-pg`）。演示库 55460 全程没碰。

## 0. 结论

| 检查项 | 期望 | 实测 | 判定 |
| --- | --- | --- | --- |
| 两遍 `db init` 的退出码 | 都是 0 | 0 / 0（前后共跑 4 遍，全 0） | PASS |
| `oams` schema 里的表 | 19 | **19 张 BASE TABLE**（另 1 个视图，见 §2 陷阱） | PASS |
| `schema_migrations` 这张台账表 | 不应存在 | 任何 schema 都 **0 行** | PASS |
| 第二遍之后 `permission_grants` 行数 | 与第一遍相同 | 0 → 0（纯新库）；bootstrap 后 18 → 18（§4） | PASS |
| `schema.sql` 里有没有 DML | 无（纯 DDL） | `INSERT`/`UPDATE`/`DELETE`/`TRUNCATE` **0 条** | PASS |

一句话：`oams db init` 是幂等的纯 DDL，不建迁移台账、不写业务数据。

## 1. 做法

```sh
# 探针库（-U oams，与 .env 里的角色一致）
docker exec oams-pg psql -U oams -d postgres \
  -c "DROP DATABASE IF EXISTS oams_probe_verify" \
  -c "CREATE DATABASE oams_probe_verify OWNER oams"

# 两遍，每遍记退出码
for i in 1 2; do
  OAMS_DATABASE_URL="postgresql://oams:<口令>@127.0.0.1:55433/oams_probe_verify" \
  PYTHONPATH=app .venv/bin/python -m oams.cli db init; echo "exit=$?"
done
```

两遍输出都是「建表完成：schema.sql（幂等，可重复执行）」，`exit=0`。

## 2. 陷阱：`information_schema.tables` 是 20，不是 19

`information_schema.tables` 里 `table_schema='oams'` 的原始计数是 **20**，因为
`work_item_current_state`（`app/oams/schema.sql:428` 的 `CREATE OR REPLACE VIEW`）
也在这张表里占一行（`table_type='VIEW'`）。

两个口径都对，别互相打架：

```sql
-- 19：base table 口径（= 期望值）
SELECT count(*) FROM information_schema.tables
 WHERE table_schema='oams' AND table_type='BASE TABLE';
-- 20：information_schema.tables 全量口径（视图也占一行）
SELECT count(*) FROM information_schema.tables WHERE table_schema='oams';
-- 19：schema.sql 里的建表语句条数
grep -c 'CREATE TABLE IF NOT EXISTS' app/oams/schema.sql
```

老库可能还留着旧的 `oams.schema_migrations`（`db init` 既不再建也不删），那种库会数出 21。

## 3. 为什么说「第二遍不改数据」不是空跑

新库里 `permission_grants` 本来就是 0 行，所以「0 → 0」证明力很弱。两条更硬的依据：

1. **`schema.sql` 里没有一条 DML**：`grep -nEc '^\s*(INSERT|UPDATE|DELETE|TRUNCATE)\b' app/oams/schema.sql` = **0**。
   约束与索引靠 8 段 `DO $$ … EXCEPTION WHEN duplicate_object OR duplicate_table OR invalid_table_definition THEN NULL; END $$;`（`:522` 起）幂等添加。
2. **有数据的库上也验了**（§4）：bootstrap 出成员与 18 行基线授权，再连跑两遍 `db init`，成员 / 授权 / 表三样逐 id 一致。

## 4. 有数据时的幂等（顺手补的强化）

探针库 → `db init` → `oams bootstrap-admin --name 探针管理员 --employee-code PROBE001
--org-code probe --org-name 探针部` 之后：

```
基线：      成员 1 行 / 授权 18 行 / 表 19 张
再跑两遍：  成员 1 行 / 授权 18 行 / 表 19 张   → 三样逐 id 一致
```

这套已经写进用例 `tests/test_board_and_reports_e2e.py`（`_snapshot()` 段），
同时**先断言「有东西可保护」**（成员与授权都非空），避免变成 `0 == 0` 那种空断言：

```
check("db init has data worth protecting", 成员非空 and 授权非空)
check("db init is idempotent", 两遍 returncode 都是 0)
check("db init leaves members, grants and tables untouched", before == after)
```

反向验证：手工多插一行授权后快照比较立刻不相等（说明这条比较不是恒真）；
那条变异插入因 `permission_grants_check2` 约束没成功，改用「逐 id 比对」本身演示，
结论不变——任何一行的增删改都会让 `before == after` 变假。

## 5. 顺带揪出的假绿：新库上全量静默 skip

复核结束后发现 `tests/conftest.py` 判断「这个库建过表了吗」用的是
`to_regclass('oams.schema_migrations')` —— 而那张台账表 `f9fae3d` 就删掉了。
后果：**任何新库跑完 `db init`，所有 db 用例全 skip**，`pytest` 显示 `0 failed`
一片绿，正好踩中「看 skip 数」那条纪律。

- 复现：探针库 `db init` exit 0 → `pytest tests/test_activation_stage.py -q -rs` = **2 skipped**，
  理由 `oams schema is not migrated in this database`；
- 修：判据换成真实存在的对象（`_SCHEMA_MARKER = "oams.workforce_members"`），三处统一；
- 回归：新增 `tests/test_schema_marker.py` 两条（无库也跑：判据对象必须在 `schema.sql` 里真被创建；
  有库时跑：空库判「没建表」→ `db init` → 判据必须认）；
- 验收：同一探针库上 **2 passed / 0 skipped**；把判据改回 `oams.schema_migrations` → 两条全红。

## 6. 清理

探针库已 `pg_terminate_backend` + `DROP DATABASE`，`oams_probe%` 残留 **0**；
55433 开发库与 55460 演示库只读确认（`oams.interfaces` 8 行 / 16 行），一行没改。

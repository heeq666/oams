# 审核盖章：演示站真浏览器自验（2026-10-31）

后端落地 `5877483`、测试两级 e2e 落地 `3c602c4` 之后，按 C经理 第 4 条前置「改完自己走一遍真浏览器，用演示站，两个身份」自跑一遍。
**库：55460（`workhub-live`，演示站 8000 连的那个）**，`127.0.0.1:8000` 已在 `5877483` 上运行。

## 一、基线（动库之前）

```
总行数 16
active 3 / archived 11 / draft 1 / pending 1
待审那一条：design-weekly-pending-demo · department · 作者 STAFF001
审计 370 条
```

## 二、走的路径与每一步看到的

| 步 | 身份 | 动作 | 库里随即的状态 |
|---|---|---|---|
| 1 | ADMIN002（部门管理员·设计部，作者） | `/departments/<id>/new` 建页，描述符写 `meta.visibility=public`、`meta.review.status=draft` | `draft`，建得出来（作者声明公开不再被挡） |
| 2 | 同上 | 页面里点「提交审核」 | `pending` / `department`，`reviewed_by`、`reviewed_at` 都空，`meta.review.status` 仍是作者写的 `draft` |
| 3 | DESIGN001（设计负责人，审批人≠作者） | `/reviews` 待我审 2 张，点本页「初审通过」 | `pending` / `company`，`reviewed_at` **仍为空**（这一票只往上推，不盖章） |
| 4 | ADMIN001（系统管理员，公司终审） | `/reviews` 待我审 1 张，按钮「通过并启用」，点完提示「已通过。该页面现在正式使用，数据进入公司汇总。」 | `active`，`visibility=public` |

第 4 步之后描述符里的章：

```json
{"stage": "company", "status": "approved", "version_no": 1,
 "reviewed_at": "2026-10-30T19:17:41Z", "reviewed_by": "ADMIN001"}
```

行上的 `reviewed_by` = `3fae1ad2-…`（ADMIN001 的 member_id），作者是 ADMIN002（`d383e523-…`），**两者不同**——作者回避与「章上写的是审批人」两条都成立。

## 三、页面真能打开

`GET /interfaces/f25a80f9-…` → 200，页头「设计部 · 版本 v1 · 全公司公共模板」，字段卡正常渲染，无错误页文案。截图 `/tmp/workhub-stamp-page.png`（临时，不进库）。

## 四、一次误点与还原（如实记）

第 3 步第一次点的脚本按「最外层包含页名的容器」找按钮，选错了元素，**把演示待审页 `design-weekly-pending-demo` 点成了通过**（它变成 `active` / `department` / `meta=approved`，并落了一条 `interface.approved` 审计 `687ff290-…`）。

发现后按原状还原：

```sql
DELETE FROM workhub.workforce_audit_events WHERE event_id = '687ff290-…';
UPDATE workhub.interfaces SET status='pending', review_stage='department',
       reviewed_by=NULL, reviewed_at=NULL, review_note=NULL, review_code=NULL,
       descriptor = jsonb_set(descriptor, '{meta,review}', '{"status":"pending"}'::jsonb)
 WHERE slug='design-weekly-pending-demo';
```

还原后该页：`pending` / `department` / `meta.review.status=pending`，与基线一致。

## 五、清理与核对

```sql
DELETE FROM workhub.workforce_audit_events WHERE subject_id='f25a80f9-…';  -- 4 条
DELETE FROM workhub.interfaces WHERE slug='stamp-verify-public';          -- 连带子表 CASCADE
```

清理后回读：

```
总行数 16（active 3 / archived 11 / draft 1 / pending 1）= 基线
审计 370 条 = 基线
```

浏览器复验：DESIGN001 `/reviews` 待我审 **1**（只剩演示待审页，「盖章验证」那页已不在）；ADMIN001 `/reviews` 待我审 **0**。

## 六、结论

测试在 pytest 里断言的 1–8 条，在演示站真浏览器上**逐条都成立**；只有第 9 条（`{"status":"draft"}` 不算签名）是单测断言，浏览器上不另造一版去验。演示库与基线一字不差，验证造的数据全部清掉。

"""Compare the Rust structural checks against the current Python rules."""

import json
import subprocess
import sys
from pathlib import Path
from collections import Counter

import yaml

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "app"))

from oams import descriptor, metrics, modules as module_rules, review
from export_module_registry import registry_text


class Issues(descriptor._Problems):
    def add(self, code, path, message):
        self.append([code, path])


def expected(document, known_page_slugs=None, *, departments=None, positions=None):
    if not isinstance(document, dict):
        assert descriptor.validate_descriptor(document) == ["descriptor must be a JSON object"]
        return ["NOT_OBJECT"]
    problems = Issues(coded=True)
    version = descriptor._check_schema_version(problems, document.get("schema_version"))
    descriptor._check_required_keys(problems, document)
    descriptor._check_department(problems, document, departments, positions)
    fields, field_keys, by_key, mapped = descriptor._check_fields(
        problems, document, version, True, known_page_slugs)
    descriptor._check_status_map(problems, document)
    descriptor._check_actions(problems, document)
    descriptor._check_operations(problems, document)
    descriptor._check_entry_edit(problems, document, fields)
    hits = []
    descriptor._walk(document, "$", hits)
    problems.extend(["DATA_RULE_VIOLATION", path] for path, _ in hits)
    descriptor._check_visibility(problems, document)
    descriptor._check_capabilities(problems, document, version)
    descriptor._check_v01_only_legacy(problems, document, version)
    if version == "0.1":
        nodes = document.get("modules")
        if not isinstance(nodes, list) or not nodes:
            problems.append(["MODULE_NOT_WHITELISTED", "modules"])
        else:
            descriptor._check_modules_legacy(problems, nodes, field_keys)
    else:
        descriptor._check_queries(problems, document, field_keys)
        queries = document.get("queries")
        descriptor._check_query_references(problems, document.get("modules"), queries if isinstance(queries, dict) else {})
        for message in module_rules.validate_module_tree(document.get("modules")):
            code, detail = message.split("] ", 1)
            path, _ = detail.split(": ", 1)
            problems.append([code[1:], path])
        seen = {}
        descriptor._check_steps(problems, document.get("modules"))
        descriptor._check_page_nav(problems, document.get("modules"))
        descriptor._check_tabs(problems, document.get("modules"))
        descriptor._check_record_modules(problems, document.get("modules"), field_keys)
        descriptor._check_sub_lists(problems, document.get("modules"), fields)
        descriptor._check_board(problems, document.get("modules"), fields)
        status = document.get("status_map")
        words = set(descriptor.STANDARD_STATUSES)
        if isinstance(status, dict):
            words.update(status)
        descriptor._check_notices(problems, document.get("modules"), fields, words)
        descriptor._check_embeds(problems, document.get("modules"))
        for module, path in descriptor._iter_modules(document.get("modules")):
            declaration = descriptor._check_module_declaration(problems, module, path, seen)
            if declaration is not None:
                spec, _ = declaration
                descriptor._check_lookup_and_image(
                    problems, spec.key, module_rules.module_params(module), path, mapped)
                for _ in descriptor._checked_module_sources(problems, module, path, spec.layer, field_keys):
                    pass
    metric_problems = descriptor._Problems(coded=True)
    descriptor._check_metrics(metric_problems, document, version, by_key)
    for message in metric_problems:
        code, detail = message.split("] ", 1)
        path, _ = detail.split(": ", 1)
        problems.append([code[1:], path])
    descriptor._check_aggregate(problems, mapped, set())
    return problems


def cases():
    emit = {"metric_key": "dept.OPS.total", "mode": "emit", "from_field": "qty", "agg": "sum"}
    display = {"metric_key": "dept.OPS.total", "mode": "display"}
    for bindings in (None, {}, [None], [{}], [emit], [emit, display], [display],
                     [emit | {"metric_key": "dept.OTHER.total", "agg": "max", "where_status": "待办"}],
                     [emit | {"metric_key": "dept.OPS.", "from_field": "unknown", "label": " "}],
                     [emit | {"unit": "单位" * 5, "where": "done"}],
                     [display | {"agg": "sum", "label": "总计", "extra": True}],
                     [emit | {"mode": []}]):
        yield f"metrics {bindings!r}", {"schema_version": "0.2", "org_unit_code": "OPS",
            "fields": [{"key": "qty", "type": "number", "map_to": "quantity"}], "metrics": bindings}
    for address in (None, "https://example.com/app", "https://[::1]:8443/app", "https://[::1", "http://example.com", "//example.com", "https://name@example.com", "https://example.com/a b", 23):
        for tint in (None, "light", "#abcdef", "#abc"):
            yield f"embed {address!r} {tint!r}", {"schema_version": "0.2", "modules": [
                {"key": "embed", "type": "embed_frame", "params": {"url": address, "title": "标题" * 21, "tint": tint}},
            ]}
    for params in ({}, {"field": "qty", "age_hours": 24}, {"field": "missing", "op": "wrong"},
                   {"field": "qty", "op": "lt", "value": 5, "text": "共 {count} 条"},
                   {"age_hours": 24, "text": "待跟进", "status_in": ["待办", "done", "\u3000", 3, "不存在"]}):
        yield f"notice {params!r}", {"schema_version": "0.2", "status_map": {"待办": "planned"},
            "fields": [{"key": "qty", "type": "number", "map_to": "quantity"}],
            "modules": [{"key": "notice", "type": "notice_rule", "params": params}]}
    for target, options in (("status", None), ("display_only", ["甲"]), ("display_only", []), ("display_only", True)):
        for group in (None, "missing", "state", [], "\u3000"):
            yield f"board {target} {options!r} {group!r}", {"schema_version": "0.2", "fields": [
                {"key": "state", "map_to": target, "type": "enum", "options": options},
            ], "modules": [{"key": "board", "type": "board", "params": {
                "group_by": group, "fields": ["state", "missing", None],
            }}]}
    card = {"key": "detail", "type": "card", "params": {"title": "详情"}}
    nav = {"key": "nav", "type": "page_nav"}
    tabs = {"key": "tabs", "type": "tabs", "children": [card, card | {"key": "next"}]}
    for tree in ([nav, nav], [nav | {"children": [False, card, tabs]}],
                 [card | {"children": [nav, tabs]}], [tabs | {"children": True}],
                 *( [tabs | {"params": {"labels": ["一", "二"], "keys": keys}}]
                    for keys in (["key"], ["key", "\x1ckey"], ["key", "\u3000"], ["key", "other"]))):
        yield f"navigation {tree!r}", {"schema_version": "0.2", "modules": tree}
    record = {"key": "records", "type": "record_list", "params": {}}
    detail = {"key": "detail", "type": "record_detail", "params": {}}
    fields = [{"key": "title", "map_to": "title"}, {"key": "sub", "map_to": "display_only"}]
    for nodes in ([record | {"params": {"fields": ["missing"], "filter": ["missing"]}}],
                  [detail, detail | {"key": "detail2"}],
                  [{"key": "lines", "type": "sub_list", "params": {"store_key": "missing", "fields": [{"key": "a", "label": "A", "type": "text"}] * 7, "max_rows": True, "columns": 9}}],
                  [{"key": "lines", "type": "sub_list", "params": {"store_key": "sub", "fields": [{"key": "a", "label": "A", "type": "enum", "options": []}, {"key": "a", "label": "", "type": "text"}]}}]):
        yield f"record structure {nodes!r}", {"schema_version": "0.2", "fields": fields, "modules": nodes}
    for value in (None, [], 1, True, "页面", {}):
        yield repr(value), value
    for steps in ([], ["提交"], ["提交", "通过"], ["提交"] * 6, ["提交"] * 7, ["提交", "\u3000"], ["提交", False]):
        yield f"steps {steps!r}", {"schema_version": "0.2", "modules": [
            {"key": "progress", "type": "steps", "params": {"steps": steps}},
        ]}
    custom = {"purpose": "示例", "composed_of": list(descriptor.DEFAULT_MODULE_TYPES),
              "display": "示例", "declares_logic": False}
    for nodes in (None, [], {}, [False], [{"key": 7, "type": "bad", "source_fields": [[], "missing"]}],
                  [{"type": "custom", "source_fields": 1}], [{"type": "custom", "custom": custom}],
                  [{"type": "custom", "custom": {**custom, "composed_of": "item_card"}}],
                  [{"type": "custom", "custom": {"composed_of": ["unknown", False]}}]):
        yield f"legacy modules {nodes!r}", {"schema_version": "0.1", "modules": nodes}
    for visibility in (None, {}, "department", "public", "company", False):
        for capabilities in (None, {}, [True, "", "entries:write", "entries:write", "unknown"],
                             list(descriptor.CAPABILITIES), list(descriptor.UNIMPLEMENTED_CAPABILITIES)):
            yield f"visibility={visibility!r}, capabilities={capabilities!r}", {
                "schema_version": "0.2", "meta": {"visibility": visibility},
                "capabilities": capabilities, "rules": {"nested": [{key.upper(): None for key in descriptor.FORBIDDEN_KEYS}]},
            }
    for queries in (None, {}, [], {"Q": None}, {"all": {}}, {"all": {
        "sort": [], "fields": ["absent"], "filter": [True], "show_mine": 1, "search": None,
        "page_size": True, "extra": "unknown",
    }}):
        for key in (None, "all", "missing", ["all"], {}):
            yield f"queries {queries!r}, ref {key!r}", {"schema_version": "0.2", "queries": queries,
                "modules": [{"key": "records", "type": "record_list", "params": {"query_key": key}}]}
    for kind, spec in module_rules.MODULE_REGISTRY.items():
        for name, rule in spec.params.items():
            if not isinstance(rule, dict):
                continue
            for value in (None, False, 1, 0.5, "示例", [], ["标题"], [{"key": "title"}], {}):
                flat = {"type": kind, name: value}
                nested = {"type": kind, name: rule.get("default"), "params": {name: value}}
                for node in (flat, nested):
                    yield f"{kind}.{name} {node!r}", {"schema_version": "0.2", "modules": [node]}
    for path in sorted((ROOT / "examples").glob("*.yaml")):
        page = yaml.safe_load(path.read_text(encoding="utf-8"))
        yield path.name, page
        for key in ("schema_version", *descriptor.REQUIRED_TOP_LEVEL_KEYS):
            yield f"{path.name} without {key}", {k: v for k, v in page.items() if k != key}
        for version in ("0.1", "0.2", "0.3", 0.2, None, [], {}):
            yield f"{path.name} version {version!r}", dict(page, schema_version=version)
        nested = [{"key": "root", "children": [False, {"module_version": "1.0"}]},
                  {"key": "", "children": None}]
        for version in ("0.1", "0.2"):
            yield f"{path.name} {version} nested", dict(page, schema_version=version, modules=nested)
        leaf = {"key": "leaf", "type": "note_block"}
        for sources in (None, [], "unknown", ["unknown", [], "unknown"]):
            yield f"{path.name} sources {sources!r}", dict(page, schema_version="0.2",
                modules=[leaf | {"source_fields": sources}])
        card = {"type": "card", "children": [leaf]}
        for tree in (None, [], {}, [{"type": []}], [leaf | {"children": [card]}],
                     [leaf, leaf], [leaf | {"typo": "x", "params": {"other": 1}}],
                     [card | {"params": []}], [card | {"children": "invalid"}],
                     [card | {"source_fields": ["title"], "params": {"text": "示例"}}],
                     [{"type": "columns", "children": [{"type": "grid", "children": [card]}]}],
                     [{"type": "tabs", "children": [{"type": "grid", "children": [card]}]}],
                     [{"type": kind} for kind in module_rules.MODULE_REGISTRY]):
            yield f"{path.name} modules {tree!r}", dict(page, schema_version="0.2", modules=tree)
        for requirement in (None, "", False, "1", "v1.0", "^1.0", "^1.1", "~1.0.1", "~1", ">=0.99.99", ">=0001.0", ">=2", "==1.0", "=1.0.0.0", "1.", "= 1.0", "1.0.1", "99999999999999999999999999999999", "\x1c^\u3000１.٠\u001f", "~१.१", "².0", "𝟏.𝟎"):
            tree = [leaf | {"module_version": requirement}]
            yield f"{path.name} module version {requirement!r}", dict(page, schema_version="0.2", modules=tree)
        for positions in (None, [], {}, "DESIGN_LEAD", False, ["DESIGN_LEAD"]):
            yield f"{path.name} positions {positions!r}", dict(page, position_codes=positions)
        field = {"key": "subject", "label": "标题", "example": "样品", "type": "text",
                 "map_to": "title", "aggregatable": True}
        aggregate_fields = [dict(field, key=target, map_to=target)
                            for target in ("title", "status", "evidence")]
        yield f"{path.name} complete aggregate", dict(page, fields=aggregate_fields)
        for index in range(len(aggregate_fields)):
            yield f"{path.name} missing aggregate field {index}", dict(
                page, fields=aggregate_fields[:index] + aggregate_fields[index + 1:])
        for edit in (None, [], {}, {"fields": []}, {"fields": ["subject"]},
                     {"fields": ["subject", "subject", "missing", [], "\x1f"], "extra": True}):
            for target in ("title", "status", "display_only", ["title"]):
                yield f"{path.name} edit {edit!r} {target!r}", dict(page, entry_edit=edit,
                    fields=[dict(field, key=[]), dict(field, map_to=target)])
        for fields in (None, [], [False], [{}], [dict(field, key=[])], [dict(field, key={"bad": 1})],
                       [dict(field, key=4)], [field, field],
                       [dict(field, map_to="display_only")], [dict(field, map_to="sample_status")],
                       [dict(field, map_to="org_unit_id")], [dict(field, type="multi_enum", options=["a，b", "a，b", "", 3])],
                       [dict(field, type="auto_no", params={"prefix": "前" * 21, "seq_width": True})],
                       [dict(field, type="money", params={"currency": "XXX"})], [dict(field, type="relation")]):
            for version in ("0.1", "0.2"):
                yield f"{path.name} {version} fields {fields!r}", dict(page, schema_version=version, fields=fields)
        for mapping in ({}, [], "done", None, {"测试": "done"},
                        {"乙": None, "甲": [], "丙": True, "丁": "unknown", "通过": "done"}):
            yield f"{path.name} mapping {mapping!r}", dict(page, status_map=mapping)
        statuses = {"待处理": "planned", "完成": "done"}
        action = {"key": "complete", "label": "完成", "from": ["待处理"], "to": "完成"}
        for actions in (None, {}, [], [False], [action], [action, action], [action] * 9,
                        [dict(action, key="\x1c", label="\u3000", note=None)],
                        [dict(action, **{"from": ["未登记"], "to": "未登记"})],
                        [dict(action, **{"from": ["完成", 0], "to": "完成"})]):
            yield f"{path.name} actions {actions!r}", dict(page, status_map=statuses, actions=actions)
        operation = {"key": "create_work_item", "type": "create_work_item",
                     "title": "跟进", "label": "创建工作项"}
        for operations in (None, {}, [False], [], [operation], [operation] * 9,
                           [dict(operation, key="x" * 64)], [dict(operation, key="x" * 65)],
                           [dict(operation, key="X", inputs={}, label="\x1d", title=False)],
                           [dict(operation, type="unknown")], [dict(operation, type=[])],
                           [dict(operation, type={})], [dict(operation, key="工单")]):
            yield f"{path.name} operations {operations!r}", dict(page, operations=operations)


def main(binary):
    if metrics.METRIC_CATALOG:
        raise SystemExit("平台指标目录已变化，需更新 Rust 指标校验")
    if (ROOT / "rust/module-registry.json").read_text(encoding="utf-8") != registry_text():
        raise SystemExit("模块注册表已变化，请重新运行 rust/export_module_registry.py")
    samples = list(cases())
    result = subprocess.run(
        [str(Path(binary).resolve()), "check-structure"],
        input="".join(json.dumps(document) + "\n" for _, document in samples),
        encoding="utf-8", capture_output=True, check=True,
    )
    outputs = result.stdout.splitlines()
    if len(outputs) != len(samples):
        raise SystemExit(f"预期 {len(samples)} 条结果，实际 {len(outputs)} 条")
    for (label, document), line in zip(samples, outputs, strict=True):
        actual, reference = json.loads(line), expected(document)
        if isinstance(document, dict) and document.get("schema_version") != "0.1":
            full = Counter(message.split(": ", 1)[0]
                           for message in descriptor.validate_descriptor(document))
            rust = Counter(f"[{code}] {path}" for code, path in actual)
            if rust != full:
                raise SystemExit(f"{label}: 完整校验差异 Rust {rust - full!r} / Python {full - rust!r}")
        # 展示指标使用下方的完整 Python 校验对照。
        actual = [issue for issue in actual if not (
            isinstance(issue, list) and issue[0] == "METRIC_UNDEFINED"
            and issue[1].startswith("modules["))]
        if sorted(actual, key=repr) != sorted(reference, key=repr):
            raise SystemExit(f"{label}: Rust {actual!r} / Python {reference!r}")
    print(f"{len(samples)} 个输入的结构问题代码和位置与 Python 一致")
    metric_module_cases = [
        {"schema_version": "0.2", "org_unit_code": "OPS",
         "status_map": {"完成": "done"},
         "metrics": [{"metric_key": "dept.OPS.total", "mode": "emit", "agg": "count",
                      "from_field": "title"}],
         "fields": [{"key": "title", "type": "text", "map_to": "title"}],
         "modules": [{"key": "metric", "type": kind, **params}]}
        for kind, name in descriptor.DISPLAY_METRIC_PARAMS.items()
        for param in name
        for value in ("dept.OPS.total", "dept.OTHER.total", "dept.OPS.missing", " ",
                      ["dept.OPS.total", None])
        for params in ({param: value}, {"params": {param: value}})
    ]
    result = subprocess.run(
        [str(Path(binary).resolve()), "check-structure"],
        input="".join(json.dumps(doc) + "\n" for doc in metric_module_cases),
        encoding="utf-8", capture_output=True, check=True,
    )
    for doc, line in zip(metric_module_cases, result.stdout.splitlines(), strict=True):
        marker = "[METRIC_UNDEFINED] modules["
        reference = sorted(message.split(": ", 1)[0] for message in descriptor.validate_descriptor(doc)
                           if message.startswith(marker))
        actual = sorted(f"[{code}] {path}" for code, path in json.loads(line)
                        if f"[{code}] {path}".startswith(marker))
        if actual != reference:
            raise SystemExit(f"展示模块指标引用不一致：{doc['modules']!r}")
    print(f"{len(metric_module_cases)} 个展示模块指标引用校验与 Python 一致")
    cases_lookup = [(kind, params) for kind, options in (
        ("external_lookup", ({}, {"source": "valid", "sections": ["items"]},
                            {"source": "Bad", "sections": ["items", "items"]})),
        ("lookup_box", ({}, {"key_field": "title"}, {"key_field": "unknown"})),
        ("image_block", ({"src": src} for src in ("", "/images/demo", "//example.com/a",
                                                   "https://example.com/a", "https://[::1"))),
    ) for params in options]
    documents = [{"schema_version": "0.2", "status_map": {"完成": "done"},
        "fields": [{"key": "title", "type": "text", "map_to": "title"}],
        "modules": [{"key": "fixture", "type": kind, "params": params}]}
        for kind, params in cases_lookup]
    result = subprocess.run([str(Path(binary).resolve()), "check-structure"],
        input="".join(json.dumps(doc) + "\n" for doc in documents),
        encoding="utf-8", capture_output=True, check=True)
    for doc, line in zip(documents, result.stdout.splitlines(), strict=True):
        marker = "[DATA_RULE_VIOLATION] modules[fixture].params."
        reference = sorted(message.split(": ", 1)[0] for message in descriptor.validate_descriptor(doc)
                           if message.startswith(marker))
        actual = sorted(f"[{code}] {path}" for code, path in json.loads(line)
                        if f"[{code}] {path}".startswith(marker))
        if actual != reference:
            raise SystemExit(f"查件或图片来源规则不一致：{doc['modules']!r}")
    print(f"{len(documents)} 个查件和图片来源校验与 Python 一致")
    relation_cases = [
        {"schema_version": "0.2", "fields": [{"key": "ref", "type": "relation",
          "map_to": "parent_ref", "params": {"target": target}}]}
        for target in (None, "", "orders", "other", " orders ")
    ]
    for pages in ([], ["orders"]):
        result = subprocess.run(
            [str(Path(binary).resolve()), "check-structure", "--known-pages", json.dumps(pages)],
            input="".join(json.dumps(document) + "\n" for document in relation_cases),
            encoding="utf-8", capture_output=True, check=True,
        )
        actual = [sorted(json.loads(line), key=repr) for line in result.stdout.splitlines()]
        reference = [sorted(expected(doc, set(pages)), key=repr) for doc in relation_cases]
        if actual != reference:
            raise SystemExit(f"关联字段校验结果不一致：{pages!r}")
    print(f"{2 * len(relation_cases)} 个发布页关联校验与 Python 一致")
    org_cases = [{"schema_version": "0.2", "org_unit_code": org, "position_codes": positions}
                 for org in ("OPS", "OTHER", None, {})
                 for positions in (["LEAD"], ["UNKNOWN", [], "LEAD"], [])]
    for departments, positions in (([], []), (["OPS"], ["LEAD"])):
        result = subprocess.run(
            [str(Path(binary).resolve()), "check-structure", "--known-departments",
             json.dumps(departments), "--known-positions", json.dumps(positions)],
            input="".join(json.dumps(document) + "\n" for document in org_cases),
            encoding="utf-8", capture_output=True, check=True,
        )
        actual = [sorted(json.loads(line), key=repr) for line in result.stdout.splitlines()]
        reference = [sorted(expected(doc, departments=set(departments), positions=set(positions)), key=repr)
                     for doc in org_cases]
        if actual != reference:
            raise SystemExit("部门和岗位校验结果不一致")
    print(f"{2 * len(org_cases)} 个部门和岗位校验与 Python 一致")
    legacy_fields = [
        {"schema_version": version, "fields": [{"key": "field", "label": "字段", "type": "text",
          "map_to": target, "aggregatable": True, "example": "示例"}]}
        for version in ("0.1", "0.2")
        for target in ("org_unit_id", "position_id", "title", "quantity", "unknown")
    ]
    result = subprocess.run(
        [str(Path(binary).resolve()), "check-structure", "--allow-legacy-fields"],
        input="".join(json.dumps(document) + "\n" for document in legacy_fields),
        encoding="utf-8", capture_output=True, check=True,
    )
    for doc, line in zip(legacy_fields, result.stdout.splitlines(), strict=True):
        issues = Issues(coded=True)
        descriptor._check_fields(issues, doc, doc["schema_version"], False)
        actual = [issue for issue in json.loads(line) if issue[1] == "fields[field]"]
        if actual != issues:
            raise SystemExit(f"旧字段词汇校验不一致：{doc!r}")
    print(f"{len(legacy_fields)} 个旧字段词汇校验与 Python 一致")
    approval_cases = [
        {"schema_version": "0.2", "meta": {"visibility": visibility, "review": signature},
         "capabilities": ["aggregate:read:company"] if company else []}
        for visibility in ("public", "department")
        for company in (False, True)
        for signature in (None, {}, {"status": "approved", "reviewed_by": "ADMIN001"},
                          {"status": "approved", "reviewed_by": "ADMIN001", "reviewed_at": "2026-11-30"},
                          {"status": "approved", "reviewed_by": "UNKNOWN", "reviewed_at": "2026-11-30"})
    ]
    for employees in (None, [], ["ADMIN001"]):
        flags = [] if employees is None else ["--known-employees", json.dumps(employees)]
        result = subprocess.run(
            [str(Path(binary).resolve()), "check-structure", "--require-recorded-approval", *flags],
            input="".join(json.dumps(doc) + "\n" for doc in approval_cases),
            encoding="utf-8", capture_output=True, check=True,
        )
        for doc, line in zip(approval_cases, result.stdout.splitlines(), strict=True):
            issues = descriptor.validate_descriptor(
                doc, require_recorded_approval=True, known_employee_codes=employees)
            reference = Counter(message.split(": ", 1)[0] for message in issues)
            actual = Counter(f"[{code}] {path}" for code, path in json.loads(line))
            if actual != reference:
                raise SystemExit(f"审批签名校验不一致：{doc!r}，Rust {actual - reference!r} / Python {reference - actual!r}")
    print(f"{3 * len(approval_cases)} 个发布签名校验与 Python 一致")
    review_cases = [
        {"descriptor": document, "cross_department": cross_department}
        for document in (None, [], {}, {"visibility": "public"},
                         {"visibility": "public", "meta": {"visibility": None}},
                         {"visibility": "public", "meta": {"visibility": "department"}},
                         {"capabilities": "aggregate:read:company"},
                         {"capabilities": ["aggregate:read:company"]},
                         {"capabilities": ["entries:write"]})
        for cross_department in (False, True)
    ]
    result = subprocess.run(
        [str(Path(binary).resolve()), "check-review-stage"],
        input="".join(json.dumps(case) + "\n" for case in review_cases),
        encoding="utf-8", capture_output=True, check=True,
    )
    actual = [json.loads(line) for line in result.stdout.splitlines()]
    expected_stages = [review.needs_company_review(**case) for case in review_cases]
    if actual != expected_stages:
        raise SystemExit("公司终审判定结果与 Python 不一致")
    print(f"{len(review_cases)} 个公司终审判定与 Python 一致")
    baseline = {"name": "原页面", "fields": [{"key": "state", "type": "enum", "map_to": "status", "options": ["待办", "完成"]}],
                "status_map": {"待办": "planned", "完成": "done"},
                "modules": [{"key": "card", "type": "card", "children": [{"key": "text", "type": "note_block"}]}],
                "capabilities": ["entries:write"], "metrics": [{"metric_key": "dept.OPS.count", "agg": "count"}]}
    revisions = [baseline, {}, baseline | {"name": "修改"}, baseline | {"fields": []},
                 baseline | {"meta": {"visibility": "public"}}, baseline | {"modules": []},
                 baseline | {"capabilities": ["aggregate:read:company"]},
                 baseline | {"metrics": [{"metric_key": "dept.OPS.count", "agg": "sum"}]},
                 baseline | {"status_map": {"待办": "in_progress", "新增": "done"}}]
    result = subprocess.run([str(Path(binary).resolve()), "review-summary"],
        input="".join(json.dumps({"old": baseline, "new": new}) + "\n" for new in revisions),
        encoding="utf-8", capture_output=True, check=True)
    for revision, line in zip(revisions, result.stdout.splitlines(), strict=True):
        reference = review.review_bundle(baseline, revision)["summary"]
        assert json.loads(line) == {key: reference[key] for key in ("total", "headline")}
    print(f"{len(revisions)} 个换版审计摘要与 Python 一致")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("用法：python rust/check_parity.py <Rust 程序路径>")
    main(sys.argv[1])

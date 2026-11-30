"""导出迁移期 Rust 需要的模块注册信息，Python 注册表仍是来源。"""

import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "app"))

from oams.modules import MODULE_REGISTRY, MODULE_NODE_KEYS


def registry_text():
    registry = {}
    for key, spec in sorted(MODULE_REGISTRY.items()):
        params = {
            name: {attribute: value for attribute, value in rule.items()
                   if attribute in {"type", "minimum", "maximum", "choices", "required"}}
            for name, rule in spec.params.items() if isinstance(rule, dict)
        }
        registry[key] = {"layer": spec.layer, "version": spec.version, "params": params}
    lines = [f"  {json.dumps(key)}: {json.dumps(value, ensure_ascii=False, sort_keys=True)}"
             for key, value in registry.items()]
    return ('{\n"node_keys": ' + json.dumps(sorted(MODULE_NODE_KEYS))
            + ',\n"modules": {\n' + ",\n".join(lines) + "\n}\n}\n")


if __name__ == "__main__":
    (HERE / "module-registry.json").write_text(registry_text(), encoding="utf-8")

"""休眠的双签删掉之后不许再回来（2026-11-17 负责人决定：休眠的删掉）。

判据落在 `app/oams/schema.sql` 的**文本**上，不建库：这份文件是唯一一份建表
脚本，谁照着旧文档把 `interface_promotion_signatures` 那段贴回来（注释也算），
这里立刻红。表实际建没建、两个库里有没有残留，另有 `tests/test_schema_drift.py`
与 db 用例盯着，这一条只管「有人把删掉的东西写回去」。

删掉的原因：这套双签从没接上过门（`f451897` 一并删了常量、读取/写入函数与
用例），留着表和注释只会让下一个人以为它还生效、照着它写代码。
"""

from __future__ import annotations

import pathlib

SCHEMA = pathlib.Path(__file__).resolve().parents[1] / "app" / "oams" / "schema.sql"


def test_the_dormant_promotion_signature_table_stays_deleted():
    text = SCHEMA.read_text(encoding="utf-8")

    assert "interface_promotion_signatures" not in text, (
        "schema.sql 里又出现了 interface_promotion_signatures。"
        "页面升公司级的双签已于 2026-11-17 按负责人决定整根删掉，别照旧文档加回来；"
        "真要重新做，先让负责人拍板再动 schema。"
    )

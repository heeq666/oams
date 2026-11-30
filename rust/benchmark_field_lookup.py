"""比较逐次扫描字段和建立索引后查找字段的耗时。"""

from statistics import median
from timeit import repeat


def main():
    fields = [{"key": f"field_{i}", "map_to": "title"} for i in range(1000)]
    references = [f"field_{i}" for i in range(990, 1000)] * 100

    def scan():
        return [next(field["map_to"] for field in fields if field["key"] == key)
                for key in references]

    def indexed():
        by_key = {}
        for field in fields:
            by_key.setdefault(field["key"], field)
        return [by_key[key]["map_to"] for key in references]

    assert scan() == indexed()
    for label, lookup in (("逐次扫描", scan), ("建立索引后查找", indexed)):
        elapsed_ms = median(repeat(lookup, number=8, repeat=5)) * 1000 / 8
        print(f"{label}: {elapsed_ms:.2f} ms（1000 个字段、1000 次引用）")


if __name__ == "__main__":
    main()

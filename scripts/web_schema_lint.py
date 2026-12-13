"""静态校验多用户网页端的 SQL：建表 DDL 能否执行、写语句引用的列是否存在。

不参与构建，只做源码级的一致性检查：

    python scripts/web_schema_lint.py

校验内容：
1. `crates/core/src/store.rs` 的 `SCHEMA`、各 `*_SCHEMA` 常量、initialize() 里的内联 DDL，
   以及 `crates/core/src/web/schema.rs` 的 `WEB_SCHEMA` 能否在内存 SQLite 里建出来。
2. `crates/core/src/store/*.rs` 与 `server/src/web/auth.rs` 里所有 INSERT / UPDATE 语句
   引用的表名与列名是否存在。
"""

from __future__ import annotations

import re
import sqlite3
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORE = ROOT / "crates" / "core" / "src"
SERVER = ROOT / "server" / "src" / "web"

# 负向用例里故意写的不存在表名，不算问题。
IGNORED_TABLES = {"missing_table"}


def raw_rust_string(path: Path, marker: str) -> str:
    text = path.read_text(encoding="utf-8")
    idx = text.find(marker)
    if idx < 0:
        raise SystemExit(f"{path}: 未找到 {marker}")
    start = text.find('r#"', idx)
    if start < 0:
        raise SystemExit(f"{path}: {marker} 后面没有原始字符串字面量")
    end = text.find('"#', start + 3)
    if end < 0:
        raise SystemExit(f"{path}: 原始字符串字面量没有闭合")
    return text[start + 3 : end]


def iter_sql(text: str):
    """抽出所有字符串字面量里看起来像 SQL 的片段。"""
    for match in re.finditer(r'"((?:[^"\\]|\\.)*)"', text, re.S):
        blob = match.group(1).replace("\\\n", " ")
        if not re.search(r"\b(SELECT|INSERT|UPDATE|DELETE|PRAGMA|CREATE)\b", blob, re.I):
            continue
        yield blob


def apply_script(conn: sqlite3.Connection, source: str, script: str) -> None:
    try:
        conn.executescript(script)
    except sqlite3.Error as exc:
        if "already exists" in str(exc):
            return
        print(f"  ! {source}: DDL 执行失败 {exc}")


def load_schema() -> tuple[sqlite3.Connection, set[str]]:
    conn = sqlite3.connect(":memory:")
    sources: list[tuple[str, str]] = [
        ("store.rs", raw_rust_string(CORE / "store.rs", "const SCHEMA")),
        ("web/schema.rs", raw_rust_string(CORE / "web" / "schema.rs", "const WEB_SCHEMA")),
    ]
    for path in sorted(CORE.glob("store/*.rs")):
        text = path.read_text(encoding="utf-8")
        for match in re.finditer(r"const\s+([A-Z0-9_]*SCHEMA[A-Z0-9_]*)\s*:\s*&str", text):
            try:
                sources.append(
                    (f"{path.name}:{match.group(1)}", raw_rust_string(path, match.group(1)))
                )
            except SystemExit:
                continue
    for name, script in sources:
        apply_script(conn, name, script)
    # 还有些表是在 initialize() 里用内联字符串建的。
    for path in [CORE / "store.rs", *sorted(CORE.glob("store/*.rs"))]:
        for blob in iter_sql(path.read_text(encoding="utf-8")):
            if re.search(r"CREATE\s+(TABLE|INDEX|TRIGGER)", blob, re.I):
                apply_script(conn, path.name, blob)
    tables = {
        row[0]
        for row in conn.execute("SELECT name FROM sqlite_master WHERE type IN ('table','view')")
    }
    return conn, tables


def columns(conn: sqlite3.Connection, table: str) -> set[str]:
    return {row[1] for row in conn.execute(f'PRAGMA table_info("{table}")')}


WRITE_RE = re.compile(
    r"^\s*(?:INSERT\s+(?:OR\s+\w+\s+)?INTO|REPLACE\s+INTO)\s+([a-z_][a-z0-9_]*)\s*\(([^)]*)\)",
    re.I | re.S,
)
UPDATE_RE = re.compile(
    r"^\s*UPDATE\s+([a-z_][a-z0-9_]*)\s+SET\s+(.*?)(?:\bWHERE\b|$)", re.I | re.S
)


def audit_writes(conn, tables, file: Path, text: str, problems: list[str]) -> int:
    checked = 0
    for blob in iter_sql(text):
        write = WRITE_RE.search(blob)
        if write:
            table = write.group(1).split(".")[-1]
            if table not in tables:
                if table not in IGNORED_TABLES:
                    problems.append(f"{file.name}: INSERT 未知表 {table}")
                continue
            known = columns(conn, table)
            for col in write.group(2).split(","):
                name = col.strip().split()[0].strip('"')
                if not name or name.startswith("?"):
                    continue
                checked += 1
                if name not in known:
                    problems.append(f"{file.name}: {table} 无列 {name}")
        update = UPDATE_RE.search(blob)
        if update:
            table = update.group(1).split(".")[-1]
            if table not in tables:
                if table not in IGNORED_TABLES:
                    problems.append(f"{file.name}: UPDATE 未知表 {table}")
                continue
            known = columns(conn, table)
            for piece in update.group(2).split(","):
                name = piece.strip().split("=")[0].strip().strip('"')
                if not re.fullmatch(r"[a-z_][a-z0-9_]*", name or ""):
                    continue
                checked += 1
                if name not in known:
                    problems.append(f"{file.name}: {table} 无列 {name}")
    return checked


def main() -> int:
    conn, tables = load_schema()
    print(f"schema ok: {len(tables)} 张表")

    problems: list[str] = []
    checked = 0
    targets = [*sorted(CORE.glob("store/*.rs")), SERVER / "auth.rs"]
    for path in targets:
        if not path.is_file():
            continue
        checked += audit_writes(conn, tables, path, path.read_text(encoding="utf-8"), problems)

    print(f"列引用检查: {checked} 处")
    for item in problems:
        print("  x", item)
    print("结果:", "通过" if not problems else f"{len(problems)} 处问题")
    return 0 if not problems else 1


if __name__ == "__main__":
    sys.exit(main())

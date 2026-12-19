"""Quick look at a CSV/TSV file without running code: columns, types, sample rows, stats."""

from __future__ import annotations

import csv
import statistics
from typing import Any

from orqis_core.tools.filesystem import ToolError, WorkspaceGuard

MAX_ROWS = 200_000


def _number(s: str) -> float | None:
    s = s.strip().replace(",", "").replace("£", "").replace("$", "").replace("€", "").rstrip("%")
    try:
        return float(s)
    except ValueError:
        return None


def inspect_table(guard: WorkspaceGuard, path: str, sample_rows: int = 5) -> dict[str, Any]:
    p = guard.resolve(path)
    if not p.is_file():
        raise ToolError(f"'{path}' does not exist")
    suffix = p.suffix.lower()
    if suffix in (".xlsx", ".xls"):
        raise ToolError("Excel files need run_python (pandas.read_excel); inspect_table reads CSV and TSV")
    if suffix not in (".csv", ".tsv", ".txt"):
        raise ToolError("inspect_table reads .csv and .tsv files")
    with p.open(encoding="utf-8-sig", errors="replace", newline="") as f:
        head = f.read(8192)
        f.seek(0)
        try:
            dialect = csv.Sniffer().sniff(head, delimiters=",;\t|")
        except csv.Error:
            dialect = csv.excel_tab if suffix == ".tsv" else csv.excel
        reader = csv.reader(f, dialect)
        header = next(reader, None)
        if not header:
            raise ToolError("The file is empty")
        rows = []
        for i, row in enumerate(reader):
            if i >= MAX_ROWS:
                break
            rows.append(row)
    columns = []
    for c, name in enumerate(header):
        values = [r[c] for r in rows if c < len(r) and r[c].strip() != ""]
        nums = [n for n in (_number(v) for v in values) if n is not None]
        col: dict[str, Any] = {"name": name, "non_empty": len(values), "missing": len(rows) - len(values)}
        if values and len(nums) >= 0.9 * len(values):
            col.update(type="number", min=min(nums), max=max(nums), mean=round(statistics.fmean(nums), 4), sum=round(sum(nums), 4))
        else:
            distinct = set(values)
            col.update(type="text", distinct=len(distinct), examples=sorted(distinct)[:5])
        columns.append(col)
    return {"file": guard.display(p), "rows": len(rows), "rows_capped": len(rows) >= MAX_ROWS, "columns": columns,
            "sample": [dict(zip(header, r, strict=False)) for r in rows[: int(sample_rows)]]}

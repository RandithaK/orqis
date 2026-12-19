import pytest
from orqis_core.tools import filesystem as fs
from orqis_core.tools.filesystem import Root, ToolError, WorkspaceGuard
from orqis_core.tools.shell import parse
from orqis_core.tools.tables import inspect_table


@pytest.fixture
def guard(tmp_path):
    work = tmp_path / "work"
    ro = tmp_path / "readonly"
    (work / "data").mkdir(parents=True)
    ro.mkdir()
    (work / "data" / "sales.csv").write_text("region,revenue\nNorth,100\nSouth,80\nOnline,\n", encoding="utf-8")
    (work / "notes.md").write_text("line one\nline two\nTODO: fix\n", encoding="utf-8")
    (ro / "ref.txt").write_text("reference", encoding="utf-8")
    (tmp_path / "secret.txt").write_text("nope", encoding="utf-8")
    roots = [Root(work.resolve(), "readwrite", "work"), Root(ro.resolve(), "read", "readonly")]
    return WorkspaceGuard(roots, tmp_path / "snapshots")


@pytest.mark.parametrize("bad", ["../secret.txt", "data/../../secret.txt", "C:/Windows/win.ini", "/etc/passwd"])
def test_paths_outside_roots_are_refused(guard, bad) -> None:
    with pytest.raises(ToolError, match="outside"):
        guard.resolve(bad)


def test_read_only_root(guard, tmp_path) -> None:
    assert guard.resolve(str(tmp_path / "readonly" / "ref.txt")).name == "ref.txt"
    with pytest.raises(ToolError, match="read-only"):
        fs.write_file(guard, str(tmp_path / "readonly" / "new.txt"), "x")


def test_list_read_search(guard) -> None:
    listing = fs.list_directory(guard, ".", recursive=True)
    assert {"data/sales.csv", "notes.md"} <= {e["path"] for e in listing["entries"]}
    r = fs.read_file(guard, "notes.md", start_line=2, max_lines=1)
    assert r["content"] == "line two" and r["total_lines"] == 3 and r["truncated"]
    hits = fs.search_files(guard, "*.md", contains="todo")
    assert hits["matches"] == [{"path": "notes.md", "line": 3, "snippet": "TODO: fix"}]


def test_refuses_binary(guard, tmp_path) -> None:
    (tmp_path / "work" / "img.bin").write_bytes(b"\x89PNG\0\0data")
    with pytest.raises(ToolError, match="binary"):
        fs.read_file(guard, "img.bin")


def test_write_edit_delete_with_snapshots_and_restore(guard, tmp_path) -> None:
    created = fs.write_file(guard, "out/report.md", "# Report\nTotal: 1\n")
    assert created["created"] and created["snapshot"] is None
    edited = fs.edit_file(guard, "out/report.md", "Total: 1", "Total: 2")
    assert edited["snapshot"]
    assert (tmp_path / "work" / "out" / "report.md").read_text(encoding="utf-8").endswith("Total: 2\n")
    with pytest.raises(ToolError, match="not found"):
        fs.edit_file(guard, "out/report.md", "missing", "x")
    deleted = fs.delete_file(guard, "out/report.md")
    assert not (tmp_path / "work" / "out" / "report.md").exists()
    guard.restore_snapshot(deleted["snapshot"])
    assert "Total: 2" in (tmp_path / "work" / "out" / "report.md").read_text(encoding="utf-8")


def test_edit_requires_unique_match(guard) -> None:
    fs.write_file(guard, "dup.txt", "a a")
    with pytest.raises(ToolError, match="2 times"):
        fs.edit_file(guard, "dup.txt", "a", "b")


def test_inspect_table(guard) -> None:
    t = inspect_table(guard, "data/sales.csv")
    cols = {c["name"]: c for c in t["columns"]}
    assert t["rows"] == 3
    assert cols["revenue"]["type"] == "number" and cols["revenue"]["sum"] == 180 and cols["revenue"]["missing"] == 1
    assert cols["region"]["type"] == "text" and cols["region"]["distinct"] == 3


@pytest.mark.parametrize("cmd", ["dir & del x", "git status | more", "echo hi > f.txt", "type a; rm b", "echo `x`"])
def test_shell_rejects_chaining(cmd) -> None:
    with pytest.raises(ToolError, match="chaining"):
        parse(cmd, ["dir", "git", "echo", "type"])


def test_shell_allowlist() -> None:
    assert parse("git status", ["git"]) == ["git", "status"]
    with pytest.raises(ToolError, match="not on the allowed"):
        parse("powershell -c whoami", ["git"])


def test_folder_name_prefix_and_default_relative_display(guard, tmp_path) -> None:
    # agents often echo the displayed "folder/file" form back; it must resolve to the same file
    assert guard.resolve("work/notes.md") == (tmp_path / "work" / "notes.md").resolve()
    assert guard.resolve("readonly/ref.txt") == (tmp_path / "readonly" / "ref.txt").resolve()
    assert guard.display(guard.resolve("notes.md")) == "notes.md"  # default folder: plain relative path
    assert guard.display(guard.resolve("readonly/ref.txt")) == "readonly/ref.txt"

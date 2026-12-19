import pytest
from orqis_core.routing.chat_router import classify, route_chat

ALL = {"small", "coding", "reasoning"}


@pytest.mark.parametrize(("text", "role"), [
    ("hi there!", "small"),
    ("What's the capital of France?", "small"),
    ("Write a Python function to dedupe a list", "coding"),
    ("Why does my regex fail on newlines?", "coding"),
    ("Explain the trade-offs between LRU and LFU caching", "reasoning"),
    ("x" * 700, "reasoning"),
])
def test_classify(text, role) -> None:
    assert classify(text)[0] == role


def test_picks_preferred_when_nothing_loaded() -> None:
    d = route_chat("Write a SQL query", ALL, loaded=set())
    assert d.model_id == "coding" and not d.avoided_switch


def test_reuses_more_capable_loaded_model() -> None:
    d = route_chat("hello", ALL, loaded={"reasoning"})
    assert d.model_id == "reasoning" and d.avoided_switch and d.preferred == "small"


def test_switches_when_loaded_model_is_too_weak() -> None:
    d = route_chat("Explain why the sky is blue, step by step", ALL, loaded={"small"})
    assert d.model_id == "reasoning" and not d.avoided_switch


def test_falls_back_to_nearest_installed_role() -> None:
    assert route_chat("Write a Python script", {"small", "reasoning"}, set()).model_id in {"small", "reasoning"}


def test_no_models() -> None:
    with pytest.raises(LookupError):
        route_chat("hi", set(), set())


@pytest.mark.parametrize("text", ["Write a three-line summary to summary.md", "Open notes.txt and fix typos", "plot the sales data"])
def test_tool_requests_go_to_tool_model(text) -> None:
    assert classify(text, tools=True)[0] == "coding"
    assert classify("hello there", tools=True)[0] == "small"

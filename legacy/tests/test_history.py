from orqis_core.history.store import ConversationStore


def test_conversation_roundtrip(tmp_path) -> None:
    store = ConversationStore(tmp_path / "db.sqlite")
    conv = store.create_conversation("Sales questions")
    store.add_message(conv["id"], "user", "What grew fastest?", attachments=[{"name": "sales.csv", "content": "a,b"}])
    reply = store.add_message(conv["id"], "assistant", "", model_id="small", status="streaming")
    store.update_message(reply["id"], content="Online sales.", status="complete", stats={"tok_s": 100.0})
    msgs = store.messages(conv["id"])
    assert [m["role"] for m in msgs] == ["user", "assistant"]
    assert msgs[0]["attachments"][0]["name"] == "sales.csv"
    assert msgs[1]["stats"] == {"tok_s": 100.0} and msgs[1]["content"] == "Online sales."


def test_list_search_rename_delete(tmp_path) -> None:
    store = ConversationStore(tmp_path / "db.sqlite")
    a = store.create_conversation("Quarterly sales")
    b = store.create_conversation("Thesis notes")
    store.add_message(b["id"], "user", "Summarise the routing survey")
    store.add_message(a["id"], "assistant", "Revenue grew", model_id="reasoning")
    listed = store.list()
    assert listed[0]["id"] == a["id"] and listed[0]["last_model"] == "reasoning" and listed[0]["message_count"] == 1
    assert [c["id"] for c in store.list(q="routing")] == [b["id"]]
    store.rename(a["id"], "Q3 sales")
    assert store.conversation(a["id"])["title"] == "Q3 sales"
    assert store.delete(a["id"]) and store.conversation(a["id"]) is None and store.messages(a["id"]) == []


def test_interrupted_streams_are_marked_cancelled_on_restart(tmp_path) -> None:
    path = tmp_path / "db.sqlite"
    store = ConversationStore(path)
    conv = store.create_conversation("x")
    store.add_message(conv["id"], "assistant", "partial", status="streaming")
    store.close()
    assert ConversationStore(path).messages(conv["id"])[0]["status"] == "cancelled"

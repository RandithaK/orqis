from orqis_core.events import EventBus


async def test_publish_reaches_all_subscribers() -> None:
    bus = EventBus()
    a, b = bus.subscribe(), bus.subscribe()
    bus.publish("x", {"n": 1})
    assert (await a.get()).data == {"n": 1}
    assert (await b.get()).type == "x"


async def test_full_queue_drops_oldest() -> None:
    bus = EventBus(queue_size=2)
    q = bus.subscribe()
    for n in range(3):
        bus.publish("n", n)
    assert [q.get_nowait().data for _ in range(2)] == [1, 2]


async def test_unsubscribe() -> None:
    bus = EventBus()
    q = bus.subscribe()
    bus.unsubscribe(q)
    bus.publish("x", 1)
    assert q.empty() and bus.subscriber_count == 0

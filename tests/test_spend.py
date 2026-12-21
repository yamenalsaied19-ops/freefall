import json
import time

from freefall import spend
from freefall.providers.base import StreamTiming

PRICES = {
    "anthropic/claude-haiku-5.5": (1e-6, 5e-6),
    "google/gemini-3.5-flash": (3e-7, 2.5e-6),
}


def test_a_meter_counts_each_request_once_and_only_inside_a_task():
    t = StreamTiming(input_tokens=100, output_tokens=20)
    t.mark_done()  # no task running: nothing recorded, nothing raised
    meter = spend.Meter(model="openrouter:anthropic/claude-haiku-5.5")
    token = spend.CURRENT.set(meter)
    try:
        t = StreamTiming(input_tokens=1000, output_tokens=200)
        t.mark_done()
        t.mark_done()  # a provider that marks twice still counts once
        StreamTiming(input_tokens=500, output_tokens=50, cost_usd=0.01).mark_done()
    finally:
        spend.CURRENT.reset(token)
    assert (meter.calls, meter.input_tokens, meter.output_tokens) == (2, 1500, 250)
    u = meter.summary(PRICES)
    # Reported $0.01, plus 1000 in / 200 out priced from the list.
    assert u["cost_usd"] == round(0.01 + 1000 * 1e-6 + 200 * 5e-6, 6)
    assert u["estimated"] is True
    assert u["calls"] == 2


def test_exact_cost_is_not_marked_estimated_and_unknown_models_are_not_guessed():
    m = spend.Meter(model="openrouter:anthropic/claude-haiku-5.5")
    m.record(10, 5, cost_usd=0.002)
    assert m.summary({}) == {
        "model": "openrouter:anthropic/claude-haiku-5.5",
        "calls": 1,
        "input_tokens": 10,
        "output_tokens": 5,
        "cost_usd": 0.002,
        "estimated": False,
    }
    m = spend.Meter(model="ollama:llama-local")
    m.record(10, 5)
    assert m.summary(PRICES)["cost_usd"] is None, "no price known: tokens only"
    assert spend.Meter(model="x").summary(PRICES) is None, "no model call: no usage"


def test_model_names_match_across_services():
    assert spend.lookup(PRICES, "openrouter:anthropic/claude-haiku-5.5") == (1e-6, 5e-6)
    assert spend.lookup(PRICES, "anthropic:claude-haiku-5-5") == (1e-6, 5e-6)
    assert spend.lookup(PRICES, "gemini:gemini-3.5-flash") == (3e-7, 2.5e-6)
    assert spend.lookup(PRICES, "openai:gpt-9") is None


def test_the_catalog_is_parsed_and_cached_a_day(tmp_path):
    catalog = {"data": [{"id": "a/b", "pricing": {"prompt": "0.000001", "completion": "0.000002"}}, {"id": "bad"}]}
    assert spend.parse_catalog(catalog) == {"a/b": (1e-6, 2e-6)}
    (tmp_path / spend.PRICES_FILE).write_text(
        json.dumps({"fetched_at": time.time(), "prices": {"a/b": [1e-6, 2e-6]}}), encoding="utf-8"
    )
    assert spend.load_prices(tmp_path, fetch=False) == {"a/b": (1e-6, 2e-6)}
    assert spend.load_prices(None, fetch=False) == {}


def test_the_free_pool_costs_nothing_never_a_negative_price():
    # OpenRouter lists its routers at -1 ("varies"); "pool:auto" matched
    # "openrouter/auto" and a task showed -$7,788 (7,631 + 157 tokens at -1).
    prices = {"openrouter/auto": (-1.0, -1.0), "google/gemini-3.5-flash-lite": (1e-7, 4e-7)}
    m = spend.Meter(model="pool:auto")
    m.record(7631, 157)
    s = m.summary(prices)
    assert s["cost_usd"] == 0.0 and s["estimated"] is False and s["calls"] == 1
    assert spend.lookup(prices, "openrouter:openrouter/auto") is None
    assert spend.lookup({"auto": (-1.0, -1.0)}, "x:auto") is None
    other = spend.Meter(model="openrouter:openrouter/auto")
    other.record(100, 10)
    assert other.summary(prices)["cost_usd"] is None, "no usable price: tokens only, never negative"


def test_negative_catalog_prices_are_dropped():
    data = {
        "data": [
            {"id": "openrouter/auto", "pricing": {"prompt": "-1", "completion": "-1"}},
            {"id": "a/b", "pricing": {"prompt": "0.000001", "completion": "0.000002"}},
        ]
    }
    assert spend.parse_catalog(data) == {"a/b": (0.000001, 0.000002)}

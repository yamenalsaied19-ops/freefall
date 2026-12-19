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

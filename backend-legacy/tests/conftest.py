import pytest
from cache import cache


@pytest.fixture(autouse=True)
def isolate_cache_for_tests(monkeypatch):
    """
    Ensure unit tests using mocked databases do not read/write fake data to the live
    Upstash Redis instance and start with a clean L1 cache before each test.
    """
    monkeypatch.setattr(cache, "upstash_url", "")
    monkeypatch.setattr(cache, "upstash_token", "")
    cache.clear_all_l1()
    yield
    cache.clear_all_l1()

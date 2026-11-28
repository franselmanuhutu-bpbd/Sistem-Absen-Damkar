import asyncio
import json
from unittest.mock import AsyncMock, MagicMock, patch
import httpx

from cache import HybridCacheManager, cache


def test_l1_hit_miss_and_deepcopy_isolation():
    asyncio.run(_async_test_l1_hit_miss_and_deepcopy())


async def _async_test_l1_hit_miss_and_deepcopy():
    mgr = HybridCacheManager(enabled=True, max_size=16, upstash_url="", upstash_token="")
    call_count = 0

    async def builder():
        nonlocal call_count
        call_count += 1
        return {"totals": {"HDR": 10}, "items": [1, 2, 3]}

    res1 = await mgr.get_or_set("dashboard", "view:2026-10-25", 60, builder)
    assert call_count == 1
    assert mgr.misses == 1
    assert mgr.l1_hits == 0

    # Mutate returned object and verify internal cache is uncorrupted
    res1["totals"]["HDR"] = 999
    res1["items"].append(4)

    res2 = await mgr.get_or_set("dashboard", "view:2026-10-25", 60, builder)
    assert call_count == 1
    assert mgr.l1_hits == 1
    assert res2["totals"]["HDR"] == 10
    assert res2["items"] == [1, 2, 3]


def test_singleflight_stampede_protection():
    asyncio.run(_async_test_singleflight())


async def _async_test_singleflight():
    mgr = HybridCacheManager(enabled=True, max_size=16, upstash_url="", upstash_token="")
    call_count = 0

    async def slow_builder():
        nonlocal call_count
        call_count += 1
        await asyncio.sleep(0.05)
        return {"computed": call_count}

    results = await asyncio.gather(
        *[mgr.get_or_set("recap", "monthly:2026-10", 60, slow_builder) for _ in range(10)]
    )
    assert call_count == 1
    assert all(r == {"computed": 1} for r in results)
    assert mgr.misses == 1
    assert mgr.l1_hits == 9


def test_stale_while_error_fallback():
    asyncio.run(_async_test_stale_while_error())


async def _async_test_stale_while_error():
    mgr = HybridCacheManager(enabled=True, max_size=16, stale_grace=300, upstash_url="", upstash_token="")
    should_fail = False

    async def flaky_builder():
        if should_fail:
            raise httpx.ConnectTimeout("Supabase connection timed out")
        return {"status": "healthy_data"}

    # Populate with 1s TTL
    val1 = await mgr.get_or_set("dashboard", "key1", 1, flaky_builder)
    assert val1 == {"status": "healthy_data"}

    # Fast-forward L1 entry expiration so it is expired but still within stale_grace
    cache_key = ("dashboard", "key1")
    expires_at, stale_until, stored = mgr._l1[cache_key]
    mgr._l1[cache_key] = (expires_at - 10.0, stale_until, stored)

    should_fail = True
    val2 = await mgr.get_or_set("dashboard", "key1", 1, flaky_builder)
    assert val2 == {"status": "healthy_data"}
    assert mgr.stale_hits == 1


def test_namespace_invalidation_and_l2_upstash_pipeline():
    asyncio.run(_async_test_l2_and_invalidation())


async def _async_test_l2_and_invalidation():
    mgr = HybridCacheManager(
        enabled=True,
        max_size=16,
        upstash_url="https://fake.upstash.io",
        upstash_token="fake-token",
    )

    pipeline_calls = []
    l2_store = {}

    async def fake_pipeline(commands):
        pipeline_calls.append(commands)
        out = []
        for cmd in commands:
            op = cmd[0]
            k = cmd[1]
            if op == "GET":
                out.append({"result": l2_store.get(k)})
            elif op == "SET":
                l2_store[k] = cmd[2]
                out.append({"result": "OK"})
            elif op == "INCR":
                cur = int(l2_store.get(k, "0")) + 1
                l2_store[k] = str(cur)
                out.append({"result": cur})
        return out

    mgr._upstash_pipeline = fake_pipeline

    build_runs = 0

    async def builder():
        nonlocal build_runs
        build_runs += 1
        return {"run": build_runs}

    # 1. Cold miss -> populates L1 & L2
    r1 = await mgr.get_or_set("dashboard", "d1", 60, builder)
    assert r1 == {"run": 1}
    assert build_runs == 1
    assert mgr.misses == 1

    # 2. Clear L1 to simulate a cold start on another Vercel serverless instance -> should hit L2!
    mgr.clear_all_l1()
    r2 = await mgr.get_or_set("dashboard", "d1", 60, builder)
    assert r2 == {"run": 1}
    assert build_runs == 1
    assert mgr.l2_hits == 1

    # 3. Invalidate 'dashboard' namespace -> clears L1 and increments damkar:v:dashboard in L2
    await mgr.invalidate("dashboard")
    assert l2_store.get("damkar:v:dashboard") == "1"

    # 4. Next fetch sees version mismatch ("0" != "1") in L2 and recomputes fresh data
    r3 = await mgr.get_or_set("dashboard", "d1", 60, builder)
    assert r3 == {"run": 2}
    assert build_runs == 2


def test_live_upstash_connectivity_if_configured():
    """Verify live Upstash Redis REST pipeline connectivity using credentials from config.py."""
    from config import UPSTASH_REDIS_REST_URL, UPSTASH_REDIS_REST_TOKEN
    if not UPSTASH_REDIS_REST_URL or not UPSTASH_REDIS_REST_TOKEN:
        return

    async def _ping_upstash():
        live_mgr = HybridCacheManager(
            enabled=True,
            upstash_url=UPSTASH_REDIS_REST_URL,
            upstash_token=UPSTASH_REDIS_REST_TOKEN,
        )
        res = await live_mgr._upstash_pipeline([["PING"]])
        if live_mgr._http_client:
            await live_mgr._http_client.aclose()
        assert res is not None
        assert res[0].get("result") == "PONG"

    asyncio.run(_ping_upstash())


def test_invalidate_during_build_does_not_cache_stale_result():
    async def run():
        mgr = HybridCacheManager(enabled=True, max_size=16, upstash_url="", upstash_token="")
        runs = 0

        async def builder():
            nonlocal runs
            runs += 1
            n = runs
            await asyncio.sleep(0.05)
            return {"run": n}

        task = asyncio.create_task(mgr.get_or_set("dashboard", "k", 60, builder))
        await asyncio.sleep(0.01)
        await mgr.invalidate("dashboard")
        await task
        # Result of the pre-invalidation build must not have been cached
        assert await mgr.get_or_set("dashboard", "k", 60, builder) == {"run": 2}

    asyncio.run(run())


def test_l2_circuit_breaker_opens_after_failures():
    async def run():
        mgr = HybridCacheManager(
            enabled=True, max_size=16, upstash_url="https://fake.upstash.io", upstash_token="t"
        )
        calls = 0

        class BoomClient:
            async def post(self, *a, **kw):
                nonlocal calls
                calls += 1
                raise httpx.ConnectTimeout("down")

        async def fake_client():
            return BoomClient()

        mgr._get_http_client = fake_client
        for _ in range(6):
            await mgr._upstash_pipeline([["PING"]])
        assert calls == 3  # breaker opened after threshold; remaining calls skipped
        assert mgr.l2_skipped == 3
        assert mgr.stats()["l2_circuit_open"] is True

    asyncio.run(run())


def test_bypass_skips_l1_and_per_call_l1_ttl():
    async def run():
        mgr = HybridCacheManager(enabled=True, max_size=16, upstash_url="", upstash_token="")
        runs = 0

        async def builder():
            nonlocal runs
            runs += 1
            return {"run": runs}

        assert await mgr.get_or_set("org", "roster:x", 60, builder) == {"run": 1}
        assert await mgr.get_or_set("org", "roster:x", 60, builder) == {"run": 1}
        # bypass forces a rebuild and refreshes the cached value
        assert await mgr.get_or_set("org", "roster:x", 60, builder, bypass=True) == {"run": 2}
        assert await mgr.get_or_set("org", "roster:x", 60, builder) == {"run": 2}

    asyncio.run(run())


def test_l1_ttl_cap_applies_when_l2_active():
    mgr = HybridCacheManager(enabled=True, max_size=16, upstash_url="https://f.upstash.io", upstash_token="t")
    mgr._l1_set(("org", "k"), {"a": 1}, 120, 100.0, l1_ttl=3)
    expires_at, stale_until, _ = mgr._l1[("org", "k")]
    assert expires_at == 103.0
    assert stale_until >= 220.0

import asyncio
import copy
import json
import time
from collections import OrderedDict
from typing import Any, Awaitable, Callable, Dict, Optional, Tuple
import httpx
import httpcore

from config import (
    CACHE_ENABLED,
    CACHE_MAX_SIZE,
    CACHE_STALE_GRACE_SECONDS,
    CACHE_L1_TTL_SECONDS,
    CACHE_L2_BREAKER_THRESHOLD,
    CACHE_L2_BREAKER_COOLDOWN,
    CACHE_L2_MAX_PAYLOAD_BYTES,
    UPSTASH_REDIS_REST_URL,
    UPSTASH_REDIS_REST_TOKEN,
    logger,
)


class HybridCacheManager:
    """
    Two-tier Pluggable Cache Manager for FastAPI on Vercel Serverless:
    - Tier 1 (L1): Bounded In-Memory LRU + TTL hashmap (OrderedDict) for 0ms warm-instance hits.
    - Tier 2 (L2): Optional Upstash Serverless Redis (via HTTP REST pipeline) for cross-instance
      sharing and atomic O(1) namespace invalidation.
    - Includes Singleflight request coalescing (stampede protection) and Stale-While-Error fallback.
    """

    def __init__(
        self,
        enabled: bool = CACHE_ENABLED,
        max_size: int = CACHE_MAX_SIZE,
        stale_grace: int = CACHE_STALE_GRACE_SECONDS,
        upstash_url: str = UPSTASH_REDIS_REST_URL,
        upstash_token: str = UPSTASH_REDIS_REST_TOKEN,
    ):
        self.enabled = enabled
        self.max_size = max(16, max_size)
        self.stale_grace = max(0, stale_grace)
        self.upstash_url = (upstash_url or "").rstrip("/")
        self.upstash_token = upstash_token or ""

        # L1 store: {(namespace, key): (expires_at, stale_until, value)}
        self._l1: OrderedDict[Tuple[str, str], Tuple[float, float, Any]] = OrderedDict()
        # Singleflight locks per (namespace, key)
        self._inflight_locks: Dict[Tuple[str, str], asyncio.Lock] = {}
        self._http_client: Optional[httpx.AsyncClient] = None

        # Telemetry counters
        self.l1_hits = 0
        self.l2_hits = 0
        self.misses = 0
        self.stale_hits = 0
        self.invalidations = 0
        self.l2_errors = 0
        self.l2_skipped = 0

        # Circuit breaker state for L2
        self._l2_failures = 0
        self._l2_open_until = 0.0
        # Local per-namespace generation, bumped on invalidate(); prevents a builder that
        # started before an invalidation from caching its (now stale) result.
        self._ns_gen: Dict[str, int] = {}

    @property
    def l2_enabled(self) -> bool:
        return bool(self.enabled and self.upstash_url and self.upstash_token)

    async def _get_http_client(self) -> httpx.AsyncClient:
        if self._http_client is None or self._http_client.is_closed:
            self._http_client = httpx.AsyncClient(
                base_url=self.upstash_url,
                headers={
                    "Authorization": f"Bearer {self.upstash_token}",
                    "Content-Type": "application/json",
                },
                timeout=httpx.Timeout(2.5, connect=1.5),
            )
        return self._http_client

    async def _upstash_pipeline(self, commands: list) -> Optional[list]:
        if not self.l2_enabled or not commands:
            return None
        if time.monotonic() < self._l2_open_until:
            self.l2_skipped += 1
            return None
        try:
            client = await self._get_http_client()
            resp = await client.post("/pipeline", content=json.dumps(commands))
            if resp.status_code == 200:
                data = resp.json()
                if isinstance(data, list):
                    self._l2_failures = 0
                    return data
            else:
                logger.warning(f"Upstash Redis HTTP {resp.status_code}: {resp.text[:200]}")
        except Exception as exc:
            logger.warning(f"Upstash L2 cache unreachable (falling back to L1): {exc}")
        self._record_l2_failure()
        return None

    def _record_l2_failure(self) -> None:
        self.l2_errors += 1
        self._l2_failures += 1
        if self._l2_failures >= max(1, CACHE_L2_BREAKER_THRESHOLD):
            self._l2_open_until = time.monotonic() + CACHE_L2_BREAKER_COOLDOWN
            self._l2_failures = 0
            logger.warning(f"Upstash L2 circuit open for {CACHE_L2_BREAKER_COOLDOWN}s")

    def _l1_get_fresh(self, cache_key: Tuple[str, str], now: float) -> Tuple[bool, Any]:
        entry = self._l1.get(cache_key)
        if entry is None:
            return False, None
        expires_at, _, val = entry
        if now < expires_at:
            self._l1.move_to_end(cache_key)
            return True, copy.deepcopy(val)
        return False, None

    def _l1_get_stale(self, cache_key: Tuple[str, str], now: float) -> Tuple[bool, Any]:
        entry = self._l1.get(cache_key)
        if entry is None:
            return False, None
        _, stale_until, val = entry
        if now < stale_until:
            return True, copy.deepcopy(val)
        # Fully expired beyond stale grace window
        self._l1.pop(cache_key, None)
        return False, None

    def _l1_set(self, cache_key: Tuple[str, str], val: Any, ttl: int, now: float, l1_ttl: Optional[int] = None) -> None:
        if ttl <= 0:
            return
        # When L2 is active, keep L1 TTL slightly shorter or equal so warm instances
        # periodically re-verify namespace versions while still absorbing bursts.
        cap = max(1, l1_ttl if l1_ttl is not None else CACHE_L1_TTL_SECONDS)
        effective_l1_ttl = min(ttl, cap) if self.l2_enabled else ttl
        expires_at = now + effective_l1_ttl
        stale_until = now + ttl + self.stale_grace
        self._l1[cache_key] = (expires_at, stale_until, copy.deepcopy(val))
        self._l1.move_to_end(cache_key)
        while len(self._l1) > self.max_size:
            self._l1.popitem(last=False)

    async def get_or_set(
        self,
        namespace: str,
        key: str,
        ttl: int,
        builder: Callable[[], Awaitable[Any]],
        l1_ttl: Optional[int] = None,
        bypass: bool = False,
    ) -> Any:
        """
        Retrieve cached value for (namespace, key) or compute via async `builder()`.
        Automatically coordinates L1 RAM cache, optional L2 Upstash Redis, singleflight
        request deduplication, and stale-while-error fallback.

        l1_ttl: per-call cap (seconds) for the per-instance L1 lifetime when L2 is active.
                Use a small value for data that must propagate across instances quickly.
        bypass: skip all cache reads and rebuild from the source (result still refreshes the
                cache). Use right after a write so the caller never sees another instance's
                stale L1 copy.
        """
        if not self.enabled or ttl <= 0:
            return await builder()

        cache_key = (namespace, key)
        now = time.monotonic()

        # 1. Fast L1 check (0ms RAM lookup)
        if not bypass:
            hit, val = self._l1_get_fresh(cache_key, now)
            if hit:
                self.l1_hits += 1
                return val

        # 2. Singleflight lock to prevent cache stampede on concurrent requests
        lock = self._inflight_locks.get(cache_key)
        if lock is None:
            if len(self._inflight_locks) > self.max_size * 2:
                # Prune idle locks to avoid unbounded growth
                for k in [k for k, l in self._inflight_locks.items() if not l.locked()]:
                    self._inflight_locks.pop(k, None)
            lock = asyncio.Lock()
            self._inflight_locks[cache_key] = lock

        async with lock:
            now = time.monotonic()
            hit, val = self._l1_get_fresh(cache_key, now) if not bypass else (False, None)
            if hit:
                self.l1_hits += 1
                return val

            # 3. Check L2 Upstash Redis if configured (single pipeline HTTP request)
            ns_ver = "0"
            l2_val_key = f"damkar:c:{namespace}:{key}"
            l2_ver_key = f"damkar:v:{namespace}"

            if self.l2_enabled:
                pipeline_res = await self._upstash_pipeline([
                    ["GET", l2_ver_key],
                    ["GET", l2_val_key],
                ])
                if pipeline_res and len(pipeline_res) == 2:
                    raw_ver = pipeline_res[0].get("result") if isinstance(pipeline_res[0], dict) else None
                    ns_ver = str(raw_ver) if raw_ver is not None else "0"
                    raw_payload = pipeline_res[1].get("result") if isinstance(pipeline_res[1], dict) else None
                    if raw_payload and not bypass:
                        try:
                            parsed = json.loads(raw_payload)
                            if isinstance(parsed, dict) and str(parsed.get("v", "0")) == ns_ver and "d" in parsed:
                                data = parsed["d"]
                                self._l1_set(cache_key, data, ttl, time.monotonic(), l1_ttl)
                                self.l2_hits += 1
                                return copy.deepcopy(data)
                        except Exception as exc:
                            logger.warning(f"Failed to decode L2 cache payload for {l2_val_key}: {exc}")

            # 4. Cache Miss: Compute fresh value via builder()
            self.misses += 1
            gen_before = self._ns_gen.get(namespace, 0)
            try:
                fresh_data = await builder()
            except (
                httpx.ConnectError,
                httpx.ConnectTimeout,
                httpx.NetworkError,
                httpcore.ConnectError,
                httpcore.ConnectTimeout,
            ) as net_err:
                stale_ok, stale_val = self._l1_get_stale(cache_key, time.monotonic())
                if stale_ok:
                    self.stale_hits += 1
                    logger.warning(
                        f"Database network glitch during {namespace}:{key}; serving stale L1 cache: {net_err}"
                    )
                    return stale_val
                raise

            # 5. Populate L1 and L2 (skipped if namespace was invalidated mid-build)
            if self._ns_gen.get(namespace, 0) != gen_before:
                return copy.deepcopy(fresh_data)

            self._l1_set(cache_key, fresh_data, ttl, time.monotonic(), l1_ttl)
            if self.l2_enabled:
                try:
                    serialized = json.dumps({"v": ns_ver, "d": fresh_data}, default=str)
                    if len(serialized) > CACHE_L2_MAX_PAYLOAD_BYTES:
                        logger.info(f"Skipping L2 write for {l2_val_key}: payload {len(serialized)}B too large")
                    else:
                        await self._upstash_pipeline([
                            ["SET", l2_val_key, serialized, "EX", str(ttl)]
                        ])
                except Exception as exc:
                    logger.warning(f"Failed to write L2 cache for {l2_val_key}: {exc}")

            return copy.deepcopy(fresh_data)

    async def invalidate(self, *namespaces: str) -> None:
        """
        Invalidate all cached keys belonging to the given namespaces in both L1 and L2.
        """
        if not namespaces:
            return
        ns_set = set(namespaces)
        for ns in ns_set:
            self._ns_gen[ns] = self._ns_gen.get(ns, 0) + 1
        keys_to_remove = [k for k in self._l1.keys() if k[0] in ns_set]
        for k in keys_to_remove:
            self._l1.pop(k, None)

        self.invalidations += 1

        if self.l2_enabled:
            commands = []
            for ns in ns_set:
                commands.append(["INCR", f"damkar:v:{ns}"])
                # Version keys only matter while cached payloads (TTL <= minutes) are alive
                commands.append(["EXPIRE", f"damkar:v:{ns}", "86400"])
            await self._upstash_pipeline(commands)

    def clear_all_l1(self) -> None:
        """Clear all entries in L1 memory cache (useful for testing)."""
        self._l1.clear()

    def stats(self) -> dict:
        """Return cache telemetry and active backend status."""
        total_lookups = self.l1_hits + self.l2_hits + self.misses
        hit_rate = round(((self.l1_hits + self.l2_hits) / total_lookups) * 100, 1) if total_lookups else 0.0
        return {
            "enabled": self.enabled,
            "mode": "hybrid_upstash" if self.l2_enabled else ("l1_memory" if self.enabled else "disabled"),
            "l1_entries": len(self._l1),
            "l1_max_size": self.max_size,
            "l1_hits": self.l1_hits,
            "l2_hits": self.l2_hits,
            "misses": self.misses,
            "stale_hits": self.stale_hits,
            "invalidations": self.invalidations,
            "l2_errors": self.l2_errors,
            "l2_skipped": self.l2_skipped,
            "l2_circuit_open": time.monotonic() < self._l2_open_until,
            "hit_rate_pct": hit_rate,
        }


# Singleton cache instance shared across routers and utils
cache = HybridCacheManager()

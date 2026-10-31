from fastapi import Request, HTTPException, Depends
from datetime import datetime, timezone, timedelta
import bcrypt
import jwt

from config import JWT_SECRET, JWT_ALG, logger
from database import get_db, reset_db_client
from cache import cache
import time
import asyncio
import httpx
import httpcore

# User profiles are cached via the shared HybridCacheManager (L1 memory + Upstash L2), one
# namespace per user so a role/password/status change invalidates only that user, on every
# serverless instance. L1 is kept short so remote invalidations propagate quickly.
USER_CACHE_TTL = 60
USER_CACHE_L1_TTL = 5


def _user_ns(user_id: str) -> str:
    return f"user:{user_id}"


async def invalidate_user_cache(user_id: str = None):
    """Invalidate a cached user profile (all instances). Without an id, clears local L1 only."""
    if user_id:
        await cache.invalidate(_user_ns(user_id))
    else:
        cache.clear_all_l1()

def hash_password(password: str) -> str:
    return bcrypt.hashpw(password.encode("utf-8"), bcrypt.gensalt()).decode("utf-8")


def verify_password(plain: str, hashed: str) -> bool:
    try:
        return bcrypt.checkpw(plain.encode("utf-8"), hashed.encode("utf-8"))
    except Exception:
        return False


def create_token(user: dict) -> str:
    if not JWT_SECRET:
        raise RuntimeError("JWT_SECRET must be configured in environment variables (.env)")
    payload = {
        "sub": user["id"],
        "email": user["email"],
        "role": user["role"],
        "exp": datetime.now(timezone.utc) + timedelta(days=7),
        "type": "access",
    }
    return jwt.encode(payload, JWT_SECRET, algorithm=JWT_ALG)


def clean(doc: dict) -> dict:
    if doc:
        doc = dict(doc)
        doc.pop("_id", None)
        doc.pop("password_hash", None)
    return doc


async def get_current_user(request: Request) -> dict:
    if not JWT_SECRET:
        raise RuntimeError("JWT_SECRET must be configured in environment variables (.env)")
    token = None
    auth = request.headers.get("Authorization", "")
    if auth.startswith("Bearer "):
        token = auth[7:]
    if not token:
        token = request.cookies.get("access_token")
    if not token:
        raise HTTPException(status_code=401, detail="Tidak terautentikasi")
    try:
        payload = jwt.decode(token, JWT_SECRET, algorithms=[JWT_ALG])
    except jwt.ExpiredSignatureError:
        raise HTTPException(status_code=401, detail="Sesi berakhir, silakan login kembali")
    except jwt.InvalidTokenError:
        raise HTTPException(status_code=401, detail="Token tidak valid")

    user_id = payload["sub"]

    async def _load_user() -> dict:
        user = None
        last_err = None
        for attempt in range(2):
            try:
                db = await get_db()
                res = await db.table("users").select("*").eq("id", user_id).execute()
                user = res.data[0] if res.data else None
                last_err = None
                break
            except (httpx.ConnectError, httpx.ConnectTimeout, httpx.NetworkError, httpcore.ConnectError, httpcore.ConnectTimeout) as err:
                last_err = err
                logger.warning(f"Database network glitch while authenticating user {user_id}: {err}. Resetting connection...")
                await reset_db_client()
                if attempt == 0:
                    await asyncio.sleep(0.3)
        if last_err is not None:
            # Re-raised so the cache layer can serve a stale profile if one exists
            raise last_err
        if not user or user.get("status") == "INACTIVE":
            # Raised (never cached) so deactivated/missing users are rejected immediately
            raise HTTPException(status_code=401, detail="User tidak ditemukan / nonaktif")
        return clean(user)  # password_hash is stripped before anything is cached

    try:
        return await cache.get_or_set(_user_ns(user_id), "profile", USER_CACHE_TTL, _load_user, l1_ttl=USER_CACHE_L1_TTL)
    except (httpx.ConnectError, httpx.ConnectTimeout, httpx.NetworkError, httpcore.ConnectError, httpcore.ConnectTimeout):
        raise HTTPException(
            status_code=503,
            detail="Koneksi ke database sedang terganggu. Silakan coba beberapa saat lagi.",
        )

def require_roles(*roles):
    async def dep(user: dict = Depends(get_current_user)):
        if user["role"] not in roles:
            raise HTTPException(status_code=403, detail="Anda tidak memiliki akses untuk tindakan ini")
        return user
    return dep


async def _require_employee(user: dict) -> str:
    eid = user.get("employee_id")
    if not eid:
        raise HTTPException(status_code=400, detail="Akun Anda belum tertaut ke data pegawai. Hubungi Admin.")
    return eid

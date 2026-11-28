from dotenv import load_dotenv
from pathlib import Path
import os
import logging

ROOT_DIR = Path(__file__).parent
load_dotenv(ROOT_DIR / ".env")
load_dotenv(ROOT_DIR.parent / ".env")

# Supabase / PostgREST settings
SUPABASE_URL = os.environ.get("SUPABASE_URL")
SUPABASE_SECRET_KEY = os.environ.get("SUPABASE_SECRET_KEY")
SUPABASE_PUBLISHABLE_KEY = os.environ.get("SUPABASE_PUBLISHABLE_KEY")

# Standard PostgreSQL connection URL (e.g. Supabase pooler/direct, Neon, Railway, Docker, RDS)
DATABASE_URL = os.environ.get("POSTGRESQL_DATABASE_URL")

# Auth Configuration
JWT_SECRET = os.environ.get("JWT_SECRET")
JWT_ALG = "HS256"

# Web Push (VAPID) Settings
VAPID_PUBLIC_KEY = os.environ.get("VAPID_PUBLIC_KEY", "BOqmEeXmOiAZZQHYR015T2DClxPb6HDHqD-ZRenoLxwhYgWrwKS9MzCOAbLJGRNwFp-t0HzTaotkwyEYS_yA9M8")
VAPID_PRIVATE_KEY = os.environ.get("VAPID_PRIVATE_KEY", "ziQlouKeqqHfwbkhlJNQkyT_OMMDwO9o3p7J-_dT5NI")
VAPID_CLAIM_EMAIL = os.environ.get("VAPID_CLAIM_EMAIL", "mailto:fransel.manuhutu@gmail.com")

# System Constants
STATUSES = ["HDR", "OFF", "SKT", "TK", "IZN", "DL"]
STATUS_LABEL = {
    "HDR": "Hadir",
    "OFF": "Off",
    "SKT": "Sakit",
    "TK": "Tanpa Keterangan",
    "IZN": "Izin",
    "DL": "Dinas Luar",
}
STATUS_HEX = {
    "HDR": "16A34A",
    "OFF": "64748B",
    "SKT": "2563EB",
    "TK": "DC2626",
    "IZN": "D97706",
    "DL": "9333EA",
}
ALLOWED_ROLES = ("admin", "operator", "viewer", "komandan", "kasubid", "staff")
KASUBID_POSITIONS = [("KASUBID1", "Kasubid 1"), ("KASUBID2", "Kasubid 2")]

# Cache Configuration (L1 Bounded In-Memory + Optional L2 Upstash Serverless Redis)
CACHE_ENABLED = os.environ.get("CACHE_ENABLED", "true").strip().lower() in ("1", "true", "yes", "on")
CACHE_MAX_SIZE = int(os.environ.get("CACHE_MAX_SIZE", "512"))
CACHE_STALE_GRACE_SECONDS = int(os.environ.get("CACHE_STALE_GRACE_SECONDS", "300"))
# Max seconds an entry lives in per-instance L1 when Upstash L2 is active. Lower = faster
# cross-instance invalidation visibility, higher = fewer Upstash round trips.
CACHE_L1_TTL_SECONDS = int(os.environ.get("CACHE_L1_TTL_SECONDS", "10"))
# Circuit breaker: after N consecutive Upstash failures, skip L2 for COOLDOWN seconds.
CACHE_L2_BREAKER_THRESHOLD = int(os.environ.get("CACHE_L2_BREAKER_THRESHOLD", "3"))
CACHE_L2_BREAKER_COOLDOWN = int(os.environ.get("CACHE_L2_BREAKER_COOLDOWN", "30"))
# Skip L2 writes for payloads larger than this (Upstash request size limits).
CACHE_L2_MAX_PAYLOAD_BYTES = int(os.environ.get("CACHE_L2_MAX_PAYLOAD_BYTES", "700000"))

UPSTASH_REDIS_REST_URL = (os.environ.get("UPSTASH_REDIS_REST_URL") or "").strip().strip('"').strip("'").rstrip("/")
UPSTASH_REDIS_REST_TOKEN = (os.environ.get("UPSTASH_REDIS_REST_TOKEN") or "").strip().strip('"').strip("'")

CACHE_TTL_DASHBOARD = int(os.environ.get("CACHE_TTL_DASHBOARD", "60"))
CACHE_TTL_ORG_STRUCTURE = int(os.environ.get("CACHE_TTL_ORG_STRUCTURE", "120"))
CACHE_TTL_CALENDAR = int(os.environ.get("CACHE_TTL_CALENDAR", "120"))
CACHE_TTL_RECAP = int(os.environ.get("CACHE_TTL_RECAP", "180"))
# Daily attendance roster (per date+team). Short per-instance L1 so saves made on another
# serverless instance show up within a few seconds.
CACHE_TTL_ROSTER = int(os.environ.get("CACHE_TTL_ROSTER", "120"))
CACHE_ROSTER_L1_TTL = int(os.environ.get("CACHE_ROSTER_L1_TTL", "3"))

# Logger
logging.basicConfig(level=logging.INFO, format="%(asctime)s - %(name)s - %(levelname)s - %(message)s")
logger = logging.getLogger("damkar")

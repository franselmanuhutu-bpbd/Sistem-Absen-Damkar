from fastapi import APIRouter, HTTPException, Depends
from datetime import date as _date
from typing import Optional
import uuid

from config import STATUSES, CACHE_TTL_ROSTER, CACHE_ROSTER_L1_TTL
from database import get_db
from models import BatchAttendanceIn
from auth import get_current_user, require_roles
from cache import cache
from utils import now_iso, write_audit, resolve_teams_for_date, resolve_commander_for_date, get_active_kasubid_ids

router = APIRouter(tags=["Attendance"])


@router.get("/attendance/roster")
async def attendance_roster(date: str, team_id: str, fresh: bool = False, user: dict = Depends(get_current_user)):
    """Roster + statuses for one team/date. Cached (namespace `org`, invalidated by every write
    that can change it). `fresh=true` bypasses cache reads; clients use it right after saving."""

    async def _build_roster():
        return await _compute_roster(date, team_id)

    return await cache.get_or_set(
        "org", f"roster:{date}:{team_id}", CACHE_TTL_ROSTER, _build_roster,
        l1_ttl=CACHE_ROSTER_L1_TTL, bypass=fresh,
    )


async def _compute_roster(date: str, team_id: str):
    db = await get_db()
    # Resolusi penempatan regu aktif pada tanggal yang diminta (sudah mengecualikan Kasubid)
    team_map = await resolve_teams_for_date(date)
    kasubids = await get_active_kasubid_ids(date)

    rec_res = await db.table("attendance").select("*").eq("date", date).execute()
    records = rec_res.data or []
    status_map = {r["employee_id"]: r["status"] for r in records}
    # Kumpulkan ID pegawai dari absensi dan penempatan regu aktif (tanpa Kasubid)
    att_team_eids = {r["employee_id"] for r in records if r.get("team_id") == team_id and r.get("employee_id") not in kasubids}
    assigned_eids = {eid for eid, tid in team_map.items() if tid == team_id}

    # PRIORITAS SUMBER KEBENARAN ROSTER REGU:
    # 1. assigned_eids: Anggota yang ditempatkan di regu ini pada tanggal tersebut (Single Source of Truth)
    # 2. att_team_eids: Fallback jika tabel penempatan kosong pada tanggal historis terkait
    # Kasubid dikecualikan sepenuhnya karena memiliki absensi tersendiri (Absensi Kasubid).
    if assigned_eids:
        target_ids = assigned_eids
    elif att_team_eids:
        target_ids = att_team_eids
    else:
        target_ids = set()

    target_ids = {eid for eid in target_ids if eid not in kasubids}

    if not target_ids:
        return []

    emps_res = await db.table("employees").select("*").in_("id", list(target_ids)).eq("status", "ACTIVE").order("no").execute()
    emps = emps_res.data or []

    # Resolusi komandan regu pada tanggal tersebut
    cid = await resolve_commander_for_date(team_id, date)
    # Komandan regu hanya sah jika yang bersangkutan merupakan anggota aktif di regu ini pada tanggal tersebut
    if cid and cid not in target_ids:
        cid = None

    for e in emps:
        e["status"] = status_map.get(e["id"])
        e["is_commander"] = bool(cid and e["id"] == cid)
    return emps


@router.post("/attendance/batch")
async def batch_attendance(body: BatchAttendanceIn, user: dict = Depends(require_roles("admin", "operator"))):
    if body.status not in STATUSES:
        raise HTTPException(status_code=400, detail="Status tidak valid")
    db = await get_db()
    # Resolusi penempatan regu aktif pada tanggal absensi yang diinput
    team_map = await resolve_teams_for_date(body.date)
    count = 0
    for eid in body.employee_ids:
        existing_res = await db.table("attendance").select("*").eq("employee_id", eid).eq("date", body.date).execute()
        existing = existing_res.data[0] if existing_res.data else None
        old = existing["status"] if existing else None
        if old == body.status:
            continue
        # Tentukan regu efektif pegawai pada tanggal absensi (tanpa fallback ke hari ini)
        effective_team_id = team_map.get(eid) or (existing.get("team_id") if existing else None)
        doc = {
            "employee_id": eid,
            "date": body.date,
            "status": body.status,
            "team_id": effective_team_id,
            "updated_at": now_iso(),
            "updated_by": user["email"],
        }
        if existing:
            await db.table("attendance").update(doc).eq("employee_id", eid).eq("date", body.date).execute()
        else:
            doc["id"] = str(uuid.uuid4())
            doc["created_at"] = now_iso()
            await db.table("attendance").insert(doc).execute()

        emp_res = await db.table("employees").select("nama").eq("id", eid).execute()
        emp_name = emp_res.data[0]["nama"] if emp_res.data else eid
        await write_audit(user, "Mengubah absensi", employee_name=emp_name,
                          date=body.date, old_status=old, new_status=body.status)
        count += 1
    if count > 0:
        await cache.invalidate("dashboard", "recap", "calendar", "org")
    return {"updated": count}


@router.get("/attendance/day")
async def attendance_day(date: str, team_id: str = None, user: dict = Depends(get_current_user)):
    db = await get_db()
    q = db.table("attendance").select("*").eq("date", date)
    if team_id:
        q = q.eq("team_id", team_id)
    records = (await q.execute()).data or []

    emp_ids = [r["employee_id"] for r in records]
    emps = {}
    if emp_ids:
        emps_data = (await db.table("employees").select("*").in_("id", emp_ids).execute()).data or []
        emps = {e["id"]: e for e in emps_data}

    teams = {t["id"]: t for t in ((await db.table("teams").select("*").execute()).data or [])}

    out = []
    for r in records:
        e = emps.get(r["employee_id"], {})
        out.append({
            "nama": e.get("nama"), "nip": e.get("nip"), "jabatan": e.get("jabatan"),
            "regu": teams.get(r.get("team_id"), {}).get("name"), "status": r["status"],
        })
    out.sort(key=lambda x: (x.get("regu") or "", x.get("nama") or ""))
    return out

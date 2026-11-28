from fastapi import APIRouter, HTTPException, Depends
from datetime import date as _date, timedelta
import uuid

from database import get_db
from models import TeamRenameIn, CommanderIn
from auth import get_current_user, require_roles, clean
from cache import cache
from utils import (
    now_iso, write_audit, resolve_teams_for_date,
    resolve_commander_for_date, get_active_kasubid_ids
)

router = APIRouter(tags=["Teams"])


@router.get("/teams")
async def list_teams(user: dict = Depends(get_current_user)):
    db = await get_db()
    res = await db.table("teams").select("*").order("order").limit(100).execute()
    return res.data or []


@router.put("/teams/{team_id}/rename")
async def rename_team(team_id: str, body: TeamRenameIn, user: dict = Depends(require_roles("admin"))):
    db = await get_db()
    res = await db.table("teams").select("*").eq("id", team_id).execute()
    team = res.data[0] if res.data else None
    if not team:
        raise HTTPException(status_code=404, detail="Regu tidak ditemukan")
    old = team["name"]
    await db.table("teams").update({"name": body.name}).eq("id", team_id).execute()
    await write_audit(user, "Rename regu", detail=f"{old} \u2192 {body.name}")
    await cache.invalidate("dashboard", "recap", "org")
    return {"ok": True}


@router.get("/teams/{team_id}/members")
async def team_members(team_id: str, date: str = None, user: dict = Depends(get_current_user)):
    db = await get_db()
    ref = date or _date.today().isoformat()
    team_map = await resolve_teams_for_date(ref)
    ids = [eid for eid, tid in team_map.items() if tid == team_id]
    if not ids:
        return []
    res = await db.table("employees").select("*").in_("id", ids).eq("status", "ACTIVE").order("no").execute()
    return res.data or []


@router.get("/teams/{team_id}/commanders")
async def commander_history(team_id: str, user: dict = Depends(get_current_user)):
    db = await get_db()
    rows = (await db.table("team_commanders").select("*").eq("team_id", team_id).order("start_date", desc=True).limit(500).execute()).data or []
    emps = {e["id"]: e for e in ((await db.table("employees").select("*").execute()).data or [])}
    for r in rows:
        r["nama"] = emps.get(r["employee_id"], {}).get("nama")
    return rows


@router.post("/commanders")
async def set_commander(body: CommanderIn, user: dict = Depends(require_roles("admin", "operator"))):
    db = await get_db()
    emp = (await db.table("employees").select("*").eq("id", body.employee_id).execute()).data
    team = (await db.table("teams").select("*").eq("id", body.team_id).execute()).data
    if not emp or not team:
        raise HTTPException(status_code=404, detail="Pegawai / Regu tidak ditemukan")
    prev_day = (_date.fromisoformat(body.start_date) - timedelta(days=1)).isoformat()
    existing = (await db.table("team_commanders").select("*").eq("team_id", body.team_id).execute()).data or []

    # Map nama pegawai untuk detail info konflik
    emps_all = {e["id"]: e.get("nama", "—") for e in ((await db.table("employees").select("id, nama").execute()).data or [])}

    # Deteksi konflik periode komandan:
    # 1. Record yang rusak / tidak valid (end_date < start_date)
    # 2. Record yang tercatat pada atau setelah body.start_date (start_date >= body.start_date)
    # 3. Record komandan sebelum body.start_date yang memiliki end_date pasti melampaui prev_day
    conflicts = []
    for a in existing:
        a_end = a.get("end_date")
        if a_end and a_end < a["start_date"]:
            conflicts.append({
                "id": a["id"],
                "employee_id": a["employee_id"],
                "nama": emps_all.get(a["employee_id"], "—"),
                "start_date": a["start_date"],
                "end_date": a_end,
                "reason": "Data periode komandan tidak valid (tanggal selesai < tanggal mulai)"
            })
            continue

        if a["start_date"] >= body.start_date:
            conflicts.append({
                "id": a["id"],
                "employee_id": a["employee_id"],
                "nama": emps_all.get(a["employee_id"], "—"),
                "start_date": a["start_date"],
                "end_date": a_end,
                "reason": "Komandan tercatat pada atau setelah tanggal mulai baru"
            })
            continue

        if a["start_date"] < body.start_date and a_end and a_end > prev_day:
            conflicts.append({
                "id": a["id"],
                "employee_id": a["employee_id"],
                "nama": emps_all.get(a["employee_id"], "—"),
                "start_date": a["start_date"],
                "end_date": a_end,
                "reason": "Periode komandan sebelumnya melampaui tanggal mulai baru"
            })
            continue

    if conflicts and not body.override:
        raise HTTPException(
            status_code=409,
            detail={
                "message": "Periode komandan bertabrakan dengan data sebelumnya.",
                "conflicts": conflicts
            }
        )

    # Jika konfirmasi override disetujui (atau tidak ada konflik):
    # Bersihkan record yang bertabrakan/rusak
    for c in conflicts:
        await db.table("team_commanders").delete().eq("id", c["id"]).execute()

    # Tutup periode komandan sebelumnya yang masih terbuka atau melampaui prev_day
    for a in existing:
        if a["start_date"] < body.start_date:
            if a.get("end_date") is None or (a.get("end_date") and a["end_date"] > prev_day):
                await db.table("team_commanders").update({"end_date": prev_day, "updated_at": now_iso()}).eq("id", a["id"]).execute()

    doc = {
        "id": str(uuid.uuid4()),
        "team_id": body.team_id,
        "employee_id": body.employee_id,
        "start_date": body.start_date,
        "end_date": None,
        "created_at": now_iso(),
        "updated_at": now_iso()
    }
    await db.table("team_commanders").insert(doc).execute()
    await write_audit(user, "Menetapkan Komandan Regu", employee_name=emp[0]["nama"],
                      detail=f"{team[0]['name']} mulai {body.start_date}" + (" (Timpa riwayat bertabrakan)" if conflicts else ""))
    await cache.invalidate("dashboard", "recap", "org")
    return clean(doc)


@router.delete("/commanders/{cmd_id}")
async def delete_commander(cmd_id: str, user: dict = Depends(require_roles("admin"))):
    db = await get_db()
    existing = (await db.table("team_commanders").select("*").eq("id", cmd_id).execute()).data
    if not existing:
        raise HTTPException(status_code=404, detail="Data komandan tidak ditemukan")
    row = existing[0]
    await db.table("team_commanders").delete().eq("id", cmd_id).execute()
    await write_audit(user, "Menghapus Riwayat Komandan", detail=f"ID {cmd_id} (mulai {row.get('start_date')})")
    await cache.invalidate("dashboard", "recap", "org")
    return {"ok": True}



@router.get("/teams/{team_id}/detail")
async def team_detail(team_id: str, date: str = None, user: dict = Depends(get_current_user)):
    db = await get_db()
    ref = date or _date.today().isoformat()
    team_res = await db.table("teams").select("*").eq("id", team_id).execute()
    if not team_res.data:
        raise HTTPException(status_code=404, detail="Regu tidak ditemukan")
    team = team_res.data[0]
    # Resolusi penempatan regu aktif pada tanggal acuan 'ref'
    team_map = await resolve_teams_for_date(ref)

    # Ambil catatan absensi untuk tanggal dan regu yang bersangkutan jika ada
    att_res = await db.table("attendance").select("employee_id, team_id").eq("date", ref).eq("team_id", team_id).execute()
    att_eids = {r["employee_id"] for r in (att_res.data or []) if r.get("employee_id")}

    # Kumpulan ID pegawai yang ditempatkan di regu ini pada tanggal ref
    assigned_eids = {eid for eid, tid in team_map.items() if tid == team_id}

    # PRIORITAS SUMBER ANGGOTA REGU PADA TANGGAL ACUAN:
    # 1. assigned_eids: Penempatan regu aktif pada tanggal 'ref' (Single Source of Truth)
    # 2. att_eids: Fallback ke riwayat data absensi jika tabel penempatan kosong
    # Jika tidak ada penempatan (misalnya setelah di-reset atau belum ditempatkan), regu berstatus kosong (0 anggota).
    # PENTING: JANGAN fallback ke today_eids karena akan membuat tanggal yang di-reset tetap menampilkan anggota hari ini.
    if assigned_eids:
        target_ids = assigned_eids
    elif att_eids:
        target_ids = att_eids
    else:
        target_ids = set()

    kasubids = await get_active_kasubid_ids(ref)
    target_ids = {eid for eid in target_ids if eid not in kasubids}
    ids = list(target_ids)

    # Ambil data pegawai aktif yang terdaftar di regu pada tanggal tersebut
    members = []
    if ids:
        members = (await db.table("employees").select("*").in_("id", ids).eq("status", "ACTIVE").order("no").limit(5000).execute()).data or []

    # Resolusi komandan regu pada tanggal acuan 'ref'
    cid = await resolve_commander_for_date(team_id, ref)
    # Komandan regu hanya sah jika yang bersangkutan merupakan anggota aktif dalam regu pada tanggal tersebut
    if cid and cid not in target_ids:
        cid = None

    # Ambil detail nama komandan jika ada
    cemp = (await db.table("employees").select("*").eq("id", cid).execute()).data if cid else None
    cemp_obj = cemp[0] if cemp else None

    # Tandai anggota yang bertindak sebagai komandan
    for m in members:
        m["is_commander"] = (m["id"] == cid)

    return {"team": team, "commander": {"employee_id": cid, "nama": cemp_obj["nama"] if cemp_obj else None},
            "members": members, "date": ref}


@router.get("/teams/{team_id}/history")
async def team_history(team_id: str, user: dict = Depends(get_current_user)):
    db = await get_db()
    assigns = (await db.table("team_assignments").select("*").eq("team_id", team_id).limit(5000).execute()).data or []
    emps = {e["id"]: e for e in ((await db.table("employees").select("*").execute()).data or [])}
    events = []
    for a in assigns:
        nm = emps.get(a["employee_id"], {}).get("nama", "-")
        events.append({"date": a["start_date"], "nama": nm, "aksi": "Masuk", "keterangan": "Penempatan / rolling masuk"})
        if a.get("end_date"):
            nxt = (_date.fromisoformat(a["end_date"]) + timedelta(days=1)).isoformat()
            events.append({"date": nxt, "nama": nm, "aksi": "Keluar", "keterangan": "Rolling keluar"})
    events.sort(key=lambda x: x["date"], reverse=True)
    return events

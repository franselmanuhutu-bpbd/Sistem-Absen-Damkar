import asyncio
from datetime import date as _date, datetime, timedelta
from fastapi import APIRouter, Depends

from config import STATUSES, KASUBID_POSITIONS, CACHE_TTL_DASHBOARD, CACHE_TTL_ORG_STRUCTURE
from database import get_db
from auth import get_current_user
from cache import cache
from utils import (
    resolve_teams_for_date,
    resolve_commander_for_date,
    resolve_kasubid_for_date
)

router = APIRouter(tags=["Dashboard"])


@router.get("/dashboard")
async def dashboard(date: str = None, user: dict = Depends(get_current_user)):
    today_iso = _date.today().isoformat()
    cleaned_date = date.strip() if date else None
    cache_key = f"view:{cleaned_date or 'auto'}:{today_iso}"

    async def _build_dashboard():
        db = await get_db()

        # Query latest date with attendance records on or before today
        latest_rec = (
            await db.table("attendance")
            .select("date")
            .lte("date", today_iso)
            .order("date", desc=True)
            .limit(1)
            .execute()
        ).data or []
        latest_date = latest_rec[0]["date"] if latest_rec else None

        # Check if today has attendance records
        today_records = (
            await db.table("attendance")
            .select("id")
            .eq("date", today_iso)
            .limit(1)
            .execute()
        ).data or []
        has_attendance_today = len(today_records) > 0

        # Determine reference date
        is_fallback = False
        if cleaned_date:
            ref = cleaned_date
        else:
            if has_attendance_today or not latest_date:
                ref = today_iso
            else:
                ref = latest_date
                is_fallback = True

        teams = (await db.table("teams").select("*").order("order").limit(100).execute()).data or []
        team_map = await resolve_teams_for_date(ref)

        # Fetch active employees with id and nama to avoid N+1 queries
        active_emps = (await db.table("employees").select("id, nama").eq("status", "ACTIVE").limit(5000).execute()).data or []
        active_ids = {e["id"] for e in active_emps}
        emp_names = {e["id"]: e.get("nama") for e in active_emps}
        total_employees = len(active_emps)

        records = (await db.table("attendance").select("*").eq("date", ref).limit(10000).execute()).data or []
        ref_month = ref[:7]
        month_start = datetime.strptime(f"{ref_month}-01", "%Y-%m-%d").date()
        next_month = (month_start.replace(day=28) + timedelta(days=4)).replace(day=1)
        month_records = (
            await db.table("attendance")
            .select("employee_id, team_id, status, date")
            .gte("date", month_start.isoformat())
            .lt("date", next_month.isoformat())
            .limit(10000)
            .execute()
        ).data or []

        rec_team_map = {
            r["employee_id"]: r["team_id"]
            for r in records
            if r.get("team_id") and r.get("employee_id") in active_ids
        }

        def empty():
            return {s: 0 for s in STATUSES}

        totals = empty()
        per_team = {t["id"]: {"team": t, "members": 0, **empty()} for t in teams}
        has_att = len(rec_team_map) > 0

        # PRIORITAS PENENTUAN REGU PEGAWAI PADA TANGGAL ACUAN (REF):
        # 1. team_map: Penempatan aktif dari team_assignments pada tanggal ref (Single Source of Truth)
        # 2. rec_team_map: Fallback ke riwayat absensi jika penempatan regu kosong pada tanggal tersebut
        # PENTING: Jangan fallback ke today_team_map agar tanggal yang di-reset akurat menampilkan 0 anggota.
        for e in active_emps:
            eid = e["id"]
            tid = team_map.get(eid) or (rec_team_map.get(eid) if has_att else None)
            if tid in per_team:
                per_team[tid]["members"] += 1

        for record in records:
            employee_id = record.get("employee_id")
            if employee_id not in active_ids:
                continue
            status = str(record.get("status") or "").strip().upper()
            if status not in STATUSES:
                continue
            # Regu efektif pegawai saat absensi dihitung: ikuti penempatan aktif terlebih dahulu
            team_id = team_map.get(employee_id) or record.get("team_id")
            totals[status] += 1
            if team_id in per_team:
                per_team[team_id][status] += 1

        monthly_hadir = {t["id"]: 0 for t in teams}
        monthly_hadir_seen = set()
        monthly_team_days = {t["id"]: set() for t in teams}
        monthly_member_ids = {t["id"]: set() for t in teams}
        for record in month_records:
            team_id = record.get("team_id")
            if team_id in monthly_team_days and record.get("date"):
                monthly_team_days[team_id].add(record["date"])
            if (
                record.get("employee_id") in active_ids
                and team_id in monthly_member_ids
            ):
                monthly_member_ids[team_id].add(record["employee_id"])
            if (
                record.get("employee_id") in active_ids
                and str(record.get("status") or "").strip().upper() == "HDR"
                and team_id in monthly_hadir
            ):
                attendance_key = (
                    record.get("employee_id"),
                    record.get("date"),
                    team_id,
                )
                if attendance_key not in monthly_hadir_seen:
                    monthly_hadir_seen.add(attendance_key)
                    monthly_hadir[team_id] += 1
        monthly_members = {
            team_id: per_team[team_id]["members"]
            for team_id in per_team
        }
        monthly_leaderboard = [
            {
                "team": t,
                "hadir": monthly_hadir[t["id"]],
                "members": monthly_members[t["id"]],
                "score": (
                    monthly_hadir[t["id"]]
                    / (
                        max(
                            monthly_members[t["id"]],
                            len(monthly_member_ids[t["id"]]),
                        )
                        * max(len(monthly_team_days[t["id"]]), 1)
                    )
                    if max(monthly_members[t["id"]], len(monthly_member_ids[t["id"]])) > 0
                    else 0
                ),
            }
            for t in teams
        ]
        monthly_leaderboard.sort(key=lambda item: (-item["score"], item["team"].get("order", 0)))

        # Parallel resolution of kasubid and commanders
        kasubid_keys = [("KASUBID1", "Kasubid 1"), ("KASUBID2", "Kasubid 2")]
        kasubid_tasks = [resolve_kasubid_for_date(pid, ref) for pid, _ in kasubid_keys]
        team_list = list(per_team.values())
        commander_tasks = [resolve_commander_for_date(t["team"]["id"], ref) for t in team_list]
        today_commander_tasks = [resolve_commander_for_date(t["team"]["id"], today_iso) for t in team_list] if ref != today_iso else []

        resolved_ids = await asyncio.gather(*kasubid_tasks, *commander_tasks, *today_commander_tasks)
        kasubid_eids = resolved_ids[:len(kasubid_keys)]
        commander_eids = resolved_ids[len(kasubid_keys):len(kasubid_keys) + len(team_list)]
        today_commander_eids = resolved_ids[len(kasubid_keys) + len(team_list):] if ref != today_iso else commander_eids

        kasubid = []
        for (pid, plabel), eid in zip(kasubid_keys, kasubid_eids):
            nama = emp_names.get(eid)
            if not nama and eid:
                emp = (await db.table("employees").select("nama").eq("id", eid).limit(1).execute()).data
                nama = emp[0]["nama"] if emp else None
            kasubid.append({
                "position_id": pid,
                "label": plabel,
                "employee_id": eid,
                "nama": nama,
                "status": "Aktif" if eid and nama else "Kosong",
            })

        for idx, (t, cid) in enumerate(zip(team_list, commander_eids)):
            # Komandan pada tanggal ref hanya sah jika yang bersangkutan terdaftar di regu ini
            assigned_in_team = {eid for eid, tid in team_map.items() if tid == t["team"]["id"]}
            if cid and cid not in assigned_in_team and cid not in rec_team_map:
                cid = None

            today_cid = today_commander_eids[idx]
            effective_cid = cid
            cname = emp_names.get(effective_cid)
            if not cname and effective_cid:
                cemp = (await db.table("employees").select("nama").eq("id", effective_cid).limit(1).execute()).data
                cname = cemp[0]["nama"] if cemp else None

            today_cname = emp_names.get(today_cid)
            if not today_cname and today_cid:
                cemp = (await db.table("employees").select("nama").eq("id", today_cid).limit(1).execute()).data
                today_cname = cemp[0]["nama"] if cemp else None

            t["commander_id"] = effective_cid
            t["commander_name"] = cname
            t["current_commander_id"] = today_cid
            t["current_commander_name"] = today_cname

        return {
            "date": ref,
            "today": today_iso,
            "latest_date": latest_date,
            "has_attendance_today": has_attendance_today,
            "is_fallback_to_latest": is_fallback,
            "total_employees": total_employees,
            "totals": totals,
            "per_team": team_list,
            "monthly_period": ref_month,
            "monthly_leaderboard": monthly_leaderboard,
            "kasubid": kasubid,
        }

    return await cache.get_or_set("dashboard", cache_key, CACHE_TTL_DASHBOARD, _build_dashboard)


@router.get("/org-structure")
async def org_structure(date: str = None, user: dict = Depends(get_current_user)):
    ref = (date.strip() if date else None) or _date.today().isoformat()

    async def _build_org_structure():
        db = await get_db()
        teams = (await db.table("teams").select("*").order("order").limit(100).execute()).data or []
        team_map = await resolve_teams_for_date(ref)
        emps = {e["id"]: e for e in ((await db.table("employees").select("*").eq("status", "ACTIVE").limit(5000).execute()).data or [])}
        records = (await db.table("attendance").select("employee_id, team_id").eq("date", ref).limit(10000).execute()).data or []
        rec_team_map = {r["employee_id"]: r["team_id"] for r in records if r.get("team_id") and r.get("employee_id") in emps}
        has_att = len(rec_team_map) > 0
        counts = {}
        # Hitung jumlah anggota tiap regu pada tanggal ref: prioritas team_assignments
        for eid in emps:
            tid = team_map.get(eid) or (rec_team_map.get(eid) if has_att else None)
            if tid:
                counts[tid] = counts.get(tid, 0) + 1

        kasubid_tasks = [resolve_kasubid_for_date(pid, ref) for pid, _ in KASUBID_POSITIONS]
        commander_tasks = [resolve_commander_for_date(t["id"], ref) for t in teams]
        resolved = await asyncio.gather(*kasubid_tasks, *commander_tasks)
        kasubid_eids = resolved[:len(KASUBID_POSITIONS)]
        commander_eids = resolved[len(KASUBID_POSITIONS):]

        kasubid = []
        for (pid, label), eid in zip(KASUBID_POSITIONS, kasubid_eids):
            kasubid.append({"position_id": pid, "label": label, "employee_id": eid,
                            "nama": emps.get(eid, {}).get("nama") if eid else None,
                            "jabatan": emps.get(eid, {}).get("jabatan") if eid else None,
                            "status": "Aktif" if eid else "Kosong"})
        team_out = []
        for t, cid in zip(teams, commander_eids):
            assigned_in_team = {eid for eid, tid in team_map.items() if tid == t["id"]}
            if cid and cid not in assigned_in_team:
                cid = None
            team_out.append({**t, "members_count": counts.get(t["id"], 0),
                             "commander_id": cid, "commander_name": emps.get(cid, {}).get("nama") if cid else None})
        return {"date": ref, "kasubid": kasubid, "teams": team_out}

    return await cache.get_or_set("org", f"structure:{ref}", CACHE_TTL_ORG_STRUCTURE, _build_org_structure)

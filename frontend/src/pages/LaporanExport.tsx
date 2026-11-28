import { useEffect, useState } from "react";
import api, { downloadFile, apiError } from "@/lib/api";
import { useAuth } from "@/context/AuthContext";
import { Card } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import { MonthPicker } from "@/components/MonthPicker";
import { Label } from "@/components/ui/label";
import { Checkbox } from "@/components/ui/checkbox";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { Badge } from "@/components/ui/badge";
import {
  FileSpreadsheet,
  FileText,
  Database,
  Loader2,
  Bell,
  BellRing,
  BellOff,
  CheckCircle2,
  AlertTriangle,
  Clock,
  Send,
  RefreshCw,
  Download,
  Trash2,
  CalendarClock,
} from "lucide-react";
import { toast } from "sonner";
import {
  isPushSupported,
  getExistingSubscription,
  subscribeToPush,
  unsubscribeFromPush,
  isNativePushRuntime,
  isNativePushEnabled,
  sendNativePushNotification,
} from "@/lib/push";

function addMonths(ym: string, n: number) {
  let [y, m] = ym.split("-").map(Number);
  m += n;
  while (m > 12) {
    m -= 12;
    y += 1;
  }
  while (m < 1) {
    m += 12;
    y -= 1;
  }
  return `${y}-${String(m).padStart(2, "0")}`;
}
const curMonth = new Date().toISOString().slice(0, 7);

interface BackupFileItem {
  filename: string;
  sizeBytes: number;
  sizeDisplay: string;
  createdAt: string;
  triggerType: string;
  checksumSha256: string;
  totalRows?: number;
}

interface BackupConfigState {
  intervalDays: number;
  autoEnabled: boolean;
  retentionCount: number;
  lastRun?: string | null;
  lastStatus?: string | null;
  nextRun?: string | null;
}

interface ServerBackupStatus {
  config: BackupConfigState;
  files: BackupFileItem[];
  totalBackups: number;
  totalBackupBytes: number;
  totalBackupSizeDisplay: string;
  backupDir: string;
}

export default function LaporanExport() {
  const { user } = useAuth();
  const [teams, setTeams] = useState<any[]>([]);
  const [start, setStart] = useState(addMonths(curMonth, -2));
  const [end, setEnd] = useState(curMonth);
  const [teamId, setTeamId] = useState("all");
  const [category, setCategory] = useState("all");
  const [sections, setSections] = useState({ summary: true, breakdown: true, detail: false });
  const [exp, setExp] = useState("");

  // Server SQL Backup & Push notifications state
  const [backupStatus, setBackupStatus] = useState<any>(null);
  const [serverBackup, setServerBackup] = useState<ServerBackupStatus | null>(null);
  const [autoEnabled, setAutoEnabled] = useState(true);
  const [intervalDays, setIntervalDays] = useState("7");
  const [savingConfig, setSavingConfig] = useState(false);
  const [downloadingFile, setDownloadingFile] = useState<string | null>(null);
  const [deletingFile, setDeletingFile] = useState<string | null>(null);

  const [pushSubscribed, setPushSubscribed] = useState(false);
  const [pushLoading, setPushLoading] = useState(false);
  const [pushSupported, setPushSupported] = useState(true);

  const isAdmin = Boolean(user && typeof user === "object" && user.role === "admin");

  const loadBackupStatus = async () => {
    if (!isAdmin) return;
    try {
      const [notifRes, sqlRes] = await Promise.allSettled([
        api.get("/notifications/backup-status"),
        api.get<ServerBackupStatus>("/backup/status"),
      ]);
      if (notifRes.status === "fulfilled") {
        setBackupStatus(notifRes.value.data);
      }
      if (sqlRes.status === "fulfilled") {
        const data = sqlRes.value.data;
        setServerBackup(data);
        setAutoEnabled(data.config.autoEnabled);
        setIntervalDays(String(data.config.intervalDays || 7));
      }
    } catch {
      // ignore
    }
  };

  const checkPushSubscription = async () => {
    const supported = isPushSupported();
    setPushSupported(supported);
    if (!supported) {
      return;
    }

    if (isNativePushRuntime()) {
      setPushSubscribed(isNativePushEnabled());
    } else {
      const sub = await getExistingSubscription();
      setPushSubscribed(!!sub);
    }
  };

  useEffect(() => {
    api.get("/teams").then((r) => setTeams(r.data)).catch(() => {});
    if (isAdmin) {
      loadBackupStatus();
      checkPushSubscription();
    }
  }, [user, isAdmin]);

  useEffect(() => {
    if (!isAdmin || !pushSubscribed || !isNativePushRuntime()) return;

    const checkNativeReminder = async () => {
      try {
        const res = await api.get("/notifications/backup-status");
        if (!res.data?.is_backup_due) return;

        const reminderKey = `${res.data.last_backup_time || "never"}:${res.data.threshold_days || 7}`;
        if (localStorage.getItem("damkar.native-push-last-reminder") === reminderKey) return;

        const days = res.data.days_since_backup;
        await sendNativePushNotification(
          "⚠️ Pengingat Backup Database DAMKAR",
          days == null
            ? "Database belum pernah dibackup. Silakan lakukan backup sekarang."
            : `Sudah ${days} hari sejak backup terakhir.`
        );
        localStorage.setItem("damkar.native-push-last-reminder", reminderKey);
      } catch {
        // Backup status errors should not interrupt the reports page.
      }
    };

    checkNativeReminder();
    const timer = window.setInterval(checkNativeReminder, 15 * 60 * 1000);
    return () => window.clearInterval(timer);
  }, [isAdmin, pushSubscribed]);

  const params = () => {
    const p: Record<string, any> = { start, end };
    if (teamId !== "all") p.team_id = teamId;
    if (category !== "all") p.category = category;
    return p;
  };

  const exportExcel = async () => {
    setExp("excel");
    try {
      const saved = await downloadFile(
        "/export/excel",
        { ...params(), include_breakdown: sections.breakdown, include_detail: sections.detail },
        `Rekap_${start}_${end}.xlsx`
      );
      if (saved) toast.success("Excel berhasil diunduh");
    } catch (e) {
      toast.error(apiError(e));
    }
    setExp("");
  };

  const exportPdf = async () => {
    setExp("pdf");
    try {
      const saved = await downloadFile(
        "/export/pdf",
        { ...params(), include_summary: sections.summary, include_breakdown: sections.breakdown, include_detail: sections.detail },
        `Rekap_${start}_${end}.pdf`
      );
      if (saved) toast.success("PDF berhasil diunduh");
    } catch (e) {
      toast.error(apiError(e));
    }
    setExp("");
  };

  const createManualSqlBackup = async () => {
    setExp("backup");
    const toastId = toast.loading("Membuat backup SQL di server & mengunduh...");
    try {
      const res = await api.post("/backup/create");
      const file: BackupFileItem | undefined = res.data?.file;
      if (!file?.filename) {
        throw new Error("Server tidak mengembalikan informasi berkas backup.");
      }

      const saved = await downloadFile(
        `/backup/download/${encodeURIComponent(file.filename)}`,
        undefined,
        file.filename
      );

      if (saved) {
        toast.success(
          `Backup SQL selesai! ${file.filename} (${file.sizeDisplay}) berhasil dibuat & diunduh.`,
          { id: toastId, duration: 6000 }
        );
      } else {
        toast.success(
          `Backup SQL ${file.filename} tersimpan di server.`,
          { id: toastId, duration: 5000 }
        );
      }

      await loadBackupStatus();
    } catch (e: any) {
      toast.error(apiError(e) || "Gagal membuat backup SQL", { id: toastId });
    } finally {
      setExp("");
    }
  };

  const saveAutoBackupConfig = async () => {
    setSavingConfig(true);
    try {
      const days = Math.max(1, Math.min(365, Number(intervalDays) || 7));
      await api.put("/backup/config", {
        autoEnabled,
        intervalDays: days,
      });
      toast.success(
        autoEnabled
          ? `Auto backup SQL diaktifkan (setiap ${days} hari).`
          : "Auto backup SQL dinonaktifkan."
      );
      await loadBackupStatus();
    } catch (e: any) {
      toast.error(apiError(e) || "Gagal menyimpan jadwal auto backup");
    } finally {
      setSavingConfig(false);
    }
  };

  const downloadExistingBackup = async (filename: string) => {
    setDownloadingFile(filename);
    try {
      const saved = await downloadFile(
        `/backup/download/${encodeURIComponent(filename)}`,
        undefined,
        filename
      );
      if (saved) toast.success(`Berkas ${filename} berhasil diunduh`);
    } catch (e: any) {
      toast.error(apiError(e) || "Gagal mengunduh berkas backup");
    } finally {
      setDownloadingFile(null);
    }
  };

  const deleteExistingBackup = async (filename: string) => {
    setDeletingFile(filename);
    try {
      await api.delete(`/backup/${encodeURIComponent(filename)}`);
      toast.success(`Berkas ${filename} dihapus`);
      await loadBackupStatus();
    } catch (e: any) {
      toast.error(apiError(e) || "Gagal menghapus berkas backup");
    } finally {
      setDeletingFile(null);
    }
  };

  const togglePush = async () => {
    setPushLoading(true);
    try {
      if (pushSubscribed) {
        const res = await unsubscribeFromPush();
        if (res.success) {
          setPushSubscribed(false);
          toast.success("Notifikasi Web Push dinonaktifkan di perangkat ini.");
          loadBackupStatus();
        } else {
          toast.error(res.error || "Gagal menonaktifkan notifikasi.");
        }
      } else {
        const res = await subscribeToPush();
        if (res.success) {
          setPushSubscribed(true);
          toast.success("Web Push aktif! Anda akan menerima pengingat berkala untuk backup database.");
          loadBackupStatus();
        } else {
          toast.error(res.error || "Gagal mengaktifkan Web Push.");
        }
      }
    } catch (err: any) {
      toast.error(err?.message || "Terjadi kesalahan.");
    } finally {
      setPushLoading(false);
    }
  };

  const resubscribePush = async () => {
    setPushLoading(true);
    try {
      const res = await subscribeToPush();
      if (res.success) {
        setPushSubscribed(true);
        toast.success("Subscription Web Push berhasil diperbarui dengan kunci server terbaru!");
        loadBackupStatus();
      } else {
        toast.error(res.error || "Gagal memperbarui Web Push.");
      }
    } catch (err: any) {
      toast.error(err?.message || "Terjadi kesalahan.");
    } finally {
      setPushLoading(false);
    }
  };

  const testPush = async () => {
    try {
      if (isNativePushRuntime()) {
        await sendNativePushNotification(
          "🔔 Pengingat Backup DAMKAR (Tes)",
          "Notifikasi DAMKAR berhasil terhubung."
        );
        toast.success("Notifikasi berhasil dikirim.");
        return;
      }
      const res = await api.post("/notifications/test", {
        title: "🔔 Pengingat Backup DAMKAR (Tes)",
        body: "Web Push berhasil! Notifikasi pengingat database backup Anda telah aktif di browser.",
        url: "/laporan",
      });
      if (res.data?.status === "success") {
        toast.success(res.data.message);
      } else if (res.data?.status === "warning") {
        toast.warning(res.data.message);
      } else {
        toast.error(res.data?.message || "Notifikasi gagal terkirim.");
      }
    } catch (err: any) {
      toast.error(apiError(err));
    }
  };

  const triggerReminderAll = async () => {
    try {
      const res = await api.post("/notifications/backup-reminder", { force: true });
      toast.success(res.data?.message || "Pengingat backup berhasil disiarkan ke admin.");
      loadBackupStatus();
    } catch (err: any) {
      toast.error(apiError(err));
    }
  };

  const formatBackupDate = (isoStr: string | null | undefined) => {
    if (!isoStr) return "Belum pernah";
    try {
      const d = new Date(isoStr);
      return d.toLocaleDateString("id-ID", {
        day: "numeric",
        month: "short",
        year: "numeric",
        hour: "2-digit",
        minute: "2-digit",
      });
    } catch {
      return isoStr;
    }
  };

  const lastBackupDisplay =
    serverBackup?.config?.lastRun || backupStatus?.last_backup_time || null;

  const Section = ({ k, title, desc }: { k: "summary" | "breakdown" | "detail"; title: string; desc: string }) => (
    <label className="flex cursor-pointer items-start gap-3 rounded-lg border border-slate-200 p-3 hover:bg-slate-50">
      <Checkbox
        checked={sections[k]}
        onCheckedChange={(v) => setSections({ ...sections, [k]: !!v })}
        data-testid={`section-${k}`}
        className="mt-0.5"
      />
      <div>
        <p className="text-sm font-semibold text-slate-800">{title}</p>
        <p className="text-xs text-slate-500">{desc}</p>
      </div>
    </label>
  );

  return (
    <div className="space-y-5">
      <div>
        <h2 className="font-heading text-2xl font-bold text-slate-900">Laporan &amp; Export Resmi</h2>
        <p className="text-sm text-slate-500">Buat laporan absensi resmi dengan Kop Surat Pemkab Mimika.</p>
      </div>

      <div className="grid grid-cols-1 gap-5 lg:grid-cols-3">
        <Card className="border-slate-200 p-5 lg:col-span-2 space-y-4">
          <h3 className="font-heading font-bold text-slate-800">Filter Laporan</h3>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div className="space-y-1.5 flex flex-col">
              <Label>Bulan Mulai</Label>
              <MonthPicker
                data-testid="lap-start"
                value={start}
                onChange={(val) => {
                  setStart(val);
                  if (val > end) setEnd(val);
                }}
                className="w-full"
              />
            </div>
            <div className="space-y-1.5 flex flex-col">
              <Label>Bulan Selesai</Label>
              <MonthPicker
                data-testid="lap-end"
                value={end}
                min={start}
                onChange={(val) => setEnd(val)}
                className="w-full"
              />
            </div>
            <div className="space-y-1.5">
              <Label>Regu</Label>
              <Select value={teamId} onValueChange={setTeamId}>
                <SelectTrigger className="h-11" data-testid="lap-team">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">Semua Regu</SelectItem>
                  {teams.map((t) => (
                    <SelectItem key={t.id} value={t.id}>
                      {t.name}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
            <div className="space-y-1.5">
              <Label>Kategori</Label>
              <Select value={category} onValueChange={setCategory}>
                <SelectTrigger className="h-11" data-testid="lap-category">
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="all">Semua Kategori</SelectItem>
                  <SelectItem value="Staff">Staff</SelectItem>
                  <SelectItem value="Kasubid">Kasubid</SelectItem>
                </SelectContent>
              </Select>
            </div>
          </div>
          <div>
            <Label className="mb-2 block">Isi Laporan</Label>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
              <Section k="summary" title="Ringkasan" desc="Total & rekap per pegawai" />
              <Section k="breakdown" title="Breakdown Bulanan" desc="Rincian per bulan" />
              <Section k="detail" title="Detail Absensi" desc="Baris per tanggal" />
            </div>
          </div>
          <div className="flex flex-wrap gap-2 border-t border-slate-100 pt-4">
            <Button onClick={exportExcel} disabled={!!exp} className="gap-2 bg-emerald-600 hover:bg-emerald-700" data-testid="lap-excel-btn">
              {exp === "excel" ? <Loader2 className="h-4 w-4 animate-spin" /> : <FileSpreadsheet className="h-4 w-4" />} Export Excel
            </Button>
            <Button onClick={exportPdf} disabled={!!exp} className="gap-2 bg-red-600 hover:bg-red-700" data-testid="lap-pdf-btn">
              {exp === "pdf" ? <Loader2 className="h-4 w-4 animate-spin" /> : <FileText className="h-4 w-4" />} Export PDF
            </Button>
          </div>
        </Card>

        <div className="space-y-4">
          <Card className="border-slate-200 bg-[#0F172A] p-5 text-white">
            <FileText className="h-8 w-8 text-red-400" />
            <h3 className="font-heading mt-3 font-bold">Format Resmi</h3>
            <p className="mt-1 text-sm text-slate-300">
              PDF A4 landscape, kop surat Pemkab Mimika, header tabel berulang, nomor halaman, dan total keseluruhan.
            </p>
          </Card>

          {isAdmin && (
            <Card className="border-slate-200 p-5 space-y-4">
              <div className="flex items-start justify-between">
                <div className="flex items-center gap-3">
                  <div className="flex h-10 w-10 items-center justify-center rounded-lg bg-slate-100 text-slate-800">
                    <Database className="h-5 w-5" />
                  </div>
                  <div>
                    <h3 className="font-heading font-bold text-slate-800">Backup Database (SQL)</h3>
                    <p className="text-xs text-slate-500">Cadangan PostgreSQL portabel (.sql)</p>
                  </div>
                </div>
                {backupStatus && (
                  backupStatus.is_backup_due ? (
                    <Badge variant="destructive" className="gap-1 text-xs">
                      <AlertTriangle className="h-3 w-3" /> Perlu Backup
                    </Badge>
                  ) : (
                    <Badge className="bg-emerald-600 text-white gap-1 text-xs hover:bg-emerald-700">
                      <CheckCircle2 className="h-3 w-3" /> Aman
                    </Badge>
                  )
                )}
              </div>

              {/* Status information */}
              <div className="rounded-lg bg-slate-50 p-3 text-xs space-y-1.5 border border-slate-100">
                <div className="flex justify-between items-center text-slate-600">
                  <span className="flex items-center gap-1.5">
                    <Clock className="h-3.5 w-3.5 text-slate-400" /> Terakhir Backup:
                  </span>
                  <span className="font-medium text-slate-800">
                    {formatBackupDate(lastBackupDisplay)}
                  </span>
                </div>
                {serverBackup?.config?.autoEnabled && serverBackup?.config?.nextRun && (
                  <div className="flex justify-between items-center text-slate-600">
                    <span className="flex items-center gap-1.5">
                      <CalendarClock className="h-3.5 w-3.5 text-slate-400" /> Auto Berikutnya:
                    </span>
                    <span className="font-medium text-slate-800">
                      {formatBackupDate(serverBackup.config.nextRun)}
                    </span>
                  </div>
                )}
                <div className="flex justify-between items-center text-slate-600">
                  <span>Arsip Tersimpan:</span>
                  <span className="font-semibold text-slate-800">
                    {serverBackup?.totalBackups ?? 0} file ({serverBackup?.totalBackupSizeDisplay ?? "0 B"})
                  </span>
                </div>
                <div className="flex justify-between items-center text-slate-600">
                  <span>Perangkat Admin Terdaftar:</span>
                  <span className="font-semibold text-slate-800">
                    {backupStatus?.admin_subscribers_count ?? 0} perangkat
                  </span>
                </div>
              </div>

              {/* Manual Backup Button */}
              <Button
                onClick={createManualSqlBackup}
                disabled={!!exp}
                variant="outline"
                className="w-full gap-2 border-slate-300 hover:bg-slate-100"
                data-testid="backup-btn"
              >
                {exp === "backup" ? (
                  <>
                    <Loader2 className="h-4 w-4 animate-spin text-amber-600" />
                    <span>Membuat Backup SQL...</span>
                  </>
                ) : (
                  <>
                    <Database className="h-4 w-4 text-slate-700" />
                    <span>Backup Manual (.sql)</span>
                  </>
                )}
              </Button>
              <p className="text-[11px] text-slate-400 text-center">
                Menghasilkan file SQL lengkap (skema + seluruh data) dan menyimpannya ke folder{" "}
                <code>backend/backups</code>.
              </p>

              {/* Auto Backup Configuration */}
              <div className="border-t border-slate-100 pt-3 space-y-2.5">
                <div className="flex items-center justify-between">
                  <label className="flex cursor-pointer items-center gap-2 text-xs font-semibold text-slate-700">
                    <Checkbox
                      checked={autoEnabled}
                      onCheckedChange={(v) => setAutoEnabled(!!v)}
                      data-testid="auto-backup-toggle"
                    />
                    <span>Auto Backup Terjadwal</span>
                  </label>
                  <Badge variant="secondary" className="text-[10px]">
                    {autoEnabled ? `Aktif / ${intervalDays} hari` : "Nonaktif"}
                  </Badge>
                </div>

                <div className="flex items-center gap-2">
                  <Select value={intervalDays} onValueChange={setIntervalDays} disabled={!autoEnabled}>
                    <SelectTrigger className="h-8 text-xs flex-1" data-testid="auto-backup-interval">
                      <SelectValue />
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value="1">Setiap 1 hari</SelectItem>
                      <SelectItem value="3">Setiap 3 hari</SelectItem>
                      <SelectItem value="7">Setiap 7 hari (Rekomendasi)</SelectItem>
                      <SelectItem value="14">Setiap 14 hari</SelectItem>
                      <SelectItem value="30">Setiap 30 hari</SelectItem>
                    </SelectContent>
                  </Select>
                  <Button
                    onClick={saveAutoBackupConfig}
                    disabled={savingConfig}
                    size="sm"
                    variant="secondary"
                    className="h-8 text-xs"
                    data-testid="save-backup-config-btn"
                  >
                    {savingConfig ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : "Simpan"}
                  </Button>
                </div>
              </div>

              {/* Saved SQL Backups List */}
              {serverBackup && serverBackup.files.length > 0 && (
                <div className="border-t border-slate-100 pt-3 space-y-2">
                  <div className="flex items-center justify-between text-xs font-semibold text-slate-700">
                    <span>Riwayat Backup di Server</span>
                    <span className="text-[11px] font-normal text-slate-400">
                      {serverBackup.files.length} file
                    </span>
                  </div>
                  <div className="max-h-48 overflow-y-auto space-y-1.5 pr-1">
                    {serverBackup.files.map((item) => (
                      <div
                        key={item.filename}
                        className="flex items-center justify-between gap-2 rounded-md border border-slate-100 bg-slate-50/80 px-2.5 py-2 text-xs"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-1.5">
                            <span className="truncate font-medium text-slate-800" title={item.filename}>
                              {item.filename}
                            </span>
                            <Badge
                              variant={item.triggerType === "AUTO" ? "secondary" : "outline"}
                              className="text-[9px] px-1.5 py-0 shrink-0"
                            >
                              {item.triggerType}
                            </Badge>
                          </div>
                          <div className="text-[10px] text-slate-500">
                            {item.sizeDisplay} • {formatBackupDate(item.createdAt)}
                          </div>
                        </div>
                        <div className="flex items-center gap-1 shrink-0">
                          <Button
                            onClick={() => downloadExistingBackup(item.filename)}
                            disabled={downloadingFile === item.filename}
                            variant="ghost"
                            size="icon"
                            className="h-7 w-7 text-slate-600 hover:text-slate-900"
                            title="Unduh file SQL"
                          >
                            {downloadingFile === item.filename ? (
                              <Loader2 className="h-3.5 w-3.5 animate-spin" />
                            ) : (
                              <Download className="h-3.5 w-3.5" />
                            )}
                          </Button>
                          <Button
                            onClick={() => deleteExistingBackup(item.filename)}
                            disabled={deletingFile === item.filename}
                            variant="ghost"
                            size="icon"
                            className="h-7 w-7 text-red-500 hover:text-red-700"
                            title="Hapus file"
                          >
                            {deletingFile === item.filename ? (
                              <Loader2 className="h-3.5 w-3.5 animate-spin" />
                            ) : (
                              <Trash2 className="h-3.5 w-3.5" />
                            )}
                          </Button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {/* Web Push Notification Section */}
              <div className="border-t border-slate-100 pt-3 space-y-2.5">
                <div className="flex items-center justify-between">
                  <div className="flex items-center gap-1.5 text-xs font-semibold text-slate-700">
                    <Bell className="h-3.5 w-3.5 text-amber-500" />
                    <span>Pengingat Web Push</span>
                  </div>
                  {pushSubscribed ? (
                    <span className="inline-flex items-center gap-1 text-[11px] font-medium text-emerald-600">
                      <span className="h-1.5 w-1.5 rounded-full bg-emerald-500 animate-pulse"></span> Aktif
                    </span>
                  ) : (
                    <span className="text-[11px] text-slate-400">Nonaktif</span>
                  )}
                </div>

                <p className="text-[11px] text-slate-500 leading-relaxed">
                  Terima notifikasi otomatis jika database belum dibackup lebih dari 7 hari.
                  {isNativePushRuntime() ? " Pada aplikasi desktop, notifikasi menggunakan sistem notifikasi Tauri." : ""}
                </p>

                {!pushSupported ? (
                  <p className="text-[11px] text-amber-600">Browser tidak mendukung Web Push.</p>
                ) : (
                  <div className="space-y-2">
                    <Button
                      onClick={togglePush}
                      disabled={pushLoading}
                      variant={pushSubscribed ? "outline" : "default"}
                      size="sm"
                      className={`w-full gap-1.5 text-xs ${!pushSubscribed ? "bg-amber-600 hover:bg-amber-700 text-white" : ""}`}
                    >
                      {pushLoading ? (
                        <Loader2 className="h-3.5 w-3.5 animate-spin" />
                      ) : pushSubscribed ? (
                        <>
                          <BellOff className="h-3.5 w-3.5 text-slate-500" /> Matikan Notifikasi di Perangkat Ini
                        </>
                      ) : (
                        <>
                          <BellRing className="h-3.5 w-3.5" /> Aktifkan Pengingat di Browser Ini
                        </>
                      )}
                    </Button>

                    {pushSubscribed && (
                      <div className="space-y-1.5 pt-1">
                        <div className="grid grid-cols-2 gap-2">
                          <Button
                            onClick={testPush}
                            variant="outline"
                            size="sm"
                            className="text-[11px] h-8 gap-1 text-slate-700"
                          >
                            <Bell className="h-3 w-3" /> Tes Push
                          </Button>
                          <Button
                            onClick={triggerReminderAll}
                            variant="outline"
                            size="sm"
                            className="text-[11px] h-8 gap-1 text-slate-700"
                          >
                            <Send className="h-3 w-3" /> Broadcast
                          </Button>
                        </div>
                        <Button
                          onClick={resubscribePush}
                          disabled={pushLoading}
                          variant="ghost"
                          size="sm"
                          className="w-full text-[11px] h-7 gap-1 text-slate-500 hover:text-slate-700"
                        >
                          <RefreshCw className={`h-3 w-3 ${pushLoading ? "animate-spin" : ""}`} /> Sinkron / Perbarui Kunci
                        </Button>
                      </div>
                    )}
                  </div>
                )}
              </div>
            </Card>
          )}
        </div>
      </div>
    </div>
  );
}

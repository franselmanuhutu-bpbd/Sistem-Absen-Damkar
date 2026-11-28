use axum::extract::{Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::appstate::Appstate;
use crate::error::ApiError;
use crate::models::{AuthUser, PushSubscriptionPayload, TestNotificationPayload};
use crate::services::domain::write_audit;
use crate::services::notifications::{
    delete_push_subscription, get_database_backup_status, save_push_subscription,
    send_database_backup_reminder, send_push_notification,
};

#[derive(Deserialize)]
struct BackupStatusQuery {
    #[serde(default = "default_threshold")]
    threshold_days: i64,
}

#[derive(Deserialize)]
struct BackupReminderQuery {
    #[serde(default = "default_true")]
    force: bool,
    #[serde(default = "default_threshold")]
    threshold_days: i64,
}

fn default_threshold() -> i64 {
    7
}

fn default_true() -> bool {
    true
}

async fn get_vapid_public_key(State(state): State<Appstate>) -> Json<Value> {
    Json(json!({ "publicKey": state.config.vapid_public_key }))
}

async fn subscribe_push(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(payload): Json<PushSubscriptionPayload>,
) -> Result<Json<Value>, ApiError> {
    let sub = save_push_subscription(
        &state.pool,
        Some(&user.id),
        &payload.endpoint,
        &payload.keys.p256dh,
        &payload.keys.auth,
        payload.user_agent.as_deref(),
    )
    .await
    .map_err(|e| ApiError::Internal(format!("Gagal menyimpan subscription push: {e}")))?;

    Ok(Json(json!({
        "status": "subscribed",
        "subscription": sub,
    })))
}

async fn unsubscribe_push(
    State(state): State<Appstate>,
    user: AuthUser,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let endpoint = payload
        .get("endpoint")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ApiError::BadRequest("Endpoint wajib disertakan".to_string()))?;

    delete_push_subscription(&state.pool, endpoint, Some(&user.id)).await?;
    Ok(Json(json!({ "status": "unsubscribed" })))
}

async fn backup_status(
    State(state): State<Appstate>,
    Query(q): Query<BackupStatusQuery>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let status = get_database_backup_status(&state.pool, q.threshold_days).await;
    Ok(Json(status))
}

async fn trigger_backup_reminder(
    State(state): State<Appstate>,
    Query(q): Query<BackupReminderQuery>,
    user: AuthUser,
) -> Result<Json<Value>, ApiError> {
    user.require_roles(&["admin"])?;
    let result =
        send_database_backup_reminder(&state.pool, &state.config, q.force, q.threshold_days).await;
    let delivered = result
        .get("delivered")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let detail = format!("Terkirim ke {delivered} perangkat");
    write_audit(
        &state.pool,
        &user,
        "Mengirim pengingat backup database via Web Push",
        None,
        Some(&detail),
        None,
        None,
        None,
    )
    .await;

    Ok(Json(result))
}

async fn test_push_notification(
    State(state): State<Appstate>,
    user: AuthUser,
    payload: Option<Json<TestNotificationPayload>>,
) -> Result<Json<Value>, ApiError> {
    let p = payload.map(|Json(v)| v);
    let title = p
        .as_ref()
        .and_then(|x| x.title.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("🔔 Tes Web Push DAMKAR");
    let body = p
        .as_ref()
        .and_then(|x| x.body.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("Sistem Web Push notifikasi DAMKAR Mimika aktif dan berjalan dengan baik.");
    let url = p
        .as_ref()
        .and_then(|x| x.url.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("/laporan");

    let (delivered, total) = send_push_notification(
        &state.pool,
        &state.config,
        Some(&user.id),
        None,
        title,
        body,
        url,
        "test-notification",
        None,
    )
    .await;

    if total == 0 {
        return Ok(Json(json!({
            "status": "warning",
            "message": "Perangkat ini belum terdaftar untuk Web Push. Silakan aktifkan izin notifikasi di browser.",
            "delivered": 0,
            "total": 0,
        })));
    }
    if delivered == 0 {
        return Ok(Json(json!({
            "status": "error",
            "message": format!("Ditemukan {total} subscription, namun pengiriman gagal. Silakan klik Aktifkan ulang notifikasi."),
            "delivered": 0,
            "total": total,
        })));
    }

    Ok(Json(json!({
        "status": "success",
        "message": format!("Notifikasi berhasil dikirim ke {delivered} perangkat aktif."),
        "delivered": delivered,
        "total": total,
    })))
}

pub fn router() -> Router<Appstate> {
    Router::new()
        .route("/notifications/vapid-public-key", get(get_vapid_public_key))
        .route("/notifications/subscribe", post(subscribe_push))
        .route("/notifications/unsubscribe", post(unsubscribe_push))
        .route("/notifications/backup-status", get(backup_status))
        .route("/notifications/backup-reminder", post(trigger_backup_reminder))
        .route("/notifications/test", post(test_push_notification))
}

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthUser {
    pub id: String,
    pub name: String,
    pub email: String,
    pub role: String,
    pub status: String,
    pub employee_id: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoginIn {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ChangePasswordIn {
    pub current_password: String,
    pub new_password: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct EmployeeIn {
    pub nama: String,
    #[serde(default)]
    pub nip: String,
    #[serde(default)]
    pub pangkat: String,
    #[serde(default)]
    pub jabatan: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UserIn {
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub employee_id: Option<String>,
}

fn default_role() -> String {
    "operator".to_string()
}

fn default_status() -> String {
    "ACTIVE".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct TeamRenameIn {
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssignmentIn {
    pub employee_id: String,
    pub team_id: String,
    pub start_date: String,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub force_kasubid: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchAssignmentIn {
    pub employee_ids: Vec<String>,
    pub team_id: String,
    pub start_date: String,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub force_kasubid: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ResetAssignmentsIn {
    #[serde(default = "default_reset_mode")]
    pub mode: String,
    #[serde(default)]
    pub date: Option<String>,
    #[serde(default)]
    pub start_date: Option<String>,
    #[serde(default)]
    pub end_date: Option<String>,
    #[serde(default)]
    pub team_id: Option<String>,
    #[serde(default = "default_true")]
    pub reset_attendance_teams: bool,
}

fn default_reset_mode() -> String {
    "all".to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommanderIn {
    pub team_id: String,
    pub employee_id: String,
    pub start_date: String,
    #[serde(default)]
    pub override_conflict: Option<bool>,
}

impl CommanderIn {
    // Allow deserializing JSON field `"override"` while avoiding Rust keyword.
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommanderInRaw {
    pub team_id: String,
    pub employee_id: String,
    pub start_date: String,
    #[serde(rename = "override", default)]
    pub override_flag: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KasubidIn {
    pub position_id: String,
    #[serde(default)]
    pub employee_id: Option<String>,
    pub start_date: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchAttendanceIn {
    pub date: String,
    pub employee_ids: Vec<String>,
    pub status: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SubscriptionKeys {
    pub p256dh: String,
    pub auth: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PushSubscriptionPayload {
    pub endpoint: String,
    pub keys: SubscriptionKeys,
    #[serde(default)]
    pub user_agent: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TestNotificationPayload {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

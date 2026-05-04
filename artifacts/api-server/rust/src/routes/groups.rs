use crate::auth_middleware::AuthUser;
use crate::error::{bad_request, forbidden, not_found, Result};
use crate::state::AppState;
use axum::{
    extract::{Path, Query, State},
    routing::{delete, get, post, put},
    Json, Router,
};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/groups", get(list_groups).post(create_group))
        // Static sub-routes before :id wildcard
        .route("/groups/public", get(list_public_groups))
        .route("/groups/discover", get(discover_groups))
        .route("/groups/by-host/:host_id", get(by_host))
        // Group-specific routes
        .route("/groups/:id", get(get_group))
        .route("/groups/:id/settings", put(update_settings))
        .route("/groups/:id/messages", get(get_messages).post(send_message))
        .route("/groups/:id/join", post(join_group))
        .route("/groups/:id/leave", post(leave_group))
        .route("/groups/:id/members", get(list_members).post(add_member_by_handle))
        .route("/groups/:id/members/:user_id", delete(remove_member))
        .route("/groups/:id/request", post(request_join))
        .route("/groups/:id/requests", get(list_join_requests))
        .route("/groups/:id/requests/:req_id", put(handle_join_request))
        .route("/groups/:id/requests/:req_id/approve", post(approve_join))
        .route("/groups/:id/requests/:req_id/reject", post(reject_join))
        .route("/groups/:id/messages/:msg_id/react", post(react_message))
}

fn retention_cutoff(days: i32) -> chrono::DateTime<Utc> {
    Utc::now() - chrono::Duration::days(days as i64)
}

async fn group_with_preview(state: &AppState, group_id: i32, user_id: i32) -> Result<Value> {
    let group = sqlx::query(
        "SELECT id, name, avatar, type, created_by, max_members, message_retention_days, is_public FROM groups WHERE id = $1",
    )
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("Group not found"))?;

    use sqlx::Row;
    let retention: i32 = group.try_get("message_retention_days").unwrap_or(3);
    let cutoff = retention_cutoff(retention);
    let members = sqlx::query("SELECT user_id FROM group_members WHERE group_id = $1")
        .bind(group_id)
        .fetch_all(&state.db)
        .await?;
    let last_msg = sqlx::query(
        "SELECT content, created_at FROM group_messages WHERE group_id = $1 AND created_at >= $2 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(group_id)
    .bind(cutoff)
    .fetch_optional(&state.db)
    .await?;
    let unread_count: i64 = sqlx::query(
        "SELECT COUNT(*) as cnt FROM group_messages WHERE group_id = $1 AND created_at >= $2",
    )
    .bind(group_id)
    .bind(cutoff)
    .fetch_one(&state.db)
    .await?
    .try_get("cnt")
    .unwrap_or(0);

    Ok(json!({
        "id": group.try_get::<i32, _>("id").unwrap_or(0),
        "name": group.try_get::<Option<String>, _>("name").unwrap_or(None),
        "avatar": group.try_get::<Option<String>, _>("avatar").unwrap_or(None),
        "type": group.try_get::<Option<String>, _>("type").unwrap_or(None),
        "createdBy": group.try_get::<Option<i32>, _>("created_by").unwrap_or(None),
        "maxMembers": group.try_get::<Option<i32>, _>("max_members").unwrap_or(None),
        "messageRetentionDays": retention,
        "isPublic": group.try_get::<Option<bool>, _>("is_public").unwrap_or(Some(false)).unwrap_or(false),
        "membersCount": members.len(),
        "lastMessage": last_msg.map(|m| json!({
            "content": m.try_get::<Option<String>, _>("content").unwrap_or(None),
            "createdAt": m.try_get::<Option<chrono::DateTime<Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        })),
        "unreadCount": unread_count,
    }))
}

async fn list_groups(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
) -> Result<Json<Value>> {
    let memberships = sqlx::query("SELECT group_id FROM group_members WHERE user_id = $1")
        .bind(user.id)
        .fetch_all(&state.db)
        .await?;
    use sqlx::Row;
    let mut groups = Vec::new();
    for m in &memberships {
        let gid: i32 = m.try_get("group_id").unwrap_or(0);
        let group_type = sqlx::query("SELECT type FROM groups WHERE id = $1")
            .bind(gid)
            .fetch_optional(&state.db)
            .await?;
        if let Some(g) = group_type {
            if g.try_get::<Option<String>, _>("type").unwrap_or(None).as_deref() == Some("match") {
                continue;
            }
        }
        if let Ok(g) = group_with_preview(&state, gid, user.id).await {
            groups.push(g);
        }
    }
    Ok(Json(json!(groups)))
}

async fn list_public_groups(
    State(state): State<Arc<AppState>>,
    _auth: AuthUser,
) -> Result<Json<Value>> {
    let rows = sqlx::query(
        "SELECT id FROM groups WHERE is_public = true AND type != 'match' ORDER BY created_at DESC LIMIT 50",
    )
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let mut result = Vec::new();
    for r in &rows {
        let gid: i32 = r.try_get("id").unwrap_or(0);
        if let Ok(g) = group_with_preview(&state, gid, 0).await {
            result.push(g);
        }
    }
    Ok(Json(json!(result)))
}

// ─── discover_groups (paginated, searchable) ──────────────────────────────────

#[derive(Deserialize)]
struct DiscoverQuery {
    search: Option<String>,
    page: Option<i32>,
    limit: Option<i32>,
}

async fn discover_groups(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Query(q): Query<DiscoverQuery>,
) -> Result<Json<Value>> {
    let page = q.page.unwrap_or(1).max(1);
    let page_size = q.limit.unwrap_or(12).max(1).min(20);
    let offset = ((page - 1) * page_size) as i64;

    let rows = sqlx::query(
        "SELECT id, name, avatar, type, created_by, max_members, is_public FROM groups WHERE is_public = true ORDER BY created_at DESC",
    )
    .fetch_all(&state.db)
    .await?;

    use sqlx::Row;
    let search = q.search.as_deref().unwrap_or("").to_lowercase();
    let filtered: Vec<_> = rows.iter().filter(|r| {
        if search.is_empty() { return true; }
        let name: String = r.try_get::<Option<String>, _>("name").unwrap_or(None).unwrap_or_default().to_lowercase();
        name.contains(&search)
    }).collect();

    let total = filtered.len() as i32;
    let total_pages = ((total + page_size - 1) / page_size).max(1);
    let has_more = (offset as i32 + page_size) < total;

    let my_memberships = sqlx::query("SELECT group_id FROM group_members WHERE user_id = $1")
        .bind(user.id)
        .fetch_all(&state.db)
        .await
        .unwrap_or_default();
    let my_group_ids: std::collections::HashSet<i32> = my_memberships.iter()
        .filter_map(|r| r.try_get::<i32, _>("group_id").ok())
        .collect();

    let paginated: Vec<_> = filtered.iter()
        .skip(offset as usize)
        .take(page_size as usize)
        .collect();

    let mut result = Vec::new();
    for r in paginated {
        let gid: i32 = r.try_get("id").unwrap_or(0);
        let member_count: i64 = sqlx::query("SELECT COUNT(*) as cnt FROM group_members WHERE group_id = $1")
            .bind(gid)
            .fetch_one(&state.db)
            .await?
            .try_get("cnt")
            .unwrap_or(0);
        result.push(json!({
            "id": gid,
            "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
            "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(None),
            "type": r.try_get::<Option<String>, _>("type").unwrap_or(None),
            "createdBy": r.try_get::<Option<i32>, _>("created_by").unwrap_or(None),
            "maxMembers": r.try_get::<Option<i32>, _>("max_members").unwrap_or(None),
            "isPublic": r.try_get::<Option<bool>, _>("is_public").unwrap_or(Some(false)).unwrap_or(false),
            "memberCount": member_count,
            "isMember": my_group_ids.contains(&gid),
        }));
    }

    Ok(Json(json!({
        "groups": result,
        "total": total,
        "page": page,
        "totalPages": total_pages,
        "hasMore": has_more,
    })))
}

// ─── by_host ─────────────────────────────────────────────────────────────────

async fn by_host(
    State(state): State<Arc<AppState>>,
    Path(host_id): Path<i32>,
) -> Result<Json<Value>> {
    let group = sqlx::query(
        "SELECT id, name, avatar, is_public FROM groups WHERE created_by = $1 AND type = 'host'",
    )
    .bind(host_id)
    .fetch_optional(&state.db)
    .await?;
    if group.is_none() {
        return Ok(Json(Value::Null));
    }
    let group = group.unwrap();
    use sqlx::Row;
    let gid: i32 = group.try_get("id").unwrap_or(0);
    let member_count: i64 = sqlx::query("SELECT COUNT(*) as cnt FROM group_members WHERE group_id = $1")
        .bind(gid)
        .fetch_one(&state.db)
        .await?
        .try_get("cnt")
        .unwrap_or(0);
    Ok(Json(json!({
        "id": gid,
        "name": group.try_get::<Option<String>, _>("name").unwrap_or(None),
        "avatar": group.try_get::<Option<String>, _>("avatar").unwrap_or(None),
        "memberCount": member_count,
        "isPublic": group.try_get::<Option<bool>, _>("is_public").unwrap_or(Some(false)).unwrap_or(false),
    })))
}

// ─── create_group ─────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct CreateGroupBody {
    name: Option<String>,
    avatar: Option<String>,
    #[serde(rename = "isPublic")]
    is_public: Option<bool>,
}

async fn create_group(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Json(body): Json<CreateGroupBody>,
) -> Result<Json<Value>> {
    let name = body.name.as_deref().map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad_request("Group name required"))?;

    use sqlx::Row;
    let group_id = if user.role == "host" {
        let existing = sqlx::query(
            "SELECT id FROM groups WHERE created_by = $1 AND type = 'host'",
        )
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?;
        if existing.is_some() {
            return Err(bad_request("You already have a group. Hosts can only create one group."));
        }
        let avatar = body.avatar.as_deref().unwrap_or("🎮").to_string();
        let g = sqlx::query(
            "INSERT INTO groups (name, avatar, type, created_by, message_retention_days, is_public) VALUES ($1, $2, 'host', $3, 1, $4) RETURNING id",
        )
        .bind(&name)
        .bind(&avatar)
        .bind(user.id)
        .bind(body.is_public.unwrap_or(false))
        .fetch_one(&state.db)
        .await?;
        g.try_get::<i32, _>("id").unwrap_or(0)
    } else if user.role == "player" {
        let cnt: i64 = sqlx::query(
            "SELECT COUNT(*) as cnt FROM groups WHERE created_by = $1 AND type = 'player'",
        )
        .bind(user.id)
        .fetch_one(&state.db)
        .await?
        .try_get("cnt")
        .unwrap_or(0);
        if cnt >= 5 {
            return Err(bad_request("You have reached the maximum limit of 5 groups."));
        }
        let avatar = body.avatar.as_deref().unwrap_or("⚔️").to_string();
        let g = sqlx::query(
            "INSERT INTO groups (name, avatar, type, created_by, max_members, message_retention_days, is_public) VALUES ($1, $2, 'player', $3, 10, 3, $4) RETURNING id",
        )
        .bind(&name)
        .bind(&avatar)
        .bind(user.id)
        .bind(body.is_public.unwrap_or(false))
        .fetch_one(&state.db)
        .await?;
        g.try_get::<i32, _>("id").unwrap_or(0)
    } else {
        return Err(forbidden("Only players and hosts can create groups"));
    };

    sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2)")
        .bind(group_id)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    let g = group_with_preview(&state, group_id, user.id).await?;
    Ok(Json(g))
}

// ─── get_group ────────────────────────────────────────────────────────────────

async fn get_group(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    Ok(Json(group_with_preview(&state, id, user.id).await?))
}

// ─── update_settings ─────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct UpdateSettingsBody {
    name: Option<String>,
    avatar: Option<String>,
    #[serde(rename = "messageRetentionDays")]
    message_retention_days: Option<i32>,
    #[serde(rename = "isPublic")]
    is_public: Option<bool>,
}

async fn update_settings(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
    Json(body): Json<UpdateSettingsBody>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT created_by, type FROM groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) {
        return Err(forbidden("Only the group creator can change settings"));
    }
    let group_type: String = group.try_get::<Option<String>, _>("type").unwrap_or(None).unwrap_or_default();

    if let Some(ref name) = body.name {
        let trimmed = name.trim();
        if trimmed.is_empty() { return Err(bad_request("Group name cannot be empty")); }
        if trimmed.len() > 50 { return Err(bad_request("Group name too long (max 50 characters)")); }
    }

    if let Some(days) = body.message_retention_days {
        let max_days = if group_type == "host" { 2 } else { 7 };
        if days < 1 || days > max_days {
            return Err(bad_request(&format!("Retention must be between 1 and {} days", max_days)));
        }
    }

    sqlx::query(
        "UPDATE groups SET name = COALESCE($1, name), avatar = COALESCE($2, avatar), message_retention_days = COALESCE($3, message_retention_days), is_public = COALESCE($4, is_public) WHERE id = $5",
    )
    .bind(body.name.as_deref())
    .bind(body.avatar.as_deref())
    .bind(body.message_retention_days)
    .bind(body.is_public)
    .bind(id)
    .execute(&state.db)
    .await?;

    Ok(Json(json!({
        "success": true,
        "name": body.name,
        "avatar": body.avatar,
        "messageRetentionDays": body.message_retention_days,
        "isPublic": body.is_public,
    })))
}

// ─── add_member_by_handle ─────────────────────────────────────────────────────

#[derive(Deserialize)]
struct AddMemberBody {
    handle: Option<String>,
}

async fn add_member_by_handle(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
    Json(body): Json<AddMemberBody>,
) -> Result<Json<Value>> {
    let handle = body.handle.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("handle required"))?;
    let group = sqlx::query("SELECT created_by, max_members FROM groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) {
        return Err(forbidden("Only the group creator can add members"));
    }
    let max_members: Option<i32> = group.try_get("max_members").unwrap_or(None);
    let current_count: i64 = sqlx::query("SELECT COUNT(*) as cnt FROM group_members WHERE group_id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await?
        .try_get("cnt")
        .unwrap_or(0);
    if let Some(max) = max_members {
        if current_count >= max as i64 {
            return Err(bad_request(&format!("This group is full (max {} members)", max)));
        }
    }
    let target = sqlx::query("SELECT id, role FROM users WHERE handle = $1")
        .bind(&handle)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("User not found"))?;
    let target_id: i32 = target.try_get("id").unwrap_or(0);
    let target_role: String = target.try_get::<Option<String>, _>("role").unwrap_or(None).unwrap_or_default();
    if target_role != "player" {
        return Err(bad_request("Only players can be added to groups"));
    }
    let already = sqlx::query("SELECT id FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(id)
        .bind(target_id)
        .fetch_optional(&state.db)
        .await?;
    if already.is_some() {
        return Err(bad_request("User is already a member"));
    }
    sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2)")
        .bind(id)
        .bind(target_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── remove_member ───────────────────────────────────────────────────────────

async fn remove_member(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((group_id, target_user_id)): Path<(i32, i32)>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT created_by FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) && user.id != target_user_id {
        return Err(forbidden("Not allowed"));
    }
    if Some(target_user_id) == created_by {
        return Err(bad_request("Cannot remove the group creator"));
    }
    sqlx::query("DELETE FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(group_id)
        .bind(target_user_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── get_messages / send_message ─────────────────────────────────────────────

async fn get_messages(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT message_retention_days, type FROM groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let is_member = sqlx::query("SELECT id FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?
        .is_some();
    let group_type: String = group.try_get::<Option<String>, _>("type").unwrap_or(None).unwrap_or_default();
    if !is_member && group_type != "match" {
        return Err(forbidden("You are not a member of this group"));
    }
    let retention: i32 = group.try_get("message_retention_days").unwrap_or(3);
    let cutoff = retention_cutoff(retention);
    let msgs = sqlx::query(
        "SELECT m.id, m.content, m.created_at, m.from_user_id as user_id, u.name, u.handle, u.avatar FROM group_messages m LEFT JOIN users u ON u.id = m.from_user_id WHERE m.group_id = $1 AND m.created_at >= $2 ORDER BY m.created_at ASC",
    )
    .bind(id)
    .bind(cutoff)
    .fetch_all(&state.db)
    .await?;
    let result: Vec<Value> = msgs.iter().map(|m| json!({
        "id": m.try_get::<i32, _>("id").unwrap_or(0),
        "content": m.try_get::<Option<String>, _>("content").unwrap_or(None),
        "createdAt": m.try_get::<Option<chrono::DateTime<Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "userId": m.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "userName": m.try_get::<Option<String>, _>("name").unwrap_or(None),
        "userHandle": m.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "userAvatar": m.try_get::<Option<String>, _>("avatar").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
struct SendMessageBody {
    content: Option<String>,
}

async fn send_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
    Json(body): Json<SendMessageBody>,
) -> Result<Json<Value>> {
    let content = body.content.as_deref().map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad_request("Message content required"))?;
    let group = sqlx::query("SELECT type, created_by FROM groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let is_member = sqlx::query("SELECT id FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?
        .is_some();
    if !is_member {
        return Err(forbidden("You are not a member of this group"));
    }
    let group_type: String = group.try_get::<Option<String>, _>("type").unwrap_or(None).unwrap_or_default();
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if group_type == "host" && created_by != Some(user.id) {
        return Err(forbidden("Only the host can send messages in this group"));
    }
    let msg = sqlx::query(
        "INSERT INTO group_messages (group_id, from_user_id, content) VALUES ($1, $2, $3) RETURNING id, created_at",
    )
    .bind(id)
    .bind(user.id)
    .bind(&content)
    .fetch_one(&state.db)
    .await?;
    let msg_id: i32 = msg.try_get("id").unwrap_or(0);
    let result = json!({
        "id": msg_id,
        "content": content,
        "createdAt": msg.try_get::<Option<chrono::DateTime<Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
        "userId": user.id,
        "userName": user.name,
        "userHandle": user.handle,
        "userAvatar": user.avatar,
    });
    {
        use sqlx::Row;
        let member_ids = sqlx::query("SELECT user_id FROM group_members WHERE group_id = $1")
            .bind(id)
            .fetch_all(&state.db)
            .await
            .unwrap_or_default();
        for m in &member_ids {
            if let Ok(uid) = m.try_get::<i32, _>("user_id") {
                state.emit_to_user(uid, "group:message", result.clone());
            }
        }
    }
    Ok(Json(result))
}

// ─── join_group / leave_group ─────────────────────────────────────────────────

async fn join_group(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT id, max_members, is_public, type FROM groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let is_public: bool = group.try_get::<Option<bool>, _>("is_public").unwrap_or(Some(false)).unwrap_or(false);
    let max_members: Option<i32> = group.try_get("max_members").unwrap_or(None);
    let cnt: i64 = sqlx::query("SELECT COUNT(*) as cnt FROM group_members WHERE group_id = $1")
        .bind(id)
        .fetch_one(&state.db)
        .await?
        .try_get("cnt")
        .unwrap_or(0);

    let already = sqlx::query("SELECT id FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?
        .is_some();
    if already {
        return Err(bad_request("Already a member"));
    }

    if is_public {
        if let Some(max) = max_members {
            if cnt >= max as i64 {
                return Err(bad_request(&format!("Group is full (max {} members)", max)));
            }
        }
        let _ = sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(id)
            .bind(user.id)
            .execute(&state.db)
            .await;
        Ok(Json(json!({ "success": true, "joined": true })))
    } else {
        let existing_req = sqlx::query(
            "SELECT id, status FROM group_join_requests WHERE group_id = $1 AND user_id = $2",
        )
        .bind(id)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?;
        if let Some(ref req) = existing_req {
            let status: String = req.try_get::<Option<String>, _>("status").unwrap_or(None).unwrap_or_default();
            if status == "pending" {
                return Err(bad_request("You already have a pending request"));
            }
            let req_id: i32 = req.try_get("id").unwrap_or(0);
            let _ = sqlx::query("UPDATE group_join_requests SET status = 'pending' WHERE id = $1")
                .bind(req_id)
                .execute(&state.db)
                .await;
        } else {
            let _ = sqlx::query("INSERT INTO group_join_requests (group_id, user_id, status) VALUES ($1, $2, 'pending')")
                .bind(id)
                .bind(user.id)
                .execute(&state.db)
                .await;
        }
        Ok(Json(json!({ "success": true, "joined": false, "requested": true })))
    }
}

async fn leave_group(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    sqlx::query("DELETE FROM group_members WHERE group_id = $1 AND user_id = $2")
        .bind(id)
        .bind(user.id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── list_members ─────────────────────────────────────────────────────────────

async fn list_members(
    State(state): State<Arc<AppState>>,
    AuthUser(_user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let members = sqlx::query(
        "SELECT u.id, u.name, u.handle, u.avatar, u.role FROM group_members gm LEFT JOIN users u ON u.id = gm.user_id WHERE gm.group_id = $1",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    use sqlx::Row;
    let result: Vec<Value> = members.iter().map(|m| json!({
        "id": m.try_get::<Option<i32>, _>("id").unwrap_or(None),
        "name": m.try_get::<Option<String>, _>("name").unwrap_or(None),
        "handle": m.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "avatar": m.try_get::<Option<String>, _>("avatar").unwrap_or(Some("🔥".into())),
        "role": m.try_get::<Option<String>, _>("role").unwrap_or(None),
    })).collect();
    Ok(Json(json!(result)))
}

// ─── request_join / list_join_requests / handle_join_request ─────────────────

async fn request_join(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let _ = sqlx::query("INSERT INTO group_join_requests (group_id, user_id, status) VALUES ($1, $2, 'pending') ON CONFLICT DO NOTHING")
        .bind(id)
        .bind(user.id)
        .execute(&state.db)
        .await;
    Ok(Json(json!({ "success": true })))
}

async fn list_join_requests(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path(id): Path<i32>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT created_by FROM groups WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) {
        return Err(forbidden("Only the group creator can view requests"));
    }
    let rows = sqlx::query(
        "SELECT jr.id, jr.user_id, jr.created_at, u.name, u.handle, u.avatar FROM group_join_requests jr LEFT JOIN users u ON u.id = jr.user_id WHERE jr.group_id = $1 AND jr.status = 'pending'",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?;
    let result: Vec<Value> = rows.iter().map(|r| json!({
        "id": r.try_get::<i32, _>("id").unwrap_or(0),
        "userId": r.try_get::<Option<i32>, _>("user_id").unwrap_or(None),
        "name": r.try_get::<Option<String>, _>("name").unwrap_or(None),
        "handle": r.try_get::<Option<String>, _>("handle").unwrap_or(None),
        "avatar": r.try_get::<Option<String>, _>("avatar").unwrap_or(None),
        "createdAt": r.try_get::<Option<chrono::DateTime<Utc>>, _>("created_at").unwrap_or(None).map(|d| d.to_rfc3339()),
    })).collect();
    Ok(Json(json!(result)))
}

#[derive(Deserialize)]
struct JoinRequestActionBody {
    action: Option<String>,
}

async fn handle_join_request(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((group_id, request_id)): Path<(i32, i32)>,
    Json(body): Json<JoinRequestActionBody>,
) -> Result<Json<Value>> {
    let action = body.action.as_deref().ok_or_else(|| bad_request("action required"))?;
    if !["approve", "reject"].contains(&action) {
        return Err(bad_request("action must be 'approve' or 'reject'"));
    }
    let group = sqlx::query("SELECT created_by, max_members FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) {
        return Err(forbidden("Only the group creator can manage requests"));
    }
    let req = sqlx::query("SELECT id, user_id FROM group_join_requests WHERE id = $1 AND group_id = $2")
        .bind(request_id)
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Request not found"))?;
    let req_user_id: i32 = req.try_get("user_id").unwrap_or(0);
    if action == "approve" {
        let max_members: Option<i32> = group.try_get("max_members").unwrap_or(None);
        let cnt: i64 = sqlx::query("SELECT COUNT(*) as cnt FROM group_members WHERE group_id = $1")
            .bind(group_id)
            .fetch_one(&state.db)
            .await?
            .try_get("cnt")
            .unwrap_or(0);
        if let Some(max) = max_members {
            if cnt >= max as i64 {
                return Err(bad_request(&format!("Group is full (max {} members)", max)));
            }
        }
        let _ = sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(group_id)
            .bind(req_user_id)
            .execute(&state.db)
            .await;
        sqlx::query("UPDATE group_join_requests SET status = 'approved' WHERE id = $1")
            .bind(request_id)
            .execute(&state.db)
            .await?;
        Ok(Json(json!({ "success": true, "action": "approved" })))
    } else {
        sqlx::query("UPDATE group_join_requests SET status = 'rejected' WHERE id = $1")
            .bind(request_id)
            .execute(&state.db)
            .await?;
        Ok(Json(json!({ "success": true, "action": "rejected" })))
    }
}

// ─── approve_join / reject_join (legacy endpoints) ───────────────────────────

async fn approve_join(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((group_id, req_id)): Path<(i32, i32)>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT created_by FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) {
        return Err(forbidden("Only group creator can approve"));
    }
    let req = sqlx::query(
        "UPDATE group_join_requests SET status = 'approved' WHERE id = $1 AND group_id = $2 RETURNING user_id",
    )
    .bind(req_id)
    .bind(group_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| not_found("Request not found"))?;
    let req_user_id: i32 = req.try_get("user_id").unwrap_or(0);
    let _ = sqlx::query("INSERT INTO group_members (group_id, user_id) VALUES ($1, $2) ON CONFLICT DO NOTHING")
        .bind(group_id)
        .bind(req_user_id)
        .execute(&state.db)
        .await;
    Ok(Json(json!({ "success": true })))
}

async fn reject_join(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((group_id, req_id)): Path<(i32, i32)>,
) -> Result<Json<Value>> {
    let group = sqlx::query("SELECT created_by FROM groups WHERE id = $1")
        .bind(group_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| not_found("Group not found"))?;
    use sqlx::Row;
    let created_by: Option<i32> = group.try_get("created_by").unwrap_or(None);
    if created_by != Some(user.id) {
        return Err(forbidden("Only group creator can reject"));
    }
    sqlx::query("UPDATE group_join_requests SET status = 'rejected' WHERE id = $1 AND group_id = $2")
        .bind(req_id)
        .bind(group_id)
        .execute(&state.db)
        .await?;
    Ok(Json(json!({ "success": true })))
}

// ─── react_message ────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ReactBody {
    emoji: Option<String>,
}

async fn react_message(
    State(state): State<Arc<AppState>>,
    AuthUser(user): AuthUser,
    Path((group_id, msg_id)): Path<(i32, i32)>,
    Json(body): Json<ReactBody>,
) -> Result<Json<Value>> {
    let emoji = body.emoji.filter(|s| !s.is_empty()).ok_or_else(|| bad_request("Emoji required"))?;
    let _ = sqlx::query(
        "INSERT INTO message_reactions (message_id, user_id, emoji) VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(msg_id)
    .bind(user.id)
    .bind(&emoji)
    .execute(&state.db)
    .await;
    Ok(Json(json!({ "success": true })))
}

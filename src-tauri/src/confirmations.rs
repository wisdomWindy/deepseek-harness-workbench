#[cfg(test)]
#[tokio::test]
async fn live_decision_is_single_use_scoped_and_expires() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("queue.sqlite");
    let pool = crate::store::open(&file).await.unwrap();
    let code = crate::store::scene(&pool, "code").await.unwrap();
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev) VALUES('specimen','code',?,'test',1)")
        .bind(&code.session_id).execute(&pool).await.unwrap();
    for id in ["first", "timeout", "restart"] {
        open_mcp(&pool, "code", "specimen", id, "outbound", "test").await.unwrap();
    }
    assert_eq!(session_pending(&pool, "code", &code.session_id).await.unwrap().len(), 3);
    assert!(session_pending(&pool, "docs", &code.session_id).await.unwrap().is_empty());
    assert!(session_pending(&pool, "code", "former-session").await.unwrap().is_empty());
    assert!(decide_mcp(&pool, "docs", "specimen", "first", true).await.is_err());
    let (a,b) = tokio::join!(
        decide_mcp(&pool, "code", "specimen", "first", true),
        decide_mcp(&pool, "code", "specimen", "first", true),
    );
    assert_ne!(a.is_ok(), b.is_ok());
    sqlx::query("UPDATE action_confirmations SET expires_at='2000-01-01T00:00:00.000Z' WHERE id='timeout'")
        .execute(&pool).await.unwrap();
    assert!(decide_mcp(&pool, "code", "specimen", "timeout", true).await.is_err());
    pool.close().await;
    let pool = crate::store::open(&file).await.unwrap();
    let records = list(&pool, "code").await.unwrap();
    assert!(records.iter().any(|item| item.id == "timeout" && item.state == "expired"));
    assert!(records.iter().any(|item| item.id == "restart" && item.state == "cancelled"));
    assert!(list(&pool,"docs").await.unwrap().is_empty());
}
use crate::store::{db_error, Result};
use serde::Serialize;
use sqlx::{FromRow, SqliteConnection, SqlitePool};

pub const MCP_APPROVAL_SECONDS: u64 = 120;

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Confirmation {
    id: String,
    kind: String,
    task_id: Option<String>,
    label: String,
    state: String,
    created_at: String,
    #[sqlx(default)]
    turn_status: Option<String>,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Count {
    scene_id: String,
    pub count: i64,
}

const REFRESH: &str = "UPDATE action_confirmations SET state='expired' WHERE state='pending' AND (
    (expires_at IS NOT NULL AND expires_at<=strftime('%Y-%m-%dT%H:%M:%fZ','now'))
    OR (kind='memory-candidate' AND NOT EXISTS (SELECT 1 FROM candidates c JOIN memories m ON m.id=c.memory_id
        WHERE c.id=action_confirmations.id AND c.base_rev=m.revision))
    OR (kind='skill-candidate' AND NOT EXISTS (SELECT 1 FROM skill_candidates c JOIN managed_skills s ON s.id=c.skill_id
        WHERE c.id=action_confirmations.id AND c.base_rev=s.revision)))";

#[cfg(test)]
async fn list(pool: &SqlitePool, scene: &str) -> Result<Vec<Confirmation>> {
    sqlx::query(REFRESH).execute(pool).await.map_err(db_error)?;
    sqlx::query_as(
        "SELECT id,kind,task_id,label,state,created_at FROM action_confirmations WHERE scene_id=?
         AND kind<>'memory-candidate' AND (kind<>'skill-candidate' OR NOT EXISTS (
             SELECT 1 FROM skill_candidate_sources s WHERE s.candidate_id=action_confirmations.id))
         ORDER BY (state='pending') DESC,created_at DESC,rowid DESC LIMIT 200")
        .bind(scene).fetch_all(pool).await.map_err(db_error)
}

pub async fn session_pending(pool: &SqlitePool, scene: &str, session: &str) -> Result<Vec<Confirmation>> {
    sqlx::query(REFRESH).execute(pool).await.map_err(db_error)?;
    sqlx::query_as("SELECT c.id,c.kind,c.task_id,c.label,c.state,c.created_at,t.status AS turn_status FROM action_confirmations c
        JOIN turns t ON t.id=c.task_id AND t.scene_id=c.scene_id
        JOIN scenes s ON s.id=c.scene_id
        WHERE c.scene_id=? AND s.session_id=? AND c.state='pending'
        AND (s.session_id=t.session_id OR (c.kind='patch' AND t.status='completed'))
        AND c.kind IN ('patch','authorization','outbound','desktop')
        ORDER BY (c.kind='patch'),c.created_at,c.rowid")
        .bind(scene).bind(session).fetch_all(pool).await.map_err(db_error)
}

pub async fn counts(pool: &SqlitePool) -> Result<Vec<Count>> {
    sqlx::query(REFRESH).execute(pool).await.map_err(db_error)?;
    sqlx::query_as("SELECT c.scene_id,count(*) AS count FROM action_confirmations c
        JOIN turns t ON t.id=c.task_id AND t.scene_id=c.scene_id
        JOIN scenes s ON s.id=c.scene_id
        WHERE (s.session_id=t.session_id OR (c.kind='patch' AND t.status='completed'))
        AND c.state='pending' AND c.kind IN ('patch','authorization','outbound','desktop') GROUP BY c.scene_id")
        .fetch_all(pool).await.map_err(db_error)
}

pub async fn open_mcp(pool: &SqlitePool, scene: &str, task: &str, id: &str, kind: &str, label: &str) -> Result<()> {
    sqlx::query("INSERT INTO action_confirmations(kind,id,scene_id,task_id,label,state,expires_at)
        VALUES(?,?,?,?,?,'pending',strftime('%Y-%m-%dT%H:%M:%fZ','now',?))")
        .bind(kind).bind(id).bind(scene).bind(task).bind(label).bind(format!("+{MCP_APPROVAL_SECONDS} seconds"))
        .execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub async fn decide_mcp(pool: &SqlitePool, scene: &str, task: &str, id: &str, approved: bool) -> Result<()> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let outcome = if approved { "approved" } else { "rejected" };
    let kind: Option<String> = sqlx::query_scalar("UPDATE action_confirmations SET state=?
        WHERE scene_id=? AND task_id=? AND id=? AND kind IN ('authorization','outbound','desktop') AND state='pending'
        AND expires_at>strftime('%Y-%m-%dT%H:%M:%fZ','now')
        AND EXISTS(SELECT 1 FROM turns WHERE id=task_id AND status='running')
        RETURNING kind")
        .bind(outcome).bind(scene).bind(task).bind(id)
        .fetch_optional(&mut *tx).await.map_err(db_error)?;
    let kind = kind.ok_or("确认项已过期、已处理或不属于当前任务")?;
    let desktop = kind == "desktop";
    crate::store::audit_operation(&mut *tx, crate::store::AuditOperation {
        scene: Some(scene), action: if desktop { "桌面操作审批" } else { "工具审批" },
        actor: "user", object: id, risk: if desktop { "desktop" } else { "outbound" },
        task: Some(task), outcome, detail: "",
    }).await?;
    tx.commit().await.map_err(db_error)
}

pub async fn close_live(conn: &mut SqliteConnection, task: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE action_confirmations SET state=CASE
        WHEN expires_at<=strftime('%Y-%m-%dT%H:%M:%fZ','now') THEN 'expired' ELSE 'cancelled' END
        WHERE kind IN ('authorization','outbound','desktop') AND state='pending' AND (?1 IS NULL OR task_id=?1)")
        .bind(task).execute(conn).await.map_err(db_error)?;
    Ok(())
}

pub async fn record_send(conn: &mut SqliteConnection, scene: &str, task: &str, label: &str) -> Result<()> {
    sqlx::query("INSERT INTO action_confirmations(kind,id,scene_id,task_id,label,state)
        VALUES('outbound',?1,?2,?1,?3,'approved')")
        .bind(task).bind(scene).bind(label).execute(conn).await.map_err(db_error)?;
    Ok(())
}


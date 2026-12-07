use serde::{Deserialize, Serialize};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{FromRow, SqlitePool};
use std::path::Path;

pub type Result<T> = std::result::Result<T, String>;

pub const ARCHIVED_LOG_RETENTION_DAYS: i64 = 90;
pub const AUDIT_RETENTION_DAYS: i64 = 180;
pub const COMMAND_SCENE: &str = "command";
const COMMAND_IDENTITY: &str = "你是命令台，负责查看场景、项目归属和派单回执。用户要求执行任务时，用 list_scene_collaboration 查找负责场景，归属不明时请用户确认。用 send_scene_dispatch 转交任务目标和验收条件，等接收场景回执。仅在用户提出派单或明确要求执行时派单。场景自己执行，命令台只负责路由，不操作项目文件、其他场景的会话或私有记忆。";

pub fn db_error(error: sqlx::Error) -> String {
    format!("本地数据库操作失败（{error}）")
}

pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub const TEMPLATES: [(&str, &str, &str, &str); 3] = [
    (
        "code",
        "项目开发",
        "在用户授权的项目内阅读和整理代码与文档。交付时说明改动、验证结果和待办。",
        "mosaic",
    ),
    (
        "docs",
        "资料整理",
        "整理选定材料，注明结论的来源，标出缺失的证据。",
        "vertical",
    ),
    (
        "review",
        "个人复盘",
        "按用户选定的维度整理事实、确认的结论与下一步。",
        "halves",
    ),
];

pub const LAYOUTS: [&str; 6] = [
    "mosaic",
    "preview-split",
    "vertical",
    "halves",
    "mirror",
    "chat-wide",
];

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GridLayout {
    rows: usize,
    columns: usize,
    panels: Vec<GridPanel>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GridPanel {
    id: String,
    row: usize,
    column: usize,
    row_span: usize,
    column_span: usize,
}

pub fn scene_panels(template: &str) -> &'static [&'static str] {
    if template == "code" {
        &["preview", "files", "session", "project", "shortcuts"]
    } else {
        &["preview", "files", "session"]
    }
}

pub fn validate_layout(template: &str, layout: &str) -> Result<String> {
    validate_layout_panels(scene_panels(template), layout)
}

fn validate_layout_panels(allowed: &[&str], layout: &str) -> Result<String> {
    if LAYOUTS.contains(&layout) {
        return Ok(layout.into());
    }
    if layout.len() > 2048 {
        return Err("场景布局超出大小限制".into());
    }
    let mut grid: GridLayout = serde_json::from_str(layout).map_err(|_| "场景布局格式无效")?;
    if !(2..=4).contains(&grid.rows) || !(2..=4).contains(&grid.columns) || grid.panels.len() != allowed.len() {
        return Err("布局需使用 2 至 4 行和列，并包含当前场景的全部面板".into());
    }
    let mut used = [[false; 4]; 4];
    grid.panels.sort_by(|a,b| a.id.cmp(&b.id));
    for (index, panel) in grid.panels.iter().enumerate() {
        if !allowed.contains(&panel.id.as_str()) || (index > 0 && grid.panels[index - 1].id == panel.id) {
            return Err("面板不属于当前场景或重复出现".into());
        }
        if !(1..=grid.rows).contains(&panel.row) || !(1..=grid.columns).contains(&panel.column)
            || !(1..=grid.rows - panel.row + 1).contains(&panel.row_span)
            || !(1..=grid.columns - panel.column + 1).contains(&panel.column_span) {
            return Err("面板位置或跨度超出场景网格".into());
        }
        for row in used.iter_mut().skip(panel.row - 1).take(panel.row_span) {
            for cell in row.iter_mut().skip(panel.column - 1).take(panel.column_span) {
                if std::mem::replace(cell, true) {
                    return Err("面板位置重叠".into());
                }
            }
        }
    }
    serde_json::to_string(&grid).map_err(|_| "无法保存场景布局".into())
}

pub fn restore_layout(template: &str, layout: &str) -> Result<String> {
    let checked = validate_layout(template, layout);
    if checked.is_ok() || !matches!(template, "docs" | "review") {
        return checked;
    }
    let legacy = validate_layout_panels(&["preview", "files", "session", "project"], layout)?;
    let mut grid: GridLayout = serde_json::from_str(&legacy).map_err(|_| "场景布局格式无效")?;
    let removed = grid.panels.remove(grid.panels.iter().position(|panel| panel.id == "project")
        .ok_or("未找到旧项目面板")?);
    for id in ["session", "preview", "files"] {
        let Some(panel) = grid.panels.iter_mut().find(|panel| panel.id == id) else { continue };
        if panel.row == removed.row && panel.row_span == removed.row_span
            && (panel.column + panel.column_span == removed.column || removed.column + removed.column_span == panel.column)
        {
            panel.column = panel.column.min(removed.column);
            panel.column_span += removed.column_span;
        } else if panel.column == removed.column && panel.column_span == removed.column_span
            && (panel.row + panel.row_span == removed.row || removed.row + removed.row_span == panel.row)
        {
            panel.row = panel.row.min(removed.row);
            panel.row_span += removed.row_span;
        } else {
            continue;
        }
        return serde_json::to_string(&grid).map_err(|_| "无法恢复场景布局".into());
    }
    TEMPLATES.iter().find(|item| item.0 == template).map(|item| item.3.into())
        .ok_or_else(|| "场景模板无效".into())
}

#[derive(Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Scene {
    pub id: String,
    pub name: String,
    pub template: String,
    pub session_id: String,
    pub identity: String,
    pub identity_rev: i64,
    pub layout: String,
    pub layout_rev: i64,
    pub previous_layout: Option<String>,
    pub root: Option<String>,
    pub preview_url: Option<String>,
    pub draft: String,
    pub handoff: String,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ListedScene {
    #[sqlx(flatten)]
    #[serde(flatten)]
    pub scene: Scene,
    pub archived: bool,
}

#[derive(Deserialize, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Turn {
    pub id: String,
    pub prompt: String,
    pub reply: String,
    pub status: String,
    pub error: Option<String>,
    pub activity: String,
    pub created_at: String,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Memory {
    pub id: String,
    pub scene_id: Option<String>,
    pub scope: String,
    pub title: String,
    pub body: String,
    pub revision: i64,
    pub enabled: bool,
    #[sqlx(default)]
    pub source: Option<String>,
    #[sqlx(default)]
    pub project_name: Option<String>,
    #[sqlx(default)]
    pub review_date: Option<String>,
    #[sqlx(default)]
    pub last_recalled_at: Option<String>,
    #[sqlx(default)]
    pub editable: bool,
    #[sqlx(default)]
    pub archived: bool,
    #[sqlx(default)]
    pub conflicting: bool,
    #[sqlx(skip)]
    pub conflict_ids: Vec<String>,
    #[sqlx(skip)]
    pub similar_ids: Vec<String>,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Candidate {
    pub id: String,
    pub scene_id: String,
    pub memory_id: String,
    pub base_rev: i64,
    pub before: String,
    pub body: String,
    pub state: String,
    pub source: Option<String>,
    pub report: Option<String>,
    #[sqlx(default)]
    pub kind: Option<String>,
    #[sqlx(default)]
    pub conditions: Option<String>,
    #[sqlx(default)]
    pub benefit: Option<String>,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Audit {
    pub scene_id: Option<String>,
    pub action: String,
    pub detail: String,
    pub created_at: String,
    pub actor: Option<String>,
    pub object_id: Option<String>,
    pub risk: Option<String>,
    pub task_id: Option<String>,
    pub outcome: Option<String>,
}

#[derive(Deserialize, Serialize, FromRow, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Patch {
    pub root: String,
    pub id: String,
    pub scene_id: String,
    pub task_id: String,
    pub path: String,
    pub baseline: String,
    pub before: String,
    pub body: String,
    pub state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewScene {
    pub id: String,
    pub name: String,
    pub template: String,
    pub identity: String,
    pub root: Option<String>,
    pub layout: Option<String>,
}

pub async fn open(path: &Path) -> Result<SqlitePool> {
    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .foreign_keys(true)
                .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal),
        )
        .await
        .map_err(db_error)?;
    const SCHEMA_VERSION: i64 = 26;
    let mut migration = pool.begin().await.map_err(db_error)?;
    let version: i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&mut *migration).await.map_err(db_error)?;
    if version > SCHEMA_VERSION {
        return Err("此数据库由更高版本的工作台创建".into());
    }
    if version < SCHEMA_VERSION {
        sqlx::raw_sql(include_str!("../migrations/001.sql"))
            .execute(&mut *migration).await.map_err(db_error)?;
        let columns: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info('audit')")
            .fetch_all(&mut *migration).await.map_err(db_error)?;
        for column in ["actor", "object_id", "risk", "task_id", "outcome"] {
            if !columns.iter().any(|name| name == column) {
                sqlx::query(&format!("ALTER TABLE audit ADD COLUMN {column} TEXT"))
                    .execute(&mut *migration).await.map_err(db_error)?;
            }
        }
        let preset_column: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversation_preferences') WHERE name='agent_preset')")
            .fetch_one(&mut *migration).await.map_err(db_error)?;
        if !preset_column {
            sqlx::query("ALTER TABLE conversation_preferences ADD COLUMN agent_preset TEXT NOT NULL DEFAULT 'standard'")
                .execute(&mut *migration).await.map_err(db_error)?;
        }
        let layouts: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
            "SELECT id,template,layout,previous_layout FROM scenes WHERE template IN ('docs','review')
             AND (layout LIKE '{%' OR previous_layout LIKE '{%')",
        ).fetch_all(&mut *migration).await.map_err(db_error)?;
        for (id, template, layout, previous) in layouts {
            let repaired = restore_layout(&template, &layout).unwrap_or_else(|_| layout.clone());
            let repaired_previous = previous.as_deref().map(|value|
                restore_layout(&template, value).unwrap_or_else(|_| value.to_owned()));
            if (repaired.as_str(), &repaired_previous) != (layout.as_str(), &previous) {
                sqlx::query("UPDATE scenes SET layout=?,previous_layout=?,layout_rev=layout_rev+1 WHERE id=?")
                    .bind(repaired).bind(repaired_previous).bind(id)
                    .execute(&mut *migration).await.map_err(db_error)?;
            }
        }
        sqlx::query(&format!("PRAGMA user_version={SCHEMA_VERSION}")).execute(&mut *migration).await.map_err(db_error)?;
    }
    migration.commit().await.map_err(db_error)?;
    sqlx::query("INSERT OR IGNORE INTO scene_handoffs(scene_id,revision,session_id,body)
        SELECT id,1,session_id,handoff FROM scenes WHERE handoff<>''")
        .execute(&pool).await.map_err(db_error)?;
    let mut recovery = pool.begin().await.map_err(db_error)?;
    sqlx::query("UPDATE patches SET state='expired' WHERE state='pending'
        AND EXISTS(SELECT 1 FROM turns t WHERE t.id=patches.task_id AND t.status='running')")
        .execute(&mut *recovery).await.map_err(db_error)?;
    sqlx::query("WITH streamed AS MATERIALIZED (
        SELECT t.id,(SELECT group_concat(text,'') FROM (
            SELECT text FROM task_stream_events WHERE task_id=t.id AND kind='delta' ORDER BY sequence
        )) AS reply FROM turns t WHERE t.status='running'
    )
    UPDATE turns SET status='interrupted',reply=CASE
        WHEN length(CAST(streamed.reply AS BLOB))>length(CAST(turns.reply AS BLOB))
        THEN streamed.reply ELSE turns.reply END FROM streamed WHERE turns.id=streamed.id")
        .execute(&mut *recovery).await.map_err(db_error)?;
    sqlx::query("UPDATE turns SET status='queued' WHERE status='steering'")
        .execute(&mut *recovery).await.map_err(db_error)?;
    sqlx::query("UPDATE patches SET state='verify' WHERE state='applying'")
        .execute(&mut *recovery).await.map_err(db_error)?;
    sqlx::query("UPDATE patches SET state='restore-verify' WHERE state='restoring'")
        .execute(&mut *recovery).await.map_err(db_error)?;
    crate::task_records::recover_steps(&mut recovery, None).await?;
    let interrupted_dispatches: Vec<String> = sqlx::query_scalar("SELECT t.id FROM turns t
        JOIN dispatch_runs r ON r.turn_id=t.id JOIN dispatches d ON d.id=r.dispatch_id
        WHERE t.status='interrupted' AND d.status='pending'
        AND NOT EXISTS(SELECT 1 FROM dispatch_runs r2 JOIN turns other ON other.id=r2.turn_id
            WHERE r2.dispatch_id=d.id AND other.status IN ('queued','running','steering')) ORDER BY t.rowid DESC")
        .fetch_all(&mut *recovery).await.map_err(db_error)?;
    for task in interrupted_dispatches {
        crate::task_records::record_dispatch_outcome(&mut recovery, &task).await?;
    }
    crate::confirmations::close_live(&mut recovery, None).await?;
    sqlx::query("DELETE FROM audit WHERE julianday(created_at)<julianday('now')-?")
        .bind(AUDIT_RETENTION_DAYS).execute(&mut *recovery).await.map_err(db_error)?;
    expire_archived_logs(&mut recovery).await?;
    recovery.commit().await.map_err(db_error)?;
    if !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM scenes)
        OR EXISTS(SELECT 1 FROM scene_initialization)")
        .fetch_one(&pool)
        .await
        .map_err(db_error)?
    {
        for (template, name, identity, _) in TEMPLATES {
            create(
                &pool,
                NewScene {
                    id: template.into(),
                    name: name.into(),
                    template: template.into(),
                    identity: identity.into(),
                    root: None,
                    layout: None,
                },
            )
            .await?;
        }
    }
    sqlx::query("INSERT OR IGNORE INTO scene_initialization(id) VALUES(1)")
        .execute(&pool).await.map_err(db_error)?;
    Ok(pool)
}

async fn expire_archived_logs(conn: &mut sqlx::SqliteConnection) -> Result<()> {
    let expired: Vec<String> = sqlx::query_scalar(
        "SELECT s.id FROM sessions s
         WHERE s.archived=1 AND NOT EXISTS(SELECT 1 FROM scenes WHERE session_id=s.id)
         AND EXISTS(SELECT 1 FROM turns WHERE session_id=s.id)
         AND NOT EXISTS(SELECT 1 FROM scene_handoffs h JOIN scenes c ON c.id=h.scene_id
             WHERE h.session_id=s.id AND c.handoff<>'' AND
             h.revision=(SELECT max(revision) FROM scene_handoffs WHERE scene_id=h.scene_id))
         AND NOT EXISTS(SELECT 1 FROM conversation_feedback f WHERE f.session_id=s.id
             AND julianday(f.created_at)>=julianday('now')-?1)
         AND NOT EXISTS(SELECT 1 FROM turns t WHERE t.session_id=s.id AND (
             t.status IN ('running','queued','steering')
             OR julianday(t.created_at) IS NULL OR julianday(t.created_at)>=julianday('now')-?1
             OR EXISTS(SELECT 1 FROM artifacts WHERE task_id=t.id)
             OR EXISTS(SELECT 1 FROM deliveries WHERE task_id=t.id)
             OR EXISTS(SELECT 1 FROM patches WHERE task_id=t.id)
             OR EXISTS(SELECT 1 FROM task_memory_revisions WHERE turn_id=t.id)
             OR EXISTS(SELECT 1 FROM candidate_context WHERE task_id=t.id)
             OR EXISTS(SELECT 1 FROM memory_metadata WHERE instr(source,t.id)>0)
             OR EXISTS(SELECT 1 FROM scenes c WHERE c.id=s.scene_id AND
                 (instr(c.handoff,t.id)>0 OR instr(c.handoff,s.id)>0))
         ))")
        .bind(ARCHIVED_LOG_RETENTION_DAYS).fetch_all(&mut *conn).await.map_err(db_error)?;
    for session in expired {
        if uuid::Uuid::parse_str(&session).is_err() {
            continue;
        }
        for statement in [
            "DELETE FROM turns WHERE session_id=?",
            "DELETE FROM conversation_feedback WHERE session_id=?",
            "DELETE FROM conversation_preferences WHERE session_id=?",
            "DELETE FROM sessions WHERE id=?",
        ] {
            sqlx::query(statement).bind(&session).execute(&mut *conn).await.map_err(db_error)?;
        }
        sqlx::query("INSERT OR IGNORE INTO scene_cleanup(path) VALUES(?)")
            .bind(format!("dsh/sessions/_no-cwd/{session}")).execute(&mut *conn).await.map_err(db_error)?;
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn schema_migration_preserves_older_data_and_leaves_future_versions_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("version.sqlite");
    let pool = open(&path).await.unwrap();
    let initial = scene(&pool,"code").await.unwrap();
    sqlx::query("PRAGMA user_version=1").execute(&pool).await.unwrap();
    pool.close().await;
    let migrated = open(&path).await.unwrap();
    assert_eq!(scene(&migrated,"code").await.unwrap().session_id,initial.session_id);
    sqlx::query("PRAGMA user_version=99").execute(&migrated).await.unwrap();
    migrated.close().await;
    assert!(open(&path).await.err().unwrap().contains("更高版本"));
    let db = SqlitePoolOptions::new().connect_with(SqliteConnectOptions::new().filename(path)).await.unwrap();
    let version:i64 = sqlx::query_scalar("PRAGMA user_version").fetch_one(&db).await.unwrap();
    assert_eq!(version,99);
}

#[cfg(test)]
#[tokio::test]
async fn archived_log_retention_preserves_current_sessions_and_evidence() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("retention.sqlite");
    let pool = open(&path).await.unwrap();
    let current = scene(&pool, "code").await.unwrap().session_id;
    let expired = id();
    let with_evidence = id();
    for session in [&expired, &with_evidence] {
        sqlx::query("INSERT INTO sessions(id,scene_id,archived) VALUES(?,'code',1)")
            .bind(session).execute(&pool).await.unwrap();
    }
    for (turn, session) in [("expired",&expired),("evidence",&with_evidence),("current",&current)] {
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status,created_at)
            VALUES(?,'code',?,'fixture',1,'completed','2000-01-01T00:00:00Z')")
            .bind(turn).bind(session).execute(&pool).await.unwrap();
    }
    sqlx::query("INSERT INTO artifacts(id,task_id,scene_id,name,body,digest)
        VALUES('artifact','evidence','code','name','body','digest')").execute(&pool).await.unwrap();
    pool.close().await;
    let pool = open(&path).await.unwrap();
    let retained: Vec<String> = sqlx::query_scalar("SELECT id FROM turns ORDER BY id").fetch_all(&pool).await.unwrap();
    assert_eq!(retained, ["current","evidence"]);
    let cleanup: String = sqlx::query_scalar("SELECT path FROM scene_cleanup").fetch_one(&pool).await.unwrap();
    assert_eq!(cleanup, format!("dsh/sessions/_no-cwd/{expired}"));
}

pub async fn create(pool: &SqlitePool, draft: NewScene) -> Result<Scene> {
    let template = TEMPLATES
        .iter()
        .find(|t| t.0 == draft.template)
        .ok_or("未知场景模板")?;
    let name = draft.name.trim();
    let identity = draft.identity.trim();
    let layout = validate_layout(template.0, draft.layout.as_deref().unwrap_or(template.3))?;
    if name.is_empty() || name.chars().count() > 60 || identity.len() > 12000 {
        return Err("请填写场景名称，身份卡正文须小于 12 KB".into());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let session_id = id();
    let identity = if identity.is_empty() {
        template.2
    } else {
        identity
    };
    let result = sqlx::query("INSERT INTO scenes(id,name,template,session_id,identity,layout,root)
        VALUES(?,?,?,?,?,?,?) ON CONFLICT(id) DO NOTHING")
        .bind(&draft.id).bind(name).bind(template.0).bind(&session_id).bind(identity).bind(layout).bind(&draft.root)
        .execute(&mut *tx).await.map_err(db_error)?;
    if result.rows_affected() == 1 {
        sqlx::query("INSERT INTO sessions(id,scene_id) VALUES(?,?)")
            .bind(session_id)
            .bind(&draft.id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if let Some(root) = &draft.root {
            register_project(&mut tx, &draft.id, root).await?;
        }
    }
    tx.commit().await.map_err(db_error)?;
    scene(pool, &draft.id).await
}

pub async fn ensure_command_scene(pool: &SqlitePool) -> Result<()> {
    let session_id = id();
    let mut tx = pool.begin().await.map_err(db_error)?;
    let inserted = sqlx::query("INSERT INTO scenes(id,name,template,session_id,identity,layout)
        VALUES(?,'命令台','docs',?,?,'preview-split') ON CONFLICT(id) DO NOTHING")
        .bind(COMMAND_SCENE).bind(&session_id).bind(COMMAND_IDENTITY)
        .execute(&mut *tx).await.map_err(db_error)?;
    if inserted.rows_affected() == 1 {
        sqlx::query("INSERT INTO sessions(id,scene_id) VALUES(?,?)")
            .bind(&session_id).bind(COMMAND_SCENE).execute(&mut *tx).await.map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct CommandProject {
    id: String,
    scene_id: String,
    name: String,
}

pub async fn command_projects(pool: &SqlitePool) -> Result<Vec<CommandProject>> {
    sqlx::query_as("SELECT p.id,p.scene_id,p.name FROM projects p
        LEFT JOIN scene_lifecycle l ON l.scene_id=p.scene_id
        WHERE p.scene_id<>? AND p.archived=0 AND coalesce(l.archived,0)=0
        AND NOT EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=p.id)
        ORDER BY p.name,p.id")
        .bind(COMMAND_SCENE).fetch_all(pool).await.map_err(db_error)
}

pub async fn register_project(conn: &mut sqlx::SqliteConnection, scene_id: &str, root: &str) -> Result<()> {
    let name = Path::new(root).file_name().and_then(|value| value.to_str()).unwrap_or(root);
    sqlx::query("INSERT INTO projects(id,scene_id,name,root) VALUES(?,?,?,?)
        ON CONFLICT(scene_id,root) DO UPDATE SET archived=0")
        .bind(id()).bind(scene_id).bind(name).bind(root)
        .execute(conn).await.map_err(db_error)?;
    Ok(())
}

pub async fn authorized_project<'a>(
    executor: impl sqlx::SqliteExecutor<'a>, scene_id: &str, root: &str,
) -> Result<Option<String>> {
    sqlx::query_scalar("SELECT id FROM projects p WHERE p.scene_id=? AND p.root=? AND p.archived=0
        AND NOT EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=p.id)")
        .bind(scene_id).bind(root).fetch_optional(executor).await.map_err(db_error)
}

pub async fn task_project_available<'a>(
    executor: impl sqlx::SqliteExecutor<'a>, task: &str, scene: &Scene,
) -> Result<bool> {
    sqlx::query_scalar("SELECT NOT EXISTS(
        SELECT 1 FROM task_project_scopes WHERE task_id=?1 AND (revoked=1 OR root IS NOT ?2)
    ) AND (?2 IS NULL OR EXISTS (
        SELECT 1 FROM projects p WHERE p.scene_id=?3 AND p.root=?2 AND p.archived=0
        AND NOT EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=p.id)
    ))")
        .bind(task).bind(&scene.root).bind(&scene.id).fetch_one(executor).await.map_err(db_error)
}

pub async fn scene(pool: &SqlitePool, scene_id: &str) -> Result<Scene> {
    sqlx::query_as("SELECT * FROM scenes WHERE id=?")
        .bind(scene_id)
        .fetch_optional(pool)
        .await
        .map_err(db_error)?
        .ok_or_else(|| "场景已不可用".into())
}

pub async fn list_scenes(pool: &SqlitePool) -> Result<Vec<ListedScene>> {
    sqlx::query_as("SELECT s.*, coalesce(l.archived,0) AS archived
        FROM scenes s LEFT JOIN scene_lifecycle l ON l.scene_id=s.id
        ORDER BY archived, coalesce(l.position,s.rowid), s.rowid")
        .fetch_all(pool).await.map_err(db_error)
}

pub async fn scene_is_archived(pool: &SqlitePool, scene_id: &str) -> Result<bool> {
    sqlx::query_scalar("SELECT coalesce(l.archived,0)
        FROM scenes s LEFT JOIN scene_lifecycle l ON l.scene_id=s.id WHERE s.id=?")
        .bind(scene_id).fetch_optional(pool).await.map_err(db_error)?.ok_or_else(|| "场景已不可用".into())
}

pub async fn reorder_scene(pool: &SqlitePool, scene_id: &str, target_id: &str) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    let positions: Vec<(String, bool)> = sqlx::query_as(
        "SELECT s.id,coalesce(l.archived,0) FROM scenes s
         LEFT JOIN scene_lifecycle l ON l.scene_id=s.id WHERE s.id<>?
         ORDER BY coalesce(l.position,s.rowid),s.rowid")
        .bind(COMMAND_SCENE).fetch_all(&mut *tx).await.map_err(db_error)?;
    let mut active: Vec<_> = positions.iter().filter(|(_, archived)| !archived).map(|(id, _)| id).collect();
    let from = active.iter().position(|id| id.as_str() == scene_id)
        .ok_or("当前场景不可排序")?;
    let to = active.iter().position(|id| id.as_str() == target_id)
        .ok_or("目标场景不可排序")?;
    if from == to {
        return Ok(());
    }
    let moved = active.remove(from);
    active.insert(to, moved);
    let mut active = active.into_iter();
    let ordered = positions.iter().map(|(id, archived)| if *archived { id } else { active.next().unwrap_or(id) });
    for (index, id) in ordered.enumerate() {
        sqlx::query("INSERT INTO scene_lifecycle(scene_id,position) VALUES(?,?)
            ON CONFLICT(scene_id) DO UPDATE SET position=excluded.position")
            .bind(id).bind(index as i64 + 1).execute(&mut *tx).await.map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)
}

pub async fn archive_scene(pool: &SqlitePool, scene_id: &str, archived: bool) -> Result<()> {
    if scene_id == COMMAND_SCENE {
        return Err("命令台是内置场景".into());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let changed = sqlx::query("INSERT INTO scene_lifecycle(scene_id,position,archived)
        SELECT id,rowid,? FROM scenes WHERE id=?
        AND (?=0 OR NOT EXISTS (
            SELECT 1 FROM turns WHERE scene_id=scenes.id AND status IN ('running','queued','steering')
            UNION ALL SELECT 1 FROM patches WHERE scene_id=scenes.id AND state IN ('pending','applying','verify','restoring','restore-verify')
        ))
        ON CONFLICT(scene_id) DO UPDATE SET archived=excluded.archived")
        .bind(archived).bind(scene_id).bind(archived)
        .execute(&mut *tx).await.map_err(db_error)?;
    if changed.rows_affected() == 0 {
        return Err("场景已不可用，或仍有任务或文件修改待处理".into());
    }
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,?,'')")
        .bind(scene_id).bind(if archived {"归档场景"} else {"还原场景"})
        .execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

pub async fn delete_scene(pool: &SqlitePool, scene_id: &str) -> Result<()> {
    if uuid::Uuid::parse_str(scene_id).is_err() && !TEMPLATES.iter().any(|entry| entry.0 == scene_id) {
        return Err("场景标识无效".into());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let archived: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM scene_lifecycle WHERE scene_id=? AND archived=1)")
        .bind(scene_id).fetch_one(&mut *tx).await.map_err(db_error)?;
    if !archived {
        return Err("请先归档此场景".into());
    }
    let sessions: Vec<String> = sqlx::query_scalar("SELECT id FROM sessions WHERE scene_id=?")
        .bind(scene_id).fetch_all(&mut *tx).await.map_err(db_error)?;
    for session in sessions {
        uuid::Uuid::parse_str(&session).map_err(|_| "会话标识无效")?;
        sqlx::query("INSERT OR IGNORE INTO scene_cleanup(path) VALUES(?)")
            .bind(format!("dsh/sessions/_no-cwd/{session}")).execute(&mut *tx).await.map_err(db_error)?;
    }
    let memories: Vec<String> = sqlx::query_scalar("SELECT id FROM memories WHERE scene_id=?")
        .bind(scene_id).fetch_all(&mut *tx).await.map_err(db_error)?;
    for memory in memories {
        uuid::Uuid::parse_str(&memory).map_err(|_| "记忆标识无效")?;
        sqlx::query("INSERT OR IGNORE INTO scene_cleanup(path) VALUES(?)")
            .bind(format!("memories/{memory}")).execute(&mut *tx).await.map_err(db_error)?;
    }
    sqlx::query("INSERT OR IGNORE INTO scene_cleanup(path) VALUES(?)")
        .bind(format!("scenes/{scene_id}")).execute(&mut *tx).await.map_err(db_error)?;
    for statement in [
        "DELETE FROM skill_candidates WHERE owner=? OR skill_id IN (SELECT id FROM managed_skills WHERE scene_id=?1)",
        "DELETE FROM skill_revisions WHERE skill_id IN (SELECT id FROM managed_skills WHERE scene_id=?)",
        "DELETE FROM managed_skills WHERE scene_id=?",
        "DELETE FROM model_replays WHERE scene_id=?",
        "DELETE FROM evolution_settings WHERE scene_id=?",
        "DELETE FROM candidates WHERE scene_id=?",
        "DELETE FROM candidate_evidence WHERE task_id IN (SELECT task_id FROM deliveries WHERE scene_id=?)",
        "DELETE FROM deliveries WHERE scene_id=?",
        "DELETE FROM memories WHERE scene_id=?",
        "DELETE FROM patches WHERE scene_id=?",
        "DELETE FROM artifacts WHERE scene_id=?",
        "DELETE FROM conversation_feedback WHERE session_id IN (SELECT id FROM sessions WHERE scene_id=?)",
        "DELETE FROM conversation_preferences WHERE session_id IN (SELECT id FROM sessions WHERE scene_id=?)",
        "DELETE FROM turns WHERE scene_id=?",
        "DELETE FROM sessions WHERE scene_id=?",
        "DELETE FROM projects WHERE scene_id=?",
        "DELETE FROM dispatches WHERE sender=? OR receiver=?1",
        "UPDATE audit SET scene_id=NULL WHERE scene_id=?",
        "DELETE FROM scenes WHERE id=?",
    ] {
        sqlx::query(statement).bind(scene_id).execute(&mut *tx).await.map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)
}

#[cfg(test)]
#[tokio::test]
async fn scene_lifecycle_preserves_bindings() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("scenes.sqlite");
    let pool = open(&path).await.unwrap();
    let original = scene(&pool, "code").await.unwrap();
    reorder_scene(&pool, "docs", "code").await.unwrap();
    assert_eq!(list_scenes(&pool).await.unwrap()[0].scene.id, "docs");
    archive_scene(&pool, "code", true).await.unwrap();
    assert!(scene_is_archived(&pool, "code").await.unwrap());
    assert!(reorder_scene(&pool, "code", "docs").await.is_err());
    assert!(reorder_scene(&pool, "docs", "code").await.is_err());
    assert!(reorder_scene(&pool, "docs", COMMAND_SCENE).await.is_err());
    pool.close().await;
    let pool = open(&path).await.unwrap();
    assert_eq!(list_scenes(&pool).await.unwrap()[0].scene.id, "docs");
    assert!(scene_is_archived(&pool, "code").await.unwrap());
    archive_scene(&pool, "code", false).await.unwrap();
    assert!(!scene_is_archived(&pool, "code").await.unwrap());
    assert_eq!(scene(&pool, "code").await.unwrap().session_id, original.session_id);
}

#[cfg(test)]
#[tokio::test]
async fn deleting_an_archived_scene_clears_owned_data_and_preserves_project_files() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let original = project.path().join("notes.md");
    std::fs::write(&original, "项目原件").unwrap();
    let path = data.path().join("scenes.sqlite");
    let pool = open(&path).await.unwrap();
    let scene_id = id();
    let item = create(&pool, NewScene {
        id: scene_id.clone(), name: "待删除场景".into(), template: "code".into(),
        identity: "职责".into(), root: Some(project.path().to_string_lossy().into_owned()),
        layout: Some("preview-split".into()),
    }).await.unwrap();
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,status,identity_rev)
        VALUES('delete-test',?,?,'历史','completed',1)")
        .bind(&scene_id).bind(&item.session_id).execute(&pool).await.unwrap();
    let runtime = data.path().join("dsh/sessions/_no-cwd").join(&item.session_id);
    std::fs::create_dir_all(&runtime).unwrap();
    std::fs::write(runtime.join("fixture.jsonl"), "historical session").unwrap();
    assert!(delete_scene(&pool, &scene_id).await.is_err());
    archive_scene(&pool, &scene_id, true).await.unwrap();
    delete_scene(&pool, &scene_id).await.unwrap();
    assert!(scene(&pool, &scene_id).await.is_err());
    assert!(crate::workspace::finish_scene_cleanup(&pool, data.path()).await.unwrap());
    assert!(!runtime.exists());
    assert_eq!(std::fs::read_to_string(original).unwrap(), "项目原件");
    for template in ["code", "docs", "review"] {
        archive_scene(&pool, template, true).await.unwrap();
        delete_scene(&pool, template).await.unwrap();
    }
    pool.close().await;
    assert!(list_scenes(&open(&path).await.unwrap()).await.unwrap().is_empty());
}

pub async fn update_scene_context(
    pool: &SqlitePool, current: &Scene, identity: Option<&str>, handoff: Option<&str>,
) -> Result<i64> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let identity = identity.unwrap_or(&current.identity);
    let handoff = handoff.unwrap_or(&current.handoff);
    let revision: i64 = sqlx::query_scalar(
        "UPDATE scenes SET identity_rev=identity_rev+(identity<>?),identity=?,handoff=?
         WHERE id=? AND session_id=? AND identity_rev=? AND handoff=? RETURNING identity_rev",
    ).bind(identity).bind(identity).bind(handoff).bind(&current.id).bind(&current.session_id)
        .bind(current.identity_rev).bind(&current.handoff)
        .fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or("场景身份或交接已变化，请重试")?;
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,'会话更新身份与交接',?)")
        .bind(&current.id).bind(format!("身份卡 v{revision}")).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(revision)
}

pub async fn set_layout(
    pool: &SqlitePool,
    scene_id: &str,
    session_id: &str,
    revision: i64,
    next: &str,
) -> Result<Scene> {
    let current = scene(pool, scene_id).await?;
    if current.session_id != session_id || current.layout_rev != revision {
        return Err("场景会话或布局已变化，请重试".into());
    }
    let undo = next == "undo";
    let next = if undo {
        current
            .previous_layout
            .as_deref()
            .ok_or("没有可撤销的布局")?
    } else {
        next
    };
    let next = validate_layout(&current.template, next)?;
    if next == current.layout {
        return Ok(current);
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let updated = sqlx::query_as("UPDATE scenes SET previous_layout=CASE WHEN ? THEN NULL ELSE layout END,layout=?,layout_rev=layout_rev+1
        WHERE id=? AND session_id=? AND layout_rev=? RETURNING *")
        .bind(undo).bind(&next).bind(scene_id).bind(session_id).bind(revision)
        .fetch_optional(&mut *tx).await.map_err(db_error)?
        .ok_or("场景会话或布局已变化，请重试")?;
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,'布局更新',?)")
        .bind(scene_id).bind(next).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(updated)
}

pub async fn audit(
    pool: &SqlitePool,
    scene_id: Option<&str>,
    action: &str,
    detail: &str,
) -> Result<()> {
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,?,?)")
        .bind(scene_id)
        .bind(action)
        .bind(detail)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}

pub struct AuditOperation<'a> {
    pub scene: Option<&'a str>,
    pub action: &'a str,
    pub actor: &'a str,
    pub object: &'a str,
    pub risk: &'a str,
    pub task: Option<&'a str>,
    pub outcome: &'a str,
    pub detail: &'a str,
}

pub async fn audit_operation<'a>(
    executor: impl sqlx::SqliteExecutor<'a>, entry: AuditOperation<'_>,
) -> Result<()> {
    sqlx::query("INSERT INTO audit(scene_id,action,actor,object_id,risk,task_id,outcome,detail)
        VALUES(?,?,?,?,?,?,?,?)")
        .bind(entry.scene).bind(entry.action).bind(entry.actor).bind(entry.object)
        .bind(entry.risk).bind(entry.task).bind(entry.outcome).bind(entry.detail)
        .execute(executor).await.map_err(db_error)?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn layout_changes_are_scoped_and_leave_scene_content_intact() {
    let directory = tempfile::tempdir().unwrap();
    let pool = open(&directory.path().join("layout.sqlite")).await.unwrap();
    let initial = scene(&pool, "code").await.unwrap();
    let other = scene(&pool, "docs").await.unwrap();
    sqlx::query("UPDATE scenes SET draft='保留草稿',handoff='保留交接' WHERE id=?")
        .bind(&initial.id).execute(&pool).await.unwrap();
    let initial = scene(&pool, &initial.id).await.unwrap();
    assert!(set_layout(&pool, &initial.id, &other.session_id, initial.layout_rev, "preview-split").await.is_err());
    assert!(set_layout(&pool, &initial.id, &initial.session_id, initial.layout_rev, "arbitrary-layout").await.is_err());

    let changed = set_layout(&pool, &initial.id, &initial.session_id, initial.layout_rev, "preview-split").await.unwrap();
    let mut expected = serde_json::to_value(&initial).unwrap();
    expected["layout"] = serde_json::json!("preview-split");
    expected["layoutRev"] = serde_json::json!(initial.layout_rev + 1);
    expected["previousLayout"] = serde_json::json!(initial.layout);
    assert_eq!(serde_json::to_value(&changed).unwrap(), expected);
    assert!(set_layout(&pool, &initial.id, &initial.session_id, initial.layout_rev, "mirror").await.is_err());
    let same = set_layout(&pool, &changed.id, &changed.session_id, changed.layout_rev, &changed.layout).await.unwrap();
    assert_eq!(same.layout_rev, changed.layout_rev);
    let undone = set_layout(&pool, &same.id, &same.session_id, same.layout_rev, "undo").await.unwrap();
    assert_eq!(undone.layout, initial.layout);
    assert_eq!(scene(&pool, &other.id).await.unwrap().layout, other.layout);
}

#[cfg(test)]
#[tokio::test]
async fn non_project_scene_layouts_migrate_and_still_support_undo() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("older-layout.sqlite");
    let pool = open(&path).await.unwrap();
    let legacy = serde_json::json!({
        "rows":2, "columns":2, "panels":[
            {"id":"preview","row":1,"column":1,"rowSpan":1,"columnSpan":1},
            {"id":"files","row":1,"column":2,"rowSpan":1,"columnSpan":1},
            {"id":"project","row":2,"column":1,"rowSpan":1,"columnSpan":1},
            {"id":"session","row":2,"column":2,"rowSpan":1,"columnSpan":1}
        ]
    }).to_string();
    assert!(validate_layout("review", &legacy).is_err());
    sqlx::query("UPDATE scenes SET layout=?1,previous_layout=?1 WHERE id='review'")
        .bind(&legacy).execute(&pool).await.unwrap();
    sqlx::query("PRAGMA user_version=25").execute(&pool).await.unwrap();
    pool.close().await;

    let pool = open(&path).await.unwrap();
    let migrated = scene(&pool, "review").await.unwrap();
    let grid = serde_json::from_str::<GridLayout>(&migrated.layout).unwrap();
    assert_eq!(grid.panels.len(), 3);
    let session = grid.panels.iter().find(|panel| panel.id == "session").unwrap();
    assert_eq!((session.column, session.column_span), (1, 2));
    assert_eq!(migrated.previous_layout.as_deref(), Some(migrated.layout.as_str()));
    let changed = set_layout(&pool, &migrated.id, &migrated.session_id, migrated.layout_rev, "vertical").await.unwrap();
    let undone = set_layout(&pool, &changed.id, &changed.session_id, changed.layout_rev, "undo").await.unwrap();
    assert_eq!(undone.layout, migrated.layout);
}

#[cfg(test)]
#[tokio::test]
async fn custom_scene_layout_validates_all_panels_and_survives_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("custom-layout.sqlite");
    let pool = open(&path).await.unwrap();
    let initial = scene(&pool, "code").await.unwrap();
    let layout = serde_json::json!({
        "rows":3, "columns":4, "panels":[
            {"id":"files","row":1,"column":1,"rowSpan":1,"columnSpan":1},
            {"id":"preview","row":1,"column":2,"rowSpan":1,"columnSpan":3},
            {"id":"session","row":2,"column":1,"rowSpan":1,"columnSpan":4},
            {"id":"project","row":3,"column":1,"rowSpan":1,"columnSpan":2},
            {"id":"shortcuts","row":3,"column":3,"rowSpan":1,"columnSpan":2}
        ]
    });
    for (index, field, value) in [
        (1, "column", serde_json::json!(1)),
        (2, "rowSpan", serde_json::json!(3)),
        (0, "id", serde_json::json!("foreign")),
    ] {
        let mut invalid = layout.clone();
        invalid["panels"][index][field] = value;
        assert!(set_layout(&pool, &initial.id, &initial.session_id, initial.layout_rev, &invalid.to_string()).await.is_err());
    }
    let updated = set_layout(&pool, &initial.id, &initial.session_id, initial.layout_rev, &layout.to_string()).await.unwrap();
    assert_eq!(updated.session_id, initial.session_id);
    assert_eq!(updated.identity, initial.identity);
    assert!(set_layout(&pool, &initial.id, &initial.session_id, initial.layout_rev, "undo").await.is_err());
    pool.close().await;
    let pool = open(&path).await.unwrap();
    assert_eq!(scene(&pool, &initial.id).await.unwrap().layout, updated.layout);
    let undone = set_layout(&pool, &initial.id, &initial.session_id, updated.layout_rev, "undo").await.unwrap();
    assert_eq!(undone.layout, initial.layout);
}

pub async fn memories(pool: &SqlitePool, scene_id: &str) -> Result<Vec<Memory>> {
    sqlx::query_as(
        "SELECT m.*, d.source, p.name AS project_name, d.review_date, d.last_recalled_at, coalesce(d.archived,0) AS archived,
         (m.scene_id=?1 OR (m.scene_id IS NULL AND (d.owner_scene_id IS NULL OR d.owner_scene_id=?1))) AS editable
         FROM memories m LEFT JOIN memory_metadata d ON d.memory_id=m.id
         LEFT JOIN projects p ON p.id=d.project_id
         WHERE m.scene_id=?1 OR (m.scene_id IS NULL AND
            (d.owner_scene_id IS NULL OR d.owner_scene_id=?1 OR EXISTS (
                SELECT 1 FROM memory_grants g WHERE g.memory_id=m.id AND g.scene_id=?1)))
         ORDER BY m.rowid DESC",
    )
    .bind(scene_id)
    .fetch_all(pool)
    .await
    .map_err(db_error)
}

pub async fn eligible_memories(pool: &SqlitePool, scene_id: &str, root: Option<&str>) -> Result<Vec<Memory>> {
    sqlx::query_as(
        "SELECT m.*, d.source, p.name AS project_name FROM memories m
         LEFT JOIN memory_metadata d ON d.memory_id=m.id
         LEFT JOIN projects p ON p.id=d.project_id
         WHERE m.enabled=1 AND coalesce(d.archived,0)=0 AND (d.review_date IS NULL OR d.review_date >= date('now','localtime'))
         AND (
            (m.scope='private' AND m.scene_id=?1)
            OR (m.scope='project' AND m.scene_id=?1 AND p.scene_id=?1 AND p.archived=0 AND p.root=?2
                AND NOT EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=p.id))
            OR (m.scope='shared' AND EXISTS (SELECT 1 FROM memory_grants g WHERE g.memory_id=m.id AND g.scene_id=?1))
         )
         ORDER BY m.rowid DESC")
        .bind(scene_id).bind(root).fetch_all(pool).await.map_err(db_error)
}

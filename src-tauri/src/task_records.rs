#[cfg(test)]
#[tokio::test]
async fn retry_scope_and_checkpoint_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tasks.sqlite");
    let pool = crate::store::open(&path).await.unwrap();
    let scene = crate::store::scene(&pool, "code").await.unwrap();
    let other = crate::store::scene(&pool, "docs").await.unwrap();
    for id in ["original", "child", "duplicate", "foreign"] {
        let owner = if id == "foreign" { &other } else { &scene };
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,status,identity_rev,reply)
            VALUES(?,?,?,'QA',?,1,'部分回复😀')")
            .bind(id).bind(&owner.id).bind(&owner.session_id)
            .bind(if id == "original" { "interrupted" } else { "running" })
            .execute(&pool).await.unwrap();
    }
    let mut tx = pool.begin().await.unwrap();
    assert!(super::task_records::register_attempt(&mut tx, "foreign", Some("original")).await.is_err());
    super::task_records::register_attempt(&mut tx, "child", Some("original")).await.unwrap();
    assert!(super::task_records::register_attempt(&mut tx, "duplicate", Some("original")).await.is_err());
    tx.commit().await.unwrap();
    super::task_records::start_step(&pool, "child", 1, "propose_patch", true).await.unwrap();
    super::task_records::start_step(&pool, "child", 2, "read_file", false).await.unwrap();
    pool.close().await;
    let pool = crate::store::open(&path).await.unwrap();
    let execution = super::task_records::execution(&pool, &scene.id, &scene.session_id, "child").await.unwrap();
    assert_eq!(execution.attempts[0].id, "original");
    assert_eq!(execution.attempts[1].ordinal, 2);
    assert_eq!(execution.attempts[1].status, "interrupted");
    assert_eq!(execution.steps[0].status, "verify");
    assert_eq!(execution.steps[1].status, "interrupted");
    let reply: String = sqlx::query_scalar("SELECT reply FROM turns WHERE id='child'").fetch_one(&pool).await.unwrap();
    assert_eq!(reply, "部分回复😀");
    assert!(super::task_records::execution(&pool, &other.id, &other.session_id, "child").await.is_err());
}
use crate::store::{db_error, Patch, Result};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection, SqlitePool};

pub async fn checkpoint(conn: &mut SqliteConnection, scene: &crate::store::Scene, task: &str) -> Result<serde_json::Value> {
    checkpoint_material(conn, scene, task).await?.ok_or_else(|| "原任务没有已保存的检查点材料".into())
}

pub(crate) async fn checkpoint_material(
    conn: &mut SqliteConnection, scene: &crate::store::Scene, task: &str,
) -> Result<Option<serde_json::Value>> {
    let (prompt, reply): (String, String) = sqlx::query_as("SELECT prompt,reply FROM turns t
        WHERE t.id=? AND t.scene_id=? AND t.session_id=? AND t.status IN ('interrupted','cancelled','failed')
        AND NOT EXISTS(SELECT 1 FROM task_tool_steps s WHERE s.attempt_id=t.id AND s.status='verify')
        AND NOT EXISTS(SELECT 1 FROM patches p WHERE p.task_id=t.id AND p.state IN ('pending','applying','verify','restoring','restore-verify'))")
        .bind(task).bind(&scene.id).bind(&scene.session_id).fetch_optional(&mut *conn).await.map_err(db_error)?
        .ok_or("请先核对原任务的待确认操作")?;
    if !crate::store::task_project_available(&mut *conn, task, scene).await? {
        return Err("原任务项目授权已变化".into());
    }
    let outputs: Vec<(String, String)> = sqlx::query_as("SELECT name,substr(body,1,3000) FROM artifacts
        WHERE task_id=? AND scene_id=? ORDER BY rowid LIMIT 8")
        .bind(task).bind(&scene.id).fetch_all(&mut *conn).await.map_err(db_error)?;
    let applied: Vec<String> = sqlx::query_scalar("SELECT path FROM patches WHERE task_id=? AND state IN ('applied','backup-applied') ORDER BY rowid")
        .bind(task).fetch_all(&mut *conn).await.map_err(db_error)?;
    let steps: Vec<(String,Option<String>)> = sqlx::query_as("SELECT tool,summary FROM task_tool_steps
        WHERE attempt_id=? AND status IN ('completed','reviewed') ORDER BY ordinal LIMIT 25")
        .bind(task).fetch_all(&mut *conn).await.map_err(db_error)?;
    if reply.trim().is_empty() && outputs.is_empty() && applied.is_empty() && steps.is_empty() {
        return Ok(None);
    }
    Ok(Some(serde_json::json!({
        "kind":"用户确认的任务检查点","taskId":task,"originalRequest":prompt,"previousReply":reply.chars().take(6000).collect::<String>(),
        "outputs": outputs,"appliedChanges":applied,"completedSteps":steps,
        "instruction":"参考已完成步骤和已应用变更，继续剩余工作。避免重复执行已完成的副作用操作。"
    })))
}

pub async fn register_attempt(conn: &mut SqliteConnection, id: &str, parent: Option<&str>) -> Result<()> {
    let Some(parent) = parent else {
        sqlx::query("INSERT INTO task_attempts(attempt_id,root_id,ordinal) VALUES(?1,?1,1)")
            .bind(id).execute(conn).await.map_err(db_error)?;
        return Ok(());
    };
    let result = sqlx::query(
        "INSERT INTO task_attempts(attempt_id,root_id,parent_id,ordinal)
         SELECT child.id,coalesce(a.root_id,p.id),p.id,coalesce(a.ordinal,1)+1
         FROM turns child JOIN turns p ON p.scene_id=child.scene_id AND p.session_id=child.session_id
         LEFT JOIN task_attempts a ON a.attempt_id=p.id
         WHERE child.id=?1 AND p.id=?2 AND p.id<>child.id AND p.status IN ('failed','cancelled','interrupted')
         AND NOT EXISTS(SELECT 1 FROM patches WHERE task_id=p.id AND state IN ('applying','verify','restoring','restore-verify'))
         AND NOT EXISTS(SELECT 1 FROM task_tool_steps WHERE attempt_id=p.id AND status='verify')
         AND NOT EXISTS(SELECT 1 FROM task_project_scopes old
             JOIN task_project_scopes now ON now.task_id=child.id
             WHERE old.task_id=p.id AND old.root IS NOT now.root)
         ON CONFLICT DO NOTHING")
        .bind(id).bind(parent).execute(conn).await.map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err("该尝试已被重试、会话或项目范围不符，或有操作待核对".into());
    }
    Ok(())
}

pub async fn start_step(pool: &SqlitePool, attempt: &str, ordinal: u32, tool: &str, may_write: bool) -> Result<()> {
    sqlx::query("INSERT INTO task_tool_steps(attempt_id,ordinal,tool,may_write) VALUES(?,?,?,?)")
        .bind(attempt).bind(ordinal).bind(tool).bind(may_write).execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub async fn finish_step(
    conn: &mut SqliteConnection, attempt: &str, ordinal: u32, tool: &str, result: &Result<serde_json::Value>,
) -> Result<()> {
    let (status, summary, patch, artifact) = match (tool, result) {
        ("propose_patch", Ok(value)) if value["pending"].is_string() =>
            ("completed", "已生成待审批文件变更", value["pending"].as_str(), None),
        ("propose_patch", Ok(value)) if value["applied"].is_string() =>
            ("completed", "文件已写入并回读校验", value["applied"].as_str(), None),
        ("save_artifact", Ok(value)) =>
            ("completed", "已保存任务产物", None, value["name"].as_str()),
        ("operate_desktop", Ok(value)) if value["status"] == "choose-window" =>
            ("completed", "已返回窗口列表，等待指定目标窗口", None, None),
        ("operate_desktop", Err(error)) if error == crate::dsh_extensions::DESKTOP_REVOKED =>
            ("interrupted", "桌面权限已撤销。如已发送输入，请核对目标窗口", None, None),
        (_, Ok(_)) => ("completed", "工具结果已返回", None, None),
        (_, Err(_)) => ("failed", "工具未完成或请求被拒绝", None, None),
    };
    sqlx::query("UPDATE task_tool_steps SET status=?,summary=?,patch_id=?,artifact=? WHERE attempt_id=? AND ordinal=?")
        .bind(status).bind(summary).bind(patch).bind(artifact).bind(attempt).bind(ordinal)
        .execute(conn).await.map_err(db_error)?;
    Ok(())
}

pub async fn recover_steps(conn: &mut SqliteConnection, attempt: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE task_tool_steps SET status=CASE WHEN may_write THEN 'verify' ELSE 'interrupted' END
        WHERE status='running' AND (?1 IS NULL OR attempt_id=?1)")
        .bind(attempt).execute(conn).await.map_err(db_error)?;
    Ok(())
}

pub async fn record_dispatch_outcome(conn: &mut SqliteConnection, task: &str) -> Result<bool> {
    let summary: Option<(String, String, i64, i64, bool)> = sqlx::query_as(
        "SELECT d.id,t.status,(SELECT count(*) FROM artifacts a WHERE a.task_id=t.id),
        (SELECT count(*) FROM task_tool_steps s WHERE s.attempt_id=t.id AND s.status='completed'),
        EXISTS(SELECT 1 FROM patches p WHERE p.task_id=t.id AND p.state IN ('pending','verify','restore-verify','applying','restoring'))
        OR EXISTS(SELECT 1 FROM task_tool_steps s WHERE s.attempt_id=t.id AND s.status='verify')
        FROM dispatch_runs r JOIN dispatches d ON d.id=r.dispatch_id JOIN turns t ON t.id=r.turn_id
        WHERE r.turn_id=? AND d.receiver=t.scene_id AND d.status='pending'
        AND (julianday(d.deadline) IS NULL OR julianday(d.deadline)>julianday('now'))"
    ).bind(task).fetch_optional(&mut *conn).await.map_err(db_error)?;
    let Some((dispatch, status, artifacts, steps, pending)) = summary else { return Ok(false); };
    let (outcome, conclusion) = match status.as_str() {
        "completed" if pending => ("blocked", "运行完成，接收场景仍有操作待核对"),
        "completed" => ("completed", "接收场景已完成执行"),
        "cancelled" | "interrupted" => ("blocked", "执行已停止，等待接收场景处理"),
        "failed" if pending => ("blocked", "执行失败，接收场景仍有操作待核对"),
        "failed" => ("failed", "接收场景执行失败"),
        _ => return Ok(false),
    };
    let receipt = serde_json::json!({"conclusion":conclusion, "taskId":task,
        "evidence":format!("任务 {task} · 已完成工具步骤 {steps}"),
        "artifacts":format!("接收场景保留 {artifacts} 项任务产物")}).to_string();
    let changed = sqlx::query("UPDATE dispatches SET status=?,receipt=? WHERE id=? AND status='pending'")
        .bind(outcome).bind(receipt).bind(&dispatch).execute(&mut *conn).await.map_err(db_error)?;
    if changed.rows_affected() == 1 {
        sqlx::query("INSERT INTO audit(scene_id,action,detail) SELECT receiver,'自动派单回执',? FROM dispatches WHERE id=?")
            .bind(format!("{dispatch} · {outcome}")).bind(dispatch).execute(conn).await.map_err(db_error)?;
    }
    Ok(changed.rows_affected() == 1)
}

#[cfg(test)]
#[tokio::test]
async fn dispatch_receipts_record_one_result_without_exporting_output() {
    let dir = tempfile::tempdir().unwrap();
    let pool = crate::store::open(&dir.path().join("receipt.sqlite")).await.unwrap();
    sqlx::raw_sql("INSERT INTO dispatches(id,sender,receiver,goal,criteria,materials,deadline,budget)
        VALUES('dispatch','docs','code','交付','验收','','','');
        INSERT INTO turns(id,scene_id,session_id,prompt,reply,identity_rev,status)
        SELECT 'turn',id,session_id,'执行','PRIVATE_OUTPUT',1,'completed' FROM scenes WHERE id='code';
        INSERT INTO dispatch_runs(turn_id,dispatch_id) VALUES('turn','dispatch');")
        .execute(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    assert!(record_dispatch_outcome(&mut tx, "turn").await.unwrap());
    assert!(!record_dispatch_outcome(&mut tx, "turn").await.unwrap());
    tx.commit().await.unwrap();
    let (status, body): (String, String) = sqlx::query_as("SELECT status,receipt FROM dispatches WHERE id='dispatch'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(status, "completed");
    assert!(body.contains("turn") && !body.contains("PRIVATE_OUTPUT"));
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Attempt {
    id: String,
    ordinal: i64,
    status: String,
    created_at: String,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ToolStep {
    #[serde(skip)]
    pub attempt_id: String,
    ordinal: i64,
    tool: String,
    status: String,
    summary: Option<String>,
    patch_id: Option<String>,
    artifact: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Execution {
    project: Option<TaskProject>,
    contract: Option<TaskContract>,
    initial_file_plan: Option<TaskPlanFiles>,
    revisions: Vec<PlanRevision>,
    used_skills: Vec<UsedSkill>,
    phase: String,
    attempts: Vec<Attempt>,
    steps: Vec<ToolStep>,
    patches: Vec<Patch>,
    can_retry: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskPlanFiles {
    pub read_files: Vec<String>,
    pub write_files: Vec<String>,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
struct PlanRevision {
    revision: i64,
    instruction: String,
    created_at: String,
    #[sqlx(json)]
    read_files: Vec<String>,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
struct UsedSkill {
    skill_id: String,
    name: String,
    revision: i64,
}

pub async fn record_skill(pool: &SqlitePool, task: &str, scene: &str, skill: &crate::workspace::Skill, body: &str) -> Result<()> {
    let Ok(revision) = skill.revision.parse::<i64>() else { return Ok(()); };
    sqlx::query("INSERT OR IGNORE INTO task_skill_usage(task_id,skill_id,name,revision)
        SELECT ?1,s.id,s.name,r.revision FROM managed_skills s JOIN skill_revisions r ON r.skill_id=s.id
        WHERE s.id=?2 AND (s.scene_id IS NULL OR s.scene_id=?3) AND r.revision=?4 AND r.digest=?5")
        .bind(task).bind(&skill.id).bind(scene).bind(revision).bind(crate::workspace::hash(body))
        .execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub async fn report_skill(pool: &SqlitePool, scene: &str, session: &str, task: &str, skill: &str, revision: i64, reason: &str) -> Result<bool> {
    if !matches!(reason, "format" | "citation" | "rejected") {
        return Err("请选择需要复核的原因".into());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let result = sqlx::query("INSERT OR IGNORE INTO task_skill_feedback(task_id,skill_id,revision,reason)
        SELECT u.task_id,u.skill_id,u.revision,?6 FROM task_skill_usage u JOIN turns t ON t.id=u.task_id
        WHERE t.id=?1 AND t.scene_id=?2 AND t.session_id=?3 AND t.status='completed' AND u.skill_id=?4 AND u.revision=?5")
        .bind(task).bind(scene).bind(session).bind(skill).bind(revision).bind(reason)
        .execute(&mut *tx).await.map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err("该反馈已登记，或技能版本不属于当前任务".into());
    }
    let paused = crate::managed_skills::pause_regressing_skill(&mut tx, scene, skill, revision, reason).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(paused)
}

#[derive(Serialize, FromRow)]
struct TaskProject {
    root: Option<String>,
}

#[derive(Deserialize, Serialize, FromRow)]
pub struct TaskContract {
    pub goal: String,
    pub deliverables: String,
    pub criteria: String,
}

impl TaskContract {
    pub fn validate(&self) -> Result<()> {
        if [&self.goal, &self.deliverables, &self.criteria]
            .iter().any(|value| value.len() > 4096 || !crate::replay::clean(value))
        {
            return Err("任务目标、交付物和验收项每项限 4 KiB，且不得包含凭据".into());
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.goal.trim().is_empty() && self.deliverables.trim().is_empty() && self.criteria.trim().is_empty()
    }
}

pub async fn execution(pool: &SqlitePool, scene: &str, session: &str, attempt: &str) -> Result<Execution> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let (root, can_retry, phase): (String, bool, String) = sqlx::query_as(
        "SELECT coalesce(a.root_id,t.id),
            t.status IN ('failed','cancelled','interrupted')
            AND NOT EXISTS(SELECT 1 FROM task_attempts WHERE parent_id=t.id)
            AND NOT EXISTS(SELECT 1 FROM patches WHERE task_id=t.id AND state IN ('applying','verify','restoring','restore-verify'))
            AND NOT EXISTS(SELECT 1 FROM task_tool_steps WHERE attempt_id=t.id AND status='verify'),
            CASE
              WHEN EXISTS(SELECT 1 FROM deliveries WHERE task_id=t.id) THEN 'delivered'
              WHEN EXISTS(SELECT 1 FROM action_confirmations c WHERE c.task_id=t.id AND c.state='pending'
                   AND c.kind IN ('patch','authorization','outbound','desktop') AND (c.expires_at IS NULL OR julianday(c.expires_at)>julianday('now'))) THEN 'awaiting-approval'
              WHEN t.status='failed' AND (t.error LIKE 'DeepSeek 凭据%' OR t.error LIKE 'DeepSeek 余额%') THEN 'blocked'
              WHEN t.status='completed' THEN 'awaiting-review'
              ELSE t.status END
         FROM turns t LEFT JOIN task_attempts a ON a.attempt_id=t.id WHERE t.id=? AND t.scene_id=? AND t.session_id=?")
        .bind(attempt).bind(scene).bind(session).fetch_optional(&mut *tx).await.map_err(db_error)?
        .ok_or("该任务不属于当前会话")?;
    let attempts = sqlx::query_as("SELECT t.id,coalesce(a.ordinal,1) AS ordinal,t.status,t.created_at
        FROM turns t LEFT JOIN task_attempts a ON a.attempt_id=t.id
        WHERE t.scene_id=?1 AND t.session_id=?2 AND (t.id=?3 OR a.root_id=?3) ORDER BY ordinal")
        .bind(scene).bind(session).bind(root).fetch_all(&mut *tx).await.map_err(db_error)?;
    let steps = sqlx::query_as("SELECT attempt_id,ordinal,tool,status,summary,patch_id,artifact FROM task_tool_steps WHERE attempt_id=? ORDER BY ordinal")
        .bind(attempt).fetch_all(&mut *tx).await.map_err(db_error)?;
    let patches = sqlx::query_as("SELECT id,scene_id,task_id,root,path,baseline,before,body,state FROM patches WHERE scene_id=? AND task_id=? ORDER BY rowid")
        .bind(scene).bind(attempt).fetch_all(&mut *tx).await.map_err(db_error)?;
    let project = sqlx::query_as("SELECT root FROM task_project_scopes WHERE task_id=?")
        .bind(attempt).fetch_optional(&mut *tx).await.map_err(db_error)?;
    let contract = sqlx::query_as("SELECT goal,deliverables,criteria FROM task_contracts WHERE turn_id=?")
        .bind(attempt).fetch_optional(&mut *tx).await.map_err(db_error)?;
    let initial_file_plan = sqlx::query_scalar::<_, sqlx::types::Json<TaskPlanFiles>>(
        "SELECT file_plan FROM task_initial_file_plans WHERE task_id=?",
    ).bind(attempt).fetch_optional(&mut *tx).await.map_err(db_error)?.map(|plan| plan.0);
    let revisions = sqlx::query_as("SELECT r.revision,t.prompt AS instruction,r.created_at,
        (SELECT json_group_array(f.path ORDER BY f.path) FROM task_plan_read_files f WHERE f.message_id=r.message_id) AS read_files
        FROM task_plan_revisions r
        JOIN turns t ON t.id=r.message_id WHERE r.task_id=? ORDER BY r.revision")
        .bind(attempt).fetch_all(&mut *tx).await.map_err(db_error)?;
    let used_skills = sqlx::query_as("SELECT skill_id,name,revision FROM task_skill_usage WHERE task_id=? ORDER BY name,revision")
        .bind(attempt).fetch_all(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Execution { project, contract, initial_file_plan, revisions, used_skills, phase, attempts, steps, patches, can_retry })
}

pub async fn acknowledge_step(pool: &SqlitePool, scene: &str, session: &str, attempt: &str, ordinal: i64) -> Result<()> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let result = sqlx::query("UPDATE task_tool_steps SET status='reviewed',summary='已由用户核对外部结果'
        WHERE attempt_id=?1 AND ordinal=?2 AND status='verify' AND EXISTS(
            SELECT 1 FROM turns t WHERE t.id=?1 AND t.scene_id=?3 AND t.session_id=?4 AND t.status<>'running')")
        .bind(attempt).bind(ordinal).bind(scene).bind(session).execute(&mut *tx).await.map_err(db_error)?;
    if result.rows_affected() == 0 {
        return Err("该操作已经处理或不属于当前会话".into());
    }
    sqlx::query("UPDATE patches SET state='expired' WHERE task_id=?1 AND state='backup-verify'
        AND id=(SELECT patch_id FROM task_tool_steps WHERE attempt_id=?1 AND ordinal=?2)")
        .bind(attempt).bind(ordinal).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct EvolutionTrend {
    day: String,
    category: String,
    count: i64,
}

pub async fn evolution_trends(pool: &SqlitePool, scene: &str) -> Result<Vec<EvolutionTrend>> {
    sqlx::query_as("WITH events AS (
        SELECT id AS task_id,date(created_at,'localtime') AS day,
          CASE WHEN status='interrupted' THEN 'interrupted'
            WHEN error LIKE '%超时%' THEN 'timeout'
            WHEN error LIKE '%授权%' OR error LIKE '%权限%' THEN 'permission'
            WHEN error LIKE 'DeepSeek%' OR error LIKE '%模型%' THEN 'model'
            ELSE 'failed' END AS category
        FROM turns WHERE scene_id=?1 AND status IN ('failed','interrupted')
        UNION ALL
        SELECT t.id,date(t.created_at,'localtime'),f.reason
        FROM task_skill_feedback f JOIN turns t ON t.id=f.task_id WHERE t.scene_id=?1
        )
        SELECT day,category,count(DISTINCT task_id) AS count FROM events
        WHERE day>=date('now','localtime','-29 days') AND day<=date('now','localtime')
        GROUP BY day,category ORDER BY day DESC,category")
        .bind(scene).fetch_all(pool).await.map_err(db_error)
}

#[cfg(test)]
#[tokio::test]
async fn evolution_trends_filter_scene_and_date() {
    let data = tempfile::tempdir().unwrap();
    let pool = crate::store::open(&data.path().join("trend.sqlite")).await.unwrap();
    sqlx::raw_sql("INSERT INTO turns(id,scene_id,session_id,prompt,status,error,identity_rev)
        SELECT 'timeout',id,session_id,'测试','failed','任务运行已超时',1 FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,status,identity_rev,created_at)
        SELECT 'earlier',id,session_id,'测试','interrupted',1,'2000-01-01T00:00:00Z' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,status,identity_rev)
        SELECT 'other',id,session_id,'测试','interrupted',1 FROM scenes WHERE id='docs';")
        .execute(&pool).await.unwrap();
    let rows = evolution_trends(&pool, "code").await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].category, "timeout");
    assert_eq!(rows[0].count, 1);
}


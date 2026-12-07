use crate::store::{self, db_error, Result, Turn};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqlitePool};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Write},
    path::Path,
};
use zip::{write::SimpleFileOptions, AesMode, ZipArchive, ZipWriter};

const LIMIT: u64 = 32 * 1024 * 1024;
const ENTRY: &str = "scenes.json";

#[derive(Deserialize, Serialize)]
struct Archive {
    version: u32,
    checksum: String,
    content: String,
}

#[derive(Deserialize, Serialize, FromRow)]
struct PortableScene {
    id: String,
    name: String,
    template: String,
    session_id: String,
    identity: String,
    identity_rev: i64,
    layout: String,
    handoff: String,
    draft: String,
}

#[derive(Deserialize, Serialize, FromRow)]
struct PortableMemory {
    id: String,
    scene_id: Option<String>,
    title: String,
    body: String,
    scope: String,
    enabled: bool,
    revision: i64,
    #[serde(default)]
    #[sqlx(skip)]
    metadata: Option<PortableMemoryMetadata>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct PortableMemoryMetadata {
    memory_id: String,
    owner_scene_id: Option<String>,
    project_id: Option<String>,
    source: String,
    review_date: Option<String>,
    created_at: String,
    archived: bool,
}

#[derive(Deserialize, Serialize, FromRow)]
struct PortableProject {
    id: String,
    scene_id: String,
    name: String,
    root: String,
    archived: bool,
}

#[derive(Deserialize, Serialize, FromRow)]
struct PortableRevision {
    memory_id: String,
    revision: i64,
    body: String,
}
#[derive(Deserialize, Serialize, FromRow)]
struct PortableSession {
    id: String,
    scene_id: String,
    archived: bool,
}
#[derive(Deserialize, Serialize)]
struct History {
    session: PortableSession,
    turns: Vec<Turn>,
}
#[derive(Default, Deserialize, Serialize)]
struct TaskHistory {
    artifacts: Vec<ArchivedArtifact>,
    approvals: Vec<ArchivedApproval>,
    handoffs: Vec<ArchivedHandoff>,
    #[serde(default)]
    tasks: Vec<ArchivedTask>,
    #[serde(default)]
    steps: Vec<ArchivedStep>,
    #[serde(default)]
    patches: Vec<store::Patch>,
    #[serde(default)]
    completed_writes: Vec<ArchivedWrite>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    plan_revisions: Vec<ArchivedPlanRevision>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedPlanRevision {
    task_id: String,
    message_id: String,
    revision: i64,
    created_at: String,
    #[sqlx(json)]
    read_files: Vec<String>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedTask {
    id: String,
    identity_rev: i64,
    root_id: Option<String>,
    parent_id: Option<String>,
    ordinal: Option<i64>,
    has_project_scope: bool,
    project_root: Option<String>,
    project_revoked: bool,
    goal: Option<String>,
    deliverables: Option<String>,
    criteria: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    initial_file_plan: Option<sqlx::types::Json<crate::task_records::TaskPlanFiles>>,
    evidence: Option<String>,
    accepted_at: Option<String>,
    checklist: Option<String>,
    checkpoint: bool,
    model_calls: Option<i64>,
    tokens: Option<i64>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedStep {
    attempt_id: String,
    ordinal: i64,
    tool: String,
    status: String,
    may_write: bool,
    summary: Option<String>,
    patch_id: Option<String>,
    artifact: Option<String>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedWrite {
    task_id: String,
    operation: String,
    patch_id: Option<String>,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedArtifact {
    task_id: String,
    name: String,
    body: String,
    digest: String,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedApproval {
    task_id: String,
    kind: String,
    label: String,
    state: String,
    created_at: String,
}

#[derive(Deserialize, Serialize, FromRow)]
struct ArchivedHandoff {
    scene_id: String,
    session_id: String,
    revision: i64,
    body: String,
    created_at: String,
}

#[derive(Deserialize, Serialize)]
struct Content {
    scenes: Vec<PortableScene>,
    memories: Vec<PortableMemory>,
    revisions: Vec<PortableRevision>,
    history: Vec<History>,
    #[serde(default)]
    projects: Vec<PortableProject>,
    #[serde(default)]
    task_history: TaskHistory,
    #[serde(default)]
    restore_current_session: bool,
}

fn password_check(password: &str) -> Result<()> {
    if password.chars().count() < 16 || password.len() > 512 {
        return Err("备份密码须至少 16 个字符".into());
    }
    Ok(())
}

async fn snapshot(pool: &SqlitePool) -> Result<Content> {
    // Use a single SQLite read transaction for all backup tables.
    let mut tx = pool.begin().await.map_err(db_error)?;
    let scenes=sqlx::query_as("SELECT id,name,template,session_id,identity,identity_rev,layout,handoff,draft FROM scenes ORDER BY rowid")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let mut memories: Vec<PortableMemory> = sqlx::query_as("SELECT * FROM memories ORDER BY rowid")
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut metadata: HashMap<_, _> = sqlx::query_as::<_, PortableMemoryMetadata>("SELECT * FROM memory_metadata")
        .fetch_all(&mut *tx).await.map_err(db_error)?.into_iter()
        .map(|row| (row.memory_id.clone(), row)).collect();
    for memory in &mut memories {
        memory.metadata = metadata.remove(&memory.id);
    }
    let projects = sqlx::query_as("SELECT id,scene_id,name,root,archived FROM projects ORDER BY rowid")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let revisions = sqlx::query_as("SELECT * FROM memory_versions")
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let sessions = sqlx::query_as::<_, PortableSession>("SELECT * FROM sessions ORDER BY rowid")
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut history = Vec::new();
    for session in sessions {
        let turns=sqlx::query_as("SELECT id,prompt,reply,status,error,activity,created_at FROM turns WHERE scene_id=? AND session_id=? AND status NOT IN ('running','queued','steering') ORDER BY rowid")
            .bind(&session.scene_id).bind(&session.id).fetch_all(&mut *tx).await.map_err(db_error)?;
        history.push(History { session, turns });
    }
    let artifacts = sqlx::query_as("SELECT a.task_id,a.name,a.body,a.digest FROM artifacts a JOIN turns t ON t.id=a.task_id
        WHERE t.status NOT IN ('running','queued','steering') ORDER BY a.rowid")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let approvals = sqlx::query_as("SELECT c.task_id,c.kind,c.label,c.state,c.created_at FROM action_confirmations c
        JOIN turns t ON t.id=c.task_id AND t.scene_id=c.scene_id
        WHERE c.kind IN ('patch','outbound','authorization','desktop') AND t.status NOT IN ('running','queued','steering')
        AND c.state IN ('approved','rejected','expired','cancelled') ORDER BY c.rowid")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let handoffs = sqlx::query_as("SELECT * FROM scene_handoffs ORDER BY scene_id,revision")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let tasks = sqlx::query_as("SELECT t.id,t.identity_rev,a.root_id,a.parent_id,a.ordinal,
        p.task_id IS NOT NULL AS has_project_scope,p.root AS project_root,coalesce(p.revoked,0) AS project_revoked,
        c.goal,c.deliverables,c.criteria,f.file_plan AS initial_file_plan,d.evidence,d.accepted_at,r.checklist,
        x.task_id IS NOT NULL AS checkpoint,l.model_calls,l.tokens
        FROM turns t LEFT JOIN task_attempts a ON a.attempt_id=t.id
        LEFT JOIN task_project_scopes p ON p.task_id=t.id LEFT JOIN task_contracts c ON c.turn_id=t.id
        LEFT JOIN task_initial_file_plans f ON f.task_id=t.id
        LEFT JOIN deliveries d ON d.task_id=t.id LEFT JOIN delivery_reviews r ON r.task_id=t.id
        LEFT JOIN task_checkpoint_resumes x ON x.task_id=t.id LEFT JOIN task_limits l ON l.turn_id=t.id
        WHERE t.status NOT IN ('running','queued','steering') ORDER BY t.rowid")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let steps = sqlx::query_as("SELECT s.attempt_id,s.ordinal,s.tool,s.status,s.may_write,s.summary,p.id AS patch_id,s.artifact
        FROM task_tool_steps s JOIN turns t ON t.id=s.attempt_id
        LEFT JOIN patches p ON p.id=s.patch_id AND p.task_id=s.attempt_id
        WHERE t.status NOT IN ('running','queued','steering') ORDER BY s.attempt_id,s.ordinal")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let patches = sqlx::query_as("SELECT p.* FROM patches p JOIN turns t ON t.id=p.task_id
        WHERE t.status NOT IN ('running','queued','steering') ORDER BY p.rowid")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let completed_writes = sqlx::query_as("SELECT w.* FROM task_completed_writes w JOIN turns t ON t.id=w.task_id
        WHERE t.status NOT IN ('running','queued','steering') AND (w.patch_id IS NULL OR EXISTS(
            SELECT 1 FROM patches p WHERE p.id=w.patch_id AND p.task_id=w.task_id))
        ORDER BY w.task_id,w.operation")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    let plan_revisions = sqlx::query_as("SELECT r.task_id,r.message_id,r.revision,r.created_at,
        (SELECT json_group_array(f.path ORDER BY f.path) FROM task_plan_read_files f WHERE f.message_id=r.message_id) AS read_files
        FROM task_plan_revisions r JOIN turns t ON t.id=r.task_id
        JOIN turns m ON m.id=r.message_id AND m.scene_id=t.scene_id AND m.session_id=t.session_id
        WHERE t.status IN ('completed','interrupted','cancelled','failed') AND m.status='steered'
        ORDER BY t.rowid,r.revision")
        .fetch_all(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    Ok(Content {
        scenes,
        memories,
        revisions,
        history,
        projects,
        task_history: TaskHistory { artifacts, approvals, handoffs, tasks, steps, patches, completed_writes, plan_revisions },
        restore_current_session: true,
    })
}

pub async fn export(pool: &SqlitePool, path: &Path, password: &str) -> Result<()> {
    password_check(password)?;
    let content = serde_json::to_string(&snapshot(pool).await?).map_err(|_| "无法编码备份")?;
    let bytes = serde_json::to_vec(&Archive {
        version: 4,
        checksum: store_checksum(&content),
        content,
    })
    .map_err(|_| "无法编码备份清单")?;
    if bytes.len() as u64 > LIMIT {
        return Err("备份体量超过 32 MB".into());
    }
    let parent = path.parent().ok_or("备份位置无效")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法创建备份文件")?;
    let mut writer = ZipWriter::new(file.as_file_mut());
    let options = SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256, password);
    writer
        .start_file(ENTRY, options)
        .map_err(|_| "无法建立加密备份")?;
    writer.write_all(&bytes).map_err(|_| "无法写入加密备份")?;
    writer.finish().map_err(|_| "无法完成备份")?;
    file.as_file().sync_all().map_err(|_| "无法刷新备份文件")?;
    file.persist_noclobber(path)
        .map_err(|_| "保存失败，请选择一个新文件名")?;
    Ok(())
}

fn store_checksum(content: &str) -> String {
    crate::workspace::hash(content)
}

fn load(path: &Path, password: &str) -> Result<Content> {
    password_check(password)?;
    let file = File::open(path).map_err(|_| "无法打开备份文件")?;
    if file.metadata().map_err(|_| "无法检查备份文件")?.len() > LIMIT + 1024 * 1024 {
        return Err("备份体量超限".into());
    }
    let mut zip = ZipArchive::new(file).map_err(|_| "文件不是工作台备份")?;
    if zip.len() != 1 {
        return Err("备份包含意外条目".into());
    }
    let file = zip
        .by_name_decrypt(ENTRY, password.as_bytes())
        .map_err(|_| "密码错误或备份无法读取")?;
    if !file.encrypted() || file.size() > LIMIT {
        return Err("备份格式或体量无效".into());
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "密码错误或备份校验失败")?;
    if bytes.len() as u64 > LIMIT {
        return Err("备份解密后体量超限".into());
    }
    let archive: Archive = serde_json::from_slice(&bytes).map_err(|_| "备份清单无效")?;
    if !matches!(archive.version, 1..=4) || store_checksum(&archive.content) != archive.checksum {
        return Err("备份版本或内容校验失败".into());
    }
    let mut content: Content = serde_json::from_str(&archive.content).map_err(|_| "备份内容无效")?;
    content.restore_current_session &= archive.version == 4;
    if content.scenes.len() > 300
        || content.scenes.iter().any(|scene| {
            store::restore_layout(&scene.template, &scene.layout).is_err()
                || !store::TEMPLATES.iter().any(|item| item.0 == scene.template)
                || scene.name.trim().is_empty()
                || scene.name.chars().count() > 60
                || scene.identity.trim().is_empty()
                || scene.identity_rev < 1
                || scene.identity.len() > 12000
                || scene.handoff.len() > 4096
                || scene.draft.len() > 64 * 1024
        })
    {
        return Err("备份包含无效场景".into());
    }
    Ok(content)
}

pub fn inspect(path: &Path, password: &str) -> Result<Vec<String>> {
    Ok(load(path, password)?
        .scenes
        .into_iter()
        .map(|scene| scene.name)
        .collect())
}

fn restored_id(seed: &str, kind: &str, id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(format!("{seed}:{kind}:{id}"));
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid().to_string()
}

pub async fn inspect_details(pool: &SqlitePool, path: &Path, password: &str) -> Result<serde_json::Value> {
    let content = load(path,password)?;
    let seed = store::id();
    let digest = format!("{}:{}", seed, content_digest(&content)?);
    let names: HashSet<String> = sqlx::query_scalar("SELECT name FROM scenes")
        .fetch_all(pool).await.map_err(db_error)?.into_iter().collect();
    let scene_ids: HashSet<_> = content.scenes.iter().map(|scene| scene.id.as_str()).collect();
    let project_ids: HashSet<_> = content.projects.iter().map(|project| project.id.as_str()).collect();
    let scenes:Vec<_> = content.scenes.iter().map(|scene| serde_json::json!({
        "name":scene.name,"originalId":scene.id,
        "restoredName":format!("{} · 恢复",scene.name.chars().take(55).collect::<String>()),
        "restoredId":restored_id(&seed,"scene",&scene.id),
        "currentSessionId":restored_id(&seed,"current",&scene.id),
        "sameName":names.contains(&scene.name),
        "sessions":content.history.iter().filter(|group| group.session.scene_id==scene.id).count(),
        "memories":content.memories.iter().filter(|memory| memory.scene_id.as_deref()==Some(&scene.id)).count(),
    })).collect();
    let sessions: Vec<_> = content.history.iter().map(|group| serde_json::json!({
        "originalId":group.session.id,
        "restoredId":restored_session_id(&content, &seed, &group.session),
        "missingOwner":!scene_ids.contains(group.session.scene_id.as_str()),
    })).collect();
    let memories: Vec<_> = content.memories.iter().map(|memory| serde_json::json!({
        "name":memory.title, "originalId":memory.id, "restoredId":restored_id(&seed,"memory",&memory.id),
        "missingOwner":memory.scene_id.as_deref().is_some_and(|id| !scene_ids.contains(id)),
        "missingProject":memory.scope=="project" && memory.metadata.as_ref().and_then(|data| data.project_id.as_deref()).is_none_or(|id| !project_ids.contains(id)),
        "source":memory.metadata.as_ref().map(|data| data.source.as_str()),
    })).collect();
    let projects: Vec<_> = content.projects.iter().map(|project| serde_json::json!({
        "name":project.name, "originalId":project.id, "restoredId":restored_id(&seed,"project",&project.id),
        "missingOwner":!scene_ids.contains(project.scene_id.as_str()),
    })).collect();
    let missing_owner = sessions.iter().chain(&memories).chain(&projects).any(|item| item["missingOwner"] == true);
    Ok(serde_json::json!({"scenes":scenes,"sessions":sessions,"memories":memories,"projects":projects,"digest":digest,
        "missingOwner":missing_owner,"artifacts":content.task_history.artifacts.len(),
        "approvals":content.task_history.approvals.len(),"handoffs":content.task_history.handoffs.len(),
        "tasks":content.task_history.tasks.len(),"toolSteps":content.task_history.steps.len()}))
}

fn restored_session_id(content: &Content, seed: &str, session: &PortableSession) -> String {
    if content.restore_current_session && !session.archived && content.scenes.iter()
        .any(|scene| scene.id == session.scene_id && scene.session_id == session.id) {
        restored_id(seed, "current", &session.scene_id)
    } else {
        restored_id(seed, "session", &session.id)
    }
}

fn content_digest(content:&Content)->Result<String> {
    serde_json::to_string(content).map(|serialized|store_checksum(&serialized)).map_err(|_|"备份预览校验失败".into())
}

pub async fn restore(pool: &SqlitePool, data: &Path, path: &Path, password: &str, expected: Option<&str>) -> Result<usize> {
    let content = load(path, password)?;
    let (seed, digest) = expected.and_then(|value| value.split_once(':'))
        .ok_or("请先预览备份")?;
    if uuid::Uuid::parse_str(seed).is_err() || content_digest(&content)? != digest {
        return Err("备份内容已变化，请重新预览".into());
    }
    let count = content.scenes.len();
    let mut tx = pool.begin().await.map_err(db_error)?;
    let mut scenes = std::collections::HashMap::new();
    for old in &content.scenes {
        let scene = restored_id(seed, "scene", &old.id);
        let session = restored_id(seed, "current", &old.id);
        let name = format!("{} · 恢复", old.name.chars().take(55).collect::<String>());
        let layout = store::restore_layout(&old.template, &old.layout)?;
        sqlx::query("INSERT INTO scenes(id,name,template,session_id,identity,identity_rev,layout,handoff,draft) VALUES(?,?,?,?,?,?,?,?,?)")
            .bind(&scene).bind(name).bind(&old.template).bind(&session).bind(&old.identity).bind(old.identity_rev).bind(layout)
            .bind(&old.handoff).bind(&old.draft).execute(&mut *tx).await.map_err(db_error)?;
        sqlx::query("INSERT INTO sessions(id,scene_id) VALUES(?,?)")
            .bind(&session)
            .bind(&scene)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if scenes.insert(old.id.clone(), scene).is_some() {
            return Err("备份场景标识重复".into());
        }
    }
    let mut projects = HashMap::new();
    for project in &content.projects {
        let owner = scenes.get(&project.scene_id).ok_or("备份项目缺少场景归属")?;
        let id = restored_id(seed, "project", &project.id);
        sqlx::query("INSERT INTO projects(id,scene_id,name,root,archived) VALUES(?,?,?,?,?)")
            .bind(&id).bind(owner).bind(&project.name).bind(&project.root).bind(project.archived)
            .execute(&mut *tx).await.map_err(db_error)?;
        sqlx::query("INSERT INTO revoked_project_directories(project_id) VALUES(?)")
            .bind(&id).execute(&mut *tx).await.map_err(db_error)?;
        projects.insert(project.id.clone(), (project.scene_id.clone(), id));
    }
    let mut turns = HashMap::new();
    let mut sessions = HashMap::new();
    for group in &content.history {
        let owner = scenes
            .get(&group.session.scene_id)
            .ok_or("备份会话缺少场景归属")?;
        let session = restored_session_id(&content, seed, &group.session);
        if sessions.insert(group.session.id.clone(), (group.session.scene_id.clone(), session.clone())).is_some() {
            return Err("备份会话标识重复".into());
        }
        if session != restored_id(seed, "current", &group.session.scene_id) {
            sqlx::query("INSERT INTO sessions(id,scene_id,archived) VALUES(?,?,1)")
                .bind(&session).bind(owner).execute(&mut *tx).await.map_err(db_error)?;
        }
        for turn in &group.turns {
            let status = match turn.status.as_str() {
                "completed" | "cancelled" | "failed" | "steered" => turn.status.as_str(),
                _ => "interrupted",
            };
            if serde_json::from_str::<Vec<String>>(&turn.activity).is_err() {
                return Err("备份操作记录无效".into());
            }
            let id = restored_id(seed, "turn", &turn.id);
            sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,reply,status,error,activity,identity_rev,created_at) VALUES(?,?,?,?,?,?,?,?,1,?)")
                .bind(&id).bind(owner).bind(&session).bind(&turn.prompt).bind(&turn.reply).bind(status).bind(&turn.error)
                .bind(&turn.activity).bind(&turn.created_at).execute(&mut *tx).await.map_err(db_error)?;
            if turns.insert(turn.id.clone(), id).is_some() {
                return Err("备份任务标识重复".into());
            }
        }
    }
    restore_task_history(&mut tx, content.task_history, &scenes, &sessions, &turns, seed).await?;
    let mut memories = std::collections::HashMap::new();
    for memory in content.memories {
        if !matches!(memory.scope.as_str(), "private" | "project" | "shared")
            || memory.revision < 1
            || memory.body.len() > 16 * 1024
            || memory.title.trim().is_empty()
            || memory.title.chars().count() > 100
        {
            return Err("备份记忆格式无效".into());
        }
        let owner = memory
            .scene_id
            .as_ref()
            .map(|id| scenes.get(id).ok_or("备份记忆缺少归属"))
            .transpose()?;
        if owner.is_some() == (memory.scope == "shared") {
            return Err("备份记忆范围无效".into());
        }
        let id = restored_id(seed, "memory", &memory.id);
        crate::workspace::save_memory_version(data, &id, memory.revision, &memory.body)?;
        sqlx::query("INSERT INTO memories(id,scene_id,scope,title,body,revision,enabled) VALUES(?,?,?,?,?,?,0)")
            .bind(&id).bind(owner).bind(memory.scope).bind(memory.title).bind(memory.body).bind(memory.revision)
            .execute(&mut *tx).await.map_err(db_error)?;
        if let Some(metadata) = memory.metadata {
            let owner = owner.or_else(|| metadata.owner_scene_id.as_ref().and_then(|owner| scenes.get(owner)));
            let project = metadata.project_id.as_ref().and_then(|key| projects.get(key))
                .filter(|(scene, _)| Some(scene) == memory.scene_id.as_ref()).map(|(_, id)| id);
            let source = turns.get(&metadata.source).unwrap_or(&metadata.source);
            sqlx::query("INSERT INTO memory_metadata(memory_id,owner_scene_id,project_id,source,review_date,created_at,archived)
                VALUES(?,?,?,?,?,?,?)")
                .bind(&id).bind(owner).bind(project).bind(source).bind(metadata.review_date)
                .bind(metadata.created_at).bind(metadata.archived).execute(&mut *tx).await.map_err(db_error)?;
        }
        memories.insert(memory.id, id);
    }
    for revision in content.revisions {
        let owner = memories
            .get(&revision.memory_id)
            .ok_or("备份历史记忆缺少归属")?;
        if revision.revision < 1 || revision.body.len() > 16 * 1024 {
            return Err("备份历史记忆无效".into());
        }
        crate::workspace::save_memory_version(data, owner, revision.revision, &revision.body)?;
        sqlx::query("INSERT INTO memory_versions(memory_id,revision,body) VALUES(?,?,?)")
            .bind(owner)
            .bind(revision.revision)
            .bind(revision.body)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(count)
}

async fn restore_task_history(
    conn: &mut sqlx::SqliteConnection, history: TaskHistory,
    scenes: &HashMap<String, String>, sessions: &HashMap<String, (String, String)>,
    turns: &HashMap<String, String>, seed: &str,
) -> Result<()> {
    for artifact in history.artifacts {
        let task = turns.get(&artifact.task_id).ok_or("备份产物缺少所属任务")?;
        if artifact.name.trim().is_empty() || artifact.body.len() > 256 * 1024
            || store_checksum(&artifact.body) != artifact.digest {
            return Err("备份产物内容校验失败".into());
        }
        sqlx::query("INSERT INTO artifacts(id,task_id,scene_id,name,body,digest)
            SELECT ?1,id,scene_id,?3,?4,?5 FROM turns WHERE id=?2")
            .bind(store::id()).bind(task).bind(artifact.name).bind(artifact.body).bind(artifact.digest)
            .execute(&mut *conn).await.map_err(db_error)?;
    }
    for approval in history.approvals {
        let task = turns.get(&approval.task_id).ok_or("备份审批缺少所属任务")?;
        if !matches!(approval.kind.as_str(),"patch"|"outbound"|"authorization"|"desktop")
            || !matches!(approval.state.as_str(),"approved"|"rejected"|"expired"|"cancelled") {
            return Err("备份包含仍可执行或无法识别的审批".into());
        }
        sqlx::query("INSERT INTO action_confirmations(kind,id,scene_id,task_id,label,state,created_at)
            SELECT ?1,?2,scene_id,id,?3,?4,?5 FROM turns WHERE id=?6")
            .bind(approval.kind).bind(store::id()).bind(approval.label).bind(approval.state).bind(approval.created_at).bind(task)
            .execute(&mut *conn).await.map_err(db_error)?;
    }
    let mut patches = HashMap::new();
    for patch in history.patches {
        let task = turns.get(&patch.task_id).ok_or("备份文件变更缺少所属任务")?;
        if patch.path.is_empty() || patch.path.len() > 1024 || patch.path.contains('\0')
            || patch.root.is_empty() || patch.before.len() > 256 * 1024 || patch.body.len() > 256 * 1024
            || store_checksum(&patch.before) != patch.baseline {
            return Err("备份文件变更无效".into());
        }
        let state = match patch.state.as_str() {
            "applied" | "backup-applied" => "backup-applied",
            "applying" | "restoring" | "verify" | "restore-verify" | "backup-verify" => "backup-verify",
            "restored" | "rejected" | "conflict" => patch.state.as_str(),
            _ => "expired",
        };
        let id = restored_id(seed, "patch", &patch.id);
        sqlx::query("INSERT INTO patches(id,scene_id,task_id,root,path,baseline,before,body,state)
            SELECT ?1,scene_id,id,?3,?4,?5,?6,?7,?8 FROM turns WHERE id=?2")
            .bind(&id).bind(task).bind(patch.root).bind(patch.path).bind(patch.baseline)
            .bind(patch.before).bind(patch.body).bind(state).execute(&mut *conn).await.map_err(db_error)?;
        patches.insert(patch.id, (patch.task_id, id));
    }
    for task in history.tasks {
        restore_task(conn, task, turns, &patches).await?;
    }
    for plan in history.plan_revisions {
        restore_plan_revision(conn, plan, turns).await?;
    }
    for step in history.steps {
        let task = turns.get(&step.attempt_id).ok_or("备份工具步骤缺少所属任务")?;
        let status = match step.status.as_str() {
            "running" if step.may_write => "verify",
            "running" => "interrupted",
            "completed" | "failed" | "verify" | "reviewed" | "interrupted" => step.status.as_str(),
            _ => return Err("备份工具步骤状态无效".into()),
        };
        let patch = restored_patch(&patches, &step.attempt_id, step.patch_id.as_deref())?;
        sqlx::query("INSERT INTO task_tool_steps(attempt_id,ordinal,tool,status,may_write,summary,patch_id,artifact)
            VALUES(?,?,?,?,?,?,?,?)")
            .bind(task).bind(step.ordinal).bind(step.tool).bind(status).bind(step.may_write)
            .bind(step.summary).bind(patch).bind(step.artifact).execute(&mut *conn).await.map_err(db_error)?;
    }
    sqlx::query("INSERT INTO task_tool_steps(attempt_id,ordinal,tool,status,may_write,summary,patch_id)
        SELECT p.task_id,coalesce((SELECT max(ordinal) FROM task_tool_steps WHERE attempt_id=p.task_id),0)
          + row_number() OVER(PARTITION BY p.task_id ORDER BY p.rowid),
          'propose_patch','verify',1,'备份记录中的文件变更需要人工核对',p.id
        FROM patches p JOIN json_each(?1) ids ON ids.value = p.id
        WHERE p.state='backup-verify'
        AND NOT EXISTS(SELECT 1 FROM task_tool_steps s WHERE s.patch_id=p.id AND s.status='verify')")
        .bind(serde_json::json!(patches.values().map(|(_, id)| id).collect::<Vec<_>>()).to_string())
        .execute(&mut *conn).await.map_err(db_error)?;
    for write in history.completed_writes {
        let task = turns.get(&write.task_id).ok_or("备份检查点缺少所属任务")?;
        let patch = restored_patch(&patches, &write.task_id, write.patch_id.as_deref())?;
        sqlx::query("INSERT INTO task_completed_writes(task_id,operation,patch_id) VALUES(?,?,?)")
            .bind(task).bind(write.operation).bind(patch).execute(&mut *conn).await.map_err(db_error)?;
    }
    let mut cleared = HashSet::new();
    for handoff in history.handoffs {
        let scene = scenes.get(&handoff.scene_id).ok_or("备份交接缺少所属场景")?;
        if handoff.revision < 1 || handoff.body.len() > 4096 || handoff.body.contains('\0') {
            return Err("备份交接版本无效".into());
        }
        let session = sessions.get(&handoff.session_id).filter(|(owner,_)| owner == &handoff.scene_id)
            .map(|(_,id)| id.as_str());
        if cleared.insert(scene) {
            sqlx::query("DELETE FROM scene_handoffs WHERE scene_id=?").bind(scene)
                .execute(&mut *conn).await.map_err(db_error)?;
        }
        sqlx::query("INSERT INTO scene_handoffs(scene_id,session_id,revision,body,created_at)
            SELECT id,coalesce(?2,session_id),?3,?4,?5 FROM scenes WHERE id=?1")
            .bind(scene).bind(session).bind(handoff.revision).bind(handoff.body).bind(handoff.created_at)
            .execute(&mut *conn).await.map_err(db_error)?;
    }
    Ok(())
}

async fn restore_plan_revision(
    conn: &mut sqlx::SqliteConnection,
    plan: ArchivedPlanRevision,
    turns: &HashMap<String, String>,
) -> Result<()> {
    let task = turns.get(&plan.task_id).ok_or("备份计划版本缺少所属任务")?;
    let message = turns.get(&plan.message_id).ok_or("备份计划版本缺少对应插话")?;
    if plan.revision < 2 || plan.read_files.len() > 12
        || plan.read_files.iter().any(|path| {
            path.is_empty() || path.contains('\0') || crate::workspace::relative(path).is_err()
        })
    {
        return Err("备份计划版本或只读文件清单无效".into());
    }
    let inserted = sqlx::query("INSERT INTO task_plan_revisions(task_id,message_id,revision,created_at)
        SELECT t.id,m.id,?3,?4 FROM turns t JOIN turns m ON m.id=?2
        AND m.scene_id=t.scene_id AND m.session_id=t.session_id
        WHERE t.id=?1 AND t.status IN ('completed','interrupted','cancelled','failed') AND m.status='steered'")
        .bind(task).bind(message).bind(plan.revision).bind(plan.created_at)
        .execute(&mut *conn).await.map_err(db_error)?;
    if inserted.rows_affected() != 1 {
        return Err("备份计划版本的任务与插话不匹配".into());
    }
    for path in plan.read_files {
        sqlx::query("INSERT INTO task_plan_read_files(message_id,path) VALUES(?,?)")
            .bind(message).bind(path).execute(&mut *conn).await.map_err(db_error)?;
    }
    Ok(())
}

fn restored_patch<'a>(
    patches: &'a HashMap<String, (String, String)>, task: &str, patch: Option<&str>,
) -> Result<Option<&'a str>> {
    patch.map(|id| {
        patches.get(id).filter(|(owner, _)| owner == task).map(|(_, id)| id.as_str())
            .ok_or_else(|| "备份引用的文件变更不属于该任务".into())
    }).transpose()
}

async fn restore_task(
    conn: &mut sqlx::SqliteConnection, task: ArchivedTask, turns: &HashMap<String, String>,
    patches: &HashMap<String, (String, String)>,
) -> Result<()> {
    let id = turns.get(&task.id).ok_or("备份任务详情缺少对应回合")?;
    if task.identity_rev < 1 {
        return Err("备份任务身份版本无效".into());
    }
    sqlx::query("UPDATE turns SET identity_rev=? WHERE id=?")
        .bind(task.identity_rev).bind(id).execute(&mut *conn).await.map_err(db_error)?;
    if let (Some(root), Some(ordinal)) = (task.root_id.as_deref(), task.ordinal) {
        let root = turns.get(root).ok_or("备份重试记录缺少首个回合")?;
        let parent = task.parent_id.as_ref().map(|parent|
            turns.get(parent).ok_or("备份重试记录缺少上一次尝试")).transpose()?;
        if (ordinal == 1 && (parent.is_some() || root != id))
            || (ordinal > 1 && (parent.is_none() || parent == Some(id) || root == id))
            || ordinal < 1 {
            return Err("备份重试记录的顺序无效".into());
        }
        let result = sqlx::query("INSERT INTO task_attempts(attempt_id,root_id,parent_id,ordinal)
            SELECT t.id,?2,?3,?4 FROM turns t JOIN turns r ON r.id=?2 AND r.session_id=t.session_id
            AND r.scene_id=t.scene_id WHERE t.id=?1 AND (?3 IS NULL OR EXISTS(
                SELECT 1 FROM turns p WHERE p.id=?3 AND p.session_id=t.session_id AND p.scene_id=t.scene_id))")
            .bind(id).bind(root).bind(parent).bind(ordinal).execute(&mut *conn).await.map_err(db_error)?;
        if result.rows_affected() != 1 {
            return Err("备份重试记录跨越了会话".into());
        }
    }
    if task.has_project_scope {
        sqlx::query("INSERT INTO task_project_scopes(task_id,root,revoked) VALUES(?,?,?)")
            .bind(id).bind(task.project_root).bind(task.project_revoked).execute(&mut *conn).await.map_err(db_error)?;
    }
    if let (Some(goal), Some(deliverables), Some(criteria)) = (task.goal, task.deliverables, task.criteria) {
        let contract = crate::task_records::TaskContract { goal, deliverables, criteria };
        contract.validate()?;
        sqlx::query("INSERT INTO task_contracts(turn_id,goal,deliverables,criteria) VALUES(?,?,?,?)")
            .bind(id).bind(contract.goal).bind(contract.deliverables).bind(contract.criteria)
            .execute(&mut *conn).await.map_err(db_error)?;
    }
    if let Some(plan) = task.initial_file_plan {
        if plan.read_files.len() > 12 || plan.write_files.len() > 12 {
            return Err("备份中的任务计划文件清单超出上限".into());
        }
        sqlx::query("INSERT INTO task_initial_file_plans(task_id,file_plan) VALUES(?,?)")
            .bind(id).bind(plan).execute(&mut *conn).await.map_err(db_error)?;
    }
    if let (Some(evidence), Some(accepted_at)) = (task.evidence, task.accepted_at) {
        sqlx::query("INSERT INTO deliveries(task_id,scene_id,evidence,accepted_at)
            SELECT id,scene_id,?2,?3 FROM turns WHERE id=?1")
            .bind(id).bind(evidence).bind(accepted_at).execute(&mut *conn).await.map_err(db_error)?;
        if let Some(checklist) = task.checklist {
            let mut review: crate::app::DeliveryReview =
                serde_json::from_str(&checklist).map_err(|_| "备份交付验收清单无效")?;
            for output in &mut review.outputs {
                if let Some(old) = output.strip_prefix("patch:") {
                    let patch = restored_patch(patches, &task.id, Some(old))?.ok_or("备份缺少交付变更")?;
                    *output = format!("patch:{patch}");
                }
            }
            sqlx::query("INSERT INTO delivery_reviews(task_id,checklist) VALUES(?,?)")
                .bind(id).bind(serde_json::to_string(&review).map_err(|_| "无法编码备份交付验收清单")?)
                .execute(&mut *conn).await.map_err(db_error)?;
        }
    }
    if task.checkpoint {
        sqlx::query("INSERT INTO task_checkpoint_resumes(task_id) VALUES(?)")
            .bind(id).execute(&mut *conn).await.map_err(db_error)?;
    }
    if task.model_calls.is_some() || task.tokens.is_some() {
        sqlx::query("INSERT INTO task_limits(turn_id,model_calls,tokens) VALUES(?,?,?)")
            .bind(id).bind(task.model_calls).bind(task.tokens).execute(&mut *conn).await.map_err(db_error)?;
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn backup_preview_matches_restored_ids_and_keeps_project_revoked() {
    let data = tempfile::tempdir().unwrap();
    let pool = store::open(&data.path().join("test.sqlite")).await.unwrap();
    sqlx::raw_sql("INSERT INTO projects(id,scene_id,name,root) VALUES('project','code','项目','引用路径');
        INSERT INTO memories(id,scene_id,title,scope,body) VALUES('memo','code','决策','project','正文');
        INSERT INTO memory_metadata(memory_id,owner_scene_id,project_id,source) VALUES('memo','code','project','来源');
        INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
            SELECT 'task',id,session_id,'待办',1,'completed' FROM scenes WHERE id='code';
        UPDATE scenes SET handoff='第一版' WHERE id='code';
        UPDATE scenes SET handoff='第二版' WHERE id='code';
        INSERT INTO action_confirmations(kind,id,scene_id,task_id,label,state)
            VALUES('desktop','decided','code','task','测试窗口','rejected'),
            ('desktop','active','code','task','未完成审批','pending');")
        .execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO artifacts VALUES('artifact','task','code','报告.md','已完成',?)")
        .bind(store_checksum("已完成")).execute(&pool).await.unwrap();
    let path = data.path().join("backup.zip");
    let password = "synthetic-backup-test";
    export(&pool, &path, password).await.unwrap();
    let preview = inspect_details(&pool, &path, password).await.unwrap();
    let token = preview["digest"].as_str().unwrap();
    let memory = preview["memories"][0]["restoredId"].as_str().unwrap();
    let project = preview["projects"][0]["restoredId"].as_str().unwrap();
    let scene = preview["scenes"].as_array().unwrap().iter().find(|item|item["originalId"]=="code")
        .unwrap()["restoredId"].as_str().unwrap();
    assert_eq!(preview["artifacts"], 1);
    assert_eq!(preview["approvals"], 1);
    assert!(restore(&pool, data.path(), &path, password, Some("invalid")).await.is_err());
    assert_eq!(restore(&pool, data.path(), &path, password, Some(token)).await.unwrap(), 3);
    let metadata: (String, String, bool) = sqlx::query_as("SELECT source,project_id,
        EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=m.project_id)
        FROM memory_metadata m WHERE memory_id=?").bind(memory).fetch_one(&pool).await.unwrap();
    assert_eq!(metadata, ("来源".into(), project.into(), true));
    let report: String = sqlx::query_scalar("SELECT body FROM artifacts WHERE scene_id=?")
        .bind(scene).fetch_one(&pool).await.unwrap();
    let approval: String = sqlx::query_scalar("SELECT state FROM action_confirmations WHERE scene_id=?")
        .bind(scene).fetch_one(&pool).await.unwrap();
    let handoffs: Vec<String> = sqlx::query_scalar("SELECT body FROM scene_handoffs WHERE scene_id=? ORDER BY revision")
        .bind(scene).fetch_all(&pool).await.unwrap();
    assert_eq!(report, "已完成");
    assert_eq!(approval, "rejected");
    assert_eq!(handoffs, ["第一版","第二版"]);
    assert!(restore(&pool, data.path(), &path, password, Some(token)).await.is_err());
}

#[cfg(test)]
#[tokio::test]
async fn local_restore_opens_existing_snapshot_archives() {
    let source = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let first = store::open(&source.path().join("workbench.sqlite")).await.unwrap();
    let second = store::open(&destination.path().join("workbench.sqlite")).await.unwrap();
    let path = source.path().join(format!("workbench-snapshot-{}.zip", store::id()));
    let password = "snapshot-testing-password";
    let mut legacy = serde_json::to_value(snapshot(&first).await.unwrap()).unwrap();
    let content = legacy.as_object_mut().unwrap();
    content.remove("restore_current_session");
    content.remove("task_history");
    let content = legacy.to_string();
    let mut writer = ZipWriter::new(File::create(&path).unwrap());
    writer.start_file(ENTRY, SimpleFileOptions::default().with_aes_encryption(AesMode::Aes256,password)).unwrap();
    serde_json::to_writer(&mut writer, &Archive { version: 2, checksum: store_checksum(&content), content }).unwrap();
    writer.finish().unwrap();
    assert!(inspect_details(&second, &path, "different-testing-password").await.is_err());
    let preview = inspect_details(&second, &path, password).await.unwrap();
    let digest = preview["digest"].as_str().unwrap();
    assert_eq!(restore(&second, destination.path(), &path, password, Some(digest)).await.unwrap(), 3);
    let restored = preview["scenes"][0]["restoredId"].as_str().unwrap();
    assert!(store::scene(&second, restored).await.is_ok());
    assert!(store::scene(&first, restored).await.is_err());
}

#[cfg(test)]
#[tokio::test]
async fn restored_checkpoint_requires_project_reauthorization_and_preserves_task_history() {
    let source = tempfile::tempdir().unwrap();
    let destination = tempfile::tempdir().unwrap();
    let first = store::open(&source.path().join("source.sqlite3")).await.unwrap();
    let second = store::open(&destination.path().join("target.sqlite3")).await.unwrap();
    sqlx::raw_sql("INSERT INTO projects(id,scene_id,name,root) VALUES('project','code','项目','test-project');
        INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
          SELECT 'first',id,session_id,'整理文档',2,'failed' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,reply,identity_rev,status)
          SELECT 'second',id,session_id,'继续整理','部分结果',2,'interrupted' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,reply,identity_rev,status)
          SELECT 'delivered',id,session_id,'整理清单','交付结果',2,'completed' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
          SELECT 'steer-file',id,session_id,'也参考补充说明',2,'steered' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
          SELECT 'steer-text',id,session_id,'按时间排序',2,'steered' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
          SELECT 'live-task',id,session_id,'仍在整理',2,'running' FROM scenes WHERE id='code';
        INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
          SELECT 'live-steer',id,session_id,'仅在运行中',2,'steered' FROM scenes WHERE id='code';
        INSERT INTO task_plan_revisions VALUES
          ('second','steer-file',2,'2026-01-02T03:04:05Z'),
          ('second','steer-text',3,'2026-01-02T03:04:06Z'),
          ('live-task','live-steer',2,'2026-01-02T03:04:07Z');
        INSERT INTO task_plan_read_files VALUES('steer-file','补充/说明.md');
        INSERT INTO task_attempts VALUES('first','first',NULL,1),('second','first','first',2);
        INSERT INTO task_project_scopes(task_id,root) VALUES('second','test-project');
        INSERT INTO task_checkpoint_resumes VALUES('second');
        INSERT INTO task_contracts VALUES('second','整理','清单','核对逐条来源'),('delivered','整理','清单','核对逐条来源');
        INSERT INTO task_tool_steps(attempt_id,ordinal,tool,status,may_write,summary,patch_id)
          VALUES('second',1,'save_artifact','completed',1,'已保存',NULL),
                ('second',2,'propose_patch','completed',1,'待核对状态','pending-check');
        INSERT INTO deliveries(task_id,scene_id,evidence) VALUES('delivered','code','已核对');")
        .execute(&first).await.unwrap();
    sqlx::query("INSERT INTO patches(id,scene_id,task_id,root,path,baseline,before,body,state)
        VALUES('written','code','delivered','test-project','notes.md',?1,'before','after','applied'),
              ('pending-check','code','second','test-project','next.md',?1,'before','after','verify')")
        .bind(store_checksum("before")).execute(&first).await.unwrap();
    sqlx::query("INSERT INTO delivery_reviews VALUES('delivered',?)")
        .bind(serde_json::json!({"outputs":["patch:written"],"verified":[true]}).to_string())
        .execute(&first).await.unwrap();
    sqlx::query("INSERT INTO task_completed_writes VALUES('second','fixture-operation',NULL)")
        .execute(&first).await.unwrap();
    let plan = crate::task_records::TaskPlanFiles {
        read_files: vec!["reference.md".into()],
        write_files: vec!["next.md".into()],
    };
    sqlx::query("INSERT INTO task_initial_file_plans VALUES('second',?)")
        .bind(sqlx::types::Json(plan)).execute(&first).await.unwrap();
    let path = source.path().join("tasks.zip");
    let password = "snapshot-testing-password";
    export(&first, &path, password).await.unwrap();
    assert_eq!(load(&path, password).unwrap().task_history.plan_revisions.len(), 2);
    let preview = inspect_details(&second, &path, password).await.unwrap();
    let digest = preview["digest"].as_str().unwrap();
    let seed = digest.split_once(':').unwrap().0;
    let scene_id = restored_id(seed, "scene", "code");
    let attempt = restored_id(seed, "turn", "second");
    restore(&second, destination.path(), &path, password, Some(digest)).await.unwrap();
    let mut scene = store::scene(&second, &scene_id).await.unwrap();
    let details = crate::task_records::execution(&second, &scene_id, &scene.session_id, &attempt).await.unwrap();
    let details = serde_json::to_value(details).unwrap();
    assert_eq!(details["contract"]["criteria"], "核对逐条来源");
    assert_eq!(details["initialFilePlan"], serde_json::json!({
        "readFiles": ["reference.md"], "writeFiles": ["next.md"],
    }));
    assert_eq!(details["revisions"], serde_json::json!([
        {
            "revision": 2, "instruction": "也参考补充说明",
            "createdAt": "2026-01-02T03:04:05Z", "readFiles": ["补充/说明.md"],
        },
        {
            "revision": 3, "instruction": "按时间排序",
            "createdAt": "2026-01-02T03:04:06Z", "readFiles": [],
        },
    ]));
    assert_eq!(details["attempts"][1]["ordinal"], 2);
    assert_eq!(details["steps"][2]["status"], "verify");
    assert_eq!(details["canRetry"], false);
    crate::task_records::acknowledge_step(&second, &scene_id, &scene.session_id, &attempt, 3).await.unwrap();
    scene.root = Some("test-project".into());
    let mut conn = second.acquire().await.unwrap();
    assert!(crate::task_records::checkpoint(&mut conn, &scene, &attempt).await.is_err());
    sqlx::query("DELETE FROM revoked_project_directories WHERE project_id=?")
        .bind(restored_id(seed, "project", "project")).execute(&mut *conn).await.unwrap();
    let checkpoint = crate::task_records::checkpoint(&mut conn, &scene, &attempt).await.unwrap();
    assert_eq!(checkpoint["previousReply"], "部分结果");
    assert_eq!(checkpoint["completedSteps"][0][0], "save_artifact");
    let checklist: String = sqlx::query_scalar("SELECT checklist FROM delivery_reviews WHERE task_id=?")
        .bind(restored_id(seed,"turn","delivered")).fetch_one(&mut *conn).await.unwrap();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&checklist).unwrap()["outputs"][0],
        format!("patch:{}", restored_id(seed,"patch","written")));
    let completed: i64 = sqlx::query_scalar("SELECT count(*) FROM task_completed_writes WHERE task_id=?")
        .bind(&attempt).fetch_one(&mut *conn).await.unwrap();
    assert_eq!(completed, 1);
}

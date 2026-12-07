use crate::{
    replay,
    store::{self, db_error, Result},
    workspace,
};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, SqliteConnection, SqlitePool};
use std::{
    io::Write,
    path::{Path, PathBuf},
};

#[derive(FromRow)]
struct Published {
    id: String,
    scene_id: Option<String>,
    name: String,
    revision: i64,
    description: String,
    digest: String,
    paused: bool,
    auto_use: bool,
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Revision {
    pub id: String,
    skill_id: String,
    name: String,
    scene_id: Option<String>,
    base_rev: i64,
    before: String,
    body: String,
    state: String,
    report: Option<String>,
    #[sqlx(default)]
    source_task_id: Option<String>,
}

#[derive(Deserialize)]
pub struct Draft {
    pub id: Option<String>,
    pub shared: bool,
    pub body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtensionPackage {
    version: u32,
    name: String,
    skills: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionPreview {
    name: String,
    digest: String,
    skills: Vec<ExtensionSkill>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExtensionSkill {
    name: String,
    description: String,
    tools: Vec<String>,
}

fn load_extension(path: &Path) -> Result<(ExtensionPreview, ExtensionPackage)> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|_| "无法读取扩展包")?;
    let mut text = String::new();
    file.take(512 * 1024 + 1).read_to_string(&mut text).map_err(|_| "扩展包须为 UTF-8 JSON")?;
    if text.len() > 512 * 1024 {
        return Err("扩展包超过 512 KiB".into());
    }
    let package: ExtensionPackage = serde_json::from_str(&text).map_err(|_| "扩展包清单格式无效")?;
    if package.version != 1 || package.name.trim().is_empty() || package.name.chars().count() > 100
        || package.skills.is_empty() || package.skills.len() > 8
    {
        return Err("扩展包须使用版本 1 并包含名称及 1 到 8 个技能".into());
    }
    let mut names = std::collections::HashSet::new();
    let mut skills = Vec::new();
    for body in &package.skills {
        let (name, description, tools) = replay::skill_header(body).ok_or("扩展包含无效技能或未登记工具")?;
        if !names.insert(name.clone()) {
            return Err("扩展包中的技能名称重复".into());
        }
        let mut tools: Vec<_> = tools.into_iter().collect();
        tools.sort_unstable();
        skills.push(ExtensionSkill { name, description, tools });
    }
    let preview = ExtensionPreview { name: package.name.clone(), digest: workspace::hash(&text), skills };
    Ok((preview, package))
}

pub fn inspect_extension(path: &Path) -> Result<ExtensionPreview> {
    load_extension(path).map(|(preview, _)| preview)
}

pub async fn import_extension(pool: &SqlitePool, data: &Path, scene: &str, path: &Path, digest: &str) -> Result<usize> {
    let (preview, package) = load_extension(path)?;
    if preview.digest != digest {
        return Err("扩展包已变化，请重新预览".into());
    }
    let mut tx = pool.begin().await.map_err(db_error)?;
    let count = package.skills.len();
    for (skill, body) in preview.skills.into_iter().zip(package.skills) {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM skill_candidates c
            JOIN managed_skills s ON s.id=c.skill_id WHERE s.scene_id=? AND s.name=? AND c.body=? 
            AND c.state IN ('draft','validated','failed','published'))")
            .bind(scene).bind(skill.name).bind(&body).fetch_one(&mut *tx).await.map_err(db_error)?;
        if exists {
            return Err("扩展包包含已提交的技能候选，请查看技能发布记录".into());
        }
        insert_candidate(&mut tx, data, scene, Draft { id: None, shared: false, body }, None).await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(count)
}

fn directory(data: &Path, scene: Option<&str>, id: &str) -> PathBuf {
    let root = match scene {
        Some(scene) => data.join("scenes").join(scene).join("skills"),
        None => data.join("skills/shared"),
    };
    root.join(id)
}

fn file(data: &Path, scene: Option<&str>, id: &str, revision: i64) -> PathBuf {
    directory(data, scene, id)
        .join(revision.to_string())
        .join("SKILL.md")
}

async fn write_version(
    conn: &mut SqliteConnection, data: &Path, scope: Option<&str>, id: &str,
    description: &str, body: &str,
) -> Result<i64> {
    let revision: i64 = sqlx::query_scalar(
        "SELECT coalesce(max(revision),0)+1 FROM skill_revisions WHERE skill_id=?",
    ).bind(id).fetch_one(&mut *conn).await.map_err(db_error)?;
    let path = file(data, scope, id, revision);
    let parent = path.parent().ok_or("技能版本目录无效")?;
    std::fs::create_dir_all(parent).map_err(|_| "无法创建技能版本目录")?;
    let mut output = tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法暂存技能")?;
    output.write_all(body.as_bytes()).map_err(|_| "无法写入技能")?;
    output.as_file().sync_all().map_err(|_| "无法同步技能文件")?;
    // A retry can replace a file left behind before the SQLite commit.
    output.persist(path).map_err(|_| "无法保存技能版本文件")?;
    sqlx::query("INSERT INTO skill_revisions(skill_id,revision,description,digest) VALUES(?,?,?,?)")
        .bind(id).bind(revision).bind(description).bind(workspace::hash(body))
        .execute(conn).await.map_err(db_error)?;
    Ok(revision)
}

pub async fn install(
    pool: &SqlitePool, data: &Path, scene: &store::Scene, task: &str, shared: bool, body: &str,
) -> Result<serde_json::Value> {
    let (name, description, _) = replay::skill_header(body).ok_or("需要有效的 SKILL.md 元数据和正文")?;
    let scope = (!shared).then_some(scene.id.as_str());
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    crate::agent_setup::check_direct_task(&mut tx, scene, task).await?;
    sqlx::query("INSERT INTO managed_skills(id,scene_id,name) VALUES(?,?,?) ON CONFLICT DO NOTHING")
        .bind(store::id()).bind(scope).bind(&name).execute(&mut *tx).await.map_err(db_error)?;
    let (id, current, digest): (String, i64, Option<String>) = sqlx::query_as(
        "SELECT s.id,s.revision,r.digest FROM managed_skills s
         LEFT JOIN skill_revisions r ON r.skill_id=s.id AND r.revision=s.revision
         WHERE s.scene_id IS ? AND s.name=?",
    ).bind(scope).bind(&name).fetch_one(&mut *tx).await.map_err(db_error)?;
    let revision = if current > 0 {
        if digest.as_deref() != Some(workspace::hash(body).as_str()) {
            return Err("已有同名技能，请使用现有技能的版本更新流程".into());
        }
        current
    } else {
        let revision = write_version(&mut tx, data, scope, &id, &description, body).await?;
        sqlx::query("UPDATE managed_skills SET revision=? WHERE id=?")
            .bind(revision).bind(&id).execute(&mut *tx).await.map_err(db_error)?;
        revision
    };
    let enabled = sqlx::query("INSERT INTO conversation_installed_skills(skill_id,revision)
        VALUES(?,?) ON CONFLICT DO NOTHING")
        .bind(&id).bind(revision).execute(&mut *tx).await.map_err(db_error)?;
    if enabled.rows_affected() == 1 {
        store::audit_operation(&mut *tx, store::AuditOperation {
            scene: Some(&scene.id), action: "安装技能", actor: "agent", object: &id, risk: "write",
            task: Some(task), outcome: "installed", detail: &name,
        }).await?;
    }
    tx.commit().await.map_err(db_error)?;
    Ok(serde_json::json!({"id":id,"name":name,"revision":revision,"shared":shared,"alreadyInstalled":enabled.rows_affected()==0}))
}

pub async fn index(pool: &SqlitePool, data: &Path, scene: &str) -> Result<Vec<workspace::Skill>> {
    let rows: Vec<Published> = sqlx::query_as("SELECT s.id,s.scene_id,s.name,s.revision,r.description,r.digest,coalesce(p.paused,0) AS paused,
        i.skill_id IS NOT NULL AS auto_use
        FROM managed_skills s JOIN skill_revisions r ON r.skill_id=s.id AND r.revision=s.revision
        LEFT JOIN conversation_installed_skills i ON i.skill_id=s.id AND i.revision=s.revision
        LEFT JOIN skill_regression_states p ON p.scene_id=? AND p.skill_id=s.id AND p.revision=s.revision
        WHERE s.scene_id=?1 OR s.scene_id IS NULL")
        .bind(scene).fetch_all(pool).await.map_err(db_error)?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let path = file(data, row.scene_id.as_deref(), &row.id, row.revision);
            let source = if row.scene_id.is_some() {
                "场景 · 已发布"
            } else {
                "共享 · 已发布"
            };
            workspace::published_skill(
                row.id,
                row.name,
                row.description,
                source.into(),
                row.revision,
                path,
                row.digest,
            ).map(|mut skill| {
                skill.enabled = !row.paused;
                skill.auto_use = row.auto_use;
                skill
            })
        })
        .collect())
}

pub async fn regression_enabled(pool: &SqlitePool, scene: &str) -> Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM skill_regression_policies WHERE scene_id=?)")
        .bind(scene).fetch_one(pool).await.map_err(db_error)
}

pub async fn set_regression_enabled(pool: &SqlitePool, scene: &str, enabled: bool) -> Result<()> {
    let sql = if enabled {
        "INSERT OR IGNORE INTO skill_regression_policies(scene_id,since_feedback)
         VALUES(?1,coalesce((SELECT seq FROM sqlite_sequence WHERE name='skill_regression_events'),0))"
    } else {
        "DELETE FROM skill_regression_policies WHERE scene_id=?1"
    };
    sqlx::query(sql).bind(scene).execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub async fn paused(pool: &SqlitePool, scene: &str, skill: &str, revision: &str) -> Result<bool> {
    let Ok(revision) = revision.parse::<i64>() else { return Ok(false); };
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM skill_regression_states WHERE scene_id=? AND skill_id=? AND revision=? AND paused=1)")
        .bind(scene).bind(skill).bind(revision).fetch_one(pool).await.map_err(db_error)
}

pub async fn resume(pool: &SqlitePool, scene: &str, skill: &str, revision: i64) -> Result<()> {
    sqlx::query("UPDATE skill_regression_states SET paused=0,
        since_feedback=max(since_feedback,coalesce((SELECT seq FROM sqlite_sequence WHERE name='skill_regression_events'),0))
        WHERE scene_id=? AND skill_id=? AND revision=? AND paused=1")
        .bind(scene).bind(skill).bind(revision).execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub async fn pause_regressing_skill(conn: &mut sqlx::SqliteConnection, scene: &str, skill: &str, revision: i64, reason: &str) -> Result<bool> {
    let update = sqlx::query("INSERT INTO skill_regression_states(scene_id,skill_id,revision,paused,since_feedback)
        SELECT p.scene_id,?2,?3,1,p.since_feedback
        FROM skill_regression_policies p JOIN managed_skills s ON s.id=?2 AND s.revision=?3
        LEFT JOIN skill_regression_states previous ON previous.scene_id=?1 AND previous.skill_id=?2 AND previous.revision=?3
        WHERE p.scene_id=?1 AND coalesce(previous.paused,0)=0
          AND (SELECT count(DISTINCT f.task_id) FROM skill_regression_events f JOIN turns t ON t.id=f.task_id
               WHERE t.scene_id=?1 AND f.skill_id=?2 AND f.revision=?3 AND f.reason=?4
                 AND f.sequence>max(p.since_feedback,coalesce(previous.since_feedback,0)))>=2
        ON CONFLICT(scene_id,skill_id,revision) DO UPDATE SET paused=1")
        .bind(scene).bind(skill).bind(revision).bind(reason)
        .execute(&mut *conn).await.map_err(db_error)?;
    if update.rows_affected()==0 { return Ok(false); }
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,'自动暂停技能版本',?)")
        .bind(scene).bind(format!("{skill} v{revision} · {reason}")).execute(conn).await.map_err(db_error)?;
    Ok(true)
}

pub async fn revisions(pool: &SqlitePool, scene: &str) -> Result<Vec<Revision>> {
    sqlx::query_as("SELECT c.id,c.skill_id,s.name,s.scene_id,c.base_rev,c.before,c.body,c.state,c.report,NULL AS source_task_id
        FROM skill_candidates c JOIN managed_skills s ON s.id=c.skill_id
        WHERE c.owner=? AND NOT EXISTS(SELECT 1 FROM skill_candidate_sources e WHERE e.candidate_id=c.id)
        ORDER BY c.rowid DESC LIMIT 100")
        .bind(scene).fetch_all(pool).await.map_err(db_error)
}

#[derive(Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct ReviewSignal {
    skill_id: String,
    name: String,
    revision: i64,
    reason: String,
    tasks: i64,
}

pub async fn review_signals(pool: &SqlitePool, scene: &str) -> Result<Vec<ReviewSignal>> {
    sqlx::query_as("SELECT f.skill_id,s.name,f.revision,f.reason,count(*) AS tasks
        FROM task_skill_feedback f JOIN turns t ON t.id=f.task_id
        JOIN managed_skills s ON s.id=f.skill_id AND s.revision=f.revision
        WHERE t.scene_id=? GROUP BY f.skill_id,f.revision,f.reason HAVING count(*)>=2
        ORDER BY tasks DESC,s.name LIMIT 50")
        .bind(scene).fetch_all(pool).await.map_err(db_error)
}

pub async fn check_candidate_source(conn: &mut sqlx::SqliteConnection, candidate: &str) -> Result<()> {
    let revoked: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM skill_candidate_sources e
        JOIN task_project_scopes p ON p.task_id=e.task_id WHERE e.candidate_id=? AND p.revoked=1)")
        .bind(candidate).fetch_one(conn).await.map_err(db_error)?;
    if revoked {
        return Err("候选来源的项目授权已撤销".into());
    }
    Ok(())
}

pub async fn propose(pool: &SqlitePool, data: &Path, scene: &str, draft: Draft) -> Result<()> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    insert_candidate(&mut tx, data, scene, draft, None).await?;
    tx.commit().await.map_err(db_error)
}

pub async fn insert_candidate(
    conn: &mut sqlx::SqliteConnection, data: &Path, scene: &str, draft: Draft, source_task: Option<&str>,
) -> Result<()> {
    let (name, _, _) =
        replay::skill_header(&draft.body).ok_or("需要有效的 SKILL.md 元数据和正文")?;
    let scope = (!draft.shared).then_some(scene);
    let id = match draft.id {
        Some(id) => id,
        None => {
            let id = store::id();
            sqlx::query(
                "INSERT INTO managed_skills(id,scene_id,name) VALUES(?,?,?) ON CONFLICT DO NOTHING",
            )
            .bind(id)
            .bind(scope)
            .bind(&name)
            .execute(&mut *conn)
            .await
            .map_err(db_error)?;
            sqlx::query_scalar("SELECT id FROM managed_skills WHERE scene_id IS ? AND name=?")
                .bind(scope)
                .bind(&name)
                .fetch_one(&mut *conn)
                .await
                .map_err(db_error)?
        }
    };
    let (current, old_name): (i64, String) =
        sqlx::query_as("SELECT revision,name FROM managed_skills WHERE id=? AND scene_id IS ?")
            .bind(&id)
            .bind(scope)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db_error)?
            .ok_or("技能不属于当前范围")?;
    if name != old_name {
        return Err("修订应沿用技能名称".into());
    }
    let before = if current > 0 {
        std::fs::read_to_string(file(data, scope, &id, current)).map_err(|_| "无法读取当前技能")?
    } else {
        String::new()
    };
    if before == draft.body {
        if source_task.is_some() {
            return Ok(());
        }
        return Err("候选内容与当前版本相同".into());
    }
    let candidate = store::id();
    let changed = sqlx::query(
        "INSERT INTO skill_candidates(id,skill_id,owner,base_rev,before,body) SELECT ?1,?2,?3,?4,?5,?6
        WHERE ?7 IS NULL OR NOT EXISTS(SELECT 1 FROM skill_candidates WHERE skill_id=?2 AND body=?6)",
    )
    .bind(&candidate)
    .bind(&id)
    .bind(scene)
    .bind(current)
    .bind(before)
    .bind(draft.body)
    .bind(source_task)
    .execute(&mut *conn)
    .await
    .map_err(db_error)?;
    if let Some(task) = source_task.filter(|_| changed.rows_affected() == 1) {
        sqlx::query("INSERT INTO skill_candidate_sources(candidate_id,task_id) VALUES(?,?)")
            .bind(&candidate).bind(task).execute(conn).await.map_err(db_error)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn extension_import_is_atomic_scoped_and_requires_replay() {
        let folder = tempfile::tempdir().unwrap();
        let pool = store::open(&folder.path().join("skills.sqlite")).await.unwrap();
        let path = folder.path().join("extension.json");
        let first = "---\nname: Notes\ndescription: Cite sources\nallowed-tools: [read_file]\n---\nCite source.";
        let second = "---\nname: Review\ndescription: Review notes\n---\nReview the notes.";
        let write_package = |skills: &[&str]| {
            std::fs::write(&path, serde_json::json!({
                "version": 1, "name": "Notes and review", "skills": skills,
            }).to_string()).unwrap();
        };
        write_package(&[first, first]);
        assert!(inspect_extension(&path).is_err());
        write_package(&[&first.replace("read_file", "unknown_tool")]);
        assert!(inspect_extension(&path).is_err());
        write_package(&[first, second]);
        let preview = inspect_extension(&path).unwrap();
        assert_eq!(preview.skills[0].tools, ["read_file"]);

        write_package(&[first]);
        assert!(import_extension(&pool, folder.path(), "code", &path, &preview.digest).await.is_err());
        assert!(revisions(&pool, "code").await.unwrap().is_empty());
        write_package(&[first, second]);
        assert_eq!(import_extension(&pool, folder.path(), "code", &path, &preview.digest).await.unwrap(), 2);
        let third = "---\nname: Checklist\ndescription: Make a checklist\n---\nList each item.";
        write_package(&[third, second]);
        let retry = inspect_extension(&path).unwrap();
        assert!(import_extension(&pool, folder.path(), "code", &path, &retry.digest).await.is_err());
        assert!(revisions(&pool, "docs").await.unwrap().is_empty());
        let revisions = revisions(&pool, "code").await.unwrap();
        assert_eq!(revisions.len(), 2);
        assert!(decide(&pool, folder.path(), "code", &revisions[0].id, "publish").await.is_err());
        assert!(index(&pool, folder.path(), "code").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn automatic_candidates_and_feedback_are_bound_to_their_evidence() {
        let root = tempfile::tempdir().unwrap();
        let pool = store::open(&root.path().join("skills.sqlite")).await.unwrap();
        let scene = store::scene(&pool, "code").await.unwrap();
        for task in ["first", "second"] {
            sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,status,identity_rev)
                VALUES(?,'code',?,'已验收交付','completed',1)")
                .bind(task).bind(&scene.session_id).execute(&pool).await.unwrap();
        }
        let body = "---\nname: 检查引用\ndescription: 复核引用与出处\n---\n检查引用与出处。";
        let mut tx = pool.begin().await.unwrap();
        for _ in 0..2 {
            insert_candidate(&mut tx, root.path(), "code", Draft { id:None, shared:false, body:body.into() }, Some("first"))
                .await.unwrap();
        }
        tx.commit().await.unwrap();
        assert!(revisions(&pool, "code").await.unwrap().is_empty());
        assert!(crate::confirmations::counts(&pool).await.unwrap().is_empty());
        let rows: Vec<Revision> = sqlx::query_as("SELECT c.id,c.skill_id,s.name,s.scene_id,c.base_rev,c.before,c.body,c.state,c.report,e.task_id AS source_task_id
            FROM skill_candidates c JOIN managed_skills s ON s.id=c.skill_id
            JOIN skill_candidate_sources e ON e.candidate_id=c.id WHERE c.owner='code'")
            .fetch_all(&pool).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source_task_id.as_deref(), Some("first"));
        assert!(decide(&pool, root.path(), "code", &rows[0].id, "publish").await.is_err());

        let skill_id = &rows[0].skill_id;
        sqlx::query("UPDATE managed_skills SET revision=1 WHERE id=?").bind(skill_id).execute(&pool).await.unwrap();
        set_regression_enabled(&pool, "code", true).await.unwrap();
        for task in ["first", "second"] {
            sqlx::query("INSERT INTO task_skill_usage(task_id,skill_id,name,revision) VALUES(?,?,?,1)")
                .bind(task).bind(skill_id).bind(&rows[0].name).execute(&pool).await.unwrap();
            assert!(crate::task_records::report_skill(&pool, "docs", &scene.session_id, task, skill_id, 1, "citation").await.is_err());
            let paused_now = crate::task_records::report_skill(&pool, "code", &scene.session_id, task, skill_id, 1, "citation").await.unwrap();
            assert_eq!(paused_now, task == "second");
            assert!(crate::task_records::report_skill(&pool, "code", &scene.session_id, task, skill_id, 1, "citation").await.is_err());
        }
        assert!(paused(&pool, "code", skill_id, "1").await.unwrap());
        assert!(!paused(&pool, "docs", skill_id, "1").await.unwrap());
        assert!(!paused(&pool, "code", skill_id, "2").await.unwrap());
        resume(&pool, "code", skill_id, 1).await.unwrap();
        assert!(!paused(&pool, "code", skill_id, "1").await.unwrap());
        let mut tx = pool.begin().await.unwrap();
        assert!(!pause_regressing_skill(&mut tx, "code", skill_id, 1, "citation").await.unwrap());
        tx.commit().await.unwrap();
        assert_eq!(review_signals(&pool, "code").await.unwrap()[0].tasks, 2);
        sqlx::query("DELETE FROM turns WHERE id='first'").execute(&pool).await.unwrap();
        assert!(revisions(&pool, "code").await.unwrap().is_empty());
        assert!(review_signals(&pool, "code").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn replay_gate_prevents_early_publication_and_rollback_restores_pointer() {
        let root = tempfile::tempdir().unwrap();
        let pool = store::open(&root.path().join("skills.sqlite"))
            .await
            .unwrap();
        let body = "---\nname: Notes\ndescription: Use a source\n---\nCite source.";
        propose(
            &pool,
            root.path(),
            "code",
            Draft {
                id: None,
                shared: false,
                body: body.into(),
            },
        )
        .await
        .unwrap();
        let rows = revisions(&pool, "code").await.unwrap();
        let row = &rows[0];
        decide(&pool, root.path(), "code", &row.id, "validate")
            .await
            .unwrap();
        assert!(decide(&pool, root.path(), "code", &row.id, "publish")
            .await
            .is_err());
        let digest = replay::digest("code", 0, "", body);
        sqlx::query(
            "INSERT INTO model_replays(scene_id,candidate_id,digest,report) VALUES('code',?,?,?)",
        )
        .bind(&row.id)
        .bind(digest)
        .bind(r#"{"passed":true}"#)
        .execute(&pool)
        .await
        .unwrap();
        decide(&pool, root.path(), "code", &row.id, "publish")
            .await
            .unwrap();
        assert_eq!(index(&pool, root.path(), "code").await.unwrap().len(), 1);
        assert!(index(&pool, root.path(), "docs").await.unwrap().is_empty());
        decide(&pool, root.path(), "code", &row.id, "rollback")
            .await
            .unwrap();
        assert!(index(&pool, root.path(), "code").await.unwrap().is_empty());
    }
}

pub async fn decide(
    pool: &SqlitePool,
    data: &Path,
    scene: &str,
    id: &str,
    action: &str,
) -> Result<()> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    let row:Revision=sqlx::query_as("SELECT c.id,c.skill_id,s.name,s.scene_id,c.base_rev,c.before,c.body,c.state,c.report FROM skill_candidates c JOIN managed_skills s ON s.id=c.skill_id WHERE c.owner=? AND c.id=?")
        .bind(scene).bind(id).fetch_optional(&mut *tx).await.map_err(db_error)?.ok_or("候选不存在")?;
    if matches!(action, "validate" | "publish") {
        check_candidate_source(&mut tx, id).await?;
    }
    let revision: i64 = sqlx::query_scalar("SELECT revision FROM managed_skills WHERE id=?")
        .bind(&row.skill_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?;
    let (next, report) = match (action, row.state.as_str()) {
        ("validate", "draft" | "validated" | "failed") => {
            let suite = replay::scene_cases(&mut *tx, scene).await?;
            if !suite.complete() { return Err("待补案例。请填写场景的四类回放材料".into()); }
            let mut report = replay::evaluate(
                scene,
                row.base_rev,
                &row.before,
                &row.body,
                true,
                revision == row.base_rev,
            );
            report.digest = suite.digest(scene, row.base_rev, &row.before, &row.body);
            let next = if report.passed { "validated" } else { "failed" };
            let json = serde_json::to_string(&report).map_err(|_| "无法保存回放报告")?;
            sqlx::query("UPDATE skill_candidates SET replay_digest=? WHERE id=?")
                .bind(report.digest)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            (next, Some(json))
        }
        ("publish", "validated") | ("rollback", "published") => {
            let rollback = action == "rollback";
            let expected = if rollback {
                sqlx::query_scalar::<_, Option<i64>>(
                    "SELECT applied_rev FROM skill_candidates WHERE id=?",
                )
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or("找不到已发布版本")?
            } else {
                row.base_rev
            };
            if revision != expected {
                return Err("技能基线已变化，请重新提案".into());
            }
            let recorded: Option<String> =
                sqlx::query_scalar("SELECT replay_digest FROM skill_candidates WHERE id=?")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db_error)?;
            if !rollback {
                let suite = replay::scene_cases(&mut *tx, scene).await?;
                if !suite.complete() { return Err("待补案例。请填写场景的四类回放材料".into()); }
                let digest = suite.digest(scene, row.base_rev, &row.before, &row.body);
                if recorded.as_deref() != Some(digest.as_str()) {
                    return Err("需要重新运行回放".into());
                }
                replay::require_model(
                    &mut tx,
                    scene,
                    id,
                    &digest,
                    true,
                )
                .await?;
            }
            let body = if rollback { &row.before } else { &row.body };
            let scope = row.scene_id.as_deref();
            let pointer = if body.is_empty() {
                0
            } else {
                let (_, description, _) = replay::skill_header(body).ok_or("技能正文格式无效")?;
                write_version(&mut tx, data, scope, &row.skill_id, &description, body).await?
            };
            let changed =
                sqlx::query("UPDATE managed_skills SET revision=? WHERE id=? AND revision=?")
                    .bind(pointer)
                    .bind(&row.skill_id)
                    .bind(revision)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            if changed.rows_affected() != 1 {
                return Err("技能版本已变化".into());
            }
            if !rollback {
                sqlx::query("UPDATE skill_candidates SET applied_rev=? WHERE id=?")
                    .bind(pointer)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_error)?;
            }
            (
                if rollback { "rolled-back" } else { "published" },
                row.report,
            )
        }
        ("reject", "draft" | "validated" | "failed") => ("rejected", row.report),
        _ => return Err("当前候选不支持此操作".into()),
    };
    sqlx::query("UPDATE skill_candidates SET state=?,report=? WHERE id=?")
        .bind(next)
        .bind(report)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,'技能版本',?)")
        .bind(scene)
        .bind(next)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

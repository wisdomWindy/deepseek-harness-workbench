use crate::store::{self, db_error, Result, Scene};
use serde::Serialize;
use sqlx::{SqliteConnection, SqlitePool};
use std::time::Duration;
use url::Url;

#[derive(Serialize, sqlx::FromRow)]
pub struct GlobalRules {
    pub revision: i64,
    pub body: String,
}

pub async fn global_rules<'a>(executor: impl sqlx::SqliteExecutor<'a>) -> Result<GlobalRules> {
    Ok(sqlx::query_as("SELECT revision,body FROM global_rule_revisions ORDER BY revision DESC LIMIT 1")
        .fetch_optional(executor).await.map_err(db_error)?
        .unwrap_or(GlobalRules { revision: 0, body: String::new() }))
}

pub fn authorizes(prompt: &str, quote: &str, global_rules: bool) -> bool {
    let quote = quote.trim();
    if quote.is_empty() || !prompt.contains(quote) || quote.starts_with(['>', '「', '“', '"', '`']) {
        return false;
    }
    let quote = quote.to_lowercase();
    let scope = ["全局", "所有场景", "所有会话", "每个场景", "跨场景", "以后都", "global", "all scenes", "all conversations"];
    let skills = ["技能", "skill"];
    let install = ["安装", "导入", "install", "import"];
    if global_rules {
        scope.iter().any(|word| quote.contains(word))
    } else {
        skills.iter().any(|word| quote.contains(word)) && install.iter().any(|word| quote.contains(word))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn conversation_configuration_publishes_versions_and_indexes_installed_skills() {
        let data = tempfile::tempdir().unwrap();
        let pool = store::open(&data.path().join("setup.sqlite")).await.unwrap();
        let scene = store::scene(&pool, "code").await.unwrap();
        let task = store::id();
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
            VALUES(?,?,?,'请更新全局规则并安装技能',1,'running')")
            .bind(&task).bind(&scene.id).bind(&scene.session_id).execute(&pool).await.unwrap();
        let first = update_rules(&pool, &scene, &task, 0, "append", "回答使用中文。").await.unwrap();
        let second = update_rules(&pool, &scene, &task, 0, "append", "引用文档时保留出处。").await.unwrap();
        assert_eq!(first.revision, 1);
        assert_eq!(second.revision, 2);
        assert_eq!(second.body, "回答使用中文。\n\n引用文档时保留出处。");
        assert_eq!(update_rules(&pool, &scene, &task, 0, "append", "回答使用中文。").await.unwrap().revision, 2);
        assert!(update_rules(&pool, &scene, &task, 1, "replace", "过期替换。").await.is_err());
        let body = "---\nname: test-install\ndescription: Verify the skill index.\n---\nKeep a reference to the source.\n";
        let installed = crate::managed_skills::install(&pool, data.path(), &scene, &task, true, body).await.unwrap();
        let found = crate::managed_skills::index(&pool, data.path(), "docs").await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, installed["id"].as_str().unwrap());
        assert!(found[0].auto_use);
        assert_eq!(crate::workspace::skill_body(&found[0]).unwrap(), body);
        let repeated = crate::managed_skills::install(&pool, data.path(), &scene, &task, true, body).await.unwrap();
        assert_eq!(repeated["id"], installed["id"]);
        assert_eq!(repeated["revision"], installed["revision"]);
        assert!(crate::managed_skills::install(&pool, data.path(), &scene, &task, true,
            &body.replace("source.", "archive.")).await.is_err());
    }

    #[test]
    fn github_skill_links_resolve_to_a_fixed_raw_origin() {
        let link = "https://github.com/owner/repo/tree/main/skills/fixture";
        let raw = "https://raw.githubusercontent.com/owner/repo/main/skills/fixture/SKILL.md";
        assert_eq!(github_file(&Url::parse(link).unwrap()).unwrap().as_str(), raw);
        assert!(github_file(&Url::parse(&link.replace("github.com", "other.example")).unwrap()).is_none());
    }
}

pub async fn check_direct_task(conn: &mut SqliteConnection, scene: &Scene, task: &str) -> Result<()> {
    let current: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM turns t
        JOIN scenes s ON s.id=t.scene_id
        LEFT JOIN scene_lifecycle l ON l.scene_id=s.id
        WHERE t.id=? AND t.scene_id=? AND t.session_id=? AND s.session_id=t.session_id
        AND t.status='running' AND coalesce(l.archived,0)=0
        AND NOT EXISTS(SELECT 1 FROM dispatch_runs d WHERE d.turn_id=t.id))")
        .bind(task).bind(&scene.id).bind(&scene.session_id).fetch_one(&mut *conn).await.map_err(db_error)?;
    if !current || !store::task_project_available(conn, task, scene).await? {
        return Err("只有当前会话中直接提交的任务可以修改规则或安装技能".into());
    }
    Ok(())
}

pub async fn update_rules(
    pool: &SqlitePool, scene: &Scene, task: &str, revision: i64, mode: &str, body: &str,
) -> Result<GlobalRules> {
    let body = body.trim();
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(db_error)?;
    check_direct_task(&mut tx, scene, task).await?;
    let current = global_rules(&mut *tx).await?;
    let next = match mode {
        "append" if !body.is_empty() => {
            let wrapped = format!("\n{}\n", current.body);
            if wrapped.contains(&format!("\n{body}\n")) {
                return Ok(current);
            }
            if current.body.is_empty() { body.to_owned() } else { format!("{}\n\n{body}", current.body) }
        }
        "replace" if !body.is_empty() => body.to_owned(),
        "clear" if body.is_empty() => String::new(),
        _ => return Err("请指定追加、替换或清空全局规则".into()),
    };
    if next == current.body {
        return Ok(current);
    }
    if mode != "append" && revision != current.revision {
        return Err("全局规则版本已变化，请先读取最新版本后重试".into());
    }
    if next.len() > 4096 || !crate::replay::clean(&next) {
        return Err("全局规则限 4 KiB，且不得包含凭据".into());
    }
    let revision = current.revision + 1;
    sqlx::query("INSERT INTO global_rule_revisions(revision,body) VALUES(?,?)")
        .bind(revision).bind(&next).execute(&mut *tx).await.map_err(db_error)?;
    store::audit_operation(&mut *tx, store::AuditOperation {
        scene: Some(&scene.id), action: "发布全局规则", actor: "agent", object: &revision.to_string(),
        risk: "write", task: Some(task), outcome: "applied", detail: mode,
    }).await?;
    tx.commit().await.map_err(db_error)?;
    Ok(GlobalRules { revision, body: next })
}

fn github_parts(url: &Url) -> Option<Vec<&str>> {
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty()
        || url.password().is_some() || url.query().is_some()
        || !matches!(url.host_str(), Some("github.com" | "raw.githubusercontent.com")) {
        return None;
    }
    let parts: Vec<_> = url.path_segments()?.filter(|part| !part.is_empty()).collect();
    (parts.len() >= 2).then_some(parts)
}

fn github_file(url: &Url) -> Option<Url> {
    let parts = github_parts(url)?;
    let (reference, path, folder) = match (url.host_str()?, parts.as_slice()) {
        ("github.com", [_, _, "blob" | "raw", reference, path @ ..]) if path.last() == Some(&"SKILL.md") =>
            (*reference, path, false),
        ("github.com", [_, _, "tree", reference, path @ ..]) => (*reference, path, true),
        ("raw.githubusercontent.com", [_, _, reference, path @ ..]) if path.last() == Some(&"SKILL.md") =>
            (*reference, path, false),
        _ => return None,
    };
    let mut path = path.to_vec();
    if folder {
        path.push("SKILL.md");
    }
    Url::parse(&format!("https://raw.githubusercontent.com/{}/{}/{reference}/{}",parts[0],parts[1],path.join("/"))).ok()
}

pub async fn download_skill(prompt: &str, target: &str) -> Result<String> {
    let requested = Url::parse(target).ok().filter(|_| target.len() <= 2048)
        .ok_or("请提供公开的 GitHub SKILL.md 文件或目录地址")?;
    let source = github_file(&requested).ok_or("请提供公开的 GitHub SKILL.md 文件或目录地址")?;
    let source_parts = github_parts(&source).ok_or("GitHub 技能地址无效")?;
    let requested_by_user = prompt.split(|ch: char| ch.is_whitespace()
            || "<>()[]`，。；、”。！？".contains(ch))
        .filter_map(|word| Url::parse(word.trim_end_matches([',', '.', ';'])).ok())
        .any(|url| {
            github_file(&url).as_ref() == Some(&source)
                || (url.host_str() == Some("github.com") && github_parts(&url).is_some_and(|parts|
                    parts.as_slice() == &source_parts[..2]))
        });
    if !requested_by_user {
        return Err("请在这条会话消息中指定技能文件、目录或所属 GitHub 仓库".into());
    }
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(12)).build().map_err(|_| "无法初始化技能下载")?;
    let mut response = client.get(source).send().await.map_err(|_| "无法下载 GitHub 技能")?;
    if !response.status().is_success() {
        return Err("GitHub 上的技能文件不可用".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| "读取 GitHub 技能失败")? {
        if bytes.len() + chunk.len() > 64 * 1024 {
            return Err("技能文件超过 64 KiB".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|_| "技能文件须为 UTF-8 文本".into())
}

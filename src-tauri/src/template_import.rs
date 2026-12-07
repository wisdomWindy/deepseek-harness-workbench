use crate::{
    store::{self, db_error, Result, Scene, TEMPLATES},
    workspace,
};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use std::path::Path;

#[derive(Deserialize)]
struct Config {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    panels: Vec<Panel>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Panel {
    #[serde(rename = "type")]
    kind: String,
    session_id: Option<String>,
}

#[derive(Serialize)]
pub struct Import {
    path: String,
    digest: String,
    name: String,
    template: String,
    identity: String,
    handoff: String,
    memories: Vec<Memory>,
    references: Vec<String>,
}

#[derive(Serialize)]
struct Memory {
    title: String,
    body: String,
    scope: &'static str,
}

fn optional(root: &Path, relative: &str) -> Option<String> {
    let path = workspace::resolve_at(root, relative).ok()?;
    workspace::read_target(&path, relative)
        .ok()
        .map(|file| file.body)
        .filter(|body| !body.trim().is_empty())
}

fn safe_label(value: &str) -> bool {
    !value.is_empty() && !value.contains(['/', '\\', ':', '\0']) && !value.ends_with(['.', ' '])
}

fn within(value: &str, limit: usize) -> &str {
    let mut end = value.len().min(limit);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

pub fn inspect(folder: &str) -> Result<Vec<Import>> {
    let canonical = workspace::select_root(folder)?;
    let root = Path::new(&canonical);
    let mut result = Vec::new();
    for dir in [
        "",
        "06-场景实例",
        "scenarios",
        "外壳/scenarios",
        "12-源码照搬/外壳/scenarios",
    ] {
        let Ok(path) = workspace::resolve_at(root, dir) else {
            continue;
        };
        let Ok(files) = std::fs::read_dir(path) else {
            continue;
        };
        for entry in files.flatten().take(250) {
            let Some(name) = entry
                .file_name()
                .into_string()
                .ok()
                .filter(|name| name.ends_with(".json"))
            else {
                continue;
            };
            let path = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            if let Ok(import) = read(root, &path) {
                if !result
                    .iter()
                    .any(|item: &Import| item.digest == import.digest)
                {
                    result.push(import);
                }
                if result.len() >= 32 {
                    return Ok(result);
                }
            }
        }
    }
    if result.is_empty() {
        return Err("未找到符合淋雨家格式的场景 JSON".into());
    }
    Ok(result)
}

fn read(root: &Path, relative: &str) -> Result<Import> {
    let text = optional(root, relative).ok_or("无法读取场景 JSON")?;
    let config: Config =
        serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|_| "场景 JSON 无效")?;
    if !safe_label(&config.id)
        || !safe_label(&config.name)
        || config.name.chars().count() > 60
        || config.panels.is_empty()
        || config.panels.len() > 64
    {
        return Err("场景名称或面板无效".into());
    }
    let template = if config
        .panels
        .iter()
        .any(|panel| panel.kind.starts_with("review-"))
    {
        "review"
    } else if config
        .panels
        .iter()
        .any(|panel| panel.kind == "view" || panel.kind == "embed")
    {
        "code"
    } else {
        "docs"
    };
    let dir = relative
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/"))
        .unwrap_or_default();
    let address = format!("{dir}{}-context.md", config.id);
    let identity = optional(root, &address).unwrap_or_else(|| {
        if config.description.is_empty() {
            TEMPLATES
                .iter()
                .find(|item| item.0 == template)
                .unwrap()
                .2
                .into()
        } else {
            config.description
        }
    });
    let mut handoff = String::new();
    let mut memories = Vec::new();
    let mut references = config
        .panels
        .into_iter()
        .filter_map(|panel| panel.session_id)
        .map(|id| format!("原会话 · {}", within(&id, 256)))
        .collect::<Vec<_>>();
    for prefix in ["", ".dsh/", "引擎数据/.dsh/", "12-源码照搬/引擎数据/.dsh/"] {
        let base = format!("{prefix}场景记忆/{}", config.name);
        let path = format!("{base}/场景私有记忆.md");
        let Some(private) = optional(root, &path) else {
            continue;
        };
        if let Some((_, section)) = private
            .split_once("当前交接\n")
            .or_else(|| private.split_once("当前交接\r\n"))
        {
            handoff = within(
                section.split("\n## ").next().unwrap_or(section).trim(),
                4096,
            )
            .into();
        }
        memories.push(Memory {
            title: "导入的场景私有记忆".into(),
            body: within(&private, 16 * 1024).into(),
            scope: "private",
        });
        if let Some(index) = optional(root, &format!("{base}/_文件索引.md")) {
            references.push(format!("原资产索引 · {}", within(&index, 4096)));
        }
        for sub in ["项目", "项目记忆"] {
            let base = format!("{base}/{sub}");
            let Ok(dir) = workspace::resolve_at(root, &base) else {
                continue;
            };
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten().take(16) {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !name.ends_with(".md") {
                    continue;
                }
                if let Some(body) = optional(root, &format!("{base}/{name}")) {
                    memories.push(Memory {
                        title: name.chars().take(100).collect(),
                        body: within(&body, 16 * 1024).into(),
                        scope: "project",
                    });
                }
            }
        }
        break;
    }
    let mut import = Import {
        path: relative.into(),
        digest: String::new(),
        name: config.name,
        template: template.into(),
        identity: within(&identity, 12000).into(),
        handoff,
        memories,
        references,
    };
    import.digest =
        workspace::hash(&serde_json::to_string(&import).map_err(|_| "无法计算导入摘要")?);
    Ok(import)
}

pub async fn commit(
    pool: &SqlitePool,
    data: &Path,
    folder: &str,
    relative: &str,
    digest: &str,
) -> Result<Scene> {
    let canonical = workspace::select_root(folder)?;
    let import = read(Path::new(&canonical), relative)?;
    if import.digest != digest {
        return Err("模板内容已变更，请重新预览".into());
    }
    let scene = store::id();
    let session = store::id();
    let layout = TEMPLATES
        .iter()
        .find(|item| item.0 == import.template)
        .unwrap()
        .3;
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("INSERT INTO scenes(id,name,template,session_id,identity,layout,handoff) VALUES(?,?,?,?,?,?,?)")
        .bind(&scene).bind(&import.name).bind(&import.template).bind(&session).bind(&import.identity).bind(layout)
        .bind(&import.handoff).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("INSERT INTO sessions(id,scene_id) VALUES(?,?)")
        .bind(&session)
        .bind(&scene)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    let mut memories = import.memories;
    if !import.references.is_empty() {
        memories.push(Memory {
            title: "原会话与资产引用".into(),
            body: import.references.join("\n\n"),
            scope: "private",
        });
    }
    for memory in memories {
        let id = store::id();
        workspace::save_memory_version(data, &id, 1, &memory.body)?;
        sqlx::query(
            "INSERT INTO memories(id,scene_id,scope,title,body,enabled) VALUES(?,?,?,?,?,0)",
        )
        .bind(&id)
        .bind(&scene)
        .bind(memory.scope)
        .bind(memory.title)
        .bind(&memory.body)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        sqlx::query("INSERT INTO memory_versions(memory_id,revision,body) VALUES(?,1,?)")
            .bind(id)
            .bind(memory.body)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    sqlx::query("INSERT INTO audit(scene_id,action,detail) VALUES(?,'导入场景模板',?)")
        .bind(&scene)
        .bind(relative)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    tx.commit().await.map_err(db_error)?;
    store::scene(pool, &scene).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_is_bound_to_content_and_import_creates_an_unbound_scene() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("scenarios");
        std::fs::create_dir_all(&directory).unwrap();
        let json = directory.join("example.json");
        std::fs::write(&json,r#"{"id":"example","name":"测试复盘","panels":[{"type":"review-doc"},{"type":"harness","sessionId":"upstream-123"}]}"#).unwrap();
        let definition = directory.join("example-context.md");
        std::fs::write(&definition, "# Identity").unwrap();
        let folder = root.path().to_str().unwrap();
        let list = inspect(folder).unwrap();
        let first = &list[0];
        let pool = store::open(&root.path().join("test.sqlite")).await.unwrap();
        std::fs::write(&definition, "# Changed").unwrap();
        assert!(commit(&pool, root.path(), folder, &first.path, &first.digest)
            .await
            .is_err());
        let list = inspect(folder).unwrap();
        let installed = commit(&pool, root.path(), folder, &list[0].path, &list[0].digest)
            .await
            .unwrap();
        assert_eq!(installed.identity, "# Changed");
        assert_eq!(installed.template, "review");
        assert!(installed.root.is_none());
        assert_ne!(installed.session_id, "upstream-123");
        let memory = store::memories(&pool, &installed.id).await.unwrap();
        assert!(!memory[0].enabled);
    }
}

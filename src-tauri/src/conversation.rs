use crate::store::{self, db_error, Result, Turn};
use serde::{Deserialize, Serialize, Serializer};
use sqlx::{FromRow, SqlitePool};
use std::{io::Write, path::Path};
use zip::{write::SimpleFileOptions, ZipWriter};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    ReadOnly,
    #[default]
    WorkspaceWrite,
    FullAccess,
}

impl Permission {
    fn name(self) -> &'static str {
        match self {
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
            Self::FullAccess => "full-access",
        }
    }

    pub fn allows(self, plan: bool, tool: &str) -> bool {
        if tool == "set_scene_layout" {
            return !plan;
        }
        if matches!(tool, "create_scene" | "update_project_presentation" | "update_scene_context" | "update_global_rules" | "install_skill" | "send_scene_dispatch" | "resolve_scene_dispatch" | "archive_scene_session") {
            return !plan && self != Self::ReadOnly;
        }
        if self != Self::ReadOnly && !plan {
            return true;
        }
        !matches!(
            tool,
            "save_artifact"
                | "operate_desktop"
                | "call_dsh_plugin_tool"
                | "list_dsh_plugin_tools"
                | "propose_patch"
                | "list_mcp_tools"
                | "call_mcp_tool"
        )
    }
}

#[derive(Clone, Deserialize, Serialize, FromRow)]
pub struct Preferences {
    pub permission: String,
    pub model: String,
    pub effort: String,
    pub goal: String,
    pub plan: bool,
    #[serde(default = "default_agent_preset")]
    pub agent_preset: String,
    #[sqlx(default)]
    #[serde(default)]
    pub preset_locked: bool,
    #[sqlx(skip)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_preset: Option<AgentPresetDraft>,
    pub summary: String,
    pub compact_turns: i64,
    #[serde(default)]
    pub compact_through: Option<String>,
    #[serde(default, skip_deserializing, serialize_with = "serialize_usage")]
    pub usage: Option<String>,
}

fn serialize_usage<S: Serializer>(
    usage: &Option<String>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    usage
        .as_deref()
        .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
        .serialize(serializer)
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            permission: "workspace-write".into(),
            model: "deepseek-flash".into(),
            effort: "high".into(),
            goal: String::new(),
            plan: false,
            agent_preset: default_agent_preset(),
            preset_locked: false,
            custom_preset: None,
            summary: String::new(),
            compact_turns: 0,
            compact_through: None,
            usage: None,
        }
    }
}

fn default_agent_preset() -> String { "standard".into() }

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentPresetDraft {
    pub name: String,
    pub instructions: String,
    pub tools: Vec<String>,
}

pub async fn import_agent_preset(pool: &SqlitePool, body: &str) -> Result<String> {
    let mut draft: AgentPresetDraft = serde_json::from_str(body).map_err(|_| "预设草稿需要 name、instructions 和 tools")?;
    draft.name = draft.name.trim().to_owned();
    draft.instructions = draft.instructions.trim().to_owned();
    if draft.name.is_empty() || draft.name.chars().count() > 60 || draft.name.contains(['\r','\n','\0'])
        || matches!(draft.name.as_str(), "标准模式" | "创造模式")
        || draft.instructions.is_empty() || draft.instructions.len() > 8192 || !crate::replay::clean(&draft.instructions)
        || draft.tools.len() > crate::engine::TOOLS.len()
        || draft.tools.iter().any(|tool| !crate::engine::TOOLS.contains(&tool.as_str()) || tool == "read_dsh_creation_guide")
    {
        return Err("预设名称、指令或工具清单无效".into());
    }
    draft.tools.sort_unstable();
    draft.tools.dedup();
    let tools = serde_json::to_string(&draft.tools).map_err(|_| "无法保存预设工具清单")?;
    sqlx::query_scalar("INSERT INTO custom_agent_presets(id,name,instructions,tools) VALUES(?,?,?,?)
        ON CONFLICT(name,instructions,tools) DO UPDATE SET name=excluded.name RETURNING id")
        .bind(format!("custom-{}", store::id())).bind(draft.name).bind(draft.instructions).bind(tools)
        .fetch_one(pool).await.map_err(db_error)
}

pub async fn agent_preset_list(pool: &SqlitePool) -> Result<Vec<serde_json::Value>> {
    let mut presets = vec![serde_json::json!({"id":"standard","label":"标准模式"}), serde_json::json!({"id":"cordis","label":"创造模式"})];
    let custom: Vec<(String, String)> = sqlx::query_as("SELECT id,name FROM custom_agent_presets ORDER BY name,id")
        .fetch_all(pool).await.map_err(db_error)?;
    presets.extend(custom.into_iter().map(|(id, name)|serde_json::json!({"id":id,"label":name})));
    Ok(presets)
}

async fn custom_preset(pool: &SqlitePool, id: &str) -> Result<Option<AgentPresetDraft>> {
    if matches!(id, "standard" | "cordis") { return Ok(None); }
    let (name, instructions, tools): (String, String, String) =
        sqlx::query_as("SELECT name,instructions,tools FROM custom_agent_presets WHERE id=?").bind(id)
            .fetch_optional(pool).await.map_err(db_error)?.ok_or("Agent 预设不可用")?;
    let tools = serde_json::from_str(&tools).map_err(|_| "Agent 预设工具清单无效")?;
    Ok(Some(AgentPresetDraft { name, instructions, tools }))
}

impl Preferences {
    pub fn permission(&self) -> Permission {
        match self.permission.as_str() {
            "read-only" => Permission::ReadOnly,
            "full-access" => Permission::FullAccess,
            _ => Permission::WorkspaceWrite,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    permission: Option<Permission>,
    #[serde(default)]
    acknowledge: bool,
    model: Option<String>,
    effort: Option<String>,
    goal: Option<String>,
    plan: Option<bool>,
    agent_preset: Option<String>,
}

pub async fn current(pool: &SqlitePool, session: &str) -> Result<Preferences> {
    let mut value: Preferences = sqlx::query_as("SELECT permission,model,effort,goal,plan,summary,compact_turns,compact_through,usage,agent_preset FROM conversation_preferences WHERE session_id=?")
        .bind(session).fetch_optional(pool).await.map_err(db_error)?.unwrap_or_default();
    value.preset_locked = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM turns WHERE session_id=? LIMIT 1)")
        .bind(session).fetch_one(pool).await.map_err(db_error)?;
    value.custom_preset = custom_preset(pool, &value.agent_preset).await?;
    Ok(value)
}

pub async fn update(
    pool: &SqlitePool,
    scene: &str,
    session: &str,
    change: Change,
) -> Result<Preferences> {
    let mut value = current(pool, session).await?;
    if let Some(preset) = change.agent_preset.filter(|preset| preset != &value.agent_preset) {
        if value.preset_locked {
            return Err("会话已开始。请在轮换后的新会话中选择 Agent 预设".into());
        }
        value.custom_preset = custom_preset(pool, &preset).await?;
        value.agent_preset = preset;
    }
    if let Some(permission) = change.permission {
        if permission == Permission::FullAccess
            && value.permission() != permission
            && !change.acknowledge
        {
            return Err("请确认启用完全权限模式。项目文件变更仍须逐次审批".into());
        }
        value.permission = permission.name().into();
        store::audit(pool, Some(scene), "会话权限", permission.name()).await?;
    }
    if let Some(model) = change.model {
        if !crate::engine::supported_model(&model) {
            return Err("模型不受支持".into());
        }
        value.model = model;
    }
    if let Some(effort) = change.effort {
        if !matches!(effort.as_str(), "off" | "high" | "max") {
            return Err("推理强度不受支持".into());
        }
        value.effort = effort;
    }
    if let Some(goal) = change.goal {
        if goal.len() > 8192 {
            return Err("目标超过 8 KB".into());
        }
        value.goal = goal.trim().into();
    }
    if let Some(plan) = change.plan {
        value.plan = plan;
    }
    save(pool, session, &value).await?;
    Ok(value)
}

pub async fn save(pool: &SqlitePool, session: &str, value: &Preferences) -> Result<()> {
    sqlx::query("INSERT INTO conversation_preferences(session_id,permission,model,effort,goal,plan,summary,compact_turns,compact_through,agent_preset) VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(session_id) DO UPDATE SET permission=excluded.permission,model=excluded.model,effort=excluded.effort,goal=excluded.goal,plan=excluded.plan,summary=excluded.summary,compact_turns=excluded.compact_turns,compact_through=excluded.compact_through,agent_preset=excluded.agent_preset")
        .bind(session).bind(&value.permission).bind(&value.model).bind(&value.effort).bind(&value.goal)
        .bind(value.plan).bind(&value.summary).bind(value.compact_turns).bind(&value.compact_through).bind(&value.agent_preset).execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub async fn turns(pool: &SqlitePool, scene: &str, session: &str) -> Result<Vec<Turn>> {
    sqlx::query_as("SELECT id,prompt,reply,status,error,activity,created_at FROM turns WHERE scene_id=? AND session_id=? ORDER BY rowid")
        .bind(scene).bind(session).fetch_all(pool).await.map_err(db_error)
}

pub async fn feedback(pool: &SqlitePool, session: &str, body: &str) -> Result<()> {
    if body.trim().is_empty() || body.len() > 8192 {
        return Err("请填写 8 KB 以内的反馈".into());
    }
    sqlx::query("INSERT INTO conversation_feedback(id,session_id,body) VALUES(?,?,?)")
        .bind(store::id())
        .bind(session)
        .bind(body.trim())
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}

pub async fn export(pool: &SqlitePool, scene: &str, session: &str, path: &Path) -> Result<()> {
    let turns = crate::attachments::history(pool, scene, session).await?;
    let feedback: Vec<(String, String)> = sqlx::query_as(
        "SELECT created_at,body FROM conversation_feedback WHERE session_id=? ORDER BY rowid",
    )
    .bind(session)
    .fetch_all(pool)
    .await
    .map_err(db_error)?;
    let body=serde_json::to_vec_pretty(&serde_json::json!({"sceneId":scene,"sessionId":session,"turns":turns,
        "feedback":feedback.into_iter().map(|(created,body)|serde_json::json!({"createdAt":created,"body":body})).collect::<Vec<_>>()
    })).map_err(|_| "无法编码会话日志")?;
    let parent = path.parent().ok_or("保存路径无效")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|_| "无法创建日志文件")?;
    let mut zip = ZipWriter::new(temporary.as_file_mut());
    zip.start_file("conversation.json", SimpleFileOptions::default())
        .map_err(|_| "无法创建 ZIP 日志")?;
    zip.write_all(&body).map_err(|_| "无法写入会话日志")?;
    zip.finish().map_err(|_| "无法完成会话日志")?;
    temporary
        .persist_noclobber(path)
        .map_err(|_| "无法保存日志，请选择未占用的文件名")?;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn imported_preset_is_deduplicated_and_keeps_its_session_binding() {
    let data = tempfile::tempdir().unwrap();
    let path = data.path().join("preferences.sqlite3");
    let pool = store::open(&path).await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    let draft = r#"{"name":"文档校对","instructions":"检查文档用语","tools":["read_file"]}"#;
    let preset = import_agent_preset(&pool, draft).await.unwrap();
    assert_eq!(import_agent_preset(&pool, draft).await.unwrap(), preset);
    let change = serde_json::from_value(serde_json::json!({"agentPreset":preset})).unwrap();
    let settings = update(&pool, &scene.id, &scene.session_id, change).await.unwrap();
    assert_eq!(settings.agent_preset, preset);
    assert_eq!(settings.custom_preset.unwrap().tools, ["read_file"]);
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status)
        VALUES('preset-turn',?,?,'检查文档',1,'queued')")
        .bind(&scene.id)
        .bind(&scene.session_id)
        .execute(&pool).await.unwrap();
    pool.close().await;

    let pool = store::open(&path).await.unwrap();
    let settings = current(&pool, &scene.session_id).await.unwrap();
    assert!(settings.preset_locked);
    assert_eq!(settings.agent_preset, preset);
    let change = serde_json::from_value(serde_json::json!({"agentPreset":"cordis"})).unwrap();
    assert!(update(&pool, &scene.id, &scene.session_id, change).await.is_err());
}

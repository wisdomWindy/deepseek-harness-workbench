use crate::{
    mcp,
    store::{self, Result, Scene},
    workspace,
};
#[cfg(windows)]
use crate::{process_guard::Process as RuntimeChild, runtime_session::Staging};
#[cfg(not(windows))]
use tokio::process::{Child as RuntimeChild, ChildStdin as RuntimeInput, ChildStdout as RuntimeOutput, Command};
#[cfg(windows)]
use tokio::net::windows::named_pipe::NamedPipeServer as RuntimePipe;
#[cfg(windows)]
type RuntimeInput = RuntimePipe;
#[cfg(windows)]
type RuntimeOutput = RuntimePipe;
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::ipc::Channel;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot, Mutex},
    time::{sleep_until, Instant},
};

pub const VERSION: &str = "0.2.2-rc.5";
pub const MAX_MODEL_REQUEST: usize = 4 * 1024 * 1024;
pub(crate) async fn ollama_port(pool: &SqlitePool) -> Result<u16> {
    let port: Option<i32> = sqlx::query_scalar("SELECT port FROM local_model_settings WHERE id=1")
        .fetch_optional(pool).await.map_err(store::db_error)?;
    u16::try_from(port.unwrap_or(11434)).ok().filter(|port| *port != 0).ok_or("Ollama 端口无效".into())
}

pub(crate) fn ollama_model(model: &str) -> Option<&str> {
    model.strip_prefix("ollama:").filter(|name| {
        !name.is_empty() && !name.to_ascii_lowercase().contains("cloud") && name.len() <= 120 &&
            name.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._:/-".contains(&byte))
    })
}

pub(crate) fn supported_model(model: &str) -> bool {
    matches!(model, "deepseek-flash" | "deepseek-v4-pro") || ollama_model(model).is_some()
}

pub(crate) async fn ollama_models(port: u16) -> Result<Vec<String>> {
    let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4)).build().map_err(|_| "无法初始化 Ollama 连接")?;
    let mut reply = client.get(format!("http://127.0.0.1:{port}/api/tags")).send().await
        .map_err(|_| "本机 Ollama 未运行或无法访问")?;
    if !reply.status().is_success() {
        return Err("Ollama 模型目录不可用".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await.map_err(|_| "无法读取 Ollama 模型目录")? {
        if bytes.len() + chunk.len() > 256 * 1024 {
            return Err("Ollama 模型目录超过读取上限".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let payload: Value = serde_json::from_slice(&bytes).map_err(|_| "Ollama 模型目录格式无效")?;
    let models = payload["models"].as_array().ok_or("Ollama 模型目录格式无效")?;
    let mut names = models.iter().filter(|entry| {
        ["remote_host", "remote_model"].iter().all(|key| entry[key].is_null() || entry[key] == "")
    }).filter_map(|entry| entry["name"].as_str())
        .filter(|name| ollama_model(&format!("ollama:{name}")).is_some())
        .map(str::to_owned).collect::<Vec<_>>();
    names.sort_unstable();
    names.dedup();
    names.truncate(100);
    Ok(names)
}
const TASK_TIME_LIMIT: Duration = Duration::from_secs(15 * 60);
const TASK_TOOL_LIMIT: u32 = 25;

fn scene_allows_tool(scene_id: &str, preset: &str, tool: &str) -> bool {
    if tool == "create_scene" { return scene_id == store::COMMAND_SCENE; }
    if tool == "read_dsh_creation_guide" { return preset == "cordis"; }
    scene_id != store::COMMAND_SCENE || (preset == "cordis" && tool == "save_artifact") || matches!(tool,
        "list_scene_collaboration" | "send_scene_dispatch" | "resolve_scene_dispatch" | "record_memory"
        | "update_global_rules" | "install_skill" | "search_skills")
}
const REPLY_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(1);
const MAX_RATE_LIMIT_WAIT: Duration = Duration::from_secs(5);
const STREAM_INTERRUPTED: &str = "DeepSeek 模型流中断";
const RUNTIME_EXITED: &str = "Harness 提前退出";
const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);

async fn count_model_request(pool: &SqlitePool, attempt: &str, model: &str) -> Result<()> {
    sqlx::query("INSERT INTO task_metrics(turn_id,model,requests) VALUES(?,?,1)
        ON CONFLICT(turn_id) DO UPDATE SET requests=requests+1")
        .bind(attempt).bind(model).execute(pool).await.map_err(store::db_error)?;
    Ok(())
}

fn off_peak_cost(model: &str, usage: &Value) -> Option<i64> {
    let (hit, miss, output) = match model {
        "deepseek-flash" => (3, 150, 600),
        "deepseek-v4-pro" => (22, 660, 1980),
        _ => return None,
    };
    let input_tokens = usage["inputTokens"].as_i64()?.max(0);
    let output_tokens = usage["outputTokens"].as_i64()?.max(0);
    let read = usage["cacheReadTokens"].as_i64().unwrap_or(0).max(0);
    let write = usage["cacheWriteTokens"].as_i64().unwrap_or(0).max(0);
    input_tokens.checked_add(write)?.checked_mul(miss)?
        .checked_add(read.checked_mul(hit)?)?
        .checked_add(output_tokens.checked_mul(output)?)
}

#[cfg(test)]
#[test]
fn cost_uses_metered_cache_read_cache_write_and_output_tokens() {
    let usage = json!({"inputTokens":100,"outputTokens":20,"cacheReadTokens":90,"cacheWriteTokens":10});
    assert_eq!(off_peak_cost("deepseek-flash", &usage), Some(28_770));
    assert_eq!(off_peak_cost("ollama:qwen3:4b", &usage), None);
    assert_eq!(off_peak_cost("deepseek-v4-pro", &json!({"inputTokens":100})), None);
}
pub(crate) const TOOLS: [&str; 24] = [
    "list_dsh_plugin_tools",
    "call_dsh_plugin_tool",
    "operate_desktop",
    "list_mcp_tools",
    "call_mcp_tool",
    "list_files",
    "read_file",
    "search_files",
    "save_artifact",
    "propose_patch",
    "search_skills",
    "load_skill",
    "set_scene_layout",
    "update_scene_context",
    "create_scene",
    "update_project_presentation",
    "update_global_rules",
    "install_skill",
    "list_scene_collaboration",
    "send_scene_dispatch",
    "resolve_scene_dispatch",
    "archive_scene_session",
    "read_dsh_creation_guide",
    "record_memory",
];

pub(crate) fn installed_packages() -> Value {
    serde_json::from_str::<Value>(include_str!("../../runtime/package.json"))
        .expect("checked runtime package manifest")["dependencies"].clone()
}

const BRIDGE_COMPONENT: &str = "workbench-bridge";

pub(crate) fn runtime_component(error: &str) -> String {
    error.split_once("node_modules/@deepseek-ai/")
        .and_then(|(_, path)| path.split_once('/'))
        .map(|(name, _)| format!("@deepseek-ai/{name}"))
        .filter(|name| installed_packages().get(name).is_some())
        .unwrap_or_else(|| BRIDGE_COMPONENT.to_owned())
}

pub(crate) async fn record_component(
    conn: &mut sqlx::SqliteConnection, component: &str, phase: &str, outcome: &str, issue: Option<&str>,
) -> Result<()> {
    sqlx::query("INSERT INTO runtime_component_checks(component,phase,outcome,issue) VALUES(?,?,?,?)
        ON CONFLICT(component,phase) DO UPDATE SET outcome=excluded.outcome,issue=excluded.issue,checked_at=excluded.checked_at")
        .bind(component).bind(phase).bind(outcome).bind(issue)
        .execute(conn).await.map_err(store::db_error)?;
    Ok(())
}

async fn record_loaded_components(pool: &SqlitePool, components: &Value, failed: Option<&str>) -> Result<()> {
    let packages = installed_packages();
    let known = |name: &str| name == BRIDGE_COMPONENT || packages.get(name).is_some();
    let Some(components) = components.as_array().filter(|items| items.len() <= packages.as_object().map_or(0, |items| items.len()) + 1) else {
        return Err("Harness 实际加载组件清单无效".into());
    };
    let mut seen = HashSet::new();
    let mut tx = pool.begin().await.map_err(store::db_error)?;
    for component in components {
        let name = component.as_str().filter(|name| known(name) && seen.insert(*name))
            .ok_or("Harness 实际加载组件清单不匹配")?;
        record_component(&mut tx, name, "load", "passed", None).await?;
    }
    if let Some(failed) = failed {
        if !known(failed) {
            return Err("Harness 报告了未声明的组件".into());
        }
        record_component(&mut tx, failed, "load", "failed", Some("任务初始化失败")).await?;
    } else if !seen.contains(BRIDGE_COMPONENT)
        || packages.as_object().is_some_and(|packages| packages.keys().any(|name|
            name != "@deepseek-ai/cordis-plugin-timer" && !seen.contains(name.as_str())))
    {
        return Err("Harness 实际加载组件与允许清单不匹配".into());
    }
    tx.commit().await.map_err(store::db_error)
}

fn verify_hello(message: &str) -> Result<()> {
    let hello: Value = serde_json::from_str(message).map_err(|_| "Harness 握手无效")?;
    if hello != json!({"kind":"hello","protocol":1,"version":VERSION,"tools":TOOLS,"packages":installed_packages()}) {
        return Err("Harness 版本、组件或能力清单不匹配".into());
    }
    Ok(())
}

#[derive(Serialize, serde::Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Event {
    pub task_id: String,
    pub scene_id: String,
    pub kind: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<i64>,
}

async fn record_stream_event(conn: &mut sqlx::SqliteConnection, event: &Event) -> Result<()> {
    sqlx::query("INSERT INTO task_stream_events(task_id,sequence,kind,text,offset) VALUES(?,?,?,?,?)")
        .bind(&event.task_id).bind(event.sequence).bind(&event.kind).bind(&event.text)
        .bind(event.offset.map(|offset| offset as i64))
        .execute(conn).await.map_err(store::db_error)?;
    Ok(())
}

pub async fn replay_stream(
    pool: &SqlitePool, scene_id: &str, session_id: &str, task_id: &str, after: i64,
) -> Result<Vec<Event>> {
    if after < 0 {
        return Err("流式事件游标无效".into());
    }
    let rows: Vec<(i64, String, String, i64)> = sqlx::query_as(
        "SELECT e.sequence,e.kind,e.text,e.offset FROM task_stream_events e
         JOIN turns t ON t.id=e.task_id AND t.scene_id=?1 AND t.session_id=?2
         WHERE e.task_id=?3 AND e.sequence>?4 ORDER BY e.sequence LIMIT 128",
    ).bind(scene_id).bind(session_id).bind(task_id).bind(after)
        .fetch_all(pool).await.map_err(store::db_error)?;
    Ok(rows.into_iter().map(|(sequence, kind, text, offset)| Event {
        task_id: task_id.into(), scene_id: scene_id.into(), kind, text,
        offset: Some(offset as usize), sequence: Some(sequence),
    }).collect())
}

#[cfg(test)]
#[tokio::test]
async fn stream_cursor_replays_missing_events_and_recovers_the_reply_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stream.sqlite");
    let pool = store::open(&path).await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,reply,identity_rev)
        VALUES('stream','code',?,'test','开始😀',1)")
        .bind(&scene.session_id).execute(&pool).await.unwrap();
    let mut conn = pool.acquire().await.unwrap();
    for (sequence, kind, text, offset) in [
        (1, "delta", "开始😀", 0), (2, "tool", "read_file · 完成", 0), (3, "delta", "继续", 4),
    ] {
        record_stream_event(&mut conn, &Event {
            task_id: "stream".into(), scene_id: "code".into(),
            kind: kind.into(), text: text.into(), offset: Some(offset), sequence: Some(sequence),
        }).await.unwrap();
    }
    drop(conn);
    let events = replay_stream(&pool, "code", &scene.session_id, "stream", 1).await.unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, "tool");
    assert_eq!(events[1].offset, Some(4));
    assert_eq!(events[1].sequence, Some(3));
    assert!(replay_stream(&pool, "docs", &scene.session_id, "stream", 0).await.unwrap().is_empty());
    assert!(replay_stream(&pool, "code", "other-session", "stream", 0).await.unwrap().is_empty());
    pool.close().await;
    let reopened = store::open(&path).await.unwrap();
    let (reply, status): (String, String) = sqlx::query_as("SELECT reply,status FROM turns WHERE id='stream'")
        .fetch_one(&reopened).await.unwrap();
    assert_eq!(reply, "开始😀继续");
    assert_eq!(status, "interrupted");
}

#[derive(Clone)]
pub struct Runtime {
    pub node: PathBuf,
    pub bridge: PathBuf,
}

impl Runtime {
    pub fn locate(resources: &Path) -> Self {
        let packaged = resources.join("runtime");
        let suffix = if cfg!(windows) { "node.exe" } else { "node" };
        if packaged.join("bridge.mjs").is_file() || !cfg!(debug_assertions) {
            return Self {
                node: packaged.join(suffix),
                bridge: packaged.join("bridge.mjs"),
            };
        }
        #[cfg(windows)]
        let packaged = Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime-dist");
        #[cfg(windows)]
        return Self { node: packaged.join(suffix), bridge: packaged.join("bridge.mjs") };
        #[cfg(not(windows))]
        Self {
            node: PathBuf::from(suffix),
            bridge: Path::new(env!("CARGO_MANIFEST_DIR")).join("../runtime/bridge.mjs"),
        }
    }

    pub fn ready(&self) -> bool {
        self.bridge.is_file() && (self.node.is_file() || cfg!(all(debug_assertions, not(windows))))
    }

    pub async fn prepare_session(&self, data: &Path, scene: &Scene, id: &str) -> Result<()> {
        let checked = self.clone();
        tokio::task::spawn_blocking(move || checked.verify())
            .await.map_err(|_| "无法核对运行时清单")??;
        #[cfg(windows)]
        let staging = Staging::prepare(data, id.into(), false)?;
        #[cfg(windows)]
        let (working, root) = (staging.scratch(), staging.root());
        #[cfg(not(windows))]
        let (working, root) = (data, data.join("dsh/sessions"));
        let (child, mut stdin, stdout) = self.start(working).await?;
        let mut stdout = BufReader::new(stdout).lines();
        let prepared = async {
            read_hello(&mut stdout).await?;
            let frame = json!({"method":"run","task":{
                "prepareOnly":true,"sessionRoot":root,"sessionId":id,"localId":id,
                "identity":scene.identity,"identityRev":scene.identity_rev,"handoff":"",
                "tools":[],"model":"deepseek-flash","prompt":"","memories":[]
            }});
            send_frame(&mut stdin, format!("{frame}\n").as_bytes(), "无法准备新会话").await?;
            let ready = stdout.next_line().await.map_err(|_| "无法读取运行时准备状态")?;
            let finished = stdout.next_line().await.map_err(|_| "无法读取运行时准备状态")?;
            let ready: Value = serde_json::from_str(ready.as_deref().unwrap_or("")).map_err(|_| "未收到新会话的运行时握手")?;
            let finished: Value = serde_json::from_str(finished.as_deref().unwrap_or("")).map_err(|_| "未收到新会话的保存结果")?;
            if ready["kind"] != "ready" || ready["agentPreset"] != "standard" || finished["kind"] != "finish" || finished["status"] != "completed" || finished["flushed"] != true {
                return Err("DSH 未能准备新会话".into());
            }
            Ok::<(), String>(())
        };
        let result = tokio::time::timeout(STARTUP_TIMEOUT, prepared).await;
        drop(stdin);
        let exited = finish_process(child).await?;
        result.map_err(|_| "准备新会话超时")??;
        if !exited {
            return Err(RUNTIME_EXITED.into());
        }
        #[cfg(windows)]
        tokio::task::spawn_blocking(move || staging.commit())
            .await.map_err(|_| "无法保存新运行时会话")??;
        Ok(())
    }

    pub(crate) fn verify(&self) -> Result<()> {
        if cfg!(all(debug_assertions, not(windows))) && !self.node.is_absolute() {
            return Ok(());
        }
        let directory = self.bridge.parent().ok_or("运行时目录无效")?;
        let manifest =
            std::fs::read(directory.join("inventory.json")).map_err(|_| "Harness 清单缺失")?;
        if format!("{:x}", Sha256::digest(&manifest)) != env!("WORKBENCH_RUNTIME_MANIFEST_SHA") {
            return Err("Harness 清单完整性检查失败".into());
        }
        let inventory: HashMap<String, String> =
            serde_json::from_slice(&manifest).map_err(|_| "Harness 清单无效")?;
        for (path, digest) in inventory {
            let bytes = std::fs::read(directory.join(&path))
                .map_err(|_| format!("Harness 资源缺失（{path}）"))?;
            if format!("{:x}", Sha256::digest(&bytes)) != digest {
                return Err(format!("Harness 资源完整性检查失败（{path}）"));
            }
        }
        Ok(())
    }

    async fn start(&self, working: &Path) -> Result<(RuntimeChild, RuntimeInput, RuntimeOutput)> {
        #[cfg(windows)]
        return tokio::time::timeout(STARTUP_TIMEOUT, RuntimeChild::launch(&self.node, &self.bridge, working))
            .await.map_err(|_| "隔离运行时启动超时")?;
        #[cfg(not(windows))]
        {
            use std::process::Stdio;
            let mut command = Command::new(&self.node);
            command.arg(&self.bridge).current_dir(working).env_clear().kill_on_drop(true)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            for name in ["SystemRoot", "WINDIR", "PATH", "PATHEXT", "TEMP", "TMP"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
            }
            command.env("DSH_HOME", working.join("dsh"));
            let mut child = command.spawn().map_err(|_| "无法启动 Harness 运行时，请检查安装或 Node.js")?;
            let stdin = child.stdin.take().ok_or("运行时输入管道不可用")?;
            let stdout = child.stdout.take().ok_or("运行时输出管道不可用")?;
            Ok((child, stdin, stdout))
        }
    }

    pub async fn probe(&self) -> Result<()> {
        let runtime = self.clone();
        tokio::task::spawn_blocking(move || runtime.verify()).await.map_err(|_| "无法核对运行时")??;
        let staging = tempfile::Builder::new().prefix("scene-dsh-probe-").tempdir()
            .map_err(|_| "无法创建运行时诊断目录")?;
        let (child, stdin, stdout) = self.start(staging.path()).await?;
        drop(stdin);
        let hello = read_hello(&mut BufReader::new(stdout).lines()).await;
        let exited = finish_process(child).await?;
        hello?;
        if !exited {
            return Err("Harness 组件无法加载".into());
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn prepares_a_persistent_empty_session_without_credentials() {
    let data = tempfile::tempdir().unwrap();
    let pool = store::open(&data.path().join("prepare.sqlite")).await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    let id = store::id();
    let runtime = Runtime::locate(data.path());
    runtime.prepare_session(data.path(), &scene, &id).await.unwrap();
    let path = data.path().join("dsh/sessions/_no-cwd").join(id).join("session.v4.jsonl");
    assert!(path.is_file());
}

async fn read_hello(stdout: &mut tokio::io::Lines<BufReader<RuntimeOutput>>) -> Result<()> {
    let frame = tokio::time::timeout(STARTUP_TIMEOUT, stdout.next_line()).await
        .map_err(|_| "Harness 握手超时")?.map_err(|_| "无法读取 Harness 握手")?
        .ok_or("Harness 启动失败")?;
    verify_hello(&frame)
}

async fn send_frame(stdin: &mut RuntimeInput, frame: &[u8], error: &'static str) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(3), stdin.write_all(frame)).await
        .map_err(|_| "运行时输入管道超时")?
        .map_err(|_| error.into())
}

async fn finish_process(mut child: RuntimeChild) -> Result<bool> {
    let exited = tokio::time::timeout(Duration::from_secs(3), child.wait()).await;
    #[cfg(windows)]
    child.stop().await.map_err(|_| "无法回收隔离运行时")?;
    #[cfg(not(windows))]
    if exited.is_err() {
        child.kill().await.map_err(|_| "无法回收运行时")?;
    }
    let Ok(status) = exited else { return Ok(false); };
    let status = status.map_err(|_| "无法读取运行时退出状态")?;
    #[cfg(not(windows))]
    let status = status.success();
    Ok(status)
}

struct RuntimeExchange {
    stdin: RuntimeInput,
    stdout: tokio::io::Lines<BufReader<RuntimeOutput>>,
    outbound: Option<(u64, tokio::task::JoinHandle<()>)>,
    #[cfg(windows)]
    flushed: bool,
}

impl Drop for RuntimeExchange {
    fn drop(&mut self) {
        if let Some((_, job)) = self.outbound.take() {
            job.abort();
        }
    }
}

struct RunOutput<'a> {
    reply: &'a mut String,
    history: &'a mut Vec<String>,
    archive: &'a mut Option<String>,
    memory: &'a mut Vec<String>,
}

pub async fn cloud_enabled(pool: &SqlitePool, scene_id: &str) -> Result<bool> {
    sqlx::query_scalar("SELECT coalesce((SELECT enabled FROM scene_cloud_access WHERE scene_id=?),1)")
        .bind(scene_id).fetch_one(pool).await.map_err(store::db_error)
}

#[derive(serde::Deserialize, Serialize, sqlx::FromRow)]
#[serde(rename_all = "camelCase")]
pub struct OutboundScope {
    pub include_history: bool,
    pub allow_tool_results: bool,
}

impl Default for OutboundScope {
    fn default() -> Self {
        Self { include_history: true, allow_tool_results: true }
    }
}

pub async fn outbound_scope(pool: &SqlitePool, task: &str) -> Result<OutboundScope> {
    Ok(sqlx::query_as("SELECT include_history,allow_tool_results FROM task_outbound_scope WHERE task_id=?")
        .bind(task).fetch_optional(pool).await.map_err(store::db_error)?.unwrap_or_default())
}

pub type Active = Arc<Mutex<HashMap<String, (String, oneshot::Sender<()>, Option<SteerControl>)>>>;

pub struct SteerControl {
    pub sender: mpsc::Sender<Vec<SteerMessage>>,
    pub scene: Scene,
    pub preferences: crate::conversation::Preferences,
    pub files: HashSet<String>,
    pub skills: HashSet<String>,
    pub connectors: Vec<mcp::Connector>,
}

pub struct SteerMessage {
    pub id: String,
    pub prompt: String,
    pub context: Vec<Value>,
    pub images: Vec<Value>,
    pub read_files: Vec<String>,
}

pub struct Run {
    pub runtime: Runtime,
    pub pool: SqlitePool,
    pub data: PathBuf,
    pub scene: Scene,
    pub id: String,
    pub key: String,
    pub model: String,
    pub prompt: String,
    pub attachment_context: Vec<Value>,
    pub attachment_images: Vec<Value>,
    pub files: HashSet<String>,
    pub write_files: HashSet<String>,
    pub skills: HashMap<String, workspace::Skill>,
    pub memories: Vec<String>,
    pub conversation: crate::conversation::Preferences,
    pub channel: Channel<Event>,
    pub ephemeral: bool,
    pub connectors: Vec<mcp::Connector>,
    pub approvals: mcp::Approvals,
}

impl Run {
    pub fn steer_channel(&self) -> (SteerControl, mpsc::Receiver<Vec<SteerMessage>>) {
        let (sender, receiver) = mpsc::channel(1);
        (SteerControl {
            sender,
            scene: self.scene.clone(),
            preferences: self.conversation.clone(),
            files: self.files.clone(),
            skills: self.skills.keys().cloned().collect(),
            connectors: self.connectors.clone(),
        }, receiver)
    }

    pub async fn draft(self, cancel: oneshot::Receiver<()>) -> Result<String> {
        let mut response = String::new();
        let mut history = Vec::new();
        let mut archive = None;
        match self
            .drive(cancel, None, RunOutput { reply: &mut response, history: &mut history, archive: &mut archive, memory: &mut Vec::new() })
            .await?
            .as_str()
        {
            "completed" if !response.trim().is_empty() => Ok(response.trim().to_string()),
            _ => Err("未收到有效的场景草稿".into()),
        }
    }
    fn publish(&self, kind: &str, text: &str) {
        let _ = self.channel.send(Event {
            task_id: self.id.clone(),
            scene_id: self.scene.id.clone(),
            kind: kind.into(),
            text: text.into(),
            offset: None,
            sequence: None,
        });
    }

    async fn approve_tool_result(&self, tool: &str, result: &Value) -> Result<bool> {
        if !model_payload_clean(result) {
            return Ok(false);
        }
        let bytes = result.to_string().len();
        if bytes > MAX_MODEL_REQUEST {
            return Ok(false);
        }
        let approval = mcp::Approval {
            id: store::id(), task_id: self.id.clone(), connector: "模型外发".into(),
            endpoint: "api.deepseek.com".into(), tool: tool.into(),
            arguments: json!({"结果":result,"总字节数":bytes}),
        };
        crate::confirmations::open_mcp(&self.pool, &self.scene.id, &self.id, &approval.id,
            "outbound", &format!("发送工具结果 · {tool}")).await?;
        let receiver = self.approvals.request(&self.scene.id, approval).await;
        self.publish("mcp-approval", "");
        let decision = tokio::time::timeout(Duration::from_secs(crate::confirmations::MCP_APPROVAL_SECONDS), receiver).await;
        if decision.is_err() {
            let mut conn = self.pool.acquire().await.map_err(store::db_error)?;
            crate::confirmations::close_live(&mut conn, Some(&self.id)).await?;
        }
        self.publish("mcp-approval", "");
        Ok(matches!(decision, Ok(Ok(true))) && cloud_enabled(&self.pool, &self.scene.id).await?)
    }

    async fn file_result_changed(&self, tool: &str, result: &Value) -> Result<bool> {
        let files = match tool {
            "read_file" => std::slice::from_ref(result),
            "search_files" => result.as_array().map(Vec::as_slice).unwrap_or_default(),
            _ => return Ok(false),
        };
        let snapshot: Vec<(String, String)> = sqlx::query_as("SELECT path,baseline FROM task_file_reviews WHERE task_id=?")
            .bind(&self.id).fetch_all(&self.pool).await.map_err(store::db_error)?;
        Ok(files.iter().any(|file| !snapshot.iter().any(|(path, baseline)| file["path"] == *path && file["baseline"] == *baseline)))
    }

    async fn tool(&self, name: &str, args: &Value, layout_rev: &mut i64, archive: &mut Option<String>) -> Result<Value> {
        if !scene_allows_tool(&self.scene.id, &self.conversation.agent_preset, name) || !self.conversation.permission().allows(self.conversation.plan, name) {
            return Err("本次会话权限不允许此工具".into());
        }
        if self.conversation.custom_preset.as_ref().is_some_and(|preset| !preset.tools.iter().any(|tool| tool == name)) {
            return Err("本次会话的预设未选择此工具".into());
        }
        if (ollama_model(&self.model).is_none() || name == "call_mcp_tool")
            && !cloud_enabled(&self.pool, &self.scene.id).await? {
            return Err("本场景的云端发送权限已撤销".into());
        }
        let string = |key| args[key].as_str().unwrap_or("");
        let mut current = store::scene(&self.pool, &self.scene.id).await?;
        if current.session_id != self.scene.session_id
            || !store::task_project_available(&self.pool, &self.id, &self.scene).await? {
            return Err("当前任务的会话绑定或文件授权已变化".into());
        }
        current.root.clone_from(&self.scene.root);
        let added_read_files: Vec<String> = if matches!(name, "list_files" | "search_files" | "read_file") {
            let paths: Vec<String> = sqlx::query_scalar("SELECT DISTINCT f.path FROM task_plan_read_files f
                JOIN task_plan_revisions r ON r.message_id=f.message_id WHERE r.task_id=? ORDER BY f.path")
                .bind(&self.id).fetch_all(&self.pool).await.map_err(store::db_error)?;
            paths.into_iter().filter(|path| !self.files.contains(path)).collect()
        } else {
            Vec::new()
        };
        match name {
            "list_dsh_plugin_tools" => {
                crate::dsh_extensions::run_plugin(&self.runtime, &self.data, json!({"action":"list"})).await
            }
            "call_dsh_plugin_tool" => {
                let revision = crate::dsh_extensions::profile_revision();
                let tool = string("tool");
                if tool.is_empty() || tool.len() > 128 || !tool.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)) {
                    return Err("DSH 插件工具名称无效".into());
                }
                let arguments: Value = serde_json::from_str(string("arguments")).map_err(|_| "DSH 插件参数须为 JSON 对象")?;
                mcp::check_arguments(&arguments)?;
                let approval = mcp::Approval {
                    id:store::id(), task_id:self.id.clone(), connector:"DSH 插件".into(),
                    endpoint:"隔离的工作台插件 profile".into(), tool:tool.into(), arguments:arguments.clone(),
                };
                crate::confirmations::open_mcp(&self.pool, &self.scene.id, &self.id, &approval.id,
                    "authorization", &format!("DSH 插件 · {tool}")).await?;
                let receiver = self.approvals.request(&self.scene.id, approval).await;
                self.publish("mcp-approval", "");
                if !matches!(tokio::time::timeout(Duration::from_secs(crate::confirmations::MCP_APPROVAL_SECONDS), receiver).await, Ok(Ok(true))) {
                    return Err("DSH 插件调用未获批准".into());
                }
                if ollama_model(&self.model).is_none() && !cloud_enabled(&self.pool, &self.scene.id).await? {
                    return Err("本场景的云端发送权限已撤销".into());
                }
                crate::dsh_extensions::run_plugin(&self.runtime, &self.data, json!({
                    "action":"call","tool":tool,"arguments":arguments,"revision":revision,
                })).await
            }
            "operate_desktop" => {
                let operation = match string("operation") {
                    "observe" => "读取窗口",
                    "type" => "输入文字",
                    "invoke" => "操作控件",
                    _ => return Err("桌面操作无效".into()),
                };
                let result = crate::dsh_extensions::desktop_for_task(
                    &self.runtime, &self.data, &self.pool, &self.scene.id, &self.id, args.clone(), |app, question| async move {
                    if crate::dsh_extensions::desktop_enabled(&self.pool, &self.scene.id).await != Ok(true) {
                        return false;
                    }
                    let action = if question == "cua-system-input" { "批准系统输入" } else { operation };
                    let approval = mcp::Approval {
                        id: store::id(), task_id: self.id.clone(), connector: "Windows Computer Use".into(),
                        endpoint: app, tool: action.into(), arguments: args.clone(),
                    };
                    if crate::confirmations::open_mcp(&self.pool, &self.scene.id, &self.id, &approval.id,
                        "desktop", &format!("桌面操作 · {action}")).await.is_err() {
                        return false;
                    }
                    let receiver = self.approvals.request(&self.scene.id, approval).await;
                    self.publish("mcp-approval", "");
                    let decision = tokio::time::timeout(Duration::from_secs(crate::confirmations::MCP_APPROVAL_SECONDS), receiver).await;
                    matches!(decision, Ok(Ok(true)))
                        && crate::dsh_extensions::desktop_enabled(&self.pool, &self.scene.id).await == Ok(true)
                        && (ollama_model(&self.model).is_some() || cloud_enabled(&self.pool, &self.scene.id).await == Ok(true))
                }).await;
                let mut conn = self.pool.acquire().await.map_err(store::db_error)?;
                crate::dsh_extensions::close_desktop_questions(&mut conn, &self.scene.id, Some(&self.id)).await?;
                result
            }
            "create_scene" => {
                let name = string("name").trim();
                let identity = string("identity").trim();
                if name.chars().any(char::is_control) || identity.is_empty()
                    || !crate::replay::clean(name) || !crate::replay::clean(identity)
                {
                    return Err("请提供有效的场景名称和身份卡".into());
                }
                let root_task: Option<String> = sqlx::query_scalar("SELECT root_id FROM task_attempts WHERE attempt_id=?")
                    .bind(&self.id).fetch_optional(&self.pool).await.map_err(store::db_error)?;
                let mut digest = Sha256::new();
                digest.update(b"create_scene\0");
                digest.update(root_task.as_deref().unwrap_or(&self.id).as_bytes());
                digest.update(b"\0");
                digest.update(name.to_lowercase().as_bytes());
                let bytes: [u8; 16] = digest.finalize()[..16].try_into().unwrap();
                let scene = store::create(&self.pool, store::NewScene {
                    id: uuid::Uuid::from_bytes(bytes).to_string(),
                    name: name.into(),
                    template: string("template").into(),
                    identity: identity.into(),
                    root: None,
                    layout: args["layout"].as_str().map(str::to_owned),
                }).await?;
                self.publish("scene-context", "");
                Ok(json!({"sceneId":scene.id,"name":scene.name,"template":scene.template}))
            }
            "update_global_rules" => {
                if !crate::agent_setup::authorizes(&self.prompt, string("quote"), true) {
                    return Err("需要本轮用户明确提出的全局规则要求".into());
                }
                let revision = args["revision"].as_i64().ok_or("缺少全局规则版本")?;
                let updated = crate::agent_setup::update_rules(
                    &self.pool, &current, &self.id, revision, string("mode"), string("body"),
                ).await?;
                self.publish("global-rules", "");
                Ok(json!(updated))
            }
            "install_skill" => {
                if !crate::agent_setup::authorizes(&self.prompt, string("quote"), false) {
                    return Err("需要本轮用户明确提出的技能安装要求".into());
                }
                let scope = match string("scope") {
                    "" | "shared" => true,
                    "scene" => false,
                    _ => return Err("技能范围须为 shared 或 scene".into()),
                };
                let target = string("target");
                let body = match string("source") {
                    "github" => {
                        let mut conn = self.pool.acquire().await.map_err(store::db_error)?;
                        crate::agent_setup::check_direct_task(&mut conn, &current, &self.id).await?;
                        drop(conn);
                        crate::agent_setup::download_skill(&self.prompt, target).await?
                    }
                    "workspace" if self.files.contains(target) => {
                        workspace::read_for_agent(&self.data, &current, target)?.body
                    }
                    "attachment" => {
                        let matches: Vec<Vec<u8>> = sqlx::query_scalar("SELECT content FROM composer_attachments
                            WHERE session_id=? AND turn_id=? AND name=? AND mime='text/plain' LIMIT 2")
                            .bind(&current.session_id).bind(&self.id).bind(target)
                            .fetch_all(&self.pool).await.map_err(store::db_error)?;
                        let [content] = matches.as_slice() else {
                            return Err("请指定本轮消息中唯一的 SKILL.md 文本附件".into());
                        };
                        std::str::from_utf8(content).map_err(|_| "技能附件须为 UTF-8 文本")?.to_owned()
                    }
                    _ => return Err("请选择本轮的工作区文件、文本附件或指定的 GitHub 技能来源".into()),
                };
                let result = crate::managed_skills::install(&self.pool, &self.data, &current, &self.id, scope, &body).await?;
                self.publish("skills-changed", "");
                Ok(result)
            }
            "update_project_presentation" => {
                let result = crate::project_presentation::update(&self.pool, &current, &self.id, args).await?;
                self.publish("project-presentation", "");
                Ok(result)
            }
            "update_scene_context" => {
                let identity = args["identity"].as_str().map(str::trim);
                let handoff = args["handoff"].as_str().map(str::trim);
                if (identity.is_none() && handoff.is_none())
                    || identity.is_some_and(|value| value.is_empty() || value.len() > 12000 || !crate::replay::clean(value))
                    || handoff.is_some_and(|value| value.len() > 4096 || !crate::replay::clean(value)) {
                    return Err("请提供有效的身份卡或交接内容".into());
                }
                let revision = store::update_scene_context(&self.pool, &current, identity, handoff).await?;
                self.publish("scene-context", "");
                Ok(json!({"identityRevision":revision}))
            }
            "list_scene_collaboration" => {
                let targets: Vec<(String, String)> = sqlx::query_as("SELECT s.id,s.name FROM scenes s
                    LEFT JOIN scene_lifecycle l ON l.scene_id=s.id WHERE s.id<>? AND s.id<>? AND coalesce(l.archived,0)=0
                    ORDER BY coalesce(l.position,s.rowid),s.rowid")
                    .bind(&current.id).bind(store::COMMAND_SCENE).fetch_all(&self.pool).await.map_err(store::db_error)?;
                let dispatches = crate::app::list_dispatches(&self.pool, &current.id, 8).await?;
                let mut result = json!({"currentSceneId":current.id,"targets":targets.into_iter().map(|(id,name)|json!({"id":id,"name":name})).collect::<Vec<_>>(),"dispatches":dispatches});
                if current.id == store::COMMAND_SCENE {
                    result["projects"] = json!(store::command_projects(&self.pool).await?);
                }
                Ok(result)
            }
            "send_scene_dispatch" => {
                let materials = string("materials");
                if !materials.is_empty() && !self.prompt.contains(materials) {
                    return Err("共享材料须是用户本轮消息中明确提供的原文".into());
                }
                if ![string("goal"), string("criteria"), materials].iter().all(|value| crate::replay::clean(value)) {
                    return Err("派单内容包含疑似凭据".into());
                }
                let receiver = store::scene(&self.pool, string("receiver")).await?;
                if receiver.id == store::COMMAND_SCENE {
                    return Err("请将派单发送给负责执行的场景".into());
                }
                let mut digest = Sha256::new();
                digest.update(self.id.as_bytes());
                digest.update(serde_json::to_vec(args).map_err(|_| "派单参数无法读取")?);
                let bytes: [u8; 16] = digest.finalize()[..16].try_into().unwrap();
                let id = uuid::Uuid::from_bytes(bytes).to_string();
                crate::app::send_dispatch(&self.pool, crate::app::Dispatch {
                    id: id.clone(), sender: current.id, receiver: receiver.id,
                    goal: string("goal").into(), criteria: string("criteria").into(), materials: materials.into(),
                    deadline: string("deadline").into(), budget: string("budget").into(),
                    status: "pending".into(), receipt: None, followup: None,
                }).await?;
                self.publish("scene-dispatch", "");
                Ok(json!({"dispatchId":id,"receiver":receiver.name,"status":"pending"}))
            }
            "resolve_scene_dispatch" => {
                if !crate::replay::clean(string("receipt")) {
                    return Err("回执包含疑似凭据".into());
                }
                crate::app::resolve_dispatch(&self.pool, current.id, string("id").into(), string("status").into(), string("receipt").into()).await?;
                self.publish("scene-dispatch", "");
                Ok(json!({"status":string("status")}))
            }
            "archive_scene_session" => {
                let handoff = string("handoff").trim();
                if handoff.is_empty() || handoff.len() > 4096 || !crate::replay::clean(handoff) {
                    return Err("请生成 4 KB 以内的有效交接摘要".into());
                }
                *archive = Some(handoff.into());
                Ok(json!("本轮成功后将保存待确认的交接草稿，请在会话归档中编辑或确认"))
            }
            "list_mcp_tools" => Ok(json!(self
                .connectors
                .iter()
                .map(|item| json!({"id":item.id,"name":item.name,"tools":item.tools}))
                .collect::<Vec<_>>())),
            "call_mcp_tool" => {
                let id = string("connectorId");
                let tool = string("tool");
                let arguments: Value = serde_json::from_str(string("arguments"))
                    .map_err(|_| "MCP 参数不是有效 JSON")?;
                mcp::check_arguments(&arguments)?;
                let snapshot = self
                    .connectors
                    .iter()
                    .find(|item| item.id == id)
                    .ok_or("本次任务未选择该连接器")?;
                let entry = mcp::authorized(&self.data, &self.scene.id, id, tool)?;
                if &entry != snapshot {
                    return Err("连接器授权已变化，请重新提交任务".into());
                }
                let approval = mcp::Approval {
                    id: store::id(),
                    task_id: self.id.clone(),
                    connector: entry.name.clone(),
                    endpoint: entry.destination().to_string(),
                    tool: tool.into(),
                    arguments: arguments.clone(),
                };
                let kind = if entry.program.is_some() { "authorization" } else { "outbound" };
                crate::confirmations::open_mcp(&self.pool, &self.scene.id, &self.id, &approval.id, kind,
                    &format!("{} · {tool}", entry.name)).await?;
                let receiver = self.approvals.request(&self.scene.id, approval).await;
                self.publish("mcp-approval", "");
                let allowed = tokio::time::timeout(Duration::from_secs(crate::confirmations::MCP_APPROVAL_SECONDS), receiver).await;
                if !matches!(allowed, Ok(Ok(true))) {
                    let mut conn = self.pool.acquire().await.map_err(store::db_error)?;
                    crate::confirmations::close_live(&mut conn, Some(&self.id)).await?;
                    return Err("MCP 调用未获批准或已超时".into());
                }
                if mcp::authorized(&self.data, &self.scene.id, id, tool)? != entry {
                    return Err("连接器授权已变化，请重新提交任务".into());
                }
                store::audit(
                    &self.pool,
                    Some(&self.scene.id),
                    "MCP 外发",
                    &format!("{} · {tool}", entry.destination()),
                )
                .await?;
                mcp::execute(&self.data, &entry, tool, arguments).await
            }
            "set_scene_layout" => {
                let layout = string("layout");
                let updated = store::set_layout(
                    &self.pool, &self.scene.id, &self.scene.session_id, *layout_rev, layout,
                ).await?;
                *layout_rev = updated.layout_rev;
                self.publish("layout", &updated.layout);
                Ok(json!({"message":"布局已应用","layout":updated.layout,"revision":updated.layout_rev}))
            }
            "search_skills" => {
                let query = string("query").trim().to_lowercase();
                if query.is_empty() {
                    return Err("需要提供检索词".into());
                }
                let mut matches: Vec<_> = self
                    .skills
                    .values()
                    .filter(|s| {
                        format!("{} {}", s.name, s.description)
                            .to_lowercase()
                            .contains(&query)
                    })
                    .collect();
                matches.sort_by(|left, right| {
                    let rank = |skill: &workspace::Skill| (skill.name.to_lowercase() != query, skill.name.to_lowercase());
                    rank(left).cmp(&rank(right)).then(left.id.cmp(&right.id))
                });
                let mut results = Vec::new();
                for skill in matches {
                    if workspace::skill_source_enabled(&self.pool, skill).await?
                        && !crate::managed_skills::paused(&self.pool, &self.scene.id, &skill.id, &skill.revision).await? {
                        results.push(skill);
                    }
                    if results.len() == 6 {
                        break;
                    }
                }
                Ok(json!(results))
            }
            "load_skill" => {
                let skill = self
                    .skills
                    .get(string("id"))
                    .filter(|s| s.revision == string("revision"))
                    .ok_or("该技能未获本次任务授权")?;
                if !workspace::skill_source_enabled(&self.pool, skill).await? {
                    return Err("此技能目录已移除".into());
                }
                if crate::managed_skills::paused(&self.pool, &self.scene.id, &skill.id, &skill.revision).await? {
                    return Err("该技能版本已在当前场景暂停".into());
                }
                let body = workspace::skill_body(skill)?;
                if !self.ephemeral {
                    crate::task_records::record_skill(&self.pool, &self.id, &self.scene.id, skill, &body).await?;
                }
                Ok(json!(body))
            }
            "list_files" => {
                let prefix = string("path");
                Ok(json!(self
                    .files
                    .iter()
                    .chain(added_read_files.iter())
                    .filter(|path| prefix.is_empty() || path.starts_with(&format!("{prefix}/")))
                    .collect::<Vec<_>>()))
            }
            "search_files" => {
                let needle = string("query").trim().to_lowercase();
                if needle.is_empty() || needle.len() > 512 {
                    return Err("请输入有效的搜索词".into());
                }
                let mut found = Vec::new();
                for path in self.files.iter().chain(added_read_files.iter()) {
                    let file = workspace::read_for_agent(&self.data, &current, path)?;
                    for (line, text) in file.body.lines().enumerate() {
                        if text.to_lowercase().contains(&needle) {
                            found.push(json!({"path":path,"line":line+1,"text":text.chars().take(300).collect::<String>(),"baseline":file.baseline}));
                            if found.len() == 24 {
                                return Ok(json!(found));
                            }
                        }
                    }
                }
                Ok(json!(found))
            }
            "read_dsh_creation_guide" => {
                let file = match string("topic") {
                    "presets" => "compositions.md",
                    "plugins" => "plugin-development.md",
                    "ui" => "ui-plugin.md",
                    "tools" => "tool-design.md",
                    _ => return Err("请选择有效的 DSH 指南主题".into()),
                };
                let path = self.runtime.bridge.parent().ok_or("运行时目录不可用")?
                    .join("node_modules/@deepseek-ai/dsh-agent-preset/skills/dsh-doc/references").join(file);
                let guide = std::fs::read_to_string(path).map_err(|_| "无法读取已安装的 DSH 指南")?;
                let offset = args["offset"].as_u64().unwrap_or(0).min(100_000) as usize;
                let mut remaining = guide.chars().skip(offset);
                let body: String = remaining.by_ref().take(4800).collect();
                let next = remaining.next().is_some().then(|| offset + body.chars().count());
                if file == "compositions.md" {
                    let tools: Vec<_> = TOOLS.iter().copied().filter(|tool| *tool != "read_dsh_creation_guide").collect();
                    return Ok(json!({"file":file,"body":body,"nextOffset":next,"workbenchToolIds":tools}));
                }
                Ok(json!({"file":file,"body":body,"nextOffset":next}))
            }
            "save_artifact" => {
                let name = string("name").trim();
                let body = string("body");
                if name.is_empty()
                    || name.chars().count() > 120
                    || name.contains(['\n', '\r', '\0', '/', '\\'])
                    || body.trim().is_empty()
                    || body.len() > 256 * 1024
                    || body.contains('\0')
                {
                    return Err("交付草稿的名称或内容无效".into());
                }
                let count =
                    sqlx::query_scalar::<_, i64>("SELECT count(*) FROM artifacts WHERE task_id=?")
                        .bind(&self.id)
                        .fetch_one(&self.pool)
                        .await
                        .map_err(store::db_error)?;
                if count >= 8 {
                    return Err("本次任务的交付草稿数量已达上限".into());
                }
                let digest = workspace::hash(body);
                sqlx::query("INSERT INTO artifacts(id,task_id,scene_id,name,body,digest) VALUES(?,?,?,?,?,?) ON CONFLICT(task_id,name) DO UPDATE SET body=excluded.body,digest=excluded.digest")
                    .bind(store::id()).bind(&self.id).bind(&self.scene.id).bind(name).bind(body).bind(&digest)
                    .execute(&self.pool).await.map_err(store::db_error)?;
                self.publish("artifact", name);
                Ok(json!({"name":name,"digest":digest}))
            }
            "read_file" | "propose_patch" => {
                let path = string("path");
                let allowed = if name == "read_file" {
                    self.files.contains(path) || added_read_files.iter().any(|file| file == path)
                } else {
                    self.write_files.contains(path)
                };
                if !allowed {
                    return Err("该文件未获本次任务授权".into());
                }
                let file = workspace::read_for_agent(&self.data, &current, path)?;
                if name == "read_file" {
                    return Ok(json!(file));
                }
                let body = string("body");
                if body.len() > 256 * 1024 || body.contains('\0') || body == file.body {
                    return Err("替换内容无效或没有变化".into());
                }
                let patch = store::id();
                let mut tx = self.pool.begin().await.map_err(store::db_error)?;
                if !store::task_project_available(&mut *tx, &self.id, &self.scene).await? {
                    return Err("当前任务的目录授权已撤销".into());
                }
                sqlx::query("INSERT INTO patches(id,scene_id,task_id,root,path,baseline,before,body) VALUES(?,?,?,?,?,?,?,?)")
                    .bind(&patch).bind(&self.scene.id).bind(&self.id).bind(&current.root).bind(path)
                    .bind(file.baseline).bind(file.body).bind(body).execute(&mut *tx).await.map_err(store::db_error)?;
                tx.commit().await.map_err(store::db_error)?;
                self.publish("pending", &patch);
                Ok(json!({"pending":patch}))
            }
            _ => Err("未登记的工具".into()),
        }
    }

    pub async fn execute(
        self, cancel: oneshot::Receiver<()>, steer: mpsc::Receiver<Vec<SteerMessage>>,
    ) -> (bool, Option<String>) {
        let mut reply = String::new();
        let mut history = Vec::new();
        let mut archive = None;
        let mut memory = Vec::new();
        let output = RunOutput { reply: &mut reply, history: &mut history, archive: &mut archive, memory: &mut memory };
        let (status, error) = match self.drive(cancel, Some(steer), output).await {
            Ok(status) => (status, None),
            Err(error) if matches!(error.as_str(), STREAM_INTERRUPTED | RUNTIME_EXITED) =>
                ("interrupted".into(), Some(error)),
            Err(error) => ("failed".into(), Some(error)),
        };
        let result: Result<()> = async {
            let mut tx = self.pool.begin().await.map_err(store::db_error)?;
            if status != "completed" {
                sqlx::query("UPDATE patches SET state='expired' WHERE task_id=? AND state='pending'")
                    .bind(&self.id).execute(&mut *tx).await.map_err(store::db_error)?;
            }
            crate::task_records::recover_steps(&mut tx, Some(&self.id)).await?;
            crate::confirmations::close_live(&mut tx, Some(&self.id)).await?;
            sqlx::query("UPDATE turns SET reply=?,status=?,error=?,activity=? WHERE id=?")
                .bind(&reply).bind(&status).bind(&error).bind(json!(history).to_string()).bind(&self.id)
                .execute(&mut *tx).await.map_err(store::db_error)?;
            let receipt = crate::task_records::record_dispatch_outcome(&mut tx, &self.id).await?;
            tx.commit().await.map_err(store::db_error)?;
            if receipt {
                self.publish("scene-dispatch", "");
            }
            Ok(())
        }.await;
        if result.is_ok() && status == "completed" && !self.ephemeral && !self.conversation.plan {
            memory.extend(crate::memory_retrieval::durable_user_statements(&self.prompt));
            let saved: Result<()> = async {
                let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await.map_err(store::db_error)?;
                crate::memory_retrieval::save_automatic(&mut tx, &self.data, &self.scene, &self.id, &memory).await?;
                tx.commit().await.map_err(store::db_error)
            }.await;
            if saved.is_err() {
                let _ = store::audit(&self.pool, Some(&self.scene.id), "自动记忆保存失败", &self.id).await;
            }
        }
        let _ = store::audit_operation(&self.pool, store::AuditOperation {
            scene: Some(&self.scene.id), action: "任务结束", actor: "host", object: &self.id,
            risk: "execution", task: Some(&self.id), outcome: &status, detail: "",
        }).await;
        if result.is_err() {
            self.publish("failed", "任务结果写入失败");
            (false, None)
        } else {
            self.publish(&status, error.as_deref().unwrap_or(""));
            (status == "completed", archive)
        }
    }

    async fn drive(
        &self,
        mut cancel: oneshot::Receiver<()>,
        steer: Option<mpsc::Receiver<Vec<SteerMessage>>>,
        output: RunOutput<'_>,
    ) -> Result<String> {
        let runtime = self.runtime.clone();
        tokio::task::spawn_blocking(move || runtime.verify())
            .await
            .map_err(|_| "无法核对运行时清单")??;
        #[cfg(windows)]
        let staging = {
            let (data, id, ephemeral) = (self.data.clone(), self.scene.session_id.clone(), self.ephemeral);
            tokio::task::spawn_blocking(move || Staging::prepare(&data, id, ephemeral))
                .await.map_err(|_| "无法准备运行时会话")??
        };
        #[cfg(windows)]
        let session_root = staging.root();
        #[cfg(windows)]
        let working = staging.scratch();
        #[cfg(not(windows))]
        let staging = if self.ephemeral {
            Some(tempfile::tempdir_in(&self.data).map_err(|_| "无法创建临时会话目录")?)
        } else {
            None
        };
        #[cfg(not(windows))]
        let session_root = staging
            .as_ref()
            .map(|dir| dir.path().join("sessions"))
            .unwrap_or_else(|| self.data.join("dsh/sessions"));
        #[cfg(not(windows))]
        let working = &self.data;
        let (child, stdin, stdout) = tokio::select! {
            biased;
            _ = &mut cancel => return Ok("cancelled".into()),
            launched = self.runtime.start(working) => launched?,
        };
        let mut exchange = RuntimeExchange {
            stdin,
            stdout: BufReader::new(stdout).lines(),
            outbound: None,
            #[cfg(windows)]
            flushed: false,
        };
        let result = self.exchange(&mut exchange, session_root, cancel, steer, output).await;
        #[cfg(windows)]
        let flushed = exchange.flushed;
        drop(exchange);
        let exited = finish_process(child).await?;
        #[cfg(windows)]
        {
            if result.as_deref() == Ok("completed") && (!flushed || !exited) {
                return Err(RUNTIME_EXITED.into());
            }
            if flushed && exited {
                tokio::task::spawn_blocking(move || staging.commit())
                    .await.map_err(|_| "无法保存运行时会话")??;
            }
        }
        #[cfg(not(windows))]
        let _ = exited;
        result
    }

    async fn exchange(
        &self,
        exchange: &mut RuntimeExchange,
        session_root: PathBuf,
        mut cancel: oneshot::Receiver<()>,
        mut steer: Option<mpsc::Receiver<Vec<SteerMessage>>>,
        output: RunOutput<'_>,
    ) -> Result<String> {
        let RuntimeExchange { stdin, stdout, outbound, #[cfg(windows)] flushed } = exchange;
        let RunOutput { reply, history, archive, memory } = output;
        tokio::select! {
            biased;
            _ = &mut cancel => return Ok("cancelled".into()),
            hello = read_hello(stdout) => hello?,
        }
        let desktop_allowed = !self.ephemeral && crate::dsh_extensions::desktop_ready(&self.runtime)
            && crate::dsh_extensions::desktop_enabled(&self.pool, &self.scene.id).await?;
        let tools: Vec<_> = TOOLS
            .iter()
            .copied()
            .filter(|name| {
                !self.ephemeral && scene_allows_tool(&self.scene.id, &self.conversation.agent_preset, name)
                    && self.conversation.permission().allows(self.conversation.plan, name)
                    && self.conversation.custom_preset.as_ref().is_none_or(|preset| preset.tools.iter().any(|tool| tool == name))
                    && match *name {
                        "list_files" | "read_file" | "search_files" => self.scene.root.is_some(),
                        "propose_patch" => !self.write_files.is_empty(),
                        "update_project_presentation" => self.scene.template == "code" && self.scene.root.is_some(),
                        "search_skills" | "load_skill" => true,
                        "list_mcp_tools" | "call_mcp_tool" => !self.connectors.is_empty(),
                        "operate_desktop" => desktop_allowed,
                        "record_memory" => !self.conversation.plan,
                        "list_dsh_plugin_tools" | "call_dsh_plugin_tool" => crate::dsh_extensions::has_enabled_plugins(&self.data),
                        _ => true,
                    }
            })
            .collect();
        let image_marker = format!("[workbench:image:{}]", self.id);
        let rules: Option<(i64, String)> = if self.ephemeral {
            None
        } else {
            sqlx::query_as("SELECT r.revision,r.body FROM task_rule_snapshots s
                JOIN global_rule_revisions r ON r.revision=s.revision WHERE s.turn_id=?")
                .bind(&self.id).fetch_optional(&self.pool).await.map_err(store::db_error)?
        };
        let scope = outbound_scope(&self.pool, &self.id).await?;
        let resume_checkpoint: bool = !self.ephemeral && sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM task_checkpoint_resumes WHERE task_id=?)")
            .bind(&self.id).fetch_one(&self.pool).await.map_err(store::db_error)?;
        let mut frame = json!({"method":"run","task":{
            "sessionRoot":session_root,"sessionId":self.scene.session_id,"identity":self.scene.identity,"identityRev":self.scene.identity_rev,
            "handoff":self.scene.handoff,"memories":self.memories,"tools":tools,"model":self.model,"prompt":self.prompt,
            "globalRules":rules.map(|(revision,body)|json!({"revision":revision,"body":body})),
            "localId":self.scene.session_id,"turnId":self.id,"conversation":self.conversation,
            "attachmentContext":self.attachment_context,"sceneLayout":self.scene.layout,
            "includeHistory":scope.include_history,
            "sceneLayoutRevision":self.scene.layout_rev,"scenePanels":store::scene_panels(&self.scene.template),
            "imageMarker":(!self.attachment_images.is_empty()).then_some(&image_marker)
        }}).to_string();
        frame.push('\n');
        tokio::select! {
            biased;
            _ = &mut cancel => return Ok("cancelled".into()),
            sent = send_frame(stdin, frame.as_bytes(), "提交任务失败") => sent?,
        }
        let mut stopped = false;
        let mut end = Instant::now() + if self.ephemeral { Duration::from_secs(90) } else { TASK_TIME_LIMIT };
        let mut tool_calls = 0;
        let mut last_checkpoint = Instant::now();
        let mut text_offset = 0usize;
        let mut stream_sequence = 0i64;
        let (model_limit, token_limit): (Option<u32>, Option<u32>) = if self.ephemeral {
            (None,None)
        } else {
            sqlx::query_as("SELECT model_calls,tokens FROM task_limits WHERE turn_id=?")
                .bind(&self.id).fetch_optional(&self.pool).await.map_err(store::db_error)?.unwrap_or((None,None))
        };
        let mut model_calls = 0;
        let mut total_tokens = 0u64;
        let mut layout_rev = self.scene.layout_rev;
        let (model_tx, mut model_rx) = mpsc::channel::<Value>(12);
        let mut pending_steers = HashMap::new();
        let mut steered_images = HashMap::<String, Vec<Value>>::new();
        let mut last_model_bytes = 0usize;
        let mut runtime_bound = false;
        loop {
            tokio::select! {
                biased;
                _ = &mut cancel, if !stopped => {
                    stopped = true;
                    if let Some((_, job)) = outbound.take() { job.abort(); }
                    end = Instant::now() + Duration::from_secs(3);
                    let _ = send_frame(stdin, b"{\"method\":\"cancel\"}\n", "无法取消运行时任务").await;
                }
                _ = sleep_until(end) => {
                    break if stopped { Ok("cancelled".into()) } else { Err("任务运行已超时".into()) };
                }
                batch = async { steer.as_mut().unwrap().recv().await }, if steer.is_some() && !stopped => {
                    let Some(batch) = batch else { steer = None; continue; };
                    let bytes: usize = batch.iter().map(|message| {
                        // Attachment metadata is encoded as JSON inside a text block.
                        json!(message.prompt).to_string().len()
                            + json!(json!(message.context).to_string()).to_string().len()
                            + json!(message.images).to_string().len() + 512
                    }).sum();
                    if last_model_bytes.saturating_add(bytes) > MAX_MODEL_REQUEST {
                        let mut tx = self.pool.begin().await.map_err(store::db_error)?;
                        for message in batch {
                            sqlx::query("UPDATE turns SET status='queued',error='插话超过本回合模型请求上限' WHERE id=? AND status='steering'")
                                .bind(&message.id).execute(&mut *tx).await.map_err(store::db_error)?;
                        }
                        tx.commit().await.map_err(store::db_error)?;
                        self.publish("queue-steered", "");
                        continue;
                    }
                    let messages: Vec<_> = batch.into_iter().map(|message| {
                        let marker = (!message.images.is_empty()).then(|| format!("[workbench:image:{}]", store::id()));
                        if let Some(marker) = &marker {
                            steered_images.insert(marker.clone(), message.images);
                        }
                        pending_steers.insert(message.id.clone(), message.read_files);
                        json!({"id":message.id,"prompt":message.prompt,"attachmentContext":message.context,"imageMarker":marker})
                    }).collect();
                    let request = json!({"method":"steer","messages":messages});
                    send_frame(stdin, format!("{request}\n").as_bytes(), "无法提交插话").await?;
                }
                frame = model_rx.recv(), if outbound.is_some() && !stopped => {
                    let Some(frame) = frame else { break Err("模型转发通道已关闭".into()); };
                    if outbound.as_ref().is_some_and(|(id,_)| frame["id"].as_u64() == Some(*id)) {
                        if frame["kind"] == "modelRetry" {
                            model_calls += 1;
                            if !self.ephemeral {
                                if !store::task_project_available(&self.pool, &self.id, &self.scene).await? {
                                    break Err("当前任务的目录授权已撤销".into());
                                }
                                count_model_request(&self.pool, &self.id, &self.model).await?;
                                let reduced = frame["reduced"] == true;
                                let provider = if ollama_model(&self.model).is_some() { "Ollama" } else { "DeepSeek" };
                                let stage = if reduced { "缩减早期历史" } else { "响应开始前" };
                                let reason = format!("{provider} · {stage}");
                                store::audit(&self.pool, Some(&self.scene.id), "模型请求重试", &reason).await?;
                                self.publish("model-retry", if reduced { "已缩减早期历史，正在重试" } else { "正在重试模型连接" });
                            }
                            continue;
                        }
                        if frame["kind"] == "modelEnd" {
                            outbound.take();
                            if let Some(error) = frame["error"].as_str() {
                                break Err(error.into());
                            }
                        }
                        send_frame(stdin, format!("{frame}\n").as_bytes(), "无法返回模型响应").await?;
                    }
                }
                line = stdout.next_line() => {
                    let Some(line) = line.map_err(|_| "读取运行时响应失败")? else {
                        break if stopped { Ok("cancelled".into()) } else { Err(RUNTIME_EXITED.into()) };
                    };
                    let value: Value = serde_json::from_str(&line).map_err(|_| "收到无效的运行时事件")?;
                    let string = |key| value[key].as_str().unwrap_or("");
                    if !runtime_bound && !matches!(string("kind"), "ready" | "finish" | "failure") {
                        break Err("Harness 尚未确认本次任务的注册能力".into());
                    }
                    match string("kind") {
                        "ready" if !runtime_bound => {
                            if value["tools"] != json!(tools) || value["agentPreset"] != self.conversation.agent_preset {
                                sqlx::query("INSERT INTO runtime_loading(id,state,checked_at) VALUES(1,'mismatch',CURRENT_TIMESTAMP)
                                    ON CONFLICT(id) DO UPDATE SET state=excluded.state,tools='[]',checked_at=excluded.checked_at")
                                    .execute(&self.pool).await.map_err(store::db_error)?;
                                break Err("Harness 实际注册能力与任务授权不匹配".into());
                            }
                            runtime_bound = true;
                            record_loaded_components(&self.pool, &value["components"], None).await?;
                            if !self.ephemeral {
                                sqlx::query("INSERT INTO runtime_loading(id,state,checked_at,tools) VALUES(1,'loaded',CURRENT_TIMESTAMP,?)
                                    ON CONFLICT(id) DO UPDATE SET state=excluded.state,checked_at=excluded.checked_at,tools=excluded.tools")
                                    .bind(value["tools"].to_string()).execute(&self.pool).await.map_err(store::db_error)?;
                            }
                        }
                        "steerClaim" if !stopped && !self.ephemeral => {
                            let ids: Vec<String> = serde_json::from_value(value["ids"].clone())
                                .map_err(|_| "插话消息标识无效")?;
                            let known = !ids.is_empty() && ids.iter().all(|id| pending_steers.contains_key(id));
                            let accepted = if known {
                                match accept_steers(&self.pool, &self.scene, &self.id, &ids, &self.files, &pending_steers).await {
                                    Ok(()) => true,
                                    Err(error) => {
                                        let mut tx = self.pool.begin().await.map_err(store::db_error)?;
                                        for id in &ids {
                                            sqlx::query("UPDATE turns SET status='queued',error=? WHERE id=? AND status='steering'")
                                                .bind(&error).bind(id).execute(&mut *tx).await.map_err(store::db_error)?;
                                        }
                                        tx.commit().await.map_err(store::db_error)?;
                                        self.publish("queue-blocked", &error);
                                        false
                                    }
                                }
                            } else {
                                false
                            };
                            if known {
                                for id in &ids { pending_steers.remove(id); }
                            }
                            let response = json!({"method":"steerResult","id":value["id"],"ok":accepted});
                            send_frame(stdin, format!("{response}\n").as_bytes(), "无法确认插话").await?;
                            if accepted { self.publish("queue-steered", ""); }
                        }
                        "model" if !stopped => {
                            let local = ollama_model(&self.model);
                            if !self.ephemeral && local.is_none() && !cloud_enabled(&self.pool,&self.scene.id).await? {
                                break Err("本场景的云端发送权限已撤销".into());
                            }
                            if !self.ephemeral {
                                if !store::task_project_available(&self.pool, &self.id, &self.scene).await? {
                                    break Err("当前任务的目录授权已撤销".into());
                                }
                                let invalid:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM dispatch_runs r
                                    JOIN dispatches d ON d.id=r.dispatch_id WHERE r.turn_id=? AND
                                    (d.status<>'pending' OR julianday(d.deadline)<=julianday('now')))")
                                    .bind(&self.id).fetch_one(&self.pool).await.map_err(store::db_error)?;
                                if invalid {break Err("派单已结束或超过截止时间".into());}
                            }
                            if model_limit.is_some_and(|limit| model_calls >= limit) {
                                break Err("已达到本次任务的模型调用预算".into());
                            }
                            if token_limit.is_some_and(|limit| total_tokens >= u64::from(limit)) {
                                break Err("已达到本次任务的 token 预算".into());
                            }
                            let id = value["id"].as_u64().ok_or("模型请求标识无效")?;
                            if outbound.is_some() { break Err("运行时提交了重叠的模型请求".into()); }
                            let body = string("body");
                            let mut payload: Value = serde_json::from_str(body).map_err(|_| "模型请求格式无效")?;
                            if body.len() > MAX_MODEL_REQUEST || payload["model"] != local.unwrap_or(&self.model) || payload["stream"] != true || !text_messages(&payload) {
                                break Err("模型请求超出本次任务的出站范围".into());
                            }
                            if (self.key.starts_with("sk-") && body.contains(&self.key))
                                || [&payload["system"], &payload["messages"]].into_iter().any(|value| !model_payload_clean(value))
                            {
                                store::audit(&self.pool, (!self.ephemeral).then_some(self.scene.id.as_str()),
                                    "模型请求已阻止", "请求包含疑似凭据").await?;
                                break Err("请求上下文含疑似凭据。请移除敏感内容，或在新会话继续。".into());
                            }
                            let client_key = self.key.clone();
                            let body = if self.attachment_images.is_empty() && steered_images.is_empty() {
                                body.to_string()
                            } else {
                                if !self.attachment_images.is_empty() {
                                    crate::attachments::add_request_images(&mut payload, &image_marker, &self.attachment_images)?;
                                }
                                for (marker, images) in &steered_images {
                                    crate::attachments::replace_request_images(&mut payload, marker, images)?;
                                }
                                payload.to_string()
                            };
                            if body.len() > MAX_MODEL_REQUEST { break Err("模型请求超过 4 MB".into()); }
                            last_model_bytes = body.len();
                            model_calls += 1;
                            let retry = model_limit.is_none_or(|limit| model_calls < limit);
                            let headers = value["headers"].clone();
                            let sender = model_tx.clone();
                            if !self.ephemeral {
                                count_model_request(&self.pool, &self.id, &self.model).await?;
                            }
                            let mut categories = if self.ephemeral {
                                vec!["独立请求材料"]
                            } else {
                                vec!["本次消息", "场景身份"]
                            };
                            if !self.ephemeral && scope.include_history { categories.push("会话历史"); }
                            if !self.ephemeral && !self.scene.handoff.is_empty() { categories.push("交接"); }
                            if !self.memories.is_empty() { categories.push("已选记忆"); }
                            if !self.attachment_context.is_empty() || !self.attachment_images.is_empty() { categories.push("已选附件"); }
                            if tool_calls > 0 { categories.push("本轮工具交互"); }
                            if !steered_images.is_empty() || !pending_steers.is_empty() { categories.push("插话材料"); }
                            let local_url = if local.is_some() {
                                Some(format!("http://127.0.0.1:{}", ollama_port(&self.pool).await?))
                            } else {
                                None
                            };
                            let destination = local_url.as_deref().unwrap_or("api.deepseek.com");
                            store::audit_operation(&self.pool, store::AuditOperation {
                                scene: (!self.ephemeral).then_some(self.scene.id.as_str()),
                                action: "模型请求", actor: "host", object: destination, risk: "outbound",
                                task: (!self.ephemeral).then_some(self.id.as_str()), outcome: "submitted",
                                detail: &format!("{destination} · {} 字节 · {} · {}",body.len(),self.model,categories.join("、")),
                            }).await?;
                            let reduced = (retry && model_calls==1 && !self.ephemeral)
                                .then(|| reduce_initial_model_history(&body)).flatten();
                            *outbound = Some((id, tokio::spawn(async move {
                                let failure = forward_model(id,client_key,body,headers,retry,reduced,&sender,local_url).await.err();
                                let _ = sender.send(json!({"kind":"modelEnd","id":id,"error":failure})).await;
                            })));
                        }
                        "modelCancel" => {
                            if outbound.as_ref().is_some_and(|(id,_)| value["id"].as_u64() == Some(*id)) {
                                if let Some((_,job)) = outbound.take() { job.abort(); }
                            }
                        }
                        "delta" if !stopped => {
                            let text = string("text");
                            if reply.len() + text.len() > 768*1024 { break Err("回复超出本地体量限制".into()); }
                            reply.push_str(text);
                            if !self.ephemeral && last_checkpoint.elapsed() >= REPLY_CHECKPOINT_INTERVAL {
                                sqlx::query("UPDATE turns SET reply=? WHERE id=? AND status='running'")
                                    .bind(&*reply).bind(&self.id).execute(&self.pool).await.map_err(store::db_error)?;
                                last_checkpoint = Instant::now();
                            }
                            if !self.ephemeral {
                                if text.is_empty() { continue; }
                                stream_sequence += 1;
                                let event = Event {
                                    task_id: self.id.clone(), scene_id: self.scene.id.clone(),
                                    kind: "delta".into(), text: text.into(), offset: Some(text_offset),
                                    sequence: Some(stream_sequence),
                                };
                                let mut conn = self.pool.acquire().await.map_err(store::db_error)?;
                                record_stream_event(&mut conn, &event).await?;
                                let _ = self.channel.send(event);
                                text_offset += text.encode_utf16().count();
                            }
                        }
                        "usage" => {
                            total_tokens = total_tokens.saturating_add(
                                value["inputTokens"].as_u64().unwrap_or_default()
                                    .saturating_add(value["outputTokens"].as_u64().unwrap_or_default())
                            );
                            let usage = json!({
                                "input":value["inputTokens"], "output":value["outputTokens"],
                                "cacheRead":value["cacheReadTokens"], "cacheWrite":value["cacheWriteTokens"],
                                "rate":value["rate"], "contextWindow":value["contextWindow"],
                            }).to_string();
                            if !self.ephemeral {
                                let mut tx = self.pool.begin().await.map_err(store::db_error)?;
                                sqlx::query("UPDATE task_metrics SET
                                    input_tokens=CASE WHEN ?1 IS NULL THEN input_tokens ELSE coalesce(input_tokens,0)+?1 END,
                                    output_tokens=CASE WHEN ?2 IS NULL THEN output_tokens ELSE coalesce(output_tokens,0)+?2 END
                                    WHERE turn_id=?3")
                                    .bind(value["inputTokens"].as_i64()).bind(value["outputTokens"].as_i64())
                                    .bind(&self.id).execute(&mut *tx).await.map_err(store::db_error)?;
                                if let Some(cost) = off_peak_cost(&self.model, &value) {
                                    sqlx::query("INSERT INTO task_cost_estimates VALUES(?,?,'2026-12-03')
                                        ON CONFLICT(turn_id) DO UPDATE SET off_peak_nano_usd=off_peak_nano_usd+excluded.off_peak_nano_usd")
                                        .bind(&self.id).bind(cost).execute(&mut *tx).await.map_err(store::db_error)?;
                                }
                                sqlx::query("INSERT INTO conversation_preferences(session_id,usage) VALUES(?,?) ON CONFLICT(session_id) DO UPDATE SET usage=excluded.usage")
                                    .bind(&self.scene.session_id).bind(&usage).execute(&mut *tx).await.map_err(store::db_error)?;
                                tx.commit().await.map_err(store::db_error)?;
                                self.publish("usage", &usage);
                            }
                        }
                        "tool" if !stopped => {
                            let tool = string("name");
                            let registered = TOOLS.contains(&tool);
                            let name = if registered { tool } else { "未登记的工具" };
                            if token_limit.is_some_and(|limit| total_tokens >= u64::from(limit)) {
                                break Err("已达到本次任务的 token 预算".into());
                            }
                            if tool_calls >= TASK_TOOL_LIMIT {
                                break Err(format!("已达到本次任务的 {TASK_TOOL_LIMIT} 次工具调用预算"));
                            }
                            tool_calls += 1;
                            let may_write = tools.contains(&name) && (matches!(name,
                                "call_mcp_tool" | "call_dsh_plugin_tool" | "propose_patch" | "save_artifact" | "set_scene_layout"
                                | "create_scene" | "update_project_presentation" | "update_scene_context"
                                | "update_global_rules" | "install_skill" | "send_scene_dispatch" | "resolve_scene_dispatch" | "archive_scene_session")
                                || (name == "operate_desktop" && matches!(value["args"]["operation"].as_str(), Some("type" | "invoke"))));
                            let operation = may_write.then(|| workspace::hash(&json!([name,value["args"]]).to_string()));
                            // Scene creation can return the existing scene from storage on replay.
                            let repeated = if let Some(operation) = operation.as_ref().filter(|_| resume_checkpoint && name != "create_scene") {
                                sqlx::query_scalar::<_,bool>("WITH RECURSIVE lineage(id) AS (
                                    SELECT parent_id FROM task_attempts WHERE attempt_id=?1
                                    UNION SELECT a.parent_id FROM task_attempts a JOIN lineage l ON l.id=a.attempt_id
                                )
                                SELECT EXISTS(SELECT 1 FROM task_completed_writes w JOIN lineage l ON l.id=w.task_id
                                    WHERE w.operation=?2 AND (w.patch_id IS NULL OR EXISTS(
                                        SELECT 1 FROM patches p WHERE p.id=w.patch_id AND p.state IN ('applied','backup-applied'))))")
                                    .bind(&self.id).bind(operation).fetch_one(&self.pool).await.map_err(store::db_error)?
                            } else { false };
                            if !self.ephemeral {
                                crate::task_records::start_step(&self.pool, &self.id, tool_calls, name, may_write && !repeated).await?;
                                self.publish("tool-running", "");
                                sqlx::query("UPDATE task_metrics SET tools=? WHERE turn_id=?")
                                    .bind(tool_calls).bind(&self.id).execute(&self.pool).await.map_err(store::db_error)?;
                            }
                            let tool_result = if repeated {
                                Ok(json!({"checkpointReused":true,"message":"原任务已完成同一操作，沿用检查点结果"}))
                            } else if tools.contains(&name) {
                                if name == "record_memory" {
                                    let quote = value["args"]["quote"].as_str().unwrap_or("");
                                    if let Some(statement) = crate::memory_retrieval::quoted_user_statement(&self.prompt, quote) {
                                        if memory.len() < 3 && !memory.contains(&statement) { memory.push(statement); }
                                        Ok(json!({"staged": true}))
                                    } else { Err("仅可记录本轮用户明确表达的长期约定".into()) }
                                } else if matches!(name, "call_mcp_tool" | "operate_desktop" | "list_dsh_plugin_tools" | "call_dsh_plugin_tool") {
                                    let outcome = tokio::select! {
                                        biased;
                                        _ = &mut cancel => None,
                                        _ = sleep_until(end) => break Err("任务运行已超时".into()),
                                        result = self.tool(name, &value["args"], &mut layout_rev, archive) => Some(result),
                                    };
                                    self.publish("mcp-approval", "");
                                    match outcome {
                                        Some(result) => result,
                                        None => break Ok("cancelled".into()),
                                    }
                                } else { self.tool(name, &value["args"], &mut layout_rev, archive).await }
                            } else { Err("该工具未启用".into()) };
                            let status = if tool_result.is_ok() { "完成" } else { "拒绝" };
                            let detail = format!("{name} · {status}");
                            history.push(detail.clone());
                            stream_sequence += 1;
                            let event = Event {
                                task_id: self.id.clone(), scene_id: self.scene.id.clone(),
                                kind: "tool".into(), text: detail.clone(), offset: Some(history.len() - 1),
                                sequence: Some(stream_sequence),
                            };
                            if !self.ephemeral {
                                let mut tx = self.pool.begin().await.map_err(store::db_error)?;
                                crate::task_records::finish_step(&mut tx, &self.id, tool_calls, name, &tool_result).await?;
                                if let (Some(operation), Ok(result)) = (&operation, &tool_result) {
                                    if !repeated && (name!="operate_desktop" || result["status"]!="choose-window") {
                                        sqlx::query("INSERT OR IGNORE INTO task_completed_writes(task_id,operation,patch_id) VALUES(?,?,?)")
                                            .bind(&self.id).bind(operation).bind(result["pending"].as_str())
                                            .execute(&mut *tx).await.map_err(store::db_error)?;
                                    }
                                }
                                record_stream_event(&mut tx, &event).await?;
                                sqlx::query("UPDATE turns SET reply=?,activity=? WHERE id=? AND status='running'")
                                    .bind(&*reply).bind(json!(history).to_string()).bind(&self.id)
                                    .execute(&mut *tx).await.map_err(store::db_error)?;
                                tx.commit().await.map_err(store::db_error)?;
                                last_checkpoint = Instant::now();
                            }
                            let _ = store::audit(&self.pool, Some(&self.scene.id), "工具调用", &detail).await;
                            let _ = self.channel.send(event);
                            let review_result = if let Ok(result) = &tool_result {
                                !scope.allow_tool_results || matches!(name, "call_mcp_tool" | "operate_desktop" | "call_dsh_plugin_tool")
                                    || self.file_result_changed(name, result).await?
                            } else { false };
                            let response = match tool_result {
                                Ok(ref result) if ollama_model(&self.model).is_none() && review_result && !self.ephemeral => {
                                    let approved = tokio::select! {
                                        biased;
                                        _ = &mut cancel => break Ok("cancelled".into()),
                                        _ = sleep_until(end) => break Err("任务运行已超时".into()),
                                        decision = self.approve_tool_result(name, result) => decision?,
                                    };
                                    if approved {
                                        json!({"method":"toolResult","id":value["id"],"ok":true,"value":result})
                                    } else {
                                        json!({"method":"toolResult","id":value["id"],"ok":false,"error":"工具结果未获模型外发批准"})
                                    }
                                }
                                Ok(result) => json!({"method":"toolResult","id":value["id"],"ok":true,"value":result}),
                                Err(error) => json!({"method":"toolResult","id":value["id"],"ok":false,"error":error}),
                            };
                            send_frame(stdin, format!("{response}\n").as_bytes(), "无法返回工具结果").await?;
                        }
                        "finish" => {
                            #[cfg(windows)]
                            { *flushed = value["flushed"] == true; }
                            break match (stopped,string("status")) {
                                (true, _) | (_, "cancelled") => Ok("cancelled".into()),
                                (_, "completed") => Ok("completed".into()),
                                _ => Err(error_message(string("code"))),
                            };
                        }
                        "failure" if !stopped => {
                            if !runtime_bound && value["components"].is_array() {
                                record_loaded_components(&self.pool, &value["components"], Some(string("component"))).await?;
                            }
                            break Err(error_message(string("code")));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

async fn accept_steers(pool: &SqlitePool, scene: &Scene, task: &str, ids: &[String], existing: &HashSet<String>, additions: &HashMap<String, Vec<String>>) -> Result<()> {
    let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.map_err(store::db_error)?;
    let active: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM turns WHERE id=? AND scene_id=? AND session_id=? AND status='running')")
        .bind(task).bind(&scene.id).bind(&scene.session_id).fetch_one(&mut *tx).await.map_err(store::db_error)?;
    if !active {
        return Err("当前任务已结束或会话已变化".into());
    }
    if !store::task_project_available(&mut *tx, task, scene).await? {
        return Err("当前任务的目录授权已撤销".into());
    }
    let previous_files: Vec<String> = sqlx::query_scalar("SELECT f.path FROM task_plan_read_files f
        JOIN task_plan_revisions r ON r.message_id=f.message_id WHERE r.task_id=?")
        .bind(task).fetch_all(&mut *tx).await.map_err(store::db_error)?;
    let additional = ids.iter().filter_map(|id| additions.get(id)).flatten();
    if existing.iter().chain(previous_files.iter()).chain(additional).collect::<HashSet<_>>().len() > 12 {
        return Err("任务文件范围超过 12 项，请分成独立任务".into());
    }
    for id in ids {
        if !store::task_project_available(&mut *tx, id, scene).await? {
            return Err("插话的项目授权已撤销".into());
        }
        let result = sqlx::query("UPDATE turns SET rowid=(SELECT max(rowid)+1 FROM turns),status='steered',error=NULL WHERE id=? AND scene_id=? AND session_id=? AND status='steering'")
            .bind(id).bind(&scene.id).bind(&scene.session_id).execute(&mut *tx).await.map_err(store::db_error)?;
        if result.rows_affected() != 1 {
            return Err("排队消息已变化".into());
        }
        sqlx::query("INSERT INTO task_plan_revisions(task_id,message_id,revision)
            SELECT ?1,?2,coalesce(max(revision),1)+1 FROM task_plan_revisions WHERE task_id=?1")
            .bind(task).bind(id).execute(&mut *tx).await.map_err(store::db_error)?;
        if let Some(files) = additions.get(id) {
            for path in files {
                sqlx::query("INSERT OR IGNORE INTO task_plan_read_files(message_id,path) VALUES(?,?)")
                    .bind(id).bind(path).execute(&mut *tx).await.map_err(store::db_error)?;
            }
        }
        sqlx::query("DELETE FROM queued_tasks WHERE turn_id=?")
            .bind(id).execute(&mut *tx).await.map_err(store::db_error)?;
    }
    tx.commit().await.map_err(store::db_error)
}

#[cfg(all(test, windows))]
#[tokio::test]
#[ignore = "sends only synthetic prompts using the configured DEEPSEEK_API_KEY"]
async fn official_model_persistent_sessions() {
    let key = std::env::var("DEEPSEEK_API_KEY").expect("development credential required");
    let data = tempfile::tempdir().unwrap();
    let pool = store::open(&data.path().join("test.sqlite3")).await.unwrap();
    let runtime = Runtime::locate(data.path());
    runtime.probe().await.unwrap();

    let run = |scene_id: &'static str, prompt: &'static str, stop_on_output: bool| {
        let (pool, runtime, data, key) = (pool.clone(), runtime.clone(), data.path().to_owned(), key.clone());
        async move {
            let scene = store::scene(&pool, scene_id).await.unwrap();
            let id = store::id();
            sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status) VALUES(?,?,?,?,?,'running')")
                .bind(&id).bind(scene_id).bind(&scene.session_id).bind(prompt).bind(scene.identity_rev)
                .execute(&pool).await.unwrap();
            let log = data.join("dsh/sessions/_no-cwd").join(&scene.session_id).join("session.v4.jsonl");
            let (cancel, receiver) = oneshot::channel();
            let cancel = std::sync::Mutex::new(Some(cancel));
            let channel = Channel::new(move |frame| {
                if stop_on_output && matches!(&frame, tauri::ipc::InvokeResponseBody::Json(json) if serde_json::from_str::<Value>(json).is_ok_and(|v| v["kind"] == "delta")) {
                    if let Some(cancel) = cancel.lock().unwrap().take() {
                        let _ = cancel.send(());
                    }
                }
                Ok(())
            });
            let task = Run {
                runtime, pool: pool.clone(), data, scene, id: id.clone(), key,
                model: "deepseek-flash".into(), prompt: prompt.into(),
                attachment_context: vec![], attachment_images: vec![], files: Default::default(), write_files: Default::default(),
                skills: Default::default(), memories: vec![],
                conversation: crate::conversation::Preferences { effort: "off".into(), ..Default::default() },
                channel, ephemeral: false, connectors: vec![], approvals: Default::default(),
            };
            let (_, messages) = task.steer_channel();
            let _ = task.execute(receiver, messages).await;
            let (status, reply, error): (String, String, Option<String>) = sqlx::query_as("SELECT status,reply,error FROM turns WHERE id=?")
                .bind(&id).fetch_one(&pool).await.unwrap();
            assert_eq!(status, if stop_on_output { "cancelled" } else { "completed" }, "{error:?}");
            (reply, log)
        }
    };
    let ((_, code_log), (_, docs_log)) = tokio::join!(
        run("code", "Remember that the exact token is APPLE-GARNET-352. Reply with OK only.", false),
        run("docs", "Write a numbered list of 80 colors with a full sentence about each one.", true),
    );
    let original = std::fs::read(&code_log).unwrap();
    assert!(!String::from_utf8_lossy(&original).contains("80 colors"));
    if let Ok(docs) = std::fs::read_to_string(docs_log) {
        assert!(!docs.contains("APPLE-GARNET-352"));
    }
    let (reply, resumed) = run("code", "Repeat the exact token I asked you to remember. Reply with the token only.", false).await;
    assert_eq!(reply.trim(), "APPLE-GARNET-352");
    assert_eq!(resumed, code_log);
    assert!(std::fs::read(code_log).unwrap().starts_with(&original));
}

#[cfg(test)]
#[tokio::test]
async fn ollama_task_uses_local_transport_without_cloud_permission() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let mock = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0; 4096];
        loop {
            let count = socket.read(&mut chunk).await.unwrap();
            assert!(count > 0);
            request.extend_from_slice(&chunk[..count]);
            if let Some(index) = request.windows(4).position(|part| part == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..index]).to_ascii_lowercase();
                let length = headers.lines().find_map(|line| line.strip_prefix("content-length: "))
                    .unwrap().parse::<usize>().unwrap();
                if request.len() >= index + 4 + length {
                    assert!(headers.starts_with("post /v1/messages http/1.1"));
                    assert!(!headers.contains("x-api-key:"));
                    assert!(!headers.contains("authorization:"));
                    let body: Value = serde_json::from_slice(&request[index + 4..index + 4 + length]).unwrap();
                    assert_eq!(body["model"], "qwen3:4b");
                    assert_eq!(body["stream"], true);
                    break;
                }
            }
        }
        let events = [
            json!({"type":"message_start","message":{"id":"m1","type":"message","role":"assistant","model":"qwen3:4b","content":[],"usage":{"input_tokens":10,"output_tokens":0}}}),
            json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"LOCAL_OK"}}),
            json!({"type":"content_block_stop","index":0}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn","stop_sequence":null},"usage":{"output_tokens":6}}),
            json!({"type":"message_stop"}),
        ];
        let body: String = events.into_iter().map(|event| format!("event: {}\ndata: {event}\n\n", event["type"].as_str().unwrap())).collect();
        let response = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        socket.write_all(response.as_bytes()).await.unwrap();
    });
    let reply = run_local_ollama_task(port, "qwen3:4b", "local task").await;
    assert_eq!(reply, "LOCAL_OK");
    mock.await.unwrap();
}

#[cfg(all(test, windows))]
#[tokio::test]
#[ignore = "requires a local Ollama server with qwen3:0.6b pulled"]
async fn live_ollama_inference() {
    let port = std::env::var("SCENE_WORKBENCH_TEST_OLLAMA_PORT")
        .unwrap_or_else(|_| "11434".into()).parse().unwrap();
    let model = "qwen3:0.6b";
    assert!(ollama_models(port).await.unwrap().iter().any(|name| name == model));
    let reply = run_local_ollama_task(port, model, "Reply with just the word WORKBENCH. /no_think").await;
    assert!(reply.contains("WORKBENCH"), "{reply:?}");
}

#[cfg(all(test, windows))]
async fn run_local_ollama_task(port: u16, model: &str, prompt: &str) -> String {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().to_path_buf();
    let pool = store::open(&data.join("ollama.sqlite")).await.unwrap();
    sqlx::query("INSERT INTO local_model_settings VALUES(1,?)").bind(i32::from(port))
        .execute(&pool).await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    let id = store::id();
    sqlx::query("INSERT INTO scene_cloud_access(scene_id,enabled) VALUES(?1,0) ON CONFLICT(scene_id) DO UPDATE SET enabled=0")
        .bind(&scene.id).execute(&pool).await.unwrap();
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status) VALUES(?,?,?,?,1,'running')")
        .bind(&id).bind(&scene.id).bind(&scene.session_id).bind(prompt).execute(&pool).await.unwrap();
    let run = Run {
        runtime:Runtime::locate(&data), pool:pool.clone(), data, scene, id:id.clone(),
        key:"sample-fixture".into(), model:format!("ollama:{model}"), prompt:prompt.into(),
        attachment_context:vec![], attachment_images:vec![], files:Default::default(), write_files:Default::default(),
        skills:Default::default(), memories:vec![], conversation:Default::default(),
        channel:Channel::new(|_|Ok(())), ephemeral:false, connectors:vec![], approvals:Default::default(),
    };
    let (_sender, receiver) = oneshot::channel();
    let (_, messages) = run.steer_channel();
    let (completed, _) = tokio::time::timeout(Duration::from_secs(90),
        run.execute(receiver, messages)).await.unwrap();
    let (reply,error): (String,Option<String>) = sqlx::query_as("SELECT reply,error FROM turns WHERE id=?")
        .bind(&id).fetch_one(&pool).await.unwrap();
    assert!(completed, "{error:?}");
    reply
}

#[cfg(test)]
#[tokio::test]
async fn command_scene_creates_once_across_attempts_and_binds_a_new_session() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().to_path_buf();
    let pool = store::open(&data.join("scene-creation.sqlite")).await.unwrap();
    store::ensure_command_scene(&pool).await.unwrap();
    let scene = store::scene(&pool, store::COMMAND_SCENE).await.unwrap();
    let mut run = Run {
        runtime: Runtime::locate(&data), pool: pool.clone(), data, scene,
        id: store::id(), key: String::new(), model: "ollama:test".into(),
        prompt: "创建一个资料归档场景".into(), attachment_context: vec![], attachment_images: vec![],
        files: Default::default(), write_files: Default::default(), skills: Default::default(), memories: vec![],
        conversation: Default::default(), channel: Channel::new(|_| Ok(())), ephemeral: false,
        connectors: vec![], approvals: Default::default(),
    };
    let args = json!({"name":"资料归档","template":"docs","identity":"整理资料，并在交付时注明出处。"});
    let mut rev = run.scene.layout_rev;
    let mut archive = None;
    run.conversation.permission = "read-only".into();
    assert!(run.tool("create_scene", &args, &mut rev, &mut archive).await.is_err());
    run.conversation.permission = "workspace-write".into();
    run.conversation.plan = true;
    assert!(run.tool("create_scene", &args, &mut rev, &mut archive).await.is_err());
    run.conversation.plan = false;
    assert!(!scene_allows_tool("docs", "standard", "create_scene"));

    let first_attempt = run.id.clone();
    let session = run.scene.session_id.clone();
    let insert_turn = "INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status) VALUES(?,?,?,?,1,?)";
    let mut conn = pool.acquire().await.unwrap();
    sqlx::query(insert_turn).bind(&first_attempt).bind(store::COMMAND_SCENE).bind(&session)
        .bind(&run.prompt).bind("failed").execute(&mut *conn).await.unwrap();
    crate::task_records::register_attempt(&mut conn, &first_attempt, None).await.unwrap();
    let first = run.tool("create_scene", &args, &mut rev, &mut archive).await.unwrap();
    let scene_id = first["sceneId"].as_str().unwrap();
    let created = store::scene(&pool, scene_id).await.unwrap();
    assert_ne!(created.session_id, session);
    assert!(created.root.is_none());
    assert_eq!(created.layout, "vertical");
    assert_eq!(created.identity, args["identity"].as_str().unwrap());
    assert_eq!(sqlx::query_scalar::<_, String>("SELECT scene_id FROM sessions WHERE id=?")
        .bind(&created.session_id).fetch_one(&pool).await.unwrap(), scene_id);

    run.id = store::id();
    sqlx::query(insert_turn).bind(&run.id).bind(store::COMMAND_SCENE).bind(&session)
        .bind(&run.prompt).bind("running").execute(&mut *conn).await.unwrap();
    crate::task_records::register_attempt(&mut conn, &run.id, Some(&first_attempt)).await.unwrap();
    let mut revised = args.clone();
    revised["identity"] = json!("一次重试生成的另一份身份卡。");
    assert_eq!(run.tool("create_scene", &revised, &mut rev, &mut archive).await.unwrap(), first);
    assert_eq!(store::scene(&pool, scene_id).await.unwrap().identity, created.identity);
}

#[cfg(test)]
#[tokio::test]
async fn agent_scene_tools_respect_scope_and_preserve_collaboration_receipts() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("app-data");
    std::fs::create_dir(&data).unwrap();
    let pool = store::open(&data.join("scene-tools.sqlite")).await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    let mut rev = scene.layout_rev;
    let mut archive = None;
    let mut run = Run {
        runtime: Runtime::locate(&data), pool: pool.clone(), data, scene,
        id: store::id(), key: String::new(), model: "deepseek-flash".into(),
        prompt: "转交用户允许共享的片段".into(), attachment_context: vec![], attachment_images: vec![],
        files: Default::default(), write_files: Default::default(), skills: Default::default(), memories: vec![],
        conversation: Default::default(), channel: Channel::new(|_| Ok(())), ephemeral: false,
        connectors: vec![], approvals: Default::default(),
    };
    let project = data_path_for_patch_fixture(folder.path());
    sqlx::query("UPDATE scenes SET root=? WHERE id='code'").bind(workspace::select_root(project.to_str().unwrap()).unwrap())
        .execute(&pool).await.unwrap();
    run.scene = store::scene(&pool, "code").await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    store::register_project(&mut tx, "code", run.scene.root.as_deref().unwrap()).await.unwrap();
    tx.commit().await.unwrap();
    run.conversation.permission = "full-access".into();
    run.files.insert("work.md".into());
    run.write_files.insert("work.md".into());
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev) VALUES(?,'code',?,'修改文档',1)")
        .bind(&run.id).bind(&run.scene.session_id).execute(&pool).await.unwrap();
    let proposal = run.tool("propose_patch", &json!({"path":"work.md","body":"新版"}), &mut rev, &mut archive).await.unwrap();
    assert!(proposal["pending"].is_string());
    assert_eq!(std::fs::read_to_string(project.join("work.md")).unwrap(), "原文");
    run.tool("update_scene_context", &json!({"handoff":"待检查资料"}), &mut rev, &mut archive).await.unwrap();
    let updated = store::scene(&pool, "code").await.unwrap();
    assert_eq!(updated.handoff, "待检查资料");
    assert_eq!(updated.identity, run.scene.identity);
    assert_eq!(updated.session_id, run.scene.session_id);
    let args = json!({"receiver":"docs","goal":"整理资料","criteria":"列明来源","materials":"私有片段"});
    assert!(run.tool("send_scene_dispatch", &args, &mut rev, &mut archive).await.is_err());
    let mut args = args;
    args["materials"] = json!("用户允许共享的片段");
    let first = run.tool("send_scene_dispatch", &args, &mut rev, &mut archive).await.unwrap();
    let retry = run.tool("send_scene_dispatch", &args, &mut rev, &mut archive).await.unwrap();
    assert_eq!(retry["dispatchId"], first["dispatchId"]);
    let receipt = json!({"id":first["dispatchId"],"status":"completed","receipt":"已列明来源"});
    assert!(run.tool("resolve_scene_dispatch", &receipt, &mut rev, &mut archive).await.is_err());
    run.scene = store::scene(&pool, "docs").await.unwrap();
    run.tool("resolve_scene_dispatch", &receipt, &mut rev, &mut archive).await.unwrap();
    let records = crate::app::list_dispatches(&pool, "code", 8).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].receipt.as_deref(), Some("已列明来源"));
    run.tool("archive_scene_session", &json!({"handoff":"保留协作结论"}), &mut rev, &mut archive).await.unwrap();
    assert_eq!(archive.as_deref(), Some("保留协作结论"));
    assert_eq!(store::scene(&pool, "docs").await.unwrap().session_id, run.scene.session_id);

    store::ensure_command_scene(&pool).await.unwrap();
    run.scene = store::scene(&pool, store::COMMAND_SCENE).await.unwrap();
    let command_session = run.scene.session_id.clone();
    store::ensure_command_scene(&pool).await.unwrap();
    assert_eq!(store::scene(&pool, store::COMMAND_SCENE).await.unwrap().session_id, command_session);
    assert!(store::archive_scene(&pool, store::COMMAND_SCENE, true).await.is_err());
    for tool in ["read_file", "propose_patch", "operate_desktop", "update_scene_context"] {
        assert!(run.tool(tool, &json!({}), &mut rev, &mut archive).await.is_err());
    }
    let index = run.tool("list_scene_collaboration", &json!({}), &mut rev, &mut archive).await.unwrap();
    assert_eq!(index["projects"][0]["sceneId"], "code");
    let routed = run.tool("send_scene_dispatch", &json!({
        "receiver":"docs","goal":"建立资料索引","criteria":"列明出处"
    }), &mut rev, &mut archive).await.unwrap();
    assert_eq!(crate::app::list_dispatches(&pool, "docs", 8).await.unwrap()[0].id, routed["dispatchId"]);
}

#[cfg(test)]
fn data_path_for_patch_fixture(data: &Path) -> PathBuf {
    let project = data.join("project");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join("work.md"), "原文").unwrap();
    project
}

#[cfg(test)]
#[tokio::test]
async fn steer_admission_is_atomic_and_recovered_on_restart() {
    let folder = tempfile::tempdir().unwrap();
    let db = folder.path().join("steer.sqlite");
    let pool = store::open(&db).await.unwrap();
    let project = data_path_for_patch_fixture(folder.path());
    std::fs::write(project.join("notes.md"), "追加的只读材料").unwrap();
    std::fs::write(project.join("write.md"), "现有输出").unwrap();
    let data = folder.path().join("app-data");
    std::fs::create_dir(&data).unwrap();
    let root = workspace::select_root(project.to_str().unwrap()).unwrap();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("UPDATE scenes SET root=? WHERE id='code'").bind(&root)
        .execute(&mut *tx).await.unwrap();
    store::register_project(&mut tx, "code", &root).await.unwrap();
    tx.commit().await.unwrap();
    let scene = store::scene(&pool, "code").await.unwrap();
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status) VALUES('parent',?,?,'initial',1,'running')")
        .bind(&scene.id).bind(&scene.session_id).execute(&pool).await.unwrap();
    for id in ["older-unselected", "first", "second", "interrupted"] {
        let status = if id == "older-unselected" { "queued" } else { "steering" };
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev,status) VALUES(?,?,?, ?,1,?)")
            .bind(id).bind(&scene.id).bind(&scene.session_id).bind(id).bind(status)
            .execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO queued_tasks(turn_id,payload) VALUES(?,'{}')")
            .bind(id).execute(&pool).await.unwrap();
    }
    let existing = HashSet::from(["work.md".into()]);
    let additions = HashMap::from([("first".into(), vec!["notes.md".into()])]);
    assert!(accept_steers(&pool, &scene, "parent", &["first".into(), "older-unselected".into()], &existing, &additions).await.is_err());
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM queued_tasks").fetch_one(&pool).await.unwrap();
    assert_eq!(count, 4);
    accept_steers(&pool, &scene, "parent", &["second".into(), "first".into()], &existing, &additions).await.unwrap();
    assert!(accept_steers(&pool, &scene, "parent", &["first".into()], &existing, &additions).await.is_err());
    let path: String = sqlx::query_scalar("SELECT path FROM task_plan_read_files WHERE message_id='first'")
        .fetch_one(&pool).await.unwrap();
    assert_eq!(path, "notes.md");
    let revisions: Vec<(i64,String)> = sqlx::query_as("SELECT revision,message_id FROM task_plan_revisions WHERE task_id='parent' ORDER BY revision")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(revisions, [(2, "second".into()), (3, "first".into())]);
    let details = crate::task_records::execution(&pool, &scene.id, &scene.session_id, "parent").await.unwrap();
    let details = serde_json::to_value(details).unwrap();
    assert_eq!(details["revisions"][0]["readFiles"], json!([]));
    assert_eq!(details["revisions"][1]["readFiles"], json!(["notes.md"]));
    let run = Run {
        runtime: Runtime::locate(&data), pool: pool.clone(), data,
        scene, id: "parent".into(), key: String::new(), model: "ollama:qwen3:4b".into(),
        prompt: "initial".into(), attachment_context: vec![], attachment_images: vec![],
        files: existing, write_files: HashSet::from(["write.md".into()]), skills: Default::default(), memories: vec![], conversation: Default::default(),
        channel: Channel::new(|_| Ok(())), ephemeral: false, connectors: vec![], approvals: Default::default(),
    };
    let mut rev = run.scene.layout_rev;
    let mut archive = None;
    let files = run.tool("list_files", &json!({}), &mut rev, &mut archive).await.unwrap();
    assert_eq!(files, json!(["work.md", "notes.md"]));
    let notes = run.tool("read_file", &json!({"path":"notes.md"}), &mut rev, &mut archive).await.unwrap();
    assert_eq!(notes["body"], "追加的只读材料");
    assert!(run.tool("read_file", &json!({"path":"write.md"}), &mut rev, &mut archive).await.is_err());
    assert!(run.tool("propose_patch", &json!({"path":"work.md","body":"修改"}), &mut rev, &mut archive).await.is_err());
    assert!(run.tool("propose_patch", &json!({"path":"notes.md","body":"修改"}), &mut rev, &mut archive).await.is_err());
    let patch = run.tool("propose_patch", &json!({"path":"write.md","body":"新输出"}), &mut rev, &mut archive).await.unwrap();
    assert!(patch["pending"].is_string());
    assert_eq!(std::fs::read_to_string(project.join("write.md")).unwrap(), "现有输出");
    drop(run);
    let sent: Vec<String> = sqlx::query_scalar("SELECT id FROM turns WHERE status='steered' ORDER BY rowid")
        .fetch_all(&pool).await.unwrap();
    assert_eq!(sent, ["second", "first"]);
    pool.close().await;
    let reopened = store::open(&db).await.unwrap();
    let pending: Vec<String> = sqlx::query_scalar("SELECT t.id FROM queued_tasks q JOIN turns t ON q.turn_id=t.id WHERE t.status='queued' ORDER BY q.rowid")
        .fetch_all(&reopened).await.unwrap();
    assert_eq!(pending, ["older-unselected", "interrupted"]);
}

fn text_messages(payload: &Value) -> bool {
    payload["messages"].as_array().is_some_and(|messages| {
        messages.iter().all(|message| {
            message["content"].is_string()
                || message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().all(|block| {
                        matches!(
                            block["type"].as_str(),
                            Some("text" | "thinking" | "redacted_thinking" | "tool_use")
                        ) || (block["type"] == "tool_result"
                            && (block["content"].is_string()
                                || block["content"].as_array().is_some_and(|parts| {
                                    parts.iter().all(|part| part["type"] == "text")
                                })))
                    })
                })
        })
    })
}

fn model_payload_clean(value: &Value) -> bool {
    match value {
        Value::String(text) => crate::replay::clean(text),
        Value::Array(values) => values.iter().all(model_payload_clean),
        Value::Object(values) => values.values().all(model_payload_clean),
        _ => true,
    }
}

#[cfg(test)]
#[test]
fn runtime_rejects_component_and_capability_drift() {
    let mut hello = json!({"kind":"hello","protocol":1,"version":VERSION,
        "packages":installed_packages(),"tools":TOOLS});
    assert!(verify_hello(&hello.to_string()).is_ok());
    let trusted = hello.clone();
    hello["packages"]["@deepseek-ai/dsh-agent"] = json!("0.0.0");
    assert!(verify_hello(&hello.to_string()).is_err());
    hello = trusted;
    hello["tools"].as_array_mut().unwrap().push(json!("unexpected_capability"));
    assert!(verify_hello(&hello.to_string()).is_err());
    assert!(!model_payload_clean(&json!([{"content":[{"type":"tool_result","content":"Authorization: Bearer QA synthetic"}]}])));
}

fn reduce_initial_model_history(body: &str) -> Option<String> {
    let mut payload: Value = serde_json::from_str(body).ok()?;
    let messages = payload.get_mut("messages")?.as_array_mut()?;
    let current = messages.last()?;
    if messages.len() < 2 || current["role"] != "user"
        || current["content"].as_array().is_some_and(|blocks| blocks.iter().any(|block| block["type"] == "tool_result"))
    {
        return None;
    }
    let current = current.clone();
    messages.clear();
    messages.push(current);
    Some(payload.to_string())
}

fn provider_context_overflow(body: &[u8]) -> bool {
    let Ok(data) = serde_json::from_slice::<Value>(body) else { return false };
    let error = &data["error"];
    let exceeded = [data["code"].as_str(), error["code"].as_str(), error["type"].as_str(), error["message"].as_str()]
        .into_iter().flatten().any(|value| {
            let value = value.to_ascii_lowercase();
            ["context_window_exceeded", "context_length_exceeded", "maximum context length",
                "maximum context window", "too long for the model context"]
                .iter().any(|pattern| value.contains(pattern))
        });
    exceeded
}

#[cfg(test)]
#[test]
fn context_shrink_keeps_the_latest_request_and_system_rules() {
    let payload = json!({"system":"identity","messages":[
        {"role":"user","content":"old"},{"role":"assistant","content":"reply"},
        {"role":"user","content":[{"type":"text","text":"latest"},{"type":"image"}]}
    ]});
    let reduced: Value = serde_json::from_str(&reduce_initial_model_history(&payload.to_string()).unwrap()).unwrap();
    assert_eq!(reduced["system"],payload["system"]);
    assert_eq!(reduced["messages"],json!([payload["messages"][2]]));
    assert!(reduce_initial_model_history(&reduced.to_string()).is_none());
    assert!(provider_context_overflow(br#"{"error":{"code":"context_length_exceeded"}}"#));
    assert!(!provider_context_overflow(br#"{"error":{"message":"invalid message"}}"#));
}

async fn forward_model(
    id: u64,
    key: String,
    body: String,
    headers: Value,
    retry: bool,
    reduced: Option<String>,
    output: &mpsc::Sender<Value>,
    local_url: Option<String>,
) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(90))
        .build()
        .map_err(|_| "模型连接初始化失败")?;
    let local = local_url.is_some();
    let endpoint = local_url.map_or_else(|| "https://api.deepseek.com/anthropic/v1/messages".into(), |url| format!("{url}/v1/messages"));
    let connection_error = if local { "本机 Ollama 连接失败" } else { "DeepSeek 官方端点连接失败" };
    let mut request = client
        .post(endpoint)
        .header("content-type", "application/json")
        .header("anthropic-version", "2023-06-01");
    if !local {
        request = request.header("x-api-key", key);
    }
    if let Some(beta) = headers["anthropic-beta"]
        .as_str()
        .filter(|value| !local && value.len() < 256)
    {
        request = request.header("anthropic-beta", beta);
    }
    let original = request.try_clone().ok_or("无法初始化模型请求")?.body(body);
    let mut response = original.try_clone().ok_or("无法初始化模型请求")?.send().await;
    let wait = match &response {
        Err(error) if error.is_connect() => Some(Duration::from_millis(500)),
        Ok(result) if result.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => result.headers()
            .get(reqwest::header::RETRY_AFTER).and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok()).map(Duration::from_secs)
            .filter(|value| *value <= MAX_RATE_LIMIT_WAIT),
        _ => None,
    };
    let wait = wait.filter(|_| retry);
    if let Some(wait) = wait {
        tokio::time::sleep(wait).await;
        output.send(json!({"kind":"modelRetry","id":id})).await.map_err(|_| "任务已结束")?;
        response = original.send().await;
    }
    let mut response = response.map_err(|_| connection_error)?;
    if let Some(reduced) = reduced.filter(|_| wait.is_none()
        && matches!(response.status().as_u16(), 400 | 413 | 422))
    {
        let status = response.status().as_u16();
        let mut error = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| STREAM_INTERRUPTED)? {
            if error.len() + chunk.len() > 32 * 1024 {
                return Err("DeepSeek 错误响应超过本地限制".into());
            }
            error.extend_from_slice(&chunk);
        }
        if provider_context_overflow(&error) {
            output.send(json!({"kind":"modelRetry","id":id,"reduced":true})).await.map_err(|_| "任务已结束")?;
            response = request.body(reduced).send().await.map_err(|_| connection_error)?;
        } else {
            output.send(json!({"kind":"modelHeaders","id":id,"status":status,"headers":{"content-type":"application/json"}}))
                .await.map_err(|_| "任务已结束")?;
            output.send(json!({"kind":"modelChunk","id":id,"bytes":error})).await.map_err(|_| "任务已结束")?;
            return Ok(());
        }
    }
    let status = response.status().as_u16();
    if !(200..=599).contains(&status) || (300..400).contains(&status) {
        return Err("模型端点返回了重定向或无效状态".into());
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json");
    output.send(json!({"kind":"modelHeaders","id":id,"status":status,"headers":{"content-type":content_type}})).await.map_err(|_| "任务已结束")?;
    while let Some(chunk) = response.chunk().await.map_err(|_| STREAM_INTERRUPTED)? {
        for block in chunk.chunks(4096) {
            output
                .send(json!({"kind":"modelChunk","id":id,"bytes":block}))
                .await
                .map_err(|_| "任务已结束")?;
        }
    }
    Ok(())
}

fn error_message(code: &str) -> String {
    match code {
        "AUTH" | "INVALID_CREDENTIAL" | "MISSING_CREDENTIAL" => "DeepSeek 凭据缺失、无效或无权访问".into(),
        "QUOTA" | "HTTP_402" => "DeepSeek 余额或额度不足".into(),
        "RATE_LIMIT" | "HTTP_429" => "DeepSeek 正在限流，请稍后重试".into(),
        "CONTEXT_WINDOW_EXCEEDED" => "本次请求超出模型的上下文容量，可压缩会话或减少引用材料".into(),
        "HTTP_404" => "当前 DeepSeek 模型不可用，请检查设置中的模型目录".into(),
        "SERVER" => "DeepSeek 服务暂时无法完成此请求".into(),
        "RUNTIME_ERROR" | "" => "Harness 未能完成本次任务".into(),
        _ if code.len() < 65 && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
            format!("Harness 未能完成本次任务（{code}）")
        }
        _ => "Harness 未能完成本次任务".into(),
    }
}

pub(crate) fn continuable_failure(error: &str) -> bool {
    // Match the DSH continuation policy using the messages already stored by the host.
    ["RATE_LIMIT", "SERVER", "TIMEOUT", "TRANSPORT", "EMPTY_RESPONSE", "STREAM_CLOSED", "INVALID_TOOL_ARGUMENTS"]
        .into_iter().any(|code| error_message(code) == error)
}

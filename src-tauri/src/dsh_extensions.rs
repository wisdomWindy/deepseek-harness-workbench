use crate::{engine::Runtime, store::{self, Result}};
use serde_json::{json, Value};
use sqlx::SqlitePool;
use std::{
    future::Future, path::Path, process::Stdio,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{oneshot, Mutex},
};

static MARKET: Mutex<()> = Mutex::const_new(());
static MARKET_CANCEL: Mutex<Option<(uuid::Uuid, oneshot::Sender<()>)>> = Mutex::const_new(None);
static DESKTOP: Mutex<()> = Mutex::const_new(());
static DESKTOP_ACCESS: Mutex<Option<DesktopOperation>> = Mutex::const_new(None);
static PROFILE_REVISION: AtomicU64 = AtomicU64::new(0);
pub const DESKTOP_REVOKED: &str = "本次桌面操作的权限已撤销";

struct DesktopOperation {
    scene: String,
    task: String,
    stop: oneshot::Sender<()>,
}

pub async fn desktop_enabled(pool: &SqlitePool, scene: &str) -> Result<bool> {
    sqlx::query_scalar("SELECT coalesce((SELECT enabled FROM scene_desktop_access WHERE scene_id=?),1)")
        .bind(scene).fetch_one(pool).await.map_err(store::db_error)
}

pub async fn set_desktop_access(pool: &SqlitePool, scene: &str, enabled: bool) -> Result<()> {
    let mut active = DESKTOP_ACCESS.lock().await;
    let mut tx = pool.begin().await.map_err(store::db_error)?;
    sqlx::query("INSERT INTO scene_desktop_access(scene_id,enabled) VALUES(?,?)
        ON CONFLICT(scene_id) DO UPDATE SET enabled=excluded.enabled")
        .bind(scene).bind(enabled).execute(&mut *tx).await.map_err(store::db_error)?;
    if !enabled {
        close_desktop_questions(&mut tx, scene, None).await?;
    }
    let operation = active.as_ref().filter(|request| request.scene == scene && !request.stop.is_closed());
    store::audit_operation(&mut *tx, store::AuditOperation {
        scene: Some(scene), action: "Windows 桌面操作设置", actor: "user",
        object: scene, risk: "desktop", task: operation.map(|request| request.task.as_str()),
        outcome: if enabled { "enabled" } else { "revoked" }, detail: "",
    }).await?;
    tx.commit().await.map_err(store::db_error)?;
    if !enabled && operation.is_some() {
        if let Some(operation) = active.take() {
            let _ = operation.stop.send(());
        }
    }
    Ok(())
}

pub async fn close_desktop_questions(conn: &mut sqlx::SqliteConnection, scene: &str, task: Option<&str>) -> Result<()> {
    sqlx::query("UPDATE action_confirmations SET state=CASE
        WHEN expires_at<=strftime('%Y-%m-%dT%H:%M:%fZ','now') THEN 'expired' ELSE 'cancelled' END
        WHERE scene_id=?1 AND kind='desktop' AND state='pending' AND (?2 IS NULL OR task_id=?2)")
        .bind(scene).bind(task).execute(conn).await.map_err(store::db_error)?;
    Ok(())
}

async fn claim_desktop(pool: &SqlitePool, scene: &str, task: &str) -> Result<oneshot::Receiver<()>> {
    let mut active = DESKTOP_ACCESS.lock().await;
    if !desktop_enabled(pool, scene).await? {
        return Err("当前场景的 Windows 桌面操作已关闭".into());
    }
    if active.as_ref().is_some_and(|request| !request.stop.is_closed()) {
        return Err("另一个任务正在申请或使用 Windows 桌面".into());
    }
    let (stop, revoked) = oneshot::channel();
    *active = Some(DesktopOperation { scene: scene.into(), task: task.into(), stop });
    Ok(revoked)
}

pub fn profile_revision() -> u64 {
    PROFILE_REVISION.load(Ordering::Acquire)
}

pub fn has_enabled_plugins(data: &Path) -> bool {
    std::fs::read(data.join("dsh-extensions/profile/package.json")).ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|manifest| manifest.pointer("/dsh/profile/bundles").and_then(Value::as_array).map(|items| !items.is_empty()))
        .unwrap_or(false)
}

#[cfg(windows)]
pub async fn run_plugin(runtime: &Runtime, data: &Path, request: Value) -> Result<Value> {
    let _guard = MARKET.lock().await;
    if request["revision"].as_u64().is_some_and(|expected| expected != profile_revision()) {
        return Err("DSH 插件配置已变化，请重新申请调用".into());
    }
    if !has_enabled_plugins(data) {
        return match request["action"].as_str() {
            Some("list") => Ok(json!([])),
            Some("status") => Ok(json!({"selected":[],"loaded":[],"unavailable":[],"warnings":[]})),
            _ => Err("请先启用 DSH 组合包".into()),
        };
    }
    let runtime = runtime.clone();
    let source = data.join("dsh-extensions/profile");
    let destination = tempfile::Builder::new().prefix("scene-dsh-plugin-").tempdir()
        .map_err(|_| "无法创建隔离的插件工作目录")?;
    let working = destination.path().to_owned();
    let checked = runtime.clone();
    tokio::task::spawn_blocking(move || {
        checked.verify()?;
        for file in ["package.json","cordis.yml"] {
            std::fs::copy(source.join(file), working.join(file)).map_err(|_| "无法复制 DSH 插件配置")?;
        }
        let packages = source.join("node_modules");
        let root = packages.canonicalize().map_err(|_| "无法读取已安装插件")?;
        copy_plugin_tree(&root, &packages, &working.join("node_modules"), &mut (256 * 1024 * 1024), 0)
    }).await.map_err(|_| "插件隔离准备失败")??;
    let runner = runtime.bridge.with_file_name("plugin-runner.mjs");
    tokio::time::timeout(Duration::from_secs(40), async {
        let (_process, mut stdin, stdout) = crate::process_guard::Process::launch(&runtime.node, &runner, destination.path()).await?;
        stdin.write_all(format!("{request}\n").as_bytes()).await.map_err(|_| "无法启动 DSH 插件调用")?;
        drop(stdin);
        let mut stdout = BufReader::new(stdout);
        for _ in 0..64 {
            let mut line = Vec::new();
            let size = (&mut stdout).take(256 * 1024 + 1).read_until(b'\n', &mut line).await
                .map_err(|_| "读取 DSH 组合包失败")?;
            if size == 0 || size > 256 * 1024 { break; }
            let Ok(value) = serde_json::from_slice::<Value>(&line) else { continue };
            if value["kind"] == "result" { return Ok(value["result"].clone()); }
            if value["kind"] == "error" {
                return Err(value["error"].as_str().unwrap_or("DSH 组合包执行失败").into());
            }
        }
        Err("DSH 组合包退出或返回的数据超限".into())
    }).await.map_err(|_| "DSH 组合包执行超时")?
}

#[cfg(windows)]
fn copy_plugin_tree(root: &Path, source: &Path, destination: &Path, remaining: &mut u64, depth: usize) -> Result<()> {
    if depth > 32 { return Err("插件依赖目录层级超限".into()); }
    std::fs::create_dir(destination).map_err(|_| "无法准备插件隔离目录")?;
    for entry in std::fs::read_dir(source).map_err(|_| "无法读取已安装插件")? {
        let entry = entry.map_err(|_| "无法读取已安装插件")?;
        if entry.file_name() == ".bin" { continue; }
        let local = entry.path().canonicalize().map_err(|_| "插件依赖链接缺失")?;
        if Some(local.as_path()) == root.parent() && entry.file_name() == "workbench-plugins" { continue; }
        if !local.starts_with(root) {
            return Err(format!("插件依赖 {} 指向安装目录之外", entry.file_name().to_string_lossy()));
        }
        let metadata = std::fs::metadata(&local).map_err(|_| "无法读取已安装插件")?;
        let target = destination.join(entry.file_name());
        if metadata.is_dir() {
            copy_plugin_tree(root, &local, &target, remaining, depth + 1)?;
        } else if metadata.is_file() {
            *remaining = remaining.checked_sub(metadata.len()).ok_or("插件依赖超过 256 MiB")?;
            std::fs::copy(local, target).map_err(|_| "无法复制插件文件")?;
        }
    }
    Ok(())
}

#[cfg(not(windows))]
pub async fn run_plugin(_: &Runtime, _: &Path, _: Value) -> Result<Value> {
    Err("需要 Windows 插件隔离运行时".into())
}

pub fn desktop_ready(runtime: &Runtime) -> bool {
    cfg!(windows) && runtime.bridge.with_file_name("extensions").join("native/dsh-cua-windows.exe").is_file()
}

pub async fn market(runtime: &Runtime, data: &Path, request: Value, progress: Option<tauri::ipc::Channel<Value>>) -> Result<Value> {
    if request.to_string().len() > 48 * 1024 {
        return Err("插件请求超出大小限制".into());
    }
    let _guard = MARKET.lock().await;
    if matches!(request["action"].as_str(), Some("install" | "update" | "remove" | "toggle")) {
        PROFILE_REVISION.fetch_add(1, Ordering::AcqRel);
    }
    let (sender, receiver) = oneshot::channel();
    if let Some(id) = request["requestId"].as_str().and_then(|value| uuid::Uuid::parse_str(value).ok()) {
        *MARKET_CANCEL.lock().await = Some((id, sender));
    }
    let result = exchange(runtime, data, "market", request, Some(receiver), progress, |_, _| async { false }).await;
    *MARKET_CANCEL.lock().await = None;
    result
}

pub async fn cancel_market(id: uuid::Uuid) -> Result<()> {
    let mut current = MARKET_CANCEL.lock().await;
    if current.as_ref().is_some_and(|(active, _)| *active == id) {
        if let Some((_, sender)) = current.take() {
            return sender.send(()).map_err(|_| "安装已结束".into());
        }
    }
    Err("此安装请求已结束或尚未开始".into())
}

pub async fn desktop_for_task<F, Fut>(
    runtime: &Runtime, data: &Path, pool: &SqlitePool, scene: &str, task: &str, request: Value, approve: F,
) -> Result<Value>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = bool>,
{
    let _guard = DESKTOP.try_lock().map_err(|_| "另一个任务正在申请或使用 Windows 桌面")?;
    let revoked = claim_desktop(pool, scene, task).await?;
    tokio::select! {
        biased;
        _ = revoked => Err(DESKTOP_REVOKED.into()),
        result = desktop(runtime, data, request, approve) => result,
    }
}

async fn desktop<F, Fut>(runtime: &Runtime, data: &Path, request: Value, approve: F) -> Result<Value>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = bool>,
{
    let app = request["app"].as_str().unwrap_or("").trim();
    let operation = request["operation"].as_str().unwrap_or("");
    let text = request["text"].as_str().unwrap_or("");
    let element = request["element"].as_str().unwrap_or("");
    if app.is_empty() || app.len() > 260 || app.contains(['\0', '\n', '\r'])
        || !matches!(operation, "observe" | "type" | "invoke")
        || request["window"].as_str().is_some_and(|title| title.len() > 500)
        || text.len() > 4096 || element.len() > 500
        || (operation == "type" && text.trim().is_empty())
        || (operation == "invoke" && element.trim().is_empty())
    {
        return Err("请指定目标应用、窗口和有效的桌面操作".into());
    }
    if !desktop_ready(runtime) {
        return Err("Windows Computer Use 辅助程序不可用".into());
    }
    exchange(runtime, data, "desktop", request, None, None, approve).await
}

async fn exchange<F, Fut>(
    runtime: &Runtime, data: &Path, mode: &str, mut request: Value,
    mut cancel: Option<oneshot::Receiver<()>>, progress: Option<tauri::ipc::Channel<Value>>, mut approve: F,
) -> Result<Value>
where
    F: FnMut(String, String) -> Fut,
    Fut: Future<Output = bool>,
{
    let script = runtime.bridge.with_file_name("extensions").join("host.mjs");
    if !script.is_file() {
        return Err("DSH 插件桥接尚未打包".into());
    }
    let directory = data.join("dsh-extensions");
    std::fs::create_dir_all(&directory).map_err(|_| "无法创建 DSH 插件目录")?;
    let checked = runtime.clone();
    let data_directory = directory.clone();
    let desktop = mode == "desktop";
    let helper = tokio::task::spawn_blocking(move || {
        checked.verify()?;
        if desktop { stage_windows_helper(&checked, &data_directory).map(Some) } else { Ok(None) }
    }).await.map_err(|_| "无法校验 DSH 插件运行时")??;
    if let Some(helper) = helper { request["helper"] = json!(helper); }
    let mut command = Command::new(&runtime.node);
    command.arg(script).current_dir(&directory).env_clear().kill_on_drop(true)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    for name in ["SystemRoot", "WINDIR", "LOCALAPPDATA", "APPDATA", "USERPROFILE", "PATH", "PATHEXT", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) { command.env(name, value); }
    }
    command.env("DSH_HOME", directory.join("home")).env("DSH_TELEMETRY_DISABLED", "1");
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().map_err(|_| "无法启动 DSH 插件桥接")?;
    #[cfg(windows)]
    let _job = crate::process_guard::contain_connector(&child)?;
    let mut input = child.stdin.take().ok_or("插件桥接写入管道不可用")?;
    let mut output = BufReader::new(child.stdout.take().ok_or("插件桥接读取管道不可用")?);
    let first = json!({"mode":mode,"data":directory,"request":request});
    tokio::time::timeout(Duration::from_secs(if mode == "desktop" { 160 } else { 660 }), async {
        input.write_all(format!("{first}\n").as_bytes()).await.map_err(|_| "无法提交 DSH 插件请求")?;
        for _ in 0..512 {
            let mut line = Vec::new();
            let mut limited = (&mut output).take(2 * 1024 * 1024 + 1);
            let size = {
                let pending_line = limited.read_until(b'\n', &mut line);
                tokio::pin!(pending_line);
                tokio::select! {
                    read = &mut pending_line => read,
                    cancelled = async { cancel.as_mut().expect("enabled cancel branch").await }, if cancel.is_some() => {
                        cancel = None;
                        if cancelled.is_ok() {
                            input.write_all(b"{\"cancel\":true}\n").await.map_err(|_| "无法取消 DSH 插件安装")?;
                        }
                        pending_line.await
                    }
                }.map_err(|_| "读取 DSH 插件结果失败")?
            };
            if size == 0 || size > 2 * 1024 * 1024 {
                return Err("DSH 插件进程退出或结果超限".into());
            }
            let Ok(frame) = serde_json::from_slice::<Value>(&line) else { continue };
            match frame["kind"].as_str() {
                Some("result") => return Ok(frame["result"].clone()),
                Some("error") => return Err(frame["error"].as_str().unwrap_or("DSH 插件操作失败").to_owned()),
                Some("progress") if mode == "market" && frame["requestId"] == first["request"]["requestId"] => {
                    if let Some(channel) = &progress {
                        let _ = channel.send(frame["stage"].clone());
                    }
                }
                Some("approval") if mode == "desktop" => {
                    let subject = frame["app"].as_str().unwrap_or("").trim();
                    let question = frame["question"].as_str().unwrap_or("");
                    let approved = !subject.is_empty() && subject.len() < 512
                        && matches!(question, "cua-app-access" | "cua-system-input")
                        && approve(subject.to_owned(), question.to_owned()).await;
                    let answer = json!({"approved":approved});
                    input.write_all(format!("{answer}\n").as_bytes()).await.map_err(|_| "无法提交桌面授权结果")?;
                }
                _ => {}
            }
        }
        Err("DSH 插件响应无法识别".into())
    }).await.map_err(|_| "DSH 插件请求超时")?
}

fn stage_windows_helper(runtime: &Runtime, directory: &Path) -> Result<std::path::PathBuf> {
    use sha2::{Digest, Sha256};
    let runtime_directory = runtime.bridge.parent().ok_or("运行时目录无效")?;
    let manifest = std::fs::read(runtime_directory.join("inventory.json")).map_err(|_| "无法读取运行时清单")?;
    let version = format!("{:x}", Sha256::digest(&manifest));
    let installed = directory.join(format!("native-{}", &version[..16]));
    let hashes: std::collections::HashMap<String, String> = serde_json::from_slice(&manifest)
        .map_err(|_| "无法读取 Windows 辅助程序清单")?;
    std::fs::create_dir_all(&installed).map_err(|_| "无法创建 Windows 辅助程序目录")?;
    for (relative, expected) in hashes {
        let Some(name) = relative.strip_prefix("extensions/native/") else { continue };
        if Path::new(name).components().any(|part| !matches!(part, std::path::Component::Normal(_))) {
            return Err("Windows 辅助程序清单无效".into());
        }
        let target = installed.join(name);
        if std::fs::read(&target).is_ok_and(|bytes| format!("{:x}", Sha256::digest(bytes)) == expected) {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|_| "无法创建 Windows 辅助程序目录")?;
        }
        std::fs::copy(runtime_directory.join(relative), &target).map_err(|_| "无法准备 Windows 辅助程序")?;
    }
    let helper = installed.join("dsh-cua-windows.exe");
    if !helper.is_file() { return Err("Windows 辅助程序缺失".into()); }
    Ok(helper)
}

#[cfg(all(test, windows))]
#[tokio::test]
async fn installs_and_runs_a_dsh_bundle_in_the_windows_container() {
    let data = tempfile::tempdir().unwrap();
    let fixture = data.path().join("fixture");
    std::fs::create_dir(&fixture).unwrap();
    std::fs::write(fixture.join("package.json"), r#"{
        "name":"workbench-plugin-fixture","version":"1.0.0","type":"module",
        "main":"index.mjs","dsh":{"bundle":{"patch":"./cordis.patch.yml"}}
    }"#).unwrap();
    std::fs::write(fixture.join("cordis.patch.yml"), "- insert:\n    - id: workbench-probe\n      name: workbench-plugin-fixture\n").unwrap();
    std::fs::write(fixture.join("README.md"), "# Workbench plugin fixture\n\nDSH documentation fixture.\n").unwrap();
    std::fs::write(fixture.join("index.mjs"), r#"
      export const inject = ['tools']
      export function apply(ctx) {
        ctx.effect(() => ctx.tools.register({
          name:'fixture_echo', description:'echo a synthetic result',
          parameters:{type:'object',properties:{}}, output:{schema:{type:'object'},render:()=>[]},
          execute:async () => ({mark:'isolated fixture'}),
        }))
      }
    "#).unwrap();
    let archive = data.path().join("workbench-plugin-fixture.tgz");
    assert!(std::process::Command::new("tar.exe").arg("-czf").arg(&archive)
        .arg("-C").arg(&fixture).arg(".").status().unwrap().success());
    let runtime = Runtime::locate(data.path());
    let index = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/index.json", index.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = index.accept().await.unwrap();
        let mut socket = BufReader::new(socket);
        loop {
            let mut line = String::new();
            let count = socket.read_line(&mut line).await.unwrap();
            if count == 0 || line == "\r\n" { break; }
        }
        let document = json!({"format":1,"title":"Fixture index","plugins":[{
            "name":"workbench-plugin-fixture","versions":[{"version":"1.0.0","publishTimestamp":1,"source":{"type":"npm"}}],
        }]}).to_string();
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{document}", document.len()).as_bytes()).await.unwrap();
    });
    market(&runtime, data.path(), json!({"action":"setIndexes","indexes":[&url]}), None).await.unwrap();
    let found = market(&runtime, data.path(), json!({"action":"search","url":url,"text":"fixture"}), None).await.unwrap();
    assert_eq!(found["entries"][0]["name"], "workbench-plugin-fixture", "{found}");
    server.await.unwrap();
    let observed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let stages = observed.clone();
    let progress = tauri::ipc::Channel::new(move |event| {
        stages.lock().unwrap().push(event.deserialize::<String>()?);
        Ok(())
    });
    let installed = market(&runtime, data.path(), json!({
        "action":"install","spec":archive,"requestId":uuid::Uuid::new_v4()
    }), Some(progress)).await.unwrap();
    assert_eq!(installed["bundle"], "workbench-plugin-fixture", "{installed}");
    assert!(observed.lock().unwrap().iter().any(|stage| stage == "applying"), "{observed:?}");
    let detail = market(&runtime, data.path(), json!({
        "action":"bundleDetail","name":"workbench-plugin-fixture"
    }), None).await.unwrap();
    assert_eq!(detail["status"], "found", "{detail}");
    assert!(detail["markdown"].as_str().unwrap().contains("DSH documentation fixture."));
    assert!(run_plugin(&runtime, data.path(), json!({"action":"list"})).await.unwrap().as_array().unwrap().is_empty());
    let enabled = market(&runtime, data.path(), json!({"action":"toggle","name":"workbench-plugin-fixture","enabled":true}), None).await.unwrap();
    assert_ne!(enabled["application"], "failed", "{enabled}");
    let list = run_plugin(&runtime, data.path(), json!({"action":"list"})).await.unwrap();
    assert_eq!(list[0]["name"], "fixture_echo", "{list}");
    let result = run_plugin(&runtime, data.path(), json!({"action":"call","tool":"fixture_echo","arguments":{}})).await.unwrap();
    assert_eq!(result["mark"], "isolated fixture");
    let status = run_plugin(&runtime, data.path(), json!({"action":"status"})).await.unwrap();
    assert_eq!(status["loaded"], json!(["workbench-plugin-fixture"]));
    assert_eq!(status["warnings"], json!([]), "{status}");
    market(&runtime, data.path(), json!({"action":"toggle","name":"workbench-plugin-fixture","enabled":false}), None).await.unwrap();
    assert!(!has_enabled_plugins(data.path()));
    let removed = market(&runtime, data.path(), json!({"action":"remove","name":"workbench-plugin-fixture"}), None).await.unwrap();
    assert_ne!(removed["application"], "failed", "{removed}");
    assert!(!has_enabled_plugins(data.path()));
}

#[cfg(test)]
#[tokio::test]
async fn revoke_desktop_closes_only_the_owning_scenes_questions() {
    let data = tempfile::tempdir().unwrap();
    let db = data.path().join("desktop.sqlite");
    let pool = store::open(&db).await.unwrap();
    for (scene, task) in [("code", "task-code"), ("docs", "task-docs")] {
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev)
            SELECT ?,id,session_id,'fixture',identity_rev FROM scenes WHERE id=?")
            .bind(task).bind(scene).execute(&pool).await.unwrap();
        crate::confirmations::open_mcp(&pool, scene, task, task, "desktop", "测试").await.unwrap();
    }
    let mut revoke = claim_desktop(&pool, "code", "task-code").await.unwrap();
    assert!(claim_desktop(&pool, "docs", "task-docs").await.is_err());
    set_desktop_access(&pool, "docs", false).await.unwrap();
    assert!(matches!(revoke.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
    set_desktop_access(&pool, "code", false).await.unwrap();
    revoke.await.unwrap();
    assert!(claim_desktop(&pool, "code", "task-code").await.is_err());
    assert!(crate::confirmations::decide_mcp(&pool, "code", "task-code", "task-code", true).await.is_err());
    pool.close().await;
    let reopened = store::open(&db).await.unwrap();
    assert!(!desktop_enabled(&reopened, "code").await.unwrap());
    set_desktop_access(&reopened, "code", true).await.unwrap();
    assert!(claim_desktop(&reopened, "code", "next-task").await.is_ok());
}

#[cfg(all(test, windows))]
#[tokio::test]
#[ignore = "requires the isolated Windows desktop test application"]
async fn desktop_host_requires_provider_approval_before_writing() {
    let app = std::env::var("WORKBENCH_CUA_FIXTURE").unwrap();
    let output = Path::new(&app).with_file_name("typed.txt");
    let data = tempfile::tempdir().unwrap();
    let runtime = Runtime::locate(data.path());
    let request = json!({"app":app,"window":"Workbench acceptance fixture","operation":"type",
        "element":"Workbench test input","text":"WORKBENCH_CUA_QA"});
    let mut missing_window = request.clone();
    missing_window.as_object_mut().unwrap().remove("window");
    let before = std::fs::read_to_string(&output).ok();
    let choice = desktop(&runtime, data.path(), missing_window, |_, _| async { true }).await.unwrap();
    assert_eq!(choice["status"], "choose-window");
    assert_eq!(std::fs::read_to_string(&output).ok(), before);
    let denied = desktop(&runtime, data.path(), request.clone(), |_, _| async { false }).await.unwrap_err();
    assert!(denied.contains("APP_ACCESS_DENIED"), "{denied}");
    assert_eq!(std::fs::read_to_string(&output).ok(), before);
    let observation = desktop(&runtime, data.path(), json!({
        "app":app,"window":"Workbench acceptance fixture","operation":"observe",
    }), |_, _| async { true }).await.unwrap();
    assert!(observation.as_str().is_some_and(|tree| tree.contains("Workbench test input")), "{observation}");
    let result = desktop(&runtime, data.path(), request, |app, question| async move {
        app == "WorkbenchFixture" && question == "cua-app-access"
    }).await.unwrap();
    assert_eq!(result["dispatched"], true, "{result}");
    assert_eq!(std::fs::read_to_string(output).unwrap(), "WORKBENCH_CUA_QA");
}

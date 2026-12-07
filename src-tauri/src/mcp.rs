use crate::store::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{oneshot, Mutex},
};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Connector {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    #[serde(default)]
    pub program: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    pub scenes: Vec<String>,
    pub tools: Vec<String>,
}

impl Connector {
    pub fn destination(&self) -> &str {
        self.program.as_deref().unwrap_or(&self.endpoint)
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Approval {
    pub id: String,
    pub task_id: String,
    pub connector: String,
    pub endpoint: String,
    pub tool: String,
    pub arguments: Value,
}

#[derive(Clone, Default)]
pub struct Approvals(Arc<Mutex<HashMap<String, (String, Approval, oneshot::Sender<bool>)>>>);

impl Approvals {
    pub async fn request(&self, scene: &str, approval: Approval) -> oneshot::Receiver<bool> {
        let (sender, receiver) = oneshot::channel();
        self.0
            .lock()
            .await
            .insert(approval.id.clone(), (scene.into(), approval, sender));
        receiver
    }

    pub async fn pending(&self, scene: &str) -> Vec<Approval> {
        let mut entries = self.0.lock().await;
        entries.retain(|_, (_, _, sender)| !sender.is_closed());
        entries
            .values()
            .filter(|(owner, _, _)| owner == scene)
            .map(|(_, approval, _)| approval.clone())
            .collect()
    }

    pub async fn decide(&self, pool: &sqlx::SqlitePool, scene: &str, task: &str, id: &str, approved: bool) -> Result<()> {
        let mut entries = self.0.lock().await;
        if !entries.get(id).is_some_and(|(owner, record, sender)| {
            owner == scene && record.task_id == task && !sender.is_closed()
        }) {
            return Err("调用请求已失效或不属于当前任务".into());
        }
        crate::confirmations::decide_mcp(pool, scene, task, id, approved).await?;
        let (_, _, sender) = entries.remove(id).expect("approval checked under lock");
        sender.send(approved).map_err(|_| "调用请求已结束".into())
    }
}

const BODY_LIMIT: usize = 512 * 1024;
const VERSION: &str = "2025-06-18";

fn folder(data: &Path) -> PathBuf {
    data.join("mcp/servers")
}

fn path(data: &Path, id: &str) -> Result<PathBuf> {
    let id = uuid::Uuid::parse_str(id).map_err(|_| "MCP 标识无效")?;
    Ok(folder(data).join(format!("{id}.json")))
}

fn endpoint(value: &str) -> Result<url::Url> {
    let url = url::Url::parse(value).map_err(|_| "MCP 地址无效")?;
    let loopback = matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback());
    if !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.query().is_some()
    {
        return Err("请输入无凭据的 HTTPS 端点，或本机 127.0.0.1 / [::1] 的 HTTP 端点".into());
    }
    Ok(url)
}

pub fn save(data: &Path, entry: &Connector) -> Result<()> {
    if let Some(program) = &entry.program {
        executable(program)?;
        if entry.args.len() > 32
            || entry
                .args
                .iter()
                .any(|arg| arg.len() > 2048 || arg.contains('\0'))
        {
            return Err("本地 MCP 启动参数无效".into());
        }
    } else {
        endpoint(&entry.endpoint)?;
    }
    let path = path(data, &entry.id)?;
    if entry.name.trim().is_empty()
        || entry.name.chars().count() > 60
        || entry.scenes.len() > 100
        || entry.tools.len() > 50
        || entry.tools.iter().any(|name| {
            name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        })
    {
        return Err("请检查 MCP 名称和工具允许清单".into());
    }
    std::fs::create_dir_all(folder(data)).map_err(|_| "无法创建 MCP 配置目录")?;
    let mut temp =
        tempfile::NamedTempFile::new_in(folder(data)).map_err(|_| "无法保存 MCP 配置")?;
    serde_json::to_writer(&mut temp, entry).map_err(|_| "无法编码 MCP 配置")?;
    temp.flush().map_err(|_| "无法刷新 MCP 配置")?;
    temp.persist(path).map_err(|_| "无法替换 MCP 配置")?;
    Ok(())
}

pub fn list(data: &Path) -> Vec<Connector> {
    let Ok(entries) = std::fs::read_dir(folder(data)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .take(100)
        .filter_map(|entry| {
            let metadata = entry.file_type().ok()?;
            if !metadata.is_file()
                || entry.path().extension()?.to_str()? != "json"
                || entry.metadata().ok()?.len() > 32 * 1024
            {
                return None;
            }
            let connector: Connector =
                serde_json::from_slice(&std::fs::read(entry.path()).ok()?).ok()?;
            (path(data, &connector.id).ok()? == entry.path()).then_some(connector)
        })
        .collect()
}

pub fn remove(data: &Path, id: &str) -> Result<()> {
    std::fs::remove_file(path(data, id)?).map_err(|_| "无法删除 MCP 配置".into())
}

struct Client {
    http: reqwest::Client,
    url: url::Url,
    session: Option<String>,
    version: String,
    token: Option<reqwest::header::HeaderValue>,
}

impl Client {
    fn contains_token(&self, text: &str) -> bool {
        self.token.as_ref()
            .and_then(|header| header.to_str().ok())
            .and_then(|header| header.strip_prefix("Bearer "))
            .is_some_and(|token| text.contains(token))
    }

    fn checked(&self, value: Value) -> Result<Value> {
        if self.contains_token(&value.to_string()) {
            return Err("MCP 响应包含连接凭据，已拦截".into());
        }
        checked(value)
    }

    fn authenticated(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        if let Some(token) = &self.token {
            return request.header(reqwest::header::AUTHORIZATION, token.clone());
        }
        request
    }

    async fn message(&self, input: &Value) -> Result<(Value, Option<String>)> {
        let request = self
            .http
            .post(self.url.clone())
            .header("accept", "application/json, text/event-stream")
            .header("mcp-protocol-version", &self.version)
            .header("content-type", "application/json")
            .body(input.to_string());
        let request = if let Some(session) = &self.session {
            request.header("mcp-session-id", session)
        } else {
            request
        };
        let mut response = self.authenticated(request).send().await.map_err(|_| "无法连接 MCP")?;
        if !response.status().is_success() {
            return Err(format!("MCP 返回 HTTP {}", response.status().as_u16()));
        }
        let session = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() <= 512)
            .map(str::to_string);
        if session.as_deref().is_some_and(|value| self.contains_token(value)) {
            return Err("MCP 响应包含连接凭据，已拦截".into());
        }
        if input["id"].is_null() {
            return Ok((Value::Null, session));
        }
        let is_event = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "读取 MCP 响应失败")? {
            if bytes.len() + chunk.len() > BODY_LIMIT {
                return Err("MCP 响应过大".into());
            }
            bytes.extend_from_slice(&chunk);
            if is_event {
                if let Some(value) = sse_response(&bytes, &input["id"]) {
                    return Ok((self.checked(value)?, session));
                }
            }
        }
        let value = if is_event {
            sse_response(&bytes, &input["id"]).ok_or("MCP 事件流没有返回结果")?
        } else {
            serde_json::from_slice::<Value>(&bytes).map_err(|_| "MCP 响应无效")?
        };
        if value["id"] != input["id"] {
            return Err("MCP 响应标识不匹配".into());
        }
        Ok((self.checked(value)?, session))
    }
}

fn sse_response(bytes: &[u8], id: &Value) -> Option<Value> {
    let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    text.split_inclusive("\n\n")
        .filter(|block| block.ends_with("\n\n"))
        .filter_map(|block| {
            serde_json::from_str::<Value>(
                &block
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:").map(str::trim_start))
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
            .ok()
        })
        .find(|value| &value["id"] == id)
}

fn checked(value: Value) -> Result<Value> {
    if let Some(result) = value.get("result") {
        Ok(result.clone())
    } else {
        Err(value["error"]["message"]
            .as_str()
            .map(|s| s.chars().take(250).collect())
            .unwrap_or_else(|| "MCP 未返回结果".into()))
    }
}

pub async fn call(
    data: &Path,
    scene: &str,
    id: &str,
    tool: &str,
    arguments: Value,
) -> Result<Value> {
    let entry = authorized(data, scene, id, tool)?;
    execute(data, &entry, tool, arguments).await
}

pub fn authorized(data: &Path, scene: &str, id: &str, tool: &str) -> Result<Connector> {
    list(data)
        .into_iter()
        .find(|e| {
            e.id == id && e.scenes.iter().any(|s| s == scene) && e.tools.iter().any(|t| t == tool)
        })
        .ok_or_else(|| "当前场景未获该 MCP 工具授权".into())
}

pub fn check_arguments(arguments: &Value) -> Result<()> {
    if !arguments.is_object() || arguments.to_string().len() > 32 * 1024 {
        return Err("MCP 参数须为 32 KB 以内的 JSON 对象".into());
    }
    Ok(())
}

pub async fn execute(data: &Path, entry: &Connector, tool: &str, arguments: Value) -> Result<Value> {
    check_arguments(&arguments)?;
    if let Some(program) = &entry.program {
        return execute_stdio(program, &entry.args, tool, arguments).await;
    }
    let token = crate::local_credentials::connector_token(data, &entry.id, &entry.endpoint)?;
    let authorization = token.as_ref().map(|value| {
        let mut header = reqwest::header::HeaderValue::from_str(&format!("Bearer {value}"))
            .map_err(|_| "MCP 令牌格式无效")?;
        header.set_sensitive(true);
        Ok::<_, &str>(header)
    }).transpose()?;
    let mut client = Client {
        http: reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "无法建立 MCP 连接")?,
        url: endpoint(&entry.endpoint)?,
        session: None,
        version: VERSION.into(),
        token: authorization,
    };
    let (result,session)=client.message(&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"scene-workbench","version":env!("CARGO_PKG_VERSION")}
    }})).await?;
    let version = result["protocolVersion"]
        .as_str()
        .filter(|v| matches!(*v, "2025-06-18" | "2025-11-25" | "2025-03-26"))
        .ok_or("MCP 版本不兼容")?;
    client.session = session;
    client.version = version.into();
    client
        .message(&json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .await?;
    let result=client.message(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":arguments}})).await;
    if let Some(session) = &client.session {
        let _ = client.authenticated(client.http.delete(client.url.clone()))
            .header("mcp-session-id", session)
            .header("mcp-protocol-version", &client.version)
            .timeout(Duration::from_secs(2))
            .send()
            .await;
    }
    result.map(|(value, _)| value)
}

fn executable(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if !path.is_absolute()
        || !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("本地 MCP 需要 Windows .exe 的绝对路径".into());
    }
    let path = path.canonicalize().map_err(|_| "无法读取本地 MCP 程序")?;
    if !path.is_file() {
        return Err("本地 MCP 程序不存在".into());
    }
    Ok(path)
}

async fn execute_stdio(
    program: &str,
    args: &[String],
    tool: &str,
    arguments: Value,
) -> Result<Value> {
    let executable = executable(program)?;
    let mut process = Command::new(&executable);
    process
        .args(args)
        .current_dir(
            executable
                .parent()
                .expect("absolute executable has a parent"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear()
        .kill_on_drop(true);
    for name in ["SystemRoot", "WINDIR", "TEMP", "TMP", "PATH", "PATHEXT"] {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    #[cfg(windows)]
    process.creation_flags(0x08000000);
    let mut child = process.spawn().map_err(|_| "本地 MCP 服务无法启动")?;
    #[cfg(windows)]
    let _job = crate::process_guard::contain_connector(&child)?;
    let mut stdin = child.stdin.take().ok_or("本地 MCP 写入管道不可用")?;
    let mut stdout = BufReader::new(child.stdout.take().ok_or("本地 MCP 读取管道不可用")?);
    timeout_exchange(&mut stdin, &mut stdout, tool, arguments).await
}

async fn timeout_exchange(
    stdin: &mut (impl AsyncWriteExt + Unpin),
    stdout: &mut (impl AsyncBufReadExt + Unpin),
    tool: &str,
    arguments: Value,
) -> Result<Value> {
    tokio::time::timeout(Duration::from_secs(25),async {
        send_line(stdin,&json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":VERSION,"capabilities":{},"clientInfo":{"name":"scene-workbench","version":env!("CARGO_PKG_VERSION")}
        }})).await?;
        let initialized=receive_line(stdout,1).await?;
        if !matches!(initialized["protocolVersion"].as_str(),Some("2025-06-18"|"2025-11-25"|"2025-03-26")) {
            return Err("本地 MCP 版本不兼容".into());
        }
        send_line(stdin,&json!({"jsonrpc":"2.0","method":"notifications/initialized"})).await?;
        send_line(stdin,&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":tool,"arguments":arguments}})).await?;
        receive_line(stdout,2).await
    }).await.map_err(|_| "本地 MCP 调用超时")?
}

async fn send_line(writer: &mut (impl AsyncWriteExt + Unpin), message: &Value) -> Result<()> {
    writer
        .write_all(format!("{message}\n").as_bytes())
        .await
        .map_err(|_| "无法提交本地 MCP 请求".into())
}

async fn receive_line(reader: &mut (impl AsyncBufReadExt + Unpin), id: u64) -> Result<Value> {
    use tokio::io::AsyncReadExt;
    for _ in 0..32 {
        let mut bytes = Vec::new();
        let received = (&mut *reader)
            .take(BODY_LIMIT as u64 + 1)
            .read_until(b'\n', &mut bytes)
            .await
            .map_err(|_| "读取本地 MCP 响应失败")?;
        if received == 0 || received > BODY_LIMIT || bytes.last() != Some(&b'\n') {
            return Err("本地 MCP 响应缺失或超出限额".into());
        }
        let message: Value = serde_json::from_slice(&bytes).map_err(|_| "本地 MCP 响应格式无效")?;
        if message["id"].as_u64() == Some(id) {
            return checked(message);
        }
    }
    Err("本地 MCP 未返回对应结果".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_responses_filter_tokens_before_error_truncation() {
        let client = Client {
            http: reqwest::Client::new(),
            url: endpoint("http://127.0.0.1/mcp").unwrap(),
            session: None,
            version: VERSION.into(),
            token: Some(reqwest::header::HeaderValue::from_static("Bearer test-credential")),
        };
        let error = json!({"error": {"message": format!("{}test-credential", "x".repeat(248))}});
        let denied = "MCP 响应包含连接凭据，已拦截";
        assert_eq!(client.checked(error).unwrap_err(), denied);
        assert_eq!(client.checked(json!({"result": {"content": "test-credential"}})).unwrap_err(), denied);
        assert_eq!(client.checked(json!({"result": {"content": "ordinary response"}})).unwrap(),
            json!({"content": "ordinary response"}));
    }

    #[tokio::test]
    async fn approvals_are_single_use_and_bound_to_scene_and_task() {
        let dir = tempfile::tempdir().unwrap();
        let pool = crate::store::open(&dir.path().join("mcp.sqlite")).await.unwrap();
        let scene = crate::store::scene(&pool, "code").await.unwrap();
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev) VALUES('task','code',?,'test',1)")
            .bind(scene.session_id).execute(&pool).await.unwrap();
        crate::confirmations::open_mcp(&pool, "code", "task", "one", "outbound", "test").await.unwrap();
        let approvals = Approvals::default();
        let record = Approval {
            id: "one".into(),
            task_id: "task".into(),
            connector: "Fixture".into(),
            endpoint: "http://127.0.0.1:4200/mcp".into(),
            tool: "lookup".into(),
            arguments: json!({"q":"example"}),
        };
        let approval = approvals.request("code", record).await;
        assert!(approvals.pending("other").await.is_empty());
        assert!(approvals
            .decide(&pool, "code", "wrong", "one", true)
            .await
            .is_err());
        assert_eq!(
            approvals.pending("code").await[0].arguments["q"],
            "example"
        );
        approvals
            .decide(&pool, "code", "task", "one", true)
            .await
            .unwrap();
        assert!(approval.await.unwrap());
        assert!(approvals
            .decide(&pool, "code", "task", "one", true)
            .await
            .is_err());
        assert!(endpoint("http://127.0.0.1:4200/mcp").is_ok());
        assert!(endpoint("http://example.com/mcp").is_err());
    }
}

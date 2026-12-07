use crate::store::{self, db_error, Result, Scene};
use serde::Serialize;
use serde_json::{json, Value};
use sqlx::{FromRow, SqlitePool};
use std::{net::IpAddr, time::Duration};
use url::{Host, Url};

#[derive(Default, FromRow)]
pub struct Presentation {
    runtime_kind: Option<String>,
    runtime_target: Option<String>,
    release_url: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectStatus {
    pub runtime_kind: Option<String>,
    pub web_url: Option<String>,
    pub running: bool,
    pub release_url: Option<String>,
}

fn address(value: &str) -> Result<Url> {
    if value.len() > 2048 || !crate::replay::clean(value) {
        return Err("项目地址无效".into());
    }
    Url::parse(value.trim()).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https") && url.host().is_some()
            && url.username().is_empty() && url.password().is_none()
    }).ok_or_else(|| "项目地址须为有效的 HTTP 或 HTTPS 地址".into())
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(host)) => host.trim_end_matches('.') == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn development_url(value: &str) -> Result<Url> {
    let url = address(value)?;
    if !loopback(&url) || (!cfg!(feature = "custom-protocol") && url.port() == Some(1420)) {
        return Err("开发预览需要本机运行的开发服务地址".into());
    }
    Ok(url)
}

fn release_url(value: &str) -> Result<Url> {
    let url = address(value)?;
    let public = match url.host() {
        Some(Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            host.contains('.') && ![".localhost", ".local", ".test", ".invalid"]
                .iter().any(|suffix| host.ends_with(suffix))
                && !matches!(host, "tauri.localhost" | "ipc.localhost")
        }
        Some(Host::Ipv4(ip)) => !(ip.is_loopback() || ip.is_private() || ip.is_link_local()
            || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast()),
        Some(Host::Ipv6(ip)) => {
            ip.to_ipv4_mapped().is_none() && !(ip.is_loopback() || ip.is_unspecified()
                || ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_multicast())
        }
        None => false,
    };
    if !public {
        return Err("项目入口需要已发布的网站或软件官网地址".into());
    }
    Ok(url)
}

async fn listening(url: &Url) -> bool {
    let port = url.port_or_known_default().unwrap_or(80);
    let ips: Vec<IpAddr> = match url.host() {
        Some(Host::Ipv4(ip)) => vec![ip.into()],
        Some(Host::Ipv6(ip)) => vec![ip.into()],
        _ => vec![std::net::Ipv4Addr::LOCALHOST.into(), std::net::Ipv6Addr::LOCALHOST.into()],
    };
    for ip in ips {
        if tokio::time::timeout(Duration::from_millis(250), tokio::net::TcpStream::connect((ip, port)))
            .await.is_ok_and(|connection| connection.is_ok()) {
            return true;
        }
    }
    false
}

pub async fn load(pool: &SqlitePool, scene: &Scene) -> Result<Presentation> {
    if scene.template != "code" || scene.root.is_none()
        || store::scene_is_archived(pool, &scene.id).await? {
        return Ok(Presentation::default());
    }
    Ok(sqlx::query_as("SELECT v.runtime_kind,v.runtime_target,v.release_url FROM project_presentation v
        JOIN projects p ON p.id=v.project_id WHERE p.scene_id=? AND p.root=? AND p.archived=0
        AND NOT EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=p.id)")
        .bind(&scene.id).bind(&scene.root).fetch_optional(pool).await.map_err(db_error)?.unwrap_or_default())
}

impl Presentation {
    pub fn web(&self) -> Option<Url> {
        if self.runtime_kind.as_deref() != Some("web") {
            return None;
        }
        development_url(self.runtime_target.as_deref()?).ok()
    }

    #[cfg(windows)]
    pub fn desktop(&self) -> Option<&std::path::Path> {
        if self.runtime_kind.as_deref() != Some("desktop") {
            return None;
        }
        self.runtime_target.as_deref().map(std::path::Path::new)
    }

    pub fn release(&self) -> Option<Url> {
        release_url(self.release_url.as_deref()?).ok()
    }

    pub async fn status(self) -> ProjectStatus {
        let web = self.web();
        let release_url = self.release().map(|url| url.to_string());
        let running = if let Some(url) = &web {
            listening(url).await
        } else {
            #[cfg(windows)]
            { self.desktop().is_some_and(|path| crate::project_window::find(path).is_some()) }
            #[cfg(not(windows))]
            { false }
        };
        ProjectStatus {
            runtime_kind: self.runtime_kind, web_url: web.map(|url| url.to_string()),
            running, release_url,
        }
    }
}

pub async fn update(pool: &SqlitePool, scene: &Scene, task: &str, args: &Value) -> Result<Value> {
    let root = scene.root.as_deref().filter(|_| scene.template == "code")
        .ok_or("请先在项目开发场景选择工作目录")?;
    let action = args["action"].as_str().unwrap_or_default();
    let target = args["target"].as_str().unwrap_or_default().trim();
    let (kind, runtime, release) = match action {
        "preview_web" => {
            let url = development_url(target)?;
            if !listening(&url).await {
                return Err("开发服务尚未运行，请先启动项目并确认端口".into());
            }
            (Some("web"), Some(url.to_string()), None)
        }
        "preview_desktop" => {
            #[cfg(windows)]
            {
                let path = crate::project_window::project_executable(root, target)?;
                if crate::project_window::find(&path).is_none() {
                    return Err("未找到该程序唯一可预览的运行窗口".into());
                }
                (Some("desktop"), Some(path.to_string_lossy().into_owned()), None)
            }
            #[cfg(not(windows))]
            return Err("桌面程序预览当前支持 Windows".into());
        }
        "publish_release" => (None, None, Some(release_url(target)?.to_string())),
        "clear_preview" => (None, None, None),
        _ => return Err("项目展示操作无效".into()),
    };
    let updates_release = action == "publish_release";
    let changed = sqlx::query("INSERT INTO project_presentation(project_id,runtime_kind,runtime_target,release_url)
        SELECT p.id,?1,?2,?3 FROM projects p JOIN scenes s ON s.id=p.scene_id
        WHERE p.scene_id=?4 AND p.root=?5 AND p.archived=0 AND s.session_id=?6
        AND NOT EXISTS(SELECT 1 FROM scene_lifecycle l WHERE l.scene_id=s.id AND l.archived=1)
        AND NOT EXISTS(SELECT 1 FROM revoked_project_directories r WHERE r.project_id=p.id)
        AND EXISTS(SELECT 1 FROM task_project_scopes t WHERE t.task_id=?7 AND t.root=p.root AND t.revoked=0)
        ON CONFLICT(project_id) DO UPDATE SET
        runtime_kind=CASE WHEN ?8 THEN runtime_kind ELSE excluded.runtime_kind END,
        runtime_target=CASE WHEN ?8 THEN runtime_target ELSE excluded.runtime_target END,
        release_url=CASE WHEN ?8 THEN excluded.release_url ELSE release_url END")
        .bind(kind).bind(&runtime).bind(&release).bind(&scene.id).bind(root).bind(&scene.session_id)
        .bind(task).bind(updates_release).execute(pool).await.map_err(db_error)?;
    if changed.rows_affected() != 1 {
        return Err("当前会话或项目目录授权已变化".into());
    }
    Ok(json!({"action":action,"webUrl":runtime.filter(|_|kind==Some("web")),"releaseUrl":release}))
}

#[cfg(test)]
#[tokio::test]
async fn preview_and_release_follow_the_authorized_project_independently() {
    let folder = tempfile::tempdir().unwrap();
    let pool = store::open(&folder.path().join("projects.sqlite")).await.unwrap();
    let mut scene = store::scene(&pool, "code").await.unwrap();
    let root = folder.path().join("project");
    std::fs::create_dir(&root).unwrap();
    let root = crate::workspace::select_root(root.to_str().unwrap()).unwrap();
    let task = store::id();
    let mut conn = pool.acquire().await.unwrap();
    store::register_project(&mut conn, &scene.id, &root).await.unwrap();
    sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev) VALUES(?,?,?,'运行项目',1)")
        .bind(&task).bind(&scene.id).bind(&scene.session_id).execute(&mut *conn).await.unwrap();
    sqlx::query("INSERT INTO task_project_scopes(task_id,root) VALUES(?,?)")
        .bind(&task).bind(&root).execute(&mut *conn).await.unwrap();
    scene.root = Some(root);
    let service = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dev = format!("http://{}", service.local_addr().unwrap());
    let release = "https://example.com/project";
    update(&pool, &scene, &task, &json!({"action":"preview_web","target":dev})).await.unwrap();
    assert!(update(&pool, &scene, &task, &json!({"action":"publish_release","target":dev})).await.is_err());
    update(&pool, &scene, &task, &json!({"action":"publish_release","target":release})).await.unwrap();
    let status = load(&pool, &scene).await.unwrap().status().await;
    assert!(status.running);
    assert_eq!(status.web_url, Some(format!("{dev}/")));
    assert_eq!(status.release_url.as_deref(), Some(release));
    drop(service);
    assert!(!load(&pool, &scene).await.unwrap().status().await.running);
    update(&pool, &scene, &task, &json!({"action":"clear_preview"})).await.unwrap();
    let status = load(&pool, &scene).await.unwrap().status().await;
    assert!(status.runtime_kind.is_none());
    assert_eq!(status.release_url.as_deref(), Some(release));
    scene.root = None;
    assert!(load(&pool, &scene).await.unwrap().release().is_none());
}

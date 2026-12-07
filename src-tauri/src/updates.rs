use crate::store::Result;
use serde::Serialize;
use std::time::Duration;
use tauri::ipc::Channel;
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

#[derive(Serialize)]
pub struct UpdateInfo {
    current: String,
    available: Option<String>,
    configured: bool,
    downloaded: bool,
}

#[derive(Serialize)]
pub struct DownloadProgress {
    received: u64,
    total: Option<u64>,
}

pub struct PendingUpdate {
    update: Update,
    package: Option<Vec<u8>>,
}

impl PendingUpdate {
    pub fn version(&self) -> &str {
        &self.update.version
    }

    pub async fn download(&mut self, progress: Channel<DownloadProgress>) -> Result<()> {
        if self.package.is_some() {
            return Ok(());
        }
        let mut received = 0u64;
        let mut last_report = 0u64;
        let package = self.update.download(|chunk, total| {
            received += chunk as u64;
            if last_report == 0 || received - last_report >= 256 * 1024 || total == Some(received) {
                last_report = received;
                let _ = progress.send(DownloadProgress { received, total });
            }
        }, || {}).await.map_err(|_| "下载更新或校验签名失败，请重试")?;
        self.package = Some(package);
        Ok(())
    }

    pub fn install(&self) -> Result<()> {
        let package = self.package.as_deref().ok_or("请先下载更新")?;
        self.update.install(package).map_err(|_| "无法启动更新安装程序".into())
    }
}

fn secure_url(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some()
        && url.username().is_empty() && url.password().is_none()
}

fn update_config() -> Result<Option<(Url, &'static str)>> {
    let (Some(endpoint), Some(key)) = (
        option_env!("WORKBENCH_UPDATE_ENDPOINT"),
        option_env!("WORKBENCH_UPDATE_PUBKEY"),
    ) else {
        return Ok(None);
    };
    let url = Url::parse(endpoint).map_err(|_| "更新源配置无效")?;
    if !secure_url(&url) || key.trim().is_empty() {
        return Err("更新源和签名公钥配置无效".into());
    }
    Ok(Some((url, key.trim())))
}

pub async fn check(app: &tauri::AppHandle, pending: &mut Option<PendingUpdate>) -> Result<UpdateInfo> {
    let mut info = UpdateInfo {
        current: app.package_info().version.to_string(), available: None,
        configured: false, downloaded: false,
    };
    let Some((endpoint, key)) = update_config()? else { return Ok(info) };
    let updater = app.updater_builder()
        .endpoints(vec![endpoint]).map_err(|_| "更新源配置无效")?
        .pubkey(key)
        .configure_client(|client| client.https_only(true).connect_timeout(Duration::from_secs(15)))
        .build().map_err(|_| "更新服务初始化失败")?;
    let update = tokio::time::timeout(Duration::from_secs(30), updater.check())
        .await.map_err(|_| "检查更新超时")?
        .map_err(|_| "无法检查更新，请稍后重试")?;
    if update.as_ref().is_some_and(|item| !secure_url(&item.download_url)) {
        return Err("更新下载地址需要 HTTPS".into());
    }
    if let Some(mut update) = update {
        update.timeout = Some(Duration::from_secs(600));
        let package = pending.take().and_then(|previous| {
            (previous.update.version == update.version && previous.update.signature == update.signature)
                .then_some(previous.package).flatten()
        });
        info.available = Some(update.version.clone());
        info.downloaded = package.is_some();
        *pending = Some(PendingUpdate { update, package });
    } else {
        *pending = None;
    }
    info.configured = true;
    Ok(info)
}

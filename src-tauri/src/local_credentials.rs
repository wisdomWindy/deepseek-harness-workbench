use crate::store::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    path::Path,
};

const LIMIT: u64 = 128 * 1024;

#[derive(Default, Deserialize, Serialize)]
struct Credentials {
    deepseek: Option<String>,
    #[serde(default)]
    mcp: BTreeMap<String, ConnectorCredential>,
}

#[derive(Deserialize, Serialize)]
struct ConnectorCredential {
    endpoint: String,
    token: String,
}

fn read(data: &Path) -> Result<Credentials> {
    let path = data.join("credentials.json");
    let metadata = match std::fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Credentials::default())
        }
        Err(_) => return Err("无法读取本地凭据文件".into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err("本地凭据路径无效".into());
        }
    }
    if !metadata.is_file() || metadata.len() > LIMIT {
        return Err("本地凭据文件格式或容量无效".into());
    }
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| "无法打开本地凭据文件")?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "无法读取本地凭据文件")?;
    if bytes.len() as u64 > LIMIT {
        return Err("本地凭据文件超出容量限制".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "本地凭据文件格式无效".into())
}

fn save(data: &Path, value: &Credentials) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| "无法编码本地凭据")?;
    if bytes.len() as u64 > LIMIT {
        return Err("本地凭据超出容量限制".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(data).map_err(|_| "无法创建本地凭据文件")?;
    file.write_all(&bytes).map_err(|_| "无法写入本地凭据文件")?;
    file.as_file()
        .sync_all()
        .map_err(|_| "无法刷新本地凭据文件")?;
    file.persist(data.join("credentials.json"))
        .map_err(|_| "无法替换本地凭据文件")?;
    Ok(())
}

pub fn deepseek(data: &Path) -> Result<Option<String>> {
    Ok(read(data)?.deepseek)
}

pub fn set_deepseek(data: &Path, key: Option<&str>) -> Result<()> {
    let key = key.map(str::trim);
    if key.is_some_and(|value| {
        !value.starts_with("sk-")
            || value.len() <= 3
            || value.len() > 256
            || !value.bytes().all(|byte| byte.is_ascii_graphic())
    }) {
        return Err("请检查 DeepSeek API Key 格式".into());
    }
    let mut value = read(data)?;
    value.deepseek = key.map(str::to_owned);
    save(data, &value)
}

pub fn connector_token(data: &Path, id: &str, endpoint: &str) -> Result<Option<String>> {
    Ok(read(data)?
        .mcp
        .remove(id)
        .filter(|entry| entry.endpoint == endpoint)
        .map(|entry| entry.token))
}

pub fn set_connector_token(
    data: &Path,
    id: &str,
    endpoint: &str,
    token: Option<&str>,
) -> Result<()> {
    let token = token.map(str::trim);
    if token.is_some_and(|value| {
        value.is_empty()
            || value.len() > 4096
            || !value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._~+/-=".contains(&byte))
    }) {
        return Err("MCP 令牌格式无效".into());
    }
    let mut value = read(data)?;
    if let Some(token) = token {
        value.mcp.insert(
            id.to_owned(),
            ConnectorCredential {
                endpoint: endpoint.to_owned(),
                token: token.to_owned(),
            },
        );
    } else if value.mcp.remove(id).is_none() {
        return Ok(());
    }
    save(data, &value)
}

#[cfg(test)]
#[test]
fn credentials_round_trip_and_mcp_tokens_stay_bound_to_the_endpoint() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path();
    assert_eq!(deepseek(data).unwrap(), None);
    set_deepseek(data, Some("sk-fixture")).unwrap();
    set_connector_token(
        data,
        "fixture",
        "https://mcp.example.test",
        Some("example-token"),
    )
    .unwrap();
    assert_eq!(deepseek(data).unwrap().as_deref(), Some("sk-fixture"));
    assert_eq!(
        connector_token(data, "fixture", "https://mcp.example.test")
            .unwrap()
            .as_deref(),
        Some("example-token")
    );
    assert_eq!(
        connector_token(data, "fixture", "https://alternate.example.test").unwrap(),
        None
    );
    set_deepseek(data, None).unwrap();
    assert_eq!(deepseek(data).unwrap(), None);
    set_connector_token(data, "fixture", "", None).unwrap();
    assert_eq!(
        connector_token(data, "fixture", "https://mcp.example.test").unwrap(),
        None
    );
}

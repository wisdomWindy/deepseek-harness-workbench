use crate::store::{db_error, Result, Turn};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{FromRow, Sqlite, SqlitePool, Transaction};
use std::{collections::HashMap, io::Cursor};

pub const MAX_FILES: usize = 8;
const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_TEXT: usize = 128 * 1024;
const MAX_DOCUMENT_BYTES: usize = 64 * 1024;

#[derive(Clone, Serialize, FromRow)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub turn_id: Option<String>,
    pub name: String,
    pub mime: String,
    pub bytes: i64,
}

#[derive(FromRow)]
pub struct Stored {
    #[sqlx(flatten)]
    pub item: Item,
    pub content: Vec<u8>,
}

#[derive(Deserialize)]
pub struct Upload {
    id: String,
    name: String,
    data: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryTurn {
    #[serde(flatten)]
    turn: Turn,
    attachments: Vec<Item>,
    tool_steps: Vec<crate::task_records::ToolStep>,
}

pub async fn list(pool: &SqlitePool, session: &str) -> Result<Vec<Item>> {
    sqlx::query_as("SELECT id,turn_id,name,mime,bytes FROM composer_attachments WHERE session_id=? AND turn_id IS NULL ORDER BY position,rowid")
        .bind(session).fetch_all(pool).await.map_err(db_error)
}

pub async fn history(pool: &SqlitePool, scene: &str, session: &str) -> Result<Vec<HistoryTurn>> {
    let turns = crate::conversation::turns(pool, scene, session).await?;
    let items: Vec<Item> = sqlx::query_as(
        "SELECT a.id,a.turn_id,a.name,a.mime,a.bytes FROM composer_attachments a JOIN turns t ON t.id=a.turn_id WHERE a.session_id=? AND t.scene_id=? ORDER BY a.position,a.rowid",
    ).bind(session).bind(scene).fetch_all(pool).await.map_err(db_error)?;
    let mut by_turn: HashMap<String, Vec<Item>> = HashMap::new();
    let steps: Vec<crate::task_records::ToolStep> = sqlx::query_as(
        "SELECT step.* FROM task_tool_steps step JOIN turns t ON t.id=step.attempt_id
         WHERE t.scene_id=? AND t.session_id=? ORDER BY step.ordinal")
        .bind(scene).bind(session).fetch_all(pool).await.map_err(db_error)?;
    let mut steps_by_turn = HashMap::<String, Vec<_>>::new();
    for step in steps {
        steps_by_turn.entry(step.attempt_id.clone()).or_default().push(step);
    }
    for item in items {
        if let Some(id) = item.turn_id.clone() {
            by_turn.entry(id).or_default().push(item);
        }
    }
    Ok(turns
        .into_iter()
        .map(|turn| {
            let attachments = by_turn.remove(&turn.id).unwrap_or_default();
            let tool_steps = steps_by_turn.remove(&turn.id).unwrap_or_default();
            HistoryTurn { turn, attachments, tool_steps }
        })
        .collect())
}

pub async fn store(pool: &SqlitePool, session: &str, upload: Upload) -> Result<Item> {
    uuid::Uuid::parse_str(&upload.id).map_err(|_| "附件标识无效")?;
    if upload.data.len() > MAX_BYTES.div_ceil(3) * 4 {
        return Err("单个附件超过 2 MB".into());
    }
    let name: String = upload
        .name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| !c.is_control())
        .take(255)
        .collect();
    if name.trim().is_empty() {
        return Err("附件文件名为空".into());
    }
    let data = STANDARD
        .decode(&upload.data)
        .map_err(|_| "文件内容编码无效")?;
    if data.is_empty() || data.len() > MAX_BYTES {
        return Err("请添加 2 MB 以内的非空文件".into());
    }
    let mime = classify(&name, &data)?;
    let bytes = data.len() as i64;
    if let Some(existing) = sqlx::query_as::<_, Item>("SELECT id,turn_id,name,mime,bytes FROM composer_attachments WHERE session_id=? AND id=? AND turn_id IS NULL")
        .bind(session).bind(&upload.id).fetch_optional(pool).await.map_err(db_error)? {
        return Ok(existing);
    }
    let inserted = sqlx::query("INSERT INTO composer_attachments(id,session_id,name,mime,bytes,content,position)
        SELECT ?,?,?,?,?,?,coalesce(max(position),-1)+1 FROM composer_attachments WHERE session_id=? AND turn_id IS NULL
        HAVING count(*) < ? AND coalesce(sum(bytes),0)+? <= ?")
        .bind(&upload.id).bind(session).bind(&name).bind(mime).bind(bytes).bind(data).bind(session)
        .bind(MAX_FILES as i64).bind(bytes).bind(MAX_BYTES as i64).execute(pool).await.map_err(db_error)?;
    if inserted.rows_affected() != 1 {
        return Err("每条消息最多 8 个附件，合计 2 MB".into());
    }
    Ok(Item {
        id: upload.id,
        turn_id: None,
        name,
        mime: mime.into(),
        bytes,
    })
}

fn classify(name: &str, data: &[u8]) -> Result<&'static str> {
    let format = image::guess_format(data).ok();
    let image_mime = match format {
        Some(image::ImageFormat::Png) => Some("image/png"),
        Some(image::ImageFormat::Jpeg) => Some("image/jpeg"),
        Some(image::ImageFormat::WebP) => Some("image/webp"),
        Some(image::ImageFormat::Gif) => Some("image/gif"),
        _ => None,
    };
    if let Some(mime) = image_mime {
        let reader = image::ImageReader::with_format(Cursor::new(data), format.unwrap());
        let (width, height) = reader.into_dimensions().map_err(|_| "图片无法读取")?;
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Err("图片宽高上限为 4096 像素".into());
        }
        return Ok(mime);
    }
    let extension = name
        .rsplit_once('.')
        .map(|(_, value)| value.to_ascii_lowercase());
    if let Some(mime) = match extension.as_deref() {
        Some("docx") => Some(crate::document_text::WORD),
        Some("xlsx") => Some(crate::document_text::EXCEL),
        _ => None,
    } {
        crate::document_text::extract(mime, data)?;
        return Ok(mime);
    }
    if matches!(
        extension.as_deref(),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "svg"
                | "bmp"
                | "tiff"
                | "ico"
                | "heic"
                | "avif"
        )
    ) {
        return Err("请选择有效的 PNG、JPEG、WebP 或 GIF 图片".into());
    }
    if data.len() <= MAX_TEXT && !data.contains(&0) && std::str::from_utf8(data).is_ok() {
        return Ok("text/plain");
    }
    Err("支持 PNG、JPEG、WebP、GIF、DOCX、XLSX 和 128 KB 以内的 UTF-8 文本文件".into())
}

pub async fn remove(pool: &SqlitePool, session: &str, id: &str) -> Result<()> {
    sqlx::query("DELETE FROM composer_attachments WHERE session_id=? AND id=? AND turn_id IS NULL")
        .bind(session)
        .bind(id)
        .execute(pool)
        .await
        .map_err(db_error)?;
    Ok(())
}

pub async fn read(pool: &SqlitePool, scene: &str, session: &str, id: &str) -> Result<Stored> {
    sqlx::query_as("SELECT a.id,a.turn_id,a.name,a.mime,a.bytes,a.content FROM composer_attachments a
        JOIN sessions s ON s.id=a.session_id WHERE s.scene_id=? AND s.id=? AND a.id=? AND a.content IS NOT NULL")
        .bind(scene).bind(session).bind(id).fetch_optional(pool).await.map_err(db_error)?
        .ok_or_else(|| "附件不存在或不属于这个会话".into())
}

pub async fn claim(
    tx: &mut Transaction<'_, Sqlite>,
    session: &str,
    turn: &str,
    ids: &[String],
    files: &[(String, usize)],
) -> Result<Vec<Stored>> {
    let mut items = Vec::new();
    for (position, id) in ids.iter().enumerate() {
        let item = sqlx::query_as::<_, Stored>("UPDATE composer_attachments SET turn_id=?,position=?
            WHERE session_id=? AND id=? AND turn_id IS NULL RETURNING id,turn_id,name,mime,bytes,content")
            .bind(turn).bind(position as i64).bind(session).bind(id).fetch_optional(&mut **tx).await.map_err(db_error)?
            .ok_or("草稿附件已变化，请重新确认发送")?;
        items.push(item);
    }
    for (index, (path, bytes)) in files.iter().enumerate() {
        sqlx::query("INSERT INTO composer_attachments(id,session_id,turn_id,name,mime,bytes,position) VALUES(?,?,?,?,'workspace',?,?)")
            .bind(crate::store::id()).bind(session).bind(turn).bind(path).bind(*bytes as i64).bind((items.len()+index) as i64)
            .execute(&mut **tx).await.map_err(db_error)?;
    }
    Ok(items)
}

pub async fn queued_items(
    tx: &mut Transaction<'_, Sqlite>,
    session: &str,
    turn: &str,
) -> Result<Vec<Stored>> {
    sqlx::query_as("SELECT id,turn_id,name,mime,bytes,content FROM composer_attachments
        WHERE session_id=? AND turn_id=? AND content IS NOT NULL ORDER BY position,rowid")
        .bind(session).bind(turn).fetch_all(&mut **tx).await.map_err(db_error)
}

pub fn model_input(items: Vec<Stored>) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut texts = Vec::new();
    let mut images = Vec::new();
    let mut remaining = MAX_DOCUMENT_BYTES;
    for item in items {
        if item.item.mime.starts_with("image/") {
            texts.push(json!({"name":item.item.name,"image":true}));
            images.push(json!({"type":"image","source":{"type":"base64","media_type":item.item.mime,"data":STANDARD.encode(item.content)}}));
        } else if matches!(item.item.mime.as_str(), crate::document_text::WORD | crate::document_text::EXCEL) {
            let (text, truncated) = crate::document_text::extract(&item.item.mime, &item.content)?;
            let end = text.floor_char_boundary(remaining.min(text.len()));
            remaining -= end;
            texts.push(json!({"name":item.item.name,"text":&text[..end],"truncated":truncated || end < text.len()}));
        } else if let Ok(text) = std::str::from_utf8(&item.content) {
            let end = text.floor_char_boundary(remaining.min(text.len()));
            remaining -= end;
            texts.push(
                json!({"name":item.item.name,"text":&text[..end],"truncated":end < text.len()}),
            );
        }
    }
    Ok((texts, images))
}

pub fn image_url(item: Stored) -> Result<String> {
    if !item.item.mime.starts_with("image/") {
        return Err("附件不是图片".into());
    }
    Ok(format!(
        "data:{};base64,{}",
        item.item.mime,
        STANDARD.encode(item.content)
    ))
}

pub fn add_request_images(payload: &mut Value, marker: &str, images: &[Value]) -> Result<()> {
    if !replace_request_images(payload, marker, images)? {
        return Err("模型图片引用缺失".into());
    }
    Ok(())
}

pub fn replace_request_images(payload: &mut Value, marker: &str, images: &[Value]) -> Result<bool> {
    let mut found = false;
    if let Some(messages) = payload["messages"].as_array_mut() {
        for message in messages
            .iter_mut()
            .filter(|message| message["role"] == "user")
        {
            let Some(content) = message["content"].as_array_mut() else {
                continue;
            };
            if let Some(index) = content
                .iter()
                .position(|block| block["type"] == "text" && block["text"] == marker)
            {
                if found {
                    return Err("模型图片引用重复".into());
                }
                content.splice(index..=index, images.iter().cloned());
                found = true;
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn attachments_move_atomically_from_their_draft_to_history() {
        let directory = tempfile::tempdir().unwrap();
        let pool = crate::store::open(&directory.path().join("test.sqlite3")).await.unwrap();
        let scene = crate::store::scene(&pool, "code").await.unwrap();
        let id = crate::store::id();
        let item = store(&pool, &scene.session_id, Upload {
            id:id.clone(), name:"notes.md".into(), data:STANDARD.encode("附件正文"),
        }).await.unwrap();
        assert_eq!(item.mime,"text/plain");
        assert!(read(&pool,"docs",&scene.session_id,&id).await.is_err());
        let turn = crate::store::id();
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev) VALUES(?,'code',?,'',1)")
            .bind(&turn).bind(&scene.session_id).execute(&mut *tx).await.unwrap();
        assert!(claim(&mut tx,&scene.session_id,&turn,&[id.clone(),"missing".into()],&[]).await.is_err());
        tx.rollback().await.unwrap();
        assert_eq!(list(&pool,&scene.session_id).await.unwrap().len(),1);
        let mut tx = pool.begin().await.unwrap();
        sqlx::query("INSERT INTO turns(id,scene_id,session_id,prompt,identity_rev) VALUES(?,'code',?,'',1)")
            .bind(&turn).bind(&scene.session_id).execute(&mut *tx).await.unwrap();
        let (texts, images)=model_input(claim(&mut tx,&scene.session_id,&turn,&[id.clone()],&[]).await.unwrap()).unwrap();
        tx.commit().await.unwrap();
        assert_eq!(texts[0]["text"],"附件正文");
        assert!(images.is_empty());
        assert!(list(&pool,&scene.session_id).await.unwrap().is_empty());
        let history=history(&pool,"code",&scene.session_id).await.unwrap();
        assert_eq!(history[0].attachments[0].id,id);
    }
}

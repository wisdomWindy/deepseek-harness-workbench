use crate::store::{db_error, Result, Scene};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const TEXT_LIMIT: u64 = 256 * 1024;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub directory: bool,
    pub bytes: u64,
}

#[derive(Serialize)]
pub struct TextFile {
    pub path: String,
    pub body: String,
    pub baseline: String,
}

fn io_error(error: std::io::Error) -> String {
    format!("文件操作失败（{}）", error.kind())
}

pub(crate) fn relative(part: &str) -> Result<PathBuf> {
    if part.contains(':')
        || part
            .split(['/', '\\'])
            .any(|segment| segment == ".." || segment.ends_with(['.', ' ']))
    {
        return Err("文件路径超出授权范围".into());
    }
    let path = Path::new(part);
    if path
        .components()
        .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err("仅允许使用工作区相对路径".into());
    }
    Ok(path.into())
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn resolve(scene: &Scene, part: &str) -> Result<PathBuf> {
    resolve_at(
        Path::new(scene.root.as_deref().ok_or("请先选择项目目录")?),
        part,
    )
}

pub(crate) fn resolve_at(configured: &Path, part: &str) -> Result<PathBuf> {
    let root = configured.canonicalize().map_err(io_error)?;
    if configured != root || linked(&fs::symlink_metadata(configured).map_err(io_error)?) {
        return Err("目录位置已变动，请重新选择".into());
    }
    let mut target = root.clone();
    for component in relative(part)?.components() {
        target.push(component);
        if linked(&fs::symlink_metadata(&target).map_err(io_error)?) {
            return Err("链接和重解析点不在授权范围内".into());
        }
    }
    let canonical = target.canonicalize().map_err(io_error)?;
    if !canonical.starts_with(&root) {
        return Err("文件路径超出授权范围".into());
    }
    Ok(canonical)
}

pub fn select_root(path: &str) -> Result<String> {
    let canonical = Path::new(path).canonicalize().map_err(io_error)?;
    if !canonical.is_dir() {
        return Err("请选择文件夹".into());
    }
    canonical
        .into_os_string()
        .into_string()
        .map_err(|_| "目录名称无法显示".into())
}

pub async fn finish_scene_cleanup(pool: &SqlitePool, data: &Path) -> Result<bool> {
    let paths: Vec<String> = sqlx::query_scalar("SELECT path FROM scene_cleanup")
        .fetch_all(pool).await.map_err(db_error)?;
    if paths.is_empty() {
        return Ok(true);
    }
    let root = data.canonicalize().map_err(io_error)?;
    let mut complete = true;
    for path in paths {
        let removed = resolve_at(&root, &path).and_then(|target| {
            fs::remove_dir_all(target).map_err(io_error)
        });
        if removed.is_ok() || matches!(fs::symlink_metadata(root.join(relative(&path)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        {
            sqlx::query("DELETE FROM scene_cleanup WHERE path=?")
                .bind(path).execute(pool).await.map_err(db_error)?;
        } else {
            complete = false;
        }
    }
    Ok(complete)
}

pub fn save_memory_version(data: &Path, id: &str, revision: i64, body: &str) -> Result<()> {
    use std::io::Write;
    uuid::Uuid::parse_str(id).map_err(|_| "记忆标识无效")?;
    if revision < 1 {
        return Err("记忆版本无效".into());
    }
    let root = data.canonicalize().map_err(io_error)?;
    let mut folder = root.clone();
    for component in ["memories", id, &revision.to_string()] {
        folder.push(component);
        match fs::create_dir(&folder) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(io_error(error)),
        }
        let metadata = fs::symlink_metadata(&folder).map_err(io_error)?;
        if !metadata.is_dir() || linked(&metadata) {
            return Err("记忆版本目录无效".into());
        }
    }
    let path = folder.join(format!("{}.md", hash(body)));
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && !linked(&metadata) && metadata.len() == body.len() as u64 => {
            if fs::read_to_string(&path).map_err(io_error)? == body {
                return Ok(());
            }
            return Err("记忆版本文件校验失败".into());
        }
        Ok(_) => return Err("记忆版本文件路径无效".into()),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(io_error(error)),
        Err(_) => {}
    }
    let mut temporary = tempfile::NamedTempFile::new_in(folder).map_err(io_error)?;
    temporary.write_all(body.as_bytes()).map_err(io_error)?;
    temporary.as_file().sync_all().map_err(io_error)?;
    temporary.persist_noclobber(&path).map_err(|error| io_error(error.error))?;
    if fs::read_to_string(path).map_err(io_error)? != body {
        return Err("记忆版本文件校验失败".into());
    }
    Ok(())
}

pub async fn migrate_memory_files(pool: &SqlitePool, data: &Path) -> Result<()> {
    let done: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memory_file_migration)")
        .fetch_one(pool).await.map_err(db_error)?;
    if done {
        return Ok(());
    }
    let versions: Vec<(String, i64, String)> =
        sqlx::query_as("SELECT memory_id,revision,body FROM memory_versions")
            .fetch_all(pool).await.map_err(db_error)?;
    for (id, revision, body) in versions {
        save_memory_version(data, &id, revision, &body)?;
    }
    sqlx::query("INSERT OR IGNORE INTO memory_file_migration(id) VALUES(1)")
        .execute(pool).await.map_err(db_error)?;
    Ok(())
}

pub fn list(scene: &Scene, part: &str) -> Result<Vec<Entry>> {
    let dir = resolve(scene, part)?;
    let mut values = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_error)?.take(1000).flatten() {
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if linked(&meta) {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if relative(&name).is_err() {
            continue;
        }
        let path = if part.is_empty() {
            name.clone()
        } else {
            format!("{part}/{name}")
        };
        values.push(Entry {
            name,
            path,
            directory: meta.is_dir(),
            bytes: meta.len(),
        });
    }
    values.sort_by_cached_key(|entry| (!entry.directory, entry.name.to_lowercase()));
    Ok(values)
}

pub fn hash(body: &str) -> String {
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

pub fn read(scene: &Scene, part: &str) -> Result<TextFile> {
    let target = resolve(scene, part)?;
    read_target(&target, part)
}

pub fn read_for_agent(data: &Path, scene: &Scene, part: &str) -> Result<TextFile> {
    let target = resolve(scene, part)?;
    let app_data = data.canonicalize().map_err(io_error)?;
    if target.starts_with(app_data) {
        return Err("工作台内部数据不能作为项目文件授权给 Agent".into());
    }
    read_target(&target, part)
}

#[cfg(test)]
#[tokio::test]
async fn agent_project_scope_excludes_workbench_data() {
    let folder = tempfile::tempdir().unwrap();
    let data = folder.path().join("app-data");
    fs::create_dir(&data).unwrap();
    fs::write(data.join("credentials.json"), "{}").unwrap();
    fs::write(folder.path().join("notes.md"), "Example").unwrap();
    let pool = crate::store::open(&data.join("test.sqlite")).await.unwrap();
    let mut scene = crate::store::scene(&pool, "code").await.unwrap();
    scene.root = Some(select_root(folder.path().to_str().unwrap()).unwrap());
    assert!(read_for_agent(&data, &scene, "app-data/credentials.json").is_err());
    assert_eq!(read_for_agent(&data, &scene, "notes.md").unwrap().body, "Example");
}

pub(crate) fn read_target(target: &Path, part: &str) -> Result<TextFile> {
    if !target.is_file() {
        return Err("目标不是文件".into());
    }
    let mut bytes = Vec::new();
    File::open(target)
        .map_err(io_error)?
        .take(TEXT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(io_error)?;
    if bytes.len() as u64 > TEXT_LIMIT {
        return Err("文本文件超过 256 KiB，请拆分后打开或引用".into());
    }
    let body = String::from_utf8(bytes).map_err(|_| "仅支持 UTF-8 文本")?;
    if body.contains('\0') {
        return Err("此文件无法作为文本打开".into());
    }
    Ok(TextFile {
        path: part.into(),
        baseline: hash(&body),
        body,
    })
}

pub fn write(scene: &Scene, part: &str, baseline: &str, body: &str) -> Result<TextFile> {
    if body.len() as u64 > TEXT_LIMIT || body.contains('\0') {
        return Err("仅支持 256 KB 以内的 UTF-8 文本".into());
    }
    let target = resolve(scene, part)?;
    let mut temporary = tempfile::NamedTempFile::new_in(target.parent().ok_or("文件没有父目录")?)
        .map_err(io_error)?;
    temporary
        .as_file()
        .set_permissions(fs::metadata(&target).map_err(io_error)?.permissions())
        .map_err(io_error)?;
    temporary.write_all(body.as_bytes()).map_err(io_error)?;
    temporary.as_file().sync_all().map_err(io_error)?;
    if read(scene, part)?.baseline != baseline {
        return Err("文件已在外部修改，请重新打开后比较差异".into());
    }
    if resolve(scene, part)? != target {
        return Err("文件位置已变化".into());
    }
    temporary
        .persist(target)
        .map_err(|error| io_error(error.error))?;
    read(scene, part)
}

#[derive(Serialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    pub revision: String,
    pub enabled: bool,
    #[serde(rename = "autoUse")]
    pub auto_use: bool,
    #[serde(skip)]
    bundled_scene: Option<String>,
    #[serde(skip)]
    file: PathBuf,
    #[serde(skip)]
    modified: std::time::SystemTime,
    #[serde(skip)]
    length: u64,
    #[serde(skip)]
    digest: Option<String>,
    #[serde(skip)]
    discovered_root: Option<PathBuf>,
    #[serde(skip)]
    configured: bool,
}

pub fn published_skill(
    id: String,
    name: String,
    description: String,
    source: String,
    revision: i64,
    file: PathBuf,
    digest: String,
) -> Option<Skill> {
    let meta = fs::symlink_metadata(&file).ok()?;
    if linked(&meta) || !meta.is_file() || meta.len() > 64 * 1024 {
        return None;
    }
    Some(Skill {
        id,
        name,
        description,
        source,
        revision: revision.to_string(),
        enabled: true,
        auto_use: false,
        bundled_scene: None,
        file,
        modified: meta.modified().ok()?,
        length: meta.len(),
        digest: Some(digest),
        discovered_root: None,
        configured: false,
    })
}

pub async fn skill_directories(pool: &SqlitePool) -> Result<Vec<String>> {
    sqlx::query_scalar("SELECT path FROM skill_directories ORDER BY path")
        .fetch_all(pool).await.map_err(db_error)
}

#[cfg(test)]
async fn add_skill_directory(pool: &SqlitePool, app_data: &Path, path: &str) -> Result<String> {
    let path = select_root(path)?;
    if Path::new(&path).starts_with(app_data.canonicalize().map_err(io_error)?) {
        return Err("应用管理的技能目录已按场景归属收录".into());
    }
    sqlx::query("INSERT OR IGNORE INTO skill_directories(path) VALUES(?)")
        .bind(&path).execute(pool).await.map_err(db_error)?;
    Ok(path)
}

#[cfg(test)]
async fn remove_skill_directory(pool: &SqlitePool, path: &str) -> Result<()> {
    let mut tx = pool.begin().await.map_err(db_error)?;
    sqlx::query("DELETE FROM skill_directories WHERE path=?")
        .bind(path).execute(&mut *tx).await.map_err(db_error)?;
    sqlx::query("DELETE FROM skill_index WHERE root=?")
        .bind(path).execute(&mut *tx).await.map_err(db_error)?;
    tx.commit().await.map_err(db_error)
}

pub async fn skill_source_enabled(pool: &SqlitePool, skill: &Skill) -> Result<bool> {
    if let Some(scene_id) = &skill.bundled_scene {
        return bundled_skill_enabled(pool, scene_id, &skill.id).await;
    }
    if !skill.configured {
        return Ok(true);
    }
    let Some(path) = skill.discovered_root.as_ref().and_then(|path| path.to_str()) else {
        return Ok(false);
    };
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM skill_directories WHERE path=?)")
        .bind(path).fetch_one(pool).await.map_err(db_error)
}

pub const BUNDLED_DELIVERY_SKILL: &str = "builtin:source-based-delivery";

async fn bundled_skill_enabled(pool: &SqlitePool, scene: &str, id: &str) -> Result<bool> {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM enabled_bundled_skills WHERE scene_id=? AND skill_id=?)")
        .bind(scene).bind(id).fetch_one(pool).await.map_err(db_error)
}

pub async fn bundled_skill(pool: &SqlitePool, resources: &Path, scene: &str) -> Result<Option<Skill>> {
    let embedded = include_str!("../skills/source-based-delivery/SKILL.md").replace("\r\n", "\n");
    let Some((name, description, _)) = crate::replay::skill_header(&embedded) else {
        return Err("内置技能声明无效".into());
    };
    let file = resources.join("skills/source-based-delivery/SKILL.md");
    let root = resources.canonicalize().map_err(io_error)?;
    if resolve_at(&root, "skills/source-based-delivery/SKILL.md").is_err() {
        return Ok(None);
    }
    let canonical = file.canonicalize().map_err(io_error)?;
    let Some(mut skill) = published_skill(BUNDLED_DELIVERY_SKILL.into(), name, description,
        "内置".into(), 1, canonical, hash(&embedded)) else {
        return Ok(None);
    };
    skill.enabled = bundled_skill_enabled(pool, scene, &skill.id).await?;
    skill.bundled_scene = Some(scene.to_owned());
    skill.discovered_root = Some(root);
    Ok(Some(skill))
}

#[cfg(test)]
#[tokio::test]
async fn bundled_skill_checks_its_packaged_body_and_scene_enablement() {
    let fixture = tempfile::tempdir().unwrap();
    let pool = crate::store::open(&fixture.path().join("data.sqlite")).await.unwrap();
    let directory = fixture.path().join("skills/source-based-delivery");
    fs::create_dir_all(&directory).unwrap();
    let file = directory.join("SKILL.md");
    fs::write(&file, include_str!("../skills/source-based-delivery/SKILL.md")).unwrap();
    let first = bundled_skill(&pool, fixture.path(), "code").await.unwrap().unwrap();
    assert!(!first.enabled);
    assert!(skill_body(&first).unwrap().contains("确认用户本轮授权"));
    sqlx::query("INSERT INTO enabled_bundled_skills(scene_id,skill_id) VALUES('code',?)")
        .bind(BUNDLED_DELIVERY_SKILL).execute(&pool).await.unwrap();
    assert!(skill_source_enabled(&pool, &first).await.unwrap());
    assert!(!bundled_skill(&pool, fixture.path(), "docs").await.unwrap().unwrap().enabled);
    fs::write(file, "changed").unwrap();
    let changed = bundled_skill(&pool, fixture.path(), "code").await.unwrap().unwrap();
    assert!(skill_body(&changed).is_err());
}

#[derive(sqlx::FromRow)]
struct SkillHeader {
    file: String,
    modified: String,
    bytes: i64,
    name: String,
    description: String,
    revision: String,
}

fn read_skill_header(file: &Path) -> Option<(String, String, String)> {
    let mut head = Vec::new();
    File::open(file).ok()?.take(8192).read_to_end(&mut head).ok()?;
    let text = String::from_utf8_lossy(&head);
    let yaml = text.trim_start_matches('\u{feff}').strip_prefix("---")?
        .trim_start_matches(['\r', '\n']).split_once("\n---")?.0;
    let values: serde_yaml::Value = serde_yaml::from_str(yaml).ok()?;
    let name: String = values["name"].as_str()?.trim().chars().take(120).collect();
    let description: String = values["description"].as_str()?.trim().chars().take(320).collect();
    if name.is_empty() || description.is_empty() {
        return None;
    }
    Some((name, description, hash(yaml)))
}

pub async fn skills(pool: &SqlitePool, data: &Path, scene_id: &str, home: Option<PathBuf>) -> Result<Vec<Skill>> {
    let mut sources = vec![
        (data.join("scenes").join(scene_id).join("skills"), "场景", false),
        (data.join("skills/shared"), "共享", false),
    ];
    if let Some(home) = home {
        sources.extend([
            (home.join(".agents/skills"), "~/.agents/skills", false),
            (home.join(".dsh/skills"), "~/.dsh/skills", false),
        ]);
    }
    sources.extend(skill_directories(pool).await?.into_iter()
        .map(|path| (PathBuf::from(path), "自定义目录", true)));
    let mut index = Vec::new();
    let mut scanned = HashSet::new();
    for (requested, source, configured) in sources {
        let Ok(folder) = requested.canonicalize() else {
            continue;
        };
        if (configured && requested != folder) || !scanned.insert(folder.clone()) {
            continue;
        }
        let Some(root) = folder.to_str() else { continue };
        let previous: Vec<SkillHeader> = sqlx::query_as(
            "SELECT file,modified,bytes,name,description,revision FROM skill_index WHERE root=?",
        ).bind(root).fetch_all(pool).await.map_err(db_error)?;
        let mut previous: HashMap<_, _> = previous.into_iter().map(|row| (row.file.clone(), row)).collect();
        let mut updates = Vec::new();
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        for entry in entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir())).take(300) {
            let dir = entry.path();
            if !matches!(fs::symlink_metadata(&dir), Ok(meta) if meta.is_dir() && !linked(&meta)) {
                continue;
            }
            let file = dir.join("SKILL.md");
            let Ok(meta) = fs::symlink_metadata(&file) else {
                continue;
            };
            if !meta.is_file() || linked(&meta) || meta.len() > 64 * 1024 {
                continue;
            }
            let Ok(modified) = meta.modified() else {
                continue;
            };
            let Some(key) = file.to_str() else { continue };
            let stamp = format!("{modified:?}");
            let bytes = meta.len() as i64;
            let (name, description, revision) = match previous.get(key) {
                Some(row) if row.modified == stamp && row.bytes == bytes => {
                    (row.name.clone(), row.description.clone(), row.revision.clone())
                }
                _ => {
                    let Some((name, description, header)) = read_skill_header(&file) else { continue };
                    let revision = hash(&format!("{header}\n{stamp}\n{bytes}"));
                    updates.push(SkillHeader {
                        file: key.to_owned(), modified: stamp, bytes,
                        name: name.clone(), description: description.clone(), revision: revision.clone(),
                    });
                    (name, description, revision)
                }
            };
            previous.remove(key);
            index.push(Skill {
                enabled: true,
                bundled_scene: None,
                id: hash(key),
                name,
                description,
                source: source.into(),
                revision,
                file,
                modified,
                length: meta.len(),
                digest: None,
                discovered_root: Some(folder.clone()),
                configured,
                auto_use: false,
            });
        }
        if updates.is_empty() && previous.is_empty() {
            continue;
        }
        let mut tx = pool.begin().await.map_err(db_error)?;
        for key in previous.keys() {
            sqlx::query("DELETE FROM skill_index WHERE root=? AND file=?")
                .bind(root).bind(key).execute(&mut *tx).await.map_err(db_error)?;
        }
        for row in updates {
            sqlx::query("INSERT INTO skill_index(root,file,modified,bytes,name,description,revision)
                VALUES(?,?,?,?,?,?,?) ON CONFLICT(root,file) DO UPDATE SET modified=excluded.modified,
                bytes=excluded.bytes,name=excluded.name,description=excluded.description,revision=excluded.revision")
                .bind(root).bind(row.file).bind(row.modified).bind(row.bytes).bind(row.name).bind(row.description).bind(row.revision)
                .execute(&mut *tx).await.map_err(db_error)?;
        }
        tx.commit().await.map_err(db_error)?;
    }
    index.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(index)
}

pub fn skill_body(skill: &Skill) -> Result<String> {
    if let Some(root) = &skill.discovered_root {
        let part = skill.file.strip_prefix(root).ok().and_then(Path::to_str)
            .ok_or("技能路径已变化")?;
        resolve_at(root, part)?;
    }
    let meta = fs::symlink_metadata(&skill.file).map_err(io_error)?;
    if !meta.is_file()
        || linked(&meta)
        || meta.len() != skill.length
        || meta.modified().ok() != Some(skill.modified)
        || !matches!(skill.file.parent().and_then(|path|fs::symlink_metadata(path).ok()),Some(meta) if meta.is_dir()&&!linked(&meta))
    {
        return Err("技能正文无法加载".into());
    }
    let body = fs::read_to_string(&skill.file).map_err(io_error)?;
    let verification_body = if skill.bundled_scene.is_some() { body.replace("\r\n", "\n") } else { body.clone() };
    if skill
        .digest
        .as_ref()
        .is_some_and(|digest| digest != &hash(&verification_body))
    {
        return Err("已发布技能的内容校验失败".into());
    }
    Ok(body)
}

#[cfg(test)]
#[tokio::test]
async fn configured_skill_index_survives_restart_and_refreshes_changed_headers() {
    let data = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let skill_folder = directory.path().join("sample");
    fs::create_dir_all(&skill_folder).unwrap();
    let file = skill_folder.join("SKILL.md");
    fs::write(&file, "---\nname: Sample\ndescription: First\n---\nBody").unwrap();
    let db = data.path().join("test.sqlite");
    let pool = crate::store::open(&db).await.unwrap();
    let root = add_skill_directory(&pool, data.path(), directory.path().to_str().unwrap()).await.unwrap();
    let first = skills(&pool, data.path(), "code", None).await.unwrap().pop().unwrap();
    assert_eq!(first.description, "First");
    pool.close().await;
    let pool = crate::store::open(&db).await.unwrap();
    assert_eq!(skill_directories(&pool).await.unwrap(), [root.clone()]);
    assert_eq!(skills(&pool, data.path(), "docs", None).await.unwrap()[0].revision, first.revision);
    fs::write(&file, "---\nname: Sample\ndescription: Updated header\n---\nBody").unwrap();
    let updated = skills(&pool, data.path(), "docs", None).await.unwrap().pop().unwrap();
    assert_ne!(updated.revision, first.revision);
    assert_eq!(updated.description, "Updated header");
    remove_skill_directory(&pool, &root).await.unwrap();
    assert!(!skill_source_enabled(&pool, &updated).await.unwrap());
    assert!(skills(&pool, data.path(), "code", None).await.unwrap().is_empty());
    assert!(file.is_file());
}

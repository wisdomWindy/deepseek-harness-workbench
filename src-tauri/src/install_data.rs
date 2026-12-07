use fs2::FileExt;
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

pub fn lock_data(data: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(data.join("workbench.lock"))?;
    FileExt::try_lock_exclusive(&lock)
        .map_err(|_| io::Error::other("此数据目录已由另一个场景工作台实例使用"))?;
    Ok(lock)
}

pub fn prepare(data: &Path, legacy: &Path) -> io::Result<()> {
    if data.try_exists()? || !legacy.try_exists()? || data.starts_with(legacy) {
        return fs::create_dir_all(data);
    }

    let parent = data.parent().ok_or_else(|| io::Error::other("安装目录无效"))?;
    let _legacy_lock = lock_data(legacy)
        .map_err(|error| io::Error::other(format!("请先退出旧版工作台。无法锁定旧数据目录：{error}")))?;
    if data.try_exists()? {
        return Ok(());
    }

    let staging = tempfile::Builder::new().prefix("data-import-").tempdir_in(parent)?;
    copy_tree(legacy, staging.path(), true)?;
    fs::rename(staging.path(), data)
}

fn copy_tree(source: &Path, target: &Path, root: bool) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if root && (name == "workbench.lock" || name == "workbench.sqlite3-shm") {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())?;
        #[cfg(windows)]
        let linked = {
            use std::os::windows::fs::MetadataExt;
            metadata.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let linked = metadata.file_type().is_symlink();
        if linked {
            continue;
        }
        let destination = target.join(name);
        if metadata.is_dir() {
            fs::create_dir(&destination)?;
            copy_tree(&entry.path(), &destination, false)?;
        } else if metadata.is_file() {
            fs::copy(entry.path(), &destination)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn migrates_closed_legacy_data_once_and_keeps_the_original() {
    let folder = tempfile::tempdir().unwrap();
    let install = folder.path().join("install");
    let legacy = folder.path().join("legacy");
    let data = install.join("data");
    fs::create_dir(&install).unwrap();
    fs::create_dir_all(legacy.join("dsh/sessions")).unwrap();
    fs::write(legacy.join("workbench.sqlite3"), "database fixture").unwrap();
    fs::write(legacy.join("workbench.sqlite3-wal"), "pending transactions").unwrap();
    fs::write(legacy.join("workbench.sqlite3-shm"), "shared memory").unwrap();
    fs::write(legacy.join("dsh/sessions/history.jsonl"), "history fixture").unwrap();
    fs::write(legacy.join("credentials.json"), "{}").unwrap();

    let legacy_lock = lock_data(&legacy).unwrap();
    assert!(prepare(&data, &legacy).is_err());
    assert!(!data.exists());
    drop(legacy_lock);

    prepare(&data, &legacy).unwrap();
    assert_eq!(fs::read(data.join("workbench.sqlite3")).unwrap(), b"database fixture");
    assert_eq!(fs::read(data.join("workbench.sqlite3-wal")).unwrap(), b"pending transactions");
    assert!(data.join("dsh/sessions/history.jsonl").is_file());
    assert!(data.join("credentials.json").is_file());
    assert!(!data.join("workbench.sqlite3-shm").exists());
    assert!(legacy.join("workbench.sqlite3").is_file());

    fs::write(data.join("workbench.sqlite3"), "new database").unwrap();
    prepare(&data, &legacy).unwrap();
    assert_eq!(fs::read(data.join("workbench.sqlite3")).unwrap(), b"new database");
}

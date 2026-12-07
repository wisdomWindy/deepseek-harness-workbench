#![cfg(windows)]

use crate::store::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
};
use tempfile::{NamedTempFile, TempDir};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT,
};

const CURRENT: &str = "session.v4.jsonl";
const GENERATIONS: [&str; 5] = [
    "session.jsonl",
    "session.v1.jsonl",
    "session.v2.jsonl",
    "session.v3.jsonl",
    CURRENT,
];

#[derive(PartialEq, Eq)]
struct Snapshot {
    digest: [u8; 32],
    complete_bytes: u64,
}

pub struct Staging {
    scratch: TempDir,
    id: String,
    destination: Option<PathBuf>,
    baseline: Option<Snapshot>,
}

impl Staging {
    pub fn prepare(data: &Path, id: String, ephemeral: bool) -> Result<Self> {
        let uuid = uuid::Uuid::parse_str(&id).map_err(|_| "运行时会话标识无效")?;
        if uuid.to_string() != id {
            return Err("运行时会话标识格式无效".into());
        }
        // The AppContainer needs a low-integrity label, which the install directory may deny.
        let scratch = tempfile::Builder::new().prefix("scene-dsh-").tempdir()
            .map_err(|error| format!("无法创建运行时暂存目录（{error}）"))?;
        let mut staged = Self {
            scratch,
            id,
            destination: None,
            baseline: None,
        };
        staged
            .prepare_files(data, ephemeral)
            .map_err(|error| format!("无法准备运行时会话（{error}）"))?;
        Ok(staged)
    }

    fn prepare_files(&mut self, data: &Path, ephemeral: bool) -> io::Result<()> {
        let local = self.root().join("_no-cwd").join(&self.id);
        fs::create_dir_all(&local)?;
        if ephemeral {
            return Ok(());
        }
        let permanent = session_dir(data, &self.id)?;
        for name in GENERATIONS {
            if let Some(mut source) = open_log(&permanent.join(name))? {
                let mut target = File::create(local.join(name))?;
                io::copy(&mut source, &mut target)?;
                if name == CURRENT {
                    self.baseline = Some(snapshot(&mut source)?);
                }
            }
        }
        self.destination = Some(permanent);
        Ok(())
    }

    pub fn scratch(&self) -> &Path {
        self.scratch.path()
    }

    pub fn root(&self) -> PathBuf {
        self.scratch().join("sessions")
    }

    pub fn commit(self) -> Result<()> {
        self.commit_current()
            .map_err(|error| format!("无法保存运行时会话（{error}）"))
    }

    fn commit_current(&self) -> io::Result<()> {
        let Some(destination) = &self.destination else {
            return Ok(());
        };
        let root = self.root();
        let project = root.join("_no-cwd");
        let local = project.join(&self.id);
        for dir in [self.scratch(), &root, &project, &local] {
            check_directory(dir, false)?;
        }
        let mut candidate =
            open_log(&local.join(CURRENT))?.ok_or_else(|| invalid("缺少已保存的会话日志"))?;
        let proposed = snapshot(&mut candidate)?;
        if proposed.complete_bytes == 0 || proposed.complete_bytes != candidate.metadata()?.len() {
            return Err(invalid("会话日志末尾不完整"));
        }
        candidate.rewind()?;
        let mut header = Vec::new();
        (&mut BufReader::new(&mut candidate))
            .take(64 * 1024)
            .read_until(b'\n', &mut header)?;
        let header: Value =
            serde_json::from_slice(&header).map_err(|_| invalid("会话日志头无效"))?;
        if header["type"] != "session"
            || header["id"].as_str() != Some(&self.id)
            || header["version"] != 4
        {
            return Err(invalid("会话日志标识或版本不匹配"));
        }
        let permanent = destination.join(CURRENT);
        let mut previous = open_log(&permanent)?;
        let actual = previous.as_mut().map(snapshot).transpose()?;
        if actual != self.baseline {
            return Err(invalid("会话日志已被其他进程更新"));
        }
        if Some(&proposed) == actual.as_ref() {
            return Ok(());
        }
        if let (Some(previous), Some(actual)) = (previous.as_mut(), actual.as_ref()) {
            let length = actual.complete_bytes;
            if proposed.complete_bytes < length
                || prefix(&mut candidate, length)? != prefix(previous, length)?
            {
                return Err(invalid("会话日志改写了已保存的记录"));
            }
        }
        candidate.rewind()?;
        let mut replacement = NamedTempFile::new_in(destination)?;
        io::copy(&mut candidate, replacement.as_file_mut())?;
        replacement.as_file().sync_all()?;
        drop(previous);
        let published = if actual.is_some() {
            replacement.persist(permanent)?
        } else {
            replacement.persist_noclobber(permanent)?
        };
        published.sync_all()
    }
}

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

fn check_directory(path: &Path, create: bool) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if create && error.kind() == io::ErrorKind::NotFound => {
            match fs::create_dir(path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            check_directory(path, false)
        }
        Ok(metadata)
            if metadata.is_dir()
                && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 =>
        {
            Ok(())
        }
        Ok(_) => Err(invalid("会话目录不是普通目录")),
        Err(error) => Err(error),
    }
}

fn session_dir(data: &Path, id: &str) -> io::Result<PathBuf> {
    let mut root = data.to_path_buf();
    for name in ["dsh", "sessions", "_no-cwd", id] {
        root.push(name);
        check_directory(&root, true)?;
    }
    Ok(root)
}

fn open_log(path: &Path) -> io::Result<Option<File>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if !file.metadata()?.is_file()
        || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || info.nNumberOfLinks != 1
    {
        return Err(invalid("会话日志必须是普通文件"));
    }
    Ok(Some(file))
}

fn snapshot(file: &mut File) -> io::Result<Snapshot> {
    file.rewind()?;
    let mut buffer = [0; 32 * 1024];
    let mut digest = Sha256::new();
    let mut offset = 0u64;
    let mut complete_bytes = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if let Some(last) = buffer[..read].iter().rposition(|&byte| byte == b'\n') {
            complete_bytes = offset + last as u64 + 1;
        }
        digest.update(&buffer[..read]);
        offset += read as u64;
    }
    Ok(Snapshot {
        digest: digest.finalize().into(),
        complete_bytes,
    })
}

fn prefix(file: &mut File, length: u64) -> io::Result<[u8; 32]> {
    file.seek(SeekFrom::Start(0))?;
    let mut digest = Sha256::new();
    if io::copy(&mut file.take(length), &mut digest)? != length {
        return Err(invalid("会话日志前缀不完整"));
    }
    Ok(digest.finalize().into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_log_preserves_previous_records_and_ignores_other_sessions() {
        let data = tempfile::tempdir().unwrap();
        let id = crate::store::id();
        let other = crate::store::id();
        let permanent = session_dir(data.path(), &id).unwrap().join(CURRENT);
        let other_log = session_dir(data.path(), &other).unwrap().join(CURRENT);
        fs::write(&other_log, "other session").unwrap();
        let log = |staging: &Staging| staging.root().join("_no-cwd").join(&id).join(CURRENT);
        let first = Staging::prepare(data.path(), id.clone(), false).unwrap();
        assert!(!first.root().join("_no-cwd").join(other).exists());
        let header = format!("{{\"type\":\"session\",\"id\":\"{id}\",\"version\":4}}\n");
        fs::write(log(&first), format!("{header}{{\"record\":1}}\n")).unwrap();
        first.commit().unwrap();
        let previous = fs::read(&permanent).unwrap();

        let broken = Staging::prepare(data.path(), id.clone(), false).unwrap();
        fs::write(log(&broken), format!("{header}{{\"record\":2}}\n")).unwrap();
        assert!(broken.commit().is_err());
        assert_eq!(fs::read(&permanent).unwrap(), previous);

        let next = Staging::prepare(data.path(), id.clone(), false).unwrap();
        assert_eq!(fs::read(log(&next)).unwrap(), previous);
        let mut next_log = previous.clone();
        next_log.extend_from_slice(b"{\"record\":2}\n");
        fs::write(log(&next), &next_log).unwrap();
        next.commit().unwrap();
        assert_eq!(fs::read(permanent).unwrap(), next_log);
        assert_eq!(fs::read_to_string(other_log).unwrap(), "other session");
    }
}

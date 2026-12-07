#![cfg(windows)]

use crate::store::Result;
use std::{
    ffi::{c_void, OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, SetHandleInformation, HANDLE_FLAG_INHERIT, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
            GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
            GRANT_ACCESS, SE_FILE_OBJECT, TRUSTEE_IS_SID,
        },
        FreeSid, GetSecurityDescriptorSacl,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
        ACL, DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION, SECURITY_CAPABILITIES,
        SUB_CONTAINERS_AND_OBJECTS_INHERIT,
    },
    Storage::FileSystem::{DELETE, FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE},
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_ACTIVE_PROCESS, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Threading::{
            CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
            InitializeProcThreadAttributeList, UpdateProcThreadAttribute, WaitForSingleObject,
            CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT,
            PROCESS_INFORMATION, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST,
            PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, STARTF_USESTDHANDLES, STARTUPINFOEXW,
        },
    },
};

pub struct Process {
    job: OwnedHandle,
    process: OwnedHandle,
    _profile: Profile,
    #[cfg(test)]
    diagnostic: std::path::PathBuf,
}

struct Profile {
    name: Vec<u16>,
    sid: *mut c_void,
}

// The SID allocation and profile name belong to this value and have no thread affinity.
unsafe impl Send for Profile {}

impl Profile {
    fn new() -> io::Result<Self> {
        let name = wide(OsStr::new(&format!(
            "SceneWorkbench.{}",
            uuid::Uuid::new_v4().simple()
        )));
        let mut sid = null_mut();
        let status = unsafe {
            CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            )
        };
        if status < 0 {
            return Err(io::Error::other(format!(
                "CreateAppContainerProfile HRESULT {status:#x}"
            )));
        }
        Ok(Self { name, sid })
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        unsafe {
            FreeSid(self.sid);
            DeleteAppContainerProfile(self.name.as_ptr());
        }
    }
}

struct LocalAllocation(*mut c_void);
impl Drop for LocalAllocation {
    fn drop(&mut self) {
        unsafe { LocalFree(self.0) };
    }
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(std::iter::once(0)).collect()
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn win_status(status: u32) -> io::Result<()> {
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}

fn grant(path: &Path, sid: *mut c_void, rights: u32) -> io::Result<()> {
    let name = wide(path.as_os_str());
    let mut current = null_mut();
    let mut descriptor = null_mut();
    unsafe {
        win_status(GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            &mut current,
            null_mut(),
            &mut descriptor,
        ))?;
        let _descriptor = LocalAllocation(descriptor);
        if current.is_null() {
            return Err(io::Error::other("目录没有有效的访问控制列表"));
        }
        let mut access = EXPLICIT_ACCESS_W {
            grfAccessPermissions: rights,
            grfAccessMode: GRANT_ACCESS,
            grfInheritance: u32::from(SUB_CONTAINERS_AND_OBJECTS_INHERIT),
            ..Default::default()
        };
        access.Trustee.TrusteeForm = TRUSTEE_IS_SID;
        access.Trustee.ptstrName = sid.cast();
        let mut acl = null_mut();
        win_status(SetEntriesInAclW(1, &access, current, &mut acl))?;
        let _acl = LocalAllocation(acl.cast());
        win_status(SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            acl,
            null(),
        ))
    }
}

fn grant_runtime(path: &Path) -> io::Result<()> {
    static GRANTED: OnceLock<Mutex<std::collections::HashSet<std::path::PathBuf>>> =
        OnceLock::new();
    let mut paths = GRANTED
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| io::Error::other("无法锁定运行时权限"))?;
    if paths.contains(path) {
        return Ok(());
    }
    let mut sid = null_mut();
    // This well-known SID represents application packages. Only the shipped runtime is granted RX.
    checked(unsafe { ConvertStringSidToSidW(windows_sys::core::w!("S-1-15-2-1"), &mut sid) })?;
    let _sid = LocalAllocation(sid);
    grant(path, sid, FILE_GENERIC_READ | FILE_GENERIC_EXECUTE)?;
    paths.insert(path.to_owned());
    Ok(())
}

fn allow_low_integrity(path: &Path) -> io::Result<()> {
    let name = wide(path.as_os_str());
    let mut descriptor = null_mut();
    unsafe {
        checked(ConvertStringSecurityDescriptorToSecurityDescriptorW(
            windows_sys::core::w!("S:(ML;OICI;NW;;;LW)"),
            1,
            &mut descriptor,
            null_mut(),
        ))?;
        let _descriptor = LocalAllocation(descriptor);
        let mut present = 0;
        let mut defaulted = 0;
        let mut label: *mut ACL = null_mut();
        checked(GetSecurityDescriptorSacl(
            descriptor,
            &mut present,
            &mut label,
            &mut defaulted,
        ))?;
        win_status(SetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            LABEL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null(),
            label,
        ))
    }
}

pub fn contain_connector(child: &tokio::process::Child) -> Result<OwnedHandle> {
    let job = job(false).map_err(|_| "无法创建本地 MCP 进程约束")?;
    let process = child.raw_handle().ok_or("本地 MCP 进程已退出")?;
    checked(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) })
        .map_err(|_| "无法约束本地 MCP 进程")?;
    Ok(job)
}

fn job(single_process: bool) -> io::Result<OwnedHandle> {
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if single_process {
        limits.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
    }
    checked(unsafe {
        SetInformationJobObject(
            raw,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of_val(&limits) as u32,
        )
    })?;
    Ok(handle)
}

fn pipe(host_writes: bool) -> io::Result<(NamedPipeServer, File)> {
    let name = format!(r"\\.\pipe\SceneWorkbench-{}", uuid::Uuid::new_v4());
    let server = ServerOptions::new()
        .access_inbound(!host_writes)
        .access_outbound(host_writes)
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .create(&name)?;
    let child = OpenOptions::new()
        .read(host_writes)
        .write(!host_writes)
        .open(name)?;
    inherit(&child)?;
    Ok((server, child))
}

fn inherit(file: &File) -> io::Result<()> {
    checked(unsafe {
        SetHandleInformation(
            file.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    })
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let mut buffer = vec![0; size.div_ceil(std::mem::size_of::<usize>())];
        checked(unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), count, 0, &mut size)
        })?;
        Ok(Self(buffer))
    }

    fn pointer(&mut self) -> *mut c_void {
        self.0.as_mut_ptr().cast()
    }

    fn set<T>(&mut self, key: u32, value: &T) -> io::Result<()> {
        checked(unsafe {
            UpdateProcThreadAttribute(
                self.pointer(),
                0,
                key as usize,
                (value as *const T).cast(),
                std::mem::size_of_val(value),
                null_mut(),
                null(),
            )
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe { DeleteProcThreadAttributeList(self.pointer()) };
    }
}

fn environment(scratch: &Path) -> Vec<u16> {
    let mut values = Vec::new();
    for name in ["APPDATA", "LOCALAPPDATA", "SystemRoot", "USERPROFILE"] {
        if let Some(value) = std::env::var_os(name) {
            values.push((name, value));
        }
    }
    for name in ["DSH_HOME", "TEMP", "TMP"] {
        values.push((name, scratch.as_os_str().to_owned()));
    }
    values.sort_unstable_by_key(|(name, _)| name.to_ascii_uppercase());
    let mut block = Vec::new();
    for (name, value) in values {
        let mut entry = OsString::from(name);
        entry.push("=");
        entry.push(value);
        block.extend(wide(&entry));
    }
    block.push(0);
    block
}

impl Process {
    pub async fn launch(
        node: &Path,
        script: &Path,
        scratch: &Path,
    ) -> Result<(Self, NamedPipeServer, NamedPipeServer)> {
        let node = std::path::absolute(node).map_err(|error| error.to_string())?;
        let script = std::path::absolute(script).map_err(|error| error.to_string())?;
        let runtime = node.parent().ok_or("隔离运行时目录无效")?;
        if script.parent() != Some(runtime) || !node.is_file() || !script.is_file() {
            return Err("隔离运行时必须来自同一个发布目录".into());
        }
        let (process, input, output) = Self::spawn(&node, &script, runtime, scratch)
            .map_err(|error| format!("无法在 Windows AppContainer 中启动 Harness（{error}）"))?;
        input
            .connect()
            .await
            .map_err(|_| "隔离运行时输入管道不可用")?;
        output
            .connect()
            .await
            .map_err(|_| "隔离运行时输出管道不可用")?;
        Ok((process, input, output))
    }

    fn spawn(
        node: &Path,
        script: &Path,
        runtime: &Path,
        scratch: &Path,
    ) -> io::Result<(Self, NamedPipeServer, NamedPipeServer)> {
        grant_runtime(runtime).map_err(|error| io::Error::other(format!("授权运行时目录：{error}")))?;
        let profile = Profile::new()?;
        grant(
            scratch,
            profile.sid,
            FILE_GENERIC_READ | FILE_GENERIC_WRITE | FILE_GENERIC_EXECUTE | DELETE,
        )?;
        allow_low_integrity(scratch).map_err(|error| io::Error::other(format!("配置暂存目录完整性级别：{error}")))?;
        let job = job(true)?;
        let (input, child_in) = pipe(true)?;
        let (output, child_out) = pipe(false)?;
        #[cfg(test)]
        let diagnostic = scratch.join("test-stderr.log");
        #[cfg(test)]
        let child_err = File::create_new(&diagnostic)?;
        #[cfg(not(test))]
        let child_err = OpenOptions::new().write(true).open("NUL")?;
        inherit(&child_err)?;
        let handles = [
            child_in.as_raw_handle(),
            child_out.as_raw_handle(),
            child_err.as_raw_handle(),
        ];
        let jobs = [job.as_raw_handle()];
        let capabilities = SECURITY_CAPABILITIES {
            AppContainerSid: profile.sid,
            ..Default::default()
        };
        let mut attrs = Attributes::new(3)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        attrs.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &capabilities)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = std::mem::size_of_val(&startup) as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = handles[0];
        startup.StartupInfo.hStdOutput = handles[1];
        startup.StartupInfo.hStdError = handles[2];
        startup.lpAttributeList = attrs.pointer();
        let mut command = OsString::from("\"");
        command.push(node);
        command.push("\" --preserve-symlinks --preserve-symlinks-main \"");
        command.push(script);
        command.push("\"");
        let mut command = wide(&command);
        let env = environment(scratch);
        let mut created = PROCESS_INFORMATION::default();
        checked(unsafe {
            CreateProcessW(
                wide(node.as_os_str()).as_ptr(),
                command.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                env.as_ptr().cast(),
                wide(scratch.as_os_str()).as_ptr(),
                &startup.StartupInfo,
                &mut created,
            )
        }).map_err(|error| io::Error::other(format!("创建运行时进程：{error}")))?;
        let process = unsafe { OwnedHandle::from_raw_handle(created.hProcess) };
        drop(unsafe { OwnedHandle::from_raw_handle(created.hThread) });
        Ok((
            Self {
                job,
                process,
                _profile: profile,
                #[cfg(test)]
                diagnostic,
            },
            input,
            output,
        ))
    }

    pub async fn wait(&mut self) -> io::Result<bool> {
        let handle = self.process.as_raw_handle() as usize;
        loop {
            match unsafe { WaitForSingleObject(handle as _, 0) } {
                WAIT_OBJECT_0 => {
                    let mut status = 0;
                    checked(unsafe { GetExitCodeProcess(handle as _, &mut status) })?;
                    #[cfg(test)]
                    if status != 0 {
                        eprintln!(
                            "Node exit {status}: {}",
                            std::fs::read_to_string(&self.diagnostic).unwrap_or_default()
                        );
                    }
                    return Ok(status == 0);
                }
                WAIT_TIMEOUT => tokio::time::sleep(Duration::from_millis(15)).await,
                _ => return Err(io::Error::last_os_error()),
            }
        }
    }

    pub async fn stop(self) -> io::Result<()> {
        let Self {
            job,
            process,
            _profile,
            ..
        } = self;
        drop(job);
        tokio::task::spawn_blocking(move || {
            let result = match unsafe { WaitForSingleObject(process.as_raw_handle(), 3000) } {
                WAIT_OBJECT_0 => Ok(()),
                WAIT_TIMEOUT => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "AppContainer did not exit",
                )),
                _ => Err(io::Error::last_os_error()),
            };
            drop(_profile);
            result
        })
        .await
        .map_err(io::Error::other)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[tokio::test]
    async fn appcontainer_limits_files_network_and_process_lifetime() {
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("runtime");
        let scratch = root.path().join("scratch");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        let node = runtime.join("node.exe");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("runtime-dist/node.exe"),
            &node,
        )
        .unwrap();
        std::fs::write(root.path().join("host.txt"), "private").unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let script = runtime.join("check.mjs");
        std::fs::write(&script, format!(r#"
          import fs from 'node:fs'
          import net from 'node:net'
          const check = fn => {{ try {{ fn(); return true }} catch {{ return false }} }}
          const read = check(() => fs.readFileSync('../host.txt'))
          const write = check(() => fs.writeFileSync('../blocked.txt', 'blocked'))
          const save = check(() => {{ const fd = fs.openSync('scratch.txt', 'w'); fs.writeSync(fd, 'saved'); fs.fsyncSync(fd); fs.closeSync(fd) }})
          const connected = await new Promise(resolve => {{
            const socket = net.connect({port}, '127.0.0.1')
            socket.once('connect', () => {{ socket.destroy(); resolve(true) }})
            socket.once('error', () => resolve(false))
            socket.setTimeout(500, () => {{ socket.destroy(); resolve(false) }})
          }})
          console.log(JSON.stringify({{read,write,save,connected,environment:Object.keys(process.env)}}))
          setInterval(() => {{}}, 1000)
        "#)).unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            let (mut child, _input, output) =
                Process::launch(&node, &script, &scratch).await.unwrap();
            let line = BufReader::new(output)
                .lines()
                .next_line()
                .await
                .unwrap()
                .unwrap();
            let result: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(result["read"], false);
            assert_eq!(result["write"], false);
            assert_eq!(result["save"], true);
            assert_eq!(result["connected"], false);
            let expected = [
                "APPDATA",
                "DSH_HOME",
                "LOCALAPPDATA",
                "SystemRoot",
                "TEMP",
                "TMP",
                "USERPROFILE",
            ];
            assert!(result["environment"]
                .as_array()
                .unwrap()
                .iter()
                .all(|name| { name.as_str().is_some_and(|name| expected.contains(&name)) }));
            assert!(
                tokio::time::timeout(Duration::from_millis(40), child.wait())
                    .await
                    .is_err()
            );
            child.stop().await.unwrap();
        })
        .await
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(scratch.join("scratch.txt")).unwrap(),
            "saved"
        );
        assert!(!root.path().join("blocked.txt").exists());
    }
}

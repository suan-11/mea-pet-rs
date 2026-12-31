//! Launch an AppContainer with no capability SIDs. Only three pipe handles are inherited.
//! The worker gets RX on its throwaway directory and no access to host input paths.
use super::*;
use std::{
    ffi::{c_void, OsStr},
    fs::File,
    io,
    mem::{size_of, size_of_val, zeroed},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        FreeSid, GetTokenInformation,
        Isolation::{CreateAppContainerProfile, DeleteAppContainerProfile},
        TokenCapabilities, TokenIsAppContainer, PSID, SECURITY_ATTRIBUTES, SECURITY_CAPABILITIES,
        TOKEN_QUERY,
    },
    Storage::FileSystem::CreateDirectoryW,
    System::{
        JobObjects::*, Pipes::CreatePipe, Threading::*,
        WindowsProgramming::PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
    },
};

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}
fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

// The caller always provides a newly owned result of Create* or Open*.
unsafe fn own(h: HANDLE) -> io::Result<OwnedHandle> {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: conversion routines allocate with LocalAlloc.
        unsafe {
            LocalFree(self.0);
        }
    }
}

pub(super) struct Profile(PSID, Vec<u16>);
impl Drop for Profile {
    fn drop(&mut self) {
        // SAFETY: this batch owns its generated profile and SID.
        unsafe {
            FreeSid(self.0);
            DeleteAppContainerProfile(self.1.as_ptr());
        }
    }
}

impl Profile {
    pub(super) fn recover(suffix: &str) {
        if suffix.len() != 64 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let name = wide(format!("MeaPet.Skill.{}", &suffix[..32]));
        // SAFETY: only our own validated scratch names are accepted. The host
        // holds the exclusive data lock. A missing profile is already clean.
        unsafe {
            DeleteAppContainerProfile(name.as_ptr());
        }
    }

    pub(super) fn create(dir: &Path) -> io::Result<Self> {
        // SAFETY: all pointers passed to the APIs are valid for the duration of
        // their calls. This profile lives only for this batch.
        unsafe {
            let name = wide(format!(
                "MeaPet.Skill.{}",
                &dir.file_name().unwrap().to_string_lossy()[5..37]
            ));
            let mut sid = null_mut();
            let hr = CreateAppContainerProfile(
                name.as_ptr(),
                name.as_ptr(),
                name.as_ptr(),
                null(),
                0,
                &mut sid,
            );
            if hr < 0 || sid.is_null() {
                return Err(io::Error::from_raw_os_error(hr));
            }
            let profile = Self(sid, name);
            let mut ptr = null_mut();
            check(ConvertSidToStringSidW(sid, &mut ptr))?;
            let _text = Local(ptr.cast());
            let mut len = 0;
            while *ptr.add(len) != 0 {
                len += 1;
            }
            let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
            let acl = wide(format!(
                "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;OW)(A;OICI;GRGX;;;{text})"
            ));
            let mut sd = null_mut();
            check(ConvertStringSecurityDescriptorToSecurityDescriptorW(
                acl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ))?;
            let _sd = Local(sd);
            let sa = SECURITY_ATTRIBUTES {
                nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            check(CreateDirectoryW(wide(dir).as_ptr(), &sa))?;
            Ok(profile)
        }
    }
}

fn restricted(process: HANDLE) -> io::Result<bool> {
    // SAFETY: the process handle is borrowed and the returned token is closed by RAII.
    unsafe {
        let mut token = null_mut();
        check(OpenProcessToken(process, TOKEN_QUERY, &mut token))?;
        let token = own(token)?;
        let mut size = 0;
        let mut flag = 0u32;
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenIsAppContainer,
            (&mut flag as *mut u32).cast(),
            4,
            &mut size,
        ))?;
        if flag != 1 {
            return Ok(false);
        }
        let mut groups = [0usize; 64];
        check(GetTokenInformation(
            token.as_raw_handle(),
            TokenCapabilities,
            groups.as_mut_ptr().cast(),
            size_of_val(&groups) as u32,
            &mut size,
        ))?;
        Ok(size >= 4 && groups[0] as u32 == 0)
    }
}

pub(crate) fn worker_is_restricted() -> bool {
    // SAFETY: pseudo-handle for the calling process.
    restricted(unsafe { GetCurrentProcess() }).unwrap_or(false)
}

struct Attributes(Vec<usize>);
impl Attributes {
    fn new() -> io::Result<Self> {
        // SAFETY: first query the required size, then use pointer-aligned storage.
        unsafe {
            let mut size = 0;
            InitializeProcThreadAttributeList(null_mut(), 4, 0, &mut size);
            if size == 0 || size > 65536 {
                return Err(io::Error::last_os_error());
            }
            let mut data = vec![0usize; size.div_ceil(size_of::<usize>())];
            check(InitializeProcThreadAttributeList(
                data.as_mut_ptr().cast(),
                4,
                0,
                &mut size,
            ))?;
            Ok(Self(data))
        }
    }

    // Value storage must outlive the attribute list and process creation.
    unsafe fn add<T>(&mut self, key: u32, value: &T) -> io::Result<()> {
        check(unsafe {
            UpdateProcThreadAttribute(
                self.0.as_mut_ptr().cast(),
                0,
                key as usize,
                (value as *const T).cast(),
                size_of_val(value),
                null_mut(),
                null(),
            )
        })
    }
}
impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: new() returns only initialized attribute lists.
        unsafe {
            DeleteProcThreadAttributeList(self.0.as_mut_ptr().cast());
        }
    }
}

fn job() -> io::Result<OwnedHandle> {
    // SAFETY: both structures are POD and live through SetInformationJobObject.
    unsafe {
        let job = own(CreateJobObjectW(null(), null()))?;
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            | JOB_OBJECT_LIMIT_ACTIVE_PROCESS
            | JOB_OBJECT_LIMIT_PROCESS_MEMORY
            | JOB_OBJECT_LIMIT_JOB_MEMORY;
        info.BasicLimitInformation.ActiveProcessLimit = 1;
        info.ProcessMemoryLimit = 128 * 1024 * 1024;
        info.JobMemoryLimit = info.ProcessMemoryLimit;
        check(SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&info) as u32,
        ))?;
        let ui = JOBOBJECT_BASIC_UI_RESTRICTIONS {
            UIRestrictionsClass: JOB_OBJECT_UILIMIT_HANDLES
                | JOB_OBJECT_UILIMIT_DESKTOP
                | JOB_OBJECT_UILIMIT_READCLIPBOARD
                | JOB_OBJECT_UILIMIT_WRITECLIPBOARD
                | JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS
                | JOB_OBJECT_UILIMIT_DISPLAYSETTINGS
                | JOB_OBJECT_UILIMIT_EXITWINDOWS
                | JOB_OBJECT_UILIMIT_GLOBALATOMS,
        };
        check(SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicUIRestrictions,
            (&ui as *const JOBOBJECT_BASIC_UI_RESTRICTIONS).cast(),
            size_of_val(&ui) as u32,
        ))?;
        Ok(job)
    }
}

fn pipe(child_reads: bool) -> io::Result<(File, OwnedHandle)> {
    // SAFETY: only the designated child end is made inheritable.
    unsafe {
        let (mut read, mut write) = (null_mut(), null_mut());
        check(CreatePipe(&mut read, &mut write, null(), 0))?;
        let (parent, child) = if child_reads {
            (own(write)?, own(read)?)
        } else {
            (own(read)?, own(write)?)
        };
        check(SetHandleInformation(
            child.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        ))?;
        Ok((File::from(parent), child))
    }
}

impl Batch<'_> {
    pub(super) fn invoke(&self, data: &[u8], deadline: Instant) -> Result<Vec<u8>> {
        let mut response = Vec::new();
        let code = self.run_process(&["--stdio-v1".into()], data, deadline, |chunk| {
            if response.len() + chunk.len() > MAX_WIRE {
                return Err("工作程序输出超过上限".into());
            }
            response.extend_from_slice(chunk);
            Ok(())
        })?;
        if code != 0 {
            return Err(format!("工作进程退出异常 ({code:#x})"));
        }
        Ok(response)
    }

    pub(crate) fn run_process(
        &self,
        args: &[String],
        data: &[u8],
        deadline: Instant,
        mut receive: impl FnMut(&[u8]) -> Result<()> + Send,
    ) -> Result<i32> {
        let (status, ()) = self.run_piped(args, Some(data), deadline, |read, _| {
            let mut buf = [0; 8192];
            loop {
                let n = read.read(&mut buf).map_err(|_| "工作程序输出异常")?;
                if n == 0 {
                    return Ok(());
                }
                receive(&buf[..n])?;
            }
        })?;
        Ok(status)
    }

    // One-shot and duplex drivers share the same process, stream bounds and
    // job lifetime. In duplex mode only the trusted Rust driver holds stdin.
    pub(crate) fn run_piped<T: Send>(
        &self,
        args: &[String],
        initial: Option<&[u8]>,
        deadline: Instant,
        exchange: impl FnOnce(&mut dyn Read, Option<&mut dyn Write>) -> Result<T> + Send,
    ) -> Result<(i32, T)> {
        if self.cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err("任务已取消或超时".into());
        }
        let (process, job, write, read, errors) = self
            .launch(args)
            .map_err(|e| format!("Windows 隔离启动失败 ({e})"))?;
        let failed = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let mut stdin = Some(write);
            let writer = initial.map(|data| {
                let mut pipe = stdin.take().unwrap();
                scope.spawn(move || pipe.write_all(data))
            });
            let flag = &failed;
            let drain = scope.spawn(move || {
                let size = std::io::copy(&mut errors.take(256 * 1024 + 1), &mut std::io::sink());
                if !matches!(size,Ok(n) if n<=256*1024) {
                    flag.store(true, Ordering::Release);
                }
            });
            let reader = scope.spawn(move || {
                let mut bounded = read.take(2 * 1024 * 1024 + 1);
                let reply = exchange(&mut bounded, stdin.as_mut().map(|w| w as &mut dyn Write));
                // Signal EOF after the last request. Reject any trailing data
                // after a terminal response instead of treating it as a new turn.
                drop(stdin);
                if reply.is_err()
                    || bounded.limit() == 0
                    || !matches!(bounded.read(&mut [0; 1]), Ok(0))
                {
                    flag.store(true, Ordering::Release);
                    return Err("工作程序输出异常或超过上限".to_string());
                }
                reply
            });
            // SAFETY: only this scope owns the process and job. Close the job
            // before joining the pipe threads so blocked writers are released.
            let result = unsafe {
                loop {
                    if self.cancel.load(Ordering::Acquire) {
                        break Err("任务已取消".to_string());
                    }
                    if Instant::now() >= deadline {
                        break Err("工作进程超过时限".into());
                    }
                    if failed.load(Ordering::Acquire) {
                        break Err("工作程序输出无效".into());
                    }
                    match WaitForSingleObject(process.as_raw_handle(), 8) {
                        WAIT_TIMEOUT => continue,
                        WAIT_OBJECT_0 => {
                            let mut code = 0;
                            if GetExitCodeProcess(process.as_raw_handle(), &mut code) == 0 {
                                break Err("工作进程回执未知".into());
                            }
                            break Ok(code as i32);
                        }
                        _ => break Err("工作进程回执未知".into()),
                    }
                }
            };
            drop(job);
            unsafe {
                WaitForSingleObject(process.as_raw_handle(), 1000);
            }
            let status = result?;
            let reply = reader.join().map_err(|_| "读取线程异常")??;
            drain.join().map_err(|_| "错误管道异常")?;
            if failed.load(Ordering::Acquire) {
                return Err("工作进程输出超过限制".into());
            }
            if let Some(writer) = writer {
                writer
                    .join()
                    .map_err(|_| "写入线程异常")?
                    .map_err(|_| "工作进程拒绝输入")?;
            }
            Ok((status, reply))
        })
    }

    fn launch(&self, args: &[String]) -> io::Result<(OwnedHandle, OwnedHandle, File, File, File)> {
        let (write, input) = pipe(true)?;
        let (read, output) = pipe(false)?;
        let (errors, err) = pipe(false)?;
        let job = job()?;
        // SAFETY: STARTUPINFOEXW refers only to live handles and stack data. The
        // executable is a hash-verified private copy. Environment is fixed by the host.
        unsafe {
            let caps = SECURITY_CAPABILITIES {
                AppContainerSid: self.profile.0,
                Capabilities: null_mut(),
                CapabilityCount: 0,
                Reserved: 0,
            };
            let handles = [
                input.as_raw_handle(),
                output.as_raw_handle(),
                err.as_raw_handle(),
            ];
            let policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
            // PROCESS_CREATION_MITIGATION_POLICY_WIN32K_SYSTEM_CALL_DISABLE_ALWAYS_ON
            // is not exposed by windows-sys 0.59. Prevent GDI and screen access.
            let win32k_off = 1u64 << 28;
            let mut attrs = Attributes::new()?;
            attrs.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &caps)?;
            attrs.add(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
            attrs.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &policy)?;
            attrs.add(PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY, &win32k_off)?;
            let mut info: STARTUPINFOEXW = zeroed();
            info.StartupInfo.cb = size_of_val(&info) as u32;
            info.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            info.StartupInfo.hStdInput = handles[0];
            info.StartupInfo.hStdOutput = handles[1];
            info.StartupInfo.hStdError = handles[2];
            info.lpAttributeList = attrs.0.as_mut_ptr().cast();
            let mut pi: PROCESS_INFORMATION = zeroed();
            let mut cmd = argv(args)?;
            let system = std::env::var("SystemRoot").map_err(io::Error::other)?;
            let env=wide(format!("APPDATA={0}\0LOCALAPPDATA={0}\0SystemRoot={system}\0TEMP={0}\0TMP={0}\0WINDIR={system}\0",self.root.display()));
            check(CreateProcessW(
                wide(&self.exe).as_ptr(),
                cmd.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT
                    | DETACHED_PROCESS
                    | CREATE_SUSPENDED
                    | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr().cast(),
                wide(&self.root).as_ptr(),
                &info.StartupInfo,
                &mut pi,
            ))
            .map_err(|e| io::Error::other(format!("CreateProcess: {e}")))?;
            let process = own(pi.hProcess)?;
            let thread = own(pi.hThread)?;
            let assigned = check(AssignProcessToJobObject(job.as_raw_handle(), pi.hProcess));
            if let Err(e) = assigned {
                TerminateProcess(pi.hProcess, 2);
                WaitForSingleObject(pi.hProcess, 1000);
                return Err(e);
            }
            if !restricted(pi.hProcess)? {
                return Err(io::Error::other("AppContainer token not confirmed"));
            }
            if ResumeThread(thread.as_raw_handle()) != 1 {
                return Err(io::Error::last_os_error());
            }
            Ok((process, job, write, read, errors))
        }
    }
}

// CreateProcessW takes one UTF-16 buffer. Encode each argument according to
// Windows CRT quoting rules. The caller cannot supply a raw command line.
fn argv(args: &[String]) -> io::Result<Vec<u16>> {
    let mut line = String::from("worker.exe");
    for arg in args {
        if arg.contains('\0') {
            return Err(io::Error::other("invalid argument"));
        }
        line.push_str(" \"");
        let mut slashes = 0;
        for c in arg.chars() {
            if c == '\\' {
                slashes += 1;
                continue;
            }
            let n = if c == '"' { slashes * 2 + 1 } else { slashes };
            line.extend(std::iter::repeat_n('\\', n));
            line.push(c);
            slashes = 0;
        }
        line.extend(std::iter::repeat_n('\\', 2 * slashes));
        line.push('"');
    }
    let cmd = wide(line);
    if cmd.len() > 32767 {
        return Err(io::Error::other("command too long"));
    }
    Ok(cmd)
}

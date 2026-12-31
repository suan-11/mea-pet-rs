//! Explicit, local-only export. Neither the host nor the page's form needs
//! the selected path. Only the worker sees it, and no file exists on cancel.
use crate::ui::Ctx;
use meapet_protocol::PanelCommand;
use serde_json::Value;
use std::{
    fs::OpenOptions,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::Duration,
};

type Outcome = Result<&'static str, &'static str>;
type Choice = Result<Option<PathBuf>, &'static str>;
const FAILED: &str = "无法读取记忆本，请检查桌宠连接后重试。";
const INVALID: &str = "导出的对话范围不匹配或内容为空，未写入文件。";
const LOCAL: &str = "请选择本机文件夹和新的 .md 文件名。";
const EXISTS: &str = "文件已存在，未覆盖。请重新导出并换一个文件名。";
const STOPPED: &str = "导出已中断，请检查保存位置后重试。";
const CANCELLED: &str = "已取消导出，未写入文件。";
const SAVED: &str = "记忆本已另存为 Markdown 文件。";

pub(super) struct Export {
    tag: String,
    scope: String,
    snapshot: Option<SyncSender<Result<String, &'static str>>>,
    finished: Receiver<Outcome>,
}

impl Export {
    pub(super) fn start(scope: &str, cx: &mut Ctx) -> Result<Self, &'static str> {
        let label = super::scope_name(scope).ok_or(INVALID)?;
        Self::begin(scope, cx, move || choose_file(&label))
    }

    fn begin(
        scope: &str,
        cx: &mut Ctx,
        choose: impl FnOnce() -> Choice + Send + 'static,
    ) -> Result<Self, &'static str> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let tag = format!("markdown.{}", NEXT.fetch_add(1, Ordering::Relaxed));
        let (snapshot, input) = mpsc::sync_channel::<Result<String, &'static str>>(1);
        let (done, finished) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("memory-export".into())
            .spawn(move || {
                let run = || {
                    let Some(path) = choose()? else {
                        return Ok(CANCELLED);
                    };
                    let markdown = input
                        .recv_timeout(Duration::from_secs(90))
                        .map_err(|_| FAILED)??;
                    save(&path, &markdown)
                };
                let _ = done.send(run());
            })
            .map_err(|_| "无法打开另存为窗口，请重试。")?;
        // The registered bridge also delivers replies to inactive pages.
        // Writing does not depend on a timer tick or the page remaining visible.
        cx.request(
            &tag,
            PanelCommand::ExportMemoryMarkdown {
                scope: Some(scope.to_owned()),
            },
        );
        Ok(Self {
            tag,
            scope: scope.to_owned(),
            snapshot: Some(snapshot),
            finished,
        })
    }

    pub(super) fn accept(&mut self, tag: &str, scope: &str, result: &Result<Value, String>) {
        if self.tag != tag {
            return;
        }
        let Some(tx) = self.snapshot.take() else {
            return;
        };
        let data = result.as_ref().map_err(|_| FAILED).and_then(|reply| {
            if scope != self.scope || reply["scope"].as_str() != Some(scope) {
                return Err(INVALID);
            }
            reply["markdown"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .ok_or(INVALID)
        });
        let _ = tx.try_send(data);
    }

    pub(super) fn poll(&self) -> Option<Outcome> {
        match self.finished.try_recv() {
            Ok(out) => Some(out),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(STOPPED)),
        }
    }
}

#[cfg(windows)]
fn choose_file(label: &str) -> Choice {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Controls::Dialogs::*;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
    let title = wide(&format!("导出「{label}」的记忆本 · 另存为新文件"));
    let filter = wide("Markdown 文件 (*.md)\0*.md\0");
    let extension = wide("md");
    let initial = wide(&format!(
        "MeaPet-记忆本-{}.md",
        chrono::Local::now().format("%Y%m%d-%H%M%S")
    ));
    let mut filename = vec![0u16; 32768];
    filename[..initial.len()].copy_from_slice(&initial);
    // An ownerless dialog on this worker can't disable the main chat window.
    // All pointed-to strings stay alive and the output buffer is writable.
    let mut dialog: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    dialog.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    dialog.lpstrTitle = title.as_ptr();
    dialog.lpstrFilter = filter.as_ptr();
    dialog.nFilterIndex = 1;
    dialog.lpstrFile = filename.as_mut_ptr();
    dialog.nMaxFile = filename.len() as u32;
    dialog.lpstrDefExt = extension.as_ptr();
    dialog.Flags = OFN_EXPLORER
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | OFN_DONTADDTORECENT
        | OFN_NOTESTFILECREATE
        | OFN_NODEREFERENCELINKS
        | OFN_NONETWORKBUTTON;
    if unsafe { GetSaveFileNameW(&mut dialog) } == 0 {
        return if unsafe { CommDlgExtendedError() } == 0 {
            Ok(None)
        } else {
            Err("另存为窗口未能完成操作，请重新导出。")
        };
    }
    let count = filename
        .iter()
        .position(|c| *c == 0)
        .filter(|&n| n > 0)
        .ok_or(LOCAL)?;
    Ok(Some(PathBuf::from(std::ffi::OsString::from_wide(
        &filename[..count],
    ))))
}

#[cfg(not(windows))]
fn choose_file(_: &str) -> Choice {
    Err("当前系统不支持 Windows 另存为窗口。")
}

#[cfg(windows)]
fn local_directory(dir: &Path) -> bool {
    use std::{
        os::windows::fs::MetadataExt,
        path::{Component, Prefix},
    };
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, FILE_ATTRIBUTE_REPARSE_POINT};
    let mut parts = dir.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return false;
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return false;
    };
    // Exclude UNC, device paths and mapped network drives before reading any
    // directory metadata. Never traverse a junction into a different location.
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    // DRIVE_REMOVABLE, DRIVE_FIXED and DRIVE_RAMDISK.
    if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6) {
        return false;
    }
    let mut current = PathBuf::from(prefix.as_os_str());
    for part in parts {
        if !matches!(part, Component::RootDir | Component::Normal(_)) {
            return false;
        }
        current.push(part);
        if !current
            .symlink_metadata()
            .is_ok_and(|m| m.is_dir() && m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0)
        {
            return false;
        }
    }
    true
}

#[cfg(not(windows))]
fn local_directory(dir: &Path) -> bool {
    dir.is_dir()
}

fn save(path: &Path, markdown: &str) -> Outcome {
    if !path.is_absolute()
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        || !path
            .file_name()
            .is_some_and(|n| !n.to_string_lossy().contains(':'))
        || !path.parent().is_some_and(local_directory)
    {
        return Err(LOCAL);
    }
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::{
            Foundation::GENERIC_WRITE,
            Storage::FileSystem::{DELETE, FILE_FLAG_OPEN_REPARSE_POINT},
        };
        options
            .access_mode(GENERIC_WRITE | DELETE)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = options.open(path).map_err(|error| match error.kind() {
        ErrorKind::AlreadyExists => EXISTS,
        _ => "无法新建文件，请选择有写入权限的本机文件夹。",
    })?;
    let complete = file
        .write_all(markdown.as_bytes())
        .and_then(|_| file.sync_all())
        .and_then(|_| file.metadata())
        .is_ok_and(|meta| meta.is_file() && meta.len() == markdown.len() as u64);
    if !complete {
        // Only touch the new file via the handle we created, never unlink a
        // potentially different file that has since appeared under this name.
        let _ = file.set_len(0);
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::Storage::FileSystem::{
                FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
            };
            let discard = FILE_DISPOSITION_INFO { DeleteFile: 1 };
            unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileDispositionInfo,
                    std::ptr::from_ref(&discard).cast(),
                    std::mem::size_of_val(&discard) as u32,
                )
            };
        }
        return Err("写入记忆本失败，请检查剩余空间和文件后重试。");
    }
    Ok(SAVED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::Effect;
    use serde_json::json;
    use std::fs;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static ID: AtomicU64 = AtomicU64::new(1);
            let folder = std::env::temp_dir().join(format!(
                "mea-export-{}-{}-{}",
                std::process::id(),
                chrono::Utc::now().timestamp_micros(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&folder).unwrap();
            Self(folder.join("合成记录.md"))
        }
        fn job(&self, scope: &str) -> Export {
            let file = self.0.clone();
            let mut cx = Ctx::default();
            let job = Export::begin(scope, &mut cx, move || Ok(Some(file))).unwrap();
            assert!(
                matches!(&cx.effects[..], [Effect::Request(t,PanelCommand::ExportMemoryMarkdown{scope:Some(s)})] if t==&job.tag && s==scope)
            );
            job
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_dir(self.0.parent().unwrap());
        }
    }
    fn receive(job: &Export) -> Outcome {
        job.finished.recv_timeout(Duration::from_secs(3)).unwrap()
    }

    #[test]
    fn native_export_waits_for_explicit_path_then_saves_utf8_while_inactive() {
        let fixture = Fixture::new();
        let path = fixture.0.clone();
        let (allow, gate) = mpsc::channel();
        let mut job = Export::begin("onebot_group:42", &mut Ctx::default(), move || {
            gate.recv_timeout(Duration::from_secs(3))
                .map_err(|_| FAILED)?;
            Ok(Some(path))
        })
        .unwrap();
        let data = Ok(json!({"scope":"onebot_group:42","markdown":"# 测试\n\n只含合成内容 🐾\n"}));
        job.accept(&job.tag.clone(), "onebot_group:42", &data);
        assert!(!fixture.0.exists());
        assert!(job.poll().is_none());
        allow.send(()).unwrap();
        assert_eq!(receive(&job), Ok(SAVED));
        assert_eq!(
            fs::read_to_string(&fixture.0).unwrap(),
            "# 测试\n\n只含合成内容 🐾\n"
        );
    }
    #[test]
    fn native_export_page_binds_scope_and_clears_pending_after_writer_finishes() {
        use super::super::Screen;
        use crate::ui::{Event, Node, Page, Ui};
        let fixture = Fixture::new();
        let mut cx = Ctx::default();
        let mut page = Screen {
            scope: "onebot_user:7".into(),
            view: "profile".into(),
            overview: json!({"memory_enabled":false}),
            ..Screen::default()
        };
        let mut ui = Ui::default();
        page.render(&mut ui);
        assert!(ui
            .rows
            .iter()
            .any(|row| matches!(row,Node::Actions(items,_) if items.iter()
            .any(|(key,title)|key=="export" && title.contains("QQ 私聊 7")))));
        assert!(cx.effects.is_empty() && !fixture.0.exists());
        let job = fixture.job(&page.scope);
        let tag = job.tag.clone();
        page.export = Some(job);
        page.pending = Some("export");
        cx.set("scope", "owner");
        page.on(&Event::Action("scope".into()), &mut cx);
        assert_eq!(page.scope, "onebot_user:7");
        page.on(
            &Event::Reply(
                tag,
                Ok(json!({"scope":"onebot_user:7","markdown":"合成样本"})),
            ),
            &mut cx,
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while page.export.is_some() && std::time::Instant::now() < deadline {
            std::thread::yield_now();
            page.on(&Event::Tick, &mut cx);
        }
        assert!(page.pending.is_none() && page.export.is_none());
        assert_eq!(page.message, SAVED);
        assert_eq!(fs::read_to_string(&fixture.0).unwrap(), "合成样本");
    }

    #[test]
    fn native_export_cancel_does_not_write_or_open_a_real_dialog() {
        let mut job = Export::begin("owner", &mut Ctx::default(), || Ok(None)).unwrap();
        assert_eq!(receive(&job), Ok(CANCELLED));
        job.accept(
            &job.tag.clone(),
            "owner",
            &Ok(json!({"scope":"owner","markdown":"synthetic"})),
        );
    }
    #[test]
    fn native_export_rejects_stale_scope_missing_content_or_failed_rpc() {
        let fixture = Fixture::new();
        for (selected, reply) in [
            (
                "owner",
                Ok(json!({"scope":"onebot_user:1","markdown":"not mine"})),
            ),
            (
                "onebot_group:9",
                Ok(json!({"scope":"owner","markdown":"changed"})),
            ),
            ("owner", Ok(json!({"markdown":"scope missing"}))),
            ("owner", Ok(json!({"scope":"owner","markdown":"\n  "}))),
            ("owner", Err("sensitive diagnostic".into())),
        ] {
            let mut job = fixture.job("owner");
            job.accept(
                "markdown.stale",
                "owner",
                &Ok(json!({"scope":"owner","markdown":"old"})),
            );
            assert!(job.snapshot.is_some());
            job.accept(&job.tag.clone(), selected, &reply);
            let error = receive(&job).unwrap_err();
            assert!(!error.contains("diagnostic"));
            assert!(!fixture.0.exists());
        }
    }
    #[test]
    fn native_export_never_replaces_a_file_created_after_the_picker() {
        let fixture = Fixture::new();
        let mut job = fixture.job("owner");
        fs::write(&fixture.0, "保留原内容").unwrap();
        job.accept(
            &job.tag.clone(),
            "owner",
            &Ok(json!({"scope":"owner","markdown":"new"})),
        );
        assert_eq!(receive(&job), Err(EXISTS));
        assert_eq!(fs::read_to_string(&fixture.0).unwrap(), "保留原内容");
    }
    #[test]
    fn native_export_refuses_invalid_and_nonlocal_paths_before_creation() {
        let fixture = Fixture::new();
        assert_eq!(save(Path::new("relative.md"), "example"), Err(LOCAL));
        assert_eq!(
            save(&fixture.0.with_extension("exe"), "example"),
            Err(LOCAL)
        );
        assert!(save(&fixture.0.join("missing.md"), "example").is_err());
        #[cfg(windows)]
        {
            assert_eq!(
                save(Path::new(r"\\host.invalid\share\file.md"), "example"),
                Err(LOCAL)
            );
            assert_eq!(save(Path::new(r"\\.\pipe\test.md"), "example"), Err(LOCAL));
            assert_eq!(
                save(&fixture.0.with_file_name("note:stream.md"), "example"),
                Err(LOCAL)
            );
        }
        assert!(!fixture.0.exists());
    }
}

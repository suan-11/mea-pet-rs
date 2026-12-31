//! This entry point never initializes a pet, plugin registry, login, IPC server or memory store.
fn main() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--stdio-v1"))
        || args.next().is_some()
        || meapet_skills::worker_main().is_err()
    {
        std::process::exit(2);
    }
}

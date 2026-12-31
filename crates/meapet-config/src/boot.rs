//! Opt-in timings for local diagnostics. Only fixed stage labels and elapsed
//! microseconds are recorded. Keep disk I/O out of the render path.
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    time::Instant,
};

struct Trace {
    start: Instant,
    path: PathBuf,
    samples: Vec<(u128, String)>,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub fn begin(config: Option<&Path>) {
    if std::env::var_os("MEAPET_BOOT_TIMING").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    let Some(dir) = config.and_then(Path::parent) else {
        return;
    };
    TRACE.with(|slot| {
        slot.replace(Some(Trace {
            start: Instant::now(),
            path: dir.join("boot-timing.tsv"),
            samples: Vec::with_capacity(48),
        }))
    });
}

pub fn active() -> bool {
    TRACE.with(|slot| slot.borrow().is_some())
}

pub fn mark(stage: &str) {
    TRACE.with(|slot| {
        if let Some(trace) = slot.borrow_mut().as_mut() {
            trace
                .samples
                .push((trace.start.elapsed().as_micros(), stage.to_owned()));
        }
    });
}

pub fn finish() {
    let Some(trace) = TRACE.with(RefCell::take) else {
        return;
    };
    let mut data = String::from("us\tstage\n");
    for (us, name) in trace.samples {
        use std::fmt::Write;
        let _ = writeln!(data, "{us}\t{name}");
    }
    // Never truncate an existing diagnostic or follow an existing link.
    if let Ok(mut file) = std::fs::File::create_new(trace.path) {
        use std::io::Write;
        let _ = file.write_all(data.as_bytes());
    }
}

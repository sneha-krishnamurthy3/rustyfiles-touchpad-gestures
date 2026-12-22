//! Recursive filename search ("in this folder and subfolders"), the Linux build's own walk: the Windows one reads folders
//! with FindFirstFileExW, this one with `read_dir`. The names are matched by the same code (crates/rf-win/src/search/matcher.rs),
//! and the rest works as there: folders are walked in parallel on a pool of lower-priority threads, results are streamed in
//! batches to the calling thread (which owns `on_batch` and `cancelled`). Blocking: call off the UI thread.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

use rf_core::{Entry, attrs};

#[path = "../../rf-win/src/search/matcher.rs"]
mod matcher;
pub(crate) use matcher::Matcher;

/// Match recent paths by the same filename rules as indexed results.
pub fn name_matcher(pattern: &str) -> impl Fn(&str) -> bool + use<> {
    let matcher = Matcher::new(pattern);
    move |name| matcher.is_match(name)
}

const BATCH: usize = 200;

/// The kernel's own file systems: their entries are no files anyone looks for, /proc alone holds a folder for every running
/// process and /sys links back into itself. A search started above them (from "/") does not go in.
const NOT_WALKED: &[&str] = &["/proc", "/sys", "/dev"];

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub root: PathBuf,
    /// Case-insensitive substring, or a glob when it contains `*` / `?` (matched against the whole name).
    pub pattern: String,
    pub include_hidden: bool,
    pub max_results: usize,
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: PathBuf,
    pub entry: Entry,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchStats {
    pub dirs_scanned: usize,
    pub entries_scanned: usize,
    pub hits: usize,
    /// Directories that could not be read (access denied etc.).
    pub skipped_dirs: usize,
    /// Stopped because `max_results` was reached.
    pub truncated: bool,
    pub cancelled: bool,
}

struct Shared<'a> {
    matcher: &'a Matcher,
    include_hidden: bool,
    max: usize,
    stop: &'a AtomicBool,
    reserved: &'a AtomicUsize,
    dirs: &'a AtomicUsize,
    entries: &'a AtomicUsize,
    skipped: &'a AtomicUsize,
    tx: Sender<Vec<SearchHit>>,
}

fn walk<'s>(sc: &rayon::Scope<'s>, sh: &'s Shared<'s>, dir: PathBuf) {
    if sh.stop.load(Ordering::Relaxed) {
        return;
    }
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::PermissionDenied {
                log::debug!("search: {} failed ({e})", dir.display());
            }
            sh.dirs.fetch_add(1, Ordering::Relaxed);
            sh.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
    };
    let mut batch: Vec<SearchHit> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut count = 0usize;
    for item in rd {
        if sh.stop.load(Ordering::Relaxed) {
            break;
        }
        let Ok(de) = item else { continue };
        // as the folder's own listing shows it (crate::platform::listing): a link is listed, with its own details, and not followed
        let name = de.file_name().to_string_lossy().into_owned();
        let link = de.file_type().is_ok_and(|ft| ft.is_symlink());
        let Ok(meta) = de.metadata() else { continue };
        let entry = crate::platform::listing::entry_from(&name, &meta, link);
        count += 1;
        let a = entry.attrs;
        if a & attrs::HIDDEN != 0 && !sh.include_hidden {
            continue;
        }
        let path = de.path();
        if entry.is_dir() && !link && !NOT_WALKED.iter().any(|n| path == Path::new(n)) {
            subdirs.push(path.clone());
        }
        if sh.matcher.is_match(&entry.name) {
            if sh.reserved.fetch_add(1, Ordering::Relaxed) >= sh.max {
                sh.stop.store(true, Ordering::Relaxed);
                break;
            }
            batch.push(SearchHit { path, entry });
            if batch.len() >= BATCH {
                let _ = sh.tx.send(std::mem::take(&mut batch));
            }
        }
    }
    sh.dirs.fetch_add(1, Ordering::Relaxed);
    sh.entries.fetch_add(count, Ordering::Relaxed);
    if !batch.is_empty() {
        let _ = sh.tx.send(batch);
    }
    for sub in subdirs {
        sc.spawn(move |sc| walk(sc, sh, sub));
    }
}

/// Searches `q.root` recursively. `on_batch` receives ~200 hits at a time on the calling thread; `cancelled` is polled there
/// too (every few milliseconds). Hidden entries (names starting with a dot) are skipped, and hidden directories not entered,
/// unless `include_hidden`; symbolic links are listed but never followed.
pub fn search(
    q: &SearchQuery,
    cancelled: &dyn Fn() -> bool,
    on_batch: &mut dyn FnMut(Vec<SearchHit>),
) -> anyhow::Result<SearchStats> {
    anyhow::ensure!(q.root.is_dir(), crate::tr::tr("Klasör bulunamadı: {path}").replace("{path}", &q.root.display().to_string()));
    let matcher = Matcher::new(&q.pattern);
    let max = q.max_results;
    let stop = AtomicBool::new(false);
    let reserved = AtomicUsize::new(0);
    let (dirs, entries, skipped) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    let (tx, rx) = channel::<Vec<SearchHit>>();

    // as many threads as the Windows walk takes
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(4, 8);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("rf-search-{i}"))
        .start_handler(|_| {
            // a little below the interface's priority, as on Windows (THREAD_PRIORITY_BELOW_NORMAL): on Linux the nice value
            // is the calling thread's own
            // SAFETY: plain system call on the current thread, no pointers
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 5);
            }
        })
        .build()?;

    let shared = Shared {
        matcher: &matcher,
        include_hidden: q.include_hidden,
        max,
        stop: &stop,
        reserved: &reserved,
        dirs: &dirs,
        entries: &entries,
        skipped: &skipped,
        tx,
    };
    let mut hits = 0usize;
    let mut was_cancelled = false;
    let mut emit = |mut b: Vec<SearchHit>, was_cancelled: bool| {
        if was_cancelled || hits >= max {
            return;
        }
        b.truncate(max - hits);
        hits += b.len();
        on_batch(b);
    };
    std::thread::scope(|ts| {
        let walker = ts.spawn(|| {
            if max > 0 {
                let sh = &shared;
                pool.scope(|sc| walk(sc, sh, q.root.clone()));
            }
        });
        loop {
            if !was_cancelled && cancelled() {
                was_cancelled = true;
                stop.store(true, Ordering::Relaxed);
            }
            match rx.recv_timeout(Duration::from_millis(10)) {
                Ok(b) => emit(b, was_cancelled),
                Err(RecvTimeoutError::Timeout) => {
                    if walker.is_finished() {
                        while let Ok(b) = rx.try_recv() {
                            emit(b, was_cancelled);
                        }
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let _ = walker.join();
    });

    Ok(SearchStats {
        dirs_scanned: dirs.load(Ordering::Relaxed),
        entries_scanned: entries.load(Ordering::Relaxed),
        hits,
        skipped_dirs: skipped.load(Ordering::Relaxed),
        truncated: !was_cancelled && reserved.load(Ordering::Relaxed) > max,
        cancelled: was_cancelled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("rf-search-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::create_dir_all(root.join("d")).unwrap();
        for f in ["Report.TXT", "a/report2.txt", "a/b/c/deep_report.md", "a/b/notes.txt", "d/İstanbul.txt", "d/other.bin"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        root
    }

    fn run(root: &Path, pat: &str, max: usize, hidden: bool) -> (Vec<String>, SearchStats) {
        let q = SearchQuery { root: root.to_path_buf(), pattern: pat.into(), include_hidden: hidden, max_results: max };
        let mut names = Vec::new();
        let st = search(&q, &|| false, &mut |b| names.extend(b.into_iter().map(|h| h.entry.name.to_string()))).unwrap();
        names.sort();
        (names, st)
    }

    #[test]
    fn substring_case_insensitive_nested() {
        let root = tree("sub");
        let (n, st) = run(&root, "REPORT", 100, false);
        assert_eq!(n, vec!["Report.TXT", "deep_report.md", "report2.txt"]);
        assert_eq!(st.hits, 3);
        assert!(st.dirs_scanned >= 5 && !st.truncated && !st.cancelled);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn wildcards_and_turkish_letters() {
        let root = tree("glob");
        assert_eq!(run(&root, "*.txt", 100, false).0, vec!["Report.TXT", "notes.txt", "report2.txt", "İstanbul.txt"]);
        assert_eq!(run(&root, "report?.txt", 100, false).0, vec!["report2.txt"]);
        assert_eq!(run(&root, "*", 100, false).0.len(), 6 + 4); // files + dirs a, b, c, d
        assert_eq!(run(&root, "istanbul", 100, false).0, vec!["İstanbul.txt"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn dot_names_are_hidden_and_links_are_not_followed() {
        let root = tree("hidden");
        std::fs::create_dir_all(root.join(".cache/inner")).unwrap();
        std::fs::write(root.join(".cache/inner/report_cached.txt"), b"x").unwrap();
        std::fs::write(root.join(".report_dot"), b"x").unwrap();
        // a link back to the root: followed, it would be walked again and again
        std::os::unix::fs::symlink(&root, root.join("a/loop_report")).unwrap();
        let (n, _) = run(&root, "report", 100, false);
        assert_eq!(n, vec!["Report.TXT", "deep_report.md", "loop_report", "report2.txt"]);
        let (n, _) = run(&root, "report", 100, true);
        assert_eq!(n, vec![".report_dot", "Report.TXT", "deep_report.md", "loop_report", "report2.txt", "report_cached.txt"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn max_results_and_cancel() {
        let root = tree("max");
        let (n, st) = run(&root, "*.txt", 2, false);
        assert_eq!(n.len(), 2);
        assert!(st.truncated);
        let q = SearchQuery { root: root.clone(), pattern: "*".into(), include_hidden: false, max_results: 100 };
        let mut got = 0;
        let st = search(&q, &|| true, &mut |b| got += b.len()).unwrap();
        assert!(st.cancelled);
        assert_eq!(got, 0);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn streams_in_batches() {
        let root = std::env::temp_dir().join(format!("rf-search-big-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..450 {
            std::fs::write(root.join(format!("f{i}.dat")), b"").unwrap();
        }
        let q = SearchQuery { root: root.clone(), pattern: ".dat".into(), include_hidden: false, max_results: 10_000 };
        let mut sizes = Vec::new();
        search(&q, &|| false, &mut |b| sizes.push(b.len())).unwrap();
        assert_eq!(sizes.iter().sum::<usize>(), 450);
        assert!(sizes.iter().all(|&s| s <= BATCH) && sizes.len() >= 3);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_missing_folder_is_an_error() {
        let q = SearchQuery { root: "/no/such/folder/here".into(), pattern: "x".into(), include_hidden: false, max_results: 10 };
        assert!(search(&q, &|| false, &mut |_| {}).is_err());
    }
}

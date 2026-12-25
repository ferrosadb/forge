//! One native watcher per checkout, with a single pending bit. A change
//! during publication schedules another pass. Periodic reconciliation heals
//! dropped events, Git checkouts and changes in the registered worktree list.
use super::*;
use forge_tasks::CodeIndex;
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    fs::File,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Instant,
};

struct Watch {
    _lock: File,
    _events: notify::RecommendedWatcher,
    dirty: Arc<AtomicBool>,
    first: Option<Instant>,
    last: Instant,
    retry_at: Instant,
}
fn relevant(event: &notify::Event) -> bool {
    event.need_rescan()
        || (!matches!(event.kind, EventKind::Access(_))
            && event.paths.iter().any(|path| {
                if path.components().any(|p| {
                    matches!(
                        p.as_os_str().to_str(),
                        Some("target" | "node_modules" | ".git")
                    )
                }) {
                    return false;
                }
                crate::code_explore::languages::supports(path)
                    || path.file_name().is_some_and(|e| {
                        e == ".gitignore"
                            || e == ".ignore"
                            || e == ".forgeignore"
                            || e == "lcov.info"
                    })
                    || path.extension().is_none()
            }))
}
impl Watch {
    fn start(root: &Path) -> Result<Self> {
        let dir = state_dir(root)?;
        std::fs::create_dir_all(&dir)?;
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join("writer.lock"))?;
        lock.try_lock()
            .context("another Forge watcher owns this worktree")?;
        let dirty = Arc::new(AtomicBool::new(false));
        let notifier = dirty.clone();
        let mut events = notify::recommended_watcher(move |e: notify::Result<notify::Event>| {
            if e.as_ref().map(relevant).unwrap_or(true) {
                notifier.store(true, Ordering::Release);
            }
        })?;
        events.watch(root, RecursiveMode::Recursive)?;
        let now = Instant::now();
        Ok(Self {
            _lock: lock,
            _events: events,
            dirty,
            first: Some(now - Duration::from_secs(1)),
            last: now,
            retry_at: now,
        })
    }
    fn due(&mut self) -> bool {
        let now = Instant::now();
        if self.dirty.swap(false, Ordering::AcqRel) {
            self.first.get_or_insert(now);
        }
        if now < self.retry_at {
            return false;
        }
        if self
            .first
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(350))
            || self.last.elapsed() >= Duration::from_secs(60)
        {
            self.first = None;
            self.last = now;
            return true;
        }
        false
    }
}
fn save(root: &Path, result: Result<Value>) -> Result<()> {
    let dir = state_dir(root)?;
    let mut state = match result {
        Ok(value) => value,
        Err(e) => json!({"error":e.to_string()}),
    };
    if let Some(map) = state.as_object_mut() {
        map.remove("graph");
        map.remove("quality");
    }
    state["checked"] = json!(now());
    state["pid"] = json!(std::process::id());
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(&mut temp, &state)?;
    temp.persist(dir.join("watch.json"))?;
    println!("{}", json!({"path":root,"index":state}));
    Ok(())
}
pub(super) fn run(root: &Path, all: bool) -> Result<()> {
    let mut active: BTreeMap<PathBuf, Watch> = BTreeMap::new();
    let mut next = Instant::now();
    let mut db = None;
    loop {
        if Instant::now() >= next {
            let wanted = if all {
                list(root)?
                    .into_iter()
                    .filter(|t| !t.bare && !t.prunable && t.path.is_dir())
                    .map(|t| t.path)
                    .collect::<BTreeSet<_>>()
            } else {
                BTreeSet::from([root.to_owned()])
            };
            active.retain(|path, _| wanted.contains(path));
            for path in wanted {
                if active.contains_key(&path) {
                    continue;
                }
                match Watch::start(&path) {
                    Ok(w) => {
                        active.insert(path, w);
                    }
                    Err(e) if all => eprintln!("{}: {e}", path.display()),
                    Err(e) => return Err(e),
                }
            }
            next = Instant::now() + Duration::from_secs(10);
        }
        for (path, watch) in &mut active {
            if !watch.due() {
                continue;
            }
            let result = (|| {
                if db.is_none() {
                    db = Some(CodeIndex::open()?);
                }
                crate::code_explore::refresh(path, db.as_ref().context("Ferrosa unavailable")?)
            })();
            if result.is_err() {
                db = None;
                watch.retry_at = Instant::now() + Duration::from_secs(10);
                watch.dirty.store(true, Ordering::Release);
            }
            save(path, result)?;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

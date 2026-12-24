//! Crawl engine: fetches pages and assets, extracts links from HTML/CSS/JS/JSON, rewrites the
//! saved copies for offline use and reports progress through a shared state the UI polls.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use url::Url;

use crate::extract::{self, RefKind};
use crate::paths;
use crate::rewrite::{self, RewriteCtx};
use crate::shim;

pub type Wake = Arc<dyn Fn() + Send + Sync>;

const MAX_BODY: u64 = 32 * 1024 * 1024;
const MAX_LOGS: usize = 600;
const MAX_LOG_CHARS: usize = 140;

#[derive(Clone, Debug)]
pub struct CloneOptions {
    pub root_url: String,
    /// Download cross-origin stylesheets, scripts, images, fonts... referenced by the site.
    pub external_assets: bool,
    /// Scan JavaScript (and JSON) for URL literals such as routes, fetch() calls, dynamic imports.
    pub scan_js: bool,
    pub max_pages: usize,
    pub max_assets: usize,
    pub concurrency: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RunStatus {
    Idle,
    Running,
    Done,
    Cancelled,
}

#[derive(Clone, Debug)]
pub struct ItemRow {
    pub url: String,
    /// Local path relative to the site folder, `/`-separated.
    pub path: String,
    pub kind: String,
    pub title: String,
    pub bytes: u64,
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Ok,
    Warn,
    Err,
}

#[derive(Clone, Debug)]
pub struct LogLine {
    pub level: LogLevel,
    pub text: String,
    /// Milliseconds since the run started when this line was written.
    pub at_ms: u64,
}

/// Shared between the UI thread and the crawler threads.
pub struct Shared {
    pub rev: u64,
    pub status: RunStatus,
    pub site: String,
    pub root_url: String,
    pub output_root: PathBuf,
    pub output_dir: Option<PathBuf>,
    pub pages: Vec<ItemRow>,
    pub assets: Vec<ItemRow>,
    pub failures: Vec<ItemRow>,
    pub logs: Vec<LogLine>,
    /// Finished items (pages + assets + failures).
    pub done: usize,
    /// Queued or in-flight items.
    pub pending: usize,
    pub bytes: u64,
    pub current: Vec<String>,
    pub elapsed_ms: u128,
    /// When the current run started (drives `LogLine::at_ms`).
    pub started: Option<Instant>,
    /// Absolute URL (no fragment) -> local path relative to the site folder.
    pub map: HashMap<String, String>,
    /// `(generated path, corrected path)` for non-HTML responses whose URL had no extension and
    /// were re-saved with the extension of their real content type (`...html` -> `...css`, ...).
    pub renames: Vec<(String, String)>,
    pub waker: Option<Wake>,
    pub cancel: Arc<AtomicBool>,
}

impl Shared {
    pub fn new(output_root: PathBuf) -> Self {
        Shared {
            rev: 0,
            status: RunStatus::Idle,
            site: String::new(),
            root_url: String::new(),
            output_root,
            output_dir: None,
            pages: Vec::new(),
            assets: Vec::new(),
            failures: Vec::new(),
            logs: Vec::new(),
            done: 0,
            pending: 0,
            bytes: 0,
            current: Vec::new(),
            elapsed_ms: 0,
            started: None,
            map: HashMap::new(),
            renames: Vec::new(),
            waker: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            status: self.status,
            site: self.site.clone(),
            root_url: self.root_url.clone(),
            output_dir: self.output_dir.clone(),
            pages: self.pages.clone(),
            assets: self.assets.clone(),
            failures: self.failures.clone(),
            logs: self.logs.clone(),
            done: self.done,
            pending: self.pending,
            bytes: self.bytes,
            current: self.current.clone(),
            elapsed_ms: self.elapsed_ms,
        }
    }
}

#[derive(Clone)]
pub struct Snapshot {
    pub status: RunStatus,
    pub site: String,
    pub root_url: String,
    pub output_dir: Option<PathBuf>,
    pub pages: Vec<ItemRow>,
    pub assets: Vec<ItemRow>,
    pub failures: Vec<ItemRow>,
    pub logs: Vec<LogLine>,
    pub done: usize,
    pub pending: usize,
    pub bytes: u64,
    pub current: Vec<String>,
    pub elapsed_ms: u128,
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            status: RunStatus::Idle,
            site: String::new(),
            root_url: String::new(),
            output_dir: None,
            pages: Vec::new(),
            assets: Vec::new(),
            failures: Vec::new(),
            logs: Vec::new(),
            done: 0,
            pending: 0,
            bytes: 0,
            current: Vec::new(),
            elapsed_ms: 0,
        }
    }
}

fn push_log(sh: &mut Shared, level: LogLevel, text: impl Into<String>) {
    let mut text: String = text.into();
    if text.chars().count() > MAX_LOG_CHARS {
        let cut: String = text.chars().take(MAX_LOG_CHARS - 1).collect();
        text = format!("{cut}…");
    }
    let at_ms = sh.started.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0);
    sh.logs.push(LogLine { level, text, at_ms });
    if sh.logs.len() > MAX_LOGS {
        let n = sh.logs.len() - MAX_LOGS;
        sh.logs.drain(0..n);
    }
}

fn update(ctx: &Ctx, f: impl FnOnce(&mut Shared)) {
    let waker = {
        let mut sh = ctx.shared.lock().unwrap();
        f(&mut sh);
        sh.rev += 1;
        sh.waker.clone()
    };
    if let Some(w) = waker {
        w();
    }
}

struct Ctx {
    opts: CloneOptions,
    root: Url,
    root_host_key: String,
    host_port: String,
    /// Directory prefix that bounds page crawling (e.g. `/HTML/demo/`); `/` = whole host.
    scope: String,
    site_dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
    frontier: Mutex<Frontier>,
    cond: Condvar,
    cancel: Arc<AtomicBool>,
    agent: ureq::Agent,
    started: Instant,
}

#[derive(Default)]
struct Frontier {
    queue: VecDeque<Task>,
    seen: HashSet<String>,
    /// Queued + in-flight.
    pending: usize,
    planned_pages: usize,
    planned_assets: usize,
}

struct Task {
    url: Url,
}

struct Fetched {
    status: u16,
    final_url: Url,
    content_type: String,
    body: Vec<u8>,
}

// ---------------------------------------------------------------------------------------------
// Public entry points
// ---------------------------------------------------------------------------------------------

/// Start a clone in the background. Returns once the crawler thread is spawned.
pub fn start(opts: CloneOptions, shared: Arc<Mutex<Shared>>) -> Result<(), String> {
    let ctx = Arc::new(prepare(opts, shared)?);
    thread::spawn(move || run(&ctx));
    Ok(())
}

/// Run a clone on the calling thread (used by the `--clone` CLI mode and tests).
pub fn run_blocking(opts: CloneOptions, shared: Arc<Mutex<Shared>>) -> Result<(), String> {
    let ctx = Arc::new(prepare(opts, shared)?);
    run(&ctx);
    Ok(())
}

fn prepare(opts: CloneOptions, shared: Arc<Mutex<Shared>>) -> Result<Ctx, String> {
    let root = Url::parse(&opts.root_url).map_err(|e| format!("Invalid URL: {e}"))?;
    if root.scheme() != "http" && root.scheme() != "https" {
        return Err("Only http:// and https:// URLs are supported".to_string());
    }
    let host = root.host_str().ok_or("The URL has no host")?.to_ascii_lowercase();
    let root_host_key = paths::host_key(&host);
    let scope = paths::scope_prefix(&root);
    let host_port = match root.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.clone(),
    };
    let site = paths::site_folder(&root);
    let output_root = shared.lock().unwrap().output_root.clone();
    let site_dir = output_root.join(&site);
    // A fresh clone replaces the previous one, so no stale files from an older run survive.
    wipe_dir(&site_dir);
    fs::create_dir_all(&site_dir).map_err(|e| format!("Cannot create {}: {e}", site_dir.display()))?;
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut sh = shared.lock().unwrap();
        sh.status = RunStatus::Running;
        sh.site = site.clone();
        sh.root_url = root.as_str().to_string();
        sh.output_dir = Some(site_dir.clone());
        sh.pages.clear();
        sh.assets.clear();
        sh.failures.clear();
        sh.logs.clear();
        sh.map.clear();
        sh.renames.clear();
        sh.current.clear();
        sh.done = 0;
        sh.pending = 0;
        sh.bytes = 0;
        sh.elapsed_ms = 0;
        sh.started = Some(Instant::now());
        sh.cancel = cancel.clone();
        sh.rev += 1;
    }
    let waker = shared.lock().unwrap().waker.clone();
    if let Some(w) = waker {
        w();
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(20))
        .timeout_write(Duration::from_secs(10))
        .redirects(10)
        .user_agent(concat!(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) ",
            "Chrome/126.0.0.0 Safari/537.36 WBCloner/",
            env!("CARGO_PKG_VERSION")
        ))
        .build();
    Ok(Ctx {
        opts,
        root,
        root_host_key,
        host_port,
        scope,
        site_dir,
        shared,
        frontier: Mutex::new(Frontier::default()),
        cond: Condvar::new(),
        cancel,
        agent,
        started: Instant::now(),
    })
}

fn run(ctx: &Arc<Ctx>) {
    update(ctx, |sh| {
        push_log(sh, LogLevel::Info, format!("Cloning {} → {}", ctx.root, ctx.site_dir.display()));
    });
    discover_sitemaps(ctx);
    enqueue(ctx, ctx.root.clone(), RefKind::Page);
    let workers = ctx.opts.concurrency.clamp(1, 16);
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let c = ctx.clone();
        handles.push(thread::spawn(move || worker_loop(&c)));
    }
    for h in handles {
        let _ = h.join();
    }
    finalize(ctx);
}

// ---------------------------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------------------------

fn discover_sitemaps(ctx: &Ctx) {
    let mut seeds: Vec<Url> = Vec::new();
    if let Ok(robots_url) = ctx.root.join("/robots.txt") {
        if let Ok(f) = fetch_url(&ctx.agent, robots_url.as_str()) {
            if f.status == 200 {
                let txt = String::from_utf8_lossy(&f.body);
                for sm in extract::extract_robots_sitemaps(&txt) {
                    if let Ok(u) = Url::parse(&sm) {
                        if paths::is_same_host(&u, &ctx.root_host_key) && seeds.len() < 4 && !seeds.contains(&u) {
                            seeds.push(u);
                        }
                    }
                }
            }
        }
    }
    if let Ok(u) = ctx.root.join("/sitemap.xml") {
        if !seeds.contains(&u) {
            seeds.insert(0, u);
        }
    }

    let mut queue: VecDeque<(Url, u8)> = seeds.into_iter().map(|u| (u, 0u8)).collect();
    let mut seen_sm: HashSet<String> = HashSet::new();
    let mut found = 0usize;
    while let Some((sm, depth)) = queue.pop_front() {
        if ctx.cancel.load(Ordering::Relaxed) || seen_sm.len() > 12 {
            break;
        }
        if !seen_sm.insert(sm.as_str().to_string()) {
            continue;
        }
        let Ok(f) = fetch_url(&ctx.agent, sm.as_str()) else { continue };
        if f.status != 200 {
            continue;
        }
        let txt = String::from_utf8_lossy(&f.body);
        let is_index = txt.to_ascii_lowercase().contains("<sitemapindex");
        for loc in extract::extract_sitemap(&txt) {
            let Ok(u) = Url::parse(&loc) else { continue };
            if !paths::is_same_host(&u, &ctx.root_host_key) {
                continue;
            }
            if is_index {
                if depth < 1 && seen_sm.len() + queue.len() < 12 {
                    queue.push_back((u, depth + 1));
                }
            } else {
                found += 1;
                enqueue(ctx, extract::strip_fragment(u), RefKind::Page);
            }
        }
    }
    if found > 0 {
        update(ctx, |sh| push_log(sh, LogLevel::Info, format!("Sitemap listed {found} URLs")));
    }
}

fn enqueue(ctx: &Ctx, url: Url, kind: RefKind) {
    if ctx.cancel.load(Ordering::Relaxed) {
        return;
    }
    if url.scheme() != "http" && url.scheme() != "https" {
        return;
    }
    let same = paths::is_same_host(&url, &ctx.root_host_key);
    let kind = match kind {
        RefKind::Js => {
            if same {
                if extract::has_asset_ext(&url) { RefKind::Asset } else { RefKind::Page }
            } else {
                return;
            }
        }
        k => k,
    };
    if kind == RefKind::Page && (!same || !paths::in_scope(url.path(), &ctx.scope)) {
        return;
    }
    let key = url.as_str().to_string();
    {
        let mut f = ctx.frontier.lock().unwrap();
        if f.seen.contains(&key) {
            return;
        }
        if kind == RefKind::Page {
            if f.planned_pages >= ctx.opts.max_pages {
                return;
            }
            f.planned_pages += 1;
        } else {
            if f.planned_assets >= ctx.opts.max_assets {
                return;
            }
            f.planned_assets += 1;
        }
        f.seen.insert(key);
        f.queue.push_back(Task { url });
        f.pending += 1;
    }
    ctx.cond.notify_one();
    update(ctx, |sh| {
        sh.pending += 1;
    });
}

// ---------------------------------------------------------------------------------------------
// Workers
// ---------------------------------------------------------------------------------------------

fn worker_loop(ctx: &Arc<Ctx>) {
    loop {
        if ctx.cancel.load(Ordering::Relaxed) {
            return;
        }
        let task = {
            let mut f = ctx.frontier.lock().unwrap();
            loop {
                if ctx.cancel.load(Ordering::Relaxed) {
                    return;
                }
                if let Some(t) = f.queue.pop_front() {
                    break t;
                }
                if f.pending == 0 {
                    ctx.cond.notify_all();
                    return;
                }
                let (g, _) = ctx.cond.wait_timeout(f, Duration::from_millis(250)).unwrap();
                f = g;
            }
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process(ctx, &task)));
        if outcome.is_err() {
            record_failure(ctx, &task, "internal error while processing");
        }
        let all_done = {
            let mut f = ctx.frontier.lock().unwrap();
            f.pending = f.pending.saturating_sub(1);
            let done = f.pending == 0 && f.queue.is_empty();
            drop(f);
            done
        };
        if all_done {
            ctx.cond.notify_all();
        }
        update(ctx, |sh| {
            sh.pending = sh.pending.saturating_sub(1);
        });
    }
}

fn set_current(ctx: &Ctx, url: &str, add: bool) {
    update(ctx, |sh| {
        if add {
            if sh.current.len() >= 12 {
                sh.current.remove(0);
            }
            sh.current.push(url.to_string());
        } else if let Some(pos) = sh.current.iter().position(|u| u == url) {
            sh.current.remove(pos);
        }
    });
}

fn process(ctx: &Ctx, task: &Task) {
    let url_str = task.url.as_str().to_string();
    set_current(ctx, &url_str, true);
    let fetched = fetch_url(&ctx.agent, &url_str);
    set_current(ctx, &url_str, false);
    if ctx.cancel.load(Ordering::Relaxed) {
        return;
    }
    let fetched = match fetched {
        Ok(f) => f,
        Err(e) => {
            record_failure(ctx, task, &e);
            return;
        }
    };
    if fetched.status >= 400 {
        record_failure(ctx, task, &format!("HTTP {}", fetched.status));
        return;
    }
    handle_fetched(ctx, task, fetched);
}

fn handle_fetched(ctx: &Ctx, task: &Task, f: Fetched) {
    let same = paths::is_same_host(&f.final_url, &ctx.root_host_key);
    let canonical_final = paths::local_path(&f.final_url, &ctx.root_host_key, !same);
    let canonical_orig = paths::local_path(&task.url, &ctx.root_host_key, !same);
    let ext = ext_of(&f.final_url);
    let mime = f.content_type.as_str();

    let is_html = mime == "text/html"
        || mime == "application/xhtml+xml"
        || ((ext == "html" || ext == "htm")
            && (mime.is_empty() || mime == "text/plain" || mime == "application/octet-stream"));

    // URLs without a file extension (`/v2/css?...`, `/_next/image?...`) map to a generated
    // `index__q<hash>.html` name. When the response is not HTML, save it under the extension of
    // its real content type: browsers refuse a stylesheet served as `text/html`, and `file://`
    // derives MIME from the extension.
    let extless = {
        let p = f.final_url.path();
        p.ends_with('/') || !p.rsplit('/').next().unwrap_or("").contains('.')
    };
    let fix = |p: String| -> String {
        if is_html || !extless {
            return p;
        }
        fixed_local_path(&p, mime).unwrap_or(p)
    };
    let local_final = fix(canonical_final.clone());
    let local_orig = fix(canonical_orig.clone());
    let alias: Option<String> = if local_orig != local_final { Some(local_orig.clone()) } else { None };
    if local_final != canonical_final || local_orig != canonical_orig {
        let mut sh = ctx.shared.lock().unwrap();
        if local_final != canonical_final {
            sh.renames.push((canonical_final, local_final.clone()));
        }
        if local_orig != canonical_orig {
            sh.renames.push((canonical_orig, local_orig));
        }
    }

    // Only crawl HTML pages inside the start folder. Same-host HTML reached as an asset or via
    // a redirect outside it (WordPress shortlinks, blog posts, ...) is neither crawled nor kept:
    // links to it stay online URLs, so saving it would only add dead files.
    if is_html && same {
        if paths::in_scope(f.final_url.path(), &ctx.scope) {
            handle_page(ctx, task, &f, &local_final);
        } else {
            update(ctx, |sh| {
                sh.done += 1;
                push_log(
                    sh,
                    LogLevel::Info,
                    format!("skip  {}  ·  outside start folder", short_url(task.url.as_str())),
                );
            });
        }
        return;
    }
    let is_css = mime == "text/css" || ext == "css";
    let is_js = mime.contains("javascript") || mime.contains("ecmascript") || matches!(ext.as_str(), "js" | "mjs" | "cjs");
    let is_json = mime.contains("json") || matches!(ext.as_str(), "json" | "webmanifest" | "map");
    if is_css && !is_html {
        handle_css(ctx, task, &f, &local_final, alias.as_deref());
    } else if is_js && !is_html {
        handle_js(ctx, task, &f, &local_final, alias.as_deref());
    } else if is_json && !is_html {
        handle_json(ctx, task, &f, &local_final, alias.as_deref());
    } else {
        handle_raw(ctx, task, &f, &local_final, alias.as_deref(), ext.as_str(), mime);
    }
}

fn map_entries_for(task: &Task, f: &Fetched, local_final: &str, alias: Option<&str>) -> Vec<(String, String)> {
    let mut v = vec![(f.final_url.as_str().to_string(), local_final.to_string())];
    if let Some(a) = alias {
        v.push((task.url.as_str().to_string(), a.to_string()));
    }
    v
}

fn handle_page(ctx: &Ctx, task: &Task, f: &Fetched, local: &str) {
    let html = decode_text(&f.body, &f.content_type);
    let ex = extract::extract_html(&html, &f.final_url);

    for found in &ex.refs {
        let same = paths::is_same_host(&found.url, &ctx.root_host_key);
        match found.kind {
            RefKind::Page => {
                if same {
                    enqueue(ctx, found.url.clone(), RefKind::Page);
                }
            }
            RefKind::Asset => {
                if same {
                    enqueue(ctx, found.url.clone(), RefKind::Asset);
                } else if ctx.opts.external_assets {
                    enqueue(ctx, found.url.clone(), RefKind::Asset);
                }
            }
            RefKind::Js => {
                if same && ctx.opts.scan_js {
                    enqueue(ctx, found.url.clone(), RefKind::Js);
                }
            }
        }
    }

    let rctx = RewriteCtx {
        root_host: &ctx.root_host_key,
        host_port: &ctx.host_port,
        page_url: &ex.base,
        page_local: local,
        external_assets: ctx.opts.external_assets,
        scope: &ctx.scope,
    };
    let out = rewrite::rewrite_html(&html, &rctx).into_bytes();
    write_file(ctx, local, &out);
    // Relative links inside the page are written for `local` (the redirect target), so a page
    // fetched via a redirecting URL is not duplicated under the pre-redirect path; both URLs map
    // to the single rewritten file instead.
    let mut entries = vec![(f.final_url.as_str().to_string(), local.to_string())];
    if task.url != f.final_url {
        entries.push((task.url.as_str().to_string(), local.to_string()));
    }
    let bytes = out.len() as u64;
    update(ctx, |sh| {
        for (k, v) in &entries {
            sh.map.insert(k.clone(), v.clone());
        }
        sh.pages.push(ItemRow {
            url: task.url.as_str().to_string(),
            path: local.to_string(),
            kind: "page".into(),
            title: ex.title.clone(),
            bytes,
            note: String::new(),
        });
        sh.done += 1;
        sh.bytes += bytes;
        push_log(sh, LogLevel::Ok, format!("page  {}  ·  {}", local, fmt_bytes(bytes)));
    });
}

fn handle_css(ctx: &Ctx, task: &Task, f: &Fetched, local: &str, alias: Option<&str>) {
    let css = decode_text(&f.body, &f.content_type);
    for found in extract::extract_css_refs(&css, &f.final_url) {
        let same = paths::is_same_host(&found.url, &ctx.root_host_key);
        if same || ctx.opts.external_assets {
            enqueue(ctx, found.url.clone(), RefKind::Asset);
        }
    }
    let rctx = RewriteCtx {
        root_host: &ctx.root_host_key,
        host_port: &ctx.host_port,
        page_url: &f.final_url,
        page_local: local,
        external_assets: ctx.opts.external_assets,
        scope: &ctx.scope,
    };
    let out = rewrite::rewrite_css(&css, &rctx).into_bytes();
    write_file(ctx, local, &out);
    if let Some(a) = alias {
        write_file(ctx, a, &out);
    }
    let entries = map_entries_for(task, f, local, alias);
    let bytes = out.len() as u64;
    update(ctx, |sh| {
        for (k, v) in &entries {
            sh.map.insert(k.clone(), v.clone());
        }
        sh.assets.push(ItemRow {
            url: task.url.as_str().to_string(),
            path: local.to_string(),
            kind: "css".into(),
            title: String::new(),
            bytes,
            note: String::new(),
        });
        sh.done += 1;
        sh.bytes += bytes;
        push_log(sh, LogLevel::Ok, format!("css   {}  ·  {}", local, fmt_bytes(bytes)));
    });
}

fn scan_script_text(ctx: &Ctx, text: &str, base: &Url) {
    if !ctx.opts.scan_js {
        return;
    }
    for raw in extract::extract_js_candidates(text) {
        if let Some(u) = extract::resolve(base, &raw) {
            if paths::is_same_host(&u, &ctx.root_host_key) {
                enqueue(ctx, u, RefKind::Js);
            }
        }
    }
}

fn handle_js(ctx: &Ctx, task: &Task, f: &Fetched, local: &str, alias: Option<&str>) {
    let js = decode_text(&f.body, &f.content_type);
    scan_script_text(ctx, &js, &f.final_url);
    // Navigation calls inside external scripts cannot be intercepted at runtime (location is
    // unforgeable), so rewrite them statically into depth-independent expressions. Everything
    // else in the file stays byte-for-byte original; the injected shim covers fetch/XHR/DOM.
    let rctx = RewriteCtx {
        root_host: &ctx.root_host_key,
        host_port: &ctx.host_port,
        page_url: &f.final_url,
        page_local: local,
        external_assets: ctx.opts.external_assets,
        scope: &ctx.scope,
    };
    let out = rewrite::rewrite_external_js(&js, &rctx).into_bytes();
    write_file(ctx, local, &out);
    if let Some(a) = alias {
        write_file(ctx, a, &out);
    }
    let entries = map_entries_for(task, f, local, alias);
    let bytes = out.len() as u64;
    update(ctx, |sh| {
        for (k, v) in &entries {
            sh.map.insert(k.clone(), v.clone());
        }
        sh.assets.push(ItemRow {
            url: task.url.as_str().to_string(),
            path: local.to_string(),
            kind: "js".into(),
            title: String::new(),
            bytes,
            note: String::new(),
        });
        sh.done += 1;
        sh.bytes += bytes;
        push_log(sh, LogLevel::Ok, format!("js    {}  ·  {}", local, fmt_bytes(bytes)));
    });
}

fn handle_json(ctx: &Ctx, task: &Task, f: &Fetched, local: &str, alias: Option<&str>) {
    let text = decode_text(&f.body, &f.content_type);
    if ctx.opts.scan_js {
        for raw in extract::extract_js_candidates(&text) {
            if let Some(u) = extract::resolve(&f.final_url, &raw) {
                if paths::is_same_host(&u, &ctx.root_host_key) {
                    enqueue(ctx, u, RefKind::Asset);
                }
            }
        }
    }
    handle_raw(ctx, task, f, local, alias, "json", "application/json");
}

fn handle_raw(ctx: &Ctx, task: &Task, f: &Fetched, local: &str, alias: Option<&str>, ext: &str, mime: &str) {
    write_file(ctx, local, &f.body);
    if let Some(a) = alias {
        write_file(ctx, a, &f.body);
    }
    let entries = map_entries_for(task, f, local, alias);
    let kind = asset_kind(ext, mime);
    let bytes = f.body.len() as u64;
    update(ctx, |sh| {
        for (k, v) in &entries {
            sh.map.insert(k.clone(), v.clone());
        }
        sh.assets.push(ItemRow {
            url: task.url.as_str().to_string(),
            path: local.to_string(),
            kind: kind.into(),
            title: String::new(),
            bytes,
            note: String::new(),
        });
        sh.done += 1;
        sh.bytes += bytes;
        push_log(sh, LogLevel::Ok, format!("{:<5} {}  ·  {}", kind, local, fmt_bytes(bytes)));
    });
}

fn record_failure(ctx: &Ctx, task: &Task, msg: &str) {
    let same = paths::is_same_host(&task.url, &ctx.root_host_key);
    let local = paths::local_path(&task.url, &ctx.root_host_key, !same);
    update(ctx, |sh| {
        sh.failures.push(ItemRow {
            url: task.url.as_str().to_string(),
            path: local.clone(),
            kind: "error".into(),
            title: String::new(),
            bytes: 0,
            note: msg.to_string(),
        });
        sh.done += 1;
        push_log(sh, LogLevel::Err, format!("✗ {msg}  ·  {}", short_url(task.url.as_str())));
    });
}

// ---------------------------------------------------------------------------------------------
// Finalize
// ---------------------------------------------------------------------------------------------

/// Post-pass once every worker is done.
///
/// * Non-HTML responses that were saved under a generated `...html` name are renamed with the
///   extension of their real content type (`...css`, `...avif`, ...). Pages and stylesheets were
///   rewritten while assets were still downloading, so fix the references they already hold.
/// * Links to pages/assets that failed to download (HTTP 404 on the live site, ...) are pointed
///   back at the original online URL instead of a local file that does not exist.
fn apply_final_fixes(ctx: &Ctx) {
    let (renames, failures, pages) = {
        let mut sh = ctx.shared.lock().unwrap();
        let renames = std::mem::take(&mut sh.renames);
        let failures: Vec<String> = sh.failures.iter().map(|f| f.url.clone()).collect();
        let pages: Vec<String> = sh.pages.iter().map(|p| p.path.clone()).collect();
        (renames, failures, pages)
    };
    if renames.is_empty() && failures.is_empty() {
        return;
    }

    if !renames.is_empty() {
        let mut files = Vec::new();
        collect_html_css(&ctx.site_dir, &mut files);
        for path in &files {
            let Ok(mut text) = fs::read_to_string(path) else { continue };
            let mut changed = false;
            for (old, new) in &renames {
                if old != new && text.contains(old.as_str()) {
                    text = text.replace(old.as_str(), new.as_str());
                    changed = true;
                }
            }
            if changed {
                let _ = fs::write(path, text);
            }
        }
    }

    if !failures.is_empty() && !pages.is_empty() {
        let mut missing: Vec<(String, String)> = Vec::new();
        for u in &failures {
            let Ok(url) = Url::parse(u) else { continue };
            let same = paths::is_same_host(&url, &ctx.root_host_key);
            let local = paths::local_path(&url, &ctx.root_host_key, !same);
            missing.push((local, u.clone()));
        }
        for page in &pages {
            let page_file = ctx.site_dir.join(page);
            let Ok(mut text) = fs::read_to_string(&page_file) else { continue };
            let mut changed = false;
            for (local, url) in &missing {
                let rel = paths::relative_path(page, local);
                let escaped = url.replace('&', "&amp;");
                let (new_text, n) = replace_ref_html(&text, &rel, &escaped);
                if n > 0 {
                    text = new_text;
                    changed = true;
                }
            }
            if changed {
                let _ = fs::write(&page_file, text);
            }
        }
    }

    if !renames.is_empty() {
        let mut sh = ctx.shared.lock().unwrap();
        for row in sh.assets.iter_mut() {
            if let Some((_, new)) = renames.iter().find(|(old, _)| old == &row.path) {
                row.path = new.clone();
            }
        }
        for v in sh.map.values_mut() {
            if let Some((_, new)) = renames.iter().find(|(old, _)| old == v) {
                *v = new.clone();
            }
        }
    }
}

/// When the clone starts in a sub-folder (`/previews/framo/1.0.0/`), add a root `index.html`
/// that forwards to the real start page, so opening the site folder lands on the clone instead of
/// an empty listing.
fn write_root_stub(ctx: &Ctx) {
    let start_local = paths::local_path(&ctx.root, &ctx.root_host_key, false);
    if start_local == "index.html" {
        return;
    }
    let root_index = ctx.site_dir.join("index.html");
    if root_index.exists() {
        return;
    }
    let rel = paths::relative_path("index.html", &start_local);
    let rel_js = serde_json::Value::String(rel.clone()).to_string();
    let html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<meta http-equiv=\"refresh\" content=\"0; url={rel}\">\n<script>location.replace({rel_js});</script>\n</head>\n<body style=\"margin:0;height:100vh;display:grid;place-items:center;background:#111;color:#eee;font-family:system-ui,sans-serif\">\n<p><a href=\"{rel}\" style=\"color:#8ab4ff\">Open the cloned site</a></p>\n</body>\n</html>\n",
        title = html_escape_text(ctx.root.as_str()),
    );
    let _ = fs::write(root_index, html);
}

fn html_escape_text(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn collect_html_css(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_html_css(&p, out);
        } else if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            let e = ext.to_ascii_lowercase();
            if e == "html" || e == "htm" || e == "css" {
                out.push(p);
            }
        }
    }
}

/// Replace whole URL references `from` with `to`, only where `from` starts at a reference
/// boundary (start of the string, a quote, `(`, `=` or whitespace). Keeps longer paths that
/// merely end with `from` (e.g. `../assets/img/projects/1.webp`) untouched.
fn replace_ref(text: &str, from: &str, to: &str) -> (String, usize) {
    if from.is_empty() || !text.contains(from) {
        return (text.to_string(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut n = 0usize;
    while let Some(pos) = rest.find(from) {
        let prev = rest[..pos].chars().last().or_else(|| out.chars().last());
        let boundary = matches!(prev, None | Some('"') | Some('\'') | Some('(') | Some('=') | Some(',') | Some(' '));
        out.push_str(&rest[..pos]);
        if boundary {
            out.push_str(to);
            n += 1;
        } else {
            out.push_str(from);
        }
        rest = &rest[pos + from.len()..];
    }
    out.push_str(rest);
    (out, n)
}

/// Like `replace_ref`, but leaves `<script>...</script>` blocks untouched: script bodies hold
/// code and data (e.g. bundler chunk lists like `"static/immutable/chunks/x.js"`), never
/// references to local files, and rewriting them corrupts the app.
fn replace_ref_html(text: &str, from: &str, to: &str) -> (String, usize) {
    if from.is_empty() || !text.contains(from) {
        return (text.to_string(), 0);
    }
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut n = 0usize;
    let mut i = 0usize;
    while i < text.len() {
        // Locate the next `<script ...>...</script>` region at or after `i`.
        let mut region: Option<(usize, usize)> = None;
        let mut search = i;
        while let Some(p) = lower[search..].find("<script") {
            let s = search + p;
            let after = s + 7;
            if matches!(lower.as_bytes().get(after), Some(b'>' | b'/' | b' ' | b'\t' | b'\n' | b'\r')) {
                let open_end = text[s..].find('>').map(|q| s + q + 1).unwrap_or(text.len());
                let close_end = lower[open_end..]
                    .find("</script")
                    .map(|q| {
                        let c = open_end + q;
                        text[c..].find('>').map(|r| c + r + 1).unwrap_or(text.len())
                    })
                    .unwrap_or(text.len());
                region = Some((s, close_end));
                break;
            }
            search = after;
            if search >= lower.len() {
                break;
            }
        }
        match region {
            Some((s, e)) => {
                if s > i {
                    let (part, k) = replace_ref(&text[i..s], from, to);
                    out.push_str(&part);
                    n += k;
                }
                out.push_str(&text[s..e]);
                i = e;
            }
            None => {
                let (part, k) = replace_ref(&text[i..], from, to);
                out.push_str(&part);
                n += k;
                break;
            }
        }
    }
    (out, n)
}

fn finalize(ctx: &Ctx) {
    apply_final_fixes(ctx);
    let cancelled = ctx.cancel.load(Ordering::Relaxed);
    if !cancelled {
        write_root_stub(ctx);
    }
    let (map_js, shim_js, report, summary) = {
        let sh = ctx.shared.lock().unwrap();
        let map_js = shim::build_map_js(&sh.map, &ctx.root_host_key);
        let pages: Vec<_> = sh
            .pages
            .iter()
            .map(|p| json!({"url": p.url, "path": p.path, "title": p.title, "bytes": p.bytes}))
            .collect();
        let assets: Vec<_> = sh
            .assets
            .iter()
            .map(|a| json!({"url": a.url, "path": a.path, "kind": a.kind, "bytes": a.bytes}))
            .collect();
        let failures: Vec<_> = sh
            .failures
            .iter()
            .map(|f| json!({"url": f.url, "error": f.note}))
            .collect();
        let elapsed_ms = ctx.started.elapsed().as_millis();
        let report = serde_json::to_string_pretty(&json!({
            "root": ctx.root.as_str(),
            "site": sh.site,
            "status": if cancelled { "cancelled" } else { "done" },
            "elapsed_ms": elapsed_ms,
            "pages": pages,
            "assets": assets,
            "failures": failures,
        }))
        .unwrap_or_default();
        let summary = format!(
            "{} — {} pages, {} assets, {} failed, {} in {:.1}s",
            if cancelled { "Stopped" } else { "Done" },
            sh.pages.len(),
            sh.assets.len(),
            sh.failures.len(),
            fmt_bytes(sh.bytes),
            elapsed_ms as f64 / 1000.0
        );
        (map_js, shim::SHIM_JS.to_string(), report, summary)
    };
    let _ = fs::write(ctx.site_dir.join(shim::MAP_FILE), map_js);
    let _ = fs::write(ctx.site_dir.join(shim::SHIM_FILE), shim_js);
    let _ = fs::write(ctx.site_dir.join("_wb_report.json"), report);
    update(ctx, |sh| {
        sh.status = if cancelled { RunStatus::Cancelled } else { RunStatus::Done };
        sh.elapsed_ms = ctx.started.elapsed().as_millis();
        sh.current.clear();
        push_log(sh, if cancelled { LogLevel::Warn } else { LogLevel::Ok }, summary);
    });
}

// ---------------------------------------------------------------------------------------------
// HTTP + helpers
// ---------------------------------------------------------------------------------------------

fn fetch_url(agent: &ureq::Agent, url: &str) -> Result<Fetched, String> {
    let req = agent
        .get(url)
        .set("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8")
        .set("Accept-Language", "en-US,en;q=0.9");
    match req.call() {
        Ok(resp) => read_resp(resp, url),
        Err(ureq::Error::Status(code, resp)) => {
            let final_url = Url::parse(resp.get_url()).or_else(|_| Url::parse(url)).map_err(|e| e.to_string())?;
            let content_type = mime_of(resp.header("content-type"));
            let mut body = Vec::new();
            let _ = resp.into_reader().take(4096).read_to_end(&mut body);
            Ok(Fetched { status: code, final_url, content_type, body })
        }
        Err(ureq::Error::Transport(t)) => Err(format!("network error: {}", t.kind())),
    }
}

fn read_resp(resp: ureq::Response, url: &str) -> Result<Fetched, String> {
    let status = resp.status();
    let final_url = Url::parse(resp.get_url()).or_else(|_| Url::parse(url)).map_err(|e| e.to_string())?;
    let content_type = mime_of(resp.header("content-type"));
    let mut body = Vec::new();
    resp.into_reader()
        .take(MAX_BODY)
        .read_to_end(&mut body)
        .map_err(|e| format!("read error: {e}"))?;
    Ok(Fetched { status, final_url, content_type, body })
}

fn mime_of(h: Option<&str>) -> String {
    h.unwrap_or("").split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

fn ext_of(url: &Url) -> String {
    let last = url.path().rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Extension for a non-HTML response saved under a generated `...html` name, derived from the
/// response's content type. `None` leaves the name untouched.
fn fixed_local_path(local: &str, mime: &str) -> Option<String> {
    if !local.ends_with(".html") {
        return None;
    }
    let ext = match mime {
        "text/css" => "css",
        m if m.contains("javascript") || m.contains("ecmascript") => "js",
        m if m.contains("json") => "json",
        "image/svg+xml" => "svg",
        m if m.starts_with("image/") => match m {
            "image/jpeg" | "image/jpg" => "jpg",
            "image/png" => "png",
            "image/webp" => "webp",
            "image/avif" => "avif",
            "image/gif" => "gif",
            "image/bmp" => "bmp",
            "image/x-icon" | "image/vnd.microsoft.icon" => "ico",
            _ => "img",
        },
        m if m.starts_with("video/") => match m {
            "video/webm" => "webm",
            _ => "mp4",
        },
        m if m.starts_with("audio/") => match m {
            "audio/wav" | "audio/x-wav" => "wav",
            "audio/ogg" => "ogg",
            _ => "mp3",
        },
        "font/woff2" => "woff2",
        "font/woff" => "woff",
        "font/ttf" => "ttf",
        "font/otf" => "otf",
        _ => return None,
    };
    Some(format!("{}.{ext}", &local[..local.len() - ".html".len()]))
}

fn asset_kind(ext: &str, mime: &str) -> &'static str {
    if mime.starts_with("image/") || matches!(ext, "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "avif" | "ico" | "bmp") {
        return "img";
    }
    if mime.starts_with("font/")
        || mime.starts_with("application/font")
        || mime.starts_with("application/vnd.ms-fontobject")
        || matches!(ext, "woff" | "woff2" | "ttf" | "otf" | "eot")
    {
        return "font";
    }
    if mime.starts_with("audio/") || mime.starts_with("video/") || matches!(ext, "mp4" | "webm" | "mp3" | "wav" | "ogg" | "ogv" | "mov" | "m4a") {
        return "media";
    }
    if mime.contains("json") || mime.contains("xml") || matches!(ext, "json" | "xml" | "map" | "txt" | "csv" | "wasm" | "webmanifest") {
        return "data";
    }
    "other"
}

/// Remove a directory tree, using a verbatim path on Windows so long nested clones can be wiped.
fn wipe_dir(dir: &Path) {
    if !dir.exists() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let abs = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
        let s = abs.to_string_lossy().to_string();
        let verbatim = if s.starts_with(r"\\?\") { abs.clone() } else { PathBuf::from(format!(r"\\?\{s}")) };
        if fs::remove_dir_all(&verbatim).is_ok() {
            return;
        }
    }
    let _ = fs::remove_dir_all(dir);
}

fn write_file(ctx: &Ctx, local: &str, bytes: &[u8]) {
    let path: PathBuf = ctx.site_dir.join(local);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(&path, bytes);
}

pub fn decode_text(body: &[u8], content_type: &str) -> String {
    if body.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&body[3..]).into_owned();
    }
    if body.starts_with(&[0xFF, 0xFE]) || body.starts_with(&[0xFE, 0xFF]) {
        let enc = encoding_rs::UTF_16LE;
        let (cow, _, _) = enc.decode(body);
        return cow.into_owned();
    }
    let mut label = charset_param(content_type);
    if label.is_none() {
        let head = String::from_utf8_lossy(&body[..body.len().min(4096)]);
        label = sniff_meta_charset(&head);
    }
    if let Some(l) = label {
        if let Some(enc) = encoding_rs::Encoding::for_label(l.as_bytes()) {
            let (cow, _, _) = enc.decode(body);
            return cow.into_owned();
        }
    }
    String::from_utf8_lossy(body).into_owned()
}

fn charset_param(content_type: &str) -> Option<String> {
    for part in content_type.split(';').skip(1) {
        let p = part.trim();
        let lower = p.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("charset=") {
            let v = rest.trim().trim_matches('"').trim_matches('\'').trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

fn sniff_meta_charset(head: &str) -> Option<String> {
    let lower = head.to_ascii_lowercase();
    let mut idx = 0usize;
    while let Some(pos) = lower[idx..].find("charset") {
        let start = idx + pos + 7;
        let rest = &lower[start..];
        let rest = rest.trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            let after_eq = after_eq.trim_start();
            let val: String = after_eq
                .trim_start_matches(['"', '\''])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !val.is_empty() {
                return Some(val);
            }
        }
        idx = start;
        if idx >= lower.len() {
            break;
        }
    }
    None
}

pub fn fmt_bytes(n: u64) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.2} MB", n as f64 / 1048576.0)
    }
}

fn short_url(u: &str) -> String {
    let s = u.strip_prefix("https://").or_else(|| u.strip_prefix("http://")).unwrap_or(u);
    if s.chars().count() > 90 {
        let t: String = s.chars().take(89).collect();
        format!("{t}…")
    } else {
        s.to_string()
    }
}

/// Remove a previously cloned site folder (used by tests).
#[allow(dead_code)]
pub fn site_dir_for(output_root: &Path, url: &str) -> Option<PathBuf> {
    let u = Url::parse(url).ok()?;
    Some(output_root.join(paths::site_folder(&u)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    type Routes = Vec<(String, u16, &'static str, String)>;

    /// Tiny static file server on an ephemeral port. Returns (origin, routes-with-patched-origin).
    fn serve(mut routes: Routes) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let origin = format!("http://{addr}");
        for r in routes.iter_mut() {
            r.3 = r.3.replace("http://HOST", &origin);
        }
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" || h == "\n" {
                        break;
                    }
                }
                let found = routes.iter().find(|(p, _, _, _)| *p == path);
                let (status, ct, body) = match found {
                    Some((_, s, ct, b)) => (*s, *ct, b.clone()),
                    None => (404, "text/plain", "not found".to_string()),
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        origin
    }

    fn site_fixture() -> Routes {
        let r = |p: &str, s: u16, ct: &'static str, b: &str| (p.to_string(), s, ct, b.to_string());
        vec![
            r(
                "/",
                200,
                "text/html; charset=utf-8",
                r##"<!doctype html><html><head>
                    <title>Fixture Home</title>
                    <link rel="stylesheet" href="/css/site.css">
                    <script src="/js/app.js" defer></script>
                    <style>.hero{background-image:url('/img/hero.png')}</style>
                </head><body>
                    <a href="/about">About</a>
                    <a href="/blog/first-post/">Post</a>
                    <a href="/missing-page">Missing</a>
                    <a href="https://external.example/other">External link</a>
                    <img src="/img/logo.png" srcset="/img/logo.png 1x, /img/logo@2x.png 2x">
                    <img src="/api/img?url=%2Fimg%2Flogo.png&amp;w=10">
                    <div data-bg="/img/card.jpg"></div>
                    <script>
                        fetch("/data/nav.json").then(r => r.json());
                        document.querySelector("#cta").addEventListener("click", function(){ location.href = "/contact"; });
                    </script>
                </body></html>"##,
            ),
            r(
                "/about",
                200,
                "text/html",
                r##"<!doctype html><html><head><title>About us</title></head><body>
                    <a href="/">Home</a><a href="/blog/first-post/">Post</a>
                    <img src="/img/logo.png">
                </body></html>"##,
            ),
            r("/contact", 200, "text/html", r##"<!doctype html><html><head><title>Contact</title></head><body><a href="/">Home</a></body></html>"##),
            r(
                "/blog/first-post/",
                200,
                "text/html",
                r##"<!doctype html><html><head><title>First post</title><link rel="stylesheet" href="/css/site.css"></head><body>
                    <a href="/">Home</a><img src="../../img/logo.png"><a href="/about">About</a>
                </body></html>"##,
            ),
            r(
                "/css/site.css",
                200,
                "text/css",
                "@import \"base.css\";\nbody{background:url('/img/bg.png')}\n@font-face{font-family:x;src:url('../fonts/x.woff2') format('woff2')}",
            ),
            r("/css/base.css", 200, "text/css", "html{margin:0}"),
            r(
                "/js/app.js",
                200,
                "application/javascript",
                r##"// routes loaded dynamically by JS
const ROUTES = ["/pricing", "/docs/guide.html"];
function load(){ fetch('/data/nav.json'); const img = new Image(); img.src = "/img/dynamic.png"; }
function nav(){ location.href = "/js-nav"; }
"##,
            ),
            r("/js-nav", 200, "text/html", "<!doctype html><html><head><title>JS nav</title></head><body>js nav target</body></html>"),
            r("/pricing", 200, "text/html", "<!doctype html><html><head><title>Pricing</title></head><body>pricing</body></html>"),
            r("/docs/guide.html", 200, "text/html", "<!doctype html><html><head><title>Guide</title></head><body>guide</body></html>"),
            r("/data/nav.json", 200, "application/json", r##"{"items":[{"href":"/data/extra.json","icon":"/img/icon.svg"}]}"##),
            r("/data/extra.json", 200, "application/json", "{\"ok\":true}"),
            r("/img/logo.png", 200, "image/png", "PNGDATA-logo"),
            r("/img/logo@2x.png", 200, "image/png", "PNGDATA-logo2x"),
            r("/api/img?url=%2Fimg%2Flogo.png&w=10", 200, "image/webp", "WEBPDATA-optimized"),
            r("/img/hero.png", 200, "image/png", "PNGDATA-hero"),
            r("/img/card.jpg", 200, "image/jpeg", "JPGDATA-card"),
            r("/img/bg.png", 200, "image/png", "PNGDATA-bg"),
            r("/img/dynamic.png", 200, "image/png", "PNGDATA-dynamic"),
            r("/img/icon.svg", 200, "image/svg+xml", "<svg/>"),
            r("/fonts/x.woff2", 200, "font/woff2", "WOFF2DATA"),
            r("/sitemap.xml", 200, "application/xml", "<urlset><url><loc>http://HOST/sitemap-only</loc></url></urlset>"),
            r("/sitemap-only", 200, "text/html", "<!doctype html><html><head><title>Sitemap page</title></head><body>sm</body></html>"),
        ]
    }

    fn read(root: &Path, rel: &str) -> String {
        fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("missing {rel}: {e}"))
    }

    #[test]
    fn clones_pages_assets_and_js_discovered_links() {
        let origin = serve(site_fixture());
        let port = Url::parse(&origin).unwrap().port().unwrap();
        let out_root = std::env::temp_dir().join(format!("wbcloner-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out_root);
        fs::create_dir_all(&out_root).unwrap();
        let shared = Arc::new(Mutex::new(Shared::new(out_root.clone())));
        let opts = CloneOptions {
            root_url: format!("{origin}/"),
            external_assets: true,
            scan_js: true,
            max_pages: 100,
            max_assets: 200,
            concurrency: 4,
        };
        run_blocking(opts, shared.clone()).unwrap();
        let site_dir = out_root.join(format!("127.0.0.1_{port}"));
        {
            let sh = shared.lock().unwrap();
            assert_eq!(sh.status, RunStatus::Done);
            let page_paths: Vec<String> = sh.pages.iter().map(|p| p.path.clone()).collect();
            for want in ["index.html", "about/index.html", "blog/first-post/index.html"] {
                assert!(page_paths.contains(&want.to_string()), "pages: {page_paths:?}");
            }
            // JS-loaded routes, fetch() payloads, data-* assets and sitemap entries
            for want in [
                "contact/index.html",
                "pricing/index.html",
                "docs/guide.html",
                "js-nav/index.html",
                "sitemap-only/index.html",
                "data/nav.json",
                "data/extra.json",
                "img/dynamic.png",
                "img/icon.svg",
                "img/card.jpg",
                "img/logo@2x.png",
                "fonts/x.woff2",
                "css/base.css",
            ] {
                assert!(site_dir.join(want).exists(), "missing cloned file {want}");
            }
            let asset_paths: Vec<String> = sh.assets.iter().map(|a| a.path.clone()).collect();
            assert!(asset_paths.contains(&"data/extra.json".to_string()), "assets: {asset_paths:?}");
            assert!(asset_paths.contains(&"img/dynamic.png".to_string()), "assets: {asset_paths:?}");
            // 404 is recorded, not fatal
            assert!(sh.failures.iter().any(|f| f.url.ends_with("/missing-page")), "failures: {:?}", sh.failures);
        }

        // Rewriting checks
        let index = read(&site_dir, "index.html");
        assert!(index.contains("href=\"about/index.html\""), "{index}");
        assert!(index.contains("href=\"blog/first-post/index.html\""), "{index}");
        assert!(index.contains("href=\"https://external.example/other\""), "{index}");
        assert!(index.contains("href=\"css/site.css\""), "{index}");
        assert!(index.contains("src=\"img/logo.png\""), "{index}");
        assert!(index.contains("srcset=\"img/logo.png 1x, img/logo@2x.png 2x\""), "{index}");
        assert!(index.contains("url(\"img/hero.png\")"), "{index}");
        assert!(index.contains("data-bg=\"img/card.jpg\""), "{index}");
        assert!(index.contains("fetch(\"data/nav.json\")"), "{index}");
        assert!(index.contains("location.href = \"contact/index.html\""), "{index}");
        assert!(index.contains("window.__WB_ROOT=\"\";window.__WB_HOST=\""), "{index}");
        assert!(index.contains("src=\"_wb_map.js\""), "{index}");

        // `&amp;` in an attribute resolves to the downloaded asset, saved with its real extension
        let opt_name = format!("api/img/index__q{}.webp", paths::short_hash("url=%2Fimg%2Flogo.png&w=10"));
        assert!(index.contains(&format!("src=\"{opt_name}\"")), "{index}");
        assert!(site_dir.join(&opt_name).exists(), "missing {opt_name}");
        // a link whose target 404'd stays online instead of pointing at a missing local file
        assert!(!index.contains("href=\"missing-page/index.html\""), "{index}");
        assert!(index.contains(&format!("href=\"{origin}/missing-page\"")), "{index}");

        let post = read(&site_dir, "blog/first-post/index.html");
        assert!(post.contains("href=\"../../index.html\""), "{post}");
        assert!(post.contains("src=\"../../img/logo.png\""), "{post}");
        assert!(post.contains("href=\"../../about/index.html\""), "{post}");
        assert!(post.contains("href=\"../../css/site.css\""), "{post}");
        assert!(post.contains("window.__WB_ROOT=\"../../\""), "{post}");

        let css = read(&site_dir, "css/site.css");
        assert!(css.contains("@import \"base.css\""), "{css}");
        assert!(css.contains("url(\"../img/bg.png\")"), "{css}");
        assert!(css.contains("url(\"../fonts/x.woff2\")"), "{css}");

        // JS keeps its original source except for navigation calls, which are made depth-independent
        let js = read(&site_dir, "js/app.js");
        assert!(js.contains("fetch('/data/nav.json')"));
        assert!(
            js.contains("location.href = ((typeof window!==\"undefined\"&&window.__WB_ROOT)||\"\")+\"js-nav/index.html\""),
            "{js}"
        );
        let map = read(&site_dir, "_wb_map.js");
        assert!(map.contains("\"/pricing\":\"pricing/index.html\""), "{map}");
        assert!(map.contains("\"/contact\":\"contact/index.html\""), "{map}");
        assert!(map.contains("\"/data/nav.json\":\"data/nav.json\""), "{map}");
        assert!(site_dir.join("_wb_shim.js").exists());
        assert!(site_dir.join("_wb_report.json").exists());

        let _ = fs::remove_dir_all(&out_root);
    }

    #[test]
    fn scopes_crawl_to_the_start_subfolder() {
        let r = |p: &str, s: u16, ct: &'static str, b: &str| (p.to_string(), s, ct, b.to_string());
        let origin = serve(vec![
            r(
                "/HTML/demo/index.html",
                200,
                "text/html",
                r##"<!doctype html><html><head><title>Aigocy</title>
                    <link rel="stylesheet" href="assets/site.css">
                    <script src="assets/app.js"></script></head><body>
                    <a href="about.html">About</a>
                    <a href="/HTML/demo/works.html">Works</a>
                    <a href="/other/page.html">Other theme</a>
                    <a href="/blog/post/">Blog</a>
                    <link rel="shortlink" href="/?p=42">
                    <img src="assets/a.png"><img src="/shared/logo.png">
                </body></html>"##,
            ),
            r("/HTML/demo/about.html", 200, "text/html", "<!doctype html><html><head><title>About</title></head><body>about</body></html>"),
            r("/HTML/demo/works.html", 200, "text/html", "<!doctype html><html><head><title>Works</title></head><body>works</body></html>"),
            r("/HTML/demo/contact.html", 200, "text/html", "<!doctype html><html><head><title>Contact</title></head><body>contact</body></html>"),
            r("/HTML/demo/assets/site.css", 200, "text/css", "body{background:url('/shared/bg.png')}"),
            r(
                "/HTML/demo/assets/app.js",
                200,
                "application/javascript",
                r##"const routes = ["/HTML/demo/works.html", "/blog/from-js/"];
function go(){ location.href = "/HTML/demo/contact.html"; }
function elsewhere(){ location.href = "/other/from-js.html"; }
"##,
            ),
            r("/HTML/demo/assets/a.png", 200, "image/png", "PNG-a"),
            r("/shared/logo.png", 200, "image/png", "PNG-logo"),
            r("/shared/bg.png", 200, "image/png", "PNG-bg"),
            r("/other/page.html", 200, "text/html", "<!doctype html><html><body>other theme</body></html>"),
            r("/other/from-js.html", 200, "text/html", "<!doctype html><html><body>other js</body></html>"),
            r("/blog/post/", 200, "text/html", "<!doctype html><html><body>blog post</body></html>"),
            r("/blog/from-js/", 200, "text/html", "<!doctype html><html><body>blog js</body></html>"),
            r("/?p=42", 200, "text/html", "<!doctype html><html><body><a href=\"/secret/page.html\">s</a><img src=\"/secret/pic.png\"></body></html>"),
            r("/secret/page.html", 200, "text/html", "<!doctype html><html><body>secret</body></html>"),
            r("/secret/pic.png", 200, "image/png", "PNG-secret"),
        ]);
        let port = Url::parse(&origin).unwrap().port().unwrap();
        let out_root = std::env::temp_dir().join(format!("wbcloner-scope-{}", std::process::id()));
        let _ = fs::remove_dir_all(&out_root);
        fs::create_dir_all(&out_root).unwrap();
        let shared = Arc::new(Mutex::new(Shared::new(out_root.clone())));
        let opts = CloneOptions {
            root_url: format!("{origin}/HTML/demo/index.html"),
            external_assets: true,
            scan_js: true,
            max_pages: 100,
            max_assets: 200,
            concurrency: 4,
        };
        run_blocking(opts, shared.clone()).unwrap();
        let site_dir = out_root.join(format!("127.0.0.1_{port}"));
        {
            let sh = shared.lock().unwrap();
            assert_eq!(sh.status, RunStatus::Done);
            let pages: Vec<String> = sh.pages.iter().map(|p| p.path.clone()).collect();
            for want in ["HTML/demo/index.html", "HTML/demo/about.html", "HTML/demo/works.html", "HTML/demo/contact.html"] {
                assert!(pages.contains(&want.to_string()), "pages: {pages:?}");
            }
            // sibling folders and the WordPress blog on the same host are NOT crawled
            assert!(!pages.iter().any(|p| p.starts_with("other/") || p.starts_with("blog/") || p.starts_with("HTML/other")), "leaked pages: {pages:?}");
            assert!(!site_dir.join("other").exists());
            assert!(!site_dir.join("blog").exists());
            // an out-of-scope HTML response reached as an asset (rel=shortlink -> /?p=42) is saved
            // raw but never crawled: its links/assets must not be pulled in
            assert!(!pages.iter().any(|p| p.contains("secret")), "leaked pages: {pages:?}");
            assert!(!site_dir.join("secret").exists());
            // same-host assets outside the folder are still fetched
            assert!(site_dir.join("shared/logo.png").exists());
            assert!(site_dir.join("shared/bg.png").exists());
            // a root index.html forwards to the real start page in its sub-folder
            let stub = read(&site_dir, "index.html");
            assert!(stub.contains("HTML/demo/index.html"), "{stub}");
        }
        let index = read(&site_dir, "HTML/demo/index.html");
        assert!(index.contains("href=\"about.html\""), "{index}");
        assert!(index.contains("href=\"works.html\""), "{index}");
        assert!(index.contains("href=\"/other/page.html\""), "{index}");
        assert!(index.contains("href=\"/blog/post/\""), "{index}");
        assert!(index.contains("src=\"../../shared/logo.png\""), "{index}");
        assert!(index.contains("href=\"assets/site.css\""), "{index}");

        let js = read(&site_dir, "HTML/demo/assets/app.js");
        assert!(js.contains("location.href = ((typeof window!==\"undefined\"&&window.__WB_ROOT)||\"\")+\"HTML/demo/contact.html\""), "{js}");
        assert!(js.contains("location.href = \"/other/from-js.html\""), "{js}");

        let css = read(&site_dir, "HTML/demo/assets/site.css");
        assert!(css.contains("url(\"../../../shared/bg.png\")"), "{css}");

        let _ = fs::remove_dir_all(&out_root);
    }

    #[test]
    fn decodes_charsets() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFhello", "text/plain"), "hello");
        assert_eq!(decode_text("caf\u{e9}".as_bytes(), "text/html; charset=utf-8"), "caf\u{e9}");
        // windows-1252 "café"
        assert_eq!(decode_text(b"caf\xe9", "text/html; charset=windows-1252"), "caf\u{e9}");
        assert_eq!(
            decode_text(b"<meta charset=\"windows-1252\">caf\xe9", "text/html"),
            "<meta charset=\"windows-1252\">caf\u{e9}"
        );
    }

    #[test]
    fn extensionless_non_html_assets_get_a_real_extension() {
        assert_eq!(fixed_local_path("_next/image/index__qabc.html", "image/avif").as_deref(), Some("_next/image/index__qabc.avif"));
        assert_eq!(fixed_local_path("_external/x/v2/css/index__qabc.html", "text/css").as_deref(), Some("_external/x/v2/css/index__qabc.css"));
        assert_eq!(fixed_local_path("_next/image/index__qabc.html", "image/webp").as_deref(), Some("_next/image/index__qabc.webp"));
        assert_eq!(fixed_local_path("_next/image/index__qabc.html", "text/html"), None);
        assert_eq!(fixed_local_path("_next/image/index__qabc.html", "application/octet-stream"), None);
        assert_eq!(fixed_local_path("assets/logo.png", "image/png"), None);
    }

    #[test]
    fn failed_link_revert_respects_reference_boundaries() {
        let text = r#"<div data-image="projects/portraits/1.webp"><img src="../assets/img/projects/portraits/1.webp"></div><script>(globalThis.TURBOPACK||[]).push({"otherChunks":["projects/portraits/1.webp"]})</script><a href="projects/portraits/1.webp">x</a>"#;
        let (out, n) = replace_ref_html(text, "projects/portraits/1.webp", "https://h/home-5/projects/portraits/1.webp");
        assert_eq!(n, 2);
        assert!(out.contains(r#"data-image="https://h/home-5/projects/portraits/1.webp""#), "{out}");
        assert!(out.contains(r#"href="https://h/home-5/projects/portraits/1.webp""#), "{out}");
        // the longer valid path that merely ends with the same suffix stays untouched
        assert!(out.contains(r#"src="../assets/img/projects/portraits/1.webp""#), "{out}");
        // script bodies (chunk lists, inline data) are never touched
        assert!(out.contains(r#""otherChunks":["projects/portraits/1.webp"]"#), "{out}");
    }
}

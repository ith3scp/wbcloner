//! WBCloner — clone static websites (HTML/CSS/JS pages, assets and scripts) for offline use.
//! Native desktop UI built with Rune; the crawl engine lives in `cloner`.

#![forbid(unsafe_code)]
// Release builds are a pure GUI app on Windows (no console window flashing behind the window).
// Debug builds and the `--clone` CLI keep the console attached.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod cloner;
mod extract;
mod paths;
mod rewrite;
mod serve;
mod shim;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rune::tok::{self, TextStyle};
use rune::{
    App, AppSpec, Color, Cursor, Cx, Cycle, El, GridTrack, Icon, ScrollSpec, TextEdit, Titlebar, Tx, col, el, hex, icon,
    row, text, text_input,
};
use url::Url;

use cloner::{CloneOptions, ItemRow, LogLevel, LogLine, RunStatus, Shared, Snapshot};

const WINDOW_W: f32 = 1080.0;
const WINDOW_H: f32 = 860.0;
const TITLEBAR_H: f32 = 48.0;

// ---------------------------------------------------------------------------------------------
// Icons (24×24 viewBox, filled with `currentColor`)
// ---------------------------------------------------------------------------------------------

static ICON_DOWNLOAD: Icon = Icon {
    name: "wb-download",
    view: 24.0,
    body: r#"<path d="M12 3a1 1 0 0 1 1 1v9.6l3.3-3.3a1 1 0 0 1 1.4 1.4l-5 5a1 1 0 0 1-1.4 0l-5-5a1 1 0 1 1 1.4-1.4L11 13.6V4a1 1 0 0 1 1-1zM4 19a1 1 0 0 1 1-1h14a1 1 0 1 1 0 2H5a1 1 0 0 1-1-1z" fill="currentColor"/>"#,
};

static ICON_FOLDER: Icon = Icon {
    name: "wb-folder",
    view: 24.0,
    body: r#"<path d="M3 6a2 2 0 0 1 2-2h4.2c.5 0 1 .2 1.4.6L12 6h7a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6z" fill="currentColor"/>"#,
};

static ICON_GLOBE: Icon = Icon {
    name: "wb-globe",
    view: 24.0,
    body: r#"<path d="M12 2a10 10 0 1 0 0 20 10 10 0 0 0 0-20zm0 2c1.7 0 3.2 1.6 4 4H8c.8-2.4 2.3-4 4-4zM6.3 10h3.1c-.1 1.4-.1 2.6 0 4H6.3a8 8 0 0 1 0-4zm5.1 0h1.2c.1 1.4.1 2.6 0 4h-1.2a18 18 0 0 1 0-4zm4.3 0h3.1a8 8 0 0 1 0 4h-3.1c.1-1.4.1-2.6 0-4zM8 16h8c-.8 2.4-2.3 4-4 4s-3.2-1.6-4-4z" fill="currentColor"/>"#,
};

static ICON_PLAY: Icon = Icon {
    name: "wb-play",
    view: 24.0,
    body: r#"<path d="M8 5.5v13a1 1 0 0 0 1.5.86l11-6.5a1 1 0 0 0 0-1.72l-11-6.5A1 1 0 0 0 8 5.5z" fill="currentColor"/>"#,
};

static ICON_STOP: Icon = Icon {
    name: "wb-stop",
    view: 24.0,
    body: r#"<rect x="6" y="6" width="12" height="12" rx="2.5" fill="currentColor"/>"#,
};

static ICON_PAGE: Icon = Icon {
    name: "wb-page",
    view: 24.0,
    body: r#"<path d="M6 2h8l6 6v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2zm7 1.5V8a1 1 0 0 0 1 1h4.5L13 3.5z" fill="currentColor"/>"#,
};

static ICON_CHECK: Icon = Icon {
    name: "wb-check",
    view: 24.0,
    body: r#"<path d="M20 6 9 17l-5-5" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_PROMPT: Icon = Icon {
    name: "wb-prompt",
    view: 24.0,
    body: r#"<path d="M5 7l5 5-5 5M13 17h6" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_ENTER: Icon = Icon {
    name: "wb-enter",
    view: 24.0,
    body: r#"<path d="M20 5v8a4 4 0 0 1-4 4H5m0 0 4-4m-4 4 4 4" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>"#,
};

static ICON_ALERT: Icon = Icon {
    name: "wb-alert",
    view: 24.0,
    body: r#"<path fill-rule="evenodd" clip-rule="evenodd" d="M10.27 3.4a2 2 0 0 1 3.46 0l8.55 14.8A2 2 0 0 1 20.55 21H3.45a2 2 0 0 1-1.73-2.8L10.27 3.4zM12 8.4a1 1 0 0 1 1 1v4.2a1 1 0 1 1-2 0V9.4a1 1 0 0 1 1-1zm0 7.5a1.2 1.2 0 1 0 0 2.4 1.2 1.2 0 0 0 0-2.4z" fill="currentColor"/>"#,
};

static ICON_DISK: Icon = Icon {
    name: "wb-disk",
    view: 24.0,
    body: r#"<path fill-rule="evenodd" clip-rule="evenodd" d="M5 3h14a3 3 0 0 1 3 3v6H2V6a3 3 0 0 1 3-3zm2 5.5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3zM2 14h20v4a3 3 0 0 1-3 3H5a3 3 0 0 1-3-3v-4zm16 3.5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3z" fill="currentColor"/>"#,
};

static ICON_BOLT: Icon = Icon {
    name: "wb-bolt",
    view: 24.0,
    body: r#"<path d="M13.6 2.1a1 1 0 0 1 1.1 1.3L13 9h5.4a1 1 0 0 1 .8 1.6l-9.8 11a1 1 0 0 1-1.7-1l1.9-6.6H4.6a1 1 0 0 1-.8-1.6l9.2-10.1c.1-.1.3-.2.6-.2z" fill="currentColor"/>"#,
};

// ---------------------------------------------------------------------------------------------
// Palette
// ---------------------------------------------------------------------------------------------

/// Appearance chosen by the user; `None` follows the system (dark → Dark, light → Silver).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeKind {
    Dark,
    Silver,
}

/// Which section of the results panel is open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultsTab {
    Pages,
    Assets,
    Failed,
    Activity,
}

#[derive(Clone, Copy)]
struct Palette {
    dark: bool,
    silver: bool,
    t: tok::Theme,
    accent: Color,
    green: Color,
    amber: Color,
    red: Color,
    purple: Color,
    teal: Color,
    orange: Color,
    pink: Color,
    bg_top: Color,
    bg_bottom: Color,
    card: Color,
    card_border: Color,
    tile: Color,
    hair: Color,
    panel_top: Color,
    panel_bottom: Color,
    inset: Color,
    ink: Color,
    ink_muted: Color,
    /// Sheen on the hero tile: radial highlight (centre, mid stop) and specular edge line.
    spot_hi: Color,
    spot_mid: Color,
    sheen: Color,
}

fn hx(s: &str, fallback: Color) -> Color {
    hex(s).unwrap_or(fallback)
}

fn palette(kind: ThemeKind) -> Palette {
    let dark = kind == ThemeKind::Dark;
    let silver = !dark;
    let t = tok::theme(dark);
    let accent = if dark { hx("#0a84ff", t.text) } else { hx("#007aff", t.text) };
    let green = if dark { hx("#30d158", t.text) } else { hx("#1f8a3b", t.text) };
    let amber = if dark { hx("#ffd60a", t.text) } else { hx("#b25e00", t.text) };
    let red = if dark { hx("#ff453a", t.text) } else { hx("#d70015", t.text) };
    let purple = if dark { hx("#bf5af2", t.text) } else { hx("#8944ab", t.text) };
    let teal = if dark { hx("#64d2ff", t.text) } else { hx("#0071a4", t.text) };
    let orange = if dark { hx("#ff9f0a", t.text) } else { hx("#b25000", t.text) };
    let pink = if dark { hx("#ff375f", t.text) } else { hx("#c4183c", t.text) };
    // Silver: brushed-aluminium light theme — cool metallic gradient, near-white panels.
    let bg_top = if dark { hx("#1f1f22", t.bg) } else { hx("#f4f5f7", t.bg) };
    let bg_bottom = if dark { hx("#111113", t.bg) } else { hx("#c8cdd7", t.bg) };
    let card = if dark { hx("#1c1c1e", t.card) } else { hx("#ffffff", t.card) };
    let card_border = if dark { Color::WHITE.alpha(0.08) } else { Color::BLACK.alpha(0.10) };
    let tile = if dark { Color::WHITE.alpha(0.05) } else { Color::BLACK.alpha(0.045) };
    let hair = if dark { Color::WHITE.alpha(0.07) } else { Color::BLACK.alpha(0.09) };
    let panel_top = if dark { hx("#0f0f11", t.card) } else { hx("#ffffff", t.card) };
    let panel_bottom = if dark { hx("#050506", t.card) } else { hx("#dfe4eb", t.card) };
    let inset = if dark { hx("#17171a", t.bg) } else { hx("#e9ebef", t.bg) };
    let ink = if dark { hx("#f5f5f7", t.text) } else { hx("#1d1d1f", t.text) };
    let ink_muted = if dark { hx("#86868b", t.text_secondary) } else { hx("#6e6e73", t.text_secondary) };
    let (spot_hi, spot_mid, sheen) = if dark {
        (Color::WHITE.alpha(0.10), Color::WHITE.alpha(0.035), Color::WHITE.alpha(0.34))
    } else {
        (Color::WHITE.alpha(0.80), Color::WHITE.alpha(0.22), Color::WHITE.alpha(0.95))
    };
    Palette {
        dark,
        silver,
        t,
        accent,
        green,
        amber,
        red,
        purple,
        teal,
        orange,
        pink,
        bg_top,
        bg_bottom,
        card,
        card_border,
        tile,
        hair,
        panel_top,
        panel_bottom,
        inset,
        ink,
        ink_muted,
        spot_hi,
        spot_mid,
        sheen,
    }
}

// ---------------------------------------------------------------------------------------------
// State & actions
// ---------------------------------------------------------------------------------------------

struct State {
    url_input: TextEdit,
    external_assets: bool,
    scan_js: bool,
    shared: Arc<Mutex<Shared>>,
    rev: u64,
    snap: Snapshot,
    error: Option<String>,
    output_root: PathBuf,
    /// True while the pointer is over the traffic-light group (reveals the glyphs, like macOS).
    lights_hover: bool,
    /// User-picked appearance; `None` follows the system.
    theme: Option<ThemeKind>,
    /// Open section of the results panel (rail on the left).
    results_tab: ResultsTab,
}

/// Where clones are written: `WBCLONER_OUTPUT` when set, otherwise `Downloads/WBCloner` in the
/// user's home folder (falling back to `./output` when no home folder can be found).
fn default_output_root() -> PathBuf {
    if let Ok(p) = std::env::var("WBCLONER_OUTPUT") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        return home.join("Downloads").join("WBCloner");
    }
    PathBuf::from("output")
}

fn init_state() -> State {
    let output_root = default_output_root();
    let _ = std::fs::create_dir_all(&output_root);
    State {
        url_input: TextEdit::new(""),
        external_assets: true,
        scan_js: true,
        shared: Arc::new(Mutex::new(Shared::new(output_root.clone()))),
        rev: 0,
        snap: Snapshot::default(),
        error: None,
        output_root,
        lights_hover: false,
        theme: None,
        results_tab: ResultsTab::Activity,
    }
}

fn start_clone(s: &mut State) {
    if s.snap.status == RunStatus::Running {
        return;
    }
    let raw = s.url_input.text.trim().to_string();
    if raw.is_empty() {
        s.error = Some("Enter a site URL first — for example https://example.com".into());
        return;
    }
    let normalized = if raw.contains("://") { raw.clone() } else { format!("https://{raw}") };
    let url = match Url::parse(&normalized) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => u,
        Ok(_) => {
            s.error = Some("Only http:// and https:// URLs are supported".into());
            return;
        }
        Err(e) => {
            s.error = Some(format!("Invalid URL: {e}"));
            return;
        }
    };
    if url.host_str().is_none() {
        s.error = Some("The URL has no host name".into());
        return;
    }
    s.error = None;
    let opts = CloneOptions {
        root_url: url.as_str().to_string(),
        external_assets: s.external_assets,
        scan_js: s.scan_js,
        max_pages: 500,
        max_assets: 5000,
        concurrency: 8,
    };
    if let Err(e) = cloner::start(opts, s.shared.clone()) {
        s.error = Some(e);
    }
}

fn stop_clone(s: &mut State) {
    let mut sh = s.shared.lock().unwrap();
    if sh.status == RunStatus::Running && !sh.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        sh.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        sh.rev += 1;
        let w = sh.waker.clone();
        drop(sh);
        if let Some(w) = w {
            w();
        }
    }
}

fn open_folder(s: &mut State) {
    // Always reveal the site folder itself (the one holding the root index stub for sub-folder
    // start URLs), not the nested folder where the start page was saved.
    let Some(dir) = s.snap.output_dir.clone() else { return };
    if !dir.exists() {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(&dir).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
    }
}

/// Local path (relative to the site folder) of the cloned start page.
fn entry_local(snap: &Snapshot) -> Option<String> {
    let url = Url::parse(&snap.root_url).ok()?;
    let host = paths::host_key(url.host_str()?);
    Some(paths::local_path(&url, &host, false))
}

/// Serve the cloned site on 127.0.0.1 and open it in the default browser.
///
/// `file://` blocks ES modules and `crossorigin` stylesheets (opaque origin), so modern sites only
/// work over HTTP — the built-in preview server gives the clone a real origin.
fn open_preview(s: &mut State) {
    let Some(dir) = s.snap.output_dir.clone() else { return };
    let Some(entry) = entry_local(&s.snap) else { return };
    if !dir.exists() {
        return;
    }
    let Ok(url) = serve::preview_url(&dir, &entry) else { return };
    open_url(&url);
}

fn open_url(url: &str) {
    #[cfg(target_os = "windows")]
    {
        // `explorer` hands the URL to the default browser without flashing a console window.
        let _ = std::process::Command::new("explorer").arg(url).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn poll(s: &mut State, _t: f64, tx: &mut Tx) -> bool {
    let sh = s.shared.lock().unwrap();
    if sh.rev == s.rev {
        return false;
    }
    s.rev = sh.rev;
    let prev = s.snap.status;
    s.snap = sh.snapshot();
    drop(sh);
    tx.instant();
    // When a run finishes, show the result right away in the browser (served over HTTP so
    // module scripts / cross-origin assets work).
    if prev == RunStatus::Running && s.snap.status == RunStatus::Done && !s.snap.pages.is_empty() {
        open_preview(s);
    }
    true
}

// ---------------------------------------------------------------------------------------------
// Small view helpers
// ---------------------------------------------------------------------------------------------

fn t_font(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight)
}

fn t_mono(size: f32, weight: f32) -> TextStyle {
    TextStyle::new(size, weight).mono()
}

fn progress_fraction(snap: &Snapshot) -> f32 {
    let finished = snap.done + snap.pending;
    match snap.status {
        RunStatus::Idle => 0.0,
        RunStatus::Done => 1.0,
        RunStatus::Cancelled => {
            if finished == 0 {
                0.0
            } else {
                (snap.done as f32 / finished as f32).clamp(0.0, 1.0)
            }
        }
        RunStatus::Running => {
            if finished == 0 {
                0.04
            } else {
                (snap.done as f32 / finished as f32).clamp(0.04, 0.97)
            }
        }
    }
}

fn truncate_mid(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    let head: String = chars.iter().take(max / 2 - 1).collect();
    let tail: String = chars.iter().skip(chars.len() - (max / 2 - 1)).collect();
    format!("{head}…{tail}")
}

// ---------------------------------------------------------------------------------------------
// Titlebar (macOS-style traffic lights)
// ---------------------------------------------------------------------------------------------

fn traffic_light(
    key: &'static str,
    label: &'static str,
    fill: Color,
    glyph: &'static str,
    reveal_glyph: bool,
    action: fn(&mut State, &mut Tx),
) -> El {
    let mut b = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .no_window_drag()
        .size(13.0, 13.0)
        .radius(6.5)
        .fill(fill)
        .hover(Color::WHITE.alpha(0.20))
        .press(Color::BLACK.alpha(0.24))
        .cursor(Cursor::Pointer)
        .center()
        .on_press(action);
    if reveal_glyph {
        b = b.child(text(glyph).font(t_font(9.0, 800.0)).color(Color::BLACK.alpha(0.55)));
    }
    b
}

fn traffic_lights(s: &State, p: &Palette) -> El {
    let red = hx("#ff5f57", p.red);
    let yellow = hx("#febc2e", p.amber);
    let green = hx("#28c840", p.green);
    let reveal = s.lights_hover;
    row()
        .key("traffic-lights")
        .gap(8.0)
        .center_y()
        .on_hover_change(|s: &mut State, inside, _| {
            s.lights_hover = inside;
        })
        .child(traffic_light("win-close", "Close window", red, "×", reveal, |_, tx| tx.close_window()))
        .child(traffic_light("win-minimize", "Minimize window", yellow, "−", reveal, |_, tx| tx.minimize()))
        .child(traffic_light("win-zoom", "Zoom window", green, "+", reveal, |_, tx| tx.toggle_maximized()))
}

/// One appearance swatch: a 22pt radio ring holding a 12pt finish dot.
fn theme_dot(kind: ThemeKind, active: bool, p: &Palette) -> El {
    let (key, label) = match kind {
        ThemeKind::Dark => ("theme-dark", "Dark appearance"),
        ThemeKind::Silver => ("theme-silver", "Silver appearance"),
    };
    let mut dot = el()
        .size(12.0, 12.0)
        .radius(6.0)
        .border(1.0, if p.dark { Color::WHITE.alpha(0.28) } else { Color::BLACK.alpha(0.22) });
    dot = match kind {
        ThemeKind::Dark => dot.fill(hx("#2a2a2d", p.card)),
        ThemeKind::Silver => dot.fill(hx("#f2f3f6", p.card)).linear_gradient(
            std::f32::consts::PI,
            [(0.0, hx("#ffffff", p.card)), (1.0, hx("#aab1bc", p.card))],
        ),
    };
    el()
        .key(key)
        .role("radio")
        .label(label)
        .checked(active)
        .focusable(true)
        .no_window_drag()
        .size(22.0, 22.0)
        .radius(11.0)
        .center()
        .border(1.5, if active { p.ink } else { Color::TRANSPARENT })
        .hover(if p.dark { Color::WHITE.alpha(0.08) } else { Color::BLACK.alpha(0.06) })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| s.theme = Some(kind))
        .child(dot)
}

fn titlebar(s: &State, p: &Palette) -> El {
    let t = p.t;
    let snap = &s.snap;
    let current = s.theme.unwrap_or(if p.dark { ThemeKind::Dark } else { ThemeKind::Silver });
    let pct = (progress_fraction(snap) * 100.0).round() as u32;
    let (chip_label, chip_color) = match snap.status {
        RunStatus::Idle => ("Ready".to_string(), t.text_secondary),
        RunStatus::Running => (format!("Cloning {pct}%"), p.accent),
        RunStatus::Done => ("Complete".to_string(), p.green),
        RunStatus::Cancelled => ("Stopped".to_string(), p.amber),
    };
    let title = match snap.status {
        RunStatus::Running if !snap.site.is_empty() => format!("WBCloner — Cloning {}", snap.site),
        _ => "WBCloner — Static Site Cloner".to_string(),
    };
    let chip = row()
        .key("titlebar-status")
        .no_window_drag()
        .h(24.0)
        .px(10.0)
        .gap(6.0)
        .center_y()
        .radius(12.0)
        .fill(chip_color.alpha(if p.dark { 0.15 } else { 0.12 }))
        .child(el().size(6.0, 6.0).radius(3.0).fill(chip_color))
        .child(text(chip_label).font(t_font(11.5, 600.0)).color(chip_color));
    row()
        .key("titlebar")
        .w_full()
        .h(TITLEBAR_H)
        .px(18.0)
        .center_y()
        .window_drag()
        .child(row().w(190.0).center_y().child(traffic_lights(s, p)))
        .child(
            el().grow(1.0).center().child(
                text(title)
                    .key("window-title")
                    .font(t_font(13.0, 600.0))
                    .color(t.text.alpha(0.82))
                    .max_lines(1)
                    .truncate(),
            ),
        )
        .child(
            row()
                .w(190.0)
                .justify_end()
                .center_y()
                .gap(10.0)
                .child(
                    row()
                        .key("theme-switcher")
                        .no_window_drag()
                        .center_y()
                        .gap(4.0)
                        .child(theme_dot(ThemeKind::Dark, current == ThemeKind::Dark, p))
                        .child(theme_dot(ThemeKind::Silver, current == ThemeKind::Silver, p)),
                )
                .child(chip),
        )
}

// ---------------------------------------------------------------------------------------------
// Content widgets
// ---------------------------------------------------------------------------------------------

/// Monospace toggle chip in the command bar: `✓ assets` when on, muted label when off.
fn mono_toggle(
    key: &'static str,
    label: &'static str,
    a11y: &'static str,
    on: bool,
    dim: bool,
    p: &Palette,
    f: fn(&mut State),
) -> El {
    let fg = if on { p.ink } else { p.ink_muted };
    let fill = if on {
        if p.dark { Color::WHITE.alpha(0.11) } else { Color::BLACK.alpha(0.07) }
    } else {
        Color::TRANSPARENT
    };
    let edge = if on {
        if p.dark { Color::WHITE.alpha(0.14) } else { Color::BLACK.alpha(0.08) }
    } else {
        Color::TRANSPARENT
    };
    let mut chip = el()
        .key(key)
        .role("switch")
        .label(a11y)
        .checked(on)
        .focusable(true)
        .h(30.0)
        .px(10.0)
        .gap(5.0)
        .center_y()
        .radius(9.0)
        .continuous_corners()
        .fill(fill)
        .border(1.0, edge)
        .hover(if p.dark { Color::WHITE.alpha(0.06) } else { Color::BLACK.alpha(0.04) })
        .press(Color::BLACK.alpha(0.12))
        .opacity(if dim { 0.5 } else { 1.0 })
        .cursor(Cursor::Pointer)
        .on_press(f);
    if on {
        chip = chip.child(icon(&ICON_CHECK, 11.0).color(fg));
    }
    chip.child(text(label).font(t_mono(11.0, 500.0)).color(fg))
}

fn chip(label: String, color: Color, p: &Palette) -> El {
    el()
        .h(21.0)
        .px(8.0)
        .center()
        .radius(10.5)
        .fill(color.alpha(if p.dark { 0.16 } else { 0.12 }))
        .child(text(label).font(t_font(11.0, 600.0)).color(color))
}

fn empty_state(icon_def: &'static Icon, title: &'static str, hint: &'static str, p: &Palette) -> El {
    col()
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .center()
        .gap(6.0)
        .padding(10.0)
        .child(
            el()
                .size(38.0, 38.0)
                .radius(19.0)
                .fill(p.tile)
                .center()
                .child(icon(icon_def, 17.0).color(p.t.text_secondary.alpha(0.85))),
        )
        .child(text(title).font(t_font(12.5, 600.0)).color(p.t.text_secondary).max_lines(1))
        .child(
            text(hint)
                .font(t_font(11.0, 400.0))
                .color(p.t.text_secondary.alpha(0.7))
                .max_lines(2),
        )
}

fn page_row(item: &ItemRow, p: &Palette, dot: Color) -> El {
    let size = cloner::fmt_bytes(item.bytes);
    let mut info = col()
        .grow(1.0)
        .shrink()
        .gap(1.0)
        .child(
            text(item.path.clone())
                .font(t_mono(11.5, 500.0))
                .color(p.t.text)
                .max_lines(1)
                .truncate(),
        );
    let sub = if !item.title.is_empty() { item.title.clone() } else { item.note.clone() };
    let has_sub = !sub.is_empty();
    if has_sub {
        info = info.child(
            text(sub)
                .font(t_font(11.0, 400.0))
                .color(p.t.text_secondary)
                .max_lines(1)
                .truncate(),
        );
    }
    row()
        .w_full()
        .h(if has_sub { 40.0 } else { 30.0 })
        .px(8.0)
        .gap(9.0)
        .center_y()
        .radius(9.0)
        .hover_fill(p.t.hover)
        .child(el().size(7.0, 7.0).radius(3.5).fill(dot))
        .child(info)
        .child(text(size).font(t_font(11.0, 500.0)).color(p.t.text_secondary))
}

fn asset_row(item: &ItemRow, p: &Palette) -> El {
    let badge = match item.kind.as_str() {
        "css" => p.purple,
        "js" => p.orange,
        "img" => p.green,
        "font" => p.pink,
        "media" => p.teal,
        "data" => p.accent,
        _ => p.t.text_secondary,
    };
    let size = cloner::fmt_bytes(item.bytes);
    row()
        .w_full()
        .h(29.0)
        .px(8.0)
        .gap(9.0)
        .center_y()
        .radius(9.0)
        .hover_fill(p.t.hover)
        .child(
            el()
                .w(38.0)
                .h(18.0)
                .radius(6.0)
                .center()
                .fill(badge.alpha(if p.dark { 0.18 } else { 0.13 }))
                .child(text(item.kind.clone()).font(t_font(10.0, 700.0)).color(badge)),
        )
        .child(
            text(item.path.clone())
                .font(t_mono(11.5, 400.0))
                .color(p.t.text)
                .grow(1.0)
                .shrink()
                .max_lines(1)
                .truncate(),
        )
        .child(text(size).font(t_font(11.0, 500.0)).color(p.t.text_secondary))
}

fn log_color(level: LogLevel, p: &Palette) -> Color {
    match level {
        LogLevel::Ok => p.green,
        LogLevel::Err => p.red,
        LogLevel::Warn => p.amber,
        LogLevel::Info => p.t.text_secondary,
    }
}

fn log_kind_color(kind: &str, p: &Palette) -> Color {
    match kind {
        "page" => p.green,
        "css" => p.purple,
        "js" => p.orange,
        "img" => p.green,
        "font" => p.pink,
        "media" => p.teal,
        "data" => p.accent,
        "err" => p.red,
        _ => p.ink_muted,
    }
}

/// Split a log line into `(kind, name, size)` for the live timeline:
/// `"page  index.html  ·  4.7 KB"` -> `("page", "index.html", "4.7 KB")`,
/// `"✗ HTTP 404  ·  example.com/old-page"` -> `("err", "example.com/old-page", "HTTP 404")`.
/// Lines without a known prefix come back with an empty kind and their full text as the name.
fn parse_log(l: &LogLine) -> (&'static str, String, String) {
    let t = l.text.trim();
    if let Some(rest) = t.strip_prefix('✗') {
        let rest = rest.trim();
        let (left, right) = match rest.split_once('·') {
            Some((a, b)) => (a.trim(), b.trim()),
            None => (rest, ""),
        };
        return ("err", right.to_string(), left.to_string());
    }
    for k in ["page", "css", "js", "img", "font", "media", "data"] {
        if let Some(rest) = t.strip_prefix(k) {
            if rest.starts_with(' ') || rest.starts_with('\t') {
                let rest = rest.trim();
                let (name, size) = match rest.split_once('·') {
                    Some((a, b)) => (a.trim(), b.trim()),
                    None => (rest, ""),
                };
                let kk: &'static str = match k {
                    "page" => "page",
                    "css" => "css",
                    "js" => "js",
                    "img" => "img",
                    "font" => "font",
                    "media" => "media",
                    _ => "data",
                };
                return (kk, name.to_string(), size.to_string());
            }
        }
    }
    ("", t.to_string(), String::new())
}

// ---------------------------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------------------------

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let sys_dark = cx.system_dark();
    let kind = s.theme.unwrap_or(if sys_dark { ThemeKind::Dark } else { ThemeKind::Silver });
    let p = palette(kind);
    let dark = p.dark;
    let t = p.t;
    let snap = &s.snap;
    let running = snap.status == RunStatus::Running;
    let frac = progress_fraction(snap);
    let pct = (frac * 100.0).round() as u32;

    // ---- window frame: titlebar + hairline + content ----
    let sep = el().w_full().h(1.0).fill(p.hair);

    // ---- Apple-style hero tile: monochrome, centered, Spotlight-like command bar ----
    let headline = text("Clone any site. Own it offline.")
        .font(t_font(28.0, 600.0))
        .color(p.ink)
        .max_lines(1);

    let sub = text("Pages, styles, scripts and assets — saved into one folder that works offline.")
        .font(t_font(13.0, 400.0))
        .color(p.ink_muted)
        .max_lines(1)
        .truncate();

    let hero_text = col().items_center().gap(6.0).child(headline).child(sub);

    // ---- Spotlight-style command bar: globe, URL field, inline option chips, action ----
    let field = text_input(&s.url_input, t_mono(13.0, 400.0))
        .key("url")
        .label("Site URL")
        .placeholder("https://example.com", p.ink_muted.alpha(0.8))
        .color(p.ink)
        .grow(1.0)
        .fill(Color::TRANSPARENT)
        .on_edit(|s: &mut State| &mut s.url_input)
        .on_submit(|s: &mut State, _| start_clone(s));

    let (btn_label, btn_bg, btn_fg, btn_icon) = if running {
        ("Stop", hx("#ff453a", p.red), Color::WHITE, &ICON_STOP)
    } else {
        ("Clone", p.ink, if dark { hx("#0a0a0b", p.panel_bottom) } else { Color::WHITE }, &ICON_PLAY)
    };
    let hover_c = if running {
        Color::WHITE.alpha(0.14)
    } else if dark {
        Color::BLACK.alpha(0.10)
    } else {
        Color::WHITE.alpha(0.16)
    };
    let action_btn = el()
        .key("action")
        .h(40.0)
        .px(16.0)
        .gap(8.0)
        .center()
        .radius(10.0)
        .continuous_corners()
        .fill(btn_bg)
        .hover(hover_c)
        .press(Color::BLACK.alpha(0.18))
        .press_scale(0.97)
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut State| {
            if s.snap.status == RunStatus::Running {
                stop_clone(s);
            } else {
                start_clone(s);
            }
        })
        .child(icon(btn_icon, if running { 11.0 } else { 12.0 }).color(btn_fg))
        .child(text(btn_label).font(t_font(13.5, 600.0)).color(btn_fg))
        .child(if running { el() } else { icon(&ICON_ENTER, 13.0).color(btn_fg.alpha(0.42)) });

    // ---- command bar: `>_ clone │ url  ✓ assets  ✓ js-links  [Clone ⏎]` ----
    let bar_bg = if dark { hx("#0b0b0d", p.inset) } else { p.inset };
    let divider = el()
        .w(1.0)
        .h(22.0)
        .fill(if dark { Color::WHITE.alpha(0.12) } else { Color::BLACK.alpha(0.10) });
    let omnibox = row()
        .key("omnibox")
        .w_full()
        .max_w(860.0)
        .h(54.0)
        .pl(16.0)
        .pr(7.0)
        .gap(10.0)
        .center_y()
        .radius(14.0)
        .continuous_corners()
        .fill(bar_bg)
        .border(1.0, if dark { Color::WHITE.alpha(0.11) } else { Color::BLACK.alpha(0.08) })
        .shadow(0.0, 24.0, Color::BLACK.alpha(if dark { 0.55 } else { 0.10 }))
        .child(icon(&ICON_PROMPT, 15.0).color(p.ink_muted))
        .child(text("clone").font(t_mono(12.0, 400.0)).color(p.ink_muted.alpha(0.8)))
        .child(divider)
        .child(field)
        .child(mono_toggle(
            "opt-external",
            "assets",
            "External assets",
            s.external_assets,
            running,
            &p,
            |s: &mut State| {
                if s.snap.status != RunStatus::Running {
                    s.external_assets = !s.external_assets;
                }
            },
        ))
        .child(mono_toggle(
            "opt-js",
            "js-links",
            "JS-discovered links",
            s.scan_js,
            running,
            &p,
            |s: &mut State| {
                if s.snap.status != RunStatus::Running {
                    s.scan_js = !s.scan_js;
                }
            },
        ))
        .child(action_btn);

    // ---- assemble the tile: monochrome slab, top spotlight, specular edge ----
    let mut panel_col = col()
        .w_full()
        .items_center()
        .gap(10.0)
        .pt(24.0)
        .pb(22.0)
        .px(24.0)
        .child(hero_text)
        .child(omnibox);
    if let Some(err) = &s.error {
        panel_col = panel_col.child(
            row()
                .w_full()
                .max_w(860.0)
                .h(36.0)
                .px(14.0)
                .gap(8.0)
                .center_y()
                .radius(18.0)
                .fill(p.red.alpha(if dark { 0.14 } else { 0.08 }))
                .border(1.0, p.red.alpha(if dark { 0.32 } else { 0.22 }))
                .child(el().size(6.0, 6.0).radius(3.0).fill(p.red))
                .child(
                    text(err.clone())
                        .font(t_font(12.0, 500.0))
                        .color(if dark { hx("#ff6961", p.red) } else { p.red })
                        .grow(1.0)
                        .shrink()
                        .max_lines(1)
                        .truncate(),
                ),
        );
    }

    // soft monochrome spotlight from the top centre
    let spotlight = el()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .radius(26.0)
        .radial_gradient(
            [0.5, -0.35],
            720.0,
            [
                (0.0, p.spot_hi),
                (0.55, p.spot_mid),
                (1.0, p.spot_hi.alpha(0.0)),
            ],
        );
    // specular hairline along the top edge, like light catching glass
    let specular = el()
        .pin(Some(32.0), Some(0.0), Some(32.0), None)
        .h(1.0)
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [
                (0.0, p.sheen.alpha(0.0)),
                (0.5, p.sheen),
                (1.0, p.sheen.alpha(0.0)),
            ],
        );
    let hero_panel = col()
        .key("hero-panel")
        .w_full()
        .radius(26.0)
        .continuous_corners()
        .clip_rounded(26.0)
        .fill(p.panel_bottom)
        .linear_gradient(std::f32::consts::PI, [(0.0, p.panel_top), (1.0, p.panel_bottom)])
        .border(1.0, p.card_border)
        .shadow(16.0, 50.0, Color::BLACK.alpha(if dark { 0.55 } else { 0.14 }))
        .child(spotlight)
        .child(specular)
        .child(panel_col);

    // ---- status card: spotlight deck (left) + stat rows (right) ----
    let (title, subtitle) = match snap.status {
        RunStatus::Idle => (
            "Ready to clone".to_string(),
            "Paste a site URL above and press Clone".to_string(),
        ),
        RunStatus::Running => (
            format!("Cloning {}…", snap.site),
            format!("{} fetched  ·  {} queued  ·  {} in flight", snap.done, snap.pending, snap.current.len()),
        ),
        RunStatus::Done => (
            format!("Clone complete — {}", snap.site),
            format!(
                "{:.1}s  ·  {}  ·  saved to output/{}",
                snap.elapsed_ms as f64 / 1000.0,
                cloner::fmt_bytes(snap.bytes),
                snap.site
            ),
        ),
        RunStatus::Cancelled => (
            format!("Stopped — {}", snap.site),
            format!("{pct}%  ·  {} pages and {} assets saved", snap.pages.len(), snap.assets.len()),
        ),
    };
    let (status_label, status_color) = match snap.status {
        RunStatus::Idle => ("READY", p.ink_muted),
        RunStatus::Running => ("CLONING", p.accent),
        RunStatus::Done => ("COMPLETE", p.green),
        RunStatus::Cancelled => ("STOPPED", p.amber),
    };
    let (pct_text, deck_caption) = match snap.status {
        RunStatus::Idle => ("—".to_string(), "Awaiting first run".to_string()),
        RunStatus::Running => (format!("{pct}%"), "Cloning in progress".to_string()),
        RunStatus::Done => (format!("{pct}%"), "Clone finished".to_string()),
        RunStatus::Cancelled => (format!("{pct}%"), "Clone stopped".to_string()),
    };
    let pct_color = if snap.status == RunStatus::Idle { p.ink.alpha(0.34) } else { p.ink };

    // segmented progress: 20 ticks in the deck — filled ticks take the status colour with a soft
    // glow, the leading tick fills partially and pulses while running. Silver = matte aluminium.
    const SEGMENTS: usize = 20;
    let track_bg = if dark { Color::WHITE.alpha(0.08) } else { Color::BLACK.alpha(0.075) };
    let (fill_a, fill_b) = match snap.status {
        RunStatus::Running => (hx("#6fbcff", p.accent), p.accent),
        RunStatus::Done => (hx("#5fe083", p.green), p.green),
        RunStatus::Cancelled => (hx("#ffe985", p.amber), p.amber),
        RunStatus::Idle => (p.ink_muted, p.ink_muted),
    };
    let glow = if p.silver {
        Color::BLACK.alpha(0.22)
    } else if snap.status == RunStatus::Idle {
        Color::TRANSPARENT
    } else {
        fill_b.alpha(0.45)
    };
    let filled_units = frac.clamp(0.0, 1.0) * SEGMENTS as f32;
    let mut progress_track = row().key("progress").w_full().gap(3.0).items_center();
    for i in 0..SEGMENTS {
        let amt = (filled_units - i as f32).clamp(0.0, 1.0);
        let mut seg = el().grow(1.0).shrink().min_w(0.0).h(9.0).radius(3.0).fill(track_bg);
        if amt >= 0.999 {
            seg = if p.silver {
                seg.border(1.0, Color::BLACK.alpha(0.16))
                    .linear_gradient(
                        std::f32::consts::PI,
                        [(0.0, hx("#cbd2dc", p.card)), (1.0, hx("#98a2b1", p.card))],
                    )
                    .shadow(0.0, 6.0, glow)
            } else {
                seg.linear_gradient(std::f32::consts::PI, [(0.0, fill_a), (1.0, fill_b)])
                    .shadow(0.0, 8.0, glow)
            };
        } else if amt > 0.0 {
            let mut fill = el().grid_place(0, 1, 0, 1).h(9.0).radius(3.0);
            fill = if p.silver {
                fill.border(1.0, Color::BLACK.alpha(0.16)).linear_gradient(
                    std::f32::consts::PI,
                    [(0.0, hx("#cbd2dc", p.card)), (1.0, hx("#98a2b1", p.card))],
                )
            } else {
                fill.linear_gradient(std::f32::consts::PI, [(0.0, fill_a), (1.0, fill_b)])
                    .shadow(0.0, 8.0, glow)
            };
            if running {
                fill = fill.cycle(Cycle {
                    period: 1.6,
                    phase: 0.0,
                    stops: &[(0.0, 0.45), (0.5, 1.0), (1.0, 0.45)],
                    still: 1.0,
                    fps: Cycle::DISPLAY_RATE,
                });
            }
            seg = seg
                .grid_columns(&[
                    GridTrack::new(0.0, amt.max(0.0001)),
                    GridTrack::new(0.0, (1.0 - amt).max(0.0001)),
                ])
                .child(fill);
        }
        progress_track = progress_track.child(seg);
    }

    // whole card sits on the dark spotlight slab; the left deck is just a hairline-separated column
    let card_spot = el()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .radial_gradient(
            [0.42, -0.6],
            820.0,
            [
                (0.0, p.spot_hi),
                (0.55, p.spot_mid),
                (1.0, p.spot_hi.alpha(0.0)),
            ],
        );
    let card_sheen = el()
        .pin(Some(28.0), Some(0.0), Some(28.0), None)
        .h(1.0)
        .linear_gradient(
            std::f32::consts::FRAC_PI_2,
            [
                (0.0, p.sheen.alpha(0.0)),
                (0.5, p.sheen),
                (1.0, p.sheen.alpha(0.0)),
            ],
        );
    let deck = col()
        .key("status-deck")
        .w(330.0)
        .gap(0.0)
        .padding(18.0)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hair)
        .child(
            row()
                .center_y()
                .gap(6.0)
                .child(el().size(6.0, 6.0).radius(3.0).fill(status_color))
                .child(text(status_label).font(t_font(10.5, 700.0)).color(status_color)),
        )
        .child(text(pct_text).font(t_font(56.0, 600.0)).color(pct_color).max_lines(1))
        .child(text(deck_caption).font(t_font(11.5, 400.0)).color(p.ink_muted).max_lines(1))
        .child(el().grow(1.0).min_h(0.0))
        .child(progress_track);

    // right side: title, subtitle, 2×2 stat rows with icons, activity line
    let current_line = if running {
        match snap.current.last() {
            Some(u) => format!("→ fetching {}", truncate_mid(u, 96)),
            None => "→ working…".to_string(),
        }
    } else if snap.status == RunStatus::Done {
        "All references rewritten · offline shim injected (_wb_shim.js + _wb_map.js)".to_string()
    } else if snap.status == RunStatus::Cancelled {
        "Cancelled by user".to_string()
    } else {
        "Pages, assets and JS-loaded URLs are discovered automatically".to_string()
    };
    let activity_dot = if running {
        p.accent
    } else if snap.status == RunStatus::Done {
        p.green
    } else if snap.status == RunStatus::Cancelled {
        p.amber
    } else {
        t.text_secondary.alpha(0.6)
    };
    let stat_cell = |icon_def: &'static Icon, label: &'static str, value: String, value_color: Color| {
        row()
            .grow(1.0)
            .shrink()
            .min_w(0.0)
            .center_y()
            .gap(10.0)
            .py(8.0)
            .border_sides([0.0, 0.0, 1.0, 0.0], p.hair)
            .child(
                el()
                    .size(26.0, 26.0)
                    .radius(8.0)
                    .fill(p.tile)
                    .center()
                    .child(icon(icon_def, 13.0).color(p.ink_muted)),
            )
            .child(text(label).font(t_font(12.5, 500.0)).color(p.ink.alpha(0.82)))
            .child(el().grow(1.0))
            .child(text(value).font(t_font(15.0, 600.0)).color(value_color).max_lines(1))
    };
    let status_right = col()
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(0.0)
        .pt(16.0)
        .pr(18.0)
        .pb(14.0)
        .pl(18.0)
        .child(
            col()
                .w_full()
                .gap(3.0)
                .child(text(title).font(t_font(21.0, 600.0)).color(p.ink).max_lines(1).truncate())
                .child(
                    text(subtitle)
                        .font(t_font(12.5, 400.0))
                        .color(p.ink_muted)
                        .max_lines(1)
                        .truncate(),
                ),
        )
        .child(el().h(10.0))
        .child(
            row()
                .w_full()
                .gap(26.0)
                .child(stat_cell(&ICON_PAGE, "Pages", snap.pages.len().to_string(), p.ink))
                .child(stat_cell(&ICON_DOWNLOAD, "Assets", snap.assets.len().to_string(), p.ink)),
        )
        .child(
            row()
                .w_full()
                .gap(26.0)
                .child(stat_cell(
                    &ICON_ALERT,
                    "Failed",
                    snap.failures.len().to_string(),
                    if snap.failures.is_empty() { p.ink } else { p.red },
                ))
                .child(stat_cell(&ICON_DISK, "Size", cloner::fmt_bytes(snap.bytes), p.ink)),
        )
        .child(el().grow(1.0).min_h(0.0))
        .child(el().h(10.0))
        .child(
            row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(el().size(6.0, 6.0).radius(3.0).fill(activity_dot))
                .child(
                    text(current_line)
                        .font(t_mono(11.0, 400.0))
                        .color(t.text_secondary)
                        .grow(1.0)
                        .shrink()
                        .max_lines(1)
                        .truncate(),
                ),
        );

    let status_card = row()
        .key("status-card")
        .w_full()
        .items_stretch()
        .radius(18.0)
        .continuous_corners()
        .clip_rounded(18.0)
        .fill(p.panel_bottom)
        .linear_gradient(std::f32::consts::PI, [(0.0, p.panel_top), (1.0, p.panel_bottom)])
        .border(1.0, p.card_border)
        .shadow(10.0, 30.0, t.shadow_soft)
        .child(card_spot)
        .child(card_sheen)
        .child(deck)
        .child(status_right);

    // ---- results: sidebar rail (Pages / Assets / Failed / Activity) + live timeline / lists ----
    let tab = s.results_tab;
    let rail_bg = if dark { hx("#17171a", p.tile) } else { p.inset };
    let rail_item = |key: &'static str, label: &'static str, count: String, count_color: Color, item_tab: ResultsTab| {
        let active = tab == item_tab;
        let fg = if active { p.ink } else { p.ink_muted };
        el()
            .key(key)
            .role("tab")
            .label(label)
            .checked(active)
            .focusable(true)
            .w_full()
            .h(32.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(9.0)
            .fill(if active {
                if dark { Color::WHITE.alpha(0.07) } else { Color::BLACK.alpha(0.05) }
            } else {
                Color::TRANSPARENT
            })
            .hover(if dark { Color::WHITE.alpha(0.05) } else { Color::BLACK.alpha(0.04) })
            .cursor(Cursor::Pointer)
            .on_press(move |s: &mut State| s.results_tab = item_tab)
            .child(text(label).font(t_font(12.5, 600.0)).color(fg).grow(1.0).shrink().max_lines(1).truncate())
            .child(if count.is_empty() {
                el()
            } else {
                text(count).font(t_font(11.0, 700.0)).color(count_color)
            })
    };
    let files_total = snap.pages.len() + snap.assets.len() + snap.failures.len();
    let summary_text = match snap.status {
        RunStatus::Idle => "Awaiting start".to_string(),
        RunStatus::Running => format!("{:.1}s  ·  {} files", snap.elapsed_ms as f64 / 1000.0, files_total),
        _ => format!("in {:.1}s  ·  {} files", snap.elapsed_ms as f64 / 1000.0, files_total),
    };
    let rail = col()
        .key("results-rail")
        .w(168.0)
        .gap(2.0)
        .pt(12.0)
        .pb(12.0)
        .pl(10.0)
        .pr(10.0)
        .fill(rail_bg)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.hair)
        .child(rail_item("tab-pages", "Pages", snap.pages.len().to_string(), p.green, ResultsTab::Pages))
        .child(rail_item("tab-assets", "Assets", snap.assets.len().to_string(), p.accent, ResultsTab::Assets))
        .child(rail_item(
            "tab-failed",
            "Failed",
            snap.failures.len().to_string(),
            if snap.failures.is_empty() { p.ink_muted } else { p.red },
            ResultsTab::Failed,
        ))
        .child(rail_item("tab-activity", "Activity", String::new(), p.ink_muted, ResultsTab::Activity))
        .child(el().grow(1.0).min_h(0.0))
        .child(
            col()
                .w_full()
                .gap(2.0)
                .pt(10.0)
                .px(10.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], p.hair)
                .child(
                    text(cloner::fmt_bytes(snap.bytes))
                        .font(t_font(17.0, 600.0))
                        .color(p.ink)
                        .max_lines(1),
                )
                .child(text(summary_text).font(t_font(11.0, 400.0)).color(p.ink_muted).max_lines(1).truncate()),
        );

    let (main_head, main_body): (El, El) = match tab {
        ResultsTab::Pages => {
            let head = row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Pages").font(t_font(17.0, 600.0)).color(p.ink))
                .child(
                    text(format!("{} cloned  ·  {} failed", snap.pages.len(), snap.failures.len()))
                        .font(t_font(11.5, 400.0))
                        .color(p.ink_muted),
                );
            let body = if snap.pages.is_empty() && snap.failures.is_empty() {
                empty_state(
                    &ICON_PAGE,
                    if running { "Discovering pages…" } else { "No pages yet" },
                    if running { "Links are extracted as pages download" } else { "Cloned pages will appear here" },
                    &p,
                )
            } else {
                let mut list = col()
                    .key("pages-list")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .px(8.0)
                    .gap(1.0)
                    .scroll(ScrollSpec { stick_bottom: false });
                for pg in &snap.pages {
                    list = list.child(page_row(pg, &p, p.green));
                }
                for f in &snap.failures {
                    list = list.child(page_row(f, &p, p.red));
                }
                list
            };
            (head, body)
        }
        ResultsTab::Assets => {
            let head = row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Assets").font(t_font(17.0, 600.0)).color(p.ink))
                .child(
                    text(format!("{} files  ·  {}", snap.assets.len(), cloner::fmt_bytes(snap.bytes)))
                        .font(t_font(11.5, 400.0))
                        .color(p.ink_muted),
                );
            let body = if snap.assets.is_empty() {
                empty_state(
                    &ICON_DOWNLOAD,
                    if running { "Downloading assets…" } else { "No assets yet" },
                    if running { "Styles, scripts, images and fonts" } else { "Downloaded assets will appear here" },
                    &p,
                )
            } else {
                let mut list = col()
                    .key("assets-list")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .px(8.0)
                    .gap(1.0)
                    .scroll(ScrollSpec { stick_bottom: false });
                for a in snap.assets.iter().rev() {
                    list = list.child(asset_row(a, &p));
                }
                list
            };
            (head, body)
        }
        ResultsTab::Failed => {
            let n = snap.failures.len();
            let head = row()
                .w_full()
                .center_y()
                .justify_between()
                .child(text("Failed").font(t_font(17.0, 600.0)).color(p.ink))
                .child(
                    text(if n == 0 {
                        "Nothing failed".to_string()
                    } else {
                        format!("{n} request{} failed", if n == 1 { "" } else { "s" })
                    })
                    .font(t_font(11.5, 400.0))
                    .color(if n == 0 { p.ink_muted } else { p.red }),
                );
            let body = if snap.failures.is_empty() {
                empty_state(&ICON_CHECK, "No failures", "Every page and asset downloaded cleanly", &p)
            } else {
                let mut list = col()
                    .key("failed-list")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .px(8.0)
                    .gap(1.0)
                    .scroll(ScrollSpec { stick_bottom: false });
                for f in &snap.failures {
                    list = list.child(page_row(f, &p, p.red));
                }
                list
            };
            (head, body)
        }
        ResultsTab::Activity => {
            let (chip_label, chip_color) = match snap.status {
                RunStatus::Running => (format!("Cloning {pct}%"), p.accent),
                RunStatus::Done => (format!("Done in {:.1}s", snap.elapsed_ms as f64 / 1000.0), p.green),
                RunStatus::Cancelled => ("Stopped".to_string(), p.amber),
                RunStatus::Idle => ("Ready".to_string(), p.ink_muted),
            };
            let site_label = if snap.site.is_empty() {
                "output/<site>".to_string()
            } else {
                format!("output/{}", snap.site)
            };
            let head = row()
                .w_full()
                .center_y()
                .gap(8.0)
                .child(el().size(7.0, 7.0).radius(3.5).fill(activity_dot))
                .child(text("Live output").font(t_font(13.5, 650.0)).color(p.ink))
                .child(
                    text(site_label)
                        .font(t_font(11.0, 400.0))
                        .color(p.ink_muted)
                        .grow(1.0)
                        .shrink()
                        .max_lines(1)
                        .truncate(),
                )
                .child(chip(chip_label, chip_color, &p));
            let body = if snap.logs.is_empty() {
                empty_state(
                    &ICON_BOLT,
                    if running { "Waiting for output…" } else { "No output yet" },
                    "Every fetched page, asset and error shows up here",
                    &p,
                )
            } else {
                let mut list = col()
                    .key("timeline")
                    .w_full()
                    .grow(1.0)
                    .shrink()
                    .min_h(0.0)
                    .gap(1.0)
                    .scroll(ScrollSpec::stick_bottom());
                for l in &snap.logs {
                    let (kind, name, size) = parse_log(l);
                    let kc = if kind.is_empty() { log_color(l.level, &p) } else { log_kind_color(kind, &p) };
                    let time = format!("{:.1}s", l.at_ms as f32 / 1000.0);
                    let kind_el = if kind.is_empty() {
                        el().w(44.0)
                    } else {
                        text(kind.to_string())
                            .font(t_mono(10.5, 600.0))
                            .color(kc)
                            .w(44.0)
                            .max_lines(1)
                    };
                    list = list.child(
                        row()
                            .w_full()
                            .h(30.0)
                            .px(16.0)
                            .gap(10.0)
                            .center_y()
                            .child(
                                text(time)
                                    .font(t_mono(10.5, 400.0))
                                    .color(p.ink_muted.alpha(0.8))
                                    .w(34.0)
                                    .max_lines(1),
                            )
                            .child(el().size(7.0, 7.0).radius(3.5).fill(kc))
                            .child(kind_el)
                            .child(
                                text(name)
                                    .font(t_mono(11.5, 400.0))
                                    .color(p.ink)
                                    .grow(1.0)
                                    .shrink()
                                    .max_lines(1)
                                    .truncate(),
                            )
                            .child(text(size).font(t_font(11.0, 500.0)).color(p.ink_muted).max_lines(1)),
                    );
                }
                list
            };
            (head, body)
        }
    };
    let main_col = col()
        .key("results-main")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .min_h(0.0)
        .gap(8.0)
        .pt(12.0)
        .pb(6.0)
        .child(row().w_full().px(16.0).child(main_head))
        .child(main_body);

    let results_card = row()
        .key("results-card")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .items_stretch()
        .radius(16.0)
        .continuous_corners()
        .clip_rounded(16.0)
        .fill(p.card)
        .border(1.0, p.card_border)
        .shadow(8.0, 24.0, t.shadow_soft)
        .child(rail)
        .child(main_col);

    // ---- idle: one large empty panel instead of three empty result cards ----
    let not_started = snap.status == RunStatus::Idle
        && snap.pages.is_empty()
        && snap.assets.is_empty()
        && snap.failures.is_empty()
        && snap.logs.is_empty();
    let results = if not_started {
        let badge = el()
            .size(84.0, 84.0)
            .radius(42.0)
            .fill(p.tile)
            .border(1.0, p.card_border)
            .center()
            .child(icon(&ICON_GLOBE, 32.0).color(t.text_secondary.alpha(0.9)));
        col()
            .key("empty-state")
            .w_full()
            .grow(1.0)
            .shrink()
            .min_h(0.0)
            .center()
            .gap(0.0)
            .radius(18.0)
            .continuous_corners()
            .fill(p.card)
            .border(1.0, p.card_border)
            .shadow(8.0, 24.0, t.shadow_soft)
            .child(badge)
            .child(el().h(16.0))
            .child(text("Nothing cloned yet").font(t_font(17.0, 600.0)).color(p.ink).max_lines(1))
            .child(el().h(6.0))
            .child(
                text("Paste a site URL above and press Clone — pages, assets and activity will appear here.")
                    .font(t_font(12.5, 400.0))
                    .color(p.ink_muted)
                    .max_lines(2),
            )
    } else {
        results_card
    };

    // ---- footer ----
    let shown_dir = snap.output_dir.clone();
    let out_text = match &shown_dir {
        Some(d) => d.display().to_string(),
        None => s.output_root.join("<site>").display().to_string(),
    };
    let has_out = shown_dir.as_ref().map(|d| d.exists()).unwrap_or(false);
    let path_pill = row()
        .key("output-path")
        .grow(1.0)
        .shrink()
        .h(34.0)
        .px(11.0)
        .gap(8.0)
        .center_y()
        .radius(10.0)
        .fill(p.tile)
        .child(icon(&ICON_FOLDER, 14.0).color(t.text_secondary))
        .child(
            text(out_text)
                .font(t_mono(11.5, 400.0))
                .color(t.text_secondary)
                .grow(1.0)
                .shrink()
                .max_lines(1)
                .truncate(),
        );
    let mut open_btn = el()
        .key("open-folder")
        .h(34.0)
        .px(14.0)
        .gap(7.0)
        .center()
        .radius(10.0)
        .fill(p.card)
        .border(1.0, p.card_border)
        .child(icon(&ICON_FOLDER, 13.0).color(if has_out { p.accent } else { t.text_secondary }))
        .child(text("Open folder").font(t_font(12.5, 600.0)).color(if has_out { t.text } else { t.text_secondary }));
    if has_out {
        open_btn = open_btn
            .cursor(Cursor::Pointer)
            .hover_fill(t.hover)
            .press_fill(t.press)
            .shadow(2.0, 8.0, t.shadow_soft)
            .on_press(|s: &mut State| open_folder(s));
    } else {
        open_btn = open_btn.opacity(0.5);
    }
    let can_preview = has_out && snap.output_dir.is_some() && entry_local(&snap).is_some() && snap.status != RunStatus::Running;
    let mut preview_btn = el()
        .key("open-site")
        .h(34.0)
        .px(14.0)
        .gap(7.0)
        .center()
        .radius(10.0)
        .fill(p.card)
        .border(1.0, p.card_border)
        .child(icon(&ICON_GLOBE, 13.0).color(if can_preview { p.accent } else { t.text_secondary }))
        .child(text("Open site").font(t_font(12.5, 600.0)).color(if can_preview { t.text } else { t.text_secondary }));
    if can_preview {
        preview_btn = preview_btn
            .cursor(Cursor::Pointer)
            .hover_fill(t.hover)
            .press_fill(t.press)
            .shadow(2.0, 8.0, t.shadow_soft)
            .on_press(|s: &mut State| open_preview(s));
    } else {
        preview_btn = preview_btn.opacity(0.5);
    }
    let footer = row().w_full().center_y().gap(10.0).child(path_pill).child(preview_btn).child(open_btn);

    // ---- assemble ----
    let content = col()
        .key("content")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .px(22.0)
        .pt(14.0)
        .pb(16.0)
        .gap(12.0)
        .child(hero_panel)
        .child(status_card)
        .child(results)
        .child(footer);

    el()
        .key("window")
        .w_full()
        .h_full()
        .linear_gradient(std::f32::consts::PI, [(0.0, p.bg_top), (1.0, p.bg_bottom)])
        .child(col().w_full().h_full().child(titlebar(s, &p)).child(sep).child(content))
}

// ---------------------------------------------------------------------------------------------
// Demo scenes (headless snapshots: `--scene running` / `--scene done` / `--scene error` / `--scene lights`)
// ---------------------------------------------------------------------------------------------

fn demo_log(level: LogLevel, at_ms: u64, text: impl Into<String>) -> LogLine {
    LogLine { level, text: text.into(), at_ms }
}

fn demo_item(url: &str, path: &str, kind: &str, title: &str, bytes: u64) -> ItemRow {
    ItemRow {
        url: url.to_string(),
        path: path.to_string(),
        kind: kind.to_string(),
        title: title.to_string(),
        bytes,
        note: String::new(),
    }
}

fn demo_snapshot(status: RunStatus) -> Snapshot {
    let mut snap = Snapshot::default();
    snap.status = status;
    snap.site = "example.com".into();
    snap.root_url = "https://example.com/".into();
    snap.output_dir = Some(default_output_root().join("example.com"));
    let pages = [
        ("/", "index.html", "Example Domain", 4820u64),
        ("/about", "about/index.html", "About — Example", 6310),
        ("/blog/first-post/", "blog/first-post/index.html", "First post", 9120),
        ("/pricing", "pricing/index.html", "Pricing", 5440),
        ("/contact", "contact/index.html", "Contact", 3110),
        ("/docs/guide.html", "docs/guide.html", "Guide", 12840),
        ("/blog/second-post/", "blog/second-post/index.html", "Second post", 7740),
    ];
    let assets = [
        ("/css/site.css", "css/site.css", "css", 18420u64),
        ("/js/app.js", "js/app.js", "js", 32110),
        ("/js/router.js", "js/router.js", "js", 9120),
        ("/img/logo.png", "img/logo.png", "img", 22100),
        ("/img/hero.webp", "img/hero.webp", "img", 88400),
        ("/fonts/inter.woff2", "fonts/inter.woff2", "font", 48120),
        ("/data/nav.json", "data/nav.json", "data", 640),
        ("/media/demo.mp4", "media/demo.mp4", "media", 512000),
    ];
    let logs;
    if status == RunStatus::Running {
        snap.pages = pages
            .iter()
            .take(5)
            .map(|(u, p, t, b)| demo_item(&format!("https://example.com{u}"), p, "page", t, *b))
            .collect();
        snap.assets = assets
            .iter()
            .take(5)
            .map(|(u, p, k, b)| demo_item(&format!("https://example.com{u}"), p, k, "", *b))
            .collect();
        snap.current = vec!["https://example.com/js/router.js".into()];
        snap.done = 10;
        snap.pending = 14;
        snap.bytes = 231_400;
        logs = vec![
            demo_log(LogLevel::Info, 100, "Cloning https://example.com/ → output/example.com"),
            demo_log(LogLevel::Info, 200, "Sitemap listed 7 URLs"),
            demo_log(LogLevel::Ok, 300, "page  index.html  ·  4.7 KB"),
            demo_log(LogLevel::Ok, 400, "css   css/site.css  ·  18.0 KB"),
            demo_log(LogLevel::Ok, 500, "js    js/app.js  ·  31.4 KB"),
            demo_log(LogLevel::Ok, 600, "page  about/index.html  ·  6.2 KB"),
            demo_log(LogLevel::Ok, 700, "img   img/logo.png  ·  21.6 KB"),
            demo_log(LogLevel::Ok, 800, "page  pricing/index.html  ·  5.3 KB"),
            demo_log(LogLevel::Ok, 900, "data  data/nav.json  ·  640 B"),
            demo_log(LogLevel::Err, 1100, "✗ HTTP 404  ·  example.com/old-page"),
        ];
    } else {
        snap.pages = pages
            .iter()
            .map(|(u, p, t, b)| demo_item(&format!("https://example.com{u}"), p, "page", t, *b))
            .collect();
        snap.assets = assets
            .iter()
            .map(|(u, p, k, b)| demo_item(&format!("https://example.com{u}"), p, k, "", *b))
            .collect();
        snap.failures = vec![ItemRow {
            url: "https://example.com/old-page".into(),
            path: "old-page/index.html".into(),
            kind: "error".into(),
            title: String::new(),
            bytes: 0,
            note: "HTTP 404".into(),
        }];
        snap.done = 16;
        snap.pending = 0;
        snap.bytes = 772_530;
        snap.elapsed_ms = 4210;
        let mut l = vec![
            demo_log(LogLevel::Info, 100, "Cloning https://example.com/ → output/example.com"),
            demo_log(LogLevel::Info, 200, "Sitemap listed 7 URLs"),
        ];
        let mut at = 300u64;
        for (_, p, _, b) in pages.iter() {
            l.push(demo_log(LogLevel::Ok, at, format!("page  {}  ·  {}", p, cloner::fmt_bytes(*b))));
            at += 100;
        }
        for (_, p, k, b) in assets.iter() {
            l.push(demo_log(LogLevel::Ok, at, format!("{:<5} {}  ·  {}", k, p, cloner::fmt_bytes(*b))));
            at += 100;
        }
        l.push(demo_log(LogLevel::Err, 4100, "✗ HTTP 404  ·  example.com/old-page"));
        l.push(demo_log(LogLevel::Ok, 4210, "Done — 7 pages, 8 assets, 1 failed, 754.4 KB in 4.2s"));
        logs = l;
    }
    snap.logs = logs;
    snap
}

fn scene_idle(_s: &mut State) {}

fn scene_running(s: &mut State) {
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Running);
}

fn scene_done(s: &mut State) {
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Done);
}

fn scene_silver(s: &mut State) {
    s.theme = Some(ThemeKind::Silver);
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Done);
}

fn scene_pages(s: &mut State) {
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Done);
    s.results_tab = ResultsTab::Pages;
}

fn scene_assets(s: &mut State) {
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Done);
    s.results_tab = ResultsTab::Assets;
}

fn scene_failed(s: &mut State) {
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Done);
    s.results_tab = ResultsTab::Failed;
}

fn scene_error(s: &mut State) {
    s.url_input = TextEdit::new("not a url");
    s.error = Some("Invalid URL: relative URL without a base".into());
}

fn scene_lights(s: &mut State) {
    s.url_input = TextEdit::new("https://example.com");
    s.snap = demo_snapshot(RunStatus::Done);
    s.lights_hover = true;
}

// ---------------------------------------------------------------------------------------------
// CLI mode: `wbcloner --clone https://example.com [--no-external] [--no-js]`
// ---------------------------------------------------------------------------------------------

fn run_cli(args: &[String]) {
    let raw = &args[0];
    let normalized = if raw.contains("://") { raw.clone() } else { format!("https://{raw}") };
    let url = match Url::parse(&normalized) {
        Ok(u) if u.scheme() == "http" || u.scheme() == "https" => u,
        Ok(_) => {
            eprintln!("Only http:// and https:// URLs are supported");
            std::process::exit(2);
        }
        Err(e) => {
            eprintln!("Invalid URL: {e}");
            std::process::exit(2);
        }
    };
    let output_root = default_output_root();
    let _ = std::fs::create_dir_all(&output_root);
    let shared = Arc::new(Mutex::new(Shared::new(output_root)));
    let opts = CloneOptions {
        root_url: url.as_str().to_string(),
        external_assets: !args.iter().any(|a| a == "--no-external"),
        scan_js: !args.iter().any(|a| a == "--no-js"),
        max_pages: 500,
        max_assets: 5000,
        concurrency: 8,
    };
    if let Err(e) = cloner::run_blocking(opts, shared.clone()) {
        eprintln!("{e}");
        std::process::exit(1);
    }
    let snap = shared.lock().unwrap().snapshot();
    for l in &snap.logs {
        println!("{}", l.text);
    }
    if let Some(d) = &snap.output_dir {
        println!("\nSaved to {}", d.display());
    }
    println!("{} pages, {} assets, {} failed, {} bytes", snap.pages.len(), snap.assets.len(), snap.failures.len(), snap.bytes);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--clone" {
        run_cli(&args[2..]);
        return;
    }

    let mut spec = AppSpec::new("WBCloner — Static Site Cloner", (WINDOW_W, WINDOW_H), init_state, view);
    spec.min_size = Some((960.0, 740.0));
    spec.scenes = &[
        ("idle", scene_idle),
        ("running", scene_running),
        ("done", scene_done),
        ("silver", scene_silver),
        ("pages", scene_pages),
        ("assets", scene_assets),
        ("failed", scene_failed),
        ("error", scene_error),
        ("lights", scene_lights),
    ];
    spec.setup = Some(|s: &mut State, waker| {
        s.shared.lock().unwrap().waker = Some(waker);
    });
    spec.poll = Some(poll);
    // Window / taskbar / Alt+Tab icon (the .exe icon resource itself is embedded by `build.rs`).
    let _ = rune::set_app_icon(include_bytes!("../assets/icon.png").to_vec());
    App::new(spec)
        // Draw our own macOS-style titlebar with traffic lights on every platform; Rune keeps
        // the resize edges, Aero Snap and the window menu on Windows and hides its own controls.
        .titlebar(Titlebar::new(TITLEBAR_H).controls(false).own_frame(true))
        .run();
}

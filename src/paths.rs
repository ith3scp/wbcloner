//! URL helpers, deterministic URL -> local path mapping, and relative path math.

use percent_encoding::percent_decode_str;
use url::Url;

/// Normalized host key: lowercase, `www.` stripped. Used for same-site comparisons.
pub fn host_key(host: &str) -> String {
    let h = host.trim().to_ascii_lowercase();
    h.strip_prefix("www.").unwrap_or(&h).to_string()
}

pub fn is_same_host(url: &Url, root_host_key: &str) -> bool {
    url.host_str().map(|h| host_key(h) == root_host_key).unwrap_or(false)
}

/// FNV-1a 64-bit; stable across runs and platforms (unlike `DefaultHasher`).
pub fn fnv1a(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

pub fn short_hash(s: &str) -> String {
    format!("{:08x}", (fnv1a(s) & 0xffff_ffff) as u32)
}

/// Folder name for a cloned site inside `output/`: the host (without `www.`), plus a port when
/// non-default.
pub fn site_folder(url: &Url) -> String {
    let host = url.host_str().unwrap_or("site").to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    let name = match url.port() {
        Some(p) => format!("{host}_{p}"),
        None => host,
    };
    sanitize_segment(&name)
}

/// Make one path segment safe on Windows/macOS/Linux and safe inside URLs.
pub fn sanitize_segment(raw: &str) -> String {
    let decoded = percent_decode_str(raw).decode_utf8_lossy();
    let mut s: String = decoded
        .chars()
        .map(|c| {
            if c.is_control()
                || c.is_whitespace()
                || matches!(
                    c,
                    '<' | '>' | ':' | '"' | '|' | '?' | '*' | '#' | '%' | '&' | '\'' | '\\' | '/' | '`' | '^'
                )
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    while s.ends_with('.') || s.ends_with(' ') {
        s.pop();
    }
    if s.is_empty() || s == "." || s == ".." {
        s = "_".to_string();
    }
    let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        s.insert(0, '_');
    }
    if s.chars().count() > 90 {
        let h = short_hash(&s);
        let stem: String = s.chars().take(60).collect();
        s = format!("{stem}~{h}");
    }
    s
}

/// Deterministic local path (relative to the site root, `/`-separated) for a URL.
///
/// * `/` and `/dir/` and extension-less paths become `index.html` inside that directory.
/// * Query strings get a short hash suffix so `/search?q=a` and `/search?q=b` never collide.
/// * External hosts live under `_external/<host>/...`.
pub fn local_path(url: &Url, _root_host_key: &str, external: bool) -> String {
    let mut segs: Vec<String> = Vec::new();
    if external {
        segs.push("_external".to_string());
        let host = url.host_str().unwrap_or("unknown").to_ascii_lowercase();
        let host = match url.port() {
            Some(p) => format!("{host}_{p}"),
            None => host,
        };
        segs.push(sanitize_segment(&host));
    }
    let raw_segs: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    let query = url.query().filter(|q| !q.is_empty());
    let path_ends_slash = url.path().ends_with('/') || raw_segs.is_empty();
    let last_raw = raw_segs.last().copied().unwrap_or("");
    let dir_style = path_ends_slash || !last_raw.contains('.');

    let mut names: Vec<String> = raw_segs.iter().map(|s| sanitize_segment(s)).collect();
    if dir_style {
        let fname = match query {
            Some(q) => format!("index__q{}.html", short_hash(q)),
            None => "index.html".to_string(),
        };
        names.push(fname);
    } else {
        let last = names.pop().unwrap_or_else(|| "index.html".to_string());
        let last = match query {
            Some(q) => {
                let h = short_hash(q);
                match last.rfind('.') {
                    Some(i) if i > 0 => format!("{}__q{}{}", &last[..i], h, &last[i..]),
                    _ => format!("{last}__q{h}.html"),
                }
            }
            None => last,
        };
        names.push(last);
    }
    segs.extend(names);
    let mut out = segs.join("/");

    if out.len() > 150 {
        let (dir, file) = match out.rfind('/') {
            Some(i) => (out[..i].to_string(), out[i + 1..].to_string()),
            None => (String::new(), out.clone()),
        };
        let h = short_hash(&out);
        let (stem, ext) = match file.rfind('.') {
            Some(i) if i > 0 => (file[..i].to_string(), file[i..].to_string()),
            _ => (file.clone(), String::new()),
        };
        let ext = if ext.len() > 12 { String::new() } else { ext };
        let keep = 48usize;
        let stem: String = stem.chars().take(keep).collect();
        let new_file = format!("{stem}~{h}{ext}");
        out = if dir.is_empty() { new_file } else { format!("{dir}/{new_file}") };
    }
    out
}

/// Directory prefix that bounds page crawling for a start URL.
///
/// `https://host/HTML/demo/index.html` → `/HTML/demo/`, so sibling folders on the same host
/// (other demos, a WordPress blog, ...) are not pulled into the clone. Root-level start URLs give
/// `/`, meaning the whole host.
pub fn scope_prefix(root: &Url) -> String {
    let path = root.path();
    if path.is_empty() || path == "/" {
        return "/".to_string();
    }
    let last = path.rsplit('/').next().unwrap_or("");
    if last.contains('.') {
        // A file: the scope is its directory.
        match path.rfind('/') {
            Some(i) => path[..=i].to_string(),
            None => "/".to_string(),
        }
    } else if path.ends_with('/') {
        path.to_string()
    } else if path.trim_matches('/').contains('/') {
        // Multi-segment path without an extension: treat it as a folder (`/HTML/demo`).
        format!("{path}/")
    } else {
        // Single segment like `/about`: an extension-less page at the host root.
        "/".to_string()
    }
}

pub fn in_scope(path: &str, scope: &str) -> bool {
    scope == "/" || path.starts_with(scope) || path == scope.trim_end_matches('/')
}

/// Relative href from one local file to another (both relative to the site root), computed via
/// their common directory so same-folder links stay short (`about.html` instead of `../../a/about.html`).
pub fn relative_path(from_local: &str, to_local: &str) -> String {
    let from_parts: Vec<&str> = from_local.split('/').collect();
    let to_parts: Vec<&str> = to_local.split('/').collect();
    let from_dir = &from_parts[..from_parts.len().saturating_sub(1)];
    let to_dir = &to_parts[..to_parts.len().saturating_sub(1)];
    let mut common = 0usize;
    while common < from_dir.len() && common < to_dir.len() && from_dir[common] == to_dir[common] {
        common += 1;
    }
    let mut out = String::new();
    for _ in common..from_dir.len() {
        out.push_str("../");
    }
    for seg in &to_dir[common..] {
        out.push_str(seg);
        out.push('/');
    }
    out.push_str(to_parts.last().copied().unwrap_or(""));
    if out.is_empty() { "./".to_string() } else { out }
}

/// Prefix that climbs from a local file back to the site root (`""`, `"../"`, `"../../"` ...).
pub fn root_prefix(from_local: &str) -> String {
    let depth = from_local.matches('/').count();
    "../".repeat(depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn maps_pages_and_assets() {
        assert_eq!(local_path(&u("https://example.com/"), "example.com", false), "index.html");
        assert_eq!(local_path(&u("https://example.com/about"), "example.com", false), "about/index.html");
        assert_eq!(local_path(&u("https://example.com/about/"), "example.com", false), "about/index.html");
        assert_eq!(local_path(&u("https://example.com/about.html"), "example.com", false), "about.html");
        assert_eq!(local_path(&u("https://example.com/css/site.css?v=3"), "example.com", false), format!("css/site__q{}.css", short_hash("v=3")));
        assert_eq!(local_path(&u("https://example.com/search?q=a"), "example.com", false), format!("search/index__q{}.html", short_hash("q=a")));
        assert_eq!(local_path(&u("https://example.com/my%20page.html"), "example.com", false), "my_page.html");
        assert_eq!(local_path(&u("https://cdn.example.org/lib/x.js"), "example.com", true), "_external/cdn.example.org/lib/x.js");
    }

    #[test]
    fn relative_math() {
        assert_eq!(relative_path("index.html", "css/a.css"), "css/a.css");
        assert_eq!(relative_path("blog/post/index.html", "css/a.css"), "../../css/a.css");
        assert_eq!(relative_path("blog/post/index.html", "index.html"), "../../index.html");
        assert_eq!(relative_path("HTML/demo/index.html", "HTML/demo/about.html"), "about.html");
        assert_eq!(relative_path("HTML/demo/index.html", "shared/logo.png"), "../../shared/logo.png");
        assert_eq!(relative_path("assets/css/site.css", "assets/img/bg.png"), "../img/bg.png");
        assert_eq!(relative_path("assets/css/site.css", "assets/css/reset.css"), "reset.css");
        assert_eq!(root_prefix("blog/post/index.html"), "../../");
        assert_eq!(root_prefix("index.html"), "");
    }

    #[test]
    fn host_key_strips_www() {
        assert_eq!(host_key("WWW.Example.com"), "example.com");
        assert_eq!(host_key("example.com"), "example.com");
    }

    #[test]
    fn scope_prefix_limits_subfolder_demos() {
        let s = |s: &str| scope_prefix(&Url::parse(s).unwrap());
        assert_eq!(s("https://example.com/HTML/demo/index.html"), "/HTML/demo/");
        assert_eq!(s("https://example.com/HTML/demo/"), "/HTML/demo/");
        assert_eq!(s("https://example.com/HTML/demo"), "/HTML/demo/");
        assert_eq!(s("https://example.com/"), "/");
        assert_eq!(s("https://example.com"), "/");
        assert_eq!(s("https://example.com/index.html"), "/");
        assert_eq!(s("https://example.com/about"), "/");
        assert!(in_scope("/HTML/demo/about.html", "/HTML/demo/"));
        assert!(in_scope("/HTML/demo/", "/HTML/demo/"));
        assert!(in_scope("/HTML/demo", "/HTML/demo/"));
        assert!(!in_scope("/HTML/other/index.html", "/HTML/demo/"));
        assert!(!in_scope("/blog/post/", "/HTML/demo/"));
        assert!(in_scope("/anything", "/"));
    }
}

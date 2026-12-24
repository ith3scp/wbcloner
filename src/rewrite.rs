//! Rewrite HTML / CSS / inline-script references so the clone works offline from `file://`.
//!
//! Every reference that we downloaded (or will download) is turned into a path relative to the
//! file being written. External links that were not downloaded stay untouched.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::extract::{self, RefKind};
use crate::paths;
use crate::shim;

pub struct RewriteCtx<'a> {
    /// Normalized root host key (lowercase, no `www.`).
    pub root_host: &'a str,
    /// Host (with port) used by the runtime shim to strip same-site origins.
    pub host_port: &'a str,
    /// Base URL used to resolve relative references (page URL, or `<base href>`).
    pub page_url: &'a url::Url,
    /// Local path of the file being written, relative to the site root.
    pub page_local: &'a str,
    pub external_assets: bool,
    /// Directory prefix that bounds page crawling (e.g. `/HTML/demo/`); `/` means the whole host.
    pub scope: &'a str,
}

impl RewriteCtx<'_> {
    /// Map a raw reference (as written in the document) to a local relative href, if it should be
    /// rewritten. `kind` decides whether external hosts are eligible (only downloaded assets are).
    pub fn rewrite_ref(&self, raw: &str, kind: RefKind) -> Option<String> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if s.bytes().any(|b| matches!(b, b'{' | b'}' | b'$' | b'<' | b'>' | b'\\' | b'\n' | b'\r' | b'\t')) {
            return None;
        }
        if s.starts_with('#') {
            return None;
        }
        let abs = extract::resolve(self.page_url, s)?;
        let external = !paths::is_same_host(&abs, self.root_host);
        if external {
            if !(self.external_assets && kind == RefKind::Asset) {
                return None;
            }
        } else if kind != RefKind::Asset && !paths::in_scope(abs.path(), self.scope) {
            // A link (or JS target) outside the cloned folder: keep the original URL so it still
            // works online instead of pointing at a file we never downloaded.
            return None;
        }
        let local = paths::local_path(&abs, self.root_host, external);
        let rel = paths::relative_path(self.page_local, &local);
        let frag = s.split_once('#').map(|(_, f)| format!("#{f}"));
        Some(format!("{rel}{}", frag.unwrap_or_default()))
    }

    /// Map a raw reference to a path relative to the site root (no page-depth adjustment).
    /// Used for external JS files, which run on pages at any depth; the shim's `__WB_ROOT`
    /// prefix makes the path resolve correctly at runtime.
    pub fn map_root(&self, raw: &str, kind: RefKind) -> Option<String> {
        let s = raw.trim();
        if s.is_empty() || s.starts_with('#') {
            return None;
        }
        if s.bytes().any(|b| matches!(b, b'{' | b'}' | b'$' | b'<' | b'>' | b'\\' | b'\n' | b'\r' | b'\t')) {
            return None;
        }
        let abs = extract::resolve(self.page_url, s)?;
        let external = !paths::is_same_host(&abs, self.root_host);
        if external {
            if !(self.external_assets && kind == RefKind::Asset) {
                return None;
            }
        } else if kind != RefKind::Asset && !paths::in_scope(abs.path(), self.scope) {
            return None;
        }
        let local = paths::local_path(&abs, self.root_host, external);
        let frag = s.split_once('#').map(|(_, f)| format!("#{f}"));
        Some(format!("{local}{}", frag.unwrap_or_default()))
    }
}

// ---------------------------------------------------------------------------------------------
// CSS
// ---------------------------------------------------------------------------------------------

static CSS_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)'"\s]*))\s*\)"#).unwrap()
});
static CSS_IMPORT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)(@import\s+)(?:"([^"]*)"|'([^']*)')"#).unwrap());

pub fn rewrite_css(css: &str, ctx: &RewriteCtx) -> String {
    rewrite_css_with(css, ctx, '"')
}

/// `quote` is the quote character used around rewritten URLs: `"` inside stylesheets, `'` inside
/// inline `style="..."` attributes (so the two never clash).
fn rewrite_css_with(css: &str, ctx: &RewriteCtx, quote: char) -> String {
    let s = CSS_URL_RE.replace_all(css, |caps: &Captures| {
        let raw = caps
            .get(1)
            .or_else(|| caps.get(2))
            .or_else(|| caps.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        match ctx.rewrite_ref(raw, RefKind::Asset) {
            Some(new) => format!("url({quote}{new}{quote})"),
            None => caps.get(0).unwrap().as_str().to_string(),
        }
    });
    CSS_IMPORT_RE
        .replace_all(&s, |caps: &Captures| {
            let pre = caps.get(1).unwrap().as_str();
            let raw = caps.get(2).or_else(|| caps.get(3)).map(|m| m.as_str()).unwrap_or("");
            match ctx.rewrite_ref(raw, RefKind::Asset) {
                Some(new) => format!("{pre}{quote}{new}{quote}"),
                None => caps.get(0).unwrap().as_str().to_string(),
            }
        })
        .into_owned()
}

// ---------------------------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------------------------

static HTML_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)<([a-zA-Z][a-zA-Z0-9:-]*)((?:[^<>"']|"[^"]*"|'[^']*')*)>"#).unwrap()
});
static ATTR_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?s)([a-zA-Z_:][-a-zA-Z0-9_:.]*)(\s*=\s*)(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#).unwrap()
});
static REL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)\brel\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#).unwrap()
});
static TYPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)\btype\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#).unwrap()
});
static STYLE_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)(<style\b[^>]*>)(.*?)(</style\s*>)"#).unwrap());
static SCRIPT_BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)(<script\b([^>]*)>)(.*?)(</script\s*>)"#).unwrap());

fn is_csp_meta(attrs: &str) -> bool {
    let l = attrs.to_ascii_lowercase();
    l.contains("http-equiv") && l.contains("content-security-policy")
}

fn script_is_js(attrs: &str) -> bool {
    let Some(c) = TYPE_RE.captures(attrs) else { return true };
    let t = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)).map(|m| m.as_str().to_ascii_lowercase()).unwrap_or_default();
    t.is_empty()
        || t.contains("javascript")
        || t.contains("ecmascript")
        || t.contains("module")
        || t.contains("babel")
        || t.contains("jsx")
}

/// Rewrite URL literals inside inline JavaScript (and inline event handlers).
pub fn rewrite_inline_js(js: &str, ctx: &RewriteCtx) -> String {
    let strings = extract::scan_js_strings(js);
    if strings.is_empty() {
        return js.to_string();
    }
    let mut out = String::with_capacity(js.len() + 32);
    let mut last = 0usize;
    for s in strings {
        if !extract::is_url_candidate(&s.value) {
            continue;
        }
        if let Some(new) = ctx.rewrite_ref(&s.value, RefKind::Js) {
            if new != s.value {
                out.push_str(&js[last..s.start]);
                out.push_str(&new);
                last = s.end;
            }
        }
    }
    if last == 0 {
        return js.to_string();
    }
    out.push_str(&js[last..]);
    out
}

/// Runtime expression that resolves a site-root-relative path on the current page.
fn root_expr(local: &str) -> String {
    format!("((typeof window!==\"undefined\"&&window.__WB_ROOT)||\"\")+\"{local}\"")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    None,
    Nav,
    Module,
}

// These patterns run only against *code* segments (never inside strings, comments, templates or
// regex literals), and are anchored at the end of the segment; the literal that follows is then
// rewritten by span. This is what keeps minified libraries (jQuery and friends) intact.
static JS_TAIL_NAV: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[^\w$.])(?:(?:(?:window|document|top|self|parent)\s*\.\s*)*location(?:\s*\.\s*(?:href|pathname))?)\s*=\s*$"#).unwrap()
});
static JS_TAIL_CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[^\w$.])(?:(?:(?:window|document|top|self|parent)\s*\.\s*)?location\s*\.\s*(?:assign|replace))\s*\(\s*$"#).unwrap()
});
static JS_TAIL_OPEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[^\w$.])(?:(?:window|top|self|parent)\s*\.\s*open)\s*\(\s*$"#).unwrap()
});
static JS_TAIL_MODULE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:^|[^\w$.])(?:(?:import|export)\s*(?:\(\s*)?|from\s*)$"#).unwrap());

fn classify_code_tail(text: &str) -> Pending {
    let t = text.trim_end();
    if t.is_empty() {
        return Pending::None;
    }
    if JS_TAIL_NAV.is_match(t) || JS_TAIL_CALL.is_match(t) || JS_TAIL_OPEN.is_match(t) {
        return Pending::Nav;
    }
    if JS_TAIL_MODULE.is_match(t) {
        return Pending::Module;
    }
    Pending::None
}

/// Make JS-driven navigation (`location.href = "/about"`, `location.assign(...)`,
/// `window.open(...)`) and module specifiers work offline inside external scripts.
///
/// A navigation literal is replaced by a depth-independent expression `(ROOT) + "local/path"`, so
/// the same shared script works on pages at any folder depth. Comparisons such as
/// `location.pathname === "/about"` are deliberately left untouched, and nothing inside strings or
/// comments is ever modified.
pub fn rewrite_external_js(js: &str, ctx: &RewriteCtx) -> String {
    let segs = extract::js_segments(js);
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut pending = Pending::None;
    for seg in &segs {
        match seg.kind {
            extract::SegKind::Comment => continue,
            extract::SegKind::Code => {
                pending = classify_code_tail(&js[seg.start..seg.end]);
            }
            extract::SegKind::Str | extract::SegKind::Template => {
                let plain_str = seg.kind == extract::SegKind::Str && !seg.complex;
                if plain_str && pending != Pending::None {
                    let raw = &js[seg.content.0..seg.content.1];
                    match pending {
                        Pending::Nav => {
                            if let Some(local) = ctx.map_root(raw, RefKind::Page) {
                                // Replace the whole literal (quotes included) with an expression.
                                edits.push((seg.start, seg.end, root_expr(&local)));
                            }
                        }
                        Pending::Module => {
                            // Module specifiers resolve relative to the importing script's URL.
                            // `RefKind::Js` keeps external specifiers (CDN modules) untouched.
                            if let Some(mut new) = ctx.rewrite_ref(raw, RefKind::Js) {
                                // ES modules require an explicit relative or absolute specifier;
                                // a bare `file.js` would be rejected as a package name.
                                if !new.starts_with("./") && !new.starts_with("../") && !new.starts_with('/') {
                                    new.insert_str(0, "./");
                                }
                                edits.push((seg.content.0, seg.content.1, new));
                            }
                        }
                        Pending::None => {}
                    }
                }
                pending = Pending::None;
            }
        }
    }
    if edits.is_empty() {
        return js.to_string();
    }
    let mut out = String::with_capacity(js.len() + edits.len() * 24);
    let mut last = 0usize;
    for (s, e, rep) in edits {
        if s < last {
            continue;
        }
        out.push_str(&js[last..s]);
        out.push_str(&rep);
        last = e;
    }
    out.push_str(&js[last..]);
    out
}

fn rewrite_srcset_refs(val: &str, ctx: &RewriteCtx) -> Option<String> {
    if val.to_ascii_lowercase().contains("data:") {
        return None;
    }
    let mut changed = false;
    let out = extract::rewrite_srcset(val, |raw| match ctx.rewrite_ref(raw, RefKind::Asset) {
        Some(n) => {
            changed = true;
            Some(n)
        }
        None => None,
    });
    if changed { Some(out) } else { None }
}

fn split_url_tail(rest: &str) -> (&str, &str) {
    let r = rest.trim();
    let trimmed = r.trim_matches(|c| c == '"' || c == '\'');
    let raw = trimmed.trim();
    (raw, "")
}

/// Decode the HTML character references found in attribute values (`&amp;` in query strings,
/// numeric forms, a few common named entities). URLs are resolved and mapped to local paths from
/// their decoded form, matching what the extractor sees (`scraper` decodes attributes too).
pub fn html_unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < s.len() {
        if s.as_bytes()[i] == b'&' {
            if let Some(semi) = s[i..].find(';') {
                if (2..=10).contains(&semi) {
                    let ent = &s[i + 1..i + semi];
                    let rep: Option<String> = match ent {
                        "amp" | "AMP" => Some("&".to_string()),
                        "lt" | "LT" => Some("<".to_string()),
                        "gt" | "GT" => Some(">".to_string()),
                        "quot" | "QUOT" => Some("\"".to_string()),
                        "apos" => Some("'".to_string()),
                        _ => {
                            let code = ent
                                .strip_prefix("#x")
                                .or_else(|| ent.strip_prefix("#X"))
                                .and_then(|h| u32::from_str_radix(h, 16).ok())
                                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse::<u32>().ok()));
                            code.and_then(char::from_u32).map(|c| c.to_string())
                        }
                    };
                    if let Some(r) = rep {
                        out.push_str(&r);
                        i += semi + 1;
                        continue;
                    }
                }
            }
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Escape a rewritten attribute value for the quote character used around it.
fn html_escape_attr(s: &str, quote: char) -> String {
    if !s.contains('&') && !s.contains(quote) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        if ch == '&' {
            out.push_str("&amp;");
        } else if ch == quote {
            out.push_str(if quote == '"' { "&quot;" } else { "&#39;" });
        } else {
            out.push(ch);
        }
    }
    out
}

fn rewrite_attr_value(tag: &str, key: &str, rel: &str, val: &str, ctx: &RewriteCtx) -> Option<String> {
    match key {
        "href" => {
            let kind = match tag {
                "a" | "area" => RefKind::Page,
                "link" => {
                    if rel.contains("preconnect") || rel.contains("dns-prefetch") {
                        return None;
                    }
                    if rel.contains("stylesheet")
                        || rel.contains("icon")
                        || rel.contains("preload")
                        || rel.contains("modulepreload")
                        || rel.contains("manifest")
                        || rel.contains("apple-touch")
                        || rel.contains("mask-icon")
                    {
                        RefKind::Asset
                    } else if rel.contains("canonical")
                        || rel.contains("alternate")
                        || rel.contains("prev")
                        || rel.contains("next")
                    {
                        RefKind::Page
                    } else {
                        RefKind::Asset
                    }
                }
                _ => RefKind::Asset,
            };
            ctx.rewrite_ref(val, kind)
        }
        "src" | "poster" => ctx.rewrite_ref(val, RefKind::Asset),
        "srcset" | "imagesrcset" => rewrite_srcset_refs(val, ctx),
        "data" if tag == "object" => ctx.rewrite_ref(val, RefKind::Asset),
        "action" if tag == "form" => ctx.rewrite_ref(val, RefKind::Page),
        "style" => {
            let n = rewrite_css_with(val, ctx, '\'');
            if n != val { Some(n) } else { None }
        }
        "content" if tag == "meta" => {
            let lower = val.to_ascii_lowercase();
            if let Some(i) = lower.find("url=") {
                let prefix = &val[..i + 4];
                let rest = &val[i + 4..];
                let (raw, _) = split_url_tail(rest);
                let new = ctx.rewrite_ref(raw, RefKind::Page)?;
                Some(format!("{prefix}{new}"))
            } else if extract::looks_like_url_value(val) {
                ctx.rewrite_ref(val, RefKind::Page)
            } else {
                None
            }
        }
        _ if key.starts_with("data-") => {
            if key.ends_with("srcset") {
                rewrite_srcset_refs(val, ctx)
            } else if extract::looks_like_url_value(val) {
                ctx.rewrite_ref(val, RefKind::Asset)
            } else {
                None
            }
        }
        _ if key.starts_with("on") => {
            let n = rewrite_inline_js(val, ctx);
            if n != val { Some(n) } else { None }
        }
        _ => None,
    }
}

fn rewrite_tag_attrs(tag: &str, attrs: &str, ctx: &RewriteCtx) -> String {
    let rel = if tag == "link" {
        REL_RE
            .captures(attrs)
            .and_then(|c| c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)))
            .map(|m| m.as_str().to_ascii_lowercase())
            .unwrap_or_default()
    } else {
        String::new()
    };
    ATTR_RE
        .replace_all(attrs, |caps: &Captures| {
            let name = caps.get(1).unwrap().as_str();
            let key = name.to_ascii_lowercase();
            let eq = caps.get(2).unwrap().as_str();
            if key == "integrity" || key == "crossorigin" {
                return String::new();
            }
            let (raw_val, quote) = if let Some(m) = caps.get(3) {
                (m.as_str(), "\"")
            } else if let Some(m) = caps.get(4) {
                (m.as_str(), "'")
            } else {
                (caps.get(5).unwrap().as_str(), "\"")
            };
            // Attribute values arrive HTML-escaped (`?url=a&amp;w=384`); resolve the decoded form
            // so the local path matches the one assigned when the resource was downloaded.
            let decoded = html_unescape(raw_val);
            match rewrite_attr_value(tag, &key, &rel, &decoded, ctx) {
                Some(nv) if nv != decoded => {
                    let q = quote.chars().next().unwrap_or('"');
                    format!("{name}{eq}{quote}{}{quote}", html_escape_attr(&nv, q))
                }
                _ => caps.get(0).unwrap().as_str().to_string(),
            }
        })
        .into_owned()
}

/// Rewrite an HTML document and inject the offline shim.
pub fn rewrite_html(html: &str, ctx: &RewriteCtx) -> String {
    // 1. Tags: drop <base> (paths are now relative to the file itself) and CSP metas (they would
    //    block the injected inline shim), rewrite URL attributes, drop SRI attributes.
    let s = HTML_TAG.replace_all(html, |caps: &Captures| {
        let tag = caps.get(1).unwrap().as_str();
        let tag_l = tag.to_ascii_lowercase();
        let attrs = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        if tag_l == "base" {
            return String::new();
        }
        if tag_l == "meta" && is_csp_meta(attrs) {
            return String::new();
        }
        let new_attrs = rewrite_tag_attrs(&tag_l, attrs, ctx);
        format!("<{tag}{new_attrs}>")
    });

    // 2. <style> blocks.
    let s = STYLE_BLOCK.replace_all(&s, |caps: &Captures| {
        let open = caps.get(1).unwrap().as_str();
        let css = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let close = caps.get(3).unwrap().as_str();
        format!("{open}{}{close}", rewrite_css(css, ctx))
    });

    // 3. Inline <script> blocks.
    let s = SCRIPT_BLOCK.replace_all(&s, |caps: &Captures| {
        let open = caps.get(1).unwrap().as_str();
        let attrs = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let body = caps.get(3).map(|m| m.as_str()).unwrap_or("");
        let close = caps.get(4).unwrap().as_str();
        if script_is_js(attrs) {
            format!("{open}{}{close}", rewrite_inline_js(body, ctx))
        } else {
            format!("{open}{body}{close}")
        }
    });

    // 4. Offline runtime shim.
    let prefix = paths::root_prefix(ctx.page_local);
    shim::inject_shim(&s, &prefix, ctx.host_port)
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn ctx<'a>(page_url: &'a Url, local: &'a str, host: &'a str) -> RewriteCtx<'a> {
        RewriteCtx { root_host: "example.com", host_port: host, page_url, page_local: local, external_assets: true, scope: "/" }
    }

    #[test]
    fn rewrites_html_attributes_and_strips_base_sri() {
        let page = Url::parse("https://example.com/blog/post/").unwrap();
        let c = ctx(&page, "blog/post/index.html", "example.com");
        let html = r##"<!doctype html><html><head>
            <base href="/">
            <meta http-equiv="Content-Security-Policy" content="default-src 'self'">
            <link rel="stylesheet" href="/css/site.css" integrity="sha384-abc" crossorigin="anonymous">
            <script src="https://cdn.example.org/lib.js" integrity="sha384-x"></script>
            <style>.a{background:url(/img/a.png)}</style>
        </head><body>
            <a href="/about">About</a>
            <a href="https://other.com/x">Other</a>
            <a href="#top">Top</a>
            <img src="/img/logo.png" srcset="/img/logo.png 1x, /img/logo@2x.png 2x">
            <div style="background:url('/img/bg.jpg')"></div>
            <form action="/search"><input name="q"></form>
            <script>fetch("/api/data.json").then(r=>r.json()); location.href = "/contact";</script>
            <script type="application/ld+json">{"url":"/about"}</script>
        </body></html>"##;
        let out = rewrite_html(html, &c);
        assert!(!out.contains("<base"), "{out}");
        assert!(!out.contains("Content-Security-Policy"), "{out}");
        assert!(!out.contains("integrity"), "{out}");
        assert!(!out.contains("crossorigin"), "{out}");
        assert!(out.contains("href=\"../../css/site.css\""), "{out}");
        assert!(out.contains("src=\"../../_external/cdn.example.org/lib.js\""), "{out}");
        assert!(out.contains("url(\"../../img/a.png\")"), "{out}");
        assert!(out.contains("href=\"../../about/index.html\""), "{out}");
        assert!(out.contains("href=\"https://other.com/x\""), "{out}");
        assert!(out.contains("href=\"#top\""), "{out}");
        assert!(out.contains("src=\"../../img/logo.png\""), "{out}");
        assert!(out.contains("srcset=\"../../img/logo.png 1x, ../../img/logo@2x.png 2x\""), "{out}");
        assert!(out.contains("url('../../img/bg.jpg')"), "{out}");
        assert!(out.contains("action=\"../../search/index.html\""), "{out}");
        assert!(out.contains("fetch(\"../../api/data.json\")"), "{out}");
        assert!(out.contains("location.href = \"../../contact/index.html\""), "{out}");
        // JSON-LD script blocks are left untouched
        assert!(out.contains("{\"url\":\"/about\"}"), "{out}");
        // shim injected
        assert!(out.contains("window.__WB_ROOT=\"../../\";window.__WB_HOST=\"example.com\";"), "{out}");
        assert!(out.contains("src=\"../../_wb_map.js\""), "{out}");
    }

    #[test]
    fn rewrites_external_js_navigation_depth_independently() {
        let js_url = Url::parse("https://example.com/assets/app.js").unwrap();
        let c = ctx(&js_url, "assets/app.js", "example.com");
        let js = r#"
            function go(){ location.href = "/about"; }
            function go2(){ window.location = '/contact.html'; }
            function go3(){ location.assign("/blog/post/"); }
            function go4(){ window.open("/pricing", "_blank"); }
            function cmp(){ return location.pathname === "/about"; }
            function other(o){ o.location.href = "/about"; return o.location.href; }
            function ext(){ location.href = "https://other.com/x"; }
            function keep(){ fetch("/api/x.json"); }
            import { a } from "./util.js";
            const lazy = () => import("/js/lazy.js");
        "#;
        let out = rewrite_external_js(js, &c);
        let expr = |p: &str| format!("((typeof window!==\"undefined\"&&window.__WB_ROOT)||\"\")+\"{p}\"");
        assert!(out.contains(&format!("location.href = {};", expr("about/index.html"))), "{out}");
        assert!(out.contains(&format!("window.location = {}", expr("contact.html"))), "{out}");
        assert!(out.contains(&format!("location.assign({})", expr("blog/post/index.html"))), "{out}");
        assert!(out.contains(&format!("window.open({}, \"_blank\")", expr("pricing/index.html"))), "{out}");
        assert!(out.contains("from \"./util.js\""), "{out}");
        assert!(out.contains("import(\"../js/lazy.js\")"), "{out}");
        // untouched: comparisons, non-global receivers, external hosts, plain fetch strings
        assert!(out.contains(r#"location.pathname === "/about""#), "{out}");
        assert!(out.contains(r#"o.location.href = "/about""#), "{out}");
        assert!(out.contains(r#"location.href = "https://other.com/x""#), "{out}");
        assert!(out.contains(r#"fetch("/api/x.json")"#), "{out}");
    }

    #[test]
    fn js_rewriter_never_touches_strings_or_comments() {
        // Regression: jQuery contains `"No conversion from " + u + " to " + o`; a regex-only
        // rewriter matched `from " + u + "` inside the string and corrupted the bundle.
        let js_url = Url::parse("https://example.com/assets/jquery.min.js").unwrap();
        let c = ctx(&js_url, "assets/jquery.min.js", "example.com");
        let js = r#"
            error: a ? e : "No conversion from " + u + " to " + o,
            var s = 'location.href = "/about"';
            var t = "window.open('/pricing')";
            // location.href = "/contact"
            /* from "./x.js" */
            var re = /"from "x"/g;
            location.href = "/real-nav";
        "#;
        let out = rewrite_external_js(js, &c);
        assert!(out.contains(r#""No conversion from " + u + " to " + o"#), "{out}");
        assert!(out.contains(r#"var s = 'location.href = "/about"';"#), "{out}");
        assert!(out.contains(r#"var t = "window.open('/pricing')";"#), "{out}");
        assert!(out.contains(r#"// location.href = "/contact""#), "{out}");
        assert!(out.contains(r#"/* from "./x.js" */"#), "{out}");
        assert!(out.contains(r#"var re = /"from "x"/g;"#), "{out}");
        assert!(out.contains(r#"location.href = ((typeof window!=="undefined"&&window.__WB_ROOT)||"")+"real-nav/index.html";"#), "{out}");
    }

    #[test]
    fn scope_keeps_links_outside_the_cloned_folder_online() {
        let page = Url::parse("https://example.com/HTML/demo/index.html").unwrap();
        let c = RewriteCtx {
            root_host: "example.com",
            host_port: "example.com",
            page_url: &page,
            page_local: "HTML/demo/index.html",
            external_assets: true,
            scope: "/HTML/demo/",
        };
        let html = r##"<a href="/HTML/demo/about.html">in</a><a href="/blog/post/">out</a><img src="/wp-content/uploads/x.png"><a href="../../blog/post/">out2</a>"##;
        let out = rewrite_html(html, &c);
        assert!(out.contains("href=\"about.html\""), "{out}");
        assert!(out.contains("href=\"/blog/post/\""), "{out}");
        assert!(out.contains("src=\"../../wp-content/uploads/x.png\""), "{out}");
        assert!(out.contains("href=\"../../blog/post/\""), "{out}");
    }

    #[test]
    fn html_entity_encoded_urls_map_to_the_downloaded_path() {
        // Regression: `&amp;` in attributes used to hash the query differently from the URL the
        // extractor (and downloader) saw, so every rewritten link pointed at a missing file.
        let page = Url::parse("https://example.com/").unwrap();
        let c = ctx(&page, "index.html", "example.com");
        let html = r##"<html><head>
            <link rel="stylesheet" href="https://api.fontshare.com/v2/css?f%5B%5D=general-sans@1&amp;display=swap">
        </head><body>
            <img src="/_next/image?url=%2Fa.webp&amp;w=384&amp;q=75" srcset="/_next/image?url=%2Fa.webp&amp;w=384&amp;q=75 384w, /_next/image?url=%2Fa.webp&amp;w=640&amp;q=75 640w">
            <a href="/about?x=1&amp;y=2">About</a>
        </body></html>"##;
        let out = rewrite_html(html, &c);
        let q = |s: &str| paths::short_hash(s);
        let img = format!("_next/image/index__q{}.html", q("url=%2Fa.webp&w=384&q=75"));
        let img2 = format!("_next/image/index__q{}.html", q("url=%2Fa.webp&w=640&q=75"));
        let css = format!("_external/api.fontshare.com/v2/css/index__q{}.html", q("f%5B%5D=general-sans@1&display=swap"));
        let about = format!("about/index__q{}.html", q("x=1&y=2"));
        assert!(out.contains(&format!("src=\"{img}\"")), "{out}");
        assert!(out.contains(&format!("srcset=\"{img} 384w, {img2} 640w\"")), "{out}");
        assert!(out.contains(&format!("href=\"{css}\"")), "{out}");
        assert!(out.contains(&format!("href=\"{about}\"")), "{out}");
        // The encoded form must never leak into a rewritten path.
        assert!(!out.contains("amp;w=384"), "{out}");
    }

    #[test]
    fn rewrites_css_file_relative_to_css_location() {
        let css_url = Url::parse("https://example.com/assets/css/site.css").unwrap();
        let c = ctx(&css_url, "assets/css/site.css", "example.com");
        let css = "@import \"reset.css\";\nbody{background:url(../img/bg.png)}\n@font-face{src:url('/fonts/a.woff2?v=2') format('woff2')}\n.x{background:url(data:image/png;base64,AAA)}\n.y{background:url(https://cdn.example.org/i.svg)}";
        let out = rewrite_css(css, &c);
        assert!(out.contains("@import \"reset.css\""), "{out}");
        assert!(out.contains("url(\"../img/bg.png\")"), "{out}");
        assert!(out.contains(&format!("url(\"../../fonts/a__q{}.woff2\")", paths::short_hash("v=2"))), "{out}");
        assert!(out.contains("url(data:image/png;base64,AAA)"), "{out}");
        assert!(out.contains("url(\"../../_external/cdn.example.org/i.svg\")"), "{out}");
    }
}

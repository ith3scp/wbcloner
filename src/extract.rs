//! Link / asset discovery from HTML, CSS, JavaScript, JSON, sitemaps and robots.txt.

use std::sync::LazyLock;

use regex::Regex;
use scraper::{Html, Selector};
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    /// A navigable page (anchor, form target, sitemap entry, JS-discovered route).
    Page,
    /// A subresource (image, script, stylesheet, font, fetch/XHR payload...).
    Asset,
    /// A candidate discovered inside script text.
    Js,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub url: Url,
    pub kind: RefKind,
    pub context: &'static str,
}

const SKIP_SCHEMES: &[&str] = &[
    "data:",
    "mailto:",
    "javascript:",
    "tel:",
    "sms:",
    "blob:",
    "about:",
    "ftp:",
    "whatsapp:",
    "viber:",
    "tg:",
    "geo:",
    "file:",
    "chrome:",
    "edge:",
    "intent:",
    "market:",
    "itms-apps:",
];

pub fn strip_fragment(mut u: Url) -> Url {
    u.set_fragment(None);
    u
}

/// Resolve `raw` against `base`; returns only http(s) URLs, with the fragment stripped.
pub fn resolve(base: &Url, raw: &str) -> Option<Url> {
    let raw = raw.trim();
    if raw.is_empty() || raw.starts_with('#') {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    if SKIP_SCHEMES.iter().any(|s| lower.starts_with(s)) {
        return None;
    }
    let joined = base.join(raw).ok()?;
    if joined.scheme() != "http" && joined.scheme() != "https" {
        return None;
    }
    if joined.host_str().is_none() {
        return None;
    }
    Some(strip_fragment(joined))
}

/// Heuristic for attribute values that hold a URL (used for `data-*` attributes, meta content...).
pub fn looks_like_url_value(v: &str) -> bool {
    let s = v.trim();
    if s.is_empty() || s.contains(char::is_whitespace) {
        return false;
    }
    s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with('/')
        || s.starts_with("./")
        || s.starts_with("../")
        || (s.contains('/') && s.contains('.'))
}

pub fn has_asset_ext(url: &Url) -> bool {
    let last = url.path().rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((_, e)) => matches!(
            e.to_ascii_lowercase().as_str(),
            "js" | "mjs"
                | "cjs"
                | "css"
                | "json"
                | "xml"
                | "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "svg"
                | "webp"
                | "avif"
                | "ico"
                | "bmp"
                | "woff"
                | "woff2"
                | "ttf"
                | "otf"
                | "eot"
                | "mp4"
                | "webm"
                | "ogv"
                | "mp3"
                | "wav"
                | "ogg"
                | "pdf"
                | "txt"
                | "map"
                | "wasm"
                | "zip"
        ),
        None => false,
    }
}

// ---------------------------------------------------------------------------------------------
// srcset
// ---------------------------------------------------------------------------------------------

/// Extract the URLs from a `srcset` attribute (keeps data: URIs out of the comma split).
pub fn parse_srcset(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_whitespace() || b[i] == ',') {
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && !b[i].is_whitespace() && b[i] != ',' {
            i += 1;
        }
        let url: String = b[start..i].iter().collect();
        if !url.is_empty() {
            out.push(url);
        }
        while i < b.len() && b[i] != ',' {
            i += 1;
        }
    }
    out
}

/// Rewrite the URL tokens of a `srcset`, keeping descriptors and separators intact.
pub fn rewrite_srcset(s: &str, mut f: impl FnMut(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len() + 32);
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_whitespace() || b[i] == ',') {
            out.push(b[i]);
            i += 1;
        }
        if i >= b.len() {
            break;
        }
        let start = i;
        while i < b.len() && !b[i].is_whitespace() && b[i] != ',' {
            i += 1;
        }
        let raw: String = b[start..i].iter().collect();
        match f(&raw) {
            Some(new) => out.push_str(&new),
            None => out.push_str(&raw),
        }
        while i < b.len() && b[i] != ',' {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// CSS
// ---------------------------------------------------------------------------------------------

static CSS_URL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)url\(\s*(?:"([^"]*)"|'([^']*)'|([^)'"\s]*))\s*\)"#).unwrap()
});
static CSS_IMPORT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)@import\s+(?:"([^"]*)"|'([^']*)')"#).unwrap());
static CSS_SOURCE_MAP_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?m)/\*[#@]\s*sourceMappingURL=([^\s*]+)"#).unwrap());

pub fn extract_css_refs(css: &str, base: &Url) -> Vec<Found> {
    let mut out = Vec::new();
    for c in CSS_URL_RE.captures_iter(css) {
        let raw = c
            .get(1)
            .or_else(|| c.get(2))
            .or_else(|| c.get(3))
            .map(|m| m.as_str())
            .unwrap_or("");
        if let Some(u) = resolve(base, raw) {
            out.push(Found { url: u, kind: RefKind::Asset, context: "css url()" });
        }
    }
    for c in CSS_IMPORT_RE.captures_iter(css) {
        let raw = c.get(1).or_else(|| c.get(2)).map(|m| m.as_str()).unwrap_or("");
        if let Some(u) = resolve(base, raw) {
            out.push(Found { url: u, kind: RefKind::Asset, context: "css @import" });
        }
    }
    for c in CSS_SOURCE_MAP_RE.captures_iter(css) {
        if let Some(u) = resolve(base, &c[1]) {
            out.push(Found { url: u, kind: RefKind::Asset, context: "source map" });
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// JavaScript
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct JsString {
    /// Byte range of the string content (without the quotes) inside the source.
    pub start: usize,
    pub end: usize,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    Code,
    Str,
    /// Template literal containing `${}` expressions (never rewritten).
    Template,
    Comment,
}

#[derive(Clone, Debug)]
pub struct Seg {
    pub kind: SegKind,
    pub start: usize,
    pub end: usize,
    /// For `Str`: byte range of the content between the quotes.
    pub content: (usize, usize),
    /// For `Str`: true when the literal contains escape sequences.
    pub complex: bool,
}

fn push_code(segs: &mut Vec<Seg>, start: usize, end: usize) {
    if end > start {
        segs.push(Seg { kind: SegKind::Code, start, end, content: (start, end), complex: false });
    }
}

/// Whether a `/` at `i` starts a regex literal (rather than a division operator).
fn is_regex_allowed(b: &[u8], i: usize) -> bool {
    let mut j = i;
    while j > 0 && b[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 {
        return true;
    }
    let p = b[j - 1];
    if p.is_ascii_alphanumeric() || p == b'_' || p == b'$' {
        let mut k = j;
        while k > 0 && (b[k - 1].is_ascii_alphanumeric() || b[k - 1] == b'_' || b[k - 1] == b'$') {
            k -= 1;
        }
        let word = &b[k..j];
        return matches!(
            word,
            b"return" | b"typeof" | b"case" | b"in" | b"of" | b"new" | b"delete" | b"void" | b"throw" | b"else" | b"do" | b"yield" | b"await" | b"instanceof"
        );
    }
    if (p == b'+' || p == b'-') && j >= 2 && b[j - 2] == p {
        return false; // x++ / y
    }
    matches!(
        p,
        b'(' | b',' | b'=' | b':' | b'[' | b'!' | b'&' | b'|' | b'?' | b'{' | b'}' | b';' | b'+' | b'-' | b'*' | b'%' | b'^' | b'~' | b'<' | b'>'
    )
}

fn skip_quoted(b: &[u8], mut i: usize, quote: u8) -> usize {
    let n = b.len();
    while i < n {
        let d = b[i];
        if d == b'\\' {
            i += 2;
            continue;
        }
        if d == quote {
            return i + 1;
        }
        if d == b'\n' && quote != b'`' {
            return i;
        }
        i += 1;
    }
    n
}

/// Scan a template literal starting at the opening backtick; returns (index after the closing
/// backtick, contains `${}` or escapes).
fn scan_template(b: &[u8], start: usize) -> (usize, bool) {
    let n = b.len();
    let mut i = start + 1;
    let mut complex = false;
    while i < n {
        let d = b[i];
        if d == b'\\' {
            complex = true;
            i += 2;
            continue;
        }
        if d == b'`' {
            return (i + 1, complex);
        }
        if d == b'$' && i + 1 < n && b[i + 1] == b'{' {
            complex = true;
            i += 2;
            let mut depth = 1usize;
            while i < n && depth > 0 {
                match b[i] {
                    b'{' => {
                        depth += 1;
                        i += 1;
                    }
                    b'}' => {
                        depth -= 1;
                        i += 1;
                    }
                    b'\'' | b'"' => i = skip_quoted(b, i + 1, b[i]),
                    b'`' => {
                        let (j, _) = scan_template(b, i);
                        i = j;
                    }
                    b'/' if i + 1 < n && b[i + 1] == b'/' => {
                        while i < n && b[i] != b'\n' {
                            i += 1;
                        }
                    }
                    b'/' if i + 1 < n && b[i + 1] == b'*' => {
                        i += 2;
                        while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                            i += 1;
                        }
                        i = (i + 2).min(n);
                    }
                    _ => i += 1,
                }
            }
            continue;
        }
        i += 1;
    }
    (n, complex)
}

/// Minimal JS lexer: splits source into code, string, template and comment segments.
///
/// Regex literals are skipped as opaque code (heuristic), and template expressions are scanned
/// recursively. A misclassified regex/division can only make the caller miss a rewrite; it can
/// never cause an edit inside a string or a comment.
pub fn js_segments(src: &str) -> Vec<Seg> {
    let b = src.as_bytes();
    let n = b.len();
    let mut segs: Vec<Seg> = Vec::new();
    let mut code_start = 0usize;
    let mut i = 0usize;
    while i < n {
        let c = b[i];
        match c {
            b'/' if i + 1 < n && b[i + 1] == b'/' => {
                push_code(&mut segs, code_start, i);
                let s = i;
                while i < n && b[i] != b'\n' {
                    i += 1;
                }
                segs.push(Seg { kind: SegKind::Comment, start: s, end: i, content: (s, i), complex: false });
                code_start = i;
            }
            b'/' if i + 1 < n && b[i + 1] == b'*' => {
                push_code(&mut segs, code_start, i);
                let s = i;
                i += 2;
                while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
                segs.push(Seg { kind: SegKind::Comment, start: s, end: i, content: (s, i), complex: false });
                code_start = i;
            }
            b'/' if is_regex_allowed(b, i) => {
                // Regex literal: stays part of the surrounding code segment.
                i += 1;
                let mut in_class = false;
                while i < n {
                    let d = b[i];
                    if d == b'\\' {
                        i += 2;
                        continue;
                    }
                    if d == b'\n' {
                        break;
                    }
                    if d == b'[' {
                        in_class = true;
                    } else if d == b']' {
                        in_class = false;
                    } else if d == b'/' && !in_class {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                while i < n && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
            }
            b'\'' | b'"' => {
                push_code(&mut segs, code_start, i);
                let s = i;
                let quote = c;
                let cs = i + 1;
                let mut complex = false;
                i += 1;
                while i < n {
                    let d = b[i];
                    if d == b'\\' {
                        complex = true;
                        i += 2;
                        continue;
                    }
                    if d == quote || d == b'\n' {
                        break;
                    }
                    i += 1;
                }
                let ce = i.min(n);
                if i < n && b[i] == quote {
                    i += 1;
                }
                segs.push(Seg { kind: SegKind::Str, start: s, end: i, content: (cs, ce), complex });
                code_start = i;
            }
            b'`' => {
                push_code(&mut segs, code_start, i);
                let s = i;
                let (end, complex) = scan_template(b, i);
                i = end;
                let ce = if i > s + 1 && b.get(i - 1) == Some(&b'`') { i - 1 } else { i };
                segs.push(Seg {
                    kind: if complex { SegKind::Template } else { SegKind::Str },
                    start: s,
                    end: i,
                    content: (s + 1, ce),
                    complex,
                });
                code_start = i;
            }
            _ => i += 1,
        }
    }
    push_code(&mut segs, code_start, n);
    segs
}

/// Plain string literals (`'...'`, `"..."`, `` `...` `` without `${}` or escapes), skipping
/// comments and regex literals.
pub fn scan_js_strings(src: &str) -> Vec<JsString> {
    let mut out = Vec::new();
    for s in js_segments(src) {
        if s.kind == SegKind::Str && !s.complex && s.content.1 > s.content.0 {
            if let Some(val) = src.get(s.content.0..s.content.1) {
                out.push(JsString { start: s.content.0, end: s.content.1, value: val.to_string() });
            }
        }
    }
    out
}

/// Does a string literal look like a URL / path worth requesting?
pub fn is_url_candidate(v: &str) -> bool {
    if v.len() < 2 || v.len() > 400 {
        return false;
    }
    if v.contains(char::is_whitespace) {
        return false;
    }
    if !v.bytes().all(|c| {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                b'/' | b'.' | b'-' | b'_' | b'~' | b'%' | b'?' | b'&' | b'=' | b'#' | b':' | b'+' | b'@' | b'!' | b',' | b';' | b'$'
            )
    }) {
        return false;
    }
    if v.starts_with("http://") || v.starts_with("https://") {
        let rest = &v[v.find("://").unwrap() + 3..];
        return rest.len() > 3 && rest.contains('.');
    }
    if v.starts_with("//") {
        return false;
    }
    if v.starts_with('/') {
        let second = v.as_bytes().get(1).copied().unwrap_or(0);
        if !(second.is_ascii_alphanumeric() || second == b'_' || second == b'.' || second == b'~') {
            return false;
        }
        // "/.svg", "/.png": extension fragments glued on by string concatenation, not paths.
        if let Some(last) = v.rsplit('/').next() {
            if last.starts_with('.') && last.matches('.').count() == 1 {
                return false;
            }
        }
        return true;
    }
    if v.starts_with("./") || v.starts_with("../") {
        return true;
    }
    if v.starts_with('.') {
        return false; // ".svg", ".hidden" — fragments, not relative paths
    }
    // Bare file name with a known extension ("about.html", "data.json", "logo.png").
    if let Some((stem, ext)) = v.rsplit_once('.') {
        if stem.is_empty() {
            return false;
        }
        return matches!(
            ext.to_ascii_lowercase().as_str(),
            "html" | "htm" | "xhtml" | "css" | "js" | "mjs" | "json" | "xml" | "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp"
                | "avif" | "ico" | "woff" | "woff2" | "ttf" | "otf" | "mp4" | "webm" | "mp3" | "pdf" | "txt"
        ) && v.len() < 90;
    }
    false
}

/// URL-like string literals found in JavaScript / JSON source.
pub fn extract_js_candidates(js: &str) -> Vec<String> {
    let mut out = Vec::new();
    for s in scan_js_strings(js) {
        if is_url_candidate(&s.value) && !out.contains(&s.value) {
            out.push(s.value);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// HTML
// ---------------------------------------------------------------------------------------------

pub struct HtmlExtract {
    /// Document base URL (honours the first `<base href>`).
    pub base: Url,
    pub title: String,
    pub refs: Vec<Found>,
}

fn push_ref(refs: &mut Vec<Found>, base: &Url, raw: &str, kind: RefKind, context: &'static str) {
    if let Some(u) = resolve(base, raw) {
        refs.push(Found { url: u, kind, context });
    }
}

pub fn extract_html(html: &str, page_url: &Url) -> HtmlExtract {
    let doc = Html::parse_document(html);
    let all = Selector::parse("*").expect("valid selector");

    // Document base: first <base href>.
    let mut base = page_url.clone();
    for el in doc.select(&all) {
        if el.value().name() == "base" {
            if let Some(href) = el.value().attr("href") {
                if let Ok(b) = base.join(href.trim()) {
                    if (b.scheme() == "http" || b.scheme() == "https") && b.host_str().is_some() {
                        base = strip_fragment(b);
                    }
                }
            }
            break;
        }
    }

    let mut refs: Vec<Found> = Vec::new();
    let mut title = String::new();

    for el in doc.select(&all) {
        let node = el.value();
        let tag = node.name();

        if tag == "title" && title.is_empty() {
            let raw: String = el.text().collect();
            let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            title = collapsed.chars().take(120).collect();
        }
        if tag == "base" {
            continue;
        }

        for (k, v) in node.attrs() {
            let key = k.to_ascii_lowercase();
            match key.as_str() {
                "href" => {
                    if tag == "link" {
                        let rel = node.attr("rel").unwrap_or("").to_ascii_lowercase();
                        if rel.contains("preconnect") || rel.contains("dns-prefetch") {
                            continue;
                        }
                        let kind = if rel.contains("stylesheet")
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
                            || rel.contains("author")
                            || rel.contains("help")
                        {
                            RefKind::Page
                        } else {
                            RefKind::Asset
                        };
                        push_ref(&mut refs, &base, v, kind, "link[href]");
                    } else if tag == "a" || tag == "area" {
                        push_ref(&mut refs, &base, v, RefKind::Page, "a[href]");
                    } else {
                        push_ref(&mut refs, &base, v, RefKind::Asset, "href");
                    }
                }
                "src" => push_ref(&mut refs, &base, v, RefKind::Asset, "src"),
                "srcset" | "imagesrcset" => {
                    for u in parse_srcset(v) {
                        push_ref(&mut refs, &base, &u, RefKind::Asset, "srcset");
                    }
                }
                "poster" => push_ref(&mut refs, &base, v, RefKind::Asset, "poster"),
                "data" if tag == "object" => push_ref(&mut refs, &base, v, RefKind::Asset, "object[data]"),
                "action" if tag == "form" => push_ref(&mut refs, &base, v, RefKind::Page, "form[action]"),
                "content" if tag == "meta" => {
                    let prop = node
                        .attr("property")
                        .or_else(|| node.attr("name"))
                        .or_else(|| node.attr("http-equiv"))
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if prop == "refresh" {
                        let lower = v.to_ascii_lowercase();
                        if let Some(idx) = lower.find("url=") {
                            let raw = v[idx + 4..].trim().trim_matches(|c| c == '"' || c == '\'');
                            push_ref(&mut refs, &base, raw, RefKind::Page, "meta refresh");
                        }
                    } else if prop.contains("image")
                        || prop.contains("logo")
                        || prop.contains("video")
                        || prop.contains("player")
                        || prop.contains("icon")
                        || prop.contains("thumbnail")
                    {
                        push_ref(&mut refs, &base, v, RefKind::Asset, "meta content");
                    } else if prop == "og:url" || prop == "twitter:url" {
                        push_ref(&mut refs, &base, v, RefKind::Page, "meta content");
                    }
                }
                "style" => {
                    for mut f in extract_css_refs(v, &base) {
                        f.context = "style attribute";
                        refs.push(f);
                    }
                }
                _ if key.starts_with("data-") => {
                    if key.ends_with("srcset") {
                        for u in parse_srcset(v) {
                            push_ref(&mut refs, &base, &u, RefKind::Asset, "data-srcset");
                        }
                    } else if looks_like_url_value(v) {
                        push_ref(&mut refs, &base, v, RefKind::Asset, "data-*");
                    }
                }
                _ => {}
            }
        }

        if tag == "style" {
            let css: String = el.text().collect();
            for mut f in extract_css_refs(&css, &base) {
                f.context = "style block";
                refs.push(f);
            }
        } else if tag == "script" && node.attr("src").is_none() {
            let js: String = el.text().collect();
            for raw in extract_js_candidates(&js) {
                push_ref(&mut refs, &base, &raw, RefKind::Js, "inline script");
            }
        }
    }

    HtmlExtract { base, title, refs }
}

// ---------------------------------------------------------------------------------------------
// sitemap.xml / robots.txt
// ---------------------------------------------------------------------------------------------

static LOC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<loc>\s*([^<\s]+)\s*</loc>").unwrap());

pub fn extract_sitemap(xml: &str) -> Vec<String> {
    let mut out = Vec::new();
    for c in LOC_RE.captures_iter(xml) {
        let raw = c[1].replace("&amp;", "&").replace("&#38;", "&");
        if raw.starts_with("http://") || raw.starts_with("https://") {
            out.push(raw);
        }
    }
    out
}

pub fn extract_robots_sitemaps(txt: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in txt.lines() {
        let l = line.trim();
        let lower = l.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("sitemap:") {
            let raw = l[l.len() - rest.len()..].trim();
            if raw.starts_with("http://") || raw.starts_with("https://") {
                out.push(raw.to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn html_extract_finds_everything() {
        let html = r##"<!doctype html><html><head>
            <base href="https://example.com/app/">
            <title>  My   Page </title>
            <link rel="stylesheet" href="css/site.css">
            <link rel="preconnect" href="https://fonts.gstatic.com">
            <link rel="icon" href="/favicon.ico">
            <style>.hero{background:url('../img/hero.jpg')} @import "extra.css";</style>
            <script>window.__ROUTES=["/about","/pricing"];fetch("/api/data.json");</script>
        </head><body>
            <a href="/">Home</a>
            <a href="https://other.com/page">External</a>
            <a href="#top">Top</a>
            <a href="mailto:a@b.c">Mail</a>
            <img src="/img/logo.png" srcset="/img/logo@2x.png 2x, /img/logo@3x.png 3x">
            <div style="background-image:url('/img/bg.webp')"></div>
            <div data-bg="/img/card.jpg"></div>
            <video poster="/img/poster.jpg"><source src="/media/clip.mp4"></video>
            <form action="/search"></form>
            <meta property="og:image" content="https://example.com/img/og.png">
            <script src="/js/app.js"></script>
        </body></html>"##;
        let ex = extract_html(html, &u("https://example.com/"));
        assert_eq!(ex.base.as_str(), "https://example.com/app/");
        assert_eq!(ex.title, "My Page");
        let urls: Vec<String> = ex.refs.iter().map(|f| f.url.as_str().to_string()).collect();
        for want in [
            "https://example.com/app/css/site.css",
            "https://example.com/favicon.ico",
            "https://example.com/img/hero.jpg",
            "https://example.com/app/extra.css",
            "https://example.com/about",
            "https://example.com/pricing",
            "https://example.com/api/data.json",
            "https://example.com/img/logo.png",
            "https://example.com/img/logo@2x.png",
            "https://example.com/img/logo@3x.png",
            "https://example.com/img/bg.webp",
            "https://example.com/img/card.jpg",
            "https://example.com/img/poster.jpg",
            "https://example.com/media/clip.mp4",
            "https://example.com/search",
            "https://example.com/img/og.png",
            "https://example.com/js/app.js",
        ] {
            assert!(urls.contains(&want.to_string()), "missing {want} in {urls:?}");
        }
        assert!(!urls.iter().any(|x| x.contains("fonts.gstatic")), "preconnect must be skipped");
        let external = ex.refs.iter().find(|f| f.url.as_str() == "https://other.com/page").expect("external anchor extracted");
        assert_eq!(external.kind, RefKind::Page, "external anchor is a page link, never downloaded as an asset");
        let asset = ex.refs.iter().find(|f| f.url.as_str() == "https://example.com/js/app.js").unwrap();
        assert_eq!(asset.kind, RefKind::Asset);
    }

    #[test]
    fn js_scanner_finds_route_strings() {
        let js = r#"
            // fetch("/commented/out.js")
            /* import("/block/comment.js") */
            const routes = ["/", "/about", "/blog/post-1", "/assets/logo.png"];
            const api = `/api/${id}`;
            const re = /foo/g;
            const tpl = `<img src="/img/inner.png">`;
            function go(){ location.href = "/contact.html"; fetch('./data.json'); }
            const ext = "https://cdn.example.org/lib.js";
        "#;
        let c = extract_js_candidates(js);
        assert!(c.contains(&"/about".to_string()));
        assert!(c.contains(&"/blog/post-1".to_string()));
        assert!(c.contains(&"/assets/logo.png".to_string()));
        assert!(c.contains(&"/contact.html".to_string()));
        assert!(c.contains(&"./data.json".to_string()));
        assert!(c.contains(&"https://cdn.example.org/lib.js".to_string()));
        assert!(!c.iter().any(|x| x.contains("commented") || x.contains("block/comment")));
        assert!(!c.contains(&"/".to_string()));
        assert!(!c.iter().any(|x| x.contains("${")));
    }

    #[test]
    fn srcset_parses_and_rewrites() {
        let s = "/a.png 1x, /b.png 2x,/c.png 3x";
        assert_eq!(parse_srcset(s), vec!["/a.png", "/b.png", "/c.png"]);
        let out = rewrite_srcset(s, |u| Some(format!("local{u}")));
        assert_eq!(out, "local/a.png 1x, local/b.png 2x,local/c.png 3x");
    }

    #[test]
    fn sitemap_and_robots() {
        let xml = "<urlset><url><loc>https://example.com/a</loc></url><url><loc>https://example.com/b?x=1&amp;y=2</loc></url></urlset>";
        assert_eq!(extract_sitemap(xml), vec!["https://example.com/a", "https://example.com/b?x=1&y=2"]);
        let robots = "User-agent: *\nSitemap: https://example.com/sitemap.xml\n";
        assert_eq!(extract_robots_sitemaps(robots), vec!["https://example.com/sitemap.xml"]);
    }
}

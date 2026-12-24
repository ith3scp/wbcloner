//! Tiny static HTTP server for previewing a cloned site in the browser.
//!
//! Modern sites (ES modules, `crossorigin` stylesheets/scripts, `fetch()` of absolute paths)
//! cannot run from `file://` because browsers treat every `file://` document as an opaque origin
//! and block those requests. Serving the clone from `http://127.0.0.1:<port>/` makes it behave
//! exactly like the original host.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

#[derive(Clone)]
struct Target {
    root: PathBuf,
    /// Local path (relative to `root`) of the cloned start page.
    entry: String,
}

static TARGET: OnceLock<Arc<Mutex<Option<Target>>>> = OnceLock::new();
static PORT: OnceLock<u16> = OnceLock::new();

/// Point the preview server at `root` and return the URL of the cloned start page.
///
/// The listener is created on first use and kept for the lifetime of the process; later calls
/// only switch the served folder.
pub fn preview_url(root: &Path, entry: &str) -> std::io::Result<String> {
    let cell = TARGET.get_or_init(|| Arc::new(Mutex::new(None)));
    let entry = entry.trim_start_matches('/').to_string();
    *cell.lock().unwrap() = Some(Target { root: root.to_path_buf(), entry: entry.clone() });
    let port = match PORT.get() {
        Some(p) => *p,
        None => {
            let listener = TcpListener::bind(("127.0.0.1", 0))?;
            let port = listener.local_addr()?.port();
            let _ = PORT.set(port);
            let cell = cell.clone();
            thread::spawn(move || {
                for stream in listener.incoming().flatten() {
                    let cell = cell.clone();
                    thread::spawn(move || {
                        let _ = handle(stream, cell);
                    });
                }
            });
            port
        }
    };
    if entry.is_empty() || entry == "index.html" {
        Ok(format!("http://127.0.0.1:{port}/"))
    } else {
        Ok(format!("http://127.0.0.1:{port}/{entry}"))
    }
}

fn handle(mut stream: TcpStream, cell: Arc<Mutex<Option<Target>>>) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let mut buf = [0u8; 8192];
    let n = stream.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }
    let req = String::from_utf8_lossy(&buf[..n]);
    let first = req.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");
    let head = method == "HEAD";
    if method != "GET" && !head {
        return respond(&mut stream, 405, "text/plain; charset=utf-8", b"Method Not Allowed", head);
    }
    let Some(t) = cell.lock().unwrap().clone() else {
        return respond(&mut stream, 404, "text/plain; charset=utf-8", b"Not Found", head);
    };

    let path = raw_target.split(['?', '#']).next().unwrap_or("/");
    let decoded = percent_decode(path);
    let mut rel = String::new();
    for seg in decoded.split('/') {
        match seg {
            "" | "." => continue,
            ".." => return respond(&mut stream, 400, "text/plain; charset=utf-8", b"Bad Request", head),
            s => {
                if !rel.is_empty() {
                    rel.push('/');
                }
                rel.push_str(s);
            }
        }
    }
    let mut file = if rel.is_empty() {
        t.root.join(&t.entry)
    } else {
        t.root.join(&rel)
    };
    if file.is_dir() {
        file = file.join("index.html");
    }
    let Ok(bytes) = fs::read(&file) else {
        return respond(&mut stream, 404, "text/plain; charset=utf-8", b"Not Found", head);
    };
    let mime = mime_for(&file);
    respond(&mut stream, 200, mime, &bytes, head)
}

fn respond(stream: &mut TcpStream, status: u16, mime: &str, body: &[u8], head: bool) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Error",
    };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    if !head {
        stream.write_all(body)?;
    }
    let _ = stream.flush();
    Ok(())
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn mime_for(path: &Path) -> &'static str {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "webmanifest" => "application/manifest+json; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "bmp" => "image/bmp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "eot" => "application/vnd.ms-fontobject",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "wasm" => "application/wasm",
        "pdf" => "application/pdf",
        "vtt" => "text/vtt; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("/a%20b/c%2Fd.css"), "/a b/c/d.css");
        assert_eq!(percent_decode("/plain"), "/plain");
    }

    #[test]
    fn maps_mime_types() {
        assert_eq!(mime_for(Path::new("x.js")), "text/javascript; charset=utf-8");
        assert_eq!(mime_for(Path::new("x.avif")), "image/avif");
        assert_eq!(mime_for(Path::new("noext")), "application/octet-stream");
    }

    fn http_get(port: u16, path: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    #[test]
    fn serves_entry_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("wbcloner-serve-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/index.html"), "<h1>hi</h1>").unwrap();
        fs::write(dir.join("a.css"), "body{}").unwrap();
        let url = preview_url(&dir, "sub/index.html").unwrap();
        assert!(url.contains("/sub/index.html"), "{url}");
        let port: u16 = url.trim_start_matches("http://127.0.0.1:").split('/').next().unwrap().parse().unwrap();

        let root = http_get(port, "/");
        assert!(root.starts_with("HTTP/1.1 200 OK"), "{root}");
        assert!(root.contains("text/html"), "{root}");
        assert!(root.ends_with("<h1>hi</h1>"), "{root}");

        let css = http_get(port, "/a.css?x=1");
        assert!(css.contains("text/css"), "{css}");
        assert!(css.ends_with("body{}"), "{css}");

        let bad = http_get(port, "/../secret");
        assert!(bad.starts_with("HTTP/1.1 400"), "{bad}");
        let missing = http_get(port, "/nope.txt");
        assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");

        let _ = fs::remove_dir_all(&dir);
    }
}

//! Offline runtime shim injected into every cloned HTML page.
//!
//! Static rewriting handles HTML attributes and CSS `url()`s. URLs that only exist inside
//! JavaScript (fetch/XHR calls, `innerHTML` templates, `img.src = "/..."`, history routes, ...)
//! are handled at runtime: a small map (`_wb_map.js`) translates original URLs to local files and
//! `_wb_shim.js` patches the browser APIs that resolve URLs so they point at the cloned copy.

use std::collections::{HashMap, HashSet};

use url::Url;

use crate::paths;

pub const MAP_FILE: &str = "_wb_map.js";
pub const SHIM_FILE: &str = "_wb_shim.js";

pub fn build_map_js(map: &HashMap<String, String>, root_host_key: &str) -> String {
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (abs, local) in map {
        let key = match Url::parse(abs) {
            Ok(u) => {
                if paths::is_same_host(&u, root_host_key) {
                    let mut k = u.path().to_string();
                    if k.is_empty() {
                        k.push('/');
                    }
                    if let Some(q) = u.query() {
                        k.push('?');
                        k.push_str(q);
                    }
                    k
                } else {
                    abs.clone()
                }
            }
            Err(_) => abs.clone(),
        };
        if seen.insert(key.clone()) {
            entries.push((key, local.clone()));
        }
    }
    entries.sort();
    let mut obj = serde_json::Map::new();
    for (k, v) in entries {
        obj.insert(k, serde_json::Value::String(v));
    }
    format!("window.__WB_MAP={};", serde_json::Value::Object(obj))
}

/// Insert the shim `<script>` tags at the top of the document head.
pub fn inject_shim(html: &str, root_prefix: &str, host_port: &str) -> String {
    let snippet = format!(
        "<script>window.__WB_ROOT=\"{root_prefix}\";window.__WB_HOST=\"{host_port}\";</script><script src=\"{root_prefix}{MAP_FILE}\"></script><script src=\"{root_prefix}{SHIM_FILE}\"></script>"
    );
    let lower = html.to_ascii_lowercase();

    // After the opening <head ...> tag.
    if let Some(idx) = lower.find("<head") {
        let next = lower[idx + 5..].chars().next().unwrap_or(' ');
        if next == '>' || next == '/' || next.is_whitespace() {
            if let Some(gt) = html[idx..].find('>') {
                let pos = idx + gt + 1;
                return format!("{}{}{}", &html[..pos], snippet, &html[pos..]);
            }
        }
    }
    // After the opening <html ...> tag (browsers create an implicit head).
    if let Some(idx) = lower.find("<html") {
        if let Some(gt) = html[idx..].find('>') {
            let pos = idx + gt + 1;
            return format!("{}<head>{}</head>{}", &html[..pos], snippet, &html[pos..]);
        }
    }
    // After the doctype, if any.
    if lower.starts_with("<!doctype") {
        if let Some(gt) = html.find('>') {
            let pos = gt + 1;
            return format!("{}<head>{}</head>{}", &html[..pos], snippet, &html[pos..]);
        }
    }
    format!("<head>{snippet}</head>{html}")
}

pub const SHIM_JS: &str = r###"(function () {
  "use strict";
  var W = window;
  var ROOT = W.__WB_ROOT || "";
  var HOST = String(W.__WB_HOST || "").toLowerCase();
  var MAP = W.__WB_MAP || {};
  if (!MAP || typeof MAP !== "object" || !Object.keys(MAP).length) return;

  function lookup(k) {
    return Object.prototype.hasOwnProperty.call(MAP, k) ? MAP[k] : null;
  }

  function fix(u) {
    if (u == null) return u;
    if (typeof u !== "string") {
      if (typeof u.href === "string") u = u.href;
      else return u;
    }
    if (!u || u.charAt(0) === "#") return u;
    if (u.indexOf("data:") === 0 || u.indexOf("blob:") === 0 || u.indexOf("javascript:") === 0 || u.indexOf("mailto:") === 0 || u.indexOf("tel:") === 0) return u;
    var hash = "", hi = u.indexOf("#");
    if (hi >= 0) { hash = u.slice(hi); u = u.slice(0, hi); }
    var k = u;
    if (HOST) {
      var m = /^https?:\/\/([^\/]+)/i.exec(k);
      if (m && m[1].toLowerCase() === HOST) k = k.slice(m[0].length) || "/";
    }
    var h = lookup(k);
    if (h == null && k.charAt(0) === "/") {
      var q = k.indexOf("?");
      if (q >= 0) h = lookup(k.slice(0, q));
    }
    if (h == null) {
      var r = k.replace(/^\.\//, "");
      if (r.charAt(0) !== "/" && r.charAt(0) !== ".") {
        var q2 = r.indexOf("?");
        h = lookup("/" + (q2 >= 0 ? r.slice(0, q2) : r));
      }
    }
    return h == null ? u + hash : ROOT + h + hash;
  }
  W.__wbFix = fix;

  // ---- network APIs ----
  if (W.fetch) {
    var _fetch = W.fetch;
    W.fetch = function (input, init) {
      try {
        if (typeof input === "string") input = fix(input);
        else if (input && typeof input.url === "string" && W.Request && input instanceof W.Request) {
          var f = fix(input.url);
          if (f !== input.url) input = new W.Request(f, input);
        }
      } catch (e) {}
      return _fetch.call(this, input, init);
    };
  }
  if (W.XMLHttpRequest) {
    var xo = XMLHttpRequest.prototype.open;
    XMLHttpRequest.prototype.open = function () {
      var a = Array.prototype.slice.call(arguments);
      if (a.length > 1) a[1] = fix(a[1]);
      return xo.apply(this, a);
    };
  }
  if (navigator.sendBeacon) {
    var sb = navigator.sendBeacon.bind(navigator);
    navigator.sendBeacon = function (u, d) { return sb(fix(u), d); };
  }
  if (W.EventSource) {
    var _ES = W.EventSource;
    var ES = function (u, c) { return new _ES(fix(u), c); };
    ES.prototype = _ES.prototype;
    ES.CONNECTING = _ES.CONNECTING; ES.OPEN = _ES.OPEN; ES.CLOSED = _ES.CLOSED;
    W.EventSource = ES;
  }
  if (W.Worker) {
    var _Worker = W.Worker;
    var WK = function (u, o) { return new _Worker(fix(u), o); };
    WK.prototype = _Worker.prototype;
    W.Worker = WK;
  }
  if (W.open) {
    var _open = W.open;
    W.open = function (u) {
      var a = Array.prototype.slice.call(arguments);
      if (typeof a[0] === "string") a[0] = fix(a[0]);
      return _open.apply(W, a);
    };
  }
  if (W.history) {
    var ps = history.pushState, rs = history.replaceState;
    history.pushState = function (st, t, u) { return ps.call(this, st, t, u == null ? u : fix(String(u))); };
    history.replaceState = function (st, t, u) { return rs.call(this, st, t, u == null ? u : fix(String(u))); };
  }

  // ---- attributes and HTML strings ----
  function fixSrcset(v) {
    if (typeof v !== "string") return v;
    return v.split(",").map(function (part) {
      var m = /^(\s*)(\S+)([\s\S]*)$/.exec(part);
      return m ? m[1] + fix(m[2]) + m[3] : part;
    }).join(",");
  }
  var URL_ATTR = {
    src: 1, href: 1, poster: 1, action: 1, data: 1, "xlink:href": 1,
    "data-src": 1, "data-bg": 1, "data-background": 1, "data-background-image": 1,
    "data-image": 1, "data-url": 1, "data-href": 1, "data-poster": 1,
    "data-original": 1, "data-lazy-src": 1, "data-video": 1, "data-iframe": 1
  };
  var ATTR_RE = /(\s(?:src|href|poster|action|data-src|data-bg|data-background|data-background-image|data-image|data-url|data-href|data-poster|data-original|data-lazy-src|data-video|data-iframe)\s*=\s*)(["'])([\s\S]*?)\2/gi;
  var SRCSET_RE = /(\s(?:srcset|imagesrcset|data-srcset)\s*=\s*)(["'])([\s\S]*?)\2/gi;
  var STYLE_URL_RE = /url\(\s*(['"]?)([^'")]+)\1\s*\)/gi;
  function fixHtml(html) {
    if (typeof html !== "string") return html;
    return html
      .replace(SRCSET_RE, function (all, pre, q, val) { return pre + q + fixSrcset(val) + q; })
      .replace(ATTR_RE, function (all, pre, q, val) { return pre + q + fix(val) + q; });
  }

  var sa = Element.prototype.setAttribute;
  Element.prototype.setAttribute = function (n, v) {
    var k = String(n).toLowerCase();
    if (k === "srcset" || k === "imagesrcset" || k === "data-srcset") v = fixSrcset(v);
    else if (URL_ATTR[k]) v = fix(String(v));
    else if (k === "style" && typeof v === "string") v = v.replace(STYLE_URL_RE, function (a, q, u) { return "url(" + q + fix(u) + q + ")"; });
    return sa.call(this, n, v);
  };

  function hookHtmlProp(prop) {
    var d = Object.getOwnPropertyDescriptor(Element.prototype, prop);
    if (!d || !d.set || !d.get) return;
    Object.defineProperty(Element.prototype, prop, {
      configurable: true,
      enumerable: d.enumerable,
      get: d.get,
      set: function (v) { return d.set.call(this, fixHtml(v)); }
    });
  }
  hookHtmlProp("innerHTML");
  hookHtmlProp("outerHTML");
  if (Element.prototype.insertAdjacentHTML) {
    var iah = Element.prototype.insertAdjacentHTML;
    Element.prototype.insertAdjacentHTML = function (pos, html) { return iah.call(this, pos, fixHtml(html)); };
  }
  if (document.write) {
    var dw = document.write, dwl = document.writeln;
    document.write = function () {
      var a = Array.prototype.slice.call(arguments);
      for (var i = 0; i < a.length; i++) if (typeof a[i] === "string") a[i] = fixHtml(a[i]);
      return dw.apply(document, a);
    };
    document.writeln = function () {
      var a = Array.prototype.slice.call(arguments);
      for (var i = 0; i < a.length; i++) if (typeof a[i] === "string") a[i] = fixHtml(a[i]);
      return dwl.apply(document, a);
    };
  }

  // ---- URL-reflecting properties ----
  function hookProp(ctor, prop) {
    if (!ctor || !ctor.prototype) return;
    var d = Object.getOwnPropertyDescriptor(ctor.prototype, prop);
    if (!d || !d.set || !d.get) return;
    Object.defineProperty(ctor.prototype, prop, {
      configurable: true,
      enumerable: d.enumerable,
      get: d.get,
      set: function (v) {
        try { return d.set.call(this, prop === "srcset" ? fixSrcset(v) : fix(v)); } catch (e) { return d.set.call(this, v); }
      }
    });
  }
  hookProp(W.HTMLImageElement, "src");
  hookProp(W.HTMLImageElement, "srcset");
  hookProp(W.HTMLScriptElement, "src");
  hookProp(W.HTMLLinkElement, "href");
  hookProp(W.HTMLSourceElement, "src");
  hookProp(W.HTMLSourceElement, "srcset");
  hookProp(W.HTMLMediaElement, "src");
  hookProp(W.HTMLVideoElement, "poster");
  hookProp(W.HTMLIFrameElement, "src");
  hookProp(W.HTMLAnchorElement, "href");
  hookProp(W.HTMLAreaElement, "href");
  hookProp(W.HTMLFormElement, "action");
  hookProp(W.HTMLEmbedElement, "src");
  hookProp(W.HTMLTrackElement, "src");

  // ---- framework chunk identity (Next.js / Turbopack) ----
  // Bundlers match already-loaded chunks against the root-relative URL they expect
  // (e.g. "/_next/static/..."). Rewritten pages use relative `src`/`href` attributes, which
  // never match, so the runtime believes the chunk is still loading and never boots the app
  // (Next.js then stays on its preloader overlay forever). Report the original URL instead.
  var REV = {};
  for (var rk in MAP) {
    if (Object.prototype.hasOwnProperty.call(MAP, rk)) {
      var rv = MAP[rk];
      if (!Object.prototype.hasOwnProperty.call(REV, rv)) REV[rv] = rk;
    }
  }
  var ROOT_URL = null;
  try { ROOT_URL = new URL(ROOT || "./", location.href).href; } catch (e) {}
  function originalUrl(raw) {
    if (raw == null || !ROOT_URL) return raw;
    try {
      var abs = new URL(raw, document.baseURI).href;
      if (abs.indexOf(ROOT_URL) !== 0) return raw;
      var local = decodeURIComponent(abs.slice(ROOT_URL.length)).replace(/^\/+/, "");
      if (!Object.prototype.hasOwnProperty.call(REV, local)) return raw;
      var orig = REV[local];
      return orig.charAt(0) === "/" ? orig : raw;
    } catch (e) {
      return raw;
    }
  }
  var _wbGetAttr = Element.prototype.getAttribute;
  Element.prototype.getAttribute = function (name) {
    var v = _wbGetAttr.call(this, name);
    if (v == null) return v;
    var n = String(name).toLowerCase();
    var tag = this.tagName;
    if ((tag === "SCRIPT" && n === "src") || (tag === "LINK" && n === "href")) return originalUrl(v);
    return v;
  };
})();
"###;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_js_uses_path_keys_for_site_and_absolute_for_external() {
        let mut m = HashMap::new();
        m.insert("https://www.example.com/about?x=1".to_string(), "about/index.html".to_string());
        m.insert("https://cdn.example.org/a.css".to_string(), "_external/cdn.example.org/a.css".to_string());
        let js = build_map_js(&m, "example.com");
        assert!(js.contains("\"/about?x=1\":\"about/index.html\""), "{js}");
        assert!(js.contains("\"https://cdn.example.org/a.css\":\"_external/cdn.example.org/a.css\""), "{js}");
    }

    #[test]
    fn injects_after_head() {
        let html = "<!doctype html><html><head><meta charset=\"utf-8\"><title>x</title></head><body></body></html>";
        let out = inject_shim(html, "../", "example.com");
        let head_pos = out.find("<head>").unwrap();
        let inj_pos = out.find("window.__WB_ROOT=\"../\"").unwrap();
        let meta_pos = out.find("<meta charset").unwrap();
        assert!(head_pos < inj_pos && inj_pos < meta_pos);
        assert!(out.contains("src=\"../_wb_map.js\""));
    }

    #[test]
    fn injects_without_head() {
        let out = inject_shim("<html><body>hi</body></html>", "", "example.com");
        assert!(out.contains("<html><head><script>"));
        let out2 = inject_shim("<p>fragment</p>", "", "example.com");
        assert!(out2.starts_with("<head>"));
    }
}

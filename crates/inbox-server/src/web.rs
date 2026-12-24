//! The web UI's files and the plain sign-in pages.

use std::fs::Metadata;
use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;

/// The web UI's files. None when this build has no web app.
pub struct Site {
    dir: Option<PathBuf>,
}

impl Site {
    /// Finds the web UI without asking the environment: beside the executable at
    /// `../share/crypt/web` on Linux or `../Resources/web` in a bundle, then in test mode `./web` (a
    /// shared folder's could be anybody's). None when neither has index.html.
    pub fn find() -> Site {
        let beside = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(if cfg!(target_os = "linux") { "../share/crypt/web" } else { "../Resources/web" })));
        let dir = beside
            .into_iter()
            .chain(cfg!(feature = "lab").then(|| PathBuf::from("web")))
            .find(|dir| dir.join("index.html").is_file());
        Site { dir }
    }

    /// One of the web UI's files. A path whose last part names no file (`/`, `/mail/2`) gets
    /// index.html, and anything else missing is a 404. A Brotli copy beside a file goes to the
    /// clients that accept it.
    pub async fn serve(&self, path: &str, accept_encoding: &str, if_none_match: Option<&str>) -> Response {
        let Some(dir) = self.dir.as_deref() else {
            return missing_page();
        };
        if !safe_path(path) {
            return not_found();
        }
        let Ok(root) = tokio::fs::canonicalize(dir).await else {
            return not_found();
        };
        let name = path.trim_start_matches('/');
        let resolved = match tokio::fs::canonicalize(dir.join(name)).await {
            Ok(file) if file.starts_with(&root) => Some(file),
            _ => None,
        };
        let resolved = match resolved {
            Some(file) if tokio::fs::metadata(&file).await.is_ok_and(|meta| meta.is_file()) => Some(file),
            _ => None,
        };
        let mut file = match resolved {
            Some(file) => file,
            None if !name.rsplit('/').next().is_some_and(|last| last.contains('.')) => root.join("index.html"),
            None => return not_found(),
        };
        let mut meta = match tokio::fs::metadata(&file).await {
            Ok(meta) if meta.is_file() => meta,
            _ => return not_found(),
        };
        let content_type = content_type(&file);
        let cache = cache_control(&file);
        let mut compressed = false;
        if accepts_br(accept_encoding) {
            let mut brotli = file.clone().into_os_string();
            brotli.push(".br");
            let brotli = PathBuf::from(brotli);
            if let Ok(brotli_meta) = tokio::fs::metadata(&brotli).await
                && brotli_meta.is_file()
            {
                file = brotli;
                meta = brotli_meta;
                compressed = true;
            }
        }
        let etag = tag(&meta);
        let not_modified = if_none_match.is_some_and(|header| none_match(header, &etag));
        let (body, length) = if not_modified {
            (Body::empty(), None)
        } else {
            match tokio::fs::read(&file).await {
                Ok(bytes) => {
                    let length = bytes.len() as u64;
                    (Body::from(bytes), Some(length))
                }
                Err(_) => return not_found(),
            }
        };
        let Ok(tag) = HeaderValue::from_str(&etag) else {
            return not_found();
        };
        let mut response = Response::new(body);
        if not_modified {
            *response.status_mut() = StatusCode::NOT_MODIFIED;
        }
        let headers = response.headers_mut();
        headers.insert(header::ETAG, tag);
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
        if compressed {
            headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
        }
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        if let Some(length) = length {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
        }
        security_headers(headers);
        response
    }
}

/// The headers every page and file carries: nothing is loaded from elsewhere, nothing is sniffed
/// or framed, and the browser gets no device access.
///
/// What the pages need of the policy: their own scripts and the wasm module; their own stylesheet
/// and inline ones (the sign-in pages', the one Rune adds, a printed message's); their icons, and
/// `data:` pictures for a message being printed or opened in a tab (a `blob:` page, which keeps
/// this policy, and for printing a frame without scripts); the service's files, API and socket; the
/// manifest; the sign-in and pairing forms. No fonts (fetched, not `@font-face`) and no workers.
pub fn security_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; \
             img-src 'self' data:; connect-src 'self'; frame-src blob:; manifest-src 'self'; \
             base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    // Nothing to other sites. Not no-referrer: under it a browser sends "Origin: null" with the
    // sign-in form, which the service refuses as another site's.
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    headers.insert("cross-origin-opener-policy", HeaderValue::from_static("same-origin"));
    headers.insert("cross-origin-resource-policy", HeaderValue::from_static("same-origin"));
    headers.insert("permissions-policy", HeaderValue::from_static("camera=(), microphone=(), geolocation=()"));
}

/// The sign-in page, after a failed attempt when `failed`.
pub fn login_page(failed: bool) -> Response {
    let failed = if failed {
        "<p>That username or password isn't right.</p>\n"
    } else {
        ""
    };
    let username = escape(crate::USERNAME);
    page(&format!(
        r#"<h1>Aplos Mail</h1>
{failed}<form method="post" action="/auth/login">
  <div class="field">
    <label for="username">Username</label>
    <input id="username" name="username" type="text" value="{username}" autocomplete="username" required>
  </div>
  <div class="field">
    <label for="password">Password</label>
    <input id="password" name="password" type="password" autocomplete="current-password" autofocus required>
  </div>
  <button type="submit">Sign in</button>
</form>"#
    ))
}

/// The page a pairing link opens, with the one button that spends the code; after it is spent,
/// the page says so instead.
pub fn connect_page(code: &str, spent: bool) -> Response {
    let body = if spent {
        "<p>This link has been used or has expired.</p>".to_owned()
    } else {
        format!(
            r#"<form method="post" action="/auth/connect/{}">
  <button type="submit">Connect</button>
</form>"#,
            escape(code)
        )
    };
    page(&format!("<h1>Connect this device</h1>\n{body}"))
}

/// Optional password setup. The existing password is never sent to this page.
pub fn setup_page(invalid: bool) -> Response {
    let message = if invalid { "<p>Use 16–256 bytes with no control characters.</p>" } else { "" };
    page(&format!(r#"<h1>You’re signed in</h1>
<p><a href="/">Continue to Aplos Mail</a> to keep your current password. You can return to this page later.</p>
{message}<form method="post">
<label for="password">New password for inbox (at least 16 characters)</label>
<input type="password" name="password" id="password" autocomplete="new-password" minlength="16" required>
<button type="submit">Set password and sign in again</button>
<p>Changing it signs out every device.</p>
</form>"#))
}

/// What every page becomes when this build has no web app.
pub fn missing_page() -> Response {
    page(
        r#"<h1>Aplos Mail</h1>
<p>The web app isn't included in this copy of Aplos Mail.</p>"#,
    )
}

/// The document around a page's content: one small stylesheet, no scripts.
fn page(content: &str) -> Response {
    let html = format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Aplos Mail</title>
<style>
{STYLE}</style>
</head>
<body>
<main>
{content}
</main>
</body>
</html>
"#
    );
    let mut response = Response::new(Body::from(html));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    security_headers(headers);
    response
}

/// The pages' one stylesheet: a narrow column, light or dark as the system is, nothing moving.
const STYLE: &str = "\
:root {
  color-scheme: light dark;
  --page: #ffffff;
  --text: #1b1c1d;
  --field: #d4d4d6;
}
@media (prefers-color-scheme: dark) {
  :root {
    --page: #121314;
    --text: #ececec;
    --field: #3a3b3d;
  }
}
* {
  box-sizing: border-box;
}
body {
  margin: 0;
  min-height: 100vh;
  display: grid;
  place-items: center;
  padding: 24px;
  background: var(--page);
  color: var(--text);
  font: 15px/1.5 system-ui, sans-serif;
}
main {
  width: 320px;
  max-width: 100%;
}
h1 {
  margin: 0 0 20px;
  font-size: 20px;
  font-weight: 600;
  line-height: 1.25;
}
p {
  margin: 0 0 16px;
}
form {
  display: grid;
  gap: 16px;
}
label {
  display: block;
  margin-bottom: 6px;
}
input {
  width: 100%;
  height: 40px;
  padding: 0 10px;
  border: 1px solid var(--field);
  border-radius: 6px;
  background: var(--page);
  color: var(--text);
  font: 16px system-ui, sans-serif;
}
button {
  width: 100%;
  height: 40px;
  border: 0;
  border-radius: 6px;
  background: var(--text);
  color: var(--page);
  font: 500 15px system-ui, sans-serif;
  cursor: pointer;
}
input:focus-visible,
button:focus-visible {
  outline: 2px solid var(--text);
  outline-offset: 2px;
}
";

/// Text for the pages' HTML: everything that could close a tag or an attribute is escaped.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

/// Whether a request path may name a file below the web folder: no `..`, backslash or NUL, and
/// no hidden part.
fn safe_path(path: &str) -> bool {
    !path.contains("..")
        && !path.contains('\\')
        && !path.contains('\0')
        && !path.split('/').any(|part| part.starts_with('.'))
}

/// Whether Accept-Encoding offers Brotli at a quality above zero.
fn accepts_br(accept_encoding: &str) -> bool {
    accept_encoding.split(',').any(|coding| {
        let mut params = coding.split(';');
        if !params.next().is_some_and(|name| name.trim().eq_ignore_ascii_case("br")) {
            return false;
        }
        params.all(|param| match param.trim().split_once('=') {
            Some((name, value)) if name.trim().eq_ignore_ascii_case("q") => {
                value.trim().parse::<f32>().ok().is_none_or(|q| q > 0.0)
            }
            _ => true,
        })
    })
}

/// Whether an If-None-Match header lists the tag, comparing weakly (`W/` ignored) and taking
/// `*` for any tag.
fn none_match(header: &str, etag: &str) -> bool {
    header.split(',').any(|listed| {
        let listed = listed.trim();
        listed == "*" || listed.strip_prefix("W/").unwrap_or(listed) == etag
    })
}

/// A file's ETag (quoted, as the header wants): its length and modification time, which change
/// when its contents do.
fn tag(meta: &Metadata) -> String {
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_nanos());
    format!("\"{:x}-{:x}\"", meta.len(), modified)
}

/// A file's media type, by its extension.
fn content_type(file: &Path) -> &'static str {
    match file.extension().and_then(|ext| ext.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("png") => "image/png",
        Some("svg") => "image/svg+xml",
        Some("ico") => "image/x-icon",
        Some("ttf") => "font/ttf",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// How long a client may keep a file without asking again: index.html and the scripts and wasm
/// are revalidated by ETag, the rest a day.
fn cache_control(file: &Path) -> &'static str {
    let name = file.file_name().and_then(|name| name.to_str()).unwrap_or_default();
    let ext = file.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
    if name == "index.html" || ext.eq_ignore_ascii_case("js") || ext.eq_ignore_ascii_case("wasm") {
        "no-cache"
    } else {
        "max-age=86400"
    }
}

/// A 404 with no body, for a path with no file behind it.
fn not_found() -> Response {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NOT_FOUND;
    security_headers(response.headers_mut());
    response
}

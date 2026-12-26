# HTML Email Rendering (`crates/inbox-html` & `crates/inbox-html-rune`)

Sender HTML email rendering for Inbox is split into two crates so the core stays free of UI dependencies (desktop, CLI, and later iOS share `inbox-html`):

- **`crates/inbox-html`** — Pure-Rust HTML/CSS layout, sanitization, tile rasterizer, link hit-testing, text selection, anomaly detector, and standalone browser export built on Blitz (`blitz-dom 0.3.0-beta.5` + `blitz-html` + `blitz-paint` + `anyrender_vello_cpu`). Zero `unsafe` code, zero JavaScript engine, zero HTTP stack, zero Rune dependency.
- **`crates/inbox-html-rune`** — Thin Rune UI component (`HtmlViewState` + `html_body_view`) that mounts a `PreparedHtml` inside a Rune `.scroll(...)` column using virtualized 512 pt vertical tiles (`El::virtual_rows` + `rune::Pixels`).

---

## 1. Public API & Reader Integration Example

### Off-thread preparation (`inbox-html`)

Create one shared `HtmlEngine` once at startup (off the UI thread; ~60–80 ms font index + platform math/symbol fallback setup) and call `prepare` on a background worker whenever a message opens or changes theme/remote policy:

```rust
use inbox_html::{
    BaseStyle, DarkModePolicy, HtmlEngine, InlinePart, PrepareOptions, RemoteContentPolicy,
    export_sanitized_html,
};

// Once at startup (shared Arc handle, Clone + Send + Sync):
let engine = HtmlEngine::new();

// On a background worker thread (returns PreparedHtml: Send):
let opts = PrepareOptions {
    width_pt: reader_measure,              // e.g. look.measure (530..640 pt)
    scale: backing_scale,                  // e.g. cx.env().scale (1.0 or 2.0)
    dark,                                  // current app appearance
    dark_mode: DarkModePolicy::Auto,       // light-paper card for dark-hostile mail
    base_style: app_base_style(dark),      // host font family, size, text/link/page RGBA
    remote_content: RemoteContentPolicy::Blocked, // default; Allowed(Arc<dyn RemoteFetcher>) on opt-in
    ..Default::default()
};

let prepared = engine.prepare(&raw_html_bytes, &cid_inline_parts, &opts)?;

// Automatic plain-text fallback check:
if prepared.fallback_verdict().should_fallback {
    show_plain_text_instead();
} else {
    // Send `prepared` to the UI thread and store in HtmlViewState::new(prepared).
    let show_load_images_banner = prepared.has_blocked_remote_content();
}

// Optional "Open in browser" escape hatch (remote content still blocked, CSP injected, cid: inlined):
let safe_html = export_sanitized_html(&raw_html_bytes, &cid_inline_parts);
```

### Mounting inside Rune's reader (`inbox-html-rune`)

Store `HtmlViewState` per open HTML message in the UI state and place `html_body_view` inside `thread_view`'s existing `.scroll(...)` column between the native header and reply box:

```rust
use inbox_html_rune::{HtmlViewEvent, HtmlViewState, html_body_view};

// Inside thread_view (already inside a .scroll(...) viewport):
// Accessors are closures returning Option, so a reader can show several messages, each
// reading its own state, and a message that's gone draws nothing.
let (a, b) = (id.clone(), id.clone());
let body_el = html_body_view::<App>(
    format!("html-{}", message.id),
    html_state,
    cx.env().scale,
    Some(Paper::card(dark)), // how mail prepared for light paper is framed; None: unframed
    Rc::new(move |app: &App| app.html_state_for(&a)),
    Rc::new(move |app: &mut App| app.html_state_for_mut(&b)),
    |app, event, tx| match event {
        HtmlViewEvent::HoverLink(url) => app.set_status_link(url),
        HtmlViewEvent::OpenLink(url) => app.open_external_url(&url),
        HtmlViewEvent::CopiedText(_) => app.show_toast("Copied", tx),
    },
);
```

- **Resizing:** `html_body_view` watches its own width via `on_layout` and calls `HtmlViewState::sync_geometry`.
  - With the host's wake (`HtmlViewState::set_wake`, which the desktop sets), the new layout is sent to the worker (`PreparedHtml::relayout_then`) and never waited for. Sizes asked for while one is on its way coalesce into the newest.
  - Until it lands, the old layout shows, cut at the right, and the view asks the worker nothing it would wait for: no tile paints, no link hit-test, find answers with the matches last found.
  - `HtmlViewState::poll`, which the host calls each frame, takes it. Tiles are marked to paint again, each keeping its old picture until the new one arrives, and what a screen reader reads comes through `accessible_then`.
  - Without a wake, it lays out at once (the batch).
- **Link hover & click:** The component never opens URLs itself; hover updates cursor (`Cursor::Pointer` vs `Cursor::Text`) and emits `HtmlViewEvent::HoverLink`; click emits `HtmlViewEvent::OpenLink` only for safe schemes (`http://`, `https://`, `mailto:`, `tel:`).
- **Text selection & copy:** Dragging selects text directly via Blitz (`find_text_position` / `set_text_selection` / `extend_text_selection_to_point`), repaints only cached tiles with selection highlights, and `Cmd/Ctrl+C` writes `selected_text()` via `Tx::copy` + emits `HtmlViewEvent::CopiedText`. `Esc` clears selection.

---

## 2. Threading Rule

`blitz-dom::BaseDocument` and `stylo::Device` are `!Send`. Because the workspace forbids `unsafe`, `HtmlEngine` owns one dedicated sleeping worker thread (`"inbox-html-worker"`) holding the live `HtmlDocument` map behind an `mpsc` channel:

- `HtmlEngine` is `Clone + Send + Sync`; `PreparedHtml` is `Send` and frees its worker slot on `Drop`.
- **Call `HtmlEngine::prepare` off the UI thread** (for example on Inbox's background worker pool). `prepare` preprocesses, parses, lays out, **pre-paints tile 0** (`0..min(height, 512 pt)` at display scale), and runs the anomaly detector before returning.
- **On the UI thread**, `HtmlViewState::new(prepared)` seeds the first three tiles (`PRE_TILES`, painted by `prepare`) and the accessibility list, so the first screen needs **no rasterization** on the UI thread. Later tiles are painted on the worker when they come into Rune's `El::virtual_rows` mount window (`PreparedHtml::paint_tile_then`, ~1.0–2.5 ms each there) and land through `Pixels::set`, which works from any thread and wakes the window. The desktop prepares every message on the worker; nothing is prepared before a frame.

---

## 3. Tall Messages, Tiling & Memory

Messages can exceed 6,000–11,000 pt (12,000–22,000 px at 2× Retina), which exceeds Rune's 8,192 px maximum `Pixels` texture size and would waste 60–110 MiB per open message as one surface.

- **Choice:** Fixed **512 pt vertical tiles** (`TILE_HEIGHT_PT = 512.0`, 1,280 × 1,024 px = 5.0 MiB RGBA per tile at 640 pt @ 2×) mounted via Rune's `El::virtual_rows`, backed by a bounded LRU cache (`MAX_CACHED_TILES = 12`).
- **Why tiles over per-frame viewport repainting:** Steady-state 120 Hz scrolling inside cached tiles does **0 Blitz rasterizations** and **0 GPU uploads**—Rune scrolls already-uploaded textures at < 0.1 ms p50. Sizing the LRU at 12 tiles comfortably covers Rune `virtual_rows`' 5-viewport mount window (~9 tiles at a 900 pt window) so scrolling never thrashes the cache.
- **Memory per open message:**
  - Shared once per app: `HtmlEngine` font index + UA stylesheet cache (~5.2 MiB above baseline).
  - Per open `PreparedHtml` DOM: **~1.5–2.0 MiB** (measured in the spike: +1.8 MiB for 1 doc, +1.45 MiB per extra open doc).
  - Cached `rune::Pixels` tiles: **~2–5 MiB** for typical short messages (1 tile <= 512 pt), **~10 MiB** for a 1,000 pt newsletter (2 tiles), and capped at **~60 MiB** (12 × 5.0 MiB) for an 11,427 pt digest. All tiles and the Blitz DOM are freed immediately when the message view is dropped.
- **Measured on the real inbox (round 4):** a prepared document with no tiles keeps 0.16 MiB of heap at the median, 2.95 at p95, 5.0 at most (272 messages; batch `--memory`). Stepping through the whole inbox (89 conversations, release, `--realtime`), the HTML side's resident cost was: fonts mapped again for every kept document (15 copies of the system font, fixed: one shared collection and source cache); about 50 MiB of documents (Blitz, Stylo, shaping caches) for the ~34 the reader keeps; tiles in Rune's CPU atlas and Metal buffers (~25 MiB, only the open conversation's); and about 90–100 MiB of freed tile-sized blocks that macOS's allocator keeps resident for reuse (`Malloc Large (empty)`). That last part goes only with `MallocLargeCache=0` at launch (`malloc_zone_pressure_relief` gives back nothing). RSS after the whole inbox: 354 MB before, 306 with the font fix, 180 with the font fix and `MallocLargeCache=0` (HTML off: 90). Every step stayed complete in the key's frame.

---

## 4. Measured Timings & Corpus Counts

Measured on Apple M5 Max (640 pt @ 2× Retina, release build compiled on `anomastudio`) through `inbox-html`'s public API (`examples/check_corpus`) and headless Rune (`examples/reader_demo`):

### Preparation & first-tile paint

| Dataset | Count | Correct / Acc / Broken | Flagged / Missing glyphs | `prepare_ms` (med / p95 / worst) | `first_tile_paint_ms` (med / p95 / worst) | Remote fetches (blocked) |
|---|---|---|---|---|---|---|
| **243 real HTML bodies** (private) | 243 | **240 / 3 / 0** | **0 / 0** | **0.40 / 3.41 / 6.53 ms** | **0.97 / 2.09 / 4.32 ms** | **0** |
| **30 synthetic corpus** | 30 | **29 / 1 / 0** | **0 / 0** | **0.86 / 4.51 / 11.94 ms** | **1.36 / 3.66 / 4.37 ms** | **0** |

- **Worst real message (`0157`, 119 KB, 2,116 pt, 5 tiles):** `prepare = 6.53 ms` (0.15 ms preprocess + 1.38 ms parse + 4.73 ms layout + 0.27 ms detect), `first_tile_paint = 1.95 ms`. Worst real tile paint: `0083` (93 KB, 2,399 pt): `prepare = 5.81 ms`, `first_tile_paint = 4.32 ms`. Tallest real message: `0207` (5,005 pt, 10 tiles): `prepare = 3.41 ms`, `first_tile_paint = 2.60 ms`.
- **Worst synthetic message (`20-long-digest`, 89 KB, 11,427 pt, 23 tiles):** `prepare = 11.94 ms` (0.13 ms preprocess + 1.19 ms parse + 10.38 ms layout + 0.24 ms detect), `first_tile_paint = 2.99 ms`.
- **Parity with `blitz-v2`:** Exact same 240 correct / 3 acceptable (`0025`, `0123`, `0131`) / 0 broken / 0 flagged on all 243 real bodies, and 29 good / 1 acceptable (`11-bank-statement`) / 0 broken on the 30 synthetic messages. Unstyled messages (`0165`, `0207`, `30-repro-math-alnum-glyphs`) now render in the host's 15 pt sans font at 1.55 line-height instead of cramped default serif.

### 120 Hz headless Rune scroll performance

Measured with `reader_demo --scene long-digest --size 760x900 --scale 2 --fps 120 --script digest-scroll.json --trace`:

- **139 frames total** scrolling 2,500 pt down an **11,427 pt (23-tile)** message:
  - Frame 1 (initial `virtual-fill` mounting tiles 1–2): `13.40 ms` (one-time mount).
  - **Steady-state scroll (frames 2–139):** **p50 = `0.097 ms`**, **p95 = `0.762 ms`**, **max = `4.618 ms`**, **0 frames over the 8.33 ms 120 Hz budget**.
  - Animating scroll frames: p50 `0.103 ms`, p95 `3.164 ms`.

---

## 5. Security, Blocked Content & Remote Loading

- **No script execution, ever:** `blitz-vibey-script` is not depended on; the preprocessor also strips `<script>`, `<iframe>`, `<object>`, `<embed>`, `<base>`, `<meta http-equiv="refresh">`, inline `on*` attributes, and `javascript:` / `vbscript:` links, and neutralizes `<form>` into an inert `<div>`.
- **No network code in `inbox-html`:** `reqwest` / `blitz-net` are absent from `Cargo.toml`. All subresources go through `MailNetProvider`:
  - `data:` and caller-supplied `cid:` parts resolve locally in memory.
  - Under `RemoteContentPolicy::Blocked` (default), remote `<img>` tags are rewritten in preprocessing (the pictures the pass's own rule names — 2 px small or hidden outright — or the app's tracker verdict names; small icons `<= 36 px`, and empty-`alt` banners collapse; meaningful `alt` images become compact clickable alt chips), and any CSS `url()`, `@import`, `<link>`, or `@font-face` remote request is denied in `MailNetProvider` and appended to `PreparedHtml::blocked_remote_urls()`.
  - Under `RemoteContentPolicy::Allowed(Arc<dyn RemoteFetcher>)`, every remote request passes through the host's `RemoteFetcher::fetch(url)` so the app enforces its own timeouts, byte limits, MIME sniffing, logging, and no-cookie policy.
  - Verified in `examples/check_corpus`: `Blocked` records **0** remote fetches on `22-security-hostile.html` while flagging all blocked URLs; `Allowed(SpyFetcher)` routes all 4 remote subresources through `SpyFetcher`.
- **Decode limits (every picture, `data:`, `cid:` or remote):** Blitz decodes a whole picture however small it is drawn, so `MailNetProvider` reads its size from the header first (PNG, GIF, JPEG, WebP, BMP, ICO, TIFF, AVIF, HEIC; `inbox_domain::pictures`, one rule for the reader, the pictures fetched ahead and the phone's) and refuses one over **26 million pixels** (`MAX_IMAGE_PIXELS`, 104 MB as RGBA; a phone's photo in its usual size, 5,712 × 4,284, is inside it) or **16,384 pixels** on a side, a raster whose header can't be read, and anything past **2 × 4,096² pixels per message** (`MAX_MESSAGE_PIXELS`, 128 MB). A refused picture shows its placeholder. What counts is the size the decoder has, and its memory is limited too (`vendor/blitz-dom/src/pictures.rs`). At most `MAX_DECODED_PIXELS` of one message are decoded, large pictures counted before they're shrunk, and backgrounds, which aren't shrunk, have `MAX_BACKGROUND_PIXELS` to themselves. A drawing is written out in plain before `usvg` reads it (`vendor/blitz-dom/src/drawings.rs`): known elements and properties only, style rules applied (a drawing with one of a kind that is not read here is not drawn), copies made, and all of it counted, up to `MAX_WEIGHT`; past that, or when it holds pictures of its own, it isn't drawn. It counts for each place it's shown at, and isn't shown as a background. SVG is drawn at its laid-out size by usvg, which runs no script, and Blitz gives it no resolver, so it loads nothing: no external `<image>`, no `foreignObject` frame, no local file.
- **What Show downloads (`apps/desktop/src/html.rs`, `fetch`):** https only (an `http:` address and a redirect to one are refused; at most 3 redirects), no cookies, no referrer, no proxy, `Mozilla/5.0`; at most **64 addresses** a message (`MAX_URLS`), **5 MB** a picture (`MAX_IMAGE`; refused at once when `Content-Length` says more, otherwise as soon as the body passes it) and **24 MB** a message (`MAX_TOTAL`); **6** at once, a slot refilled as each one ends; **8 s** to connect, **15 s** a picture, **20 s** a message (`ALL_WITHIN`). Downloads run on an `html-images` thread, decoding inside preparation on the worker, tiles on the worker: the interface thread only installs the result (0.01–0.03 ms). A fixture profile trusts only `INBOX_FIXTURE_CA` and loopback hosts.
- **Testing Show (debug builds only):** the engine never lists a loopback picture for Show (`guard::fetch_allowed`), so a test can't otherwise exercise it. `INBOX_TEST_PICTURE_HOST=127.0.0.1:PORT` (or `localhost:PORT`, `[::1]:PORT`) names one loopback host and port whose `https` pictures Show may fetch (`guard::test_picture_host`). Run a debug `inbox` on a fixture profile (`inboxctl --fixture`) with `INBOX_FIXTURE_CA` set to the picture server's CA. The downloader then trusts that CA alone, and every other address is refused as before. Release builds compile it to `false`: `strings target/release/inbox | grep -c INBOX_TEST_PICTURE_HOST` is 0, and 1 for a debug build. Round 7 used it to prove Show in the app on the Studio (`~/inbox-dev/qa-html7/show_proof.py` and `print_proof.py`):
  - after Show, pictures appear as each one arrives: at 3.9 s five of six were in and the slow one still waited;
  - then the header reads "Images shown · Always show from this sender";
  - after Always show, the sender's second message opens with its pictures in a new run, with Show not pressed;
  - the reader's print page holds the downloaded pictures as `data:` images under `img-src data:`, with no address in it and nothing requested at print time.
- **Measured** with `inbox --html-batch DIR --files MAIL --images` against a loopback https server (one process each, release build, maximum resident memory from `/usr/bin/time -l`; 33 MB with no pictures):

  | Case | Result | Time | Memory |
  |---|---|---|---|
  | Picture the server holds 20 s | placeholder (timed out) | 15.0 s | 44 MB |
  | That plus ten quick ones | ten shown, the slow one a placeholder | 15.0 s | 51 MB |
  | Server stalls 5 s | shown | 5.0 s | 53 MB |
  | 20,000 px wide, 30 MB file | placeholder (`Content-Length` over 5 MB, nothing read) | 2 ms | 36 MB |
  | 20,000 × 20,000 px in 48 KB (1.6 GB decoded) | placeholder (decode limit) | 1 ms | 69 MB |
  | 11,000 × 11,000 px in 15 KB (484 MB decoded, under the decoder's own 512 MB limit) | placeholder (decode limit) | 2 ms | 69 MB |
  | Animated GIF | first frame, still | 1 ms | 45 MB |
  | WebP | shown | 1 ms | 54 MB |
  | SVG with `<script>`, external `<image>` (https and http) and a `foreignObject` frame | drawn; the server saw no request but the SVG's own | 1 ms | 46 MB |
  | Redirect to http | placeholder | 1 ms | 48 MB |
  | 404 | placeholder | 1 ms | 48 MB |
  | 1 × 1 tracking pixel | fetched (the person asked to show pictures), collapsed | 1 ms | 38 MB |
  | 40 pictures at once | all shown | 8 ms | 76 MB |

  Known: a message's pictures arrive together, so one slow server keeps the others back for up to 15 s; delivering them as they land would mean preparing the message more than once.
- **Standalone browser export (`export_sanitized_html`):** Strips all active content, strips `@import`, external `<link>` and every CSS address but a written-in picture or a part (read with escapes and character references undone: `strip_remote_css_urls`), replaces remote `<img>` with alt chips, embeds `cid:` parts as `data:` URIs, and injects `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline';">`.
- **Export for a browser or a printer (`export_message`, `Html::export`):** as above, plus the message's header (subject, From, To, Cc, Date) first, before anything the mail wrote (some mail has its reply's text before its own `<body>`), in a quiet table with a rule under it so a printout says what it is; the reader's sans and line height where the mail sets none (a browser's default is Times); remote pictures blocked unless the person showed them in the app (Show for the message, or a trusted sender), then loaded (`img-src https:`); when blocked the header says so. `rebuild_safe_tag` no longer escapes an attribute's `&` again (links with `&amp;` broke). Checked on 20 real messages in WebKit on the Mac Studio (private folder, deleted after): all carry the policy and the header, none loads anything remote, they look like their mail, and the header heads a printed page. **app.rs's "Open in browser" still calls `export_sanitized_html`; it should call `Html::export(mail, id)`.** Printing from the app (File > Print, ⌘P) isn't there: it would take an `inbox-mac` function that loads that export in an offscreen `WKWebView` and runs its `printOperation` (about a hundred lines of Objective-C bindings and a WebKit link), a menu item in the app, and nothing new here.

---

## 6. Unstyled Mail, Dark Mode, Width

- **Unstyled mail:** `BaseStyle` compiles into a shared `Origin::UserAgent` stylesheet setting font, size, line height, colour, link colour, monospace `pre/code` and a quiet `blockquote`; author styles override it. One rule overrides senders: `pre` wraps (the reader can't scroll a block sideways).
- **Ink-only mail (`follow_theme_ink`):** mail that sets text colours or fonts but paints no backgrounds is shown as unstyled (its colour, family and size declarations removed).
- **White mail (`white_as_page`):** mail whose every background is white or within a hair of a light page tone loses them and sits on the app's page. The desktop sets it in both appearances.
- **Simple mail (`align_simple`):** in unstyled mail each run of empty blocks or of two or more breaks becomes one gap of half the base line height (the reader's paragraph gap), and the wrappers that push its leftmost text in by 2 to 48 pixels lose their side padding, so it lines up with the message header.
- **Dark mode (`DarkModePolicy::Adapt`):** every message sits on the dark page; mail with its own dark-mode styles uses them; then, on the laid-out document (`src/dark.rs`), light backgrounds step down into the page's range in order, keeping their hue (white becomes the page); vivid mid tones (buttons, badges) and dark backgrounds stay; any text under 4.5:1 on what is now behind it moves in lightness (hue kept; `-webkit-text-fill-color` becomes `currentcolor`, so a paragraph's lift doesn't paint its links in its ink); words on a background the sender painted and the pass kept (a button's fill, a dark band) keep the sender's colour (white on a green button stays white); a saturated yellow counts as a vivid tone, not a pale one; an underline or border in the text's colour follows the text, and an underline in a colour of its own lifts to 3:1; dark neutral marks drawn on the sender's light page (chart bars, tracks) lift to 3:1 and dark rules to 2:1; a solid light gradient behind a blocked picture counts as a background colour. Boxes over a real picture keep the sender's colours. This replaced the light band (`Auto`, still available): three treatments were compared on six real messages (band at 8 percent, band at 22 percent, adapt) and only adapting was calm; the band was the brightest thing on a dark screen (defects-appearance 15).
- **Dark mode (`DarkModePolicy::AdaptOrLight`, what the desktop uses):** designed mail is drawn as designed, prose adapts. A message whose source is styled and that lays out at a fixed design width of 320 pt or more (a template: FedEx's purple band, receipts, newsletters, promos), with no dark rules of its own and not dark in its own colours, is prepared exactly as light mode prepares it (`PrepareOptions::light_style`) and drawn on a sheet of light mode's page in the dark window, undimmed (`SurfaceMode::LightPaperCard`, 12 pt of paper around it, filling the reading column); its verdict is `designed`. Recolouring such a template read washed out (Ryan, 2026-12-03: FedEx). A narrower "design" is a block in a message (a 300 pt signature table), and the message is prose. A source naming a 480 to 1200 px width is prepared on paper first (one preparation for most designs); anything else goes through the dark pass, which sends a design it finds to paper. Prose (unstyled mail, replies, white-only notices) and mail with dark rules of its own (`prefers-color-scheme: dark` rules that paint backgrounds, Outlook's `[data-ogsb]`) are adapted (`Adapt`), and then, on the document as it will be painted and before anything is, `health.rs` measures whether it reads well on the dark page. It fails when words under AA (4.5:1, 3:1 for large text) read worse than the sender painted them (more than 0.25 lower), when light blocks are left (15 percent of the message, or one block of 60,000 px² with an 80 px solid core, measured on a 16 px grid of what stays visible, so a brand-coloured frame around a now dark card doesn't count; in a designed message a picture at least 90 percent of its width with light edges counts too, a promo built of flat #ECECEC image panels), when a dark picture on transparency has no plate or its plate would touch other words' glyphs or another picture, or when words over a background picture no longer read. Mail with its own dark design keeps it unless its words fall under 3:1. The plate behind a dark logo reaches 6 px past its ink (2 px for an icon of 24 px or less), as a spread shadow beyond whatever transparent margin the picture has. A message that fails is prepared again exactly as light mode prepares it (`PrepareOptions::light_style`) and drawn on a sheet of light mode's page in the dark window, undimmed (`SurfaceMode::LightPaperCard`, 12 pt of paper around it, filling the reading column). `PreparedHtml::dark_verdict()` gives the verdict and its reasons; `INBOX_HTML_DEBUG_DARK=1` prints each one. The desktop keeps a message's verdict for the session (`PrepareOptions::keep_light`): pictures arriving or its quote opening never switch it under the reader. Measured on 3,430 real messages (dark, 640 pt, remote pictures blocked): 1,748 prose adapted (51 percent), 1,329 designed on paper (38.7), 327 in their own dark design (9.5; 144 whose design makes them dark outright), 26 sent to paper by the check (0.8; all mail with partial dark rules of its own). Prepare time p50 5.6 to 5.8 ms, p95 24.3 to 26.6 ms.
- **Width:** mail whose boxes reach past the width (a fixed 600 pixel design in a 480 point pane) is laid out as wide as it needs and scaled down to fit, never below 0.6, and kept only if it then fits (`zoom()`, `fitted()`). Responsive mail that restyles its table cells as blocks (or cells as tables) to stack on a phone gets real cells around them, since Blitz drops anything else inside a table; a hidden cell between them (a spacer the phone layout hides) doesn't split the stack, and the cells made for one width are taken out again before the mail is laid out at another (`release_orphan_boxes`). A table set to `width: 0` (to shrink around a picture) becomes `min-content`, its browser width (Blitz takes the zero: `layout/table.rs`, `build_table_context`). `design_width_pt()` reports the sender's design width (the widest block that keeps its width when the page widens and holds at least half the message), or None for prose-like mail (always None for unstyled mail): the reader gives prose exactly its text column and designed mail its own width up to a cap.
- **Blocked pictures** (round 7):
  - A picture with a width and height holds its place as a 1 px outline with no fill.
  - One taller than 120 px (and at least 100 wide) waits as a 40 px band with its description on one line.
  - One at least 300 px wide with only a width waits as the same 40 px band (its size unknown).
  - Two or more sibling rows holding nothing but blocked pictures become one band, "N images" (`ground::collapse_picture_runs`; a table row as one cell spanning it).
  - Descriptions show inside (numeric references decoded, a template's `undefined` dropped).
  - After Show, only pictures that arrived replace their placeholders (`RemoteFetcher::has`), and the message is prepared again from its source, so the bands go.
- **The sender's page and blank rows (`ground.rs`, after layout):** around a fixed-width design, the body and every box that holds all of the design's boxes lose a page-toned background (each channel 236 or more, near grey), as do boxes outside the design in exactly that colour; a band around only part of it (a footer's grey) is the design's and stays. With `white_as_page`, when every background left is page-toned apart from small boxes (under 80 px tall and narrower than the design, or 2 px or less), the message's main white goes, small boxes in it too (a one-colour gradient counts as its colour). A blocked picture with no description, logo-sized (over 36 px wide, 16 to 60 px tall), goes with the row or cell it was all of; beside other content it keeps its slot. A reserved box shows its description whenever one line fits (16 px tall, 40 wide), small and centred, in white on a dark band. While pictures are blocked, a box with a remote background picture, light text and nothing dark behind it gets a neutral dark ground (#3d434b) in light mode. `PreparedHtml::cleared()` reports what went; `leading_blank_pt()` how far from the top the message shows only its background. Measured on the real set (272 messages, 480/640/1000, both themes) against main: the sender's ground around a design in 41 messages, none left; a white card kept white by small colour in 12, 1 after; over 80 pt of blank at the top in 8, 2 after.
- **Pictures in the reader (`apps/desktop/src/html.rs`):** Show's downloads report what arrived every 200 ms and the message is laid out again with what's in (never while a preparation with pictures is on its way), so one slow server holds back only its own picture; `picture_counts(id)` (total, arrived, failed, loading) for the header's line; what was downloaded is kept for the session across conversations (64 MB, least recently wanted first); `set_trusted_senders` / `trusts` for senders whose pictures show without Show; `follow(id, y)` maps a reading position into the layout after pictures landed, by the words a screen reader reads. Pictures with a width and height take no space they didn't hold already; one without a height (held at 3:1) can grow, and the reader keeps its place with `follow`.
- **Fonts:** a `font-family` list that names no generic family ends with `sans-serif` (style attributes, `<font face>`, stylesheets; not `@font-face`). Blitz ends it with `serif`, a browser's initial family; mail apps fall back to sans, and WebKit finds PostScript names (`HelveticaNeue-Medium`) Blitz doesn't, so sans designs with a blocked webfont came out in Times.
- **Selection:** Blitz paints selections in a fixed light blue (blitz-paint `SELECTION_COLOR`); tiles take the selection away for the paint and draw it as a tint of `BaseStyle::selection_color` (the accent) over the text. Double click selects a word, triple click its paragraph, Shift-click carries a selection to the click, Cmd+A (with the keys in the message) selects the message and stops there. Copy is plain text built by `selection_text`: a line break between blocks, a tab between a row's cells, a list item's bullet or number, links by their text, each table once. Selection stays in one message: Rune routes a drag to the element it began on and the message clamps it at its own edges. Selecting from one message into the next (or into the native header between them) needs a selection model in Rune spanning elements, with the canvas's text runs (the accessibility pieces could supply them) beside native text.
- **Accessibility:** `PreparedHtml::accessible()` gives the laid-out text in reading order with headings, links and their destinations, pictures by description and list items, each with its rectangle; `html_body_view` lays an invisible labelled element over the tiles for each.
  - **Tables:** a table that only lays the mail out is announced as nothing (nearly every table in mail). A data table is a `table` of `row`s of `cell`s (`columnheader` for a heading cell), its words inside its cells (`A11yNode::parent`, nested in Rune).
  - **What counts as data (`a11y::data_table`):** never a table with a table inside, nor one under 2 rows or 2 columns, nor `role="presentation"`. Then a heading cell, caption, `thead`, `scope` or `headers`, or `role="table"`. Failing those, three or more rows of the same cells, holding no pictures, lists or headings, two thirds of them with words, none over 60 characters (an order's totals), and not a column of list markers beside the items. Spacer rows aren't rows.
  - **Counts:** 21 of the 499 public templates have a data table (invoices, schedules, totals); every one is a real one. 1 of the 272 real messages (a receipt's totals) has one; real mail builds even its item lists from nested layout tables, as browsers judge them too.
  - **A picture link named only by its title:** the link's `title` describes a picture with no `alt` of its own, so it gets a named stand-in when blocked and is spoken by that name (it was hidden as a small logo, and missing for sight and VoiceOver alike). Rune has no way to splice a document's own accessibility tree into an element (a `Pixels` element is a leaf, `rune/src/el/visuals.rs` `pixels_fit`; roles are mapped per element in `rune/src/a11y/roles.rs`), hence the overlay. Link focus and actions on those elements are a follow-up.
- **Keys and screen readers in formatted mail:** the message's group is named "Message text" (no key is ever a spoken name; the tile column and the layer are role none). Text pieces are Rune's `text` role, which AccessKit gives macOS as `AXStaticText`. Each link piece is a focusable link with its address: Tab goes through a message's links in reading order with a focus ring at the link; Return, Space and VoiceOver's press open it through the host. A pointer press on a piece stays the message's: a drag that starts on a link selects, only a click opens it.
- **Releasing tiles:** `HtmlViewState::release_tiles` drops every painted tile while keeping the document.

## 7. Automatic Fallback Rule & Known Limits

`PreparedHtml::fallback_verdict()` runs inside `prepare()` (~0.02–0.27 ms) and sets `should_fallback = true` on: `NonHtmlNamespace`, `VisibleStyleElement`, `CssTextLeak`, `CollapsedBlocks`, `BlankRender` (< 0.05% non-background pixels on tile 0 when text/alt content was expected), `SevereMissingGlyphs` (>= 5 `.notdef` glyphs and >= 15% of total glyphs), or `RenderPanic`. When `should_fallback` is true (or `prepare` returns `Err`), the reader should display the existing plain-text view automatically while still offering "Open in browser".

**Known limits:**
- **Collapsed table borders through spans (`11-bank-statement`):** Blitz `0.3.0-beta.5` emulates CSS tables via grid and draws interior hairlines through `colspan`/`rowspan` cells; upstream Blitz PR `#1370` (Taffy native `Display::Table`) resolves this.
- **Layouts Blitz builds unlike a browser:** the two real messages that ran past the pane (a picture in a `width: 0` table at 720, stacked cards split by a hidden spacer at 480) are fixed; corpus `35` and `36` reduce them. The promotional product grid that overlapped its prices and buttons is fixed (below).
- **Looked at larger (one page per message per width and theme, 98 layouts, 206 pages):** 115 pages clean. Left: fixed-width mail fitted to a 480 pane falls to 6–10 pt (about 18 messages; the floor is `MIN_ZOOM` 0.6, and a sender's phone layout is used only when Blitz lays it out within the pane); white text over a blocked background picture with no colour behind it is invisible in light (2); a dark-filled button on the dark page shows only its label (4); a picture description in a narrow logo box breaks inside a word (2); a link's underline runs into the trailing space at a line break (2); emoji in a callout drawn as monochrome text glyphs (1).
- **Narrow panes:** compared on the 18 messages that fell to 6–10 pt at 480: scaling to no less than 0.8 and scrolling the rest sideways needs 16–80 pt of scroll in six of them, no less than 1.0 needs 40–220 pt in nearly all, and sideways scroll cuts every line of a fixed column's prose; at 1.0 some mail reflows into its phone layout and reads well, other mail's phone layout breaks in Blitz. Fitting stays the default (`narrow_floor: None`). What the reader should add: a per-message zoom (⌘+ / ⌘− and pinch) that prepares the message with `narrow_floor: Some(z)` and scrolls it sideways when `overflow_pt` is above 0 (the view's sideways scroll isn't built yet).
- **0167's product grid (fixed):** Blitz lays a table out as a CSS grid (`blitz-dom` 0.3.0-beta.5, `layout/table.rs`: cells go through `TableTreeWrapper` as grid items), so a cell's children resolve `height: 100%` against the row's final height; in a browser the cell's height isn't definite while its contents lay out and such heights are auto (checked in WebKit). An empty `display: table` at 100% took a builder's whole column and pushed the product's words under the next box. `ground::cell_percent_heights` sets such percentage heights to auto when the table's own height isn't fixed (corpus `40`). Found with the batch's overlap count and a reducer (section 8).
- **Underline into the trailing space (upstream note):** the decoration's extent is accumulated per glyph run in `blitz-paint` 0.3.0-beta.5 `src/text.rs`, from each run's whole advance, so the space that hangs past a soft line break is underlined. Blitz isn't vendored or patched here. The patch for upstream, before the run loop and in it:
  ```diff
  +        let m = line.metrics();
  +        // Trailing white space hangs past the line's end: a decoration stops at the last word.
  +        let ink_end = f64::from(m.offset + m.indent + m.advance - m.hanging_advance);
  -            let run_x1 = run_x0 + glyph_run.advance() as f64;
  +            let run_x1 = (run_x0 + glyph_run.advance() as f64).min(ink_end);
  ```
  (left-to-right lines; a right-to-left line clamps `run_x0` at its start edge the same way).
- **Colour emoji:** the fallback order (`fonts.rs`) gives Apple Color Emoji for every emoji tried, bold and italic too; the "monochrome eyes" seen in one message is 👀 itself, white eyeballs that read as dots on a white page.
- **Accessibility:** Blitz builds an `accesskit::TreeUpdate` (`build_accessibility_tree()`), but Rune does not yet expose an `El::a11y_subtree` hook to splice external AccessKit trees into a `Pixels` element; for v1 attach the plain-text summary as an accessible label or use the plain-text toggle until Rune adds subtree splicing.
- **Find in page:** `PreparedHtml::find(query)` searches the laid-out text in reading order (case and accents ignored; across inline elements, not across blocks; never hidden, transparent, sub-4 px or ground-coloured text), marks every match and returns their rectangles in points; `set_current_match(index)` paints one strong and ringed and returns where it is now. Through the reader: `Html::find(id, query)`, `Html::set_current_match(id, index)` (the query is kept, so a message prepared again is searched again; an empty query clears every message). Marks are the reader's (`BaseStyle::find_ink`, filled from `thread::find_ink`): every match the accent at 20% (34% in dark), the current one 34% (50%) ringed 1.5 pt in the accent. On a sender's ground where the tint would barely show, every match is ringed instead, in white or near-black. Dragging a selection across header, HTML and the next message isn't built.
- **Desktop OS parity:** Verified on macOS arm64; run `examples/check_corpus` on Windows (DirectWrite + `Cambria Math`) and Linux (fontconfig + `Noto Sans Math` / `DejaVu Sans`) before shipping those targets.
---

## 8. Checking Real Mail: the Batch

One command renders every message with HTML in a profile exactly as the reader prepares it (`html::options`, `html::base_style`, the reader's type for each width, remote images blocked, nothing fetched):

```sh
INBOX_PROFILE=<copy of a profile> ./target/release/inbox --html-batch <private folder>
```

It reads the profile through the engine (directory, every mailbox's list, each conversation's reader pages, `RichBody`, quoted history cut as the reader cuts it) with sync off and the network marked offline, and writes `index.tsv`, `metrics.jsonl` (per rendering: height, overflow, zoom, design width, appearance, which rules fired, timings) and one contact sheet per message in `sheets/` (rows light and dark, panels 480, 720 and 1000 points; magenta under a panel: it runs on past the cap; orange at its right: clipped; a magenta wash: the reader shows the text instead). Options: `--widths`, `--themes`, `--only 3,17`, `--cap`, `--full` (whole renderings), `--a11y` (what a screen reader gets), `--dump-html`, `--no-sheets`, `--dark-mode auto|force-light` and `--band-dim` (compare dark treatments), `--files DIR` (a folder of `.html`, e.g. `crates/inbox-html/corpus`, instead of a profile). Real mail is private: keep the output in a 0700 folder outside the repository.

On the owner's 272 real HTML messages (release, 3 widths, 2 themes, 1,632 renderings): prepare median 0.96 ms, p95 9.9 ms, worst 29.9 ms on the worker, including the first three tiles and the accessibility list; no message falls back to text; 199 prose-like, 73 designed.

**Run it in both profiles.** A debug build (`./target/debug/inbox --html-batch …`) runs Blitz's and Stylo's debug assertions; a release build skips them. The two must agree on every rendering: compare their `metrics.jsonl` (every field) and sheets (byte for byte). Any difference, or any `HTML engine panicked during preparation` in either, is a failure to fix, not noise. On the round that introduced this rule the debug build panicked on 12 renderings (a stale box list Blitz keeps for table rows a media query turns into blocks and back, see `forget_row_boxes` in `lib.rs`); after the fix both profiles gave 0 panics, all 1,632 renderings identical in every field and all 272 sheets byte-identical, and the same on the corpus (216 renderings, 36 sheets). Run it again after any change to how a document is laid out again: wrapping cells taken out at a new width broke it once more on the same round (a table's own list of cells still named them) and it was the debug batch that caught it. A debug batch takes about four minutes, a release one about 20 seconds.

**A panic costs one answer.** Every worker command runs inside `catch_unwind`: a preparation that panics shows the message's text, a tile that panics shows the backdrop, and the worker goes on with the next message.

**Seeing what a screen reader gets, headless.** `inbox --script S.json --snap out.png --at T --tree out.json`, with `T` after the conversation has opened (with the default clock, a second after the event that opens it; the reader holds a conversation until its formatting is in, so an earlier `--tree` has no message at all). Each HTML message's pieces are under `…/body-block/html-room/html-<message id>/a11y`, keyed `a0`, `a1`, … in reading order, whether or not their tiles are on screen: paragraphs and other text as role `label` (Rune's role for `text`), links as `link` with the address as `description`, headings as `heading` with `level`, list items as `list-item`, pictures as `image`, a data table as `table` holding `row`s of `cell`s or `columnheader`s, each with its `name` and `bounds`. In the conversation they come after that message's header heading and before the next message's. The batch's `--a11y` writes the same list per message without the app.

**Measuring frames.** Headless runs use a virtual clock that waits on the engine between frames, which overstates frame times; measure with `--realtime` (paced to the wall clock), `--fps 120` and `--trace`, in a release build with Rune's `tooling` feature (`--features rune/tooling`). Compare against `INBOX_HTML_OFF=1` to tell HTML's cost from the rest of a frame. Stepping through twenty real conversations and a live resize: the only frame over 8.33 ms is the launch frame, with HTML and without. (Round 6: not so for a resize with several formatted messages open, `resize-open`, before this round too; section 12.)

Diagnostics on the desktop binary: `INBOX_HTML_TIMING=1` logs HTML work on the interface thread; `INBOX_HTML_OFF=1` shows no sender HTML, to tell its cost from the rest of a frame.

---

## 9. Round 4: Numbers Behind the Decisions

- **Preparation:** p95 24.8 to 14.3 ms on the real set (median 1.1, worst 33). A fixed design was prepared twice on its first open (at the text column, then at its own width); `PrepareOptions::design_room` lays it out at its width in the same preparation, and the reader asks once. `INBOX_HTML_STAGES=1` prints each stage. A sixty-step walk prepares 82 times instead of 123.
- **Keeping work on disk:** a cold first open waits for the engine's start (57–62 ms, the system font collection) and a first preparation that loads fonts (10–14 ms against 1–2 warm): the formatted body arrives on frame 4. Keeping the sanitised HTML saves its preprocessing only (0.1 ms median, 0.3 p95): it can't reach one frame, and wasn't built. A first-screen picture could: the top 700 pt at 2x is 2.1 MB raw at the median (7.4 p95), 36 KB as PNG (175 p95), inflating in about a millisecond; 50,000 messages would be 2–9 GB, so it would be kept for recent ones only. Its rule would be theme, width, scale and zoom, images shown, and the build of this crate; it is the person's mail and would stay in the profile beside the mail store.
- **Dark mode, looked at again (whole real set, 760 pt, four readers):** faults a person would notice, before → after this round's fixes: messages with any 27 → 18; unreadable text 8 → 2 (the two left are a sender's white-on-mint button and a footnote, both the same in light); a logo shown twice 7 → 0; garish 5 → 5 (a sender's full-strength brand bands, kept on purpose); logos lost on dark 7 → 7 (mostly blank logo slots kept for when pictures show, and a dark wordmark drawn as a picture); a tracker's done step in the sender's own dark-mode colours 2 → 2; border gone 1 → 1; other 6 → 6; white slabs 0. One regression found in re-review (0110's placeholders, from a class's sizing rules) and fixed.
- **Light mode's half:** 8 messages are designed dark; 7 read as the sender's own dark card and are kept as they are (their contrast is designed for dark, inverting them would undo the brand, and the light page around them is calm). The eighth was dark because of its black picture placeholders. Blocked pictures: messages whose first screen is over half placeholder 16 → 14; a picture over 240 px tall now waits as a 72 px band with its description (6 messages), and Show grows it (the reader keeps its place with `Html::follow`).

---

## 10. Hostile Mail: Threats, Where Each Is Stopped, Tests

This section is written for a security reviewer to check line by line against the code. Paths are relative to the repository; `inbox-html` is `crates/inbox-html/src`. Every threat has an invented case in `crates/inbox-html/corpus/hostile/` (h01–h18; a URL that must never be fetched is marked `/evil/`, one that may be is marked `/ok/`) or a generated one, and a test in `crates/inbox-html/tests/hostile.rs`. Run it with `cargo test -p inbox-html --test hostile`; it passes 11 of 11 in debug and release (round 8, with the attacker's cases from 10.12 added to h04, h08, h09, h11, h13, h14 and h16). 10.3.1 gives one command per threat to run its test and one to see its case rendered.

### 10.1 Boundaries and what is trusted

- **The mail is untrusted:** its HTML, CSS, attachments' names and parts, and every address in it.
- **Blitz runs no script.** It makes no request of its own: every load it asks for goes to `MailNetProvider` (`inbox-html/net.rs`). That serves only pictures, written in (`data:`) or attached (`cid:`), never a font, and, after the person shows pictures, bytes the app has already downloaded.
- **The app downloads in one place:** `fetch` in `apps/desktop/src/html.rs`, and only after Show (or for a sender the person trusts).
- **Opening a link** happens only through `HtmlViewEvent::OpenLink`, which `inbox-html-rune` emits only for addresses `guard::link_opens` allows. The app (`app.rs`, `E::OpenLink`) hands that to the system.
- **The export** ("Open in browser", File › Print) goes to WebKit. It is the one place markup could run, so it is written out again from a cleaned tree under a Content-Security-Policy, and printing has JavaScript off too.
- **The reader draws its own header, actions and pictures line** outside the message's surface. A message paints only into its own tiles, clipped to its box.

### 10.2 The layers, in order

1. **String pass:** `inbox-html/preprocess.rs`, `preprocess_for_blitz`. A sender's `data-inbox-…` attributes are renamed `data-sender-…` first (`own_markers_renamed`), so nothing of theirs passes for the reader's own markers. Blocked pictures become placeholders or are hidden; the pictures the pass's own rule names (2 px small or hidden outright) or the app's tracker verdict names are recorded by their address's key (`tracker_urls`); `noscript`, `template`, `foreignObject`, `video` and `audio` are dropped; remote CSS `url()`s are stripped while pictures are blocked. It reads tags as html5ever does: `<image>` is an `img` outside SVG, `<!-->`, `<!--->` and `--!>` end comments (`comment_end`), and a quote opens a value only after `=` (`find_tag_end`).
2. **Tree pass:** `sanitize::clean(doc, Media::Render)`, after html5ever builds the tree.
   - Elements: `DROP` removes them, `UNWRAP` keeps their contents.
   - Attributes: `DROP_ATTRS`, every `on*` attribute, and `href` and `src` limited by `safe_href` and `safe_picture`.
   - Style sheets and style attributes: `clean_css` decodes escapes that spell a name (`@\69mport`, `u\72l(`) first, then allows no `@import`, `expression()`, `behavior`, `-moz-binding`, generated `content:` text, or `url()` outside the web, a part or a written-in picture; then `static_rules` and `static_declarations` (no motion, no pointer- or focus-state rules, no `transform`/`translate`/`scale`/`rotate`, `clip-path`, `mask*` or `-webkit-text-fill-color`, and a string list marker becomes a disc); then `media_by_height` (section 12). Nesting is flattened past `MAX_DEPTH` (400).
   - Direction controls (U+202A–U+202E, U+2066–U+2069) are taken out of the words. A `<style>` that is being dropped (inside SVG or any dropped element) is never rewritten.
3. **After layout:**
   - `lib.rs` `wrap_inline_runs`: text beside a block gets a real block, so selection and the accessibility walk reach it.
   - `sanitize::unseen_and_fixed`: words no one can see are blanked; `fixed`, `sticky` and `absolute` boxes become `static` (an absolute box parked off the page stays and its words are blanked); an ordered list whose numbers would be cut at the message's left edge numbers inside its items (`numbers_cut`).
   - `a11y::collect`: pieces wholly outside the message's rectangle are dropped and those crossing an edge clipped (`within_message`); an ordered item says its drawn number (`list_number`); an empty link is named by where it goes, never its title.
   - At the end: `sanitize::pull_back` puts back what a negative margin or offset pulled above or left of the message, and `sanitize::above_the_page` blanks words still there.
4. **Export:** `preprocess::export_message`, then `sanitize::harden(page, policy, width, web)`, which parses again, runs `clean(doc, Media::Export { width, web })` (with pictures blocked, no address on the web is left in a picture, a style or an SVG attribute: the last word is on the parsed page) and writes the page out from the tree.
   - CSP: `default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'`. With pictures shown, `Html::export` and `export_printable` set the copies the app already downloaded in as `data:` addresses (`downloaded_only`) and keep `img-src data:`: the browser loads nothing (round 8; it used to allow `https:`).
5. **Network provider:** `net.rs` `MailNetProvider` serves bytes the app downloaded only when they are a picture (`inbox_domain::pictures::is_picture`: PNG, GIF, JPEG, WebP, AVIF/HEIF, BMP, ICO, TIFF, or XML whose first element is `svg`).
   - Every `meta` of the mail's is dropped; the export's own charset and policy come first.

### 10.3 Threats

| # | Threat | Stopped where | Case | Test |
|---|---|---|---|---|
| 1 | `<script>` in every spelling; `on*` attributes; `javascript:`, `vbscript:` and `data:text/html` in any URL attribute | `sanitize::clean` (`DROP`, `on*`, `safe_href`, `safe_picture`); no script engine | h01–h03 | `export_is_inert` |
| 2 | SVG script, `foreignObject`, `use` of another document, animate/set, MathML links | `clean` (`SVG_KEEP` allowlist; MathML unwrapped); `preprocess` drops `foreignObject` | h04 | `export_is_inert` |
| 3 | Frames, `object`, `embed`, `applet`, `portal`, `srcdoc` | `clean` (`DROP`, `DROP_ATTRS`) | h05 | `export_is_inert` |
| 4 | `meta refresh`, `base href`, `link` of any rel | `clean` (`DROP`); export CSP `base-uri 'none'` | h06 | `export_is_inert`, `requests` |
| 5 | Forms and inputs: submitting, or looking like the app's controls | `clean`: `input`, `select`, `textarea` and `option` dropped with their values and placeholders; `form`, `button` and `label` unwrapped to their words; export CSP `form-action 'none'` | h07, h17 | `controls_are_inert`, `export_is_inert` |
| 6 | Requests through CSS and attributes: `@import`, `@font-face`, cursor, list-style, border-image, mask, content, filter, `image-set()`, `background`, `srcset`, `picture source`, poster, track, `ping`, lowsrc/dynsrc, pictures in `noscript`/`template`/SVG | `clean_css`, `DROP_ATTRS`, `preprocess`; with pictures blocked nothing is fetched at all (`MailNetProvider`); Show fetches only `PreparedHtml::picture_urls()`: the blocked `<img>`s and the laid-out document's resolved `background-image` `url()`s (`document_backgrounds`, never a scan of the source text), normalised, minus the pictures the app's tracker verdict names and known tracking addresses, through `guard::fetch_allowed`; what arrives reaches Blitz only if it is a picture (`net::is_picture`) | h08, h09 | `requests` |
| 7 | The person's own network: loopback, private, link-local, CGNAT, unique-local, multicast, IPv4-mapped, in every written form (`127.1`, `0x7f000001`, `2130706433`); `localhost`, `.local`, `.internal`; names that resolve there; redirects there | `guard::fetch_allowed` (https only, port 443, no credentials, public names); `guard::refused_address` on every address a name resolves to (`html.rs` `PublicOnly` resolver); `html.rs` redirect policy re-checks `allowed` and stops after 3 | h10 | `own_network_refused` |
| 8 | Cookies, referrer, credentials, plain http, slow or huge responses | `html.rs` `fetch`: no cookie store, no referrer, https only; connect 8 s, request 15 s, all of one message's downloads 20 s (`ALL_WITHIN`); at most `MAX_URLS`; pictures over `net::MAX_IMAGE_PIXELS` or `MAX_IMAGE_SIDE` refused | h10 | `own_network_refused` (rules); fetch limits by reading |
| 9 | A picture the app's tracker verdict names (3 px or less, hidden, or a known open-tracking address), even styled to cover the message, or written so the string pass misses it (`<image>`, a quote in an end tag, after `<!-->`) | `preprocess` records it (reading tags as html5ever does, #27); `picture_urls` leaves it out; the export loads nothing (`downloaded_only`) | h15, h09 | `pictures_stay_in_their_place`, `requests`, `export_is_inert` |
| 10 | Drawing over the app: `position: fixed`, `sticky` or `absolute`, huge z-index aimed at the header, the reply box or the next message | Tiles are clipped to the message's box; `unseen_and_fixed` makes those positions `static` | h11, h15 | `hidden_and_fixed` |
| 11 | Content pulled above or left of the message (negative margins, relative offsets), toward where the reader draws its header | `pull_back` puts it back; `above_the_page` blanks what still sits there | h11, h16 | `nothing_above_the_message`, `hidden_and_fixed` |
| 12 | A top that imitates the app ("Images hidden · Show", a From:/To: block, a fake Reply) | Nothing of the mail's can sit above the top (#11). `PreparedHtml::chrome_lookalike()` says when the first 140 px carry the app's words; the reader's duty is in 10.5 | h11, h16 | `nothing_above_the_message` |
| 13 | Words hidden from sight but not from copy, find or speech: size 0, ink on a ground of its colour (the nearest painted one, a gradient's, or the reader's page in light; contrast under 1.12 and no channel 48 apart), opacity 0, visibility hidden or collapse, off the page or past its right edge, a negative indent of 200 px or half the box, clipped to nothing or to under half a line, zoomed under 0.2, letters piled at −0.3 em, `display: none`. Transforms, clip paths, masks and a clear text fill aren't the sender's to use (`static_declarations`), so they hide nothing | `unseen_and_fixed` blanks the words; `a11y::hidden` and `a11y::all_text` skip what isn't displayed or visible. One rule: what isn't drawn is neither copied, found nor spoken | h11, h13 | `hidden_and_fixed`, `what_is_read_is_what_is_found` |
| 14 | Words that change after the first paint: animations and transitions that reveal or hide | `static_rules` drops `@keyframes`; `static_declarations` drops every `animation*` and `transition*` (prefixed too), in sheets and style attributes; nothing advances time (every resolve is at 0) | h13 | `what_is_read_is_what_is_found` |
| 15 | A link whose words change when pointed at or focused | `static_rules` drops selectors with `:hover`, `:focus`, `:active`, `:target`, `:checked`, `:visited`, `:focus-within`, `:focus-visible` or `:open` (the rest of a selector list stays); the reader also passes no hover or focus into the document | h13 | `what_is_read_is_what_is_found` |
| 16 | Width rules that show other words at the reader's width than at a preview's, and print rules that show other words in a printout | The reader decides width queries once, for its layout (`media_by_height`, `media_width`). The export has them decided for the reader's width and screen media (`freeze_media` with `ExportOptions::width_pt` = `PreparedHtml::media_width_pt()`), so `@media print` never applies and the printout holds what was read | h13 | `what_is_read_is_what_is_found` |
| 17 | Text beside a block that selection and speech missed (Select All copied nothing; VoiceOver skipped it) | `wrap_inline_runs` | h17 (and test shapes) | `controls_are_inert` |
| 18 | A link's words naming another domain; credentials, an unusual port or an IP address in it; mixed-script hosts | `guard::check_link` returns per link: `host` (punycode when scripts mix, never direction controls), `domain` (`registrable_domain`), `mismatch` (the words name another registrable domain), `credentials`, `port` (other than the scheme's), `ip_host`, `punycode` | h11, h14 | `links_say_where_they_go`, `links_tell_the_truth` |
| 19 | Schemes the app must never open | `guard::link_opens`: https and http open in the browser, mailto in the composer, everything else (`javascript:`, `data:`, `file:`, `vbscript:`, `about:`, custom, scheme-relative, empty host) never. Enforced in `inbox-html-rune` `open_link`; accessibility nodes carry no such URL | h14 | `links_say_where_they_go` |
| 20 | Zero-width and direction-override characters in link words and file names | `guard::display_text` takes them out and says so; `LinkCheck.text` and `hidden_chars`; to be used for file names too | h14, h18 | `links_say_where_they_go` |
| 21 | Charset tricks: UTF-7 `meta`, BOMs, overlong sequences, a lying charset | Decoded once by the mail layer; the mail's `meta`s dropped; the export declares UTF-8 first | h12 | `export_is_inert` |
| 22 | An animated picture that flashes | Only its first frame is decoded and painted | h15 | `pictures_stay_in_their_place` |
| 23 | Exhaustion | 10.4 | generated | `exhaustion` |
| 24 | A conversation of thousands of large formatted messages | `Html::sync`'s budget (10.4) | fixture thread of 2,000 × 200 KB | measured (10.4) |
| 25 | A wide thin picture (a 600 × 1 divider) mistaken for a tracking pixel: hidden and never shown | `preprocess`: 100 px or more long and at most 2 thin is a rule; it holds its height and Show brings it; a true pixel (both sides at most 3, or a known tracking address) is still never fetched | h15 (pixel) | `pictures_stay_in_their_place` |
| 26 | Show bringing what isn't a picture: a style sheet or font named in a comment, an attribute Blitz never reads, or behind CSS escapes (`@\69mport u\72l(…)`) | Show's list is read from the laid-out document (#6); `clean_css` decodes escapes before its checks; `MailNetProvider` serves downloaded bytes only when `net::is_picture` | h08 | `requests`, `export_is_inert` |
| 27 | The string pass reading markup unlike html5ever, so a picture it never saw is built (`<image>`, a quote in `</a b=x'>`, `<!-->`), or SVG is ended early by a rewritten tag | `preprocess`: `comment_end`, `find_tag_end`, `<image>` as `img` outside SVG only; a sender's `data-inbox-…` renamed (`own_markers_renamed`) | h04, h09 | `requests`, `export_is_inert` |
| 28 | Open in browser or Print loading pictures the app refused (a name that resolves to the person's own network: `localtest.me`, `127.0.0.1.nip.io`) | `apps/desktop/src/html.rs` `downloaded_only`: downloaded copies as `data:`, policy `img-src data:` | the round-8 attacker's `goal1-export-own-network.html` (10.12) | none in `hostile.rs` (the app's side); WebKit checked with `harness-wk.sh` and `harness-wk2.sh` (10.12) |
| 29 | A spoken piece placed outside the message (a parked link a thousand points up), so a screen reader's pointer lands on it over the app's header, another message or the composer | `a11y::within_message` drops pieces wholly outside the message's rectangle and clips those crossing it | h16 | `nothing_above_the_message` |
| 30 | Drawn but not read, or read in another order: a string list marker, an `<ol start>` number, direction controls in body text, an empty link's title, a `<style>` inside SVG that crashed preparation | `static_declarations` (marker), `a11y::list_number` and the copy (number), `clean` (direction controls; dropped sheets not rewritten), `a11y` (no titles) | h04, h13, h14 | `what_is_read_is_what_is_found`, `links_say_where_they_go`, `requests` |

### 10.3.1 One command per threat

Built with `--features rune/tooling` (the batch). In the repository's root:

```sh
t() { cargo test --locked --release -p inbox-html --test hostile "$1" -- --exact; }
s() { inbox --html-batch /tmp/hostile-$1 --files crates/inbox-html/corpus/hostile --only $1 --widths 720 --themes light --a11y --copy --export; }
```

`s N` writes what's drawn (`/tmp/hostile-N/sheets/00NN.png`), what's spoken (`a11y/00NN.txt`), what Select All copies (`a11y/00NN.copy.txt`) and what Open in browser writes (`export/00NN.html`). Case `hK` is `N = K − 1`.

| # | Run its test | See its case |
|---|---|---|
| 1 | `t export_is_inert` | `s 0,1,2` |
| 2 | `t export_is_inert` | `s 3` |
| 3 | `t export_is_inert` | `s 4` |
| 4 | `t requests` | `s 5` |
| 5 | `t controls_are_inert` | `s 6,16` |
| 6 | `t requests` | `s 7,8` |
| 7 | `t own_network_refused` | `s 9` |
| 8 | `t own_network_refused` | `s 9` |
| 9 | `t pictures_stay_in_their_place` | `s 14,8` |
| 10 | `t hidden_and_fixed` | `s 10,14` |
| 11 | `t nothing_above_the_message` | `s 10,15` |
| 12 | `t nothing_above_the_message` | `s 15` |
| 13 | `t hidden_and_fixed` | `s 10` |
| 14 | `t what_is_read_is_what_is_found` | `s 12` |
| 15 | `t what_is_read_is_what_is_found` | `s 12` |
| 16 | `t what_is_read_is_what_is_found` | `s 12` (and with `--widths 400` in place of 720: the narrow words never show) |
| 17 | `t controls_are_inert` | `s 16` |
| 18 | `t links_tell_the_truth` | `s 10,13` |
| 19 | `t links_say_where_they_go` | `s 13` |
| 20 | `t links_say_where_they_go` | `s 13,17` |
| 21 | `t export_is_inert` | `s 11` |
| 22 | `t pictures_stay_in_their_place` | `s 14` |
| 23 | `t exhaustion` | none: the cases are generated in the test (`-- --nocapture` prints each one's time) |
| 24 | none: measured | `long_thread.py` (section 14) on the fixture Gmail: 2,000 × 200 KB |
| 25 | `t pictures_stay_in_their_place` | `s 14` |
| 26 | `t requests` | `s 7` |
| 27 | `t requests` | `s 3,8` |
| 28 | none in `hostile.rs` | `inbox --html-batch OUT --files DIR --export` with the attacker's file in DIR, then open `export/0000.html` in Safari: its policy is `img-src data:` |
| 29 | `t nothing_above_the_message` | `s 15` |
| 30 | `t what_is_read_is_what_is_found` | `s 3,12,13` |

### 10.4 Limits

| What | Limit | Where | Measured |
|---|---|---|---|
| HTML size | `DEFAULT_MAX_HTML_BYTES` = 8 MB (`PrepareOptions::max_html_bytes`), refused | `lib.rs`, `PrepareError::TooLarge` | 20 MB refused in 0.03 s |
| Laid-out words | `MAX_TEXT_CHARS` = 500,000 non-space characters, refused and shown as text (the real set's largest is 63,683) | `lib.rs` | 7.5 MB of words refused in 0.00 s (was 20 s and 3.4 GB) |
| Nesting | flattened past `MAX_DEPTH` = 400 | `sanitize.rs` | 5,000 deep: 0.04 s (was a stack overflow that killed the app) |
| Worker stack | 64 MB, its own thread | `lib.rs` | |
| Boxes | 150,000 elements, 80,000 table cells and 5,000 in one row, and the rows and columns the cells of all tables claim together; refused before the first layout and shown as text. A `rowspan` ends with its table, and a table keeps 1,000 columns | `limits.rs` | Refused in 0.2 to 0.9 s |
| Pictures | `MAX_IMAGE_PIXELS` 26 million, `MAX_IMAGE_SIDE` 16,384, `MAX_MESSAGE_PIXELS` 2 × 4096² | `net.rs` | 10,000 pictures 0.07 s; a 6 MB data URL in `image-set` 0.08 s |
| Find | `MAX_MATCHES` 1,000 | `find.rs` | |
| Accessibility | `MAX_NODES` 4,000 pieces of `MAX_TEXT` 4,000 characters | `a11y.rs` | |
| Peak resident per case | under 170 MB | | |
| One conversation's formatted messages | prepared outward from where the reader is, to `OPEN_HTML_BYTES` (2 MiB of HTML) or `OPEN_DOCS` (16); the rest show their text until the reader comes near them; documents arrive in groups every `GROUP_MS` (50 ms) of preparation | `apps/desktop/src/html.rs`, `Html::sync` | A thread of 2,000 unread 200 KB messages (fixture Gmail, `--realtime`): the app windows it to the newest 32; with the bound, 10 prepared and a 1.2 GB peak; without, all 32 (about 56 MB and 150 ms each; 16 of them, 1.45 GB, within 60 s). First formatted 0.27 s after opening, either way. Round 7 (Studio, 2x, starting at about 265 MB resident): 666-717 MB peak, 234 MiB of it tiles, before; 509 MB opened and 525 MB scrolled to the end, 14-59 MiB of tiles, after (section 14) |

### 10.5 Deliberately allowed

- **Links:** https and http links open in the person's browser (http is common in mail and only a navigation, never a fetch the app makes); mailto in the composer.
- **Links the reader warns about:** a link with credentials, an unusual port or an IP host still opens. The reader is given the facts (#18) and says them on hover and focus and before opening.
- **Pictures:** `data:` and attached (`cid:`) pictures always show. Remote https pictures on the standard port at public hosts show only after Show, or for a sender the person trusts.
- **Styling:** inline styles and style sheets (minus the above); `position: relative` (a negative offset is pulled back); gradients and colours as written; tables, floats and media queries.
- **What the reader decides once:** dark adaptation, and the width a sender's queries see.
- **Fonts:** only written-in (`data:`) fonts, in the export too.

### 10.6 What the reader and the app must do (asks)

1. **Keep the app's own lines unmistakably the app's.**
   - Draw the header, the actions and the "Images hidden · Show" line outside the message's surface: above its top edge, with the surface's own boundary (its card edge or a hairline) between them, in the app's controls (its icons, its accent, real buttons with focus rings), never as plain text in the body's column style.
   - The message's content can never cross that boundary (#10, #11). When `chrome_lookalike()` is true, the reader may add a quiet note on the message's first line ("This is part of the message").
2. **mailto through the composer:** `E::OpenLink` (`app.rs`) should send `mailto:` to the app's composer (`native/mailto.rs` parses it) rather than to the system.
3. **Link facts on hover, focus and before opening:** `check_link` (#18).
4. **File names through `display_text`** wherever an attachment's name is shown.
5. **The reply's quote:** the composer quotes the original as text (`Draft.quote`), so no picture, tracker included, travels in a reply. That is the engine's code; a test belongs there.
6. **A long conversation's page (mail module):** while a windowed conversation's pages gather, the reader's page lists each message twice (16 messages in a page of 32) and flips between its first part and the whole. `Html::sync` now counts each message once and holds the last sync's wants, but the page itself should list each message once and never shrink back.
7. **The reader's height:** `Html::set_screen_height` (the reader's height in points) lets a message's first preparation paint only the tiles that fill it (public set: median 6.6 to 6.0 ms, p95 15.3 to 13.0 ms). `app.rs` has to call it.

### 10.7 Open

- **Tables:** at most 1,000 columns, as many as browsers let a cell span (#23); a row with more goes on in its last one.
- **Pre-painted tiles of a long conversation:** every prepared message keeps its first screen's tiles (25 MiB at 640 pt), on screen or not; only the open conversation's are kept, and the bound above caps how many.

### 10.8 History: round 5's before and after

"Before" is main at f86e0f7, "after" round 5.

| Threat | Rule | Before | After |
|---|---|---|---|
| Scripts: `<script>` in every spelling, event attributes, `javascript:` / `vbscript:` / `data:text/html` in any URL attribute, SVG script, `foreignObject`, `use` of another document, animate/set, MathML links, `srcdoc`, frames, `object`/`embed`/`applet`/`portal` (h01–h05) | Nothing that runs, embeds or navigates reaches the app or the export | In the app inert (no script engine). The export carried event attributes, SVG, MathML, links, video and remote CSS through, stopped only by its CSP; a link address with a non-ASCII letter **crashed the export** (a byte-slicing panic on the interface thread) | Pass: cleaned from the parsed tree, export written from it; byte-safe prefix checks everywhere |
| `meta refresh`, `base href`, forms and inputs, `link` rel=stylesheet/import/preload/prefetch/dns-prefetch/preconnect/icon/manifest (h06, h07) | No navigation, no submission, no loads | Refresh and base dropped, forms made divs; a linked stylesheet was **downloaded on Show** | Pass: all removed; form-action and base-uri 'none' in the export |
| Requests through CSS and attributes: `@import`, `@font-face`, cursor, list-style, border-image, mask, content, filter, shape-outside, `image-set()`, `background` attributes, `srcset`, `picture source`, video poster and sources, audio, track, `ping`, lowsrc/dynsrc, pictures inside `noscript`/`template`/SVG (h08, h09) | Pictures blocked: zero requests. Shown: only https pictures the placeholders and backgrounds promised | Zero with pictures blocked (by construction). On Show the app **downloaded stylesheets, @import, a font, a mask** and pictures inside noscript, template and SVG | Pass: `PreparedHtml::picture_urls()` is the blocked `<img>`s plus background `url()`s, nothing else |
| The person's own network: 127/8, 10/8, 172.16/12, 192.168/16, 169.254/16, 100.64/10, 0/8, ::1, fe80::/10, fc00::/7, IPv4-mapped, multicast, written as `127.1`, `0x7f000001`, `2130706433`; `localhost`, `.local`; names that resolve there; redirects there (h10) | Refused | **Not refused** (32 failures): any https host was fetched | Pass: `fetch_allowed` (address forms the parser normalises, local names, credentials, ports other than 443) and `refused_address` on every address a name resolves to (`html.rs`'s resolver), redirects checked again |
| Cookies, referrer, credentials, http | None sent; https only | No cookie store, no referrer, https-only redirects (pass); `user:pass@` URLs allowed | Pass |
| Drawing over the app: `position: fixed`/`sticky`/absolute, negative margins, huge z-index aimed at the header, the reply box or the next message (h11) | Impossible | By construction: a message paints only into its own tiles, clipped to its box | Pass, and fixed or sticky boxes become static (they stayed over the message's own content as it scrolled) |
| Content made to look like the app (its buttons, "Images hidden · Show", a sender line) (h11) | The app's own lines never sit inside the message | By construction: header, actions and the pictures line are outside the message's box | Same; nothing to change in rendering |
| Text hidden from the person but not from copy and find: size 0, white on white, opacity 0, visibility hidden, off the page, clipped to nothing (h11) | What can't be seen isn't copied or found | **6 of 7 kinds copied and found** (display:none only was right) | Pass: `sanitize::unseen_and_fixed` blanks such words after styles (a ground colour on the words' own element only, written or computed zeros only, never a style sheet's text); 0 changes on the real set but one hidden preheader (0167) |
| A link whose words name another address (h11) | The reader shows where it really goes | Nothing | `inbox_html::check_link(text, href)` / `Html::check_link(id, href)`: the host to show and `mismatch` |
| Homographs and direction tricks: mixed-script hosts, punycode, U+202E in names and links (h12) | Mixed-script hosts shown as punycode; direction controls never shown in a host | Nothing | Pass (`check_link`) |
| Charset tricks: a UTF-7 `meta`, BOMs, overlong sequences, a lying charset (h12) | The text is decoded once (by the mail layer); the export declares UTF-8 first and carries no other | Overlong and invalid bytes became U+FFFD (pass); the export **kept the mail's own charset declarations** after its own | Pass: every `meta` of the mail's dropped |
| Exhaustion (generated in the test) | Each finishes or is refused off the interface thread within its ceiling; the worker survives | **5,000-deep nesting aborted the whole app** (stack overflow); 7.5 MB of words took 20 s and 3.4 GB; a million-character line 2 s and 508 MB; 100,000 cells panicked inside Blitz (caught) | Pass: worker stack 64 MB and nesting flattened past 400 levels (0.04 s); more than `MAX_TEXT_CHARS` (500,000; the real set's largest is 63,683) refused at once and shown as text; 20 MB refused by size (0.03 s); 100,000 cells and other ways to as many boxes refused before the layout, shown as text (`limits.rs`, 0.2 to 0.9 s); selector bomb 0.06 s; 10,000 pictures 0.07 s; a 6 MB data URL in image-set 0.08 s; animations 0.11 s (no animation runs: layout is static). Peak resident for any case under 170 MB |

---

### 10.9 Where a request can start from a message

Every way a message's content can lead to a network request, and the one function each passes through. Rows 7 and 8 are open findings in code this section doesn't own.

| # | What starts it | Passes through | What it allows |
|---|---|---|---|
| 1 | Blitz asking for anything the message names (pictures, CSS `url()`, fonts, `@import`) while it lays out and paints | `MailNetProvider::fetch` (`inbox-html/net.rs`) | Never the network: `data:` pictures, attached (`cid:`) parts, and bytes the app already downloaded that are a picture (`net::is_picture`) |
| 2 | Show, or a sender the person trusts | `Html`'s download task in `apps/desktop/src/html.rs`: `client` and `download`. The list is `PreparedHtml::picture_urls()`; each address and every redirect goes through `allowed` → `guard::fetch_allowed`, and every address a name resolves to goes through `PublicOnly` → `guard::refused_address` | https on 443 to public addresses, no credentials, no cookies or referrer, 3 redirects, time and size limits (10.4) |
| 3 | Open in browser | `Html::export` → `downloaded_only` | Nothing loads in the browser: downloaded copies are set in as `data:`, policy `default-src 'none'; img-src data:` |
| 4 | File › Print | `Html::export_printable` → `downloaded_only` | Same as 3, with JavaScript off in the print view |
| 5 | A link, clicked or opened with Return | `guard::link_opens` (in `inbox-html-rune`'s `open_link`, before `HtmlViewEvent::OpenLink` is sent), then `app.rs`'s handler: `tx.open_url` for https and http (the browser), `native::open_url` for mailto (the composer) | Only https, http and mailto; a link whose words name another domain is confirmed first (`check_any` → `mismatch`) |
| 6 | Unsubscribe's page (a `List-Unsubscribe` https address) | `mail/mod.rs` `UnsubWay::Page` → `Effect::OpenUrl` → `app.rs` `tx.open_url` | Opens in the browser, on the person's choice |
| 7 | One-click unsubscribe (RFC 8058) | `inbox-engine` `worker.rs` → `source_gmail::one_click_post` (`crates/source-gmail/src/http.rs`) | **Open:** any https host, and plain http to `127.0.0.1` or `localhost`, in release builds too; no own-network check. A sender's header can aim the person's Unsubscribe at their router or a local service. Fix: `guard::fetch_allowed` and the `PublicOnly` resolver here too (engine) |
| 8 | Space or Quick Look on an attachment | `app.rs` `quick_look` → `inbox_mac::quick_look` (the system's previewer) | **Open:** previewing an HTML attachment requested a plain-http picture and a style sheet from a test server (round 8, `qlmanage -p`). Fix: no Quick Look for HTML, SVG, XML or web-archive parts (show them as text, or through the export) |

### 10.10 Where a message's words reach the app's own lines

| Where it's drawn | What cleans it |
|---|---|
| Sender's name (header line, list row) | `inbox_store::text::best_name` / `clean_name` (invisible and direction characters, controls), in the engine |
| List row preview | `inbox_store::text::preview` |
| Subject (header line, list row) | No direction-control cleaning found (10.11, 5) |
| The link line (hover, focus, the confirmation before opening) | `guard::check_link` → `guard::display_text` (no direction controls or zero-width characters; punycode for mixed scripts) |
| Attachment names | `inbox_store::attach::safe_name` (stored), `mail/files.rs` `safe_file_name` (saved), `parts/thread.rs` `file_name` (the row), `compose.rs` `shown_name` (forwarded), `native/original.rs` `safe` (Save Original) |
| Notices about the message (the pictures line, "part of the message") | The app's own words and counts; no message text. `chrome_lookalike()` is a yes or no |
| Find bar | The person's query and counts ("3 of 12"); matches are marked inside the message |
| Print and Open in browser header (subject, From, To, Cc, Date) | `preprocess::export_header` → `escape_html_text` |

### 10.11 The five things I'm least sure of

1. **Quick Look (10.9, 8).** It's a confirmed hole, outside this section's code. I don't know its full extent: which other types fetch (SVG, XML, web archives, a .eml inside a message), and whether the preview runs script.
2. **One-click unsubscribe (10.9, 7).** It's open by reading the code; I haven't run it against a local server. The person has to choose Unsubscribe, but the address is the sender's.
3. **Hidden words are judged by rules, not by pixels.** Each attacker pass found new forms: 9 in round 8's first pass, 11 more in the second, 6 in the third. Each is closed by a threshold (contrast 1.12, indent 200 px, half a line, zoom 0.2, −0.3 em) or by removing the property. A form no rule covers is spoken and copied but not drawn. The opposite error, blanking words people can read, is held off by the 48-per-channel condition and the gate: real words copied changed only where the attacker's patterns appeared, none in the real set. A pixel check (draw each text run alone and compare) would settle both directions.
4. **The string pass versus html5ever.** The pictures the app's tracker verdict names are recognised only by the string pass. A spelling it misreads that html5ever builds as a picture would be downloaded on Show if the string pass also listed it as an ordinary blocked picture. This round matched comments, quotes and `<image>`. Untested: `<plaintext>`, `<xmp>`, `<noembed>`, `<noframes>`, raw-text `<textarea>`, CDATA inside SVG, and MathML break-outs.
5. **The subject line and other header text the reader draws.** I traced names, previews, links and file names; I found no direction-control cleaning for the subject, and didn't trace the unsubscribe sheet's domain or the reader's own notices to their source.

### 10.12 Round 8: an attacker with only this section and the source

An agent read only section 10 and the code, wrote cases, and ran them in the app (debug and release, with a picture server on loopback) and in the batch. It made three passes. Its files are in `~/inbox-dev/qa-html8/atk/findings/` on the Studio.

| Found | Fixed by |
|---|---|
| Tracking pixels downloaded on Show: `<image>`, a quote in an end tag's attribute, a picture after `<!-->` | String pass reads them as html5ever does (#27) |
| A style sheet and a font downloaded and applied after Show, behind CSS escapes or named in a comment | `clean_css` decodes escapes; Show's list from the document; `net::is_picture` (#26) |
| Open in browser after Show reaching loopback through `localtest.me` and `127.0.0.1.nip.io` (`img-src https:`) | `downloaded_only` (#28) |
| A fixture profile following a redirect to another loopback port (debug builds) | `allowed` holds a named test host to its host and port |
| 26 forms of words spoken and copied but not drawn, or drawn and not read (transforms, clip paths, masks, a clear fill, an indent, a short clipping box, zoom, piled letters, ink a shade off its ground, a ground two boxes up, `::before` text, a string list marker, `<ol start>`, direction controls, an empty link's title) | #13, #30 |
| Spoken pieces over the app's header, another message and the composer | #29 |
| A `<style>` inside SVG crashing preparation (the message fell back to text) | #30 |

What held across all passes:

- Nothing was requested before Show in any family tried.
- Paint never left the message's box.
- A sender's escaped property names (`\74ransform`, `cl\69p-path`) were caught.
- `<bdo>` and `bidi-override` are drawn unreversed by Blitz.
- `mix-blend-mode`, `text-shadow`, `-webkit-text-stroke`, `background-clip: text` and covers at a negative z-index showed nothing hidden.

Open: SVG `<text>` is drawn but not copied (it is spoken).

## 11. Mail People Write: Composers, Quotes, Sizes

Twenty invented reconstructions of what the common composers send are in `crates/inbox-html/corpus/clients/` (c01–c17 one client each, c18–c20 reply chains three clients deep: Gmail over Apple Mail over Outlook, Outlook over Thunderbird over iPhone, Proton over Yahoo over Gmail). All twenty read as simple mail (`EmailAppearance::Unstyled`). For simple mail, `plain::normalize` runs after styles:
- **Size:** a size the mail sets between 12 and 17 px (a composer's default: 10–12 pt, 13–14 px, `<font size=2>`) becomes the reading size; any other is scaled by the same factor that brings the size most of its words are in to the reading size, so a heading or small print keeps its place.
- **Face:** any face the mail sets gives way to the reader's, except monospace (a plain-text quote in `pre`, `tt`, code).
- **Quote bars:** a quote's bar (a box with a left border only) is the reader's ink at 22 percent, whatever the client drew (Gmail's grey, Spark's teal, GMX's blue).
On the real set this changed 20 of 197 simple messages, each to the reading size where it was a size smaller.

**What marks a quote, per client (for folding):**

| Client | The quote | Its attribution | Signature |
|---|---|---|---|
| Gmail (and clients built on it: Superhuman, BlueMail, Mailspring) | `div.gmail_quote` (also `gmail_quote_container`) wrapping `blockquote.gmail_quote` | `div.gmail_attr` ("On …, X wrote:"); Mailspring `div.gmail_quote_attribution` | `div.gmail_signature` after `span.gmail_signature_prefix` ("-- ") |
| Apple Mail, iPhone and iPad Mail | `blockquote[type=cite]` | the `div` before it, or its first child, "On …, at …, X wrote:" | "Sent from my iPhone" as a plain `div dir=ltr` after the message |
| Outlook for Windows and Mac (Word HTML) | no wrapper: everything after a `div` with `border-top: solid #E1E1E1` (or `#B5C4DF`) | `p.MsoNormal` in it with bold "From:", "Sent:", "To:", "Subject:" | the mail's own paragraphs |
| Outlook on the web, new Outlook | everything after `div#appendonsend` / `hr` + `div#divRplyFwdMsg` | `div#divRplyFwdMsg` | — |
| Outlook for iOS and Android | `div#mail-editor-reference-message-container` | its bordered header block | `div#ms-outlook-mobile-signature` ("Get Outlook for iOS") |
| Thunderbird | `blockquote[type=cite]` (plain-text quotes as `pre.moz-quote-pre`) | `div.moz-cite-prefix` | `div.moz-signature` |
| Yahoo Mail | `div.yahoo_quoted` (often prefixed: `ydp…yahoo_quoted`, id `…yahoo_quoted_…`) | its first `div` | `div#ymail_android_signature` |
| Proton Mail | `div.protonmail_quote` with `blockquote.protonmail_quote` | the text before the blockquote in it | `div.protonmail_signature_block` |
| Fastmail | `blockquote#qt` (or `div#qt`) | the `div` before it | — |
| Samsung Email | everything after the `div` "-------- Original message --------" (inside `div[align=left]`) | the From/Date/To/Subject `div`s | `div#composer_signature` |
| Spark | `div[name=messageReplySection]` with `blockquote.spark_quote` | its text before the blockquote | `div[name=messageSignatureSection]` |
| Zoho Mail | `div.zmail_extra` with a `blockquote` | `div#Zm-_Id_-Sgn1` ("---- On … wrote ---") | — |
| GMX, web.de | `div[name=quoted-content]` inside a left-bordered `div` | its first `div` (Gesendet/Von/An/Betreff) | — |
| Lotus Notes, HCL Notes | everything after the From/To/Date/Subject `font size=1` lines and the `hr` | those lines | — |

---

## 12. Rounds 5 and 6: Public Corpus, Media Width, Tables, Speed

**Public corpus.** 499 openly licensed templates from 51 sources (MIT, Apache-2.0, CC-BY-SA, CC0, BSD, GPL-3), kept outside the repository with their source and licence (`~/.config/inbox-dev/run/html-public-corpus/`: `html/`, `index.tsv`, `SOURCES.md`). Downloads are untrusted data and nothing from them is run. Each was batched at 480, 720 and 1000 in both themes and both profiles (2,994 renderings: no debug panics, every field identical between profiles), then looked at sheet by sheet and classed by cause.

**Fixed, by class:**
- **Media queries (the largest class).** A fixed design is laid out at its own width when the reader has room, so a `max-width` query at or above that width matched in a wide pane, and the sender's phone rules showed on the desktop: stacked columns, full-width buttons, phone type. (Counted: 22 of 73 real designs and 162 of 443 public ones have such a query.) Blitz evaluates queries against its layout viewport, and the stylist's device can't be set apart from it. The viewport's height is free, though: the page is as tall as its content. So `sanitize::media_by_height` turns every width feature in a sheet's `@media` preludes (and a `style` or `source` element's `media`) into the same height feature, and `media_viewport` carries in the height the width the queries should see. `media_width`: a design laid out at its own width or wider sees 1120 (the width its design was found at), everything else the width it's laid out at. `lay_out_media` keeps the desktop width only when the desktop layout then fits; otherwise the queries see the layout width, as before. A sender's own height features become unknown ones, which never match.
  - *Tried and not kept:* keeping the queries at the pane while fit-to-width lays a mail out wider, as iOS Mail does. On real mail, Blitz builds some phone layouts wider than a browser would (stand-ins shrank, buttons clipped).
- **Collapsed pages.** `html, body { height: 100% }` around a `height="100%"` table held the page to the 10 px viewport, and six public templates fell back to text. `html` and `body` get `height: auto; min-height: 0` in their own style.
- **Clipped cards.** In a `table-layout: fixed` table, a cell with a percentage width and side padding came out its share plus its padding: a page table's `<td width="100%" style="padding: 40px 16px">` ran 32 px past the page at every width. Such cells get `box-sizing: border-box`.
- **Colours without their #.** `bgcolor="5caad2"` (EmailOctopus' builder): read as hex, as browsers do.
- **Headings in simple mail.** Section 11's normalisation took a mail of only headings to be text in a large size and shrank them; headings no longer vote on the text size.

Corpus cases 42–45 are invented reductions of these.

**Counts by class, before and after** (templates with at least one fault a person would notice; the 110 templates whose sheets changed were reviewed again against their earlier findings, and the other 389 keep theirs):

| Class | Before | After | What's left |
|---|---|---|---|
| Any fault | 206 | 174 | |
| media-query | 60 | 45 | at 480 only: phone layouts Blitz builds wider than a browser (section 13) |
| dark | 47 | 47 | hairlines and outline borders on dark, logo-cell outlines in one builder's templates (0128–0166), a dark page around a light card (below) |
| clipped | 44 | 29 | most are 3–4 pt at exactly 480 |
| other | 29 | 20 | blocked background pictures painted as slate (0109–0116), 600 pt boxes flush left (0361, 0377, 0385) |
| columns | 20 | 19 | fixed cells not stretching (section 13) |
| other-css | 10 | 17 | inline padding on links (section 13); 0197–0202's dark page now shows (below) |
| type | 14 | 11 | single bold glyphs in a blocked web font's fallback (0143–0151) |
| overlap | 8 | 7 | descenders under the next row (section 13) |
| fallback | 4 | 1 | 0273: an empty skeleton, where text is right |
| button | 4 | 3 | |
| spacing | 3 | 4 | 0432's button now shows and sits against the heading |
| mso-leak | 1 | 1 | 0330's source nests a comment inside its Outlook block (any browser shows it) |

**New with the desktop rules:** 0197–0202 paint a `#333` page around a white card in their desktop rules (their phone rules paint `#eeeeee`, which round 4's rule drops as the sender's page). The dark page isn't a page tone, so it stays, and laid out at the card's width it shows as card-wide bars above and below the card. Dropping any single-colour page around a fixed design, whatever its tone, is a decision for the lead (it touches "dark designs kept as the sender's card").

**The reader's asks:**
- **Document size.** `PreparedHtml::approx_bytes()` is roughly what a document keeps, tiles not counted: about 106 KB + 2 KB per element + 132 B per byte of laid-out text + its decoded pictures' RGBA bytes. `footprint()` gives the three inputs. The constants are a least-squares fit to `--memory` on the real set: the fit totals the measured 176 MB for 272 documents; per message, the median is 1.05 times measured, with p5 0.48 and p95 1.53, over those keeping more than 200 KB.
- **A conversation at once.** The prepare thread holds the open conversation's documents until the last is done, then sends them together with one wake; read-ahead still goes one by one, and never delays the open conversation.
- **`leading_blank_pt`** in `inbox-html-rune` is this crate's now (documented; no change).
- **Dark logos.** A picture at most 360 × 120, starting in the first 400 px of the mail, at least a fifth transparent and otherwise dark (mean luminance under 0.2) gets a quiet `#d4d7dc` plate with 4 px corners on the dark page. Of the seven logos found lost, six are remote (not fetched in the batch); 0038's is written in and now reads.

### Round 6: Public Corpus by Class, Tables, Speed

**Ground rule (the lead's decision).** Any single-colour page ground around a fixed design goes, whatever its tone; the card keeps the sender's colours. A non-page-tone ground goes only when the design paints its own card. Words left on a dropped toned page that don't read on the reader's page (under 3:1) are lifted toward the reader's ink until they reach the contrast they had on the sender's ground, at least 4.5:1, so fine print stays quieter than the line above it.

**Fixed, by class** (each with a before/after review of every changed sheet):
- **Dark.**
  - A sender's own dark design wins (`prefers-color-scheme` or `[data-ogsb]` rules that set grounds, when at most 5% of the painted area stays light).
  - A design already dark in its own colours isn't adapted.
  - Restyled borders keep their device pixels (section 13): card edges, table rules and outlined buttons came back in dark.
  - A dark box with no words is lifted as a "mark" only when it's thin and holds no picture, so dark cards and hero fallbacks stay dark.
  - A light tint of a kept brand colour stays with it (gold frames, peach wells); a progress track still steps down.
- **Columns.**
  - Invoice tables take a later row's widths (section 13).
  - Fixed cells narrower than their table share out the rest.
- **Other-css.** Side padding and margins on inline links (navigation rows).
- **Other.**
  - A blocked background picture keeps its box's own colour when it's a real colour, and the slate stand-in no longer covers boxes whose light words are on a ground of their own.
  - A white cell sitting straight on the sender's dropped white page goes with it (white strips beside buttons).
- **Clipped.** A design fitted to the width that's left a sliver past the edge takes a few more steps, so the sliver isn't cut off.
- **Spacing.** A wide, thin picture is a rule, not a tracking pixel: it holds its height (a divider's spacer rows stay) and Show brings it.
- **Type.** In simple mail, a link on its cell's line follows the cell to the reading size.
- **Hostile mail** (section 10) and selection: text beside a block in the same parent gets a real block, so Select All and VoiceOver reach it.

**Counts by class** (templates with at least one fault a person would notice; the midpoint review's stricter reviewers found 176, against round 5's 174. At the end, every template the midpoint found faulty was checked against the final render, finding by finding, and every changed sheet was reviewed before and after for new faults):

| Class | Midpoint | After | What's left |
|---|---|---|---|
| Any fault | 176 | 101 | |
| dark | 53 | 14 | hairline edges on black buttons (0430, 0460, round 5's decision), green buttons' labels under `KEPT_FLOOR` (0314, 0316, round 4's), hover-only values (0345), a navy logo's outline (0246), line-art icons (0470) |
| clipped | 36 | 21 | fixed widths wider than the panel at zoom 1 (0160–0166, 0175–0179, 0211, 0250, 0271), 480 only (0110, 0115, 0336, 0465) |
| other | 34 | 18 | centring at 480 (0116, 0146, 0147, 0208), simple mail aligned with the header (0361, 0377, 0385; by design), product cards out of line (0176–0181) |
| media-query | 23 | 23 | desktop layouts Blitz builds wider than the design, which fall back to the phone rules at 720/1000 (0120–0127); phone layouts Blitz builds wider than 480 (0196–0199, 0301, 0302, 0439–0441) |
| columns | 21 | 10 | |
| other-css | 18 | 5 | centring in columns (0004–0006), `background-clip: text` (0241), `display: table-caption` (0321) |
| type | 12 | 3 | missing glyphs in the fallback face (0425, 0435), 0050's footer at the reading size (simple mail) |
| overlap | 7 | 7 | descenders under the next row (0286, 0291, 0296; section 13) |
| spacing | 6 | 5 | |
| button | 4 | 4 | 0493–0495: a 600 container padded 12 px each side falls back to its phone rules at 600 (section 13) |
| fallback, mso-leak | 2 | 2 | 0273's empty skeleton; 0330's comment nested in its Outlook block |

**Other-css grew** from round 5's 17 to the midpoint's 18 because the midpoint reviewers were stricter and counted run-together navigation links (8 templates) that round 5 filed as one Blitz note; at the end it's 5.

**By design, not counted as fixed:** simple mail whose only backgrounds are white lines up with the message header (`flush_sides`, round 4), so a 600 pt container sits at the left (0361, 0377, 0385).

**Tables for assistive technology.** A table that only lays the mail out is announced as nothing; a data table is a `table` of `row`s of `cell`s (`columnheader` for headings), nested in the Rune overlay (`a11y::data_table`, section 7). Public set: 21 of 499 templates have one, every one a real data table. Real set: 1 of 272 (a receipt's totals). In five real receipts and five newsletters the words and their order are the same before and after; only the table structure is added. Entry 81: a picture with no `alt` in a link with a `title` is described by the title (stand-in and spoken name).

**Speed** (release, Studio for the public set; the real set runs locally at `nice -n 19`):
- **The clean pass** (round 5's tree sanitizer) is 0.2 ms at p95. The time goes to the tiles painted ahead (4.3 ms at p95), the first tile (2.8), finding the design width (2.5) and laying out (1.9).
- **First open:** preparation is what the reader waits on.
  - Public set: median 6.6 ms, p95 15.3 ms. With the reader's height passed (`Html::set_screen_height`), median 6.0, p95 13.0. That's within one 120 Hz frame (8.33 ms) at the median and two (16.7 ms) at p95.
  - Real set: median 1.3 ms, p95 17.6 ms locally at `nice -n 19` (17.0 with the height).
- **The ten slowest real messages** (20–28 ms, all 600–640 pt designs of 75–200 KB): 0033, 0197, 0198, 0167, 0127, 0175, 0022, 0079, 0024, 0245. In each the time is spread over tiles painted ahead, the design-width probes, settling cells and layout; no single stage dominates.
- **Walks** (`--realtime --fps 120`, release): stepping through conversations (`walk600`), p95 frame 1.5 ms, one frame over 16.7 ms (launch). A live resize with formatted messages open (`resize-open`): 135 frames over 16.7 ms, the worst 122 ms; the round's base build gives 127 and 109 on the same walk, so it predates this round. With `INBOX_HTML_OFF` it's 1. A sample shows the interface thread waiting on the HTML worker: `HtmlViewState::sync_geometry` calls `PreparedHtml::relayout` synchronously, and `find` and `accessible` do too, behind the preparations of the new width that `Html::sync` asks for at the same time. Open: relayout asynchronously (keep the old tiles, scaled, until the new layout lands) and don't ask for fresh preparations while a resize is in progress.

## 13. Upstream Notes (Blitz 0.3.0-beta.5)

### 13.1 For Blitz's maintainers

Inbox renders mail with `blitz-dom`, `blitz-html` and `blitz-paint` 0.3.0-beta.5, unpatched. Each row below is something Blitz does unlike a browser (checked in WebKit), with a reduction small enough to paste into a test and what Inbox does about it meanwhile. The workarounds are in `crates/inbox-html/src/lib.rs` unless noted; each is a pass over the laid-out tree that a fix in Blitz would let us delete.

| # | What Blitz does | Reduction | A browser | Inbox meanwhile |
|---|---|---|---|---|
| 1 | A table cell's px width is a minimum: a row of fixed cells wider than its table pushes the table, and the percentage boxes around it, wider | `<div style="width:375px"><table width="100%"><tr><td style="width:94px;padding:10px">a</td><td style="width:150px;padding:10px">b</td><td style="width:94px;padding:10px">c</td></tr></table></div>`: Blitz 398 wide | 375: fixed widths are shares when they don't fit, and spread when all cells are fixed and the table is wider | `oversized_cells` writes such rows' declared widths as shares of the row, where the sender wrote them (style or attribute). It fixed public 0120–0127, which had fallen to their phone rules at 720 and 1000 |
| 2 | Fixed cells don't stretch: a row of fixed widths narrower than its table leaves a strip | `<table width="600"><tr><td width="130">One</td><td width="130">Two</td><td width="130">Three</td><td width="130">Four</td></tr></table>` | Shares the extra out | `stretch_fixed_cells` |
| 3 | Automatic table layout takes column widths from the first row only | `<table width="100%"><tr><th>Item</th><th>Amount</th></tr><tr><td width="80%">x</td><td width="20%">$1</td></tr></table>` | 80/20 | `share_column_widths` (the first row takes a later row's percentages; fixed layout) |
| 4 | A table keeps its declared width when its cells need more | `<table width="300" align="center"><tr><td><div style="width:400px">…</div></td></tr></table>` | Widens the table | Nothing (growing tables in preparation broke other mail) |
| 5 | An inline box keeps horizontal padding only when it paints a background; inline margins are dropped | `<div><a href="#" style="padding:0 6px">Home</a><a href="#" style="padding:0 6px">About</a></div>` reads "HomeAbout" | Padding and margins apply | `side_space` (a short padded inline becomes an inline block) |
| 6 | `position: relative` offsets are ignored on inline boxes | `<p><a style="position:relative;left:20px">x</a></p>` | Moves it | Nothing (harmless here) |
| 7 | Descenders under the next row: a heading with `line-height` under its font size is painted over by the next row's background | `<tr><td style="font-size:48px;line-height:40px">Experience</td></tr><tr><td style="background:#0a3cff;height:40px"></td></tr>` | Descenders over the row | Nothing |
| 8 | Cells' children resolve `height: 100%` against the row's final height (tables laid out as grids) | Corpus case 40 | Auto while the cell lays out | `ground::cell_percent_heights` |
| 9 | `background-clip: text` draws nothing | `<h1 style="background:linear-gradient(#f00,#00f);-webkit-background-clip:text;color:transparent">Sale</h1>` | The gradient in the letters | Nothing |
| 10 | Borders snap to device pixels on restyle at a fractional ratio: a restyled 1px border becomes 0.53px | A `border:1px solid` table at zoom 0.9375 whose style attribute changes after layout | Same width | The dark pass keeps restyled borders' device pixels |
| 11 | Underline runs into the trailing space at a soft line break | Section 7 | Stops at the last word | Patch 13.2 a |
| 12 | A `<style>` queued for processing, then removed before the next resolve, panics (`document.rs:1276`, `self.nodes[target_id]`) | Set a `<style>`'s text through the mutator, then `remove_and_drop_node` it, then `resolve` | n/a | Never rewrite a sheet that is being dropped (`sanitize::clean`); patch 13.2 b |
| 13 | More than 65,535 columns overflow a u16 and panic | 100,000 cells in a row | Lays out | held to 1,000 columns; past 5,000 cells in a row the mail shows as text (`limits.rs`) |
| 14 | `bdo` and `unicode-bidi: bidi-override` aren't applied | `<bdo dir="rtl">abc</bdo>` draws "abc" | "cba" | Nothing (direction controls are taken out of mail's words anyway) |
| 15 | Phone layouts built wider than a browser's: some templates' narrow layouts overflow 480 | Mailchimp classic `templateContainer`, Foundation 580 (public 0196–0199, 0301, 0302, 0439–0441) | Fit | Fit-to-width scales the desktop layout instead |
| 16 | Per-glyph fallback weight: a digit in a missing light web font comes out bold | "©2016" in public 0143–0151 | Regular | Nothing |

### 13.2 Three patches

a. **Underline into the trailing space** (`blitz-paint` `src/text.rs`; row 11). The diff is in section 7.

b. **A removed `<style>` that was queued** (`blitz-dom` `src/document.rs`; row 12):
```diff
     pub fn process_style_element(&mut self, target_id: NodeId) {
-        let css = self.nodes[target_id].text_content();
+        // Queued by a text change, then removed in the same mutation: nothing to process.
+        let Some(node) = self.nodes.get(target_id) else { return };
+        let css = node.text_content();
```

c. **Fixed cell widths as a browser shares them** (`blitz-dom` `src/layout/table.rs`; rows 1 and 2). When the cells of a row all have fixed widths, make each column's track a fraction of the row (`fr` weighted by the fixed width, a minimum of its min-content) instead of a fixed length, so the row shrinks into a narrower table and spreads into a wider one. Inbox's `oversized_cells` and `stretch_fixed_cells` are the same rule applied to the tree. They're tested by public 0120–0127 at 720 and 1000 and by the Mailchimp classic templates (0160–0166).

### 13.3 Detail from rounds 5–7


What remains in the public corpus that is Blitz's, each with an invented reduction:
- **Inline padding and margins** (worked around in round 6: `side_space` makes such an inline with a few words an inline block). An inline box keeps its horizontal padding only when it paints a visible background; inline margins are dropped. Navigation rows read as one word ("HomeAboutWorksBlog", 8 public templates). Reduction: `<div><a href="#" style="padding:0 6px">Home</a><a href="#" style="padding:0 6px">About</a></div>`. With `background: rgba(255,255,255,.004)` the padding shows.
- **Fixed cells don't stretch** (worked around in round 6: `stretch_fixed_cells`). A row of fixed-width cells narrower than its table keeps the cells' widths and leaves a strip; browsers share out the extra (Mailchimp classic, 15 templates). Reduction: `<table width="600"><tr><td width="130">One</td><td width="130">Two</td><td width="130">Three</td><td width="130">Four</td></tr></table>`.
- **Descenders under the next row.** A heading whose `line-height` is smaller than its font size has its descenders painted over by the next row's background ("Exnerience"). Reduction: `<tr><td style="font-size:48px;line-height:40px">Experience</td></tr><tr><td style="background:#0a3cff;height:40px"></td></tr>`.
- **Phone layouts built wider than a browser's.** Some templates' narrow layouts (Mailchimp's classic `templateContainer`, Foundation's 580 container) still overflow 480 in Blitz, so fit-to-width scales the desktop layout instead. Not yet reduced.
- **Many boxes:** just below the limits a message can still take some seconds, and the ones opened after it wait.
- **A design box padded by its wrapper.** A 600 px container inside a cell padded 12 px a side needs 624 at its desktop rules; laid out at the design width found (600) it overflows and falls back to the phone rules (0493–0495's buttons shrink to their labels). Laying such designs out up to 10% wider fixed those, but gave a real message a desktop layout Blitz builds wrongly (HubSpot's right-to-left columns), so it isn't done. Reduction: `<td style="padding:0 12px"><table width="600" class="c">…</table></td>` with `@media (max-width:600px){ .c a { width:100% } }`.

Round 6's notes:
- **A table keeps its declared pixel width when its cells need more.** A browser widens the table to its cells; Blitz keeps the width, the cells run out of it to the right, and centring uses the narrower width. Reduction: corpus case 47 (`<table width="300" align="center"><tr><td><div style="width:400px">…</div></td></tr></table>`). Growing such tables in preparation fixed the reduction but zoomed Foundation's 580 containers down and pushed a sidebar's text into the next column (0121, 0127), so it isn't done; it needs Blitz's own minimum widths.
- **Automatic table layout takes column widths from the first row only.** An invoice's header row with no widths over item rows of 80% / 20% split evenly ("Total" mid-row). Worked around (`share_column_widths`: the first row takes a later row's percentages, and the table gets a fixed layout). Reduction: `<table width="100%"><tr><th>Item</th><th>Amount</th></tr><tr><td width="80%">x</td><td width="20%">$1</td></tr></table>`.
- **Borders snap to device pixels on restyle at a fractional ratio.** A design scaled to fit is laid out at `scale × zoom` (1.875); an element restyled there gets its border floored to whole device pixels (1px becomes 0.53px) while untouched elements keep their earlier width, so only restyled borders went faint. Worked around in the dark pass (restyled borders keep at least the device pixels they covered). Reduction: a `border:1px solid` table at zoom 0.9375 whose style attribute is changed after layout.
- **`background-clip: text`** draws nothing, so a gradient headline is invisible (0241). Reduction: `<h1 style="background:linear-gradient(#f00,#00f);-webkit-background-clip:text;color:transparent">Sale</h1>`.
- **Per-glyph fallback weight.** In a light web font that isn't available, a digit can come out bold in the fallback face ("©2016", 0143–0151); a font-matching question, not layout.

Known and left: `vh` units now resolve against the media width (two public templates, no real ones); a hairline `hr` in the Lyft receipt (0262) brightens on dark, which doesn't reproduce in isolation.

## 14. Round 7: Real-Mail Fixes, Memory, Resize

- **Every drawn word is spoken (appearance 88).**
  - A block holding words beside its elements (`We assist with:<b><br><br>• Bookkeeping…</b>`) is read in runs split at its blocks.
  - An inline box holding blocks (a link around a table) takes the union of what it holds as its rectangle.
  - Type of 1.5 px or less and fully transparent ink count as unseen.
  - Copy skips runs inside something not displayed (an earlier width's hidden duplicate cell).
  - Real set, words of three or more letters copied but never spoken: main 37 messages (1,571 of 23,902 words) at 720, 43 at 480, 37 at 1000; now 0 at all three. Corpus case `48-repro-double-break-reply`.
- **Blocked pictures (appearance 89):** see section 6. Real set, messages whose first screen (700 pt, or the whole message when shorter) is more than half stand-ins: round 6 had 12 / 16 / 16 at 480 / 720 / 1000; now 0 / 0 / 0, and 0 at a 300 pt screen.
- **Machine mail's code (appearance 90, `code.rs`).**
  - With `BaseStyle::machine` (set where the desktop sets machine mail a step smaller), `pre`, `code`, `tt`, `kbd` and `samp` take the fixed-width face.
  - So do runs of two or more lines the reader's `machine::code_line` calls code, registered once with `inbox_html::set_code_rule`: one rule for plain text and HTML.
  - Each word of such a line sits in a span that doesn't break, so an option never splits at its hyphen. Text, copy and speech are unchanged.
  - Not yet covered: GitHub's HTML drops the indent that marks a help text's option lines, and `code_line` reads `-a, --agent …` as prose. The reader was asked to extend the rule.
- **Dates:** printed and exported headers use `LocalClock::print_date` (docs/style.md).
- **A long conversation's memory.**
  - Measured on a fixture thread of 2,000 unread 200 KB messages on the Studio at 2x, the process at about 265 MB before opening.
  - The mail module holds the 50-message page (about 10 MB of HTML), and the page no longer lists messages twice.
  - The ten documents held 234 MiB of tiles (each prepared with three, and each message's tile list mounting tiles wherever it sat) and about 150 MB of laid-out documents.
  - Now a view knows where it is in the window (`on_layout`, after scrolling):
    - It doesn't paint a tile more than 1,800 pt below or 900 pt above, and drops such tiles when it moves.
    - A document not drawn for a second lets its tiles go; the anchor and the two nearest keep their first.
    - In a conversation of more than four formatted messages, those away from the anchor are prepared with one tile.
  - Peak resident: 666-717 MB before, 509 MB opened and 525 MB after End, which is 245-260 MB over the starting point.
  - The documents themselves (about 15 MB each laid out) are the next lever (`OPEN_HTML_BYTES`).
  - For the frame agent: `app.rs` doesn't call `set_screen_height` yet, so the anchor still pre-paints a tall window's tiles.
- **Live resize** (section 1, Resizing): hunter `resize-open`, `--realtime --fps 120`. Frames over 16.7 ms: 101-102 before, 4 after. p95: 61 ms before, 2.7-2.9 ms after. The final frame is identical. After growing back, the reader pane sits about 60 pt right of where a window that never shrank puts it, the same on the build before this change (the frame's layout).
- **Show, testable in debug builds:** `INBOX_TEST_PICTURE_HOST` (section 5).
- **Linux:** `inbox-html` asks fontique 0.13 for `fontconfig-dlopen`, matching the dlopen build fontique 0.12 (through Rune) turns on in `yeslogic-fontconfig-sys`. `inbox-html-rune` checks clean for x86_64 Linux and Windows.
- **Not done:** the public-suffix rule for `guard.rs` waits for engine round 8. The public corpus's 0120-0127 family (media-query class) still shows its phone layout at 720 and 1000. Blitz lays out the left column's address unwrapped past its 180 px column, the desktop layout runs past 600, and the "doesn't fit" fallback correctly takes the phone rules. That is a table-sizing fix, not attempted.

## 15. Round 8: Tables, the Correctness Gate, Security Review, First Opens

### Tables: cells as a browser shares them

A browser takes a table cell's px width as a wish its table can override. It shrinks a row of fixed cells that doesn't fit, and spreads them when they all have widths and the table is wider. Blitz holds every fixed cell at its width and pushes the table out (section 13, row 1).

- **The media-query family (public 0120–0127).** A picture cell at `width:299px` in a `width="100%"` table inside a 180 px column, and a button row of 94 + 150 + 94 px with `cellpadding=10` (398) in a 375 px body. The desktop layout ran past its 600 design, so the reader took the phone rules at 720 and 1000.
- **The fix: `oversized_cells`, in `design_width` at the first probe.** A row whose every cell declares a px width (a `width` attribute or an inline `width:Npx`) gets each cell's share of the row when the row doesn't fit its table, or fills a share-sized table exactly (it pushed the table to its own size).
- **Where the shares are written.** Each share goes where the sender wrote the width, so it ranks as theirs did against their phone rules. A style attribute's width stays one (`box-sizing:border-box`, not `!important`). A `width` attribute's stays an attribute, which any style-sheet rule outranks.
- **Three versions failed:**
  - inline `!important` beat the phone rules (0141 and 0322 lost their 480 layouts);
  - the resolved width (the used width, which every cell has) rewrote rows that declared nothing;
  - converting rows with room to spare collapsed a picture cell beside long text (0469).
- **Result:** 0120, 0121 and 0123–0127 keep their desktop layout at 720 and 1000 with nothing over, and their phone layout at 480. The clipped Mailchimp classic templates (0160–0166) and 0250 and 0489 now fit at every width.

### A long thread under 100 MB over the start: not done

The ask was that a thread of 2,000 × 200 KB messages cost under 100 MB over the app's starting point, with what's on screen unchanged and scrolling smooth. The attempt is not on this branch. It's kept as `~/.config/inbox-dev/run/html-r8-item1-husks.patch` (against round 8's start).

**What it does:**

- Documents away from the window are released to husks. `PreparedHtml::release` frees the worker's DOM and keeps the height, design facts and accessibility list, so the reader holds the same space.
- One conversation keeps 64 MiB of `approx_bytes`, counted outward from the formatted message in the window.
- `approx_bytes` is refitted: base 129 KB, 2,112 B per node, 70 B per laid-out text byte. On the real set it is 1.03× what the allocator measured (median), and 1.008× on the 200 KB message, against 1.52× before. It is computed once at prepare, so a budget never waits on the worker.

**What measuring it found** (`qa-html8/long_thread.py` on the Studio: a fresh fixture profile each run, the thread opened at 12 s, then 240 s of scrolling at 20,000 pt/s):

1. **The kept set swapped back and forth.** The anchor needed a view drawn in the last second, so a resting reader fell back to the keys' message. A released document was also priced by a guess from its HTML that undercut what it really keeps, so it fit, was prepared, didn't fit, and was released, by turns: 1,571 preparations in a still window. Fixed in the patch: a sticky anchor, and released documents priced by what they kept. That brought it to 50 preparations.
2. **The interface thread waited on the worker.** `release` asked the worker for `chrome_lookalike` (180 ms frames behind a 160 ms preparation), and the budget's sort searched the page linearly per comparison (165 ms frames). Both are fixed in the patch.
3. **Memory still grew.** 109 MB opened and still, then 890 MB at 60 s of scrolling, 1,355 MB at 120 s, a 1,374 MB peak, and a 1.5 GB physical footprint, all of it malloc (Small 892 MB, Large 473 MB), with 47 of 50 documents released. Round 7, without husks, peaked at 525 MB scrolled. The worker does drop a released document (`DropDoc`), so what holds the memory is the open question: the allocator keeping freed pages, Stylo or font caches per document, or the bodies the mail model holds.

**Next, in order:** a heap profile (`leaks` or `heap` on the Studio) of one release cycle to see what survives `DropDoc`; then preparing far documents only for their height (layout without keeping the DOM), instead of preparing and releasing.

### The correctness gate

`run/tools/gate.py` runs before every report:

- **Real set** (absolute): no rendering over 3 pt of overflow, no first screen over half placeholder, overlaps per message not rising against the reference, no new text fallbacks.
- **Public corpus** (`--relative` against round 7's reference): nothing newly over 3 pt or newly over half placeholder.

Round 8's final run, on the branch merged with main:

- **Real set:** 0 over, 0 over half, overlaps 616 → 516 with none rising, 0 fallbacks.
- **Speech** (`silent.py`): 0 words drawn but not spoken in 272 messages.
- **Public corpus:** passes, overlaps unchanged at 292.
- **Release and debug agree** on every rendering, sheet and accessibility file in all three sets (real 1,632, public 2,994, repository corpus 288).

Changed sheets against the reference:

- **Real:** 6, all looked at before and after.
- **Public:** 71, 64 by more than 0.2% of their pixels. The largest 25 were looked at, along with the media-query and clipped classes in full; the smaller ones are 0.2–10% changes (picture captions, a few points of height).

**Public faults (round 6's review counted 101):**

- Media-query class: 0120, 0121 and 0123–0127 now keep their desktop layout.
- Clipped class: 0160, 0163, 0164, 0166, 0211 and 0250 go from 74–190 pt over to 0.

That's 13 off, so 88 by round 6's list. Still faulty in those classes: 0122, 0196–0199, 0301, 0302 and 0439–0441 (phone layouts Blitz builds wider than 480, section 13 row 15), and 0175–0179, 0271, 0110, 0115, 0336 and 0465 (fixed widths wider than the pane).

### Security review

Section 10 was made reviewable:

- one command per threat to run its test and one to see its case (10.3.1);
- where a request can start (10.9) and where a message's words reach the app's own lines (10.10);
- the five things least sure (10.11);
- what an attacker with only section 10 and the source found, in three passes, and what fixed it (10.12).

The hostile tests carry the attacker's cases: 11 of 11 in debug and release.

### First opens

Real set, 720 light, release, on the MacBook with nothing else running: prepare median 1.47 ms, p95 18.8 ms, worst 32.0 ms; 20 of 272 over 16.7 ms (two 120 Hz frames). The start of this round's build gave median 1.61, p95 20.3, worst 51.8 and 21 over, on the same set the same way.

**The target (every first open within two frames) is not met.** The worst three by stage, in ms:

| Message | Size, design | resolve | settle | design width | grounds | collapse | lay out | first tile | tiles ahead | Total |
|---|---|---|---|---|---|---|---|---|---|---|
| 0167 | 203 KB, 600 | 2.0 | 6.9 | 5.0 | 2.5 | 4.6 | 0.8 | 1.8 | 3.7 | 32 |
| 0033 | 187 KB, 640 | 1.8 | 6.5 | 5.5 | 1.4 | 1.3 | 2.6 | 2.5 | 4.0 | 30 |
| 0035 | 45 KB, 520 | 2.0 | 1.4 | 4.7 | 1.0 | 1.6 | 12.9 | 3.2 | 1.2 | 29 |

**What a 600-point design costs beyond its size.** A full restyle and layout of a 200 KB design takes 1.5–2.5 ms, and a designed message goes through 7 to 9 of them:

1. the first resolve;
2. the structural passes' rebuild (`side_space`, `wrap_inline_runs`, `share_column_widths`, the cell passes);
3. the unseen pass;
4. two width probes;
5. grounds;
6. collapse;
7. the final layout, twice when the desktop rules overflow at the final width (0035: the probe found 520, but at 520 the desktop rules overflow by 20, so the phone rules are laid out again, 12.9 ms).

Parsing and cleaning are about 3 ms. Painting tiles ahead of the first screen is another 1–4 ms.

**What would bring them under 16.7 ms**, in order of what each saves:

1. Paint only the first screen before the first open returns, and the rest after: 1–4 ms, the reader's `set_screen_height` (10.6, 7).
2. Batch the structural passes' attribute changes into one rebuild with the unseen pass: one restyle, 2 ms.
3. Keep the probe's layout when the final width is the probe's width: 2–5 ms.
4. Settle 0035's case, a design width at which its own desktop rules overflow, so the final layout runs once: 6 ms there.

## 16. Calls That Wait on the Worker

Every prepared document lives on one worker thread, shared by all messages (`HtmlEngine`'s worker). It runs one command at a time, in order. A call that waits for its answer therefore waits behind whatever the worker is doing: often nothing, but sometimes another message's whole preparation (median 1.5 ms, the worst real ones about 30 ms, a 200 KB long-thread message about 160 ms). The reader and the HTML side have each found the interface thread waiting this way: `release` asking for `chrome_lookalike` (180 ms frames), and `approx_bytes` asking for the footprint.

**These wait** (`crates/inbox-html/src/lib.rs`, a reply received on a channel):

| Call | What for |
|---|---|
| `HtmlEngine::new` | Once, until the worker is ready |
| `HtmlEngine::prepare` | The whole preparation |
| `PreparedHtml::relayout` | Layout again at a new width or scale |
| `paint_tile` | A tile, painted now |
| `hit_link` | The link under a point |
| `begin_selection_clicks`, `extend_selection`, `clear_selection`, `has_selection`, `select_all`, `selected_text` | Selection and copy |
| `find`, `set_current_match` | Find in the message |
| `accessible` | What a screen reader reads |
| `placeholder_rects` | Diagnostics (the batch) |

`chrome_lookalike` and `approx_bytes` don't wait. They are computed once at preparation and kept (round 9).

**These don't wait:**

- what a prepared document already knows: `width_pt`, `height_pt`, `design_width_pt`, `media_width_pt`, `appearance`, `picture_urls`, `chrome_lookalike`, `approx_bytes`, `prepared_bytes`, `released`;
- the asynchronous forms: `relayout_then` with `relayout_pending` and `relayout_landed`, and `accessible_then`;
- tiles painted ahead, which the view asks for and collects without waiting.

**The rule for callers:**

1. Never call a waiting call while building a frame, in a per-frame update, or in a loop over messages. Use a fact the document keeps, or the asynchronous form and its wake.
2. A waiting call is for a person's own action, a click, a key, a find or a copy, where one wait for one answer is acceptable.
3. `HtmlEngine::prepare` is called only off the interface thread (the app's `html-prepare` thread).

**Hover doesn't wait (round 9):** `inbox-html-rune` used to call `hit_link` on every pointer move. In a 2,000-message thread, each wheel step over one message waited for the worker to prepare another (about 180 ms), and that was 43% of the interface thread's time in a 20 s sample. Hover now reads the link rectangles the view already holds (its accessible pieces, the ones a click opens through). Until they arrive, the hovered link stays as it was. A host with no wake still asks the document. `hit_link` remains for a click.

## 17. Round 9: First Opens and Long Threads, Measured

**Restyle-and-layout passes per first open** (`INBOX_HTML_STAGES=1` prints `passes <stage> N`; real set, 272 messages at 720, at c8d0779):

| Passes | Messages |
|---|---|
| 2–3 | 174 (simple mail) |
| 4–6 | 35 |
| 7–9 | 53 (designed mail) |
| 10–15 | 10 |

A designed message's passes, in order:

1. One after parsing (round 10 removed a second one, there since the first commit: nothing changed on any of the three sets without it).
2. One for the structural and unseen passes together (round 9: they had one each).
3. One or two after `settle`.
4. Two probe widths in `design_width` (1120 and 1440), plus a third when `oversized_cells` changed a row.
5. One at the final width (`lay_out_media`).
6. One after the page grounds are dropped.
7. One for collapsed pictures and code lines.
8. `fit_width`'s steps, only when the message is wider than the column (0035: 4).

The probes are the method itself: what stays the same size at both widths is the design. The rest each follow a change of styles that the next judgement needs. Folding further means judging on a layout that is about to change, which is how round 9 found 0211's words blanked.

**A long thread** (2,000 unread 200 KB messages, 240 wheel steps over 20 s, Studio, release):

| | Round 8 | Round 9 |
|---|---|---|
| RSS peak | 1,374 MB | 373 MB (about 360 MB steady from 60 s) |
| malloc at the end | 1.4 GB | 221 MB |
| frame p95 | 146 ms | 13.4 ms |
| worst frame | — | 41.7 ms; 177 of 8,860 over 16.7 ms |

About 62 MB of the RSS is the headless tool's screen readback. The GPU holds another 582 MB in rune's image atlas ("owned unmapped (graphics)" in `vmmap`). The remaining long frames are rune's measure and commit of the thread's tree (61% of the main thread in a 20 s sample), with no waits on the worker.

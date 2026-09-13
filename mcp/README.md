# ShardX MCP server

An [MCP](https://modelcontextprotocol.io) server that lets an AI client
(Claude Desktop, Cursor, …) drive the **ShardX Launcher**:

- the local automation **HTTP API** — create/edit/launch/close profiles,
  manage proxies, fingerprints, folders and cookies;
- a launched profile's **browser over CDP**, driven with
  [`patchright`](https://github.com/Kaliiiiiiiiii-Vinyzu/patchright-nodejs)
  (a stealth-patched Playwright) so the automation stays undetected.

Requires **Node ≥ 18**. The app itself does **not** run this server — it
only downloads the source for you (**Settings → MCP server → Download MCP
server**, pick a folder). You then install deps and register it with your
MCP client.

### 1. Install deps

`connectOverCDP` only *connects* to the already-running ShardX browser, so
patchright's own Chromium is never needed — install with the browser
download skipped to keep `node_modules` small:

```bash
cd <downloaded>/mcp
PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD=1 PATCHRIGHT_SKIP_BROWSER_DOWNLOAD=1 npm install
```

### 2. Register with your MCP client (stdio)

```json
{
  "mcpServers": {
    "shardx": {
      "command": "node",
      "args": ["/ABSOLUTE/PATH/mcp/index.js"],
      "env": {
        "FORXY_API": "http://127.0.0.1:40326",
        "FORXY_TOKEN": "<Bearer token from Settings → Automation API>"
      }
    }
  }
}
```

### HTTP mode (optional, self-hosted)

If you'd rather host it yourself and connect by URL, run it with
`MCP_HTTP_PORT` set — it then serves at `http://127.0.0.1:<port>/mcp`:

```bash
MCP_HTTP_PORT=40326 FORXY_API=http://127.0.0.1:40326 FORXY_TOKEN=… node index.js
```

## Environment

| Var             | Default                  | Notes                                               |
| --------------- | ------------------------ | --------------------------------------------------- |
| `FORXY_API` / `SHARDX_API`   | `http://127.0.0.1:40326` | Launcher API base URL (FORXY_* preferred; SHARDX_* still accepted). |
| `FORXY_TOKEN` / `SHARDX_TOKEN` | —                       | Bearer token (Settings). Required.                  |
| `MCP_HTTP_PORT` | — (stdio)                | When set, serve HTTP at `127.0.0.1:<port>/mcp`.     |

## Tools

**API**

- `list_profiles`, `get_profile`, `create_profile`, `create_temporary_profile`,
  `edit_profile`, `delete_profile`
- `new_fingerprint(platform?)`
- `start_profile(id, headless?)` → returns the CDP endpoint,
  `stop_profile(id)`, `list_running`
- `list_proxies`, `add_proxy`, `delete_proxy`
- `list_extensions`, `add_extension(url | path)`, `delete_extension` — a Web
  Store link or a bare extension id is enough; the launcher downloads the
  `.crx`. Pass the ids to `create_profile` / `edit_profile` as `extensions`.
- `list_bookmarks`, `save_bookmark(url, title?, folder?)`, `delete_bookmark` —
  bound to a folder they reach every profile in it on its next launch
- `list_trash`, `restore_profile(id)`, `purge_profile(id)` — `delete_profile`
  moves a profile here, restorable for 7 days
- `list_fingerprints`, `list_folders`, `rename_folder`, `delete_folder`
- `export_cookies`, `import_cookies`

- `set_network_rule(profile_id, rule)` — engine-level protocol interception
  (CDP Fetch): block a request, rewrite request/response, or serve a mock.
  `rule` = `{id, url (globs with *), method?, block?, request?{url,method,headers,post_data},
  response?{status,headers,content_type,body,mock,mock_status}}`. Stored in
  backend memory and re-applied on the next launch, so the profile may be
  stopped.
- `list_network_rules(profile_id)` / `remove_network_rule(profile_id, rule_id)` /
  `clear_network_rules(profile_id)`
- Data-saver (省流) mode — network-layer bandwidth saving, resets a profile's
  heavy downloads (images, optionally video/fonts) without touching scripts, styles,
  XHR/fetch, the document or WebSockets:
  - `set_save_data_mode(profile_id, mode)` — mode: `off` (load everything) | `images` |
    `images_video` | `images_video_font`. Persists + hot-applies; returns
    `{profile_id, save_data, blocked_types}`.
  - `get_save_data_mode(profile_id)` — current mode + blocked CDP resource types.
  ⚠️ Blocking images also removes graphic-captcha / slider-background images, so
    switch back to `off` first on captcha pages.
- `inject_init_script(profile_id, source)` — engine-level JavaScript injection
  (`Page.addScriptToEvaluateOnNewDocument`): runs on the current document and
  every future one until removed. Replayed on relaunch. **Requires the profile
  to be running with CDP.**
- `list_init_scripts(profile_id)` / `remove_init_script(profile_id, index)`
- Protocol replay (走 profile 自身页面会话重放 — 自动携带该环境的
  指纹/代理/登录态三件套；`params_js` 挂签名/时间戳等加密参数 JS，
  `captcha_js` 挂打码平台 JS，`auth_required=true` 表示登录态过期需补 cookie):
  - `list_replays`, `get_replay(id)`, `create_replay(template)`,
    `delete_replay(id)`
  - `replay_run(profile_id, template_id?, …)` — 有 `template_id` 走
    `/replays/:id/run`，否则走 `/replays/inline` 直接发一个请求
  - `replay_batch(profile_id, template_id, items, stop_on_error?)` — 按变量/
    多账号循环重放
  - `replay_export_code(id, lang?['curl'|'python'])` — 导出投喂开发者
  - `replay_import_from_packet(profile_id, packet_id, name?)` — 抓包一键存模板

**Browser (CDP via patchright)** — auto-starts the profile (CDP, optional
headless) if it isn't running; actions target the profile's *active* tab:

- Navigation: `browser_navigate(url, headless?)`, `browser_back`,
  `browser_forward`, `browser_reload`, `browser_current_url`
- Waiting: `browser_wait_for_selector(selector, state?, timeout_ms?)`,
  `browser_wait_for_load(state?)`, `browser_wait(ms)`,
  `browser_wait_for_url(url, timeout_ms?)`, `browser_wait_for_function(expression, timeout_ms?)`
- Read: `browser_content`, `browser_text`, `browser_get_html(selector?)`,
  `browser_get_text(selector)`, `browser_get_attribute(selector, name)`,
  `browser_exists(selector)`, `browser_count(selector)`,
  `browser_element_state(selector)`, `browser_bounding_box(selector)`,
  `browser_links`, `browser_evaluate(expression)`, `browser_get_cookies`
- Interact: `browser_click(selector)`, `browser_double_click(selector)`,
  `browser_right_click(selector)`, `browser_fill(selector, text)`,
  `browser_type(selector, text, delay_ms?)`, `browser_press(key)`,
  `browser_hover(selector)`, `browser_select_option(selector, value, by?)`,
  `browser_set_checkbox(selector, checked)`, `browser_focus(selector)`,
  `browser_drag(from, to)`, `browser_mouse_click(x, y)`,
  `browser_scroll(selector? | dx/dy)`, `browser_scroll_to_bottom`,
  `browser_set_files(selector, paths)`
- Human input (patched `Motion` domain — real pointer trajectories and
  key-by-key typing, produced inside the browser process):
  `human_click(selector | x,y)`, `human_move(selector | x,y)`,
  `human_fill(selector, text, clear?)`, `human_type(text)`,
  `human_release_pointer`
- Capture: `browser_screenshot(full_page?)`,
  `browser_element_screenshot(selector)`, `browser_pdf` (headless),
  `browser_set_viewport(width, height)`
- Storage / network: `browser_set_cookies(cookies)`, `browser_clear_cookies`,
  `browser_local_storage(action, key?, value?)`,
  `browser_set_extra_headers(headers)`, `browser_dialog(action, prompt_text?)`,
  `browser_block_resources(types)`
- Tabs: `browser_list_tabs`, `browser_open_tab(url?)`,
  `browser_switch_tab(index)`, `browser_close_tab(index?)`
- Frames: `browser_frames`, `browser_frame_evaluate(frame, expression)`
- Scrape / a11y: `browser_get_texts(selector)`, `browser_input_value(selector)`,
  `browser_insert_text(text)`, `browser_aria_snapshot(selector?)`
- Network: `browser_wait_for_response(url_pattern, timeout_ms?)`,
  `browser_capture_start` / `browser_capture_stop` (request log),
  `browser_mock(url_pattern, status?, body?, content_type?)` / `browser_unmock(url_pattern?)`,
  `browser_intercept(url_pattern, headers?, post_data?, abort?)` (modify in flight),
  `browser_set_network_conditions(offline?, latency_ms?, download_kbps?, upload_kbps?)`
- Keyboard: `browser_press_on(selector, key)`
- Downloads: `browser_wait_for_download(dir, timeout_ms?)`

(All take `profile_id` as the first argument.)

## Typical agent flow

1. `create_profile` (or `create_temporary_profile`) — optionally with a `proxy`.
2. `browser_navigate(profile_id, "https://…")` — starts the browser with
   CDP and opens the page.
3. `browser_evaluate` / `browser_screenshot` / `browser_click` / `browser_fill`.

### Human input

`browser_click` and `browser_fill` go through Playwright: instant, and
they look it. The `human_*` tools go through the patched core's `Motion`
domain instead — the pointer travels a real trajectory whose duration
obeys Fitts's law, and text is typed key by key with log-normal gaps,
digraph-dependent timing and key overlap. Nothing is injected into the
page to do it.

They take the same selectors as everything else; the wrapper resolves the
element, scrolls it into view, and hands the core the coordinates and the
element's real width (which is what makes a small target take longer to
reach than a large one). Give `x` and `y` instead of a selector when you
already know where to go.

```
human_fill(profile_id, "#email", "ada@example.com")
human_fill(profile_id, "#email", "new@example.com", clear: true)
human_click(profile_id, "button[type=submit]")
```

`clear: true` selects the current value with a triple click rather than a
keyboard shortcut, so the clearing is as human as the typing. `human_type`
types into whatever has focus, for the cases where the focus is already
where you want it.

These calls take **real time** — `human_fill` returns when the last key is
up, and reports how long the move and the typing took. Budget for it the
way you would for a person.
4. `stop_profile` when done (temporary profiles self-delete on close).

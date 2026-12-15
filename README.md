# deskd

deskd is a small native program that lets an LLM client such as Claude see
and operate a Windows desktop through the Model Context Protocol (MCP):
take screenshots, list and arrange windows, move the mouse, type, read and
drive UI Automation elements, read text with OCR, launch allowlisted apps,
use the clipboard, and (if you turn it on) run shell commands.

Every call goes through the same gate: a pause check (kill switch), a rate
limiter, a per-tool policy (allow / ask / deny), an optional confirmation
dialog on your desktop, and an append-only audit log.

It is a single 2.4 MB executable written in Rust. Windows is the only
implemented platform; the platform layer is a trait, and Linux and macOS
backends can be added behind it later (today they compile to a stub that
returns "not implemented").

![A window captured through the screenshot tool](docs/screenshot-tool.png)

*A test window captured through the `screenshot` tool during the desktop
smoke test, after deskd clicked its button, typed into its text box and
ticked its checkbox.*

![The same window through screenshot_marks](docs/screenshot-marks.png)

*The same window through `screenshot_marks`: each interactive element gets a
number that `click_mark` accepts.*

## Tools

| Tool | Default | What it does |
|---|---|---|
| `status` | allow | Version, pause state, kill-switch hotkey, effective policy, file paths. Works while paused. |
| `screenshot` | allow | PNG of the desktop, one monitor, one window, or a region. Downscaled to a 1568 px long edge unless told otherwise; the reply gives the mapping back to screen pixels. |
| `screenshot_marks` | allow | Window screenshot with numbered boxes over interactive elements, plus the list of marks. |
| `ocr` | allow | Text recognition (Windows.Media.Ocr, local) for a window, monitor, region or the desktop. Lines and words with screen coordinates; `find` returns matching lines and their centre points. |
| `list_windows` | allow | Visible top-level windows: id, title, process, bounds, state. |
| `list_monitors` | allow | Monitors with bounds, work area, DPI and scale factor. |
| `list_processes` | allow | Process list (pid, parent, name, threads). |
| `cursor_position` | allow | Current cursor position. |
| `focus_window`, `move_window`, `resize_window`, `minimize_window` | allow | Window management. Move/resize take the visible frame, not the invisible resize border. |
| `mouse_move`, `mouse_scroll` | allow | Pointer movement and wheel. |
| `mouse_click`, `mouse_drag` | ask | Clicks (1 to 3) and drags with any button. |
| `type_text` | ask | Types Unicode text. |
| `key_combo` | ask | A key or combination such as `ctrl+shift+s`. |
| `ui_tree` | allow | A window's UI Automation tree (control view), with paths. |
| `ui_find` | allow | Elements matching name, control type, automation id and/or path. |
| `ui_wait` | allow | Waits until an element appears or disappears, up to 60 s. |
| `ui_element_at` | allow | The element under a screen point. |
| `ui_click` | ask | Invokes an element (Invoke pattern, mouse click at its centre as fallback). |
| `ui_action` | ask | invoke, toggle, set_value, get_value, focus, expand, collapse, select. |
| `click_mark` | ask | Any `ui_action` action on a mark from the last `screenshot_marks`. |
| `launch_app` | ask | Starts a program from the policy allowlist. |
| `clipboard_get`, `clipboard_set` | ask | Clipboard text. `clipboard_get` reports whether the clipboard holds anything besides text. |
| `macro_record_start`, `macro_record_stop`, `macro_list` | allow | Record successful calls into a named macro saved as JSON. |
| `macro_run`, `macro_delete` | ask | Replay or delete a macro. |
| `events_subscribe`, `events_unsubscribe`, `events_poll` | allow | Window opened/closed, focus changed, title changed. |
| `run_shell` | deny | `cmd.exe /C` with a timeout and capped output. Needs `[shell] enabled = true` as well as a non-deny decision. |

Coordinates everywhere are physical pixels on the virtual desktop. deskd
runs per-monitor DPI aware, so a scaled monitor does not distort them, and
monitors left of or above the primary have negative coordinates.

Typing and clicking tools accept `expect_window_id`: the input is only sent
if that window is in the foreground, and typing re-checks between chunks, so
text cannot spill into another window if focus changes halfway.

## How it works

```
MCP client ──stdio──┐
                    ├─> JSON-RPC / MCP layer ──> gate ──> tool ──> Platform trait ──> Win32 / UIA / WinRT OCR
MCP client ──HTTP───┘   (src/mcp.rs)              │
  127.0.0.1 + bearer                              ├─ kill switch (pause)
                                                  ├─ rate limiter (global + per tool)
                                                  ├─ client scope, policy allow/ask/deny
                                                  ├─ confirmation dialog for "ask"
                                                  └─ audit log (JSONL)
```

- `src/mcp.rs`: protocol handling and the gate. Supports MCP 2025-11-25 and
  earlier (`initialize` and sessions) and the stateless 2026-07-28 revision
  (`server/discover`, per-request `_meta` protocol version).
- `src/stdio.rs`, `src/http.rs`: transports. HTTP is the streamable HTTP
  transport on `127.0.0.1` only, with `Mcp-Session-Id` sessions for the
  older protocol and header validation (`MCP-Protocol-Version`, `Mcp-Method`,
  `Mcp-Name`) for the stateless one. There is no server-to-client SSE stream.
- `src/tools.rs`: tool schemas, argument parsing (unknown fields rejected,
  sizes bounded), the text shown in confirmation dialogs, and execution.
- `src/platform/`: the `Platform` trait, the Windows backend (`win/`), a
  mock used by unit tests, and the stub for other systems.
- `src/policy.rs`, `src/ratelimit.rs`, `src/audit.rs`, `src/signing.rs`:
  the security pieces described next.
- `src/marks.rs`, `src/macros.rs`, `src/events.rs`: set-of-marks drawing,
  macro storage, the event watcher.

Tool calls run one at a time (one lock around execution). While a
confirmation dialog is open, nothing else can send input, so a model cannot
click its own approval.

## Security model

deskd assumes the model and the MCP client may be wrong or manipulated (for
example by prompt injection from a web page it is reading) and that the
person at the desktop is the authority.

- **Policy file** (`%APPDATA%\deskd\policy.toml`, created on first run with
  the defaults in the table above). Each tool is `allow`, `ask` or `deny`;
  unlisted tools use `default`. Unknown tool names and unknown keys are
  errors, so a typo cannot silently weaken it. Restart deskd after editing.
- **Confirmation dialog** for `ask`: a topmost Yes/No box that names the
  client and says exactly what will happen ("Type 23 characters into window
  1234 (Untitled - Notepad): ..." or, for a macro, every step). No is the
  default button. No answer within `confirm.timeout_secs` (60 s) counts as
  No. With `--no-dialogs` every `ask` is refused.
- **Kill switch**: `ctrl+alt+shift+k` (configurable) toggles pause; the tray
  menu does the same. While paused every tool except `status` is refused,
  pause is re-checked after a confirmation dialog, and long operations (drags,
  typing, waits, macros) stop at their next step. A model can press the
  hotkey through `key_combo` and pause deskd, but nothing it can call will
  resume it.
- **Launch allowlist**: `launch_app` only starts programs listed in
  `[launch] allow`, and it runs the allowlist entry, not the string the model
  sent. Shells and script hosts should not be added.
- **Shell**: `run_shell` is denied by default and also needs
  `[shell] enabled = true`.
- **Rate limits**: a token bucket for all calls (10/s, burst 30) plus
  tighter ones for `type_text`, `launch_app` and `run_shell`.
- **HTTP transport**: binds to `127.0.0.1` only, requires
  `Authorization: Bearer <token>`, rejects requests whose `Host` is not
  loopback or whose `Origin` is not a loopback origin (DNS rebinding and
  browser pages). The token is 32 random bytes, generated on first run,
  stored in `%APPDATA%\deskd\token` and compared in constant time. The config
  folder and the token file get a protected ACL that grants access to the
  current user only. Failed authentications are logged without the token.
- **Audit log** (`%APPDATA%\deskd\audit.jsonl`): one JSON object per line
  for every call: time, client, transport, tool, arguments, decision
  (`allow`, `ask:approved`, `ask:declined`, `ask:timeout`, `deny`,
  `rate_limited`, `paused`, ...), outcome and duration, plus pause/resume
  and auth failures. Opened in append mode. Values under keys that look
  like secrets (token, password, authorization, ...) are masked and long
  strings are truncated.
- **Client scopes** (optional): `[clients."name"] tools = [...]` limits a
  client, by the name it sends in `clientInfo`, to a list of tools; other
  tools are refused and hidden from `tools/list`. The name is self-reported,
  so this keeps well-behaved clients in their lane; it is not
  authentication.
- **Signed policy** (optional): `deskd sign-policy` creates `policy.key` and
  writes an HMAC-SHA256 of the policy to `policy.toml.sig`. From then on
  deskd refuses to start if the policy was changed without re-signing. This
  catches edits by scripts or other tools; it does not stop malware running
  as you, which can read the key.

What deskd cannot protect against: anything already running as your user
can read the token and the key, and Windows does not let a normal process
inject input into elevated (administrator) windows or the secure desktop
(UAC prompts, the lock screen). deskd does not try to work around either.

## Build, run, test

Built and tested with Rust 1.98 (edition 2024) on Windows 11. Windows 10 should work but was not tested.

```
cargo build --release
target\release\deskd.exe init       # creates %APPDATA%\deskd with policy.toml and token
target\release\deskd.exe stdio      # MCP over stdin/stdout
target\release\deskd.exe http       # MCP over http://127.0.0.1:8765/mcp
target\release\deskd.exe token      # prints the HTTP bearer token
target\release\deskd.exe check-policy
target\release\deskd.exe sign-policy
target\release\deskd.exe bench
```

Options: `--port N`, `--no-tray`, `--no-hotkey`, `--no-dialogs`.
`DESKD_CONFIG_DIR` overrides the config folder (the tests use it).

### Claude Desktop

In `claude_desktop_config.json`:

```json
{
  "mcpServers": {
    "deskd": {
      "command": "C:\\tools\\deskd.exe",
      "args": ["stdio"]
    }
  }
}
```

### Claude Code

Over stdio:

```
claude mcp add deskd -- C:\tools\deskd.exe stdio
```

Or over HTTP, with `deskd http` already running:

```
claude mcp add --transport http deskd http://127.0.0.1:8765/mcp --header "Authorization: Bearer <output of deskd token>"
```

### Tests

```
cargo test
python scripts/desktop_smoke.py target\release\deskd.exe
```

`cargo test` runs 56 unit tests (policy evaluation, rate limiter, audit log,
JSON-RPC and MCP handling for both protocol eras, tool argument parsing,
set-of-marks selection and drawing, macro storage and replay, event diffing,
client scopes, policy signing against the RFC 4231 HMAC vector) against a
mock platform, and 4 integration tests that start the real binary:

- over stdio: `initialize`, `tools/list`, `list_windows`, `list_monitors`,
  reading the cursor and moving it to where it already is, a clipboard round
  trip that restores the previous text (skipped when the clipboard holds
  non-text data), denied and unknown tools, an `ask` with dialogs disabled,
  and a check that every call reached the audit log and the token did not;
- stateless 2026-07-28 requests without `initialize`;
- over HTTP: missing and wrong tokens (401), a foreign `Origin` (403),
  sessions, `GET`/`DELETE`, and the modern header checks;
- a signed policy that blocks startup after an edit and works again after
  re-signing.

`scripts/desktop_smoke.py` exercises the real desktop against a throwaway
WinForms window it creates: window listing, move/resize, focus, UI
Automation (tree, find, invoke, toggle, set/get value, wait for an element
that appears later, element at a point), typing into the window's own text
box with `expect_window_id`, a real mouse click (cursor put back afterwards),
window and desktop screenshots, set-of-marks plus `click_mark`, OCR with
`find`, recording and replaying a macro, title-change events by poll and by
stdio notification, an `ask` dialog that times out, the kill-switch hotkey,
and the token file's ACL. It touches nothing outside that window except the
cursor (restored), focus, one auto-declined dialog and a test hotkey.

### Measured latency

`deskd bench --iterations 30`, release build, one 1920x1080 monitor at 150 %,
through the full server path (JSON in and out, policy, rate limiter, audit
write), transport not included:

| Call | p50 ms | p95 ms |
|---|---|---|
| status | 0.06 | 0.07 |
| cursor_position | 0.01 | 0.05 |
| mouse_move (to the current position) | 0.02 | 0.11 |
| list_windows | 0.28 | 0.69 |
| list_monitors | 0.10 | 0.25 |
| ui_element_at | 2.13 | 5.02 |
| screenshot, desktop downscaled to 1568 px | 84.7 | 100.6 |
| screenshot, primary monitor at full resolution | 76.4 | 86.8 |
| ocr, 600x200 region | 16.9 | 19.3 |

Screenshots are dominated by PNG encoding. Numbers will differ on other
machines; run `deskd bench` to get your own.

## Limitations

- Windows only. The Linux and macOS backends do not exist yet.
- Not tested with Claude Desktop or Claude Code themselves; the protocol was
  tested with the test clients above. Event notifications use a deskd
  specific method (`notifications/deskd/event`) that clients may ignore;
  `events_poll` works everywhere. HTTP has no push channel.
- Events come from polling every 250 ms, so a window that opens and closes
  between two polls is missed.
- Input goes through `SendInput`. It cannot reach elevated windows unless
  deskd itself runs elevated, and does not work on the secure desktop. Some
  programs (games, some remote-desktop clients) ignore synthesized Unicode
  typing.
- Windows that are not DPI aware are bitmap-stretched by Windows on scaled
  monitors. Moving and resizing them can land 1 px off, and their window
  screenshots are copied from the screen, so overlapping windows show in
  the capture. Minimized windows cannot be captured.
- `ocr` needs an OCR language pack for the language (Windows installs one
  for the display language). Small text reads better with a region
  screenshot at full resolution.
- `set-of-marks` and `click_mark` depend on the target app exposing UI
  Automation; custom-drawn apps may show few or no marks. A mark refers to a
  tree path; if the UI changes, `click_mark` fails rather than guessing.
- The tray menu items (Pause/Resume, Open audit log, Open config folder,
  Quit) were not exercised by the automated tests; adding and removing the
  icon was. The confirmation dialog's Yes path is covered by unit tests with
  a scripted confirmer and its timeout path by the desktop smoke test, not by
  a human click in an automated run.
- Multi-monitor handling was run on a single-monitor setup.

## License

MIT

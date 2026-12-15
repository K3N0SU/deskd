
import argparse
import base64
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

TITLE = f"deskd smoke test {os.getpid()}"

FORM_PS = r"""
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()
$f = New-Object System.Windows.Forms.Form
$f.Text = '__TITLE__'
$f.StartPosition = 'Manual'
$f.Location = New-Object System.Drawing.Point(120, 120)
$f.Size = New-Object System.Drawing.Size(460, 300)
$f.TopMost = $true
$f.Font = New-Object System.Drawing.Font('Segoe UI', 10)
$b = New-Object System.Windows.Forms.Button
$b.Text = 'Press me'; $b.Name = 'pressButton'
$b.Location = New-Object System.Drawing.Point(20, 20); $b.Size = New-Object System.Drawing.Size(140, 36)
$l = New-Object System.Windows.Forms.Label
$l.Text = 'not pressed'; $l.Name = 'statusLabel'
$l.Location = New-Object System.Drawing.Point(180, 28); $l.Size = New-Object System.Drawing.Size(240, 24)
$b.Add_Click({ $script:n++; $l.Text = "pressed $($script:n)"; $f.Text = "__TITLE__ ($($script:n))" })
$t = New-Object System.Windows.Forms.TextBox
$t.Name = 'nameBox'; $t.AccessibleName = 'Name field'
$t.Location = New-Object System.Drawing.Point(20, 76); $t.Size = New-Object System.Drawing.Size(400, 28)
$c = New-Object System.Windows.Forms.CheckBox
$c.Text = 'Enable thing'; $c.Name = 'thingCheck'
$c.Location = New-Object System.Drawing.Point(20, 120); $c.Size = New-Object System.Drawing.Size(200, 28)
$late = New-Object System.Windows.Forms.Timer
$late.Interval = 1500
$late.Add_Tick({ $late.Stop(); $x = New-Object System.Windows.Forms.Button; $x.Text = 'Late button'; $x.Location = New-Object System.Drawing.Point(20, 170); $x.Size = New-Object System.Drawing.Size(140, 36); $f.Controls.Add($x) })
$f.Controls.AddRange(@($b, $l, $t, $c))
$f.Add_Shown({ $late.Start() })
[void]$f.ShowDialog()
"""

POLICY = """
default = "allow"
[tools]
run_shell = "deny"
launch_app = "deny"
type_text = "allow"
clipboard_get = "allow"
clipboard_set = "allow"
key_combo = "allow"
mouse_scroll = "ask"
[confirm]
timeout_secs = 3
[hotkey]
kill_switch = "ctrl+alt+shift+f12"
"""

passed = 0


def check(cond, what):
    global passed
    if not cond:
        print(f"FAIL: {what}")
        sys.exit(1)
    passed += 1
    print(f"ok   {what}")


class Deskd:
    def __init__(self, exe, cfg, extra=()):
        env = dict(os.environ, DESKD_CONFIG_DIR=cfg)
        self.p = subprocess.Popen(
            [exe, "stdio", "--no-tray", *extra],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=None,
            env=env,
        )
        self.id = 0
        self.notes = []
        r = self.req("initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                    "clientInfo": {"name": "desktop-smoke", "version": "1"}})
        assert r["result"]["serverInfo"]["name"] == "deskd"
        self.note("notifications/initialized")

    def note(self, method, params=None):
        msg = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            msg["params"] = params
        self.p.stdin.write((json.dumps(msg) + "\n").encode())
        self.p.stdin.flush()

    def req(self, method, params):
        self.id += 1
        self.p.stdin.write((json.dumps({"jsonrpc": "2.0", "id": self.id, "method": method,
                                        "params": params}) + "\n").encode())
        self.p.stdin.flush()
        while True:
            line = self.p.stdout.readline()
            if not line:
                raise RuntimeError("deskd closed stdout")
            msg = json.loads(line)
            if "id" not in msg:
                self.notes.append(msg)
                continue
            if msg.get("id") == self.id:
                return msg

    def call(self, name, args=None):
        t0 = time.perf_counter()
        r = self.req("tools/call", {"name": name, "arguments": args or {}})
        ms = (time.perf_counter() - t0) * 1000
        if "error" in r:
            return {"isError": True, "text": r["error"]["message"], "ms": ms}
        res = r["result"]
        res["ms"] = ms
        res["text"] = next((c["text"] for c in res["content"] if c["type"] == "text"), "")
        return res

    def close(self):
        self.p.stdin.close()
        self.p.wait(timeout=10)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--png")
    ap.add_argument("--full-png")
    ap.add_argument("--marks-png")
    a = ap.parse_args()

    cfg = tempfile.mkdtemp(prefix="deskd-smoke-")
    with open(os.path.join(cfg, "policy.toml"), "w") as f:
        f.write(POLICY)

    exe = os.path.abspath(a.exe)
    form = subprocess.Popen(["powershell", "-NoProfile", "-STA", "-Command",
                             FORM_PS.replace("__TITLE__", TITLE)])
    d = None
    try:
        d = Deskd(exe, cfg)
        run(d, a)
    finally:
        if d is not None:
            try:
                d.close()
            except Exception:
                d.p.kill()
        form.kill()
    acl = subprocess.run(["icacls", os.path.join(cfg, "token")], capture_output=True, text=True).stdout
    user = os.environ.get("USERNAME", "")
    entries = [l.strip() for l in acl.splitlines()[0:-2] if ":" in l]
    print("token ACL:", entries)
    check(len(entries) == 1 and user.lower() in acl.lower() and "(F)" in acl, "token file ACL is current user only")
    check(not open(os.path.join(cfg, "audit.jsonl")).read().count(open(os.path.join(cfg, "token")).read().strip()),
          "token not present in the audit log")
    shutil.rmtree(cfg, ignore_errors=True)
    print(f"\nall {passed} checks passed")


def run(d, a):
    win = None
    for _ in range(100):
        r = d.call("list_windows", {"title_contains": TITLE})
        ws = r["structuredContent"]["windows"]
        if ws:
            win = ws[0]
            break
        time.sleep(0.1)
    check(win is not None, "test window listed by list_windows")
    wid = win["id"]
    check(win["process"].lower().startswith("powershell"), f"window process is {win['process']}")

    mons = d.call("list_monitors")["structuredContent"]["monitors"]
    check(len(mons) >= 1 and any(m["primary"] for m in mons), f"{len(mons)} monitor(s), dpi {[m['dpi'] for m in mons]}")

    check(not d.call("move_window", {"window_id": wid, "x": 200, "y": 160})["isError"], "move_window")
    check(not d.call("resize_window", {"window_id": wid, "width": 520, "height": 320})["isError"], "resize_window")
    b = next(w for w in d.call("list_windows", {"title_contains": TITLE})["structuredContent"]["windows"])["bounds"]
    off = max(abs(b["x"] - 200), abs(b["y"] - 160), abs(b["width"] - 520), abs(b["height"] - 320))
    check(off <= 1, f"bounds after move/resize within 1 px: {b}")
    r = d.call("focus_window", {"window_id": wid})
    check(not r["isError"], f"focus_window: {r['text'][:80]}")

    tree = d.call("ui_tree", {"window_id": wid, "max_depth": 4})
    check(not tree["isError"] and tree["structuredContent"]["node_count"] >= 5,
          f"ui_tree returned {tree['structuredContent'].get('node_count')} nodes")
    found = d.call("ui_find", {"window_id": wid, "control_type": "Button"})["structuredContent"]["elements"]
    check(any(e["name"] == "Press me" for e in found), f"ui_find buttons: {[e['name'] for e in found]}")
    r = d.call("ui_click", {"window_id": wid, "name": "Press me", "exact": True})
    check(not r["isError"] and r["structuredContent"]["method"] == "invoke", f"ui_click via {r['structuredContent'].get('method')}")
    r = d.call("ui_wait", {"window_id": wid, "name": "pressed 1", "timeout_ms": 3000})
    check(not r["isError"], f"label changed to 'pressed 1' ({r['structuredContent'].get('waited_ms')} ms)")
    r = d.call("ui_wait", {"window_id": wid, "name": "Late button", "timeout_ms": 5000})
    check(not r["isError"], f"ui_wait saw a control added later ({r['structuredContent'].get('waited_ms')} ms)")
    r = d.call("ui_wait", {"window_id": wid, "name": "never there", "timeout_ms": 400})
    check(r["isError"] and "timed out" in r["text"], "ui_wait times out on a missing element")
    r = d.call("ui_action", {"window_id": wid, "name": "Enable thing", "action": "toggle"})
    check(r["structuredContent"].get("toggle_state") == "on", f"toggle checkbox -> {r['structuredContent'].get('toggle_state')}")
    r = d.call("ui_action", {"window_id": wid, "name": "Name field", "action": "set_value", "value": "set by UIA"})
    check(not r["isError"], "set_value on the text box")
    r = d.call("ui_action", {"window_id": wid, "name": "Name field", "action": "get_value"})
    check(r["structuredContent"].get("value") == "set by UIA", f"get_value -> {r['structuredContent'].get('value')!r}")

    d.call("ui_action", {"window_id": wid, "name": "Name field", "action": "focus"})
    check(not d.call("key_combo", {"keys": "ctrl+a", "expect_window_id": wid})["isError"], "key_combo ctrl+a")
    r = d.call("type_text", {"text": "typed: héllo 123", "expect_window_id": wid})
    check(not r["isError"], "type_text")
    r = d.call("ui_action", {"window_id": wid, "name": "Name field", "action": "get_value"})
    check(r["structuredContent"].get("value") == "typed: héllo 123", f"text box now {r['structuredContent'].get('value')!r}")
    r = d.call("type_text", {"text": "x", "expect_window_id": 1})
    check(r["isError"] and "foreground" in r["text"], "type_text refused when expect_window_id is not foreground")

    cur = d.call("cursor_position")["structuredContent"]
    btn = next(e for e in d.call("ui_find", {"window_id": wid, "name": "Press me", "exact": True})["structuredContent"]["elements"])
    bx, by = btn["bounds"]["x"] + btn["bounds"]["width"] // 2, btn["bounds"]["y"] + btn["bounds"]["height"] // 2
    at = d.call("ui_element_at", {"x": bx, "y": by})["structuredContent"]
    check(at["name"] == "Press me", f"ui_element_at({bx},{by}) -> {at['name']!r}")
    check(not d.call("mouse_click", {"x": bx, "y": by})["isError"], "mouse_click on the button")
    r = d.call("ui_wait", {"window_id": wid, "name": "pressed 2", "timeout_ms": 3000})
    check(not r["isError"], "button saw the real mouse click ('pressed 2')")
    d.call("mouse_move", {"x": cur["x"], "y": cur["y"]})
    back = d.call("cursor_position")["structuredContent"]
    check((back["x"], back["y"]) == (cur["x"], cur["y"]), "cursor restored to its original position")

    shot = d.call("screenshot_marks", {"window_id": wid})
    listing = shot["content"][2]["text"]
    marks = {}
    for line in listing.splitlines():
        num, rest = line.split(" ", 1)
        marks[rest] = int(num[1:])
    check("Button \"Press me\"" in marks and "Edit \"Name field\"" in marks, f"screenshot_marks listed {len(marks)} marks")
    if a.marks_png:
        with open(a.marks_png, "wb") as f:
            f.write(base64.b64decode(shot["content"][0]["data"]))
    r = d.call("click_mark", {"mark": marks["Button \"Press me\""]})
    check(not r["isError"], f"click_mark #{marks['Button \"Press me\"']} via {r['structuredContent'].get('method')}")
    check(not d.call("ui_wait", {"window_id": wid, "name": "pressed 3", "timeout_ms": 3000})["isError"], "click_mark pressed the button ('pressed 3')")
    r = d.call("click_mark", {"mark": marks["Edit \"Name field\""], "action": "get_value"})
    check(r["structuredContent"].get("value") == "typed: héllo 123", "click_mark get_value on the text box")

    r = d.call("ocr", {"window_id": wid})
    check(not r["isError"] and "Press me" in r["structuredContent"]["text"], f"ocr read the window ({r['structuredContent'].get('language')}): {r['structuredContent'].get('text', '')[:60]!r}")
    r = d.call("ocr", {"window_id": wid, "find": "enable thing"})
    m = r["structuredContent"]["matches"]
    cb = next(e for e in d.call("ui_find", {"window_id": wid, "name": "Enable thing"})["structuredContent"]["elements"])["bounds"]
    inside = m and cb["x"] <= m[0]["center"]["x"] <= cb["x"] + cb["width"] and cb["y"] <= m[0]["center"]["y"] <= cb["y"] + cb["height"]
    check(bool(inside), f"ocr find 'enable thing' centre {m[0]['center'] if m else None} lies inside the checkbox {cb}")

    check(not d.call("macro_record_start", {"name": "smoke-press"})["isError"], "macro_record_start")
    d.call("ui_click", {"window_id": wid, "name": "Press me", "exact": True})
    r = d.call("macro_record_stop")
    check(len(r["structuredContent"]["steps"]) == 1, "macro saved with 1 step")
    r = d.call("macro_run", {"name": "smoke-press"})
    check(not r["isError"] and r["structuredContent"]["ran"] == 1, "macro_run replayed the step")
    check(not d.call("ui_wait", {"window_id": wid, "name": "pressed 5", "timeout_ms": 3000})["isError"], "button pressed by recording and by replay ('pressed 5')")
    d.call("macro_delete", {"name": "smoke-press"})

    r = d.call("events_subscribe", {"kinds": ["title_changed", "focus_changed"]})
    check(not r["isError"], "events_subscribe")
    time.sleep(0.4)
    d.call("ui_click", {"window_id": wid, "name": "Press me", "exact": True})
    r = d.call("events_poll", {"wait_ms": 3000})
    evs = r["structuredContent"]["events"]
    check(any(e["kind"] == "title_changed" and e["window_id"] == wid for e in evs), f"events_poll saw title_changed ({[e['kind'] for e in evs]})")
    pushed = [n for n in d.notes if n.get("method") == "notifications/deskd/event"]
    check(any(n["params"]["kind"] == "title_changed" for n in pushed), f"{len(pushed)} event notification(s) pushed over stdio")
    d.call("events_unsubscribe")

    shot = d.call("screenshot", {"window_id": wid})
    img = next(c for c in shot["content"] if c["type"] == "image")
    png = base64.b64decode(img["data"])
    meta = json.loads(shot["text"])
    check(png[:8] == b"\x89PNG\r\n\x1a\n" and meta["width"] > 100, f"window screenshot {meta['width']}x{meta['height']} ({len(png)} bytes)")
    if a.png:
        with open(a.png, "wb") as f:
            f.write(png)
    full = d.call("screenshot", {})
    fmeta = json.loads(full["text"])
    check(not full["isError"], f"full-screen screenshot {fmeta['source_width']}x{fmeta['source_height']} -> {fmeta['width']}x{fmeta['height']}")
    if a.full_png:
        with open(a.full_png, "wb") as f:
            f.write(base64.b64decode(next(c for c in full["content"] if c["type"] == "image")["data"]))

    t0 = time.time()
    r = d.call("mouse_scroll", {"x": bx, "y": by, "dy": -1})
    check(r["isError"] and "before the timeout" in r["text"] and 2.5 < time.time() - t0 < 8,
          f"ask dialog auto-declined after {time.time() - t0:.1f} s")

    st = d.call("status")["structuredContent"]
    check(st["kill_switch"]["registered"], "kill-switch hotkey registered")
    d.call("key_combo", {"keys": "ctrl+alt+shift+f12"})
    time.sleep(0.3)
    check(d.call("status")["structuredContent"]["paused"], "hotkey paused deskd")
    r = d.call("cursor_position")
    check(r["isError"] and "paused" in r["text"], "tool calls refused while paused")


if __name__ == "__main__":
    main()

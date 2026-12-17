# Freefall for Windows

The Windows client: the shared Rust core (`../core`) plus real Windows
backends. One binary, `freefall-windows`, talks to the brain over the loopback
WebSocket like the macOS app does.

```
freefall-windows [--brain ws://127.0.0.1:8765/v1/session] [--text "..."]
                 [--mode dry-run|background|guide|drive] [--private APP] [--seconds N]
                 [--display N] [--confirm-ui] [--horizon [--horizon-focus]]
freefall-windows --fake ...      # fake backends, any OS: nothing captured or touched
```

Dry-run is the default. Full screen is the default capture scope; `--private
APP` (the executable name, e.g. `notepad`) binds the session to the topmost
running instance of that app (pid plus process creation time). The client
prints what it shares before the first frame, and Windows draws its yellow
capture border around it while the run lasts. Esc twice stops everything.

Command results and replies go to stdout. The exit status is 0 when the task
is done, when you stopped it with Esc twice, or when there was no `--text`
(a connection check); 1 when the brain stopped the task, `--seconds` ran out
first or the run failed (no brain, for one), with the reason on stderr; 2 for bad arguments, including a blank
`--text`. The Linux client (`freefall-linux`) shares this runner.

If every build script fails on Windows with `LNK1104: cannot open file
...build_script_build-*.exe`, the checkout path is too long: files under
`clients\target` add about 130 characters, and the linker cannot open paths
over 260. Clone to a shorter path, or point Cargo at a short folder for the
session:

```powershell
$env:CARGO_TARGET_DIR = "C:\ft"
```

## What each part does

| Part | Windows API | Decisions (tested on any OS) |
|---|---|---|
| Process identity, window list | `OpenProcess` + `GetProcessTimes` (exited processes refused), `EnumWindows`, `IsWindowVisible`, `IsIconic`, `DWMWA_CLOAKED`, `DWMWA_EXTENDED_FRAME_BOUNDS` | `winlist.rs` |
| Capture, full screen | Windows.Graphics.Capture monitor item, D3D11 staging readback, WIC JPEG | `frame.rs` (crop, downscale to 1920 wide) |
| Capture, Private mode | one capture item per top-level window of the target, composited on black; no window or a failed window capture means no frame; `Frame.owner` is the target | `frame.rs` (composite), `winlist.rs` (paint order) |
| Accessibility | `IUIAutomation`, `ElementFromHandleBuildCache` on the target's windows, one cache request (control view, subtree) | `uia.rs` (`to_ax`, rect mapping, re-locating an element) |
| Secure fields | `IsPassword` cached; the value is never in the cache request and is read afterwards for plain fields only, never for a password field or under one; a password field is never acted on by element | `uia.rs` (`reads_value`, `plan_act`) |
| Act, background | `InvokePattern`, `TogglePattern`, `SelectionItemPattern`, `ExpandCollapsePattern`, `ValuePattern.SetValue`, `SetFocus`; raw lines as messages posted to the target's own windows (`WindowFromPoint` checked against the target; keys go to the target thread's focus window, or, when Windows reports none because the app is in the background, its caret window, active window, then topmost window). The pointer never moves. Shortcuts with modifiers need drive mode. | `uia.rs` (`plan_act`), `background.rs`, `winlist.rs` (`first_window`) |
| Act, drive | `SendInput`, every record tagged `EVENT_TAG` in `dwExtraInfo`; refused while the user holds left or right Shift, Ctrl, Alt or Win (keys the agent holds itself are left out); in Private mode every point and press must be on the target's window and keys go out only while it is in front; punctuation through `VkKeyScanExW` on the foreground layout | `keys.rs` (`drive`, `modifier_guard`, `require_on_target`) |
| Held keys and buttons | what the agent holds (`hold control`, `hold mouse`) is tracked and let go of on Esc twice, takeover, `release all`, a `SendInput` that Windows cuts short (including a character left half typed) and exit; `computer.input.nack` lists what was released | core `plan::Held`, `Input::release_all`; `keys.rs` |
| Esc twice, takeover | `WH_KEYBOARD_LL` and `WH_MOUSE_LL` on their own thread, never swallowing input; the session polls them between brain messages and before every command; if the hook loop fails (`GetMessageW` returns -1) the session stops as if Esc was pressed twice | `hooks.rs`, core `safety.rs`, `session.rs` (`poll_user`) |

Esc twice stops the session in every mode. Takeover (user input interrupting
the agent) applies while commands run or the agent holds a key or button,
and not in background or guide mode, as in the macOS app: the rest of the
batch never runs and held keys are let go.

Esc twice may not reach Freefall while a window running as administrator
has focus: Windows does not pass input meant for an elevated window to a
non-elevated process's hooks. Click a normal window first, or close the
terminal running `freefall-windows`. The client says so before the first frame.

General-purpose Drive remains disabled. The Windows-only Horizon profiles
below have a local consent UI and are limited to a verified remote canvas.

The session sends `platform: "windows"` in `session.create`, so the brain plans
ctrl shortcuts (`cmd` is the Windows key there), the safety gate confirms
Shift+Delete and checks other combos for risk, and typed text goes through
the Windows shell deny rules.

Coordinates: the client is per-monitor DPI aware (v2), so global points are
physical pixels and every display reports scale 1. Full-screen capture uses
the primary monitor (display 1). At startup, `--private APP` picks the monitor
showing the largest part of the app's topmost visible window. It stays on
that monitor for the session. If you move the app to another monitor, start
a new session there. With several windows of the same app, pass
`--display 2` to select the second monitor without moving the window. The
primary display is 1. If the chosen display is absent or has no window owned
by the target, capture fails closed.

## Confirm individual actions on Windows

`--confirm-ui` enables a local Windows prompt for each confirmation request
in a real private background session. Only an explicit Yes accepts the
displayed request. No is the default. Cancel, expiry, a changed process or
focused window, and duplicate requests deny the action. Press Esc twice to
stop. A headless run without this option continues to deny confirmations.
Blocked commands stay blocked. This flag alone cannot enable Drive.

```text
freefall-windows --private vmware-view --display 2 --mode background --confirm-ui --brain ws://127.0.0.1:8765/v1/session --text "Check the active console"
```

The brain must already be listening on the local address. A remote desktop may
ignore posted background messages. Check the next frame before sending
another command.

## Horizon virtual desktops

A remote Windows application runs inside the guest. Local UI Automation does
not establish which control in the guest owns keyboard focus. In a Horizon
session the client frame and the remote canvas can belong to different
processes. The opt-in Windows backend requires one visible, verified
vmware-remotemks.exe child of vmware-view.exe in the same installation
directory. It pins both process creation times, window handles, keyboard
focus, and the center hit test. It rejects ambiguous canvases, foreground
loss and mismatched command grants. A separate full-screen connection bar
is not a remote canvas. Only client windows are captured.

Use a local Freefall brain and a private target. The following flags are
added to the regular brain URL, task and timeout arguments.

| Operation | Flags |
| --- | --- |
| Observe | `--private vmware-view --display 2 --mode dry-run` |
| One left click in the guest | `--private vmware-view --display 2 --mode drive --confirm-ui --horizon --horizon-focus` |
| Single-line keyboard input | `--private vmware-view --display 2 --mode drive --confirm-ui --horizon` |

The display index is an example. Choose the monitor containing the client.
Foreground attachment requests activation once. Windows can decline it.
The client does not reposition the window. The local operator authorizes
a session lasting at most 300 seconds, then reviews each operation. The
brain must request confirmation for every acting command. For a local
Freefall 0.2.0 bridge set risk_threshold to 0 and risk_fast_path to false
for these profiles. The client consumes one command ID and the exact line
per approval. Esc twice stops the session.

First verify the private frame. If necessary, use a separate focus connection
to click an inert part of the guest app or its text field, verify the guest
caret, disconnect and open a keyboard connection. Only plain keys represented
by the active layout without modifiers are supported. The keyboard profile
does not use the clipboard or mouse. Always check the guest echo in a fresh
frame before sending Return. An accepted input batch does not prove delivery
to the guest. Stop on stale frames, lost focus or inconsistent output.
Windows foreground events are subject to a focus race even after validation.

### Optional stdio MCP adapter

The [Windows adapter](mcp/windows_mcp.py) uses the Freefall 0.2.0 Python
runtime with MCP and pywin32 (tested with pywin32 312). It starts a private
loopback server and expects `freefall-windows.exe` next to the Python files.
The adapter selects display 2 for Horizon. For a different monitor, change
the `"--display", "2"` argument in the staged copy of `windows_mcp.py` before
connecting. Display 1 is the primary monitor.

From the repository root in PowerShell, build and stage the adapter outside
the checkout. The example uses the Python interpreter from a Freefall
installation. Use a Python environment with the dependencies above if the
installation is elsewhere.

```powershell
$python = Join-Path $env:LOCALAPPDATA 'Programs\Freefall\brain\python\python.exe'
$stage = Join-Path $env:LOCALAPPDATA 'Freefall-Horizon'
cargo build --manifest-path clients/Cargo.toml --locked --release -p freefall-windows --bin freefall-windows
if ($LASTEXITCODE -ne 0) { throw 'Windows client build failed' }
New-Item -ItemType Directory -Force -Path $stage | Out-Null
Copy-Item clients/windows/mcp/*.py -Destination $stage
Copy-Item clients/target/release/freefall-windows.exe -Destination $stage
& $python -B -I -X utf8 "$stage\check_mcp.py"
& $python -B -I -X utf8 "$stage\windows_mcp.py" --config
```

If `CARGO_TARGET_DIR` is set, copy the executable from its `release` folder.
The offline check uses simulated frames and input. The last command prints
the stdio configuration for your MCP host. The optional Codex planner is
off by default.

Connect to `vmware-view` with `freefall_connect` in `dry-run` first. Use
`freefall_observe` to check the guest and `freefall_stop` to disconnect.
Choose `horizon-focus` for a single click or `horizon-keyboard` for typing.
Submit one line per `freefall_act` call and check a fresh frame before
continuing. The adapter disconnects after 60 idle seconds.

## Tests

```
make test-windows      # every decision above, on any OS
make check-windows     # the real backends type-check for x86_64-pc-windows-msvc, warnings denied
make test-clients      # plus the real brain: tests/brain_platform.rs checks ctrl is planned for this client
```

`tests/e2e_windows.rs` runs on a real Windows desktop only (the
`windows-latest` CI job sets `FREEFALL_WINDOWS_E2E=1`): it starts the brain
with a scripted fake model and the fixture app (`src/bin/fixture.rs`: a Name
field, a Password field holding a known secret, a button), binds to the
fixture in Private mode, types into the field and presses the button through
UI Automation, and checks that the fixture saw the press, the secret never
appeared in any tree, every read and frame was the fixture's, a full-screen
frame is a JPEG of the primary display, and the hooks turn the user's Esc
twice into a stop while ignoring the agent's own tagged Esc.

## What has never run on real Windows

Everything under `src/win/`, the fixture app and `tests/e2e_windows.rs` have
only been type-checked (`make check-windows`); there was no Windows machine
and the `windows-latest` CI job is waiting on GitHub Actions billing. The
first run there is the real test of: capture (monitor and per-window, the
first-frame wait, resize handling), the WIC JPEG settings, the UIA cache
request and pattern calls, posted background messages, SendInput, the hooks,
the fixture's element numbering, and the MSI. The OS-neutral modules listed
above are fully tested on macOS.

## Packaging

`packaging/build-msi.ps1` builds `Freefall-<version>-x64.msi` (WiX 5, pinned):
the release client in `bin\` (added to PATH), a standalone CPython in
`brain\python\` checked against the SHA-256 you pass, the brain installed into
it from this checkout with its exactly pinned dependencies (wheels only), and
`freefall-brain.cmd` to start it on loopback. No path of the build machine
ships: the client is built with `--remap-path-prefix` for the checkout and
the cargo home, pip installs with `--no-compile`, `direct_url.json` and the
`Scripts\` launchers are removed, byte-code is compiled once with
`python -B -m compileall -f -s <stage> -p brain\python --invalidation-mode unchecked-hash`,
the brain runs with `-B`, and the build fails if any staged file still names
the checkout, the stage folder or the cargo home. It builds a file; it does
not sign, upload or publish. The `windows-msi` CI job runs it when the
`FREEFALL_PY_URL` and `FREEFALL_PY_SHA256` repository variables are set.

```
pwsh clients/windows/packaging/build-msi.ps1 -PythonUrl <install_only archive URL> -PythonSha256 <hex>
```

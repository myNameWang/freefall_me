"""Validate MCP over stdio using only the bundled simulated desktop."""

import asyncio
import base64
import json
import sys
from pathlib import Path
from unittest.mock import AsyncMock

from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client


async def check_escape():
    """Exercise the actual gate without a window, network, model or key events."""
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    from freefall.commands import parse_line
    from freefall.safety.gate import SAFE_KEYS, Verdict
    from windows_mcp import Config, HorizonSession, Session

    def make(session_type, mode, app="vmware-view"):
        cfg = Config(provider="chatgpt:", decider="local", log_sessions=False)
        cfg.risk_threshold = 0.0
        cfg.risk_fast_path = False
        s = session_type(cfg, object())
        s.app_notes = False
        s.mode, s.consent, s.target_app = mode, mode == "drive", app
        s.platform, s.capture_mode, s.cmd_id = "windows", "app", "offline-1"
        s.emit, s.request = AsyncMock(), AsyncMock(return_value=False)
        gate = s.brain(model=object()).gate
        gate.risk = AsyncMock(return_value=(0.0, 0.0, "offline"))
        return s, gate

    safe = set(SAFE_KEYS)
    esc = parse_line("press escape")
    s, gate = make(HorizonSession, "drive")
    verdict = await gate.check(esc)
    gate.risk.assert_awaited_once()
    s.request.assert_awaited_once()
    call = s.request.await_args
    if (
        verdict.action != "deny"
        or call.args[1] != "confirm.request"
        or call.kwargs["summary"] != esc.raw
        or call.kwargs["cmd_id"] != s.cmd_id
    ):
        raise RuntimeError("Escape did not require its own matching confirmation")
    s.request.return_value = True
    if (await gate.check(esc)).action != "allow" or s.request.await_count != 2:
        raise RuntimeError("Escape approval was missing or reused")
    if (await gate.finalize(esc, Verdict("deny", "offline deny"))).action != "deny" or s.request.await_count != 2:
        raise RuntimeError("An existing denial was relaxed")
    for cls, mode, app in (
        (Session, "drive", "vmware-view"),
        (HorizonSession, "background", "vmware-view"),
        (HorizonSession, "dry-run", "vmware-view"),
        (HorizonSession, "drive", "other"),
    ):
        other, normal = make(cls, mode, app)
        if (await normal.check(esc)).action != "allow":
            raise RuntimeError("An unrelated session changed its Escape policy")
        normal.risk.assert_not_awaited()
        other.request.assert_not_awaited()
    if SAFE_KEYS != safe or "escape" not in SAFE_KEYS:
        raise RuntimeError("Global SAFE_KEYS changed")
    print("PASS | Horizon Escape confirmation, refusal, approval, deny and session isolation")


async def check():
    await check_escape()
    planner = "--codex-planner" in sys.argv
    args = ["-B", "-I", "-X", "utf8", str(Path(__file__).resolve().with_name("windows_mcp.py"))]
    if planner:
        args.append("--codex-planner")
    params = StdioServerParameters(command=sys.executable, args=args)
    async with stdio_client(params) as streams, ClientSession(*streams) as session:
        await session.initialize()
        names = {t.name for t in (await session.list_tools()).tools}
        expected = {
            "freefall_" + name for name in ("apps", "connect", "observe", "elements", "act", "set_mode", "stop")
        }
        if planner:
            expected.update(("freefall_run_task", "freefall_tasks", "freefall_task_status"))
        if names != expected:
            raise RuntimeError(f"Unexpected tools: {sorted(names)}")

        async def call(name, **arguments):
            reply = await session.call_tool("freefall_" + name, arguments)
            if reply.isError:
                raise RuntimeError(reply.content[0].text)
            return reply.content

        info = json.loads((await call("connect", app="@demo", mode="dry-run"))[0].text)
        try:
            if info["capture"] != "simulated" or info["mode"] != "dry-run":
                raise RuntimeError("Unexpected connection mode")
            result = await call("observe")
            if not base64.b64decode(result[1].data).startswith(b"\xff\xd8"):
                raise RuntimeError("Missing JPEG frame")
            await call("elements")
            await call("set_mode", mode="dry-run")
            await call("stop")
            second = json.loads((await call("connect", app="@demo", mode="background"))[0].text)
            if second["capture"] != "simulated" or second["mode"] != "background":
                raise RuntimeError("Unexpected simulated background mode")
            answer = await call("act", lines=['say "Freefall test"'])
            if not answer or "(ok)" not in answer[0].text:
                raise RuntimeError("Simulated command failed")
        finally:
            if not json.loads((await call("stop"))[0].text)["disconnected"]:
                raise RuntimeError("Disconnect failed")
        print(f"PASS | {len(names)} tools | simulated JPEG, command, disconnect | no real capture or model call")


if __name__ == "__main__":
    asyncio.run(asyncio.wait_for(check(), timeout=40))

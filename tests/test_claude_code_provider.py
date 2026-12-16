"""`claude-code:` provider: the user's own Claude Code CLI.

Never runs the real CLI or a model: a stub `claude` (a child process that
reads one JSON user message on stdin and writes stream-json) stands in.
"""

import asyncio
import json
import os
import stat
import sys
from pathlib import Path
from types import SimpleNamespace

import pytest

from freefall.cli import _key_vendor
from freefall.config import Config
from freefall.providers import claude_code, get_provider
from freefall.providers.base import Message, ProviderError
from freefall.types import Frame

MSGS = [Message("system", "SYSTEM PROMPT"), Message("user", "Task: open a new tab")]
FRAME = Frame(b"\xff\xd8jpeg", 64, 40, 0.0)

STUB = r'''
import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
mode = open(os.path.join(here, "mode.txt")).read().strip() if os.path.exists(os.path.join(here, "mode.txt")) else "ok"
args = sys.argv[1:]
req = json.loads(sys.stdin.readline())
rec = {"args": args, "cwd": os.getcwd(), "env_keys": sorted(os.environ), "req": req}
open(os.path.join(here, "log.json"), "w").write(json.dumps(rec))
def out(o): print(json.dumps(o), flush=True)
if mode == "fail":
    out({"type": "result", "is_error": True, "result": "Invalid API key - please run /login"})
elif mode == "crash":
    sys.stderr.write("boom")
    sys.exit(3)
elif mode == "noparts":
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": "click 5 5"}]}})
    out({"type": "result", "is_error": False, "result": "click 5 5", "usage": {"input_tokens": 3}})
else:
    for t in ("click ", "10 10"):
        out({"type": "stream_event", "event": {"type": "content_block_delta", "index": 0,
             "delta": {"type": "text_delta", "text": t}}})
    out({"type": "stream_event", "event": {"type": "message_delta", "usage": {"output_tokens": 7}}})
    out({"type": "assistant", "message": {"content": [{"type": "text", "text": "click 10 10"}]}})
    out({"type": "result", "is_error": False, "result": "click 10 10", "usage": {"input_tokens": 3}})
'''


@pytest.fixture
def stub(tmp_path, monkeypatch):
    script = tmp_path / "stub_claude.py"
    script.write_text(STUB, encoding="utf-8")
    if sys.platform == "win32":
        exe = tmp_path / "claude.cmd"
        exe.write_text(f'@"{sys.executable}" "{script}" %*\n', encoding="utf-8")
    else:
        exe = tmp_path / "claude"
        exe.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{script}" "$@"\n', encoding="utf-8")
        exe.chmod(exe.stat().st_mode | stat.S_IXUSR)
    log = tmp_path / "log.json"
    monkeypatch.setenv("ANTHROPIC_API_KEY", "sk-ant-should-not-leak")
    monkeypatch.setenv("OPENAI_API_KEY", "sk-should-not-leak")
    return SimpleNamespace(cfg=Config(claude_bin=str(exe)), log=log, mode=tmp_path / "mode.txt")


async def collect(provider, **kw):
    return [t async for t in provider.stream(MSGS, **kw)]


def test_registry_and_no_key_needed():
    assert get_provider("claude-code:claude-haiku-5-5", Config()).name == "claude-code:claude-haiku-5-5"
    assert get_provider("claude-code:", Config()).name == "claude-code:"  # the CLI's default model
    assert _key_vendor("claude-code:claude-haiku-5-5") is None
    assert _key_vendor("claude-plan:") is None
    assert _key_vendor("claude:claude-haiku-5-5") == "anthropic"  # the API vendor is unchanged


def test_argv_is_locked_down():
    argv = claude_code.build_argv("/x/claude", "claude-haiku-5-5", "SYS")
    assert argv[:2] == ["/x/claude", "-p"]
    assert argv[argv.index("--tools") + 1] == ""
    assert argv[argv.index("--setting-sources") + 1] == ""
    assert argv[argv.index("--system-prompt") + 1] == "SYS"
    assert argv[argv.index("--model") + 1] == "claude-haiku-5-5"
    for flag in ("--strict-mcp-config", "--disable-slash-commands", "--no-session-persistence"):
        assert flag in argv
    assert "--model" not in claude_code.build_argv("/x/claude", "", "SYS")


def test_user_message_puts_images_first():
    msg = claude_code.build_user_message(MSGS, [FRAME])
    blocks = msg["message"]["content"]
    assert blocks[0]["type"] == "image" and blocks[0]["source"]["media_type"] == "image/jpeg"
    assert blocks[-1] == {"type": "text", "text": "Task: open a new tab"}


def test_child_env_drops_keys():
    env = claude_code.child_env({"PATH": "/bin", "HOME": "/h", "ANTHROPIC_API_KEY": "k", "OPENAI_API_KEY": "k"})
    assert env == {"PATH": "/bin", "HOME": "/h"}


def test_find_claude_explicit_must_be_absolute_file(tmp_path):
    f = tmp_path / "claude"
    f.write_text("x")
    assert claude_code.find_claude(SimpleNamespace(claude_bin=str(f)), {}) == str(f)
    assert claude_code.find_claude(SimpleNamespace(claude_bin="claude"), {}) is None
    assert claude_code.find_claude(SimpleNamespace(claude_bin=str(tmp_path / "nope")), {}) is None


def test_stream_yields_deltas_and_runs_locked_down(stub):
    p = claude_code.create("claude-haiku-5-5", stub.cfg)
    assert asyncio.run(collect(p, images=[FRAME])) == ["click ", "10 10"]
    assert p.timing.first_token_at is not None and p.timing.done_at is not None
    assert p.timing.output_tokens == 7 and p.timing.input_tokens == 3
    rec = json.loads(stub.log.read_text())
    assert "--tools" in rec["args"] and "SYSTEM PROMPT" in rec["args"]
    assert rec["req"]["message"]["content"][0]["type"] == "image"
    assert not any(k.upper() in ("ANTHROPIC_API_KEY", "OPENAI_API_KEY") for k in rec["env_keys"])
    assert Path(rec["cwd"]) != Path.cwd()  # an empty temporary folder, not the project


def test_stream_falls_back_to_finished_text(stub):
    stub.mode.write_text("noparts")
    assert asyncio.run(collect(claude_code.create("m", stub.cfg))) == ["click 5 5"]


def test_signed_out_gives_a_sign_in_hint(stub):
    stub.mode.write_text("fail")
    with pytest.raises(ProviderError, match="claude login"):
        asyncio.run(collect(claude_code.create("m", stub.cfg)))


def test_crash_reports_stderr(stub):
    stub.mode.write_text("crash")
    with pytest.raises(ProviderError, match="boom"):
        asyncio.run(collect(claude_code.create("m", stub.cfg)))


def test_missing_cli_says_how_to_install(monkeypatch, tmp_path):
    monkeypatch.setenv("PATH", str(tmp_path))
    monkeypatch.delenv("FREEFALL_CLAUDE_BIN", raising=False)
    with pytest.raises(ProviderError, match="Claude Code CLI"):
        asyncio.run(collect(claude_code.create("m", Config())))


def test_cwd_config_cannot_pick_the_program():
    from freefall.config import CWD_CONFIG_UNTRUSTED

    assert "claude_bin" in CWD_CONFIG_UNTRUSTED
    assert os.name  # keep os imported for the platform-specific stub setup above


def test_thinking_is_off_unless_asked_for():
    assert claude_code.turn_env({"PATH": "/bin"}) == {"PATH": "/bin", "MAX_THINKING_TOKENS": "0"}
    assert claude_code.turn_env({"PATH": "/bin", "FREEFALL_CLAUDE_THINKING": "1"}) == {"PATH": "/bin"}

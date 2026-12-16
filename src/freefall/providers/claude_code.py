"""Claude plan provider: plans through the user's own Claude Code CLI.

`claude-code:<model>` runs the `claude` CLI the user already installed and
signed in with (`claude login`), once per planner turn, in print mode with
streamed JSON. People with a Claude Pro or Max plan can then run Freefall
without an API key.

What Freefall does and does not do here:

- It never reads, copies or forwards the user's Claude credentials. It only
  runs the CLI, which signs in by itself.
- The child gets a trimmed environment: no API keys (so the CLI uses the
  subscription login, never a key that happens to be set), no other secrets.
- Claude Code runs locked down: every built-in tool is off (`--tools ""`),
  MCP servers, skills, slash commands and user/project settings are not
  loaded, nothing is saved to disk, and the working folder is an empty
  temporary folder. The model only writes text: Freefall command lines, which
  go through the same LineParser, safety gate and mode (dry-run, background,
  drive) as every other provider.
- Frames travel as image blocks on the one user message, as with the API.

Each `stream()` call is one fresh, unsaved session with one turn: the brain
sends a fresh system prompt and context every turn, so no history is kept.
"""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import tempfile
from typing import Any, AsyncIterator, Sequence

from .base import Frame, Message, ProviderError, StreamTiming, ToolSpec

SIGN_IN_HINT = "Run `claude login` in a terminal and sign in with your Claude account."
INSTALL_HINT = (
    "Freefall could not find the Claude Code CLI. Install it yourself (see docs.claude.com/claude-code), "
    "run `claude login`, or set claude_bin / FREEFALL_CLAUDE_BIN to its absolute path."
)

# What the CLI needs to run and reach the network; never API keys or tokens.
_ENV_KEEP = {
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "SYSTEMROOT",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "PATH",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USER",
    "USERNAME",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TERM",
    "CLAUDE_CONFIG_DIR",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "all_proxy",
}


def find_claude(config: Any = None, env: dict[str, str] | None = None) -> str | None:
    """Absolute path to the user's Claude Code CLI, or None. Looks only; never installs.

    An explicit `claude_bin` / FREEFALL_CLAUDE_BIN must be an absolute path to an
    existing file, and nothing else is tried. Otherwise PATH is searched (never
    the current folder)."""
    env = os.environ if env is None else env
    explicit = (getattr(config, "claude_bin", "") or env.get("FREEFALL_CLAUDE_BIN") or "").strip()
    if explicit:
        p = os.path.expanduser(explicit)
        return p if os.path.isabs(p) and os.path.isfile(p) else None
    found = shutil.which("claude", path=env.get("PATH"))
    if found and os.path.isabs(found) and os.path.isfile(found):
        return found
    return None


def child_env(env: dict[str, str] | None = None) -> dict[str, str]:
    env = os.environ if env is None else env
    return {k: v for k, v in env.items() if k.upper() in _ENV_KEEP or k.startswith("LC_")}


def turn_env(env: dict[str, str] | None = None) -> dict[str, str]:
    """The environment for one planner turn. Extended thinking is off: a turn
    is a few command lines, and thinking adds latency and tokens to every one.
    FREEFALL_CLAUDE_THINKING=1 leaves it to the CLI's default."""
    env = os.environ if env is None else env
    out = child_env(env)
    if env.get("FREEFALL_CLAUDE_THINKING", "").strip() != "1":
        out["MAX_THINKING_TOKENS"] = "0"
    return out


def build_argv(claude: str, model: str, system: str) -> list[str]:
    argv = [
        claude,
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--include-partial-messages",
        "--verbose",
        "--tools",
        "",
        "--strict-mcp-config",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--setting-sources",
        "",
        "--system-prompt",
        system,
    ]
    if model:
        argv += ["--model", model]
    return argv


def build_user_message(messages: list[Message], images: Sequence[Frame]) -> dict:
    """One user turn: images first, then the conversation as text. Earlier
    assistant turns (rare) are folded in as labelled text because print mode
    takes a single user message."""
    blocks: list[dict] = [
        {"type": "image", "source": {"type": "base64", "media_type": f.mime, "data": f.b64()}} for f in images
    ]
    convo = [m for m in messages if m.role != "system"]
    if len(convo) == 1:
        text = convo[0].content
    else:
        text = "\n\n".join(f"[{m.role}]\n{m.content}" for m in convo)
    blocks.append({"type": "text", "text": text or "(no task)"})
    return {"type": "user", "message": {"role": "user", "content": blocks}}


class ClaudeCodeProvider:
    supports_images = True
    supports_audio_in = False

    def __init__(self, model: str, config: Any = None):
        self.model = model
        self.name = f"claude-code:{model}" if model else "claude-code:"
        self.config = config
        self.timing = StreamTiming()

    async def stream(
        self,
        messages: list[Message],
        *,
        images: Sequence[Frame] = (),
        tools: Sequence[ToolSpec] = (),
        max_tokens: int = 800,
    ) -> AsyncIterator[str]:
        claude = find_claude(self.config)
        if not claude:
            raise ProviderError(INSTALL_HINT)
        self.timing = StreamTiming()
        system = "\n\n".join(m.content for m in messages if m.role == "system")
        payload = json.dumps(build_user_message(messages, images)) + "\n"
        with tempfile.TemporaryDirectory(prefix="freefall-claude-", ignore_cleanup_errors=True) as cwd:
            try:
                proc = await asyncio.create_subprocess_exec(
                    *build_argv(claude, self.model, system),
                    stdin=asyncio.subprocess.PIPE,
                    stdout=asyncio.subprocess.PIPE,
                    stderr=asyncio.subprocess.PIPE,
                    env=turn_env(),
                    cwd=cwd,
                    limit=16 * 1024 * 1024,
                )
            except OSError as exc:
                raise ProviderError(f"could not start the Claude Code CLI: {exc.strerror or exc}") from exc
            assert proc.stdin and proc.stdout and proc.stderr
            self.timing.mark_headers()
            try:
                proc.stdin.write(payload.encode("utf-8"))
                await proc.stdin.drain()
                proc.stdin.close()
                streamed = False
                final_text = ""
                async for raw in proc.stdout:
                    try:
                        ev = json.loads(raw)
                    except ValueError:
                        continue
                    kind = ev.get("type")
                    if kind == "stream_event":
                        inner = ev.get("event", {})
                        delta = inner.get("delta", {})
                        if inner.get("type") == "content_block_delta" and delta.get("type") == "text_delta":
                            text = delta.get("text")
                            if text:
                                streamed = True
                                self.timing.mark_token()
                                yield text
                        elif inner.get("type") == "message_delta":
                            self.timing.output_tokens = (inner.get("usage") or {}).get("output_tokens")
                    elif kind == "assistant":
                        content = (ev.get("message") or {}).get("content") or []
                        final_text = "".join(b.get("text", "") for b in content if b.get("type") == "text")
                    elif kind == "result":
                        if ev.get("is_error"):
                            raise ProviderError(_explain(str(ev.get("result") or "")))
                        usage = ev.get("usage") or {}
                        self.timing.input_tokens = usage.get("input_tokens")
                        if not streamed:  # no partial events: take the finished text
                            text = final_text or str(ev.get("result") or "")
                            if text:
                                self.timing.mark_token()
                                yield text
                        self.timing.mark_done()
                        return
                rc = await proc.wait()
                err = (await proc.stderr.read()).decode("utf-8", "replace").strip()
                raise ProviderError(_explain(err) if err else f"Claude Code CLI exited with code {rc} before a result")
            finally:
                if proc.returncode is None:
                    proc.kill()
                    await proc.wait()


def _explain(text: str) -> str:
    low = text.lower()
    if "login" in low or "authenticat" in low or "not signed in" in low or "401" in low:
        return f"Claude Code is not signed in. {SIGN_IN_HINT}"
    return f"Claude Code CLI error: {text[:300]}"


def create(model: str, config=None) -> ClaudeCodeProvider:
    return ClaudeCodeProvider(model, config)

"""The SDK against a real ``marion-supervisor``, with a stand-in ``codex`` on its PATH.

No model is reached and no real harness runs: the supervisor is started the way the Rust bed
starts one (``crates/marion-supervisor/tests/common/mod.rs``, ``Supervisor::start_unsandboxed``),
and the only ``codex`` it can find is the app-server stand-in written here, the same minimum as
``tests/common/app_server.rs``. Each turn runs a shell hook with the turn's text as ``$1``.

The root's hook runs a small driver that uses this SDK from inside the node, as a node: it spawns
a writable ``codex-impl`` child, waits for its contract and writes what it saw to a file. The
child's hook writes one file in its worktree. The operator side spawns the root, waits for it and
reads the tree.

Skipped unless a built supervisor is found: ``MARION_SUPERVISOR_BIN``, else
``target/debug/marion-supervisor`` at the workspace root.
"""

from __future__ import annotations

import asyncio
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import textwrap
import time
import unittest
from pathlib import Path
from typing import Optional

import marion
from marion import _paths

WORKSPACE = Path(__file__).resolve().parents[3]
SDK_SRC = Path(__file__).resolve().parents[1] / "src"
ROOT_MARK = "SDK-IT-ROOT-41d9"
CHILD_MARK = "SDK-IT-CHILD-41d9"


def supervisor_binary() -> Optional[Path]:
    named = os.environ.get("MARION_SUPERVISOR_BIN")
    candidate = Path(named) if named else WORKSPACE / "target" / "debug" / "marion-supervisor"
    return candidate if candidate.is_file() and os.access(candidate, os.X_OK) else None


# The app-server minimum, in the shapes `tests/common/app_server.rs` uses.
SHIM = r'''#!/usr/bin/env python3
import json, os, subprocess, sys
hook = os.path.abspath(__file__) + "-hook.sh"
if sys.argv[1:2] != ["app-server"]:
    os.execv("/bin/sh", ["/bin/sh", hook] + sys.argv[1:])
def out(o):
    sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
thread = "shim-thread-%d" % os.getpid()
turn = 0
for line in sys.stdin:
    try:
        m = json.loads(line)
    except ValueError:
        continue
    meth = m.get("method"); i = m.get("id")
    if meth == "initialize":
        out({"id": i, "result": {"userAgent": "codex-shim"}})
    elif meth in ("thread/start", "thread/resume"):
        thread = m.get("params", {}).get("threadId", thread)
        out({"id": i, "result": {"thread": {"id": thread}}})
        out({"method": "mcpServer/startupStatus/updated", "params": {"threadId": thread, "name": "marion", "status": "ready", "error": None}})
    elif meth == "turn/start":
        turn += 1; u = "shim-turn-%d" % turn
        text = "".join(p.get("text", "") for p in m.get("params", {}).get("input", []))
        out({"id": i, "result": {"turn": {"id": u, "status": "inProgress"}}})
        out({"method": "turn/started", "params": {"threadId": thread, "turn": {"id": u}}})
        failed = subprocess.run(["/bin/sh", hook, text], stdout=subprocess.DEVNULL).returncode != 0
        out({"method": "turn/completed", "params": {"threadId": thread, "turn": {"id": u, "status": "failed" if failed else "completed", "items": [], "error": {"message": "the hook failed"} if failed else None}}})
    elif meth == "turn/interrupt":
        out({"id": i, "result": {}})
    elif i is not None and meth is not None:
        out({"id": i, "error": {"code": -32601, "message": "the shim does not serve " + meth}})
'''

# The SDK, used from inside the root node, as that node.
DRIVER = '''
import asyncio, json, os, re, sys
from pathlib import Path
import marion

state, repo, out = sys.argv[1], sys.argv[2], Path(sys.argv[3])

def identity():
    """The node's id and token file: from the environment when the harness passes them on, else
    from the declaration marion wrote for this node. codex's app-server passes them only to
    marion's MCP bridge, so its shell reads the declaration, as the Rust beds do."""
    if os.environ.get("MARION_AGENT_ID") and os.environ.get("MARION_NODE_TOKEN_FILE"):
        return {}
    text = (Path(os.environ["CODEX_HOME"]) / "config.toml").read_text()
    def value(key):
        return re.search(key + r' = "([^"]+)"', text).group(1)
    return {"agent_id": value("MARION_AGENT_ID"), "token_file": value("MARION_NODE_TOKEN_FILE")}

async def main():
    async with marion.connect(repo, state_dir=state, **identity()) as m:
        child = await m.spawn("codex-impl", "%s: write src/child.txt", writable_scope=["src/**"],
                              verification=["test -f src/child.txt"], timeout_secs=90)
        contract = await m.wait(child, timeout=120)
        out.write_text(json.dumps({
            "agent_id": child.agent_id,
            "contract_agent_id": contract.agent_id,
            "branch": contract.branch,
            "changed_paths": contract.changed_paths,
            "passed": contract.passed,
            "status": contract.status,
            "failure_cause": contract.failure_cause,
            "verification": [v.passed for v in contract.verification],
        }))

asyncio.run(main())
''' % CHILD_MARK


@unittest.skipUnless(supervisor_binary(), "no built marion-supervisor (set MARION_SUPERVISOR_BIN)")
@unittest.skipUnless(shutil.which("git"), "git is needed for the fixture repository")
class AgainstARealSupervisor(unittest.TestCase):
    def setUp(self) -> None:
        for d in ("/usr/bin", "/bin"):
            if Path(d, "codex").exists():
                self.skipTest(f"{d} holds a codex, so this bed could launch a real harness")
        # /tmp, not TMPDIR: the socket under <state> must fit in a unix socket path.
        self.dir = Path(tempfile.mkdtemp(prefix="mn-it-", dir="/tmp")).resolve()
        self.addCleanup(shutil.rmtree, self.dir, True)
        self.repo = self.dir / "repo"
        (self.repo / "src").mkdir(parents=True)
        (self.repo / "src" / "lib.txt").write_text("fixture\n")
        git = ["git", "-C", str(self.repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        subprocess.run(["git", "init", "-q", str(self.repo)], check=True)
        subprocess.run(git + ["add", "."], check=True)
        subprocess.run(git + ["commit", "-qm", "fixture"], check=True)
        self.state = self.dir / "state"
        self.state.mkdir(mode=0o700)
        self.out = self.dir / "driver.json"
        bin_dir = self.dir / "bin"
        bin_dir.mkdir()
        (bin_dir / "codex").write_text(SHIM)
        (bin_dir / "codex").chmod(0o755)
        (self.dir / "driver.py").write_text(DRIVER)
        (bin_dir / "codex-hook.sh").write_text(
            textwrap.dedent(
                f"""\
                case "$1" in --version) echo "codex-cli 0.146.0-marion-shim"; exit 0 ;; esac
                case "$*" in
                  *{CHILD_MARK}*) echo child > src/child.txt ;;
                  *{ROOT_MARK}*) PYTHONPATH='{SDK_SRC}' '{sys.executable}' '{self.dir / "driver.py"}' \\
                      '{self.state}' "$PWD" '{self.out}' 2> '{self.dir / "driver.err"}' ;;
                esac
                """
            )
        )
        root = _paths.project_root(self.repo)
        binary = supervisor_binary()
        assert binary is not None
        self.supervisor = subprocess.Popen(
            [str(binary), "serve", "--state-dir", str(self.state), "--project-root", str(root),
             "--idle-grace-ms", "600000", "--auth", "canned",
             # Nothing reaches it: every harness invocation is the stand-in.
             "--base-url", "http://127.0.0.1:8099/v1", "--detached"],
            env={"PATH": f"{bin_dir}:/usr/bin:/bin", "HOME": str(self.dir), "MARION_SANDBOX": "off"},
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
        )
        self.addCleanup(self._stop)
        socket, _ = _paths.socket_path(self.state, root, os.getuid())
        deadline = time.monotonic() + 60
        # The socket can appear a moment before the operator key does.
        while not (socket.exists() and (self.state / "operator.key").exists()):
            if self.supervisor.poll() is not None or time.monotonic() > deadline:
                self.fail(f"the supervisor never bound {socket}")
            time.sleep(0.05)

    def _stop(self) -> None:
        if self.supervisor.poll() is None:
            self.supervisor.send_signal(signal.SIGTERM)
            try:
                self.supervisor.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.supervisor.kill()
                self.supervisor.wait()

    def test_an_operator_root_drives_a_contracted_child_through_the_sdk(self) -> None:
        async def run() -> tuple[marion.RootEnded, list[marion.NodeStatus]]:
            async with marion.connect(self.repo, state_dir=self.state) as m:
                self.assertEqual(m.wire.state, marion.ConnectionState.READY)
                root = await m.spawn(
                    "codex", f"{ROOT_MARK}: run the driver", timeout_secs=150, isolation="shared-cwd"
                )
                ended = await m.wait(root, timeout=180)
                self.assertIsInstance(ended, marion.RootEnded)
                assert isinstance(ended, marion.RootEnded)
                return ended, await m.list()

        ended, rows = asyncio.run(run())
        err = self.dir / "driver.err"
        detail = err.read_text() if err.exists() else ""
        self.assertTrue(self.out.exists(), f"the driver wrote nothing; its stderr: {detail}")
        seen = json.loads(self.out.read_text())
        self.assertEqual(seen["contract_agent_id"], seen["agent_id"])
        self.assertTrue(seen["branch"], "a worktree child's contract names its branch")
        self.assertIn("src/child.txt", seen["changed_paths"])
        # The stand-in never calls marion's report tool, so marion records the child as
        # Unreported, and the SDK does not call that a pass; the verification still ran and passed.
        self.assertEqual(seen["status"], "Unreported", seen)
        self.assertFalse(seen["passed"], seen)
        self.assertEqual(seen["verification"], [True], seen)
        self.assertTrue(ended.passed, ended)
        by_id = {r.agent_id: r for r in rows}
        self.assertEqual(by_id[seen["agent_id"]].parent_id, ended.agent_id)
        self.assertEqual(by_id[seen["agent_id"]].depth, by_id[ended.agent_id].depth + 1)

    def test_an_operators_spawn_is_a_contracted_node_in_its_own_worktree(self) -> None:
        async def run() -> marion.Contract:
            async with marion.connect(self.repo, state_dir=self.state) as m:
                node = await m.spawn("codex", f"{CHILD_MARK}: write src/child.txt",
                                     verification=["test -f src/child.txt"], timeout_secs=90)
                ended = await m.wait(node, timeout=120)
                assert isinstance(ended, marion.Contract), ended
                return ended

        contract = asyncio.run(run())
        self.assertTrue(contract.branch, "an operator's contracted node has a branch")
        self.assertEqual(contract.changed_paths, ["src/child.txt"])
        self.assertEqual([v.passed for v in contract.verification], [True])
        self.assertFalse((self.repo / "src" / "child.txt").exists(), "the operator's checkout is untouched")


if __name__ == "__main__":
    unittest.main()

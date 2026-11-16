"""Where a supervisor's socket and the operator's key live, by the rule marion's own clients use.

The socket is ``<state>/<project-hash>/supervisor.sock``, where ``<project-hash>`` is the first 12
hex characters of BLAKE3 over the canonical git common directory of the repository. When that
path does not fit a unix socket (103 bytes), it is ``/tmp/marion-<uid>/<key>.sock`` instead, with
``<key>`` the first 12 hex characters of BLAKE3 over the state directory and the project root
joined by a NUL. ``sdk/fixtures/paths.json`` holds both cases as the Rust code computes them.

BLAKE3 is not in the standard library, so a small implementation of it is here. It hashes a
path, so speed does not matter.
"""

from __future__ import annotations

import os
import stat
import subprocess
from pathlib import Path

MAX_SOCKET_PATH_BYTES = 103
PROJECT_HASH_LEN = 12

# ---------------------------------------------------------------------------------------------
# BLAKE3, default hash mode, 32-byte output.
# ---------------------------------------------------------------------------------------------

_IV = (
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
    0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
)
_PERMUTATION = (2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8)
_CHUNK_START = 1
_CHUNK_END = 2
_PARENT = 4
_ROOT = 8
_BLOCK_LEN = 64
_CHUNK_LEN = 1024
_MASK = 0xFFFFFFFF


def _rotr(x: int, n: int) -> int:
    return ((x >> n) | (x << (32 - n))) & _MASK


def _g(s: list[int], a: int, b: int, c: int, d: int, x: int, y: int) -> None:
    s[a] = (s[a] + s[b] + x) & _MASK
    s[d] = _rotr(s[d] ^ s[a], 16)
    s[c] = (s[c] + s[d]) & _MASK
    s[b] = _rotr(s[b] ^ s[c], 12)
    s[a] = (s[a] + s[b] + y) & _MASK
    s[d] = _rotr(s[d] ^ s[a], 8)
    s[c] = (s[c] + s[d]) & _MASK
    s[b] = _rotr(s[b] ^ s[c], 7)


def _compress(cv: list[int], block: list[int], counter: int, block_len: int, flags: int) -> list[int]:
    s = list(cv) + list(_IV[:4]) + [counter & _MASK, (counter >> 32) & _MASK, block_len, flags]
    m = list(block)
    for round_index in range(7):
        _g(s, 0, 4, 8, 12, m[0], m[1])
        _g(s, 1, 5, 9, 13, m[2], m[3])
        _g(s, 2, 6, 10, 14, m[4], m[5])
        _g(s, 3, 7, 11, 15, m[6], m[7])
        _g(s, 0, 5, 10, 15, m[8], m[9])
        _g(s, 1, 6, 11, 12, m[10], m[11])
        _g(s, 2, 7, 8, 13, m[12], m[13])
        _g(s, 3, 4, 9, 14, m[14], m[15])
        if round_index < 6:
            m = [m[i] for i in _PERMUTATION]
    for i in range(8):
        s[i] ^= s[i + 8]
        s[i + 8] ^= cv[i]
    return s


def _words(block: bytes) -> list[int]:
    padded = block.ljust(_BLOCK_LEN, b"\0")
    return [int.from_bytes(padded[i : i + 4], "little") for i in range(0, _BLOCK_LEN, 4)]


class _Output:
    """The last compression of a chunk or a parent, before it is known whether it is the root."""

    def __init__(self, cv: list[int], block: list[int], counter: int, block_len: int, flags: int):
        self.cv, self.block, self.counter, self.block_len, self.flags = cv, block, counter, block_len, flags

    def chaining_value(self) -> list[int]:
        return _compress(self.cv, self.block, self.counter, self.block_len, self.flags)[:8]

    def root_bytes(self) -> bytes:
        out = _compress(self.cv, self.block, 0, self.block_len, self.flags | _ROOT)[:8]
        return b"".join(w.to_bytes(4, "little") for w in out)


def _chunk_output(chunk: bytes, counter: int) -> _Output:
    blocks = [chunk[i : i + _BLOCK_LEN] for i in range(0, len(chunk), _BLOCK_LEN)] or [b""]
    cv = list(_IV)
    for i, block in enumerate(blocks[:-1]):
        flags = _CHUNK_START if i == 0 else 0
        cv = _compress(cv, _words(block), counter, _BLOCK_LEN, flags)[:8]
    last = blocks[-1]
    flags = _CHUNK_END | (_CHUNK_START if len(blocks) == 1 else 0)
    return _Output(cv, _words(last), counter, len(last), flags)


def _parent_output(left: list[int], right: list[int]) -> _Output:
    return _Output(list(_IV), left + right, 0, _BLOCK_LEN, _PARENT)


def blake3_hex(data: bytes) -> str:
    """BLAKE3 of ``data``, 32 bytes, as lowercase hex."""
    chunks = [data[i : i + _CHUNK_LEN] for i in range(0, len(data), _CHUNK_LEN)] or [b""]
    stack: list[list[int]] = []
    for counter, chunk in enumerate(chunks[:-1]):
        cv = _chunk_output(chunk, counter).chaining_value()
        total = counter + 1
        while total & 1 == 0:
            cv = _parent_output(stack.pop(), cv).chaining_value()
            total >>= 1
        stack.append(cv)
    output = _chunk_output(chunks[-1], len(chunks) - 1)
    while stack:
        output = _parent_output(stack.pop(), output.chaining_value())
    return output.root_bytes().hex()


# ---------------------------------------------------------------------------------------------
# The paths.
# ---------------------------------------------------------------------------------------------


def state_dir(explicit: str | os.PathLike[str] | None = None) -> Path:
    """``explicit``, else ``$MARION_STATE_DIR``, else ``$XDG_STATE_HOME/marion``, else
    ``$HOME/.local/state/marion``. An empty variable counts as unset."""
    if explicit:
        return Path(explicit)
    env = os.environ
    if env.get("MARION_STATE_DIR"):
        return Path(env["MARION_STATE_DIR"])
    if env.get("XDG_STATE_HOME"):
        return Path(env["XDG_STATE_HOME"]) / "marion"
    if env.get("HOME"):
        return Path(env["HOME"]) / ".local" / "state" / "marion"
    raise LookupError(
        "marion cannot find its state directory: none of MARION_STATE_DIR, XDG_STATE_HOME or "
        "HOME is set. Pass state_dir= to connect()."
    )


def project_root(repo: str | os.PathLike[str]) -> Path:
    """The git common directory of ``repo``, canonical, or ``repo`` itself outside git."""
    repo_path = Path(repo)
    try:
        out = subprocess.run(
            ["git", "rev-parse", "--git-common-dir"],
            cwd=repo_path,
            capture_output=True,
            text=True,
            check=False,
        )
    except (FileNotFoundError, NotADirectoryError):
        return Path(os.path.realpath(repo_path))
    common = out.stdout.strip()
    if out.returncode != 0 or not common:
        return Path(os.path.realpath(repo_path))
    chosen = Path(common)
    if not chosen.is_absolute():
        chosen = repo_path / chosen
    return Path(os.path.realpath(chosen))


def project_hash(root: Path) -> str:
    return blake3_hex(os.fsencode(root))[:PROJECT_HASH_LEN]


def fallback_key(state: Path, root: Path) -> str:
    return blake3_hex(os.fsencode(state) + b"\0" + os.fsencode(root))[:PROJECT_HASH_LEN]


def socket_path(state: Path, root: Path, uid: int) -> tuple[Path, bool]:
    """The socket for ``(state, root)``, and whether the ``/tmp`` fallback was taken."""
    primary = state / project_hash(root) / "supervisor.sock"
    if len(os.fsencode(primary)) <= MAX_SOCKET_PATH_BYTES:
        return primary, False
    return Path(f"/tmp/marion-{uid}") / f"{fallback_key(state, root)}.sock", True


def check_fallback_dir(directory: Path, uid: int) -> None:
    """Refuse a ``/tmp`` fallback directory another user could have made or could write into."""
    try:
        st = os.lstat(directory)
    except FileNotFoundError:
        return
    faults = []
    if stat.S_ISLNK(st.st_mode):
        faults.append("it is a symlink")
    elif not stat.S_ISDIR(st.st_mode):
        faults.append("it is not a directory")
    if st.st_uid != uid:
        faults.append(f"it is owned by uid {st.st_uid} and not {uid}")
    if st.st_mode & 0o077:
        faults.append(f"its mode is {st.st_mode & 0o7777:o} and group or other can write into it")
    if faults:
        raise PermissionError(f"marion will not use the socket directory {directory}: " + "; ".join(faults))


def read_secret_file(path: Path, what: str) -> str:
    """A key or token file: owner-only, one line, not empty. Its content is never put in a message."""
    try:
        st = os.stat(path)
    except FileNotFoundError:
        raise FileNotFoundError(
            f"there is no {what} at {path}. A supervisor writes it when it starts; start one with "
            "`marion` in this repository first."
        ) from None
    if st.st_mode & 0o077:
        raise PermissionError(f"the {what} at {path} can be read by other users, so marion will not use it")
    if st.st_uid != os.getuid():
        raise PermissionError(f"the {what} at {path} is not owned by this user")
    with open(path, encoding="utf-8") as f:
        text = f.read(4096).strip()
    if not text:
        raise ValueError(f"the {what} at {path} is empty")
    return text

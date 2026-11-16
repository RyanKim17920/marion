"""The socket path rule and BLAKE3, against what the Rust code computes, and the published
protocol description against this SDK."""

from __future__ import annotations

import json
import os
import tempfile
import unittest
from pathlib import Path

import marion
from marion import _paths

from fake_supervisor import FIXTURES

# BLAKE3 of bytes i % 251 for i in 0..n, from the Rust `blake3` crate marion uses: one block, a
# block boundary, one chunk, and trees of several chunks.
BLAKE3_VECTORS = {
    0: "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262",
    1: "2d3adedff11b61f14c886e35afa036736dcd87a74d27b5c1510225d0f592e213",
    64: "4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98",
    65: "de1e5fa0be70df6d2be8fffd0e99ceaa8eb6e8c93a63f2d8d1c30ecb6b263dee",
    1024: "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
    1025: "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
    3073: "7124b49501012f81cc7f11ca069ec9226cecb8a2c850cfe644e327d22d3e1cd3",
    4097: "9b4052b38f1c5fc8b1f9ff7ac7b27cd242487b3d890d15c96a1c25b8aa0fb995",
    8193: "bab6c09cb8ce8cf459261398d2e7aef35700bf488116ceb94a36d0f5f1b7bc3b",
}


class Blake3(unittest.TestCase):
    def test_the_vectors(self) -> None:
        for n, expected in BLAKE3_VECTORS.items():
            with self.subTest(n=n):
                self.assertEqual(_paths.blake3_hex(bytes(i % 251 for i in range(n))), expected)


class SocketPath(unittest.TestCase):
    def test_the_rust_rule_for_both_cases(self) -> None:
        cases = json.loads((FIXTURES / "paths.json").read_text())["cases"]
        self.assertEqual({c["fallback"] for c in cases}, {False, True})
        for case in cases:
            state, root = Path(case["state"]), Path(case["root"])
            with self.subTest(state=case["state"]):
                self.assertEqual(_paths.project_hash(root), case["project_hash"])
                self.assertEqual(_paths.fallback_key(state, root), case["fallback_key"])
                self.assertEqual(
                    _paths.socket_path(state, root, case["uid"]),
                    (Path(case["socket"]), case["fallback"]),
                )

    def test_the_state_directory_follows_marions_precedence(self) -> None:
        saved = {k: os.environ.get(k) for k in ("MARION_STATE_DIR", "XDG_STATE_HOME", "HOME")}
        try:
            os.environ.update({"MARION_STATE_DIR": "", "XDG_STATE_HOME": "/x", "HOME": "/h"})
            self.assertEqual(_paths.state_dir(), Path("/x/marion"))
            os.environ["MARION_STATE_DIR"] = "/m"
            self.assertEqual(_paths.state_dir(), Path("/m"))
            self.assertEqual(_paths.state_dir("/explicit"), Path("/explicit"))
            os.environ.update({"MARION_STATE_DIR": "", "XDG_STATE_HOME": ""})
            self.assertEqual(_paths.state_dir(), Path("/h/.local/state/marion"))
        finally:
            for k, v in saved.items():
                if v is None:
                    os.environ.pop(k, None)
                else:
                    os.environ[k] = v

    def test_outside_git_the_root_is_the_directory(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(_paths.project_root(d), Path(os.path.realpath(d)))

    def test_an_unsafe_fallback_directory_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            loose = Path(d) / "loose"
            loose.mkdir(mode=0o777)
            os.chmod(loose, 0o777)
            with self.assertRaises(PermissionError):
                _paths.check_fallback_dir(loose, os.getuid())
            tight = Path(d) / "tight"
            tight.mkdir(mode=0o700)
            _paths.check_fallback_dir(tight, os.getuid())
            _paths.check_fallback_dir(Path(d) / "absent", os.getuid())

    def test_a_key_others_can_read_is_refused_and_its_content_never_named(self) -> None:
        with tempfile.TemporaryDirectory() as d:
            key = Path(d) / "operator.key"
            key.write_text("fake-operator-key-for-tests-only")
            os.chmod(key, 0o644)
            with self.assertRaises(PermissionError) as caught:
                _paths.read_secret_file(key, "operator key")
            self.assertNotIn("fake-operator-key", str(caught.exception))
            os.chmod(key, 0o600)
            self.assertEqual(_paths.read_secret_file(key, "operator key"), "fake-operator-key-for-tests-only")


class Published(unittest.TestCase):
    def test_this_sdk_speaks_the_published_protocol_and_maps_every_error_kind(self) -> None:
        protocol = json.loads((FIXTURES.parent / "protocol.json").read_text())
        self.assertEqual(protocol["protocol"], marion.PROTOCOL_VERSION)
        for entry in protocol["errors"]["kinds"]:
            error = marion.types.error_from_wire(
                {"code": entry["code"], "message": "m", "data": {"kind": entry["kind"], "spec": ""}}
            )
            self.assertEqual(type(error).__name__, entry["kind"])
        for method in ("session/hello", "agent/spawn", "node/attach", "node/get", "node/steer", "node/cancel", "tree/subscribe"):
            self.assertIn(method, protocol["methods"])
        self.assertIn("contract", protocol["methods"]["node/get"]["params"]["fields"])
        self.assertIn("review_of", protocol["methods"]["agent/spawn"]["params"]["fields"])


if __name__ == "__main__":
    unittest.main()
